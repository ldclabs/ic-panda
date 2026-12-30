//! Pure-Rust RFC 5322 / MIME parser, Markdown renderer, and Punycode / display-name spoof detector.
//! HTML bodies are sanitized by [`mail_model::html::read_html`].

use base64::{Engine, engine::general_purpose::STANDARD as BASE64_STD};
use mail_model::html::{escape_html, is_safe_link_url, read_html};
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
    /// True when `List-Id`, `Mailing-List`, or `X-Mailing-List` headers are present.
    pub has_list_id: bool,
    /// True when `List-Post` (other than `NO`) or `Precedence: list` headers are present.
    pub has_list_post: bool,
    /// True when `List-Unsubscribe` header is present.
    pub has_list_unsubscribe: bool,
    /// True when `Auto-Submitted` (other than `no`) or `Precedence: bulk` headers are present.
    pub is_auto_submitted: bool,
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
    let has_list_unsubscribe = message.headers().get(HeaderName::ListUnsubscribe).is_some();
    let has_list_id = message.headers().get(HeaderName::ListId).is_some()
        || message
            .headers()
            .get(HeaderName::from("Mailing-List"))
            .is_some()
        || message
            .headers()
            .get(HeaderName::from("X-Mailing-List"))
            .is_some();
    let precedence = header(HeaderName::from("Precedence"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let has_list_post = header(HeaderName::ListPost).map_or_else(
        || precedence == "list",
        |v| {
            v.split_whitespace()
                .next()
                .is_some_and(|first| !first.eq_ignore_ascii_case("no"))
        },
    );
    let auto_sub = header(HeaderName::from("Auto-Submitted"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let is_auto_submitted = (!auto_sub.is_empty() && auto_sub != "no")
        || message
            .headers()
            .get(HeaderName::from("X-Auto-Response-Suppress"))
            .is_some()
        || precedence.contains("bulk")
        || precedence.contains("auto_reply")
        || precedence.contains("junk");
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
        // The parser's default HTML-to-text fallback includes hidden passages. Use the
        // reader's visible text for those parts, retaining real plain-text alternatives.
        text_body: join_bodies(message.text_body().filter_map(|part| match part.kind() {
            PartKind::Text => part.text(),
            PartKind::Html => part.text().map(|html| {
                std::borrow::Cow::Owned(read_html(&html, || false, |_| None).facts.visible_text)
            }),
            _ => None,
        })),
        html_body: message
            .html_body()
            .any(|part| matches!(part.kind(), PartKind::Html))
            .then(|| join_bodies(message.html_bodies()))
            .flatten(),
        attachments,
        has_list_headers: has_list_unsubscribe || has_list_id,
        has_list_id,
        has_list_post,
        has_list_unsubscribe,
        is_auto_submitted,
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
pub(super) fn decode_percent(value: &str) -> String {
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
        let san = read_html(parsed.html_body.as_deref().unwrap(), || false, |_| None);
        assert!(!san.html.contains("script"));
        assert!(!san.html.contains("alert(1)"));
        assert!(!san.html.contains("track.evil"));
        assert_eq!(san.blocked_remote_images, 1);

        // When user clicks "Load remote images once", img loads with no-referrer.
        let san_allowed = read_html(parsed.html_body.as_deref().unwrap(), || true, |_| None);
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
        let shown = read_html(body.html.as_deref().unwrap(), || false, images);
        assert!(
            shown.html.contains("data:image/png;base64,"),
            "{}",
            shown.html
        );
        // An unknown picture is left out.
        assert_eq!(shown.html.matches("<img").count(), 1, "{}", shown.html);
        // Without the files the picture is left out.
        let bare = read_html(body.html.as_deref().unwrap(), || false, |_| None);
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
    fn punycode_and_borrowed_names_are_reported() {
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
        let san = read_html(&html, || false, |_| None);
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
        assert_eq!(read_html(&html, || false, |_| None).html, html);
    }
}
