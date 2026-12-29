//! Policy fusion engine combining Track 1 deterministic phishing rules, the Domain-Self-Consistent
//! Transactional Guardrail, Correspondent trust, and CRDT online learning.

use crate::html::{HtmlFacts, read_html};
use crate::links::{
    ParsedSender, is_builtin_dmarc_trusted, is_freemail_domain, is_high_abuse_gtld,
    normalize_email_address, parse_sender,
};
use crate::online::{MailGuardStateV1, OwnerScore, SketchFeatures, build_sketch_features};
use crate::prior::reads_like_spam;
use crate::rules::{LinkSummary, evaluate_phishing_rules, summarize_links};
use crate::skeleton::is_bait_domain;
use crate::text::{TextFacts, analyze_text, count_homograph_words, disguised_word, normalize};
use crate::types::{
    CorrespondentOracle, ENGINE_REV, FeedbackLabel, GuardMessage, GuardReason, GuardReasonCode,
    GuardVerdict, MessageSource, PhishingAssessment, RiskLevel, SpamAssessment, VERDICT_VERSION,
};

/// Prepared intermediate facts extracted in a single pass from a [`GuardMessage`].
pub struct ExtractedMessage {
    /// Parsed RFC 5322 visible sender.
    pub sender: ParsedSender,
    /// What the HTML body shows, and what sanitizing removed from it.
    pub html: Option<HtmlFacts>,
    /// Full-text NFKC scan and tokens.
    pub text: TextFacts,
    /// Cross-checked hyperlink summary.
    pub links: LinkSummary,
}

/// Run the single-pass anti-evasion extractors on `msg`.
pub fn extract_message(msg: &GuardMessage<'_>) -> ExtractedMessage {
    let sender = parse_sender(msg.from);
    // An image that the reader blocks or cannot find still leaves its description on screen.
    let html = msg
        .raw_html
        .map(|html| read_html(html, || true, |_| None).facts);
    let visible = html.as_ref().map_or("", |facts| &facts.visible_text);
    let visible_body = format!("{visible}\n{}", msg.text);

    let own_address = msg
        .rcpt_to
        .and_then(normalize_email_address)
        .unwrap_or_default();
    let mut text = analyze_text(msg.subject, &visible_body, &own_address);
    let sender_name = normalize(&sender.display_name);
    text.mixed_script_words = text
        .mixed_script_words
        .saturating_add(count_homograph_words(&sender_name));
    if text.disguised_word.is_none() {
        text.disguised_word = disguised_word(&sender_name);
    }
    let links = summarize_links(
        &sender,
        msg.auth.proves_author(),
        &own_address,
        html.as_ref(),
        &text,
    );

    ExtractedMessage {
        sender,
        html,
        text,
        links,
    }
}

/// Build salted CRDT online learner features from an [`ExtractedMessage`].
pub fn extract_online_sketch(salt: &[u8; 16], extracted: &ExtractedMessage) -> SketchFeatures {
    build_sketch_features(
        salt,
        &extracted.sender.address,
        &extracted.sender.registrable,
        &extracted.links.unique_domains,
        &extracted.text.online_tokens,
    )
}

/// Judge `msg` against the owner's correspondents and, if given, what the account has learned.
pub fn evaluate(
    msg: &GuardMessage<'_>,
    oracle: &dyn CorrespondentOracle,
    online_state: Option<(&MailGuardStateV1, &[u8; 16])>,
    email_id: Option<&str>,
) -> GuardVerdict {
    let reset_epoch = online_state.map_or(0, |(state, _)| state.reset_epoch);
    if msg.auth.source == MessageSource::LegacyLetter {
        return GuardVerdict {
            v: VERDICT_VERSION,
            engine_rev: ENGINE_REV,
            body_evaluated: msg.body_present,
            reset_epoch,
            phishing: PhishingAssessment::default(),
            spam: SpamAssessment::default(),
            user_verdict: None,
        };
    }

    let extracted = extract_message(msg);
    let alias_unexpected = match (online_state, msg.rcpt_to) {
        (Some((state, salt)), Some(rcpt)) => {
            state.is_unexpected_alias_domain(salt, rcpt, &extracted.sender.registrable)
        }
        _ => false,
    };

    // Track 1: Deterministic phishing, malware attachment, and BEC impersonation assessment.
    let phishing = evaluate_phishing_rules(
        msg,
        &extracted.sender,
        extracted.html.as_ref(),
        &extracted.text,
        &extracted.links,
        oracle,
        alias_unexpected,
    );

    let user_verdict = match (online_state, email_id) {
        (Some((state, salt)), Some(id)) => state.user_verdict(salt, id),
        _ => None,
    };

    // Track 2: Spam assessment with Correspondent Trust & Domain-Self-Consistent Transactional Guardrail.
    let spam = evaluate_spam_track(
        msg,
        &extracted,
        &phishing,
        oracle,
        online_state,
        user_verdict,
    );

    GuardVerdict {
        v: VERDICT_VERSION,
        engine_rev: ENGINE_REV,
        body_evaluated: msg.body_present,
        reset_epoch,
        phishing,
        spam,
        user_verdict: user_verdict.filter(|label| *label != FeedbackLabel::Allowed),
    }
}

fn evaluate_spam_track(
    msg: &GuardMessage<'_>,
    extracted: &ExtractedMessage,
    phishing: &PhishingAssessment,
    oracle: &dyn CorrespondentOracle,
    online_state: Option<(&MailGuardStateV1, &[u8; 16])>,
    user_verdict: Option<FeedbackLabel>,
) -> SpamAssessment {
    // 1. Explicit user override on this exact email always wins on the spam track.
    if matches!(
        user_verdict,
        Some(FeedbackLabel::NotSpam | FeedbackLabel::Allowed)
    ) {
        return SpamAssessment {
            level: RiskLevel::None,
            probability_bps: 0,
            flagged: false,
            protected_known_or_transactional: true,
            reasons: Vec::new(),
        };
    }
    if user_verdict == Some(FeedbackLabel::Spam) {
        return SpamAssessment {
            level: RiskLevel::High,
            probability_bps: 10_000,
            flagged: true,
            protected_known_or_transactional: false,
            reasons: vec![GuardReason::new(
                GuardReasonCode::PersonalLearnerSpam,
                [] as [&str; 0],
            )],
        };
    }

    let sender = &extracted.sender;
    let sender_authenticated = msg.auth.proves_author();

    // 2. Trusted contact or previous SentMeta correspondent (when authenticated): exempt from spam flagging!
    let is_known_peer = !sender.address.is_empty()
        && sender_authenticated
        && (oracle.is_trusted_contact(&sender.address)
            || oracle.is_previous_correspondent(&sender.address));
    if is_known_peer {
        return SpamAssessment {
            level: RiskLevel::None,
            probability_bps: 0,
            flagged: false,
            protected_known_or_transactional: true,
            reasons: Vec::new(),
        };
    }

    // 3. Built-in high-assurance senders require STRICT `dmarc_pass == Some(true)`.
    let builtin_dmarc_trusted = msg.auth.dmarc_pass == Some(true)
        && !sender.address.is_empty()
        && is_builtin_dmarc_trusted(&sender.address);

    // 4. Online personal CRDT learner score.
    let protected =
        builtin_dmarc_trusted || is_domain_self_consistent_transactional(msg, extracted, phishing);
    let online_score = online_state.and_then(|(state, salt)| {
        let sketch = extract_online_sketch(salt, extracted);
        state.judge(&sketch, protected)
    });

    // If the user explicitly trained their personal learner to dislike this sender/template, honor it!
    if let Some(OwnerScore {
        bps, flagged: true, ..
    }) = online_score
    {
        return SpamAssessment {
            level: if bps >= 9_200 {
                RiskLevel::High
            } else {
                RiskLevel::Medium
            },
            probability_bps: bps,
            flagged: true,
            protected_known_or_transactional: false,
            reasons: vec![GuardReason::new(
                GuardReasonCode::PersonalLearnerSpam,
                [] as [&str; 0],
            )],
        };
    }

    // 5. Domain-Self-Consistent Transactional Guardrail:
    // Protects legitimate verification codes, receipts, and e-invoices from unknown startups & Chinese merchants.
    if protected {
        return SpamAssessment {
            level: RiskLevel::None,
            probability_bps: online_score.map_or(0, |s| s.bps.min(4_500)),
            flagged: false,
            protected_known_or_transactional: true,
            reasons: Vec::new(),
        };
    }

    // 6. Native `dmsg-email/1` and verified `PQMail/1` messages are never held against a stranger.
    if matches!(
        msg.auth.source,
        MessageSource::DmsgInternal | MessageSource::PqmailExternal
    ) && sender_authenticated
    {
        return SpamAssessment {
            level: RiskLevel::None,
            probability_bps: online_score.map_or(0, |s| s.bps),
            flagged: false,
            protected_known_or_transactional: false,
            reasons: Vec::new(),
        };
    }

    let bps = online_score.map_or(0, |s| s.bps);

    // 7. Only a sender who expects to be filtered disguises words, or keeps the page behind a link in file
    // storage, where no filter can block the address. Other spam is known by its wording, which newsletters
    // share, so mail that offers to unsubscribe is left alone. The owner's own votes still count more.
    let evasion = [
        (
            GuardReasonCode::DisguisedWord,
            &extracted.text.disguised_word,
        ),
        (
            GuardReasonCode::LinkStoredPage,
            &extracted.links.first_stored_page_host,
        ),
    ]
    .into_iter()
    .find_map(|(code, found)| Some(GuardReason::new(code, [found.as_ref()?])));
    let reason = evasion.or_else(|| {
        (!msg.has_list_headers && reads_like_spam(&extracted.text.word_slots))
            .then(|| GuardReason::new(GuardReasonCode::SpamWording, [] as [&str; 0]))
    });
    if let Some(reason) = reason
        && !online_score.is_some_and(|s| s.wanted)
    {
        return SpamAssessment {
            level: RiskLevel::Medium,
            probability_bps: bps.max(9_000),
            flagged: true,
            protected_known_or_transactional: false,
            reasons: vec![reason],
        };
    }

    SpamAssessment {
        level: if bps >= 7_000 {
            RiskLevel::Low
        } else {
            RiskLevel::None
        },
        probability_bps: bps,
        flagged: false,
        protected_known_or_transactional: false,
        reasons: Vec::new(),
    }
}

/// True when an external authenticated email is structurally self-consistent:
/// - `author_pass == true` and `dmarc_pass != Some(false)`
/// - Zero deterministic phishing score (no link mismatch, no brand/contact lookalike, no risky attachment, no password form)
/// - Not sent from a consumer freemail domain, high-abuse disposable gTLD, or multi-keyword bait domain
/// - Every hyperlink (0 or more) and `Reply-To` resolves strictly to the sender's own registrable domain.
pub fn is_domain_self_consistent_transactional(
    msg: &GuardMessage<'_>,
    extracted: &ExtractedMessage,
    phishing: &PhishingAssessment,
) -> bool {
    if msg.auth.author_pass != Some(true) || msg.auth.dmarc_pass == Some(false) {
        return false;
    }
    if phishing.score > 0 || msg.auth.mx_dnsbl_hits > 0 {
        return false;
    }
    let reg = &extracted.sender.registrable;
    if reg.is_empty() || is_freemail_domain(reg) || is_high_abuse_gtld(reg) || is_bait_domain(reg) {
        return false;
    }
    if extracted.links.links_outside_sender > 0 {
        return false;
    }
    for rt in msg.reply_to {
        let parsed_rt = parse_sender(rt);
        if !parsed_rt.registrable.is_empty() && &parsed_rt.registrable != reg {
            return false;
        }
    }
    true
}
