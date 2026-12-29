//! Policy fusion engine combining Track 1 deterministic phishing rules, the Domain-Self-Consistent
//! Transactional Guardrail, Correspondent trust, and CRDT online learning.

use crate::html::{HtmlFacts, read_html};
use crate::links::{
    ParsedSender, is_builtin_dmarc_trusted, is_freemail_domain, is_high_abuse_gtld,
    normalize_email_address, parse_sender,
};
use crate::online::{MailGuardStateV1, OwnerScore, SketchFeatures, build_sketch_features};
use crate::prior::{reads_like_spam, struct_slot};
use crate::rules::{LinkSummary, evaluate_phishing_rules, summarize_links};
use crate::skeleton::is_bait_domain;
use crate::text::{
    TextFacts, analyze_text_ignoring, count_homograph_words, disguised_word, normalize,
};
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
    extract_message_ignoring(msg, None)
}

/// The MIME reader can derive its plain-text fallback from the HTML itself. Count that
/// wording only once, while preserving a distinct plain-text alternative.
pub fn visible_body<'a>(html: Option<&'a HtmlFacts>, text: &'a str) -> std::borrow::Cow<'a, str> {
    match html.map(|facts| facts.visible_text.as_str()) {
        None | Some("") => text.into(),
        Some(visible) if text.is_empty() || visible == text => visible.into(),
        Some(visible) => format!("{visible}\n{text}").into(),
    }
}

/// Same as [`extract_message`], omitting archive-owner words matched by `ignore` from `word_slots`.
pub fn extract_message_ignoring(
    msg: &GuardMessage<'_>,
    ignore: Option<&dyn Fn(&str) -> bool>,
) -> ExtractedMessage {
    let sender = parse_sender(msg.from);
    // An image that the reader blocks or cannot find still leaves its description on screen.
    let html = msg
        .raw_html
        .map(|html| read_html(html, || true, |_| None).facts);
    let visible_body = visible_body(html.as_ref(), msg.text);

    let own_address = msg
        .rcpt_to
        .and_then(normalize_email_address)
        .unwrap_or_default();
    let mut text = analyze_text_ignoring(msg.subject, &visible_body, &own_address, ignore);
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
    append_structural_slots(msg, &sender, html.as_ref(), &links, &mut text);

    ExtractedMessage {
        sender,
        html,
        text,
        links,
    }
}

/// Encode evasion- and abuse-specific structural cross-features into `text.word_slots`
/// (avoiding generic HTML/image/list formatting flags that honest modern mail shares).
fn append_structural_slots(
    msg: &GuardMessage<'_>,
    sender: &ParsedSender,
    html: Option<&HtmlFacts>,
    links: &LinkSummary,
    text: &mut TextFacts,
) {
    let slots = &mut text.word_slots;
    let body_word_count = text.body_word_count;
    let mut push = |name: &str| slots.push(struct_slot(name));
    if let Some(h) = html {
        if h.images >= 1 && body_word_count < 16 {
            push("img_only");
        }
        if h.hidden_text_bytes >= 120 {
            push("hidden_prose");
        }
        if h.hidden_text_bytes >= 350 {
            push("hidden_heavy");
        }
        if h.hidden_elements >= 2 && h.hidden_text_bytes >= 120 {
            push("multi_hidden");
        }
    }

    if links.first_shortener.is_some() {
        push("shortener");
    }

    if !sender.registrable.is_empty() {
        if is_freemail_domain(&sender.registrable)
            && html.is_some()
            && links.links_outside_sender > 0
        {
            push("freemail_marketing");
        }
        if is_high_abuse_gtld(&sender.registrable) {
            push("abuse_gtld");
        } else if is_cheap_promo_gtld(&sender.registrable) {
            push("promo_gtld");
        }
    }

    let rt_free = msg.reply_to.iter().any(|rt| {
        let parsed = parse_sender(rt);
        !parsed.registrable.is_empty()
            && parsed.registrable != sender.registrable
            && is_freemail_domain(&parsed.registrable)
    });
    if rt_free {
        push("reply_to_free");
    }

    if is_shouting_subject(msg.subject) {
        push("subj_shout");
    }
    if has_campaign_id_tag(msg.subject) {
        push("subj_id_tag");
    }

    slots.sort_unstable();
    slots.dedup();
}

fn is_cheap_promo_gtld(registrable: &str) -> bool {
    let Some(tld) = registrable.rsplit('.').next() else {
        return false;
    };
    matches!(
        tld,
        "biz"
            | "club"
            | "digital"
            | "guru"
            | "info"
            | "life"
            | "live"
            | "living"
            | "online"
            | "pro"
            | "shop"
            | "site"
            | "space"
            | "store"
            | "today"
            | "vip"
            | "website"
            | "work"
            | "world"
    )
}

fn is_shouting_subject(subject: &str) -> bool {
    let trimmed = subject.trim();
    if trimmed.starts_with('[') {
        return false;
    }
    let mut alpha = 0usize;
    let mut upper = 0usize;
    for c in trimmed.chars() {
        if c.is_alphabetic() {
            alpha += 1;
            if c.is_uppercase() {
                upper += 1;
            }
        }
    }
    alpha >= 8 && upper * 5 >= alpha * 3
}

fn has_campaign_id_tag(subject: &str) -> bool {
    let lower = subject.to_ascii_lowercase();
    lower.contains("| id:")
        || lower.contains("| ref:")
        || lower.contains("id#")
        || (lower.contains(" | ")
            && lower
                .rsplit_once(" | ")
                .is_some_and(|(_, tail)| tail.chars().filter(char::is_ascii_digit).count() >= 4))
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

    // 7. The owner's preferences take priority over both evasion signals and public wording.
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
        let bulk = msg.has_list_headers || extracted.links.unique_domains.len() > 1;
        // A contact form or service notice can sound like an offer. Keep the usual
        // threshold for link-free mail unless the sender is a public mailbox.
        let has_images = extracted.html.as_ref().is_some_and(|h| h.images > 0)
            || msg.attachments.iter().any(|a| a.is_inline_cid);
        let direct = !has_images
            && (!extracted.links.unique_domains.is_empty()
                || is_freemail_domain(&sender.registrable));
        (msg.body_present && reads_like_spam(&extracted.text.word_slots, bulk, direct))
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
    // Messages hiding more text than they display on screen are not honest first-party notices.
    if extracted
        .html
        .as_ref()
        .is_some_and(|h| h.hidden_text_bytes > h.visible_text.len().max(256))
    {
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
    // A linked bulk campaign on a promotional TLD can own every link it sends. Let the
    // newsletter check judge it. The domain or list headers alone never cause a fold.
    if msg.has_list_headers
        && !extracted.links.unique_domains.is_empty()
        && is_cheap_promo_gtld(reg)
    {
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
