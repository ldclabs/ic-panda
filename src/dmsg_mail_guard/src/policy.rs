//! Policy fusion engine combining Track 1 deterministic phishing rules, the Domain-Self-Consistent
//! Transactional Guardrail, Correspondent trust, L3 edge reputation, and CRDT online learning.

use crate::html::{HtmlFacts, read_html};
use crate::links::{
    ParsedSender, is_builtin_dmarc_trusted, is_cheap_promo_gtld, is_freemail_domain,
    is_high_abuse_gtld, normalize_email_address, parse_sender,
};
use crate::online::{MailGuardStateV1, OwnerScore, SketchFeatures, build_sketch_features};
use crate::prior::{reads_like_self_consistent_spam, reads_like_spam_full};
use crate::rules::{LinkSummary, evaluate_phishing_rules, summarize_links};
use crate::skeleton::{is_bait_domain, primary_domain_label};
use crate::text::{
    TextFacts, analyze_text_ignoring, count_homograph_words, disguised_word, normalize,
};
use crate::types::{
    CorrespondentOracle, ENGINE_REV, FeedbackLabel, GuardMessage, GuardReason, GuardReasonCode,
    GuardVerdict, MessageSource, PhishingAssessment, RiskLevel, SpamAssessment, VERDICT_VERSION,
};

/// Bit indices of the 24 document-level dense calibration features in `DMG3`.
pub const DENSE_ABUSE_GTLD: u32 = 1 << 0;
pub const DENSE_PROMO_GTLD: u32 = 1 << 1;
pub const DENSE_LINK_ABUSE_OR_PROMO_GTLD: u32 = 1 << 2;
pub const DENSE_FREEMAIL_HTML_EXT: u32 = 1 << 3;
pub const DENSE_FREEMAIL_UNLINKED: u32 = 1 << 4;
pub const DENSE_REPLY_TO_FREEMAIL_DIFF: u32 = 1 << 5;
pub const DENSE_REPLY_TO_OTHER_DOMAIN: u32 = 1 << 6;
pub const DENSE_FAKE_REPLY_SUBJECT: u32 = 1 << 7;
pub const DENSE_OFF_PLATFORM_CONTACT: u32 = 1 << 8;
pub const DENSE_OFF_PLATFORM_NO_LINK: u32 = 1 << 9;
pub const DENSE_SHORTENER: u32 = 1 << 10;
pub const DENSE_IMG_ONLY: u32 = 1 << 11;
pub const DENSE_HEAVY_IMG_GRID: u32 = 1 << 12;
pub const DENSE_HIDDEN_PROSE: u32 = 1 << 13;
pub const DENSE_HIDDEN_HEAVY: u32 = 1 << 14;
pub const DENSE_TRACKING_B64_PHP: u32 = 1 << 15;
pub const DENSE_SUBJ_SHOUT: u32 = 1 << 16;
pub const DENSE_SUBJ_ID_TAG: u32 = 1 << 17;
pub const DENSE_SUBJ_CLICKBAIT: u32 = 1 << 18;
pub const DENSE_GENERATED_SENDER: u32 = 1 << 19;
pub const DENSE_CRYPTO_DEMAND: u32 = 1 << 20;
pub const DENSE_SCAM_SOLICITATION: u32 = 1 << 21;
pub const DENSE_EDGE_HELO_OR_PTR: u32 = 1 << 22;
pub const DENSE_SELF_DOMAIN_LINKS: u32 = 1 << 23;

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
    /// 24-bit document-level structural feature mask (undiluted by body word count).
    pub dense_mask: u32,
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
    let dense_mask = compute_dense_mask(msg, &sender, html.as_ref(), &links, &text);

    ExtractedMessage {
        sender,
        html,
        text,
        links,
        dense_mask,
    }
}

/// Build the 24-bit document-level dense structural mask for `DMG3`.
fn compute_dense_mask(
    msg: &GuardMessage<'_>,
    sender: &ParsedSender,
    html: Option<&HtmlFacts>,
    links: &LinkSummary,
    text: &TextFacts,
) -> u32 {
    let mut mask = 0u32;
    let freemail = !sender.registrable.is_empty() && is_freemail_domain(&sender.registrable);

    if !sender.registrable.is_empty() {
        if is_high_abuse_gtld(&sender.registrable) {
            mask |= DENSE_ABUSE_GTLD;
        } else if is_cheap_promo_gtld(&sender.registrable) {
            mask |= DENSE_PROMO_GTLD;
        }
        if freemail {
            if html.is_some() && links.links_outside_sender > 0 {
                mask |= DENSE_FREEMAIL_HTML_EXT;
            }
            if links.unique_domains.is_empty()
                && (text.off_platform_contact
                    || (!msg.has_thread_headers && has_fake_reply_prefix(msg.subject)))
            {
                mask |= DENSE_FREEMAIL_UNLINKED;
            }
        } else if !links.unique_domains.is_empty() && links.links_outside_sender == 0 {
            mask |= DENSE_SELF_DOMAIN_LINKS;
        }
    }

    if links.has_abuse_or_promo_link {
        mask |= DENSE_LINK_ABUSE_OR_PROMO_GTLD;
    }
    if links.first_shortener.is_some() {
        mask |= DENSE_SHORTENER;
    }
    if links.has_b64_or_php_tracker {
        mask |= DENSE_TRACKING_B64_PHP;
    }

    for rt in msg.reply_to {
        let parsed = parse_sender(rt);
        if !parsed.registrable.is_empty() && parsed.registrable != sender.registrable {
            if is_freemail_domain(&parsed.registrable) {
                mask |= DENSE_REPLY_TO_FREEMAIL_DIFF;
            } else {
                mask |= DENSE_REPLY_TO_OTHER_DOMAIN;
            }
        }
    }

    if !msg.has_thread_headers && has_fake_reply_prefix(msg.subject) {
        mask |= DENSE_FAKE_REPLY_SUBJECT;
    }
    if text.off_platform_contact {
        mask |= DENSE_OFF_PLATFORM_CONTACT;
        if links.unique_domains.is_empty() {
            mask |= DENSE_OFF_PLATFORM_NO_LINK;
        }
    }
    if text.crypto_demand {
        mask |= DENSE_CRYPTO_DEMAND;
    }
    if text.scam_solicitation && !msg.has_list_headers {
        mask |= DENSE_SCAM_SOLICITATION;
    }

    if let Some(h) = html {
        if h.images >= 1 && text.body_word_count < 18 {
            mask |= DENSE_IMG_ONLY;
        }
        if h.images >= 6 && links.total_links >= 4 {
            mask |= DENSE_HEAVY_IMG_GRID;
        }
        // Honest modern responsive HTML templates hide a short preview preheader (100-350 bytes).
        // Only count hidden passages when they rival or exceed visible prose across multiple elements.
        let vis_len = h.visible_text.len();
        if h.hidden_elements >= 3
            && h.hidden_text_bytes >= 600
            && h.hidden_text_bytes * 2 >= vis_len
        {
            mask |= DENSE_HIDDEN_PROSE;
        }
        if h.hidden_elements >= 4 && h.hidden_text_bytes >= 1_200 && h.hidden_text_bytes >= vis_len
        {
            mask |= DENSE_HIDDEN_HEAVY;
        }
    }

    if is_shouting_subject(msg.subject) {
        mask |= DENSE_SUBJ_SHOUT;
    }
    if has_campaign_id_tag(msg.subject) {
        mask |= DENSE_SUBJ_ID_TAG;
    }
    if is_clickbait_subject(msg.subject) {
        mask |= DENSE_SUBJ_CLICKBAIT;
    }
    if looks_like_generated_sender(msg.from, sender, freemail) {
        mask |= DENSE_GENERATED_SENDER;
    }
    if msg.auth.helo_suspect || msg.auth.ptr_missing {
        mask |= DENSE_EDGE_HELO_OR_PTR;
    }

    mask
}

fn has_fake_reply_prefix(subject: &str) -> bool {
    let trimmed = subject.trim_start();
    for prefix in ["re:", "fw:", "fwd:", "回复:", "回复：", "转发:", "转发："] {
        if trimmed.len() > prefix.len()
            && trimmed
                .get(..prefix.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
        {
            return true;
        }
    }
    false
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

fn is_clickbait_subject(subject: &str) -> bool {
    let s = subject.trim();
    if s.contains("!?") || s.contains("?!") || s.contains("!!!") {
        return true;
    }
    let quoted =
        (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('“') && s.ends_with('”'));
    quoted && s.split_whitespace().count() >= 5
}

fn looks_like_generated_sender(raw_from: &str, sender: &ParsedSender, freemail: bool) -> bool {
    if sender.registrable.is_empty() {
        return false;
    }
    let dom_digits = primary_domain_label(&sender.registrable)
        .bytes()
        .filter(u8::is_ascii_digit)
        .count();
    if dom_digits >= 3 {
        return true;
    }
    let trailing_digits = sender
        .local
        .bytes()
        .rev()
        .take_while(u8::is_ascii_digit)
        .count();
    if freemail && trailing_digits >= 4 && sender.local.bytes().any(|b| b.is_ascii_alphabetic()) {
        let suffix = &sender.local[sender.local.len() - trailing_digits..];
        let looks_like_year =
            trailing_digits == 4 && (suffix.starts_with("19") || suffix.starts_with("20"));
        if !looks_like_year {
            return true;
        }
    }
    // Mixed-case random local-part in raw `From` header (e.g. `rwfKqQD@happyfind.biz`).
    let addr_part = if let (Some(lt), Some(gt)) = (raw_from.rfind('<'), raw_from.rfind('>'))
        && lt < gt
    {
        &raw_from[lt + 1..gt]
    } else {
        raw_from
    };
    if let Some((raw_local, _)) = addr_part.trim().rsplit_once('@')
        && (6..=20).contains(&raw_local.len())
        && raw_local.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        let transitions = raw_local
            .as_bytes()
            .windows(2)
            .filter(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase())
            .count();
        if transitions >= 2 {
            return true;
        }
    }
    false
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
    // Protects legitimate verification codes, receipts, and e-invoices from unknown startups & Chinese merchants,
    // while yielding when an unknown self-hosted domain sends prose above the extreme dual-head spam ceiling.
    if protected {
        let bps = online_score.map_or(0, |s| s.bps);
        if !builtin_dmarc_trusted
            && msg.body_present
            && !online_score.is_some_and(|s| s.wanted)
            && reads_like_self_consistent_spam(
                &extracted.text.word_slots,
                &extracted.text.body_unigram_seq,
                extracted.dense_mask,
            )
        {
            return SpamAssessment {
                level: RiskLevel::Medium,
                probability_bps: bps.max(9_000),
                flagged: true,
                protected_known_or_transactional: false,
                reasons: vec![GuardReason::new(
                    GuardReasonCode::SpamWording,
                    [] as [&str; 0],
                )],
            };
        }
        return SpamAssessment {
            level: RiskLevel::None,
            probability_bps: bps.min(4_500),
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

    // 7. Edge blocklist hits, evasion signals, and the `DMG3` statistical model (unless overridden by owner votes).
    let blocklisted = (msg.auth.mx_dnsbl_hits >= 2 || msg.auth.mx_uri_dnsbl_hits >= 1)
        .then(|| GuardReason::new(GuardReasonCode::MxBlocklistHit, [] as [&str; 0]));
    let evasion = blocklisted.or_else(|| {
        [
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
        .find_map(|(code, found)| Some(GuardReason::new(code, [found.as_ref()?])))
    });
    let reason = evasion.or_else(|| {
        if msg.body_present && is_direct_scam_copy(msg, extracted) {
            return Some(GuardReason::new(
                GuardReasonCode::SpamWording,
                [] as [&str; 0],
            ));
        }
        let bulk = msg.has_list_headers || extracted.links.unique_domains.len() > 1;
        // A contact form or service notice can sound like an offer. Keep the usual
        // threshold for link-free mail unless the sender is a public mailbox or diverts off-platform.
        let has_images = extracted.html.as_ref().is_some_and(|h| h.images > 0)
            || msg.attachments.iter().any(|a| a.is_inline_cid);
        let direct = !has_images
            && (!extracted.links.unique_domains.is_empty()
                || is_freemail_domain(&sender.registrable)
                || extracted.text.off_platform_contact);
        let nrd = msg.auth.domain_age_days.is_some_and(|d| d < 14);
        (msg.body_present
            && reads_like_spam_full(
                &extracted.text.word_slots,
                &extracted.text.body_unigram_seq,
                extracted.dense_mask,
                bulk,
                direct,
                nrd,
            ))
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

/// True when an external authenticated email is structurally self-consistent as a 1:1 transactional notice:
/// - `author_pass == true` and `dmarc_pass != Some(false)`
/// - Clean L3 edge telemetry (no DNSBL/URI-DNSBL hits, no `< 14d` NRD, no missing PTR or bare-IP/single-label HELO)
/// - Zero deterministic phishing score and no explicit scam/extortion/off-platform-harvesting copy
/// - Not sent from a consumer freemail domain, high-abuse disposable gTLD, or multi-keyword bait domain
/// - Not a linked bulk mailing-list campaign (`List-Unsubscribe` + links are evaluated by the Stage-2 bulk head)
/// - Every hyperlink (0 or more) and `Reply-To` resolves strictly to the sender's own registrable domain.
pub fn is_domain_self_consistent_transactional(
    msg: &GuardMessage<'_>,
    extracted: &ExtractedMessage,
    phishing: &PhishingAssessment,
) -> bool {
    if msg.auth.author_pass != Some(true) || msg.auth.dmarc_pass == Some(false) {
        return false;
    }
    if msg.auth.mx_dnsbl_hits > 0
        || msg.auth.mx_uri_dnsbl_hits > 0
        || msg.auth.domain_age_days.is_some_and(|d| d < 14)
        || msg.auth.ptr_missing
        || msg.auth.helo_suspect
    {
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
    if phishing.score > 0
        || is_direct_scam_copy(msg, extracted)
        || extracted.text.crypto_demand
        || (extracted.text.off_platform_contact && extracted.links.unique_domains.is_empty())
    {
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
    // newsletter check judge it, while leaving first-party `.com`/`.org`/country newsletters intact.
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

fn is_direct_scam_copy(msg: &GuardMessage<'_>, extracted: &ExtractedMessage) -> bool {
    extracted.text.scam_solicitation
        && !msg.has_list_headers
        && extracted.text.body_word_count <= 240
}
