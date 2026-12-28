//! Track 1 deterministic phishing, malware attachment, link mismatch, HTML form harvesting,
//! brand/correspondent BEC lookalike, and privacy-alias unexpected-domain rule engine.

use crate::html::HtmlFacts;
use crate::links::{
    MAX_URLS, ParsedSender, ParsedUrl, extract_claimed_domain_in_label, is_freemail_domain,
    parse_sender, parse_url, registrable_domain,
};
use crate::skeleton::{
    PROTECTED_BRANDS, detect_brand_impersonation, detect_link_brand_lookalike, is_lookalike_domain,
};
use crate::text::TextFacts;
use crate::types::{
    AttachmentMeta, CorrespondentOracle, GuardMessage, GuardReason, GuardReasonCode, MessageSource,
    PhishingAssessment, RiskLevel,
};

const EXECUTABLE_OR_MACRO_EXTS: &[&str] = &[
    "apk", "app", "bat", "cab", "cmd", "com", "cpl", "dll", "dmg", "docm", "dotm", "exe", "hta",
    "img", "iso", "jar", "js", "jse", "lnk", "mht", "mhtml", "msi", "msp", "one", "pif", "pkg",
    "potm", "ppam", "ppsm", "pptm", "ps1", "reg", "scr", "sct", "sh", "vb", "vbe", "vbs", "vhd",
    "vhdx", "wsf", "wsh", "xlam", "xlsm", "xltm",
];

const DECOY_INNER_EXTS: &[&str] = &[
    "csv", "doc", "docx", "gif", "jpeg", "jpg", "mp3", "mp4", "pdf", "png", "ppt", "pptx", "rtf",
    "txt", "wav", "webp", "xls", "xlsx",
];

const HTML_ATTACHMENT_EXTS: &[&str] = &["htm", "html", "shtml", "svg", "xhtml"];

/// Aggregated URL & domain facts across HTML anchors, form actions, meta refreshes, and text URLs.
#[derive(Clone, Debug, Default)]
pub struct LinkSummary {
    /// Deduplicated parsed URLs (up to [`MAX_URLS`]).
    pub urls: Vec<ParsedUrl>,
    /// Unique registrable target domains across all URLs.
    pub unique_domains: Vec<String>,
    /// First anchor `(claimed_domain, actual_registrable)` mismatch detected.
    pub first_mismatch: Option<(String, String)>,
    /// First bare IP URL host.
    pub first_ip_host: Option<String>,
    /// First Punycode URL host.
    pub first_punycode_host: Option<String>,
    /// Whether any URL used `user@host` userinfo spoofing.
    pub has_userinfo: bool,
    /// First URL shortener host.
    pub first_shortener: Option<String>,
    /// First free cloud host on a login/verify path.
    pub first_free_login_host: Option<String>,
    /// First external link visually mimicking the sender domain or a protected brand.
    pub first_lookalike_link: Option<(String, String)>,
    /// Count of links pointing to the sender's own registrable domain.
    pub links_to_sender: usize,
    /// Count of links pointing outside the sender's registrable domain.
    pub links_outside_sender: usize,
}

/// Collect and cross-check all hyperlinks in a message against the sender identity.
pub fn summarize_links(
    sender: &ParsedSender,
    html: Option<&HtmlFacts>,
    text: &TextFacts,
) -> LinkSummary {
    let mut out = LinkSummary::default();
    let mut seen_raw: Vec<String> = Vec::new();

    if let Some(h) = html {
        for anchor in &h.anchors {
            if let Some(target) = parse_url(&anchor.href) {
                if out.first_mismatch.is_none()
                    && let Some(claimed) = extract_claimed_domain_in_label(&anchor.label)
                    && !same_brand_or_registrable(&claimed, &target.registrable)
                {
                    out.first_mismatch = Some((claimed, target.registrable.clone()));
                }
                record_parsed_url(&mut out, &mut seen_raw, &anchor.href, target, sender);
            }
        }
        for url in h.form_actions.iter().chain(&h.meta_refresh_urls) {
            if let Some(target) = parse_url(url) {
                record_parsed_url(&mut out, &mut seen_raw, url, target, sender);
            }
        }
    }

    for url in &text.text_urls {
        if let Some(target) = parse_url(url) {
            record_parsed_url(&mut out, &mut seen_raw, url, target, sender);
        }
    }

    out
}

fn record_parsed_url(
    out: &mut LinkSummary,
    seen_raw: &mut Vec<String>,
    raw: &str,
    parsed: ParsedUrl,
    sender: &ParsedSender,
) {
    if out.urls.len() >= MAX_URLS || seen_raw.iter().any(|s| s == raw) {
        return;
    }
    seen_raw.push(raw.to_owned());

    if parsed.is_ip && out.first_ip_host.is_none() {
        out.first_ip_host = Some(parsed.host.clone());
    }
    if parsed.is_punycode && out.first_punycode_host.is_none() {
        out.first_punycode_host = Some(parsed.host.clone());
    }
    if parsed.has_userinfo {
        out.has_userinfo = true;
    }
    if parsed.is_shortener && out.first_shortener.is_none() {
        out.first_shortener = Some(parsed.host.clone());
    }
    if parsed.is_free_host && parsed.has_login_path && out.first_free_login_host.is_none() {
        out.first_free_login_host = Some(parsed.registrable.clone());
    }

    if !sender.registrable.is_empty() {
        if same_brand_or_registrable(&parsed.registrable, &sender.registrable) {
            out.links_to_sender += 1;
        } else {
            out.links_outside_sender += 1;
            if out.first_lookalike_link.is_none()
                && is_lookalike_domain(&parsed.registrable, &sender.registrable)
            {
                out.first_lookalike_link =
                    Some((parsed.registrable.clone(), sender.registrable.clone()));
            }
        }
    }

    if out.first_lookalike_link.is_none()
        && let Some(brand) = detect_link_brand_lookalike(&parsed.registrable)
    {
        out.first_lookalike_link = Some((parsed.registrable.clone(), brand.to_owned()));
    }

    if !out.unique_domains.contains(&parsed.registrable) {
        out.unique_domains.push(parsed.registrable.clone());
    }
    out.urls.push(parsed);
}

fn same_brand_or_registrable(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    PROTECTED_BRANDS
        .iter()
        .any(|brand| brand.domains.contains(&a) && brand.domains.contains(&b))
}

/// Evaluate Track 1 deterministic phishing, malware attachment, and BEC impersonation rules.
pub fn evaluate_phishing_rules(
    msg: &GuardMessage<'_>,
    sender: &ParsedSender,
    html: Option<&HtmlFacts>,
    text: &TextFacts,
    links: &LinkSummary,
    oracle: &dyn CorrespondentOracle,
    alias_unexpected_domain: bool,
) -> PhishingAssessment {
    let mut score: u16 = 0;
    let mut reasons: Vec<(u8, GuardReason)> = Vec::new();
    let is_known_sender = !sender.address.is_empty()
        && (oracle.is_trusted_contact(&sender.address)
            || oracle.is_previous_correspondent(&sender.address));
    let sender_authenticated = match msg.auth.source {
        MessageSource::DmsgInternal | MessageSource::PqmailExternal => {
            msg.auth.crypto_signature_verified
                && !msg.auth.outer_from_mismatch
                && !msg.auth.resealed_forward
        }
        MessageSource::SmtpInbound => {
            msg.auth.author_pass == Some(true) && msg.auth.dmarc_pass != Some(false)
        }
        MessageSource::LegacyLetter => true,
    };

    // 1. Attachment checks (executables & double extensions ALWAYS fire; HTML/SVG exempts inline `cid:` parts).
    check_attachments(msg.attachments, &mut score, &mut reasons);

    // 2. Link text domain mismatch (`<a href="http://evil">https://paypal.com</a>` or `<img alt>`).
    if let Some((claimed, actual)) = &links.first_mismatch {
        score += 55;
        reasons.push((
            95,
            GuardReason::new(GuardReasonCode::LinkTextMismatch, [claimed, actual]),
        ));
    }

    // 3. Bare IP literal and userinfo `@` links.
    if let Some(ip_host) = &links.first_ip_host {
        score += 50;
        reasons.push((
            92,
            GuardReason::new(GuardReasonCode::LinkIpAddress, [ip_host]),
        ));
    }
    if links.has_userinfo {
        score += 50;
        reasons.push((
            91,
            GuardReason::new(GuardReasonCode::LinkUserinfoSpoof, [] as [&str; 0]),
        ));
    }

    // 4. HTML credential harvesting (`<input type="password">`, external `<form>`, `<meta refresh>`).
    if let Some(h) = html {
        if h.password_inputs > 0 {
            score += 60;
            reasons.push((
                96,
                GuardReason::new(GuardReasonCode::HtmlPasswordForm, [] as [&str; 0]),
            ));
        } else if h.forms > 0 {
            let external_action = h.form_actions.iter().any(|act| {
                parse_url(act).is_some_and(|u| {
                    sender.registrable.is_empty()
                        || !same_brand_or_registrable(&u.registrable, &sender.registrable)
                })
            });
            if external_action || h.form_actions.is_empty() {
                score += 35;
                reasons.push((
                    75,
                    GuardReason::new(GuardReasonCode::HtmlExternalForm, [] as [&str; 0]),
                ));
            }
        }
        if h.meta_refreshes > 0 {
            score += 35;
            reasons.push((
                74,
                GuardReason::new(GuardReasonCode::HtmlMetaRefresh, [] as [&str; 0]),
            ));
        }
        if h.hidden_elements >= 3
            && h.hidden_text_bytes >= 64
            && (links.links_outside_sender > 0 || text.credential_hits > 0)
        {
            score += 25;
            reasons.push((
                60,
                GuardReason::new(GuardReasonCode::HtmlHiddenDeception, [] as [&str; 0]),
            ));
        }
    }

    // 5. Personal correspondent lookalike domain (BEC cousin/homograph attack).
    if !(is_known_sender && sender_authenticated)
        && !sender.registrable.is_empty()
        && let Some(known_domain) = oracle.find_lookalike_correspondent_domain(&sender.registrable)
    {
        score += 60;
        reasons.push((
            94,
            GuardReason::new(
                GuardReasonCode::LookalikeCorrespondentDomain,
                [&sender.registrable, &known_domain],
            ),
        ));
    }

    // 6. Protected brand impersonation (display name or sender domain lookalike).
    if let Some((brand_label, actual_dom)) = detect_brand_impersonation(sender) {
        score += 50;
        reasons.push((
            90,
            GuardReason::new(
                GuardReasonCode::BrandImpersonation,
                [brand_label, actual_dom.as_str()],
            ),
        ));
    }

    // 7. External link visually mimicking a brand or the sender's domain (e.g. `metamask-sync.pages.dev`).
    if let Some((fake_link_dom, target_name)) = &links.first_lookalike_link {
        score += 50;
        reasons.push((
            89,
            GuardReason::new(
                GuardReasonCode::LinkResemblesTarget,
                [fake_link_dom, target_name],
            ),
        ));
    }

    // 8. Display name embeds a different email address than actual sender.
    if display_name_embeds_other_email(&sender.display_name, &sender.address) {
        score += 40;
        reasons.push((
            82,
            GuardReason::new(GuardReasonCode::AddressInDisplayName, [&sender.address]),
        ));
    }

    // 9. Punycode links & mixed-script homographs.
    if let Some(puny_host) = &links.first_punycode_host {
        score += 35;
        reasons.push((
            78,
            GuardReason::new(GuardReasonCode::LinkPunycode, [puny_host]),
        ));
    }
    if text.mixed_script_words > 0 {
        score += 35;
        reasons.push((
            77,
            GuardReason::new(GuardReasonCode::MixedScriptHomograph, [] as [&str; 0]),
        ));
    }

    // 10. Free cloud host login page or URL shortener paired with credential/urgency lures.
    let has_lure = text.credential_hits > 0 || text.urgency_hits > 0;
    if !(is_known_sender && sender_authenticated) {
        if let Some(free_host) = &links.first_free_login_host {
            score += if has_lure { 45 } else { 30 };
            reasons.push((
                80,
                GuardReason::new(GuardReasonCode::LinkFreeHostLogin, [free_host]),
            ));
        }
        if let Some(short_host) = &links.first_shortener
            && has_lure
        {
            score += 30;
            reasons.push((
                68,
                GuardReason::new(GuardReasonCode::LinkShortenerToLogin, [short_host]),
            ));
        }
    }

    // 11. Reply-To diverting corporate/non-freemail sender to an unrelated freemail account.
    if !(is_known_sender && sender_authenticated)
        && !sender.registrable.is_empty()
        && !is_freemail_domain(&sender.registrable)
    {
        for rt in msg.reply_to {
            let parsed_rt = parse_sender(rt);
            if !parsed_rt.registrable.is_empty()
                && parsed_rt.registrable != sender.registrable
                && is_freemail_domain(&parsed_rt.registrable)
            {
                score += if has_lure { 35 } else { 25 };
                reasons.push((
                    70,
                    GuardReason::new(
                        GuardReasonCode::ReplyToUnrelatedFreemail,
                        [&parsed_rt.registrable],
                    ),
                ));
                break;
            }
        }
    }

    // 12. Privacy alias unexpected new domain + external link, attachment, or credential lure.
    if alias_unexpected_domain
        && (!links.urls.is_empty() || !msg.attachments.is_empty() || has_lure)
    {
        let alias_label = msg.rcpt_to.unwrap_or("");
        score += if has_lure { 45 } else { 30 };
        reasons.push((
            84,
            GuardReason::new(
                GuardReasonCode::AliasUnexpectedDomain,
                [alias_label, sender.registrable.as_str()],
            ),
        ));
    }

    // 13. Amplify when inbound DMARC explicitly failed or MX reported DNSBL hits alongside risk signals.
    if msg.auth.dmarc_pass == Some(false) && (score > 0 || has_lure) {
        score += 30;
        reasons.push((
            76,
            GuardReason::new(GuardReasonCode::DmarcFailed, [&sender.address]),
        ));
    }
    if msg.auth.mx_dnsbl_hits > 0 {
        score += u16::from(msg.auth.mx_dnsbl_hits.min(3)) * 20;
        reasons.push((
            72,
            GuardReason::new(GuardReasonCode::MxBlocklistHit, [] as [&str; 0]),
        ));
    }
    if msg.auth.outer_from_mismatch || msg.auth.resealed_forward {
        score = score.max(55);
    }

    reasons.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut final_reasons = Vec::with_capacity(reasons.len().min(6));
    for (_, r) in reasons {
        if final_reasons.len() >= 6 {
            break;
        }
        if !final_reasons
            .iter()
            .any(|existing: &GuardReason| existing.code == r.code)
        {
            final_reasons.push(r);
        }
    }

    let capped = score.min(100) as u8;
    let level = match capped {
        45..=100 => RiskLevel::High,
        25..=44 => RiskLevel::Medium,
        10..=24 => RiskLevel::Low,
        _ => RiskLevel::None,
    };

    PhishingAssessment {
        level,
        score: capped,
        reasons: final_reasons,
    }
}

fn check_attachments(
    attachments: &[AttachmentMeta<'_>],
    score: &mut u16,
    reasons: &mut Vec<(u8, GuardReason)>,
) {
    for att in attachments {
        let lower_name = att.filename.trim().to_ascii_lowercase();
        let parts: Vec<&str> = lower_name.split('.').filter(|p| !p.is_empty()).collect();
        let ext = parts.last().copied().unwrap_or("");
        let prev_ext = if parts.len() >= 3 {
            Some(parts[parts.len() - 2])
        } else {
            None
        };

        let is_exec = EXECUTABLE_OR_MACRO_EXTS
            .iter()
            .any(|e| e.eq_ignore_ascii_case(ext));
        let base_mime = att
            .content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let is_html_ext = HTML_ATTACHMENT_EXTS.binary_search(&ext).is_ok()
            || matches!(
                base_mime.as_str(),
                "text/html" | "application/xhtml+xml" | "image/svg+xml"
            );

        if let Some(inner) = prev_ext
            && DECOY_INNER_EXTS.binary_search(&inner).is_ok()
            && (is_exec || (is_html_ext && !att.is_inline_cid))
        {
            *score += 65;
            reasons.push((
                99,
                GuardReason::new(GuardReasonCode::DoubleExtensionAttachment, [att.filename]),
            ));
            continue;
        }

        if is_exec {
            *score += 55;
            reasons.push((
                98,
                GuardReason::new(GuardReasonCode::RiskyExecutableAttachment, [att.filename]),
            ));
            continue;
        }

        // Standalone non-inline `.html` / `.svg` attachments are classic phishing credential forms,
        // whereas inline `cid:` SVG signature icons are exempt (`!att.is_inline_cid`).
        if is_html_ext && !att.is_inline_cid {
            *score += 45;
            reasons.push((
                88,
                GuardReason::new(GuardReasonCode::HtmlAttachment, [att.filename]),
            ));
        }
    }
}

fn display_name_embeds_other_email(display_name: &str, actual_address: &str) -> bool {
    if display_name.is_empty() || !display_name.contains('@') {
        return false;
    }
    display_name
        .split(|c: char| c.is_whitespace() || "<>()[]\",;:'".contains(c))
        .any(|tok| {
            let clean = tok.trim_matches(['.', '@']).to_ascii_lowercase();
            clean.contains('@')
                && registrable_domain(clean.rsplit_once('@').map_or("", |(_, d)| d)).contains('.')
                && clean != actual_address
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_tables_are_strictly_sorted() {
        assert!(DECOY_INNER_EXTS.windows(2).all(|w| w[0] < w[1]));
        assert!(HTML_ATTACHMENT_EXTS.windows(2).all(|w| w[0] < w[1]));
    }
}
