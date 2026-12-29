//! The only reader of mail HTML. In one pass it writes the sanitized copy that every client shows, and
//! notes the text and links it wrote. The guard judges those notes and never parses the markup itself,
//! so the two cannot disagree about what the owner sees.

use crate::skeleton::is_invisible_char;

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

const PHRASING_TAGS: &[&str] = &[
    "a", "abbr", "b", "br", "code", "del", "em", "i", "img", "ins", "q", "s", "small", "span",
    "strong", "sub", "sup", "u",
];

const MAX_TAG_DEPTH: usize = 64;

const MAX_TABLE_SPAN: u16 = 100;

/// Elements on lines of their own.
const BLOCK_TAGS: &[&str] = &[
    "blockquote",
    "br",
    "dd",
    "div",
    "dl",
    "dt",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "li",
    "ol",
    "p",
    "pre",
    "table",
    "tr",
    "ul",
];

/// A mail body made safe to show.
#[derive(Clone, Debug, Default)]
pub struct MailHtml {
    /// Safe HTML for sandboxed rendering.
    pub html: String,
    /// Number of remote images (`http:` and `https:`) left out of it.
    pub blocked_remote_images: usize,
    /// What it shows, and what was removed.
    pub facts: HtmlFacts,
}

/// One link of the sanitized copy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtmlAnchor {
    /// Decoded target.
    pub href: String,
    /// Text of the link, with the descriptions of its images.
    pub label: String,
}

/// What the reader of a message sees, and the signs of deception that sanitizing removed.
#[derive(Clone, Debug, Default)]
pub struct HtmlFacts {
    /// Text on screen, one line per block. Images are in it by their descriptions.
    pub visible_text: String,
    /// Links to follow.
    pub anchors: Vec<HtmlAnchor>,
    /// Targets of the forms.
    pub form_actions: Vec<String>,
    /// Targets of `<meta http-equiv="refresh">` redirects.
    pub meta_refresh_urls: Vec<String>,
    /// Number of `<form>` elements.
    pub forms: u16,
    /// Number of password fields.
    pub password_inputs: u16,
    /// Number of `<meta http-equiv="refresh">` elements.
    pub meta_refreshes: u16,
    /// Number of `<img>` elements in the visible body.
    pub images: u16,
    /// Number of removed passages of readable text that the sender had hidden (`display:none`).
    pub hidden_elements: u16,
    /// Bytes of readable text in them.
    pub hidden_text_bytes: usize,
}

/// A removed subtree.
struct Removed {
    tag: &'static str,
    depth: usize,
    /// The sender hid it, rather than the sanitizer refusing its kind.
    hidden: bool,
    /// Readable text was already found in it.
    counted: bool,
}

/// The sanitized copy while it is written.
#[derive(Default)]
struct Page {
    html: String,
    facts: HtmlFacts,
    open_tags: Vec<&'static str>,
    link: Option<HtmlAnchor>,
}

impl Page {
    /// Write character data as it came.
    fn write_text(&mut self, raw: &str) {
        self.html.push_str(raw);
        self.show(&decode_html_entities(raw));
    }

    fn show(&mut self, text: &str) {
        self.facts.visible_text.push_str(text);
        if let Some(link) = &mut self.link {
            link.label.push_str(text);
        }
    }

    fn show_image(&mut self, description: &str) {
        if !description.is_empty() {
            self.show(" ");
            self.show(description);
            self.show(" ");
        }
    }

    /// Keep the words of neighbouring blocks and cells apart.
    fn separate(&mut self, tag: &str) {
        if BLOCK_TAGS.contains(&tag) {
            self.show("\n");
        } else if matches!(tag, "td" | "th") {
            self.show(" ");
        }
    }

    fn close(&mut self, down_to: usize) {
        while self.open_tags.len() > down_to {
            if let Some(tag) = self.open_tags.pop() {
                self.html.push_str("</");
                self.html.push_str(tag);
                self.html.push('>');
                self.separate(tag);
                if tag == "a" {
                    self.end_link();
                }
            }
        }
    }

    fn end_link(&mut self) {
        if let Some(mut link) = self.link.take() {
            link.label = collapse_whitespace(&link.label);
            self.facts.anchors.push(link);
        }
    }
}

impl HtmlFacts {
    /// Note what a tag would do in a browser that ran the original.
    fn note_active_tag(&mut self, tag: &str, attrs: &str) {
        let attr = |name: &str| {
            parse_attrs(attrs)
                .into_iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.trim().to_owned())
        };
        match tag {
            "form" => {
                self.forms = self.forms.saturating_add(1);
                self.form_actions
                    .extend(attr("action").filter(|url| !url.is_empty()));
            }
            "input" if attr("type").is_some_and(|ty| ty.eq_ignore_ascii_case("password")) => {
                self.password_inputs = self.password_inputs.saturating_add(1);
            }
            "meta" if attr("http-equiv").is_some_and(|on| on.eq_ignore_ascii_case("refresh")) => {
                self.meta_refreshes = self.meta_refreshes.saturating_add(1);
                self.meta_refresh_urls
                    .extend(attr("content").and_then(|content| refresh_url(&content)));
            }
            _ => {}
        }
    }

    /// Count text of a hidden passage. A preview line is often padded with invisible characters.
    fn note_hidden_text(&mut self, raw: &str, passage: &mut Removed) {
        let text: String = decode_html_entities(raw)
            .chars()
            .filter(|c| !is_invisible_char(*c))
            .collect();
        let readable = collapse_whitespace(&text).len();
        self.hidden_text_bytes = self.hidden_text_bytes.saturating_add(readable);
        if readable > 0 && !std::mem::replace(&mut passage.counted, true) {
            self.hidden_elements = self.hidden_elements.saturating_add(1);
        }
    }
}

// Mailers often put a second copy of the subject and a truncated preview before the
// body. Recognize explicit hiding before discarding CSS. Never copy sender styles or
// treat aria-hidden (common on visible layout tables) as a visibility instruction.
fn is_hidden(attrs: &[(String, String)]) -> bool {
    attrs.iter().any(|(name, value)| {
        if name != "style" {
            return name == "hidden";
        }
        let mut zero_height = false;
        let mut zero_font = false;
        let mut transparent = false;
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
                ("color", "transparent") => transparent = true,
                ("font-size", "0" | "0px" | "0em" | "0pt" | "0rem") => zero_font = true,
                ("height" | "max-height", "0" | "0px" | "0em") => zero_height = true,
                ("overflow" | "overflow-y", "hidden" | "clip") => clipped = true,
                _ => {}
            }
        }
        (zero_height && clipped) || (zero_height && zero_font && transparent)
    })
}

/// Strictly sanitize an untrusted HTML mail body with an allowlist of tags and attributes.
///
/// - Drops `<script>`, `<style>`, `<iframe>`, `<object>`, `<noscript>`, `<svg>`, `<math>`, `<template>`,
///   `<head>`, `<title>`, `<textarea>`, `<xmp>`, `<noembed>`, `<noframes>`, `<plaintext>` and their
///   contents. Strips other tags outside the allowlist, such as `<form>`, `<input>`, `<button>`,
///   `<embed>`, `<meta>`, `<link>` and `<base>`.
/// - Strips all `on*` event handlers, `style`, `srcdoc`, and `javascript:`/`vbscript:`/`data:` URLs.
/// - Balances open and closing tags and caps table spans, so that untrusted markup can neither break out
///   of its container nor freeze layout.
/// - Unless `allow_remote_images` returns true, leaves out `http:` and `https:` images and counts them in
///   `blocked_remote_images`. They would tell the sender the reader's address and time of reading. It is
///   asked at the first such image.
/// - `embedded` gives the `data:` URL of a `cid:` image that the message carries itself. One it refuses
///   leaves only its description, since no reader can load it.
pub fn read_html(
    raw_html: &str,
    allow_remote_images: impl FnOnce() -> bool,
    mut embedded: impl FnMut(&str) -> Option<String>,
) -> MailHtml {
    let allow_remote_images = std::cell::LazyCell::new(allow_remote_images);
    let mut page = Page {
        html: String::with_capacity(raw_html.len()),
        ..Page::default()
    };
    let mut blocked_remote_images = 0usize;
    let mut raw_text: Option<&'static str> = None;
    let mut removed: Option<Removed> = None;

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
            match &mut removed {
                None => page.write_text(&raw_html[start..i]),
                Some(passage) if passage.hidden => {
                    page.facts.note_hidden_text(&raw_html[start..i], passage);
                }
                Some(_) => {}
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
            if removed.is_none() {
                page.write_text("&lt;");
            }
            i += 1;
            continue;
        }

        let Some(tag_end) = find_tag_end(bytes, i + 1) else {
            // An unfinished tag consumes the tail. Never rescan it for each '<'.
            if removed.is_none() {
                page.write_text(&raw_html[i..].replace('<', "&lt;"));
            }
            break;
        };
        let tag_inner = &raw_html[i + 1..tag_end];
        i = tag_end + 1;

        // At the depth limit an ordinary bare opening tag cannot change the page.
        // An anchor can still close a previous link, and void tags still render.
        if page.open_tags.len() == MAX_TAG_DEPTH
            && removed.is_none()
            && tag_inner != "a"
            && !is_void_tag(tag_inner)
            && ALLOWED_TAGS.contains(&tag_inner)
        {
            continue;
        }
        let tag_inner = tag_inner.trim();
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
        let in_foreign = removed
            .as_ref()
            .is_some_and(|passage| matches!(passage.tag, "svg" | "math"));
        let foreign_self_closed =
            tag_inner.ends_with('/') && (in_foreign || matches!(tag_name.as_str(), "svg" | "math"));

        if !is_closing
            && !foreign_self_closed
            && let Some(&tag) = DROP_RAW_TEXT.iter().find(|&&t| t == tag_name)
        {
            raw_text = Some(tag);
            continue;
        }
        if !is_closing {
            page.facts.note_active_tag(&tag_name, attr_str);
        }
        // A nested container can close before the outer hidden subtree ends.
        if let Some(passage) = &mut removed {
            // HTML5 closes an implicit `<head>` on `<body>`. A `<p>` holds only phrasing
            // content, so another block or cell, or the end of an element around it, closes it.
            let implied_end = match passage.tag {
                "head" => !is_closing && tag_name == "body",
                "p" => {
                    ALLOWED_TAGS.contains(&tag_name.as_str())
                        && !PHRASING_TAGS.contains(&tag_name.as_str())
                        && (!is_closing
                            || (tag_name != "p"
                                && page.open_tags.iter().any(|&open| open == tag_name)))
                }
                _ => false,
            };
            if implied_end {
                removed = None;
            } else {
                if tag_name == passage.tag && !foreign_self_closed {
                    if is_closing {
                        passage.depth -= 1;
                        if passage.depth == 0 {
                            removed = None;
                        }
                    } else {
                        passage.depth += 1;
                    }
                }
                continue;
            }
        }
        if !is_closing
            && !foreign_self_closed
            && let Some(&tag) = DROP_CONTAINERS.iter().find(|&&t| t == tag_name)
        {
            removed = Some(Removed {
                tag,
                depth: 1,
                hidden: false,
                counted: false,
            });
            continue;
        }

        let Some(&allowed_tag) = ALLOWED_TAGS.iter().find(|&&t| t == tag_name) else {
            continue;
        };
        let is_void = is_void_tag(allowed_tag);

        if is_closing {
            if !is_void && let Some(pos) = page.open_tags.iter().rposition(|&t| t == allowed_tag) {
                page.close(pos);
            }
            continue;
        }

        let attrs = parse_attrs(attr_str);
        let attr = |name: &str| {
            attrs
                .iter()
                .find(|(key, _)| key == name)
                .map_or("", |(_, value)| value.trim())
        };
        if is_hidden(&attrs) {
            if !is_void {
                removed = Some(Removed {
                    tag: allowed_tag,
                    depth: 1,
                    hidden: true,
                    counted: false,
                });
            }
            continue;
        }
        if allowed_tag == "img" {
            let (src, alt) = (attr("src"), attr("alt"));
            let is_remote =
                starts_ignore_case(src, "http://") || starts_ignore_case(src, "https://");
            if is_remote && !*allow_remote_images {
                page.facts.images = page.facts.images.saturating_add(1);
                blocked_remote_images += 1;
                page.html
                    .push_str("<span class=\"dmsg-blocked-img\" data-blocked-src=\"1\">");
                page.html.push_str(&escape_html(alt));
                page.html.push_str("</span>");
                page.show_image(alt);
                continue;
            }
            let src = if starts_ignore_case(src, "cid:") {
                match embedded(&src[4..]) {
                    Some(url) => url,
                    None => {
                        page.html.push_str(&escape_html(alt));
                        page.show_image(alt);
                        continue;
                    }
                }
            } else if is_remote {
                escape_html(src)
            } else {
                // Drop data:, javascript:, file:, etc.
                continue;
            };
            page.facts.images = page.facts.images.saturating_add(1);
            page.html.push_str("<img src=\"");
            page.html.push_str(&src);
            page.html.push('"');
            if !alt.is_empty() {
                page.html.push_str(" alt=\"");
                page.html.push_str(&escape_html(alt));
                page.html.push('"');
            }
            page.html
                .push_str(" loading=\"lazy\" referrerpolicy=\"no-referrer\">");
            page.show_image(alt);
            continue;
        }

        if allowed_tag == "a"
            && let Some(pos) = page.open_tags.iter().rposition(|&t| t == "a")
        {
            // A browser ends an open link where the next one begins.
            page.close(pos);
        }
        if !is_void && page.open_tags.len() >= MAX_TAG_DEPTH {
            continue;
        }
        page.separate(allowed_tag);

        if allowed_tag == "a" {
            page.end_link();
            page.html.push_str("<a");
            let href = attr("href");
            if is_safe_link_url(href) {
                page.html.push_str(" href=\"");
                page.html.push_str(&escape_html(href));
                page.html
                    .push_str("\" rel=\"noopener noreferrer\" target=\"_blank\"");
                page.link = Some(HtmlAnchor {
                    href: href.to_owned(),
                    label: String::new(),
                });
            }
            page.html.push('>');
            page.open_tags.push("a");
            continue;
        }

        // Layout tables are spacing wrappers, even when they have many rows/columns.
        page.html.push('<');
        page.html.push_str(allowed_tag);
        let role = attr("role");
        if allowed_tag == "table"
            && (role.eq_ignore_ascii_case("presentation") || role.eq_ignore_ascii_case("none"))
        {
            page.html.push_str(" role=\"presentation\"");
        }
        for (name, value) in &attrs {
            let value = match name.as_str() {
                "colspan" | "rowspan" => match value.parse::<u16>() {
                    Ok(span) if (1..=MAX_TABLE_SPAN).contains(&span) => span.to_string(),
                    _ => continue,
                },
                "start" if allowed_tag == "ol" => match value.parse::<u32>() {
                    Ok(start) => start.to_string(),
                    Err(_) => continue,
                },
                "title" => escape_html(value),
                _ => continue,
            };
            page.html.push(' ');
            page.html.push_str(name);
            page.html.push_str("=\"");
            page.html.push_str(&value);
            page.html.push('"');
        }
        page.html.push('>');
        if !is_void {
            page.open_tags.push(allowed_tag);
        }
    }

    page.close(0);
    page.facts.visible_text = collapse_lines(&page.facts.visible_text);
    MailHtml {
        html: page.html,
        blocked_remote_images,
        facts: page.facts,
    }
}

fn is_void_tag(tag: &str) -> bool {
    matches!(tag, "br" | "hr" | "img")
}

/// The `>` that ends a tag. A quoted value may hold any other.
fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    bytes[start..]
        .iter()
        .position(|&b| {
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'"' || b == b'\'' => quote = Some(b),
                None => return b == b'>',
            }
            false
        })
        .map(|at| start + at)
}

/// The attributes of a tag, names in lowercase and values decoded.
fn parse_attrs(input: &str) -> Vec<(String, String)> {
    let bytes = input.as_bytes();
    let until = |from: usize, stop: fn(u8) -> bool| {
        bytes[from..]
            .iter()
            .position(|&b| stop(b))
            .map_or(bytes.len(), |at| from + at)
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        i = until(i, |b| !b.is_ascii_whitespace());
        let name_end = until(i, |b| b.is_ascii_whitespace() || matches!(b, b'=' | b'/'));
        if name_end == i {
            i += 1;
            continue;
        }
        let name = input[i..name_end].to_ascii_lowercase();
        i = until(name_end, |b| !b.is_ascii_whitespace());
        let mut value = "";
        if bytes.get(i) == Some(&b'=') {
            i = until(i + 1, |b| !b.is_ascii_whitespace());
            let (from, end) = match bytes.get(i) {
                Some(b'"') => (i + 1, until(i + 1, |b| b == b'"')),
                Some(b'\'') => (i + 1, until(i + 1, |b| b == b'\'')),
                _ => (i, until(i, |b| b.is_ascii_whitespace())),
            };
            value = &input[from..end];
            // Step over the closing quote or the space.
            i = end + 1;
        }
        out.push((name, decode_html_entities(value)));
    }
    out
}

/// True for a web or mail address that a message may link to.
pub fn is_safe_link_url(url: &str) -> bool {
    !url.chars().any(char::is_control)
        && ["https://", "http://", "mailto:"]
            .iter()
            .any(|scheme| starts_ignore_case(url, scheme))
}

fn refresh_url(content: &str) -> Option<String> {
    let at = content.to_ascii_lowercase().find("url=")?;
    let url = content[at + 4..].trim().trim_matches(['"', '\'']).trim();
    (!url.is_empty()).then(|| url.to_owned())
}

/// Escape text for use between tags or in a quoted attribute.
pub fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Names of the characters in [`LATIN1`], in its order.
const LATIN1_ENTITIES: &[&str] = &[
    "iexcl", "cent", "pound", "curren", "yen", "brvbar", "sect", "uml", "copy", "ordf", "laquo",
    "not", "shy", "reg", "macr", "deg", "plusmn", "sup2", "sup3", "acute", "micro", "para",
    "middot", "cedil", "sup1", "ordm", "raquo", "frac14", "frac12", "frac34", "iquest", "Agrave",
    "Aacute", "Acirc", "Atilde", "Auml", "Aring", "AElig", "Ccedil", "Egrave", "Eacute", "Ecirc",
    "Euml", "Igrave", "Iacute", "Icirc", "Iuml", "ETH", "Ntilde", "Ograve", "Oacute", "Ocirc",
    "Otilde", "Ouml", "times", "Oslash", "Ugrave", "Uacute", "Ucirc", "Uuml", "Yacute", "THORN",
    "szlig", "agrave", "aacute", "acirc", "atilde", "auml", "aring", "aelig", "ccedil", "egrave",
    "eacute", "ecirc", "euml", "igrave", "iacute", "icirc", "iuml", "eth", "ntilde", "ograve",
    "oacute", "ocirc", "otilde", "ouml", "divide", "oslash", "ugrave", "uacute", "ucirc", "uuml",
    "yacute", "thorn", "yuml",
];

/// Every character from U+00A1 to U+00FF. Each takes two bytes.
const LATIN1: &str = "¡¢£¤¥¦§¨©ª«¬\u{AD}®¯°±²³´µ¶·¸¹º»¼½¾¿ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏÐÑÒÓÔÕÖ×ØÙÚÛÜÝÞßàáâãäåæçèéêëìíîïðñòóôõö÷øùúûüýþÿ";

/// Decode named, decimal (`&#58;`), and hex (`&#x3a;`) HTML character references
/// (including semicolon-omitted numeric references accepted by HTML5 parsers).
pub fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            let ch = input[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let rest = &input[i + 1..];
        if let Some(num_rest) = rest.strip_prefix('#') {
            let (is_hex, digits_src) = if let Some(h) = num_rest
                .strip_prefix('x')
                .or_else(|| num_rest.strip_prefix('X'))
            {
                (true, h)
            } else {
                (false, num_rest)
            };
            let max_digits = if is_hex { 6 } else { 7 };
            let d_len = digits_src
                .bytes()
                .take(max_digits)
                .take_while(|b| {
                    if is_hex {
                        b.is_ascii_hexdigit()
                    } else {
                        b.is_ascii_digit()
                    }
                })
                .count();
            if d_len > 0 {
                let radix = if is_hex { 16 } else { 10 };
                if let Ok(code) = u32::from_str_radix(&digits_src[..d_len], radix) {
                    let prefix_bytes = 1 + 1 + usize::from(is_hex) + d_len;
                    let has_semi = bytes.get(i + prefix_bytes) == Some(&b';');
                    if let Some(ch) = char::from_u32(code).filter(|c| *c != '\0') {
                        out.push(ch);
                    } else {
                        out.push(' ');
                    }
                    i += prefix_bytes + usize::from(has_semi);
                    continue;
                }
            }
        } else if let Some(semi) = rest.bytes().take(16).position(|b| b == b';') {
            let name = &rest[..semi];
            if let Some(repl) = named_entity(name) {
                out.push_str(repl);
                i += 1 + semi + 1;
                continue;
            }
        }
        out.push('&');
        i += 1;
    }
    out
}

fn named_entity(name: &str) -> Option<&'static str> {
    if let Some(at) = LATIN1_ENTITIES.iter().position(|&known| known == name) {
        return LATIN1.get(2 * at..2 * at + 2);
    }
    Some(match name {
        "amp" | "AMP" => "&",
        "lt" | "LT" => "<",
        "gt" | "GT" => ">",
        "quot" | "QUOT" => "\"",
        "apos" | "APOS" => "'",
        "nbsp" | "NBSP" => " ",
        "colon" | "COLON" => ":",
        "sol" | "SOL" => "/",
        "period" => ".",
        "commat" => "@",
        "euro" => "€",
        "mdash" => "—",
        "ndash" => "–",
        "hellip" => "…",
        "rsquo" => "’",
        "lsquo" => "‘",
        "ldquo" => "“",
        "rdquo" => "”",
        "zwj" => "\u{200D}",
        "zwnj" => "\u{200C}",
        "lrm" => "\u{200E}",
        "rlm" => "\u{200F}",
        "ZeroWidthSpace" => "\u{200B}",
        "NoBreak" => "\u{2060}",
        "af" | "ApplyFunction" => "\u{2061}",
        "it" | "InvisibleTimes" => "\u{2062}",
        "ic" | "InvisibleComma" => "\u{2063}",
        _ => return None,
    })
}

fn starts_ignore_case(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collapse_lines(s: &str) -> String {
    let lines = s.lines().map(collapse_whitespace);
    let lines: Vec<String> = lines.filter(|line| !line.is_empty()).collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latin1_entities_have_their_characters() {
        assert_eq!(LATIN1.len(), 2 * LATIN1_ENTITIES.len());
        assert_eq!(
            decode_html_entities("&iexcl;Caf&eacute; &Uuml;ber &yuml;&copy; &nosuch; 1&2;"),
            "¡Café Über ÿ© &nosuch; 1&2;"
        );
    }
}
