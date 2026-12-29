//! Pure-Rust RFC 5322 / MIME parser, strict allowlist HTML sanitizer (blocking remote images,
//! scripts, iframes, and CSS trackers by default), and Punycode / display-name spoof detector.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64_STD};
use serde::{Deserialize, Serialize};

/// Include cloud links in both alternatives that an external mail reader can display.
pub(super) fn external_bodies(
    input: &super::ComposeEmailInput,
) -> dmsg_types::Result<(String, Option<String>)> {
    use dmsg_types::ensure_valid;

    let mut text = input.text.clone();
    let mut html = input.html.clone().filter(|v| !v.trim().is_empty());
    for attachment in &input.cloud_attachments {
        let url =
            url::Url::parse(&attachment.share_url).map_err(|_| dmsg_types::invalid("share_url"))?;
        ensure_valid(matches!(url.scheme(), "http" | "https"), "share_url")?;
        text.push_str(&format!("\n\n{}\n{}", attachment.filename, url));
        if let Some(body) = &mut html {
            body.push_str(&format!(
                "<p><a href=\"{}\">{}</a></p>",
                escape_html(url.as_str()),
                escape_html(&attachment.filename)
            ));
        }
    }
    Ok((text, html))
}

/// Build an SMTP relay request. Bcc belongs only to the delivery envelope, including
/// when a native attachment requires submitting the complete RFC 5322 message.
pub(super) fn outbound_request(
    input: &super::ComposeEmailInput,
    from: &str,
    privacy_alias: bool,
    to: &[String],
    cc: &[String],
    bcc: &[String],
    pqmail_key_header: Option<&str>,
) -> dmsg_types::Result<serde_json::Value> {
    use dmsg_types::{Error, ensure_valid};
    use mail_builder::{MessageBuilder, headers::address::Address};
    use serde_json::json;

    let (text, html) = external_bodies(input)?;
    let display = input
        .from_display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !privacy_alias && !s.is_empty());
    let reply = input
        .in_reply_to
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut request = json!({"from_address":from, "to":to, "cc":cc, "bcc":bcc});
    if let Some(pk) = pqmail_key_header {
        request["pqmail_key"] = json!(pk);
        if privacy_alias {
            request["allow_alias_pqmail"] = json!(true);
        }
    }
    let key_header_bytes =
        pqmail_key_header.map_or(0, |value| 14 + value.len() + 3 * value.len().div_ceil(72));
    if input.attachments.is_empty() {
        // The relay assembles this message under the same MIME budget; refuse it before
        // any recipient receives a copy.
        let body = super::external_mime_size(text.len())
            + html
                .as_ref()
                .map_or(0, |body| 512 + super::external_mime_size(body.len()));
        ensure_valid(
            4096 + body + key_header_bytes + super::external_mime_size(input.subject.len())
                <= super::EMAIL_EXTERNAL_MIME_LIMIT,
            super::TOO_LARGE,
        )?;
        request["subject"] = json!(input.subject);
        request["text"] = json!(text);
        if let Some(body) = html {
            request["html"] = json!(body);
        }
        if let Some(name) = display {
            request["from_display_name"] = json!(name);
        }
        if let Some(id) = reply {
            request["in_reply_to"] = json!(id);
        }
        return Ok(request);
    }

    ensure_valid(
        !input.subject.contains(['\r', '\n', '\0'])
            && display.is_none_or(|s| !s.chars().any(char::is_control)),
        "email header",
    )?;
    let (_, domain) = from
        .rsplit_once('@')
        .ok_or_else(|| dmsg_types::invalid("from_address"))?;
    let mut message = MessageBuilder::new()
        .from(Address::new_address(display, from))
        .to(to.iter().map(String::as_str).collect::<Vec<_>>())
        .message_id(format!("{}@{domain}", crate::upload::random_hex()))
        .subject(input.subject.as_str())
        .text_body(text);
    if !cc.is_empty() {
        message = message.cc(cc.iter().map(String::as_str).collect::<Vec<_>>());
    }
    if let Some(body) = html {
        message = message.html_body(body);
    }
    if let Some(id) = reply {
        let id = id
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(id);
        ensure_valid(
            !id.is_empty()
                && !id.contains(['<', '>'])
                && !id.chars().any(|c| c.is_control() || c.is_whitespace()),
            "in_reply_to",
        )?;
        message = message.in_reply_to(id);
    }
    for file in &input.attachments {
        ensure_valid(!file.filename.chars().any(char::is_control), "filename")?;
        let content_type = crate::preview::normalize_mime(&file.content_type);
        let token = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
        };
        ensure_valid(
            content_type
                .split_once('/')
                .is_some_and(|(a, b)| token(a) && token(b)),
            "content_type",
        )?;
        message = message.attachment(
            content_type,
            file.filename.as_str(),
            crate::codec::unb64(&file.data_b64)?,
        );
    }
    let raw = message
        .write_to_vec()
        .map_err(|e| Error::Unavailable(e.to_string()))?;
    ensure_valid(
        raw.len() + key_header_bytes <= super::EMAIL_EXTERNAL_MIME_LIMIT,
        super::TOO_LARGE,
    )?;
    request["raw_mime_b64"] = json!(crate::codec::b64(&raw));
    Ok(request)
}

/// Parsed attachment extracted from a MIME message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedMimeAttachment {
    /// Sanitized filename.
    pub filename: String,
    /// MIME media type (lowercase).
    pub content_type: String,
    /// Optional Content-ID for inline references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_id: Option<String>,
    /// Raw decoded attachment bytes.
    #[serde(with = "serde_bytes")]
    pub data: Vec<u8>,
}

/// Result of parsing a raw RFC 5322 / MIME message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedMimeEmail {
    /// Parsed `From` header value.
    pub from: String,
    /// Parsed `To` header addresses.
    pub to: Vec<String>,
    /// Parsed `Cc` header addresses.
    pub cc: Vec<String>,
    /// Bare addresses of the `Reply-To` header, in order.
    pub reply_to: Vec<String>,
    /// Decoded `Subject` header.
    pub subject: String,
    /// Raw `Date` header string.
    pub date: Option<String>,
    /// `Message-ID` header.
    pub message_id: Option<String>,
    /// `In-Reply-To` header.
    pub in_reply_to: Option<String>,
    /// `References` header.
    pub references: Vec<String>,
    /// Every text part of the body in reading order, as plain text.
    pub text_body: Option<String>,
    /// The same parts as HTML before sanitization, if any of them is HTML.
    pub html_body: Option<String>,
    /// Extracted attachments.
    pub attachments: Vec<ParsedMimeAttachment>,
    /// True when RFC 2369 / 2919 `List-Unsubscribe` or `List-Id` headers are present.
    pub has_list_headers: bool,
}

/// Output of sanitizing an HTML email body.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizedHtml {
    /// Safe HTML string ready for sandboxed rendering.
    pub html: String,
    /// Number of remote external resources (`http:` / `https:` images, CSS URLs) blocked.
    pub blocked_remote_images: usize,
}

/// Anti-spoofing warning attached to external or suspicious email headers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EmailSpoofWarning {
    /// Internationalized Punycode (`xn--`) domain detected — potential homograph spoof.
    PunycodeDomain {
        /// The raw domain containing an `xn--` label.
        domain: String,
    },
    /// Display name embeds a different email address than the real sender address.
    DisplayNameMismatch {
        /// Display name claimed in the `From` header.
        display_name: String,
        /// Actual address in angle brackets / envelope.
        actual_address: String,
    },
    /// External inbound email failed DMARC alignment.
    DmarcFailed {
        /// Envelope or header sender address.
        sender: String,
    },
    /// Outer SMTP `From` differs from the authenticated `PQMail/1` signed inner `From`.
    OuterFromMismatch {
        /// Outer RFC 5322 `From` address.
        outer_from: String,
        /// Cryptographically signed inner `Manifest.from` address.
        signed_from: String,
    },
    /// Re-wrapped / surreptitious forwarding detected (recipient absent from inner `To`/`Cc`/`Bcc`).
    ResealedForwardDetected {
        /// Local recipient address that opened the envelope.
        recipient: String,
    },
}

/// Parse a raw RFC 5322 / MIME email into headers, text/HTML bodies, and attachments.
pub fn parse_mime_email(raw: &[u8]) -> ParsedMimeEmail {
    use mail_parser::{AddressList, HeaderName, MessageParser, PartKind, PartRole};

    let Some(message) = MessageParser::new().parse(raw) else {
        return ParsedMimeEmail::default();
    };
    let addresses = |list: Option<AddressList<'_>>| -> Vec<String> {
        list.into_iter()
            .flat_map(|list| list.mailboxes())
            .filter_map(|mailbox| {
                let address = mailbox.address()?;
                Some(match mailbox.name() {
                    Some(name) => format!("{name} <{address}>"),
                    None => address.to_string(),
                })
            })
            .collect()
    };
    let header = |name: HeaderName<'_>| {
        message.headers().get(name).map(|field| {
            String::from_utf8_lossy(field.raw_value())
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
    };
    // The parser counts inline media between two text parts as body. It has no
    // place in the text, so list it with the files instead of dropping it.
    let attachments = message
        .root()
        .parts()
        .filter(|part| {
            !part.is_multipart() && (part.role() == PartRole::Attachment || !part.is_text())
        })
        .map(|part| {
            let content_type = part
                .content_type()
                .and_then(|ty| ty.subtype().map(|sub| format!("{}/{sub}", ty.ctype())))
                .unwrap_or_else(|| "application/octet-stream".into());
            ParsedMimeAttachment {
                filename: sanitize_filename(part.attachment_name().unwrap_or("attachment.bin")),
                content_type,
                content_id: part.content_id().map(|id| format!("<{id}>")),
                data: part.decoded().into_owned(),
            }
        })
        .collect();
    ParsedMimeEmail {
        from: addresses(message.from()).join(", "),
        to: addresses(message.to()),
        cc: addresses(message.cc()),
        reply_to: message
            .reply_to()
            .into_iter()
            .flat_map(|list| list.mailboxes())
            .filter_map(|mailbox| mailbox.address().map(str::to_string))
            .collect(),
        subject: message.subject().unwrap_or_default().to_string(),
        date: header(HeaderName::Date),
        message_id: header(HeaderName::MessageId),
        in_reply_to: header(HeaderName::InReplyTo),
        references: message
            .references()
            .into_iter()
            .flat_map(|ids| ids.iter())
            .map(|id| format!("<{id}>"))
            .collect(),
        text_body: join_bodies(message.text_bodies()),
        html_body: message
            .html_body()
            .any(|part| matches!(part.kind(), PartKind::Html))
            .then(|| join_bodies(message.html_bodies()))
            .flatten(),
        attachments,
        has_list_headers: message.headers().get(HeaderName::ListUnsubscribe).is_some()
            || message.headers().get(HeaderName::ListId).is_some(),
    }
}

/// A message may continue after an attachment or end with a list footer.
fn join_bodies<'a>(parts: impl Iterator<Item = std::borrow::Cow<'a, str>>) -> Option<String> {
    parts
        .map(std::borrow::Cow::into_owned)
        .reduce(|mut body, part| {
            if !body.is_empty() && !body.ends_with('\n') {
                body.push('\n');
            }
            body.push_str(&part);
            body
        })
}

fn sanitize_filename(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("attachment.bin")
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>();
    let trimmed = base.trim();
    if trimmed.is_empty() {
        "attachment.bin".into()
    } else {
        trimmed.chars().take(180).collect()
    }
}

// Mailers often put a second copy of the subject and a truncated preview before the
// body. Recognize explicit hiding before discarding CSS. Never copy sender styles or
// treat aria-hidden (common on visible layout tables) as a visibility instruction.
fn hidden_email_content(attrs: &[(String, String)]) -> bool {
    attrs.iter().any(|(name, value)| {
        if name != "style" {
            return name == "hidden";
        }
        let mut zero_height = false;
        let mut clipped = false;
        for declaration in value.split(';') {
            let Some((property, value)) = declaration.split_once(':') else {
                continue;
            };
            let value = match value.split_once('!') {
                Some((v, p)) if p.trim().eq_ignore_ascii_case("important") => v,
                Some(_) => continue,
                None => value,
            };
            match (
                property.trim().to_ascii_lowercase().as_str(),
                value.trim().to_ascii_lowercase().as_str(),
            ) {
                ("display", "none") | ("visibility", "hidden") => return true,
                ("height" | "max-height", "0" | "0px" | "0em") => zero_height = true,
                ("overflow" | "overflow-y", "hidden" | "clip") => clipped = true,
                _ => {}
            }
        }
        zero_height && clipped
    })
}

/// Strictly sanitize untrusted HTML email bodies using an allowlist tag & attribute filter.
///
/// - Drops `<script>`, `<style>`, `<iframe>`, `<object>`, `<noscript>`, `<svg>`,
///   `<math>`, `<template>`, `<head>`, `<title>`, `<textarea>`, `<xmp>`, `<noembed>`,
///   `<noframes>`, `<plaintext>`, and their inner contents; strips non-allowlisted tags such as
///   `<form>`, `<input>`, `<button>`, `<embed>`, `<meta>`, `<link>`, and `<base>`.
/// - Strips all `on*` event handlers, `style`, `srcdoc`, and `javascript:`/`vbscript:`/`data:` URLs.
/// - Balances open/closing tags and caps table spans so untrusted markup cannot break out of
///   container elements or freeze layout.
/// - When `allow_remote_images == false` (the default!), blocks remote `http://`/`https://`
///   `<img src>` URLs and counts them in `blocked_remote_images` so the UI can show the
///   "Remote images blocked · Load once" banner without leaking the reader's IP or read-receipt!
pub fn sanitize_email_html(raw_html: &str, allow_remote_images: bool) -> SanitizedHtml {
    sanitize_with_images(raw_html, || allow_remote_images, |_| None)
}

/// As [`sanitize_email_html`], showing the images the message carries itself.
/// `embedded` gives the `data:` URL of a `cid:` reference; one it refuses
/// leaves only its description, since no reader can load it.
pub(super) fn sanitize_with_images(
    raw_html: &str,
    allow_remote_images: impl FnOnce() -> bool,
    mut embedded: impl FnMut(&str) -> Option<String>,
) -> SanitizedHtml {
    // Checking a sender's contact rule is only needed at the first visible remote image.
    let allow_remote_images = std::cell::LazyCell::new(allow_remote_images);
    const ALLOWED_TAGS: &[&str] = &[
        "a",
        "abbr",
        "b",
        "blockquote",
        "br",
        "code",
        "dd",
        "del",
        "div",
        "dl",
        "dt",
        "em",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "hr",
        "i",
        "img",
        "ins",
        "li",
        "ol",
        "p",
        "pre",
        "q",
        "s",
        "small",
        "span",
        "strong",
        "sub",
        "sup",
        "table",
        "tbody",
        "td",
        "tfoot",
        "th",
        "thead",
        "tr",
        "u",
        "ul",
    ];
    const DROP_CONTAINERS: &[&str] = &["object", "svg", "math", "template", "head"];
    const DROP_RAW_TEXT: &[&str] = &[
        "script",
        "style",
        "iframe",
        "noscript",
        "title",
        "textarea",
        "xmp",
        "noembed",
        "noframes",
        "plaintext",
    ];
    const VOID_TAGS: &[&str] = &["br", "hr", "img"];
    const PHRASING_TAGS: &[&str] = &[
        "a", "abbr", "b", "br", "code", "del", "em", "i", "img", "ins", "q", "s", "small", "span",
        "strong", "sub", "sup", "u",
    ];
    const MAX_TAG_DEPTH: usize = 64;
    const MAX_TABLE_SPAN: u16 = 100;

    fn find_tag_end(raw: &str, start: usize) -> Option<usize> {
        let bytes = raw.as_bytes();
        let mut i = start;
        let mut quote: Option<u8> = None;
        while i < bytes.len() {
            let b = bytes[i];
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'"' || b == b'\'' => quote = Some(b),
                None if b == b'>' => return Some(i),
                None => {}
            }
            i += 1;
        }
        None
    }

    let mut out = String::with_capacity(raw_html.len());
    let mut blocked_remote_images = 0usize;
    let mut raw_text: Option<&'static str> = None;
    let mut container: Option<(&'static str, usize)> = None;
    let mut open_tags: Vec<&'static str> = Vec::new();

    let bytes = raw_html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(target) = raw_text {
            // Scan strictly for a matching closing tag without
            // honoring HTML comments or nested opening-tag strings inside scripts/styles.
            let Some(rel_lt) = raw_html[i..].find('<') else {
                break;
            };
            let lt = i + rel_lt;
            let after_lt = &raw_html[lt + 1..];
            if let Some(rest) = after_lt.strip_prefix('/') {
                let rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
                if rest.len() >= target.len()
                    && rest.is_char_boundary(target.len())
                    && rest[..target.len()].eq_ignore_ascii_case(target)
                {
                    let tail = &rest[target.len()..];
                    if tail.is_empty()
                        || tail
                            .starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
                    {
                        if let Some(gt) = raw_html[lt + 1..].find('>') {
                            i = lt + 1 + gt + 1;
                            raw_text = None;
                            continue;
                        }
                        break;
                    }
                }
            }
            i = lt + 1;
            continue;
        }

        if bytes[i] != b'<' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'<' {
                i += 1;
            }
            if container.is_none() {
                out.push_str(&raw_html[start..i]);
            }
            continue;
        }

        // Skip HTML comments <!-- ... -->
        if raw_html[i..].starts_with("<!--") {
            if let Some(end) = raw_html[i + 4..].find("-->") {
                i += 4 + end + 3;
            } else {
                break;
            }
            continue;
        }

        if !bytes
            .get(i + 1)
            .is_some_and(|&b| b.is_ascii_alphabetic() || matches!(b, b'/' | b'!' | b'?'))
        {
            if container.is_none() {
                out.push_str("&lt;");
            }
            i += 1;
            continue;
        }

        let Some(tag_end) = find_tag_end(raw_html, i + 1) else {
            // An unfinished tag consumes the tail. Never rescan it for each '<'.
            if container.is_none() {
                out.push_str(&raw_html[i..].replace('<', "&lt;"));
            }
            break;
        };
        let tag_inner = raw_html[i + 1..tag_end].trim();
        i = tag_end + 1;

        if tag_inner.is_empty() || tag_inner.starts_with('!') || tag_inner.starts_with('?') {
            continue;
        }

        let is_closing = tag_inner.starts_with('/');
        let body_part = if is_closing {
            tag_inner[1..].trim()
        } else {
            tag_inner.trim_end_matches('/').trim()
        };
        let mut parts = body_part.splitn(2, |c: char| c.is_ascii_whitespace() || c == '/');
        let tag_name = parts.next().unwrap_or("").to_ascii_lowercase();
        let attr_str = parts.next().unwrap_or("");

        // In SVG/MathML foreign content, XML self-closing syntax applies to every element,
        // including `<title/>`, `<style/>` and `<script/>`.
        let in_foreign = matches!(container, Some(("svg" | "math", _)));
        let foreign_self_closed =
            tag_inner.ends_with('/') && (in_foreign || matches!(tag_name.as_str(), "svg" | "math"));

        if !is_closing
            && !foreign_self_closed
            && let Some(&tag) = DROP_RAW_TEXT.iter().find(|&&t| t == tag_name)
        {
            raw_text = Some(tag);
            continue;
        }
        // A nested container can close before the outer hidden subtree ends.
        if let Some((tag, depth)) = &mut container {
            // HTML5 closes an implicit `<head>` on `<body>`. A `<p>` holds only phrasing
            // content, so another block or cell, or the end of an element around it, closes it.
            let implied_end = match *tag {
                "head" => !is_closing && tag_name == "body",
                "p" => {
                    ALLOWED_TAGS.contains(&tag_name.as_str())
                        && !PHRASING_TAGS.contains(&tag_name.as_str())
                        && (!is_closing
                            || (tag_name != "p" && open_tags.iter().any(|&open| open == tag_name)))
                }
                _ => false,
            };
            if implied_end {
                container = None;
            } else {
                if tag_name == *tag && !foreign_self_closed {
                    if is_closing {
                        *depth -= 1;
                        if *depth == 0 {
                            container = None;
                        }
                    } else {
                        *depth += 1;
                    }
                }
                continue;
            }
        }
        if !is_closing
            && !foreign_self_closed
            && let Some(&tag) = DROP_CONTAINERS.iter().find(|&&t| t == tag_name)
        {
            container = Some((tag, 1));
            continue;
        }

        let Some(&allowed_tag) = ALLOWED_TAGS.iter().find(|&&t| t == tag_name) else {
            continue;
        };

        if is_closing {
            if !VOID_TAGS.contains(&allowed_tag)
                && let Some(pos) = open_tags.iter().rposition(|&t| t == allowed_tag)
            {
                while open_tags.len() > pos {
                    if let Some(tag) = open_tags.pop() {
                        out.push_str("</");
                        out.push_str(tag);
                        out.push('>');
                    }
                }
            }
            continue;
        }

        let attrs = parse_html_attrs(attr_str);
        if hidden_email_content(&attrs) {
            if !VOID_TAGS.contains(&allowed_tag) {
                container = Some((allowed_tag, 1));
            }
            continue;
        }
        if allowed_tag == "img" {
            let src = attrs
                .iter()
                .find(|(k, _)| k == "src")
                .map(|(_, v)| v.trim().to_string())
                .unwrap_or_default();
            let alt = attrs
                .iter()
                .find(|(k, _)| k == "alt")
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            let is_remote = src.to_ascii_lowercase().starts_with("http://")
                || src.to_ascii_lowercase().starts_with("https://");
            let cid = src
                .get(..4)
                .filter(|scheme| scheme.eq_ignore_ascii_case("cid:"))
                .map(|_| &src[4..]);
            if is_remote && !*allow_remote_images {
                blocked_remote_images += 1;
                out.push_str("<span class=\"dmsg-blocked-img\" data-blocked-src=\"1\">");
                if !alt.is_empty() {
                    out.push_str(&escape_html(alt));
                }
                out.push_str("</span>");
                continue;
            }
            let src = match cid {
                Some(cid) => match embedded(cid) {
                    Some(url) => url,
                    None => {
                        out.push_str(&escape_html(alt));
                        continue;
                    }
                },
                None if is_remote => escape_html(&src),
                // Drop data:, javascript:, file:, etc.
                None => continue,
            };
            out.push_str("<img src=\"");
            out.push_str(&src);
            out.push('"');
            if !alt.is_empty() {
                out.push_str(" alt=\"");
                out.push_str(&escape_html(alt));
                out.push('"');
            }
            out.push_str(" loading=\"lazy\" referrerpolicy=\"no-referrer\">");
            continue;
        }

        if !VOID_TAGS.contains(&allowed_tag) && open_tags.len() >= MAX_TAG_DEPTH {
            continue;
        }

        if allowed_tag == "a" {
            let href = attrs
                .iter()
                .find(|(k, _)| k == "href")
                .map(|(_, v)| v.trim().to_string())
                .filter(|v| is_safe_link_url(v));
            out.push_str("<a");
            if let Some(url) = href {
                out.push_str(" href=\"");
                out.push_str(&escape_html(&url));
                out.push_str("\" rel=\"noopener noreferrer\" target=\"_blank\"");
            }
            out.push('>');
            open_tags.push("a");
            continue;
        }

        // Layout tables are spacing wrappers, even when they have many rows/columns.
        out.push('<');
        out.push_str(allowed_tag);
        if allowed_tag == "table"
            && attrs.iter().any(|(key, value)| {
                key == "role"
                    && (value.trim().eq_ignore_ascii_case("presentation")
                        || value.trim().eq_ignore_ascii_case("none"))
            })
        {
            out.push_str(" role=\"presentation\"");
        }
        for (k, v) in attrs {
            if matches!(k.as_str(), "colspan" | "rowspan")
                && let Ok(span) = v.parse::<u16>()
                && (1..=MAX_TABLE_SPAN).contains(&span)
            {
                out.push(' ');
                out.push_str(&k);
                out.push_str("=\"");
                out.push_str(&span.to_string());
                out.push('"');
            } else if allowed_tag == "ol"
                && k == "start"
                && let Ok(start) = v.parse::<u32>()
            {
                out.push_str(" start=\"");
                out.push_str(&start.to_string());
                out.push('"');
            } else if k == "title" {
                out.push_str(" title=\"");
                out.push_str(&escape_html(&v));
                out.push('"');
            }
        }
        out.push('>');
        if !VOID_TAGS.contains(&allowed_tag) {
            open_tags.push(allowed_tag);
        }
    }

    while let Some(tag) = open_tags.pop() {
        out.push_str("</");
        out.push_str(tag);
        out.push('>');
    }

    SanitizedHtml {
        html: out,
        blocked_remote_images,
    }
}

/// Images a message may show inside its own text. Larger ones stay files.
const MAX_EMBEDDED_BYTES: u64 = 4 * 1024 * 1024;

/// Resolve `cid:` references to the files of the same message. Only raster
/// images qualify: an SVG is a document of its own.
pub(super) fn embedded_images<'a>(
    files: &'a [super::EmailAttachment],
    content_ids: &'a [String],
) -> impl FnMut(&str) -> Option<String> + 'a {
    let mut left = MAX_EMBEDDED_BYTES;
    move |cid| {
        let cid = decode_percent(cid);
        let (file, _) = files
            .iter()
            .zip(content_ids)
            .find(|(_, id)| !id.is_empty() && id.trim_matches(['<', '>']) == cid)?;
        let mime = file.content_type.to_ascii_lowercase();
        if !matches!(
            mime.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        ) {
            return None;
        }
        left = left.checked_sub(file.size)?;
        let data = crate::codec::unb64(file.data_b64.as_deref()?).ok()?;
        Some(format!("data:{mime};base64,{}", BASE64_STD.encode(data)))
    }
}

/// A `cid:` URL percent-encodes what its Content-ID holds literally.
fn decode_percent(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = value
                .get(i + 1..i + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_safe_link_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")
}

/// Render Markdown into strict allowlisted semantic HTML suitable for `EmailPayload.html`,
/// `PQMail/1`, and SMTP `multipart/alternative`.
///
/// Raw HTML embedded in the Markdown source is escaped as literal text, links are restricted
/// to `https://`, `http://`, and `mailto:`, and Markdown images emit only their alt text so
/// composed mail never embeds unrequested remote tracking pixels. Single newlines inside a
/// paragraph render as `<br>` to match standard email composition.
///
/// Returns `EMAIL_TOO_LARGE` if the full document exceeds the rendering budget.
pub fn render_email_markdown(markdown: &str) -> dmsg_types::Result<String> {
    use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

    const MAX_EVENTS: usize = 50_000;
    const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

    if markdown.trim().is_empty() {
        return Ok(String::new());
    }

    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(markdown, options);

    let mut out = String::with_capacity(markdown.len().min(64 * 1024).saturating_mul(2));
    let mut open_tags: Vec<&'static str> = Vec::new();
    let mut link_stack: Vec<bool> = Vec::new();
    let mut table_head_depth = 0usize;
    let mut table_body_stack: Vec<bool> = Vec::new();

    let push_open = |out: &mut String, open_tags: &mut Vec<&'static str>, tag: &'static str| {
        out.push('<');
        out.push_str(tag);
        out.push('>');
        open_tags.push(tag);
    };

    let pop_close =
        |out: &mut String, open_tags: &mut Vec<&'static str>, expected: &'static str| {
            if let Some(pos) = open_tags.iter().rposition(|t| *t == expected) {
                while open_tags.len() > pos {
                    if let Some(tag) = open_tags.pop() {
                        out.push_str("</");
                        out.push_str(tag);
                        out.push('>');
                    }
                }
            }
        };

    for (index, event) in parser.enumerate() {
        if index >= MAX_EVENTS {
            return Err(super::too_large());
        }
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => push_open(&mut out, &mut open_tags, "p"),
                Tag::Heading { level, .. } => {
                    let name = match level {
                        HeadingLevel::H1 => "h1",
                        HeadingLevel::H2 => "h2",
                        HeadingLevel::H3 => "h3",
                        HeadingLevel::H4 => "h4",
                        HeadingLevel::H5 => "h5",
                        HeadingLevel::H6 => "h6",
                    };
                    push_open(&mut out, &mut open_tags, name);
                }
                Tag::BlockQuote(_) => push_open(&mut out, &mut open_tags, "blockquote"),
                Tag::CodeBlock(_) => {
                    push_open(&mut out, &mut open_tags, "pre");
                    push_open(&mut out, &mut open_tags, "code");
                }
                Tag::List(None) => push_open(&mut out, &mut open_tags, "ul"),
                Tag::List(Some(1)) => push_open(&mut out, &mut open_tags, "ol"),
                Tag::List(Some(start)) => {
                    out.push_str(&format!("<ol start=\"{start}\">"));
                    open_tags.push("ol");
                }
                Tag::Item => push_open(&mut out, &mut open_tags, "li"),
                Tag::Emphasis => push_open(&mut out, &mut open_tags, "em"),
                Tag::Strong => push_open(&mut out, &mut open_tags, "strong"),
                Tag::Strikethrough => push_open(&mut out, &mut open_tags, "del"),
                Tag::Table(_) => {
                    push_open(&mut out, &mut open_tags, "table");
                    table_body_stack.push(false);
                }
                Tag::TableHead => {
                    table_head_depth += 1;
                    push_open(&mut out, &mut open_tags, "thead");
                    push_open(&mut out, &mut open_tags, "tr");
                }
                Tag::TableRow => {
                    if let Some(in_body) = table_body_stack.last_mut()
                        && !*in_body
                    {
                        *in_body = true;
                        push_open(&mut out, &mut open_tags, "tbody");
                    }
                    push_open(&mut out, &mut open_tags, "tr");
                }
                Tag::TableCell => {
                    push_open(
                        &mut out,
                        &mut open_tags,
                        if table_head_depth > 0 { "th" } else { "td" },
                    );
                }
                Tag::Link {
                    dest_url,
                    link_type,
                    ..
                } => {
                    let dest_url = if link_type == pulldown_cmark::LinkType::Email {
                        format!("mailto:{dest_url}").into()
                    } else {
                        dest_url
                    };
                    let url = dest_url.trim();
                    if is_safe_link_url(url) {
                        out.push_str("<a href=\"");
                        out.push_str(&escape_html(url));
                        out.push_str("\" rel=\"noopener noreferrer\" target=\"_blank\">");
                        open_tags.push("a");
                        link_stack.push(true);
                    } else {
                        link_stack.push(false);
                    }
                }
                Tag::Image { .. }
                | Tag::HtmlBlock
                | Tag::MetadataBlock(_)
                | Tag::FootnoteDefinition(_)
                | Tag::DefinitionList
                | Tag::DefinitionListTitle
                | Tag::DefinitionListDefinition
                | Tag::Superscript
                | Tag::Subscript => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => pop_close(&mut out, &mut open_tags, "p"),
                TagEnd::Heading(level) => {
                    let name = match level {
                        HeadingLevel::H1 => "h1",
                        HeadingLevel::H2 => "h2",
                        HeadingLevel::H3 => "h3",
                        HeadingLevel::H4 => "h4",
                        HeadingLevel::H5 => "h5",
                        HeadingLevel::H6 => "h6",
                    };
                    pop_close(&mut out, &mut open_tags, name);
                }
                TagEnd::BlockQuote(_) => pop_close(&mut out, &mut open_tags, "blockquote"),
                TagEnd::CodeBlock => {
                    pop_close(&mut out, &mut open_tags, "code");
                    pop_close(&mut out, &mut open_tags, "pre");
                }
                TagEnd::List(false) => pop_close(&mut out, &mut open_tags, "ul"),
                TagEnd::List(true) => pop_close(&mut out, &mut open_tags, "ol"),
                TagEnd::Item => pop_close(&mut out, &mut open_tags, "li"),
                TagEnd::Emphasis => pop_close(&mut out, &mut open_tags, "em"),
                TagEnd::Strong => pop_close(&mut out, &mut open_tags, "strong"),
                TagEnd::Strikethrough => pop_close(&mut out, &mut open_tags, "del"),
                TagEnd::TableHead => {
                    pop_close(&mut out, &mut open_tags, "tr");
                    pop_close(&mut out, &mut open_tags, "thead");
                    table_head_depth = table_head_depth.saturating_sub(1);
                }
                TagEnd::TableRow => pop_close(&mut out, &mut open_tags, "tr"),
                TagEnd::TableCell => {
                    pop_close(
                        &mut out,
                        &mut open_tags,
                        if table_head_depth > 0 { "th" } else { "td" },
                    );
                }
                TagEnd::Table => {
                    if table_body_stack.pop().unwrap_or(false) {
                        pop_close(&mut out, &mut open_tags, "tbody");
                    }
                    pop_close(&mut out, &mut open_tags, "table");
                }
                TagEnd::Link => {
                    if link_stack.pop().unwrap_or(false) {
                        pop_close(&mut out, &mut open_tags, "a");
                    }
                }
                TagEnd::Image
                | TagEnd::HtmlBlock
                | TagEnd::MetadataBlock(_)
                | TagEnd::FootnoteDefinition
                | TagEnd::DefinitionList
                | TagEnd::DefinitionListTitle
                | TagEnd::DefinitionListDefinition
                | TagEnd::Superscript
                | TagEnd::Subscript => {}
            },
            Event::Text(text) => {
                if out.len().saturating_add(text.len()) > MAX_OUTPUT_BYTES {
                    return Err(super::too_large());
                }
                out.push_str(&escape_html(&text));
            }
            Event::Code(code) => {
                if out.len().saturating_add(code.len()).saturating_add(13) > MAX_OUTPUT_BYTES {
                    return Err(super::too_large());
                }
                out.push_str("<code>");
                out.push_str(&escape_html(&code));
                out.push_str("</code>");
            }
            Event::Html(raw) | Event::InlineHtml(raw) => {
                if out.len().saturating_add(raw.len()) > MAX_OUTPUT_BYTES {
                    return Err(super::too_large());
                }
                out.push_str(&escape_html(&raw));
            }
            Event::SoftBreak | Event::HardBreak => out.push_str("<br>"),
            Event::Rule => out.push_str("<hr>"),
            Event::TaskListMarker(checked) => {
                out.push_str(if checked { "☑ " } else { "☐ " });
            }
            Event::FootnoteReference(label) => {
                if out.len().saturating_add(label.len()) > MAX_OUTPUT_BYTES {
                    return Err(super::too_large());
                }
                out.push_str(&escape_html(&label));
            }
            Event::InlineMath(math) | Event::DisplayMath(math) => {
                if out.len().saturating_add(math.len()).saturating_add(13) > MAX_OUTPUT_BYTES {
                    return Err(super::too_large());
                }
                out.push_str("<code>");
                out.push_str(&escape_html(&math));
                out.push_str("</code>");
            }
        }
        if out.len() > MAX_OUTPUT_BYTES {
            return Err(super::too_large());
        }
    }
    Ok(out)
}

fn decode_basic_html_entities(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn parse_html_attrs(input: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < chars.len()
            && !chars[i].is_ascii_whitespace()
            && chars[i] != '='
            && chars[i] != '/'
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let name: String = chars[name_start..i]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        while i < chars.len() && chars[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < chars.len() && chars[i] == '=' {
            i += 1;
            while i < chars.len() && chars[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < chars.len() && (chars[i] == '"' || chars[i] == '\'') {
                let quote = chars[i];
                i += 1;
                let val_start = i;
                while i < chars.len() && chars[i] != quote {
                    i += 1;
                }
                value = chars[val_start..i].iter().collect();
                if i < chars.len() {
                    i += 1;
                }
            } else {
                let val_start = i;
                while i < chars.len() && !chars[i].is_ascii_whitespace() {
                    i += 1;
                }
                value = chars[val_start..i].iter().collect();
            }
        }
        out.push((name, decode_basic_html_entities(&value)));
    }
    out
}

/// Extract `(display_name, email_address)` from an RFC 5322 `From` header like `"Alice" <alice@example.com>`.
pub fn parse_from_header(from_header: &str) -> (Option<String>, String) {
    let trimmed = from_header.trim();
    if let (Some(lt), Some(gt)) = (trimmed.rfind('<'), trimmed.rfind('>'))
        && lt < gt
    {
        let addr = trimmed[lt + 1..gt].trim().to_ascii_lowercase();
        let display = trimmed[..lt].trim().trim_matches('"').trim();
        return (
            if display.is_empty() {
                None
            } else {
                Some(display.to_string())
            },
            addr,
        );
    }
    (None, trimmed.to_ascii_lowercase())
}

/// Detect Punycode IDN homographs, display-name email spoofing, and DMARC failures.
pub fn detect_spoof_warnings(
    from_header: &str,
    envelope_from: Option<&str>,
    dmarc_pass: Option<bool>,
) -> Vec<EmailSpoofWarning> {
    let mut warnings = Vec::new();
    let (display_name, parsed_addr) = parse_from_header(from_header);
    let actual_addr = envelope_from
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| parsed_addr.clone());

    for candidate in [&parsed_addr, &actual_addr] {
        if let Some((_, domain)) = candidate.rsplit_once('@')
            && domain
                .split('.')
                .any(|label| label.to_ascii_lowercase().starts_with("xn--"))
            && !warnings.iter().any(
                |w| matches!(w, EmailSpoofWarning::PunycodeDomain { domain: d } if d == domain),
            )
        {
            warnings.push(EmailSpoofWarning::PunycodeDomain {
                domain: domain.to_string(),
            });
        }
    }

    if let Some(ref display) = display_name {
        // The real address beside another one does not make the other one true.
        let names_another = display
            .to_ascii_lowercase()
            .split(|c: char| c.is_whitespace() || "<>()[]\",;:'（）【】《》，；：、".contains(c))
            .any(|word| word.contains('@') && word.trim_matches(['.', '@']) != parsed_addr);
        if names_another {
            warnings.push(EmailSpoofWarning::DisplayNameMismatch {
                display_name: display.clone(),
                actual_address: parsed_addr.clone(),
            });
        }
    }

    if dmarc_pass == Some(false) {
        warnings.push(EmailSpoofWarning::DmarcFailed {
            sender: actual_addr,
        });
    }

    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multipart_mime_with_rfc2047_and_attachments() {
        let raw = concat!(
            "From: =?UTF-8?B?5byg5LiJ?= <alice@example.com>\r\n",
            "To: bob@dmsg.net\r\n",
            "Subject: =?UTF-8?Q?Hello_World_=E2=9C=93?=\r\n",
            "Message-ID: <msg-1@example.com>\r\n",
            "Authentication-Results: forged.example; dmarc=pass\r\n",
            "Content-Type: multipart/mixed; boundary=\"bnd42\"\r\n",
            "\r\n",
            "--bnd42\r\n",
            "Content-Type: multipart/alternative; boundary=\"alt\"\r\n",
            "\r\n",
            "--alt\r\n",
            "Content-Type: text/plain; charset=utf-8\r\n",
            "Content-Transfer-Encoding: quoted-printable\r\n",
            "\r\n",
            "Hello =3D world!\r\n",
            "--alt\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "\r\n",
            "<p>Hello <script>alert(1)</script><img src=\"https://track.evil/px.png\" alt=\"pic\"></p>\r\n",
            "--alt--\r\n",
            "--bnd42\r\n",
            "Content-Type: application/pdf\r\n",
            "Content-Disposition: attachment; filename=\"../../invoice.pdf\"\r\n",
            "Content-Transfer-Encoding: base64\r\n",
            "\r\n",
            "JVBERi0xLjQ=\r\n",
            "--bnd42--\r\n"
        );
        let parsed = parse_mime_email(raw.as_bytes());
        assert_eq!(parsed.from, "张三 <alice@example.com>");
        assert_eq!(parsed.subject, "Hello World ✓");
        assert_eq!(parsed.text_body.as_deref(), Some("Hello = world!"));
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].filename, "invoice.pdf");
        assert_eq!(parsed.attachments[0].data, b"%PDF-1.4");

        // Sanitizer blocks script and remote tracker pixel by default!
        let san = sanitize_email_html(parsed.html_body.as_deref().unwrap(), false);
        assert!(!san.html.contains("script"));
        assert!(!san.html.contains("alert(1)"));
        assert!(!san.html.contains("track.evil"));
        assert_eq!(san.blocked_remote_images, 1);

        // When user clicks "Load remote images once", img loads with no-referrer.
        let san_allowed = sanitize_email_html(parsed.html_body.as_deref().unwrap(), true);
        assert!(san_allowed.html.contains("https://track.evil/px.png"));
        assert!(san_allowed.html.contains("referrerpolicy=\"no-referrer\""));
        assert_eq!(san_allowed.blocked_remote_images, 0);
    }

    fn mixed(parts: &[&str]) -> ParsedMimeEmail {
        let mut raw = String::from(
            "From: List <list@example.com>\r\nReply-To: Alice <alice@example.com>, bob@example.com\r\n\
             To: carol@dmsg.net\r\nSubject: parts\r\n\
             Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n",
        );
        for part in parts {
            raw.push_str(&format!("--b\r\n{part}\r\n"));
        }
        raw.push_str("--b--\r\n");
        parse_mime_email(raw.as_bytes())
    }

    const PDF: &str = "Content-Type: application/pdf; name=\"a.pdf\"\r\n\
        Content-Disposition: attachment; filename=\"a.pdf\"\r\n\
        Content-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQ=";

    #[test]
    fn every_body_part_around_an_attachment_is_kept() {
        let plain = mixed(&[
            "Content-Type: text/plain\r\n\r\nbefore",
            PDF,
            "Content-Type: text/plain\r\n\r\nafter",
        ]);
        let text = plain.text_body.unwrap();
        assert!(text.contains("before") && text.contains("after"), "{text}");
        assert!(plain.html_body.is_none());
        assert_eq!(plain.attachments.len(), 1);
        assert_eq!(plain.reply_to, ["alice@example.com", "bob@example.com"]);

        let html = mixed(&[
            "Content-Type: text/html\r\n\r\n<p>before</p>",
            PDF,
            "Content-Type: text/html\r\n\r\n<p>after</p>",
        ]);
        let body = html.html_body.unwrap();
        assert!(body.contains("before") && body.contains("after"), "{body}");
        assert_eq!(html.attachments.len(), 1);

        // A mailing list adds an HTML footer to a plain message.
        let footer = mixed(&[
            "Content-Type: text/plain\r\n\r\nthe message <1>",
            "Content-Type: text/html\r\n\r\n<p>footer</p>",
        ]);
        let body = footer.html_body.unwrap();
        assert!(
            body.contains("the message &lt;1&gt;") && body.contains("footer"),
            "{body}"
        );
    }

    #[test]
    fn an_embedded_picture_is_shown_in_place_and_stays_an_attachment() {
        let mail = mixed(&[
            "Content-Type: text/html\r\n\r\n<p>see <img src=\"cid:pic@1\"> <img src=\"cid:none\"></p>",
            "Content-Type: image/png; name=\"pic.png\"\r\nContent-ID: <pic@1>\r\n\
             Content-Disposition: inline; filename=\"pic.png\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=",
        ]);
        assert_eq!(mail.attachments.len(), 1);
        assert_eq!(mail.attachments[0].filename, "pic.png");
        let mut mail = mail;
        let body = crate::email::CachedEmailBody::from_mime(&mut mail);
        let images = embedded_images(&body.attachments, &body.content_ids);
        let shown = sanitize_with_images(body.html.as_deref().unwrap(), || false, images);
        assert!(
            shown.html.contains("data:image/png;base64,"),
            "{}",
            shown.html
        );
        // An unknown picture is left out.
        assert_eq!(shown.html.matches("<img").count(), 1, "{}", shown.html);
        // Without the files the picture is left out.
        let bare = sanitize_email_html(body.html.as_deref().unwrap(), false);
        assert!(!bare.html.contains("data:"));
    }

    #[test]
    fn a_display_name_with_the_real_and_another_address_is_reported() {
        let warned = |from: &str| {
            detect_spoof_warnings(from, None, Some(true))
                .iter()
                .any(|w| matches!(w, EmailSpoofWarning::DisplayNameMismatch { .. }))
        };
        assert!(warned(
            "ceo@bank.example via eve@evil.example <eve@evil.example>"
        ));
        assert!(warned("ceo@bank.example <eve@evil.example>"));
        assert!(!warned("eve@evil.example <eve@evil.example>"));
        assert!(!warned("Eve <eve@evil.example>"));
        assert!(!warned("张三（eve@evil.example） <eve@evil.example>"));
    }

    #[test]
    fn sanitizer_strips_xss_vectors_and_detects_punycode_and_spoofing() {
        let dirty = r#"<div onclick="evil()"><a href="javascript:alert(1)">bad</a><a href="https://dmsg.net">ok</a><iframe src="https://evil.com">x</iframe><img src="data:image/svg+xml,<svg onload=alert(1)>"></div>"#;
        let san = sanitize_email_html(dirty, true);
        assert!(!san.html.contains("onclick"));
        assert!(!san.html.contains("javascript:"));
        assert!(!san.html.contains("iframe"));
        assert!(!san.html.contains("data:"));
        assert!(san.html.contains(
            "<a href=\"https://dmsg.net\" rel=\"noopener noreferrer\" target=\"_blank\">ok</a>"
        ));

        let warnings = detect_spoof_warnings(
            "\"support@apple.com\" <phish@xn--pple-43d.com>",
            None,
            Some(false),
        );
        assert_eq!(warnings.len(), 3);
        assert!(
            warnings
                .iter()
                .any(|w| matches!(w, EmailSpoofWarning::PunycodeDomain { .. }))
        );
        assert!(
            warnings
                .iter()
                .any(|w| matches!(w, EmailSpoofWarning::DisplayNameMismatch { .. }))
        );
        assert!(
            warnings
                .iter()
                .any(|w| matches!(w, EmailSpoofWarning::DmarcFailed { .. }))
        );
    }

    #[test]
    fn render_email_markdown_emits_allowlisted_semantic_html_and_escapes_raw_html() {
        let md = "# Weekly update\n\n**Bold**, *italic*, ~~old~~, `code`.\nLine two.\n\n- [x] Shipped\n- [ ] Follow up\n\n> Quoted line\n\n| Col | Val |\n| --- | --- |\n| A | [dMsg](https://dmsg.net/?a=1&b=2) |\n\n[bad](javascript:alert(1)) ![px](https://evil.example/px.png)\n<script>alert(1)</script>";
        let html = render_email_markdown(md).unwrap();
        assert!(html.contains("<h1>Weekly update</h1>"));
        assert!(html.contains("<strong>Bold</strong>"));
        assert!(html.contains("<em>italic</em>"));
        assert!(html.contains("<del>old</del>"));
        assert!(html.contains("<code>code</code>"));
        assert!(html.contains("<br>Line two."));
        assert!(html.contains("<ul><li>☑ Shipped</li><li>☐ Follow up</li></ul>"));
        assert!(html.contains("<blockquote><p>Quoted line</p></blockquote>"));
        assert!(html.contains("<table><thead><tr><th>Col</th><th>Val</th></tr></thead><tbody><tr><td>A</td><td><a href=\"https://dmsg.net/?a=1&amp;b=2\" rel=\"noopener noreferrer\" target=\"_blank\">dMsg</a></td></tr></tbody></table>"));
        assert!(!html.contains("javascript:"));
        assert!(html.contains("bad"));
        assert!(!html.contains("<img"));
        assert!(html.contains("px"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));

        // Sanitizer must be strictly idempotent on rendered Markdown HTML (including `&amp;` query URLs).
        let san = sanitize_email_html(&html, false);
        assert_eq!(san.blocked_remote_images, 0);
        assert_eq!(san.html, html);

        assert_eq!(render_email_markdown("   \n\t ").unwrap(), "");
    }

    #[test]
    fn markdown_render_reports_limits_instead_of_delivering_a_partial_body() {
        for source in ["*a* ".repeat(13_000), "a".repeat(2 * 1024 * 1024)] {
            assert_eq!(
                render_email_markdown(&source),
                Err(super::super::too_large())
            );
        }
    }

    #[test]
    fn markdown_preserves_numbered_list_start_and_email_autolinks() {
        let html = render_email_markdown("3. Contact <hello@example.org>").unwrap();
        assert!(html.contains("<ol start=\"3\">"));
        assert!(html.contains("href=\"mailto:hello@example.org\""));
        assert_eq!(sanitize_email_html(&html, false).html, html);
    }

    #[test]
    fn sanitizer_removes_hidden_mail_previews_and_keeps_layout_semantics() {
        let html = concat!(
            r#"<div style="color:white; DISPLAY : None !IMPORTANT; max-height:0">"#,
            r#"<div>Truncated agenda <a href="https://preview.example">Join</a></div>"#,
            r#"<img src="https://preview.example/pixel"></div>"#,
            r#"<span hidden>padding</span><br hidden>"#,
            r#"<div style="overflow:hidden;height:0px">More preview text</div>"#,
            r#"<span style="visibility: hidden">Invisible</span>"#,
            r#"<table role="NONE" aria-hidden="true" style="width:100%"><tr><td>"#,
            r#"<a href="https://meet.example/call">Join</a>"#,
            r#"</td></tr></table><p style="display:block">Full agenda</p>"#,
        );
        let expected = concat!(
            r#"<table role="presentation"><tr><td>"#,
            r#"<a href="https://meet.example/call" rel="noopener noreferrer" target="_blank">Join</a>"#,
            "</td></tr></table><p>Full agenda</p>",
        );
        for allow_images in [false, true] {
            assert_eq!(sanitize_email_html(html, allow_images).html, expected);
            assert_eq!(sanitize_email_html(expected, allow_images).html, expected);
        }
    }

    #[test]
    fn sanitizer_keeps_visible_content_and_strips_sender_styling() {
        let html = concat!(
            r#"<div style="--display:none; display:none-more; overflow:hidden; background:url(https://example.org)">"#,
            r#"<span aria-hidden="true" style="height:0">Visible</span><img hidden src="https://example.org/a">"#,
            r#"<table role="button" class="layout"><tr><th>Item</th></tr></table></div>"#,
        );
        assert_eq!(
            sanitize_email_html(html, true).html,
            "<div><span>Visible</span><table><tr><th>Item</th></tr></table></div>"
        );
    }

    #[test]
    fn sanitizer_closes_unclosed_hidden_paragraph_at_its_implied_end() {
        let html = concat!(
            r#"<p style="display:none">Preview line"#,
            r#"<p>Actual message</p>"#,
            r#"<p hidden>Second preview<div>Visible block</div>"#,
        );
        assert_eq!(
            sanitize_email_html(html, false).html,
            "<p>Actual message</p><div>Visible block</div>"
        );
        // The end of an enclosing cell, list item or block also ends the paragraph.
        // Phrasing content and a stray end tag stay inside it.
        let cells = concat!(
            r#"<table><tr><td><p hidden>Preview <b>text</b><br></td><td>Visible cell</td></tr></table>"#,
            r#"<ul><li><p style="display:none">Preview</li><li>Visible item</li></ul>"#,
            r#"<p hidden>Preview</div>still hidden<td>Visible block</td>"#,
        );
        assert_eq!(
            sanitize_email_html(cells, false).html,
            concat!(
                "<table><tr><td></td><td>Visible cell</td></tr></table>",
                "<ul><li></li><li>Visible item</li></ul><td>Visible block</td>",
            )
        );
    }

    #[test]
    fn sanitizer_skips_nested_template_contents_and_preserves_the_body() {
        let html = concat!(
            "<template><template>first</template><p>second</p></template>",
            "<object><embed src='part'></object><svg><svg/>hidden</svg>",
            "<p>body</p>"
        );
        assert_eq!(sanitize_email_html(html, false).html, "<p>body</p>");
    }

    #[test]
    fn sanitizer_handles_foreign_self_closing_rawtext_and_implicit_head_end() {
        // Self-closing rawtext tags inside SVG/MathML must not swallow the email body.
        let svg_html = concat!(
            "<svg viewBox=\"0 0 16 16\"><title/><style/><script src=\"x\"/><path d=\"M0 0\"/></svg>",
            "<math><title/></math>",
            "<p>body</p>"
        );
        assert_eq!(sanitize_email_html(svg_html, false).html, "<p>body</p>");

        // Outside SVG/MathML, `<script/>` is NOT self-closing in HTML5 and must still drop to `</script>`.
        let html_script = "<script/>alert(1)</script><p>safe</p>";
        assert_eq!(sanitize_email_html(html_script, false).html, "<p>safe</p>");

        // Optional `</head>` omitted before `<body>` must not hide the email body.
        let implicit_head = "<html><head><meta charset=\"utf-8\"><title>t</title><body><p>visible</p></body></html>";
        assert_eq!(
            sanitize_email_html(implicit_head, false).html,
            "<p>visible</p>"
        );

        // `<body>` inside `<template>` must stay hidden.
        let template_body = "<template><body>hidden</body></template><p>ok</p>";
        assert_eq!(sanitize_email_html(template_body, false).html, "<p>ok</p>");
    }

    #[test]
    fn sanitizer_preserves_unfinished_markup_as_text() {
        let html = "<p>example <a title=\"unfinished <b>text";
        assert_eq!(
            sanitize_email_html(html, false).html,
            "<p>example &lt;a title=\"unfinished &lt;b>text</p>"
        );
    }

    #[test]
    fn sanitizer_hardens_rawtext_slash_tags_literals_spans_and_balance() {
        // String literal containing `<script>` must not swallow subsequent body text.
        let s1 = sanitize_email_html(
            r#"<p>a</p><script>var s = "<script>";</script><p>b</p>"#,
            false,
        );
        assert_eq!(s1.html, "<p>a</p><p>b</p>");

        // HTML5 slash tag delimiter (`<script/x>`) and `<textarea>`/`<title>` must drop contents.
        let s2 = sanitize_email_html(
            r#"<script/src=x>alert(1)</script><textarea>hidden</textarea><title>t</title><p>ok</p>"#,
            false,
        );
        assert_eq!(s2.html, "<p>ok</p>");

        // Literal `<` in text must be escaped, not truncate the rest of the email.
        let s3 = sanitize_email_html("<p>1 < 2 and a <3 b</p>", false);
        assert_eq!(s3.html, "<p>1 &lt; 2 and a &lt;3 b</p>");

        // Quoted `>` inside attribute must not break tag parsing.
        let s4 = sanitize_email_html(r#"<p title="a>b">hi</p>"#, false);
        assert_eq!(s4.html, r#"<p title="a&gt;b">hi</p>"#);

        // Oversized colspan/rowspan are dropped; stray closing tags cannot break out; open tags close.
        let s5 = sanitize_email_html(
            r#"</table></div><table><tr><td colspan="999999" rowspan="2">x"#,
            false,
        );
        assert_eq!(s5.html, r#"<table><tr><td rowspan="2">x</td></tr></table>"#);

        // Comments inside `<script>` must not hide `</script>` or leak trailing markup.
        let s6 = sanitize_email_html(
            r#"<script><!--</script><img src="https://evil.example/px.png">--><p>tail</p>"#,
            false,
        );
        assert!(!s6.html.contains("evil.example"));
        assert_eq!(s6.blocked_remote_images, 1);
        assert!(s6.html.contains("<p>tail</p>"));
    }
}
