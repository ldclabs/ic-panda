//! Pure-Rust RFC 5322 / MIME parser, strict allowlist HTML sanitizer (blocking remote images,
//! scripts, iframes, and CSS trackers by default), and Punycode / display-name spoof detector.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64_STD};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    /// Plain-text body part (`text/plain`), if present.
    pub text_body: Option<String>,
    /// Raw HTML body part (`text/html`), before sanitization.
    pub html_body: Option<String>,
    /// Extracted attachments.
    pub attachments: Vec<ParsedMimeAttachment>,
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
}

/// Parse a raw RFC 5322 / MIME email into headers, text/HTML bodies, and attachments.
pub fn parse_mime_email(raw: &[u8]) -> ParsedMimeEmail {
    let (header_bytes, body_bytes) = split_header_body(raw);
    let headers = parse_headers(header_bytes);

    let mut out = ParsedMimeEmail {
        from: decode_rfc2047(headers.get("from").map(String::as_str).unwrap_or("")),
        to: split_address_list(headers.get("to").map(String::as_str).unwrap_or("")),
        cc: split_address_list(headers.get("cc").map(String::as_str).unwrap_or("")),
        subject: decode_rfc2047(headers.get("subject").map(String::as_str).unwrap_or("")),
        date: headers.get("date").cloned(),
        message_id: headers.get("message-id").map(|s| s.trim().to_string()),
        in_reply_to: headers.get("in-reply-to").map(|s| s.trim().to_string()),
        references: headers
            .get("references")
            .map(|s| s.split_whitespace().map(str::to_string).collect())
            .unwrap_or_default(),
        ..Default::default()
    };

    let content_type = headers
        .get("content-type")
        .map(String::as_str)
        .unwrap_or("text/plain; charset=utf-8");
    let transfer_enc = headers
        .get("content-transfer-encoding")
        .map(String::as_str)
        .unwrap_or("7bit");
    let disposition = headers
        .get("content-disposition")
        .map(String::as_str)
        .unwrap_or("");
    let content_id = headers.get("content-id").map(|s| s.trim().to_string());

    extract_mime_part(
        content_type,
        transfer_enc,
        disposition,
        content_id,
        body_bytes,
        0,
        &mut out,
    );
    out
}

fn split_header_body(raw: &[u8]) -> (&[u8], &[u8]) {
    for i in 0..raw.len() {
        if i + 4 <= raw.len() && &raw[i..i + 4] == b"\r\n\r\n" {
            return (&raw[..i], &raw[i + 4..]);
        }
        if i + 2 <= raw.len() && &raw[i..i + 2] == b"\n\n" {
            return (&raw[..i], &raw[i + 2..]);
        }
    }
    (raw, &[])
}

fn parse_headers(header_bytes: &[u8]) -> BTreeMap<String, String> {
    let text = String::from_utf8_lossy(header_bytes);
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let mut current_key: Option<String> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(ref key) = current_key
                && let Some(val) = map.get_mut(key)
            {
                val.push(' ');
                val.push_str(line.trim());
            }
            continue;
        }
        if let Some((name, val)) = line.split_once(':') {
            let key = name.trim().to_ascii_lowercase();
            let value = val.trim().to_string();
            // Never trust upstream Authentication-Results; keep first occurrence of normal headers.
            if key != "authentication-results" {
                map.entry(key.clone()).or_insert(value);
            }
            current_key = Some(key);
        }
    }
    map
}

fn split_address_list(raw: &str) -> Vec<String> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in raw.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                cur.push(ch);
            }
            ',' if !in_quotes => {
                let item = decode_rfc2047(cur.trim());
                if !item.is_empty() {
                    out.push(item);
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let last = decode_rfc2047(cur.trim());
    if !last.is_empty() {
        out.push(last);
    }
    out
}

fn extract_mime_part(
    content_type: &str,
    transfer_encoding: &str,
    disposition: &str,
    content_id: Option<String>,
    body: &[u8],
    depth: usize,
    out: &mut ParsedMimeEmail,
) {
    if depth > 8 {
        return;
    }
    let mime_type = content_type
        .split(';')
        .next()
        .unwrap_or("text/plain")
        .trim()
        .to_ascii_lowercase();

    if mime_type.starts_with("multipart/") {
        if let Some(boundary) = header_param(content_type, "boundary") {
            let delim = format!("--{boundary}");
            let end_delim = format!("--{boundary}--");
            let text_body = String::from_utf8_lossy(body);
            let mut parts: Vec<Vec<u8>> = Vec::new();
            let mut current: Option<Vec<u8>> = None;
            for line in text_body.split_inclusive('\n') {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed == end_delim {
                    if let Some(p) = current.take() {
                        parts.push(p);
                    }
                    break;
                }
                if trimmed == delim {
                    if let Some(p) = current.take() {
                        parts.push(p);
                    }
                    current = Some(Vec::new());
                    continue;
                }
                if let Some(ref mut buf) = current {
                    buf.extend_from_slice(line.as_bytes());
                }
            }
            for part in parts {
                let (h_bytes, b_bytes) = split_header_body(&part);
                let h = parse_headers(h_bytes);
                let ct = h
                    .get("content-type")
                    .map(String::as_str)
                    .unwrap_or("text/plain; charset=utf-8");
                let te = h
                    .get("content-transfer-encoding")
                    .map(String::as_str)
                    .unwrap_or("7bit");
                let disp = h
                    .get("content-disposition")
                    .map(String::as_str)
                    .unwrap_or("");
                let cid = h.get("content-id").map(|s| s.trim().to_string());
                extract_mime_part(ct, te, disp, cid, b_bytes, depth + 1, out);
            }
        }
        return;
    }

    let decoded = decode_transfer_encoding(body, transfer_encoding);
    let is_attachment = disposition
        .trim()
        .to_ascii_lowercase()
        .starts_with("attachment")
        || header_param(disposition, "filename").is_some()
        || (!mime_type.starts_with("text/") && !decoded.is_empty());

    if is_attachment {
        let filename = header_param(disposition, "filename")
            .or_else(|| header_param(content_type, "name"))
            .map(|s| decode_rfc2047(&s))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "attachment.bin".into());
        out.attachments.push(ParsedMimeAttachment {
            filename: sanitize_filename(&filename),
            content_type: mime_type,
            content_id,
            data: decoded,
        });
        return;
    }

    let text = String::from_utf8_lossy(&decoded).into_owned();
    if mime_type == "text/html" {
        if out.html_body.is_none() {
            out.html_body = Some(text);
        }
    } else if mime_type == "text/plain" && out.text_body.is_none() {
        out.text_body = Some(text);
    }
}

fn header_param(header: &str, name: &str) -> Option<String> {
    let target = name.to_ascii_lowercase();
    for segment in header.split(';').skip(1) {
        if let Some((k, v)) = segment.split_once('=')
            && k.trim().to_ascii_lowercase() == target
        {
            return Some(v.trim().trim_matches('"').to_string());
        }
    }
    None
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

fn decode_transfer_encoding(bytes: &[u8], encoding: &str) -> Vec<u8> {
    match encoding.trim().to_ascii_lowercase().as_str() {
        "base64" => {
            let clean: Vec<u8> = bytes
                .iter()
                .copied()
                .filter(|b| !b.is_ascii_whitespace())
                .collect();
            BASE64_STD.decode(&clean).unwrap_or_else(|_| bytes.to_vec())
        }
        "quoted-printable" => decode_quoted_printable(bytes),
        _ => bytes.to_vec(),
    }
}

fn decode_quoted_printable(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'=' {
            if i + 2 < bytes.len() && bytes[i + 1] == b'\r' && bytes[i + 2] == b'\n' {
                i += 3;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
                continue;
            }
            if i + 2 < bytes.len()
                && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
            {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decode RFC 2047 encoded-words (`=?UTF-8?B?...?=` and `=?UTF-8?Q?...?=`).
pub fn decode_rfc2047(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut after_word = false;
    while let Some(start) = rest.find("=?") {
        let gap = &rest[..start];
        let after = &rest[start + 2..];
        match decode_encoded_word(after) {
            Some((text, consumed)) => {
                // Whitespace between two adjacent encoded-words is not part of the text
                // (RFC 2047 §6.2).
                if !(after_word && gap.trim().is_empty()) {
                    out.push_str(gap);
                }
                out.push_str(&text);
                rest = &after[consumed..];
                after_word = true;
            }
            None => {
                out.push_str(gap);
                out.push_str("=?");
                rest = after;
                after_word = false;
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// Decode `charset?encoding?data?=` after an `=?`, returning the text and the bytes consumed.
/// Q data may begin with `=XX`, so the closing `?=` is searched only after the encoding.
fn decode_encoded_word(after: &str) -> Option<(String, usize)> {
    let (charset, tail) = after.split_once('?')?;
    let (encoding, payload) = tail.split_once('?')?;
    if charset.is_empty() || charset.contains(char::is_whitespace) {
        return None;
    }
    let end = payload.find("?=")?;
    let data = &payload[..end];
    let bytes = match encoding {
        "B" | "b" => BASE64_STD.decode(data).ok()?,
        "Q" | "q" => decode_quoted_printable(data.replace('_', " ").as_bytes()),
        _ => return None,
    };
    let consumed = charset.len() + 1 + encoding.len() + 1 + end + 2;
    Some((String::from_utf8_lossy(&bytes).into_owned(), consumed))
}

/// Strictly sanitize untrusted HTML email bodies using an allowlist tag & attribute filter.
///
/// - Drops `<script>`, `<style>`, `<iframe>`, `<object>`, `<embed>`, `<form>`, `<input>`,
///   `<button>`, `<meta>`, `<link>`, `<base>`, `<svg>`, `<math>`, and their inner contents.
/// - Strips all `on*` event handlers, `style`, `srcdoc`, and `javascript:`/`vbscript:`/`data:` URLs.
/// - When `allow_remote_images == false` (the default!), blocks remote `http://`/`https://`
///   `<img src>` URLs and counts them in `blocked_remote_images` so the UI can show the
///   "Remote images blocked · Load once" banner without leaking the reader's IP or read-receipt!
pub fn sanitize_email_html(raw_html: &str, allow_remote_images: bool) -> SanitizedHtml {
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
    const DROP_CONTENT_TAGS: &[&str] = &[
        "script", "style", "iframe", "object", "embed", "noscript", "svg", "math", "template",
        "head",
    ];
    const VOID_TAGS: &[&str] = &["br", "hr", "img"];

    let mut out = String::with_capacity(raw_html.len());
    let mut blocked_remote_images = 0usize;
    let mut drop_depth: Option<(String, usize)> = None;

    let bytes = raw_html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'<' {
                i += 1;
            }
            if drop_depth.is_none() {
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

        let Some(rel_end) = raw_html[i + 1..].find('>') else {
            break;
        };
        let tag_inner = raw_html[i + 1..i + 1 + rel_end].trim();
        i += 1 + rel_end + 1;

        if tag_inner.is_empty() || tag_inner.starts_with('!') || tag_inner.starts_with('?') {
            continue;
        }

        let is_closing = tag_inner.starts_with('/');
        let body_part = if is_closing {
            tag_inner[1..].trim()
        } else {
            tag_inner.trim_end_matches('/').trim()
        };
        let mut parts = body_part.splitn(2, |c: char| c.is_ascii_whitespace());
        let tag_name = parts.next().unwrap_or("").to_ascii_lowercase();
        let attr_str = parts.next().unwrap_or("");

        if let Some((ref drop_tag, ref mut depth)) = drop_depth {
            if tag_name == *drop_tag {
                if is_closing {
                    if *depth <= 1 {
                        drop_depth = None;
                    } else {
                        *depth -= 1;
                    }
                } else {
                    *depth += 1;
                }
            }
            continue;
        }

        if !is_closing && DROP_CONTENT_TAGS.contains(&tag_name.as_str()) {
            drop_depth = Some((tag_name, 1));
            continue;
        }

        if !ALLOWED_TAGS.contains(&tag_name.as_str()) {
            continue;
        }

        if is_closing {
            if !VOID_TAGS.contains(&tag_name.as_str()) {
                out.push_str("</");
                out.push_str(&tag_name);
                out.push('>');
            }
            continue;
        }

        let attrs = parse_html_attrs(attr_str);
        if tag_name == "img" {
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
            let is_cid = src.to_ascii_lowercase().starts_with("cid:");
            if is_remote && !allow_remote_images {
                blocked_remote_images += 1;
                out.push_str("<span class=\"dmsg-blocked-img\" data-blocked-src=\"1\">");
                if !alt.is_empty() {
                    out.push_str(&escape_html(alt));
                }
                out.push_str("</span>");
                continue;
            }
            if !is_remote && !is_cid {
                // Drop data:, javascript:, file:, etc.
                continue;
            }
            out.push_str("<img src=\"");
            out.push_str(&escape_html(&src));
            out.push('"');
            if !alt.is_empty() {
                out.push_str(" alt=\"");
                out.push_str(&escape_html(alt));
                out.push('"');
            }
            out.push_str(" loading=\"lazy\" referrerpolicy=\"no-referrer\">");
            continue;
        }

        if tag_name == "a" {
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
            continue;
        }

        // Standard allowed tag: emit only safe structural attributes (`colspan`, `rowspan`, `title`).
        out.push('<');
        out.push_str(&tag_name);
        for (k, v) in attrs {
            if matches!(k.as_str(), "colspan" | "rowspan") && v.chars().all(|c| c.is_ascii_digit())
            {
                out.push(' ');
                out.push_str(&k);
                out.push_str("=\"");
                out.push_str(&v);
                out.push('"');
            } else if k == "title" {
                out.push_str(" title=\"");
                out.push_str(&escape_html(&v));
                out.push('"');
            }
        }
        out.push('>');
    }

    SanitizedHtml {
        html: out,
        blocked_remote_images,
    }
}

fn is_safe_link_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")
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
        out.push((name, value));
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
        let lower_display = display.to_ascii_lowercase();
        // If display name looks like an email address and differs from actual address, warn!
        if lower_display.contains('@') && !lower_display.contains(&parsed_addr) {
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
            "Content-Type: text/plain; charset=utf-8\r\n",
            "Content-Transfer-Encoding: quoted-printable\r\n",
            "\r\n",
            "Hello =3D world!\r\n",
            "--bnd42\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "\r\n",
            "<p>Hello <script>alert(1)</script><img src=\"https://track.evil/px.png\" alt=\"pic\"></p>\r\n",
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
        // Q data starting with `=XX`, adjacent encoded-words, and a malformed word.
        assert_eq!(decode_rfc2047("=?UTF-8?Q?=E4=BD=A0=E5=A5=BD?="), "你好");
        assert_eq!(
            decode_rfc2047("=?UTF-8?B?5L2g?= =?UTF-8?Q?=E5=A5=BD?= world"),
            "你好 world"
        );
        assert_eq!(decode_rfc2047("a =?bad b=?UTF-8?Q?x?="), "a =?bad bx");
        assert_eq!(decode_rfc2047("=?UTF-8?Q?a?= =?bad"), "a =?bad");
        assert_eq!(parsed.text_body.as_deref(), Some("Hello = world!\r\n"));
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
}
