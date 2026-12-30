//! Track 1 deterministic phishing, malware attachment, link mismatch, HTML form harvesting,
//! brand/correspondent BEC lookalike, and privacy-alias unexpected-domain rule engine.

use crate::html::{HtmlAnchor, HtmlFacts};
use crate::identity::{borrowed_name, names_domain};
use crate::links::{
    ParsedSender, ParsedUrl, is_builtin_dmarc_trusted, is_exact_freemail_domain,
    is_free_cloud_host, is_freemail_domain, is_high_abuse_gtld, is_opaque_redirector,
    is_private_ip, link_destination, parse_bare_url, parse_link, parse_sender, parse_url,
    percent_decode, registrable_domain,
};
use crate::skeleton::{
    DomainLook, PROTECTED_BRANDS, detect_brand_impersonation, is_brand_domain, is_invisible_char,
    passes_for_latin, primary_domain_label,
};
use crate::text::{TextFacts, extract_urls, is_cjk_char, is_url_delimiter};
use crate::types::{
    AttachmentMeta, CorrespondentOracle, GuardMessage, GuardReason, GuardReasonCode,
    PhishingAssessment, RiskLevel,
};
use std::collections::{HashMap, HashSet};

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

const ARCHIVE_EXTS: &[&str] = &[
    "7z", "ace", "arj", "bz2", "gz", "rar", "tar", "tbz2", "tgz", "txz", "xz", "zip",
];

/// Domains that lead to one another, besides those of the protected brands.
const SAME_OWNER: &[&[&str]] = &[
    &["discord.com", "discord.gg"],
    &["facebook.com", "fb.com", "fb.me"],
    &["linkedin.com", "lnkd.in"],
    &["notion.com", "notion.so"],
    &["t.me", "telegram.me", "telegram.org"],
    &["t.co", "twitter.com", "x.com"],
    &["wa.me", "whatsapp.com"],
    &["zoom.com", "zoom.us"],
];

/// Aggregated URL & domain facts across HTML anchors, form actions, meta refreshes, and text URLs.
#[derive(Clone, Debug, Default)]
pub struct LinkSummary {
    /// Unique registrable target domains across all URLs.
    pub unique_domains: Vec<String>,
    /// First anchor `(claimed_domain, actual_registrable)` mismatch detected.
    pub first_mismatch: Option<(String, String)>,
    /// First bare public IP URL host.
    pub first_ip_host: Option<String>,
    /// First Punycode URL host that can be taken for a Latin one.
    pub first_punycode_host: Option<String>,
    /// Whether any URL used `user@host` userinfo spoofing.
    pub has_userinfo: bool,
    /// First host of a URL shortener, other than the sender's own.
    pub first_shortener: Option<String>,
    /// First free cloud host, other than the sender's own, on a login/verify path.
    pub first_free_login_host: Option<String>,
    /// First host of a web page kept in online file storage.
    pub first_stored_page_host: Option<String>,
    /// First external link visually mimicking the sender domain or a protected brand.
    pub first_lookalike_link: Option<(String, String)>,
    /// First host given the reader's address in a link's fragment.
    pub first_addressed_host: Option<String>,
    /// Count of links pointing outside the sender's registrable domain.
    pub links_outside_sender: usize,
    /// Total distinct links inspected across HTML and plain text.
    pub total_links: usize,
    /// True when at least one external link uses a high-abuse or promotional snowshoe gTLD.
    pub has_abuse_or_promo_link: bool,
    /// True when a link carries snowshoe PHP or base64-JSON tracking payloads (`?id=eyJ`, `oneclick.php`).
    pub has_b64_or_php_tracker: bool,
}

/// Collect and cross-check all hyperlinks in a message against the sender identity. `own_address` is the
/// reader's, or empty.
pub fn summarize_links(
    sender: &ParsedSender,
    proven: bool,
    own_address: &str,
    html: Option<&HtmlFacts>,
    text: &TextFacts,
) -> LinkSummary {
    // A public mailbox or hosting account does not speak for the provider.
    let author = if proven
        && !is_exact_freemail_domain(&sender.domain)
        && !is_free_cloud_host(&sender.domain)
    {
        sender.registrable.as_str()
    } else {
        ""
    };
    let anchors = html.map_or(&[][..], |html| &html.anchors);
    let mut out = LinkSummary {
        first_mismatch: broken_promise(anchors, author),
        ..LinkSummary::default()
    };

    let submitted = html
        .into_iter()
        .flat_map(|html| html.form_actions.iter().chain(&html.meta_refresh_urls));
    let mut seen = HashSet::new();
    let mut domains = HashSet::new();
    let sender_look = DomainLook::new(&sender.registrable);
    for url in anchors
        .iter()
        .map(|anchor| &anchor.href)
        .chain(submitted)
        .chain(&text.text_urls)
    {
        if !seen.insert(url.as_str()) {
            continue;
        }
        let Some((link, destination)) = link_destination(url) else {
            continue;
        };
        out.total_links += 1;
        let own = same_owner(&link.registrable, &sender.registrable);
        let low_url = url.to_ascii_lowercase();
        if low_url.contains("?id=eyj")
            || low_url.contains("&id=eyj")
            || low_url.contains("?p=eyj")
            || low_url.contains("/oneclick.php")
            || low_url.contains("/return.php?p=")
            || low_url.contains("/track/open.php")
        {
            out.has_b64_or_php_tracker = true;
        }
        if !own
            && (is_high_abuse_gtld(&link.registrable)
                || crate::links::is_cheap_promo_gtld(&link.registrable))
        {
            out.has_abuse_or_promo_link = true;
        }
        if link.is_ip && !is_private_ip(&link.host) {
            out.first_ip_host.get_or_insert_with(|| link.host.clone());
        }
        if link.is_punycode && out.first_punycode_host.is_none() && passes_for_latin(&link.host) {
            out.first_punycode_host = Some(link.host.clone());
        }
        if link.is_shortener && !own {
            out.first_shortener.get_or_insert_with(|| link.host.clone());
        }
        if link.is_free_host && link.has_login_path && !own {
            out.first_free_login_host
                .get_or_insert_with(|| link.registrable.clone());
        }
        if link.is_stored_page {
            out.first_stored_page_host
                .get_or_insert_with(|| link.host.clone());
        }
        if carries_address(&destination, own_address)
            || (destination != *url && carries_address(url, own_address))
        {
            out.first_addressed_host
                .get_or_insert_with(|| link.registrable.clone());
        }
        out.has_userinfo |= link.has_userinfo;
        if !own && !sender.registrable.is_empty() {
            out.links_outside_sender += 1;
        }
        // Comparing names is the slow part, and most links of a message share a few domains.
        if domains.insert(link.registrable.clone()) {
            if out.first_lookalike_link.is_none() {
                let look = DomainLook::new(&link.registrable);
                let imitated = if look.imitates(&sender_look) {
                    Some(sender.registrable.as_str())
                } else {
                    look.imitated_brand()
                };
                out.first_lookalike_link =
                    imitated.map(|name| (link.registrable.clone(), name.to_owned()));
            }
            out.unique_domains.push(link.registrable);
        }
    }
    out
}

/// True if the fragment of `url` is `address`. A server never sees that part, so it serves a page that
/// greets each reader by name while its links all look the same.
fn carries_address(url: &str, address: &str) -> bool {
    !address.is_empty()
        && url.split_once('#').is_some_and(|(_, fragment)| {
            percent_decode(fragment)
                .trim_matches('/')
                .eq_ignore_ascii_case(address)
        })
}

/// The first link whose text promises one domain while it leads to another, as both domains. `author` is the
/// domain of the sender if that is proven, else empty.
fn broken_promise(anchors: &[HtmlAnchor], author: &str) -> Option<(String, String)> {
    let promises: Vec<(Vec<ParsedUrl>, ParsedUrl)> = anchors
        .iter()
        .filter_map(|anchor| {
            let claims = claimed_addresses(&anchor.label);
            let target = (!claims.is_empty()).then(|| parse_link(&anchor.href))??;
            Some((claims, target))
        })
        .collect();
    let counters = click_counters(&promises, author);
    promises.iter().find_map(|(claims, target)| {
        let target_reg = target.registrable.as_str();
        // Only an authenticated sender can rely on mailing-service click tracking. Public shorteners and
        // unresolvable link rewriters never count as matching the claimed destination.
        let esp = !author.is_empty() && !target.is_rewritten && is_opaque_redirector(target_reg);
        let own_tracker = !author.is_empty()
            && !target.is_rewritten
            && !target.is_free_host
            && !target.is_ip
            && !target.is_stored_page
            && !is_freemail_domain(target_reg)
            && (target_reg == author || !is_high_abuse_gtld(target_reg))
            && (same_owner(target_reg, author)
                || (!target.is_shortener
                    && primary_domain_label(target_reg) == primary_domain_label(author)));
        let counted = esp || own_tracker || counters.contains(target_reg);
        let claim = claims.iter().find(|claim| {
            let matches_destination =
                !target.is_rewritten && same_owner(&claim.registrable, target_reg);
            if matches_destination || claim.is_shortener || names_itself(claim, author) {
                return false;
            }
            // A proven sender may route its own verification/sign-in link through a recognized ESP or
            // its own primary-label tracking domain (`signup-verification-tracked.eml`).
            if same_owner(&claim.registrable, author) && (esp || own_tracker) {
                return false;
            }
            // Third-party login/account/dispute URLs are never exempted behind redirectors, and a
            // protected brand's front page always leads to the brand itself.
            !counted
                || claim.has_login_path
                || (claim.is_front_page && is_brand_domain(&claim.registrable))
        })?;
        Some((claim.registrable.clone(), target.registrable.clone()))
    })
}

/// The domains that a proven sender uses to count clicks: its own or one of the same name (`shop.io` and
/// `shop.com`), or a dedicated newsletter tracker that wraps multiple distinct non-login sites.
fn click_counters<'a>(
    promises: &'a [(Vec<ParsedUrl>, ParsedUrl)],
    author: &str,
) -> HashSet<&'a str> {
    let mut counters = HashSet::new();
    if author.is_empty() {
        return counters;
    }
    // Two different owners suffice. Never compare each new site against every earlier one.
    let mut first_owner: HashMap<&str, &str> = HashMap::new();
    for (claims, target) in promises {
        let target_reg = target.registrable.as_str();
        if target.is_rewritten
            || target.is_shortener
            || target.is_free_host
            || target.is_ip
            || target.is_stored_page
            || is_freemail_domain(target_reg)
            || (target_reg != author && is_high_abuse_gtld(target_reg))
        {
            continue;
        }
        if counters.contains(target_reg) {
            continue;
        }
        if primary_domain_label(target_reg) == primary_domain_label(author) {
            counters.insert(target_reg);
            continue;
        }
        for claim in claims {
            let name = claim.registrable.as_str();
            if same_owner(name, target_reg) {
                continue;
            }
            let owner = if names_itself(claim, author) {
                author
            } else if claim.has_login_path || (claim.is_front_page && is_brand_domain(name)) {
                continue;
            } else {
                name
            };
            if !same_owner(first_owner.entry(target_reg).or_insert(owner), owner) {
                counters.insert(target_reg);
                break;
            }
        }
    }
    counters
}

/// A verified sender may name its own site in ordinary tracked links. A matching label
/// across TLDs is insufficient for sign-in pages and protected brands.
fn names_itself(claim: &ParsedUrl, author: &str) -> bool {
    !author.is_empty()
        && !claim.has_login_path
        && (same_owner(&claim.registrable, author)
            || (!is_brand_domain(&claim.registrable)
                && !claim.is_free_host
                && !claim.is_shortener
                && !is_freemail_domain(author)
                && primary_domain_label(author).len() >= 4
                && primary_domain_label(&claim.registrable) == primary_domain_label(author)))
}

/// The addresses a link's text promises: those written out in it, else the bare domains among its words.
/// Within a sentence, or with a capital letter, such a word can be a company's name (`Fly.io`), so it has
/// to belong to a protected brand. With both it never counts (`Amazon.com shares fall`).
fn claimed_addresses(label: &str) -> Vec<ParsedUrl> {
    let label: String = label.chars().filter(|c| !is_invisible_char(*c)).collect();
    let written: Vec<ParsedUrl> = extract_urls(&label)
        .iter()
        .filter_map(|url| parse_link(url))
        .collect();
    if !written.is_empty() {
        return written;
    }
    let words = || {
        label
            .split(|c: char| is_url_delimiter(c) || is_cjk_char(c))
            .filter(|word| word.chars().any(char::is_alphanumeric))
    };
    let sentence =
        label.chars().any(is_cjk_char) || words().any(|word| parse_bare_url(word).is_none());
    words()
        .filter_map(|word| {
            let address = parse_bare_url(word)?;
            let claimed = match (sentence, word.chars().any(char::is_uppercase)) {
                (false, false) => true,
                (true, true) => false,
                _ => is_brand_domain(&address.registrable),
            };
            claimed.then_some(address)
        })
        .collect()
}

/// True if both domains are the same or have the same known owner.
fn same_owner(a: &str, b: &str) -> bool {
    a == b
        || PROTECTED_BRANDS
            .iter()
            .any(|brand| brand.owns(a) && brand.owns(b))
        || SAME_OWNER
            .iter()
            .any(|domains| domains.contains(&a) && domains.contains(&b))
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
    let mut score: u32 = 0;
    let mut reasons: Vec<(u8, GuardReason)> = Vec::new();
    // A proven correspondent imitates nobody. What the message holds is still checked, since accounts
    // get stolen.
    let known_sender = !sender.address.is_empty()
        && msg.auth.proves_author()
        && (oracle.is_trusted_contact(&sender.address)
            || oracle.is_previous_correspondent(&sender.address));
    // Whether the message poses as someone else, which makes a request for money a warning sign.
    let mut doubtful = false;

    // 1. Attachment checks (executables & double extensions ALWAYS fire; HTML/SVG exempts inline `cid:` parts;
    // password-locked archives from strangers with an unlock password in the body are classic malware evasion).
    check_attachments(
        msg.attachments,
        !known_sender && text.archive_password_hint,
        &mut score,
        &mut reasons,
    );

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
                        || !same_owner(&u.registrable, &sender.registrable)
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
        // Newsletters hide a preview line and the variants for other screens. Hiding more than is shown
        // has another purpose.
        if h.hidden_elements >= 3
            && h.hidden_text_bytes >= h.visible_text.len().max(64)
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
    if !known_sender
        && !sender.registrable.is_empty()
        && let Some(known_domain) = oracle.find_lookalike_correspondent_domain(&sender.registrable)
    {
        doubtful = true;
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
    if !known_sender && let Some((brand_label, actual_dom)) = detect_brand_impersonation(sender) {
        score += 50;
        reasons.push((
            90,
            GuardReason::new(
                GuardReasonCode::BrandImpersonation,
                [brand_label, actual_dom.as_str()],
            ),
        ));
    }

    // 7. Name of a known person on another address. Mail that someone sends through a service looks the same,
    // so that alone gets no warning.
    if !known_sender && let Some(name) = borrowed_name(msg, sender, oracle) {
        doubtful = true;
        score += if name.personal { 30 } else { 15 };
        reasons.push((
            93,
            GuardReason::new(
                GuardReasonCode::KnownNameOtherAddress,
                [&name.known_address],
            ),
        ));
    }

    // 8. Claims to run the reader's mailbox or domain. The real provider writes from its own domain, and
    // big services write about the mailboxes they connect to.
    let own_domain = msg
        .rcpt_to
        .map_or_else(String::new, |own| parse_sender(own).registrable);
    let provider = msg.auth.proves_author()
        && !sender.registrable.is_empty()
        && ((sender.registrable == own_domain && !is_freemail_domain(&own_domain))
            || is_builtin_dmarc_trusted(&sender.address)
            || (is_brand_domain(&sender.registrable) && !is_exact_freemail_domain(&sender.domain)));
    let has_lure = text.credential_hits > 0 || text.urgency_hits > 0;
    if !known_sender && !provider {
        let in_name = names_domain(&sender.display_name, &own_domain);
        let in_text = text.about_own_mailbox
            && (!links.unique_domains.is_empty()
                || !msg.attachments.is_empty()
                || html.is_some_and(|html| html.forms > 0));
        if in_name || in_text {
            doubtful = true;
            score += if has_lure { 45 } else { 30 };
            let claimed_by = if sender.registrable.is_empty() {
                msg.from
            } else {
                &sender.registrable
            };
            reasons.push((
                87,
                GuardReason::new(GuardReasonCode::PosesAsMailProvider, [claimed_by]),
            ));
        }
        if let Some(host) = &links.first_addressed_host {
            score += if has_lure { 45 } else { 30 };
            reasons.push((
                79,
                GuardReason::new(GuardReasonCode::LinkCarriesReaderAddress, [host]),
            ));
        }
        // Inline QR-code credential phishing ("quishing"): an unknown sender embeds an image with zero
        // normal links and instructs the reader to scan a code with their phone for 2FA/account access.
        let has_any_image = html.is_some_and(|h| h.images > 0)
            || msg.attachments.iter().any(|a| {
                a.is_inline_cid || a.content_type.to_ascii_lowercase().starts_with("image/")
            });
        if text.qr_auth_lure
            && has_any_image
            && links.unique_domains.is_empty()
            && text.body_word_count <= 140
        {
            score += 45;
            reasons.push((
                86,
                GuardReason::new(GuardReasonCode::HtmlPasswordForm, [] as [&str; 0]),
            ));
        }
    }

    // 9. External link visually mimicking a brand or the sender's domain (e.g. `metamask-sync.pages.dev`).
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

    // 10. Display name embeds a different email address than actual sender.
    if display_name_embeds_other_email(sender) {
        score += 40;
        reasons.push((
            82,
            GuardReason::new(GuardReasonCode::AddressInDisplayName, [&sender.address]),
        ));
    }

    // 11. Punycode links, mixed-script homographs & words with swapped letters.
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
    if !known_sender && let Some(word) = &text.disguised_word {
        score += 35;
        reasons.push((79, GuardReason::new(GuardReasonCode::DisguisedWord, [word])));
    }

    // 12. Free cloud host login page, or URL shortener paired with a credential lure. News quotes posts with
    // short links, often along with an urgent word.
    if !known_sender {
        if let Some(free_host) = &links.first_free_login_host {
            score += if has_lure { 45 } else { 30 };
            reasons.push((
                80,
                GuardReason::new(GuardReasonCode::LinkFreeHostLogin, [free_host]),
            ));
        }
        if let Some(host) = &links.first_stored_page_host {
            score += 35;
            reasons.push((
                78,
                GuardReason::new(GuardReasonCode::LinkStoredPage, [host]),
            ));
        }
        if let Some(short_host) = &links.first_shortener
            && text.credential_hits > 0
        {
            score += 30;
            reasons.push((
                68,
                GuardReason::new(GuardReasonCode::LinkShortenerToLogin, [short_host]),
            ));
        }
    }

    // 13. Reply-To diverting corporate/non-freemail sender to an unrelated freemail account. Invitations
    // and contact forms do so too, and people write "as soon as possible" there. Asking for an account
    // on top of it is worth a warning.
    if !known_sender && !sender.registrable.is_empty() && !is_freemail_domain(&sender.registrable) {
        for rt in msg.reply_to {
            let parsed_rt = parse_sender(rt);
            if !parsed_rt.registrable.is_empty()
                && parsed_rt.registrable != sender.registrable
                && is_freemail_domain(&parsed_rt.registrable)
            {
                score += if text.credential_hits > 0 { 35 } else { 15 };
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
    if doubtful && text.payment_hits > 0 {
        score += 15;
        reasons.push((
            87,
            GuardReason::new(GuardReasonCode::PaymentRequest, [] as [&str; 0]),
        ));
    }

    // 14. Privacy alias unexpected new domain + external link, attachment, or credential lure.
    if alias_unexpected_domain
        && !known_sender
        && (!links.unique_domains.is_empty() || !msg.attachments.is_empty() || has_lure)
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

    // 15. Amplify when inbound DMARC explicitly failed or MX reported NRD / DNSBL / URI-DNSBL hits.
    // Mailing lists break the signature of honest mail, so there an urgent word is no such signal.
    if !known_sender
        && msg.auth.domain_age_days.is_some_and(|d| d < 14)
        && (!links.unique_domains.is_empty()
            || !msg.attachments.is_empty()
            || has_lure
            || text.payment_hits > 0)
    {
        score += if has_lure || text.payment_hits > 0 {
            45
        } else {
            30
        };
        let nrd_dom = if sender.registrable.is_empty() {
            msg.from
        } else {
            &sender.registrable
        };
        reasons.push((
            83,
            GuardReason::new(GuardReasonCode::NewlyRegisteredDomain, [nrd_dom]),
        ));
    }
    if msg.auth.dmarc_pass == Some(false) && (score > 0 || (has_lure && !msg.has_list_headers)) {
        score += 30;
        reasons.push((
            76,
            GuardReason::new(GuardReasonCode::DmarcFailed, [&sender.address]),
        ));
    }
    if msg.auth.mx_dnsbl_hits > 0 || msg.auth.mx_uri_dnsbl_hits > 0 {
        score += u32::from(msg.auth.mx_dnsbl_hits.min(3)) * 20
            + if msg.auth.mx_uri_dnsbl_hits > 0 {
                30 + u32::from(msg.auth.mx_uri_dnsbl_hits.min(2)) * 15
            } else {
                0
            };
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
    locked_archive_lure: bool,
    score: &mut u32,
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
            continue;
        }

        let is_archive = ARCHIVE_EXTS.binary_search(&ext).is_ok()
            || matches!(
                base_mime.as_str(),
                "application/zip"
                    | "application/x-zip-compressed"
                    | "application/x-rar-compressed"
                    | "application/vnd.rar"
                    | "application/x-7z-compressed"
            );
        if locked_archive_lure && is_archive {
            *score += 45;
            reasons.push((
                88,
                GuardReason::new(GuardReasonCode::RiskyExecutableAttachment, [att.filename]),
            ));
        }
    }
}

/// True if the display name shows an address at another domain than the sender's, or of another person
/// at the same public mail service.
fn display_name_embeds_other_email(sender: &ParsedSender) -> bool {
    sender
        .display_name
        .split(|c: char| is_url_delimiter(c) || is_cjk_char(c) || matches!(c, ',' | ';' | ':'))
        .any(|token| {
            let shown = token.trim_matches(['.', '@']).to_ascii_lowercase();
            let Some((_, domain)) = shown.rsplit_once('@') else {
                return false;
            };
            let domain = registrable_domain(domain);
            domain.contains('.')
                && shown != sender.address
                && (domain != sender.registrable || is_freemail_domain(&domain))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_tables_are_strictly_sorted() {
        assert!(DECOY_INNER_EXTS.windows(2).all(|w| w[0] < w[1]));
        assert!(HTML_ATTACHMENT_EXTS.windows(2).all(|w| w[0] < w[1]));
        assert!(ARCHIVE_EXTS.windows(2).all(|w| w[0] < w[1]));
    }
}
