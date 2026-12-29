//! Policy fusion engine combining Track 1 deterministic phishing rules, the Domain-Self-Consistent
//! Transactional Guardrail, Correspondent trust, CRDT online learning, and optional `DMG1` priors.

use crate::html::{HtmlFacts, scan_html, scan_shown_html};
use crate::links::{
    ParsedSender, is_builtin_dmarc_trusted, is_freemail_domain, is_high_abuse_gtld,
    normalize_email_address, parse_sender,
};
use crate::model::DmgModel;
use crate::online::{MailGuardStateV1, SketchFeatures, build_sketch_features};
use crate::rules::{LinkSummary, evaluate_phishing_rules, summarize_links};
use crate::skeleton::is_bait_domain;
use crate::text::{TextFacts, analyze_text, count_homograph_words, normalize};
use crate::types::{
    CorrespondentOracle, ENGINE_REV, FeedbackLabel, GuardMessage, GuardReason, GuardReasonCode,
    GuardVerdict, MessageSource, PhishingAssessment, RiskLevel, SpamAssessment, VERDICT_VERSION,
};

/// Native dense feature dimension (artifact-free structural features) for Phase 2 `DMG1` models.
pub const NATIVE_DENSE_DIM: usize = 24;

/// Prepared intermediate facts extracted in a single pass from a [`GuardMessage`].
pub struct ExtractedMessage {
    /// Parsed RFC 5322 visible sender.
    pub sender: ParsedSender,
    /// Optional raw HTML structural scan.
    pub html: Option<HtmlFacts>,
    /// Full-text NFKC scan and tokens.
    pub text: TextFacts,
    /// Cross-checked hyperlink summary.
    pub links: LinkSummary,
}

/// Run the single-pass anti-evasion extractors on `msg`.
pub fn extract_message(msg: &GuardMessage<'_>) -> ExtractedMessage {
    let sender = parse_sender(msg.from);
    // Detect markup placed inside plain text when `raw_html` is omitted.
    let inferred_html = match msg.raw_html {
        Some(h) if !h.trim().is_empty() => Some(h),
        _ if looks_like_inline_html(msg.text) => Some(msg.text),
        _ => None,
    };

    let html = inferred_html.map(scan_html);
    let shown = msg.shown_html.map(scan_shown_html);
    // The reader drops the sender's styles, so its copy decides what is visible.
    let visible = shown
        .as_ref()
        .or(html.as_ref())
        .map_or("", |facts| facts.visible_text.as_str());
    let visible_body = if visible.is_empty() {
        std::borrow::Cow::Borrowed(msg.text)
    } else if msg.text.trim().is_empty() || inferred_html == Some(msg.text) {
        std::borrow::Cow::Borrowed(visible)
    } else {
        std::borrow::Cow::Owned(format!("{visible}\n{}", msg.text))
    };

    let own_address = msg
        .rcpt_to
        .and_then(normalize_email_address)
        .unwrap_or_default();
    let mut text = analyze_text(msg.subject, &visible_body, &own_address);
    text.mixed_script_words = text
        .mixed_script_words
        .saturating_add(count_homograph_words(&normalize(&sender.display_name)));
    let links = summarize_links(&sender, &own_address, shown.as_ref(), html.as_ref(), &text);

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

/// Compute the full two-track [`GuardVerdict`] for `msg`.
pub fn evaluate_with_context(
    msg: &GuardMessage<'_>,
    oracle: &dyn CorrespondentOracle,
    online_state: Option<(&MailGuardStateV1, &[u8; 16])>,
    email_id: Option<&str>,
    pretrained_model: Option<&DmgModel>,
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
        pretrained_model,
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

#[allow(clippy::too_many_arguments)]
fn evaluate_spam_track(
    msg: &GuardMessage<'_>,
    extracted: &ExtractedMessage,
    phishing: &PhishingAssessment,
    oracle: &dyn CorrespondentOracle,
    online_state: Option<(&MailGuardStateV1, &[u8; 16])>,
    user_verdict: Option<FeedbackLabel>,
    pretrained_model: Option<&DmgModel>,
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
        state.score_spam_with_protection(&sketch, protected)
    });

    // If the user explicitly trained their personal learner to dislike this sender/template, honor it!
    if let Some((bps, true)) = online_score {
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
            probability_bps: online_score.map_or(0, |(b, _)| b.min(4_500)),
            flagged: false,
            protected_known_or_transactional: true,
            reasons: Vec::new(),
        };
    }

    // 6. Native `dmsg-email/1` and verified `PQMail/1` short messages never cold-start trigger generic spam models.
    if matches!(
        msg.auth.source,
        MessageSource::DmsgInternal | MessageSource::PqmailExternal
    ) && sender_authenticated
    {
        return SpamAssessment {
            level: RiskLevel::None,
            probability_bps: online_score.map_or(0, |(b, _)| b),
            flagged: false,
            protected_known_or_transactional: false,
            reasons: Vec::new(),
        };
    }

    // 7. Optional Phase 2 `DMG1` statistical cold-start model (when provided and body present).
    if msg.body_present
        && let Some(model) = pretrained_model
    {
        let dense = build_native_dense_features(msg, extracted);
        let pred = model.predict(&dense, &extracted.text.dmg_slots);
        // Combine with personal learner log-odds if available without flagging.
        let combined_bps = match online_score {
            Some((user_bps, false)) if user_bps < 3_500 => {
                // Personal learner recognizes similar mail as ham -> damp cold-start false alarm!
                (u32::from(pred.probability_bps) * u32::from(user_bps) / 5_000).min(10_000) as u16
            }
            _ => pred.probability_bps,
        };
        let threshold_bps = (model.threshold() * 10_000.0).round() as u16;
        let flagged = combined_bps >= threshold_bps;
        let mut reasons = Vec::new();
        if flagged {
            reasons.push(GuardReason::new(
                GuardReasonCode::StatisticalSpamModel,
                [] as [&str; 0],
            ));
        }
        return SpamAssessment {
            level: if flagged {
                RiskLevel::Medium
            } else if combined_bps >= 7_500 {
                RiskLevel::Low
            } else {
                RiskLevel::None
            },
            probability_bps: combined_bps,
            flagged,
            protected_known_or_transactional: false,
            reasons,
        };
    }

    let bps = online_score.map_or(0, |(b, _)| b);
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

/// Artifact-free 24-dimensional structural feature vector for Phase 2 `DMG1` models
/// (deliberately excludes raw `text_length`, `subject_length`, and `html_comments`).
pub fn build_native_dense_features(
    msg: &GuardMessage<'_>,
    extracted: &ExtractedMessage,
) -> [f32; NATIVE_DENSE_DIM] {
    let l = &extracted.links;
    let t = &extracted.text;
    let s = &extracted.sender;
    let h = extracted.html.as_ref();

    let dmarc_state = match msg.auth.dmarc_pass {
        Some(true) => 0.0,
        None if msg.auth.author_pass == Some(true) => 0.2,
        None => 0.5,
        Some(false) => 1.0,
    };

    [
        l.urls.len() as f32,
        l.unique_domains.len() as f32,
        f32::from(u8::from(l.first_ip_host.is_some())),
        f32::from(u8::from(l.first_punycode_host.is_some())),
        f32::from(u8::from(l.has_userinfo)),
        f32::from(u8::from(l.first_shortener.is_some())),
        f32::from(u8::from(l.first_free_login_host.is_some())),
        f32::from(u8::from(l.first_mismatch.is_some())),
        f32::from(u8::from(l.first_lookalike_link.is_some())),
        l.links_outside_sender as f32,
        l.links_to_sender as f32,
        f32::from(u8::from(is_freemail_domain(&s.registrable))),
        f32::from(u8::from(is_high_abuse_gtld(&s.registrable))),
        f32::from(u8::from(is_bait_domain(&s.registrable))),
        dmarc_state,
        f32::from(msg.auth.mx_dnsbl_hits),
        f32::from(u8::from(msg.has_list_headers)),
        t.upper_share,
        f32::from(t.urgency_hits),
        f32::from(t.credential_hits),
        f32::from(t.invisible_chars),
        f32::from(t.mixed_script_words),
        h.map_or(f32::NAN, |x| f32::from(x.hidden_elements)),
        h.map_or(f32::NAN, |x| f32::from(x.password_inputs + x.forms)),
    ]
}

fn looks_like_inline_html(text: &str) -> bool {
    let sample = &text[..text.floor_char_boundary(4096)];
    let lower = sample.to_ascii_lowercase();
    (lower.contains("<html")
        || lower.contains("<body")
        || lower.contains("<div")
        || lower.contains("<table")
        || lower.contains("<a ")
        || lower.contains("<form"))
        && (lower.contains("</") || lower.contains("<br"))
}
