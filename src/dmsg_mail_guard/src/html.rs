//! Stateful single-pass O(n) HTML scanner immune to 400-char nested-tag truncation,
//! `<img alt>` anchor spoofing, entity/control-char scheme obfuscation, and white-on-white hiding.

use crate::skeleton::is_invisible_char;

/// Maximum raw HTML bytes scanned per message.
pub const MAX_HTML_BYTES: usize = 200_000;

/// Maximum HTML tags inspected per message.
pub const MAX_HTML_TAGS: usize = 5_000;

/// Maximum anchor links extracted from raw HTML.
pub const MAX_ANCHORS: usize = 200;

/// Maximum open elements whose styling is tracked at once.
const MAX_OPEN_ELEMENTS: usize = 256;

/// One extracted HTML hyperlink (`<a href>` or `<area href>`) and its accumulated visible label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlAnchor {
    /// Entity-decoded, control-stripped `href` target.
    pub href: String,
    /// Accumulated visible text + `<img alt/title>` inside `<a>...</a>` (up to 512 bytes).
    pub label: String,
}

/// Structural security facts and visible text extracted in a single pass over raw HTML.
#[derive(Clone, Debug, Default)]
pub struct HtmlFacts {
    /// Visible decoded plain text (with `<script>`, `<style>`, `<head>`, `<template>` excluded).
    pub visible_text: String,
    /// Extracted hyperlinks with full visible labels.
    pub anchors: Vec<HtmlAnchor>,
    /// Form submission `action` URLs (`<form action="...">`).
    pub form_actions: Vec<String>,
    /// Redirect target URLs from `<meta http-equiv="refresh" content="...;url=...">`.
    pub meta_refresh_urls: Vec<String>,
    /// Total `<form>` count.
    pub forms: u16,
    /// Total `<input type="password">` count.
    pub password_inputs: u16,
    /// Total `<script>`, `<iframe>`, `<object>`, or `<embed>` elements.
    pub scripts_or_iframes: u16,
    /// Total `<meta http-equiv="refresh">` elements.
    pub meta_refreshes: u16,
    /// Total `<img>` tags.
    pub images: u16,
    /// Total remote HTTP(S) `<img>` tags.
    pub remote_images: u16,
    /// Total 0x0 or 1x1 tracking pixels.
    pub tracking_pixels: u16,
    /// Passages of readable text hidden via `hidden`, `display:none`, `visibility:hidden`, `opacity:0`,
    /// zero font/line-height, or white-on-white CSS.
    pub hidden_elements: u16,
    /// Bytes of readable text in those passages.
    pub hidden_text_bytes: usize,
    /// Total HTML comment blocks (`<!-- ... -->`).
    pub comments: u16,
}

/// How much of a document one scan takes in.
struct Limits {
    bytes: usize,
    tags: usize,
    anchors: usize,
    label_bytes: usize,
}

/// An open element and what its styling does to the text inside.
struct OpenElement {
    tag: String,
    look: Look,
    /// Position of the element at which the hidden passage around this one begins.
    hidden_since: Option<usize>,
    /// Whether the hidden passage that begins here was already counted.
    counted: bool,
}

/// The styling that can hide text. An element takes it over from the one around it.
#[derive(Clone, Copy, Default)]
struct Look {
    /// Not displayed at all. Nothing inside can undo it.
    removed: bool,
    /// Too small to see. Templates do this to a wrapper to drop the gaps between its columns, and
    /// give the text inside its own size.
    tiny: bool,
    /// In lines without height.
    flat: bool,
    /// In the color of the background.
    faded: bool,
}

/// Scan raw unsanitized HTML in linear `O(n)` time without regex backtracking.
pub fn scan_html(raw_html: &str) -> HtmlFacts {
    scan(
        raw_html,
        &Limits {
            bytes: MAX_HTML_BYTES,
            tags: MAX_HTML_TAGS,
            anchors: MAX_ANCHORS,
            label_bytes: 512,
        },
    )
}

/// Scan the sanitized copy of a message, which is what its reader shows. It is read to the end, since a
/// link placed after any limit would still be there to click.
pub fn scan_shown_html(shown_html: &str) -> HtmlFacts {
    scan(
        shown_html,
        &Limits {
            bytes: usize::MAX,
            tags: usize::MAX,
            anchors: usize::MAX,
            label_bytes: usize::MAX,
        },
    )
}

fn scan(html: &str, limits: &Limits) -> HtmlFacts {
    let slice = truncate_utf8(html, limits.bytes);
    let bytes = slice.as_bytes();
    let mut facts = HtmlFacts {
        visible_text: String::with_capacity(slice.len().min(16_384)),
        ..HtmlFacts::default()
    };

    let mut i = 0usize;
    let mut tags = 0usize;
    let mut skip_until_close: Option<&'static str> = None;
    let mut in_head = false;
    let mut active_anchor_href: Option<String> = None;
    let mut active_anchor_label = String::new();
    let mut open: Vec<OpenElement> = Vec::new();

    while i < bytes.len() {
        // 1. If currently skipping `<script>`, `<style>`, `<title>`, or `<template>`. A `<!--` inside
        // these is ordinary text and does not hide the closing tag.
        if let Some(closing_tag) = skip_until_close {
            if bytes[i] == b'<'
                && i + 2 < bytes.len()
                && bytes[i + 1] == b'/'
                && matches_tag_name(&bytes[i + 2..], closing_tag.as_bytes())
            {
                if let Some(gt) = bytes[i..].iter().position(|&b| b == b'>') {
                    i += gt + 1;
                } else {
                    break;
                }
                skip_until_close = None;
                continue;
            }
            i += 1;
            continue;
        }

        // 2. HTML comments `<!-- ... -->`
        if bytes[i..].starts_with(b"<!--") {
            facts.comments = facts.comments.saturating_add(1);
            if let Some(rel_end) = find_subslice(&bytes[i + 4..], b"-->") {
                i += 4 + rel_end + 3;
            } else {
                break;
            }
            continue;
        }

        // 3. HTML tag `<...>`
        if bytes[i] == b'<'
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'/' || bytes[i + 1] == b'!')
        {
            let tag_end = find_tag_end(bytes, i + 1);
            let inner = &slice[i + 1..tag_end];
            i = if tag_end < bytes.len() {
                tag_end + 1
            } else {
                bytes.len()
            };

            if inner.starts_with('!') || inner.starts_with('?') {
                continue;
            }
            tags += 1;
            if tags > limits.tags {
                break;
            }

            let trimmed = inner.trim();
            let is_closing = trimmed.starts_with('/');
            let body = if is_closing {
                trimmed[1..].trim_start()
            } else {
                trimmed
            };
            let name_len = body
                .find(|c: char| c.is_ascii_whitespace() || c == '/')
                .unwrap_or(body.len());
            let tag_name = body[..name_len].to_ascii_lowercase();
            let attrs_raw = &body[name_len..];

            if is_block_break_tag(&tag_name) && !facts.visible_text.ends_with('\n') {
                facts.visible_text.push('\n');
            } else if matches!(tag_name.as_str(), "td" | "th") && !facts.visible_text.ends_with(' ')
            {
                facts.visible_text.push(' ');
            }

            if is_closing {
                if tag_name == "head" {
                    in_head = false;
                    continue;
                }
                if tag_name == "a"
                    && let Some(href) = active_anchor_href.take()
                {
                    if facts.anchors.len() < limits.anchors {
                        facts.anchors.push(HtmlAnchor {
                            href,
                            label: collapse_whitespace(&active_anchor_label),
                        });
                    }
                    active_anchor_label.clear();
                }
                if let Some(pos) = open.iter().rposition(|element| element.tag == tag_name) {
                    open.truncate(pos);
                }
                continue;
            }

            // Opening or void tag inspection
            match tag_name.as_str() {
                "script" => {
                    facts.scripts_or_iframes = facts.scripts_or_iframes.saturating_add(1);
                    skip_until_close = Some("script");
                    continue;
                }
                "style" => {
                    skip_until_close = Some("style");
                    continue;
                }
                "head" => {
                    in_head = true;
                    continue;
                }
                "body" => {
                    in_head = false;
                }
                "title" => {
                    skip_until_close = Some("title");
                    continue;
                }
                "template" => {
                    skip_until_close = Some("template");
                    continue;
                }
                "iframe" | "object" | "embed" => {
                    facts.scripts_or_iframes = facts.scripts_or_iframes.saturating_add(1);
                }
                _ => {}
            }

            close_implicit_open_elements(&tag_name, &mut open);
            if is_hideable_container(&tag_name) && open.len() < MAX_OPEN_ELEMENTS {
                let (outer, since) = open
                    .last()
                    .map(|element| (element.look, element.hidden_since))
                    .unwrap_or_default();
                let look = outer.inside(attrs_raw);
                open.push(OpenElement {
                    tag: tag_name.clone(),
                    look,
                    hidden_since: look.hides_text().then(|| since.unwrap_or(open.len())),
                    counted: false,
                });
            }

            match tag_name.as_str() {
                "a" | "area" => {
                    // Flush any unclosed prior `<a>` before starting the new one.
                    if let Some(prev_href) = active_anchor_href.take()
                        && facts.anchors.len() < limits.anchors
                    {
                        facts.anchors.push(HtmlAnchor {
                            href: prev_href,
                            label: collapse_whitespace(&active_anchor_label),
                        });
                    }
                    active_anchor_label.clear();

                    if let Some(raw_href) = extract_attr(attrs_raw, "href") {
                        let href = strip_controls(&decode_html_entities(raw_href));
                        if !href.is_empty() {
                            // An unquoted href often ends in '/'. HTML anchors are not void elements.
                            if tag_name == "area" {
                                let alt = extract_attr(attrs_raw, "alt")
                                    .map(decode_html_entities)
                                    .unwrap_or_default();
                                if facts.anchors.len() < limits.anchors {
                                    facts.anchors.push(HtmlAnchor { href, label: alt });
                                }
                            } else {
                                active_anchor_href = Some(href);
                            }
                        }
                    }
                }
                "img" => {
                    facts.images = facts.images.saturating_add(1);
                    if let Some(src) = extract_attr(attrs_raw, "src") {
                        let decoded_src = strip_controls(&decode_html_entities(src));
                        let trimmed_src = decoded_src.trim_start();
                        if starts_ignore_case(trimmed_src, "http://")
                            || starts_ignore_case(trimmed_src, "https://")
                        {
                            facts.remote_images = facts.remote_images.saturating_add(1);
                        }
                    }
                    let w = extract_attr(attrs_raw, "width").unwrap_or_default();
                    let h = extract_attr(attrs_raw, "height").unwrap_or_default();
                    if is_pixel_dim(w) || is_pixel_dim(h) {
                        facts.tracking_pixels = facts.tracking_pixels.saturating_add(1);
                    }
                    // Capture `<img alt="..." title="...">` inside visible `<a>...</a>` so image-spoofed URLs are caught.
                    let hidden = open.last().is_some_and(|e| e.hidden_since.is_some());
                    if !hidden
                        && !in_head
                        && active_anchor_href.is_some()
                        && active_anchor_label.len() < limits.label_bytes
                    {
                        for attr_name in ["alt", "title"] {
                            if let Some(val) = extract_attr(attrs_raw, attr_name) {
                                let dec = decode_html_entities(val);
                                if !dec.trim().is_empty() {
                                    if !active_anchor_label.is_empty() {
                                        active_anchor_label.push(' ');
                                    }
                                    push_bounded(
                                        &mut active_anchor_label,
                                        dec.trim(),
                                        limits.label_bytes,
                                    );
                                }
                            }
                        }
                    }
                }
                "form" => {
                    facts.forms = facts.forms.saturating_add(1);
                    if let Some(action) = extract_attr(attrs_raw, "action") {
                        let dec = strip_controls(&decode_html_entities(action));
                        if !dec.trim().is_empty() && facts.form_actions.len() < 32 {
                            facts.form_actions.push(dec.trim().to_owned());
                        }
                    }
                }
                "input" => {
                    if let Some(ty) = extract_attr(attrs_raw, "type")
                        && decode_html_entities(ty)
                            .trim()
                            .eq_ignore_ascii_case("password")
                    {
                        facts.password_inputs = facts.password_inputs.saturating_add(1);
                    }
                }
                "meta" => {
                    if let Some(equiv) = extract_attr(attrs_raw, "http-equiv")
                        && decode_html_entities(equiv)
                            .trim()
                            .eq_ignore_ascii_case("refresh")
                    {
                        facts.meta_refreshes = facts.meta_refreshes.saturating_add(1);
                        if let Some(content) = extract_attr(attrs_raw, "content") {
                            let dec = strip_controls(&decode_html_entities(content));
                            if let Some(url) = extract_meta_refresh_url(&dec)
                                && facts.meta_refresh_urls.len() < 16
                            {
                                facts.meta_refresh_urls.push(url);
                            }
                        }
                    }
                }
                _ => {}
            }
            continue;
        }

        // 4. Text segment up to next `<`
        let next_lt = bytes[i + 1..]
            .iter()
            .position(|&b| b == b'<')
            .map_or(bytes.len(), |p| i + 1 + p);
        let raw_text = &slice[i..next_lt];
        i = next_lt;

        if in_head {
            continue;
        }
        let decoded = decode_html_entities(raw_text);
        if let Some(since) = open.last().and_then(|element| element.hidden_since) {
            let readable: String = decoded.chars().filter(|c| !is_invisible_char(*c)).collect();
            let readable = collapse_whitespace(&readable);
            facts.hidden_text_bytes = facts.hidden_text_bytes.saturating_add(readable.len());
            if !readable.is_empty() && !std::mem::replace(&mut open[since].counted, true) {
                facts.hidden_elements = facts.hidden_elements.saturating_add(1);
            }
        } else {
            facts.visible_text.push_str(&decoded);
            if active_anchor_href.is_some() && active_anchor_label.len() < limits.label_bytes {
                push_bounded(&mut active_anchor_label, &decoded, limits.label_bytes);
            }
        }
    }

    // Flush trailing unclosed `<a href>` if attacker omitted `</a>`.
    if let Some(href) = active_anchor_href.take()
        && facts.anchors.len() < limits.anchors
    {
        facts.anchors.push(HtmlAnchor {
            href,
            label: collapse_whitespace(&active_anchor_label),
        });
    }

    facts.visible_text = collapse_lines(&facts.visible_text);
    facts
}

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
        "pound" => "£",
        "yen" => "¥",
        "copy" => "©",
        "reg" => "®",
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
        "shy" => "\u{00AD}",
        "ZeroWidthSpace" => "\u{200B}",
        "NoBreak" => "\u{2060}",
        "af" | "ApplyFunction" => "\u{2061}",
        "it" | "InvisibleTimes" => "\u{2062}",
        "ic" | "InvisibleComma" => "\u{2063}",
        _ => return None,
    })
}

/// The `>` that ends a tag, or the end of the input. A quoted value may hold any other.
fn find_tag_end(bytes: &[u8], start: usize) -> usize {
    let mut quote: u8 = 0;
    for (idx, &b) in bytes.iter().enumerate().skip(start) {
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            return idx;
        }
    }
    bytes.len()
}

fn extract_attr<'a>(attrs: &'a str, target_name: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let name = &attrs[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                ""
            } else if bytes[i] == b'"' || bytes[i] == b'\'' {
                let q = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let v = &attrs[v_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                v
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                &attrs[v_start..i]
            }
        } else {
            ""
        };
        if name.eq_ignore_ascii_case(target_name) {
            return Some(value);
        }
    }
    None
}

impl Look {
    fn hides_text(self) -> bool {
        self.removed || self.tiny || self.flat || self.faded
    }

    /// The look inside an element with these attributes, given the look around it.
    fn inside(mut self, attrs: &str) -> Self {
        self.removed |= extract_attr(attrs, "hidden").is_some();
        if self.faded && extract_attr(attrs, "bgcolor").is_some() {
            self.faded = false;
        }
        let Some(style) = extract_attr(attrs, "style") else {
            return self;
        };
        let style: String = decode_html_entities(style)
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let (mut ink, mut paper) = (None, None);
        for declaration in style.split(';') {
            let Some((property, value)) = declaration.split_once(':') else {
                continue;
            };
            let value = value.trim_end_matches("!important");
            match property {
                "display" => self.removed |= value == "none",
                "visibility" => self.removed |= value == "hidden",
                "opacity" | "max-height" => self.removed |= is_css_zero(value),
                "font-size" => self.tiny = is_css_zero_or_1px(value),
                "line-height" => self.flat = is_css_zero(value),
                "color" => ink = Some(value),
                "background" | "background-color" => paper = Some(value),
                _ => {}
            }
        }
        if ink.is_some() || paper.is_some() {
            self.faded = matches!(ink, Some("transparent" | "rgba(0,0,0,0)"))
                || (ink.is_some() && ink.map(normalize_color) == paper.map(normalize_color));
        }
        self
    }
}

fn is_css_zero(val: &str) -> bool {
    matches!(
        val,
        "0" | "0.0" | "0px" | "0pt" | "0em" | "0rem" | "0%" | "0.0px"
    )
}

fn is_css_zero_or_1px(val: &str) -> bool {
    is_css_zero(val) || matches!(val, "1px" | "0.5px")
}

fn normalize_color(c: &str) -> &str {
    match c {
        "#fff" | "#ffffff" | "white" | "rgb(255,255,255)" => "white",
        "#000" | "#000000" | "black" | "rgb(0,0,0)" => "black",
        other => other,
    }
}

fn extract_meta_refresh_url(content: &str) -> Option<String> {
    let lower = content.to_ascii_lowercase();
    let idx = lower.find("url=")?;
    let url = content[idx + 4..].trim().trim_matches(['"', '\'']).trim();
    (!url.is_empty()).then(|| url.to_owned())
}

fn is_pixel_dim(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "0" | "1" | "0px" | "1px"
    )
}

fn is_block_break_tag(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "br"
            | "tr"
            | "li"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "table"
            | "blockquote"
            | "ul"
            | "ol"
            | "hr"
            | "section"
            | "article"
            | "header"
            | "footer"
    )
}

fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_hideable_container(tag: &str) -> bool {
    !is_void_element(tag)
        && !matches!(
            tag,
            "html" | "head" | "body" | "script" | "style" | "title" | "template"
        )
}

fn close_implicit_open_elements(opening_tag: &str, open: &mut Vec<OpenElement>) {
    // Opening any of these ends a paragraph, so none has an open one above it.
    const BLOCKS: &[&str] = &[
        "div",
        "table",
        "td",
        "th",
        "ul",
        "ol",
        "dl",
        "blockquote",
        "pre",
        "section",
        "article",
        "header",
        "footer",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
    ];
    let (targets, scopes): (&[&str], &[&str]) = match opening_tag {
        "li" => (&["li"], &["ul", "ol"]),
        "td" | "th" => (&["td", "th"], &["tr", "table"]),
        "tr" => (&["td", "th", "tr"], &["thead", "tbody", "tfoot", "table"]),
        "dt" | "dd" => (&["dt", "dd"], &["dl"]),
        tag if tag == "p" || BLOCKS.contains(&tag) => (&["p"], BLOCKS),
        _ => return,
    };

    let end = open
        .iter()
        .rposition(|element| scopes.contains(&element.tag.as_str()))
        .map_or(0, |scope| scope + 1);
    if let Some(first) = open[end..]
        .iter()
        .position(|element| targets.contains(&element.tag.as_str()))
    {
        open.truncate(end + first);
    }
}

fn matches_tag_name(bytes: &[u8], expected_lower: &[u8]) -> bool {
    bytes.len() >= expected_lower.len()
        && bytes[..expected_lower.len()].eq_ignore_ascii_case(expected_lower)
        && bytes
            .get(expected_lower.len())
            .is_none_or(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn starts_ignore_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

fn strip_controls(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

fn push_bounded(dst: &mut String, src: &str, max_bytes: usize) {
    for ch in src.chars() {
        if dst.len() + ch.len_utf8() > max_bytes {
            break;
        }
        dst.push(ch);
    }
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collapse_lines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.lines() {
        let collapsed = collapse_whitespace(line);
        if !collapsed.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&collapsed);
        }
    }
    out
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
