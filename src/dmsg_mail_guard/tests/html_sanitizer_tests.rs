//! What the sanitizer keeps, removes and repairs.

use dmsg_mail_guard::html::{MailHtml, read_html};

fn sanitize(html: &str, allow_remote_images: bool) -> MailHtml {
    read_html(html, || allow_remote_images, |_| None)
}

#[test]
fn sanitizer_strips_scripts_handlers_and_unsafe_urls() {
    let dirty = r#"<div onclick="evil()"><a href="javascript:alert(1)">bad</a><a href="https://dmsg.net">ok</a><iframe src="https://evil.com">x</iframe><img src="data:image/svg+xml,<svg onload=alert(1)>"></div>"#;
    let san = sanitize(dirty, true);
    assert!(!san.html.contains("onclick"));
    assert!(!san.html.contains("javascript:"));
    assert!(!san.html.contains("iframe"));
    assert!(!san.html.contains("data:"));
    assert!(san.html.contains(
        "<a href=\"https://dmsg.net\" rel=\"noopener noreferrer\" target=\"_blank\">ok</a>"
    ));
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
        assert_eq!(sanitize(html, allow_images).html, expected);
        assert_eq!(sanitize(expected, allow_images).html, expected);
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
        sanitize(html, true).html,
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
        sanitize(html, false).html,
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
        sanitize(cells, false).html,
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
    assert_eq!(sanitize(html, false).html, "<p>body</p>");
}

#[test]
fn sanitizer_handles_foreign_self_closing_rawtext_and_implicit_head_end() {
    // Self-closing rawtext tags inside SVG/MathML must not swallow the email body.
    let svg_html = concat!(
        "<svg viewBox=\"0 0 16 16\"><title/><style/><script src=\"x\"/><path d=\"M0 0\"/></svg>",
        "<math><title/></math>",
        "<p>body</p>"
    );
    assert_eq!(sanitize(svg_html, false).html, "<p>body</p>");

    // Outside SVG/MathML, `<script/>` is NOT self-closing in HTML5 and must still drop to `</script>`.
    let html_script = "<script/>alert(1)</script><p>safe</p>";
    assert_eq!(sanitize(html_script, false).html, "<p>safe</p>");

    // Optional `</head>` omitted before `<body>` must not hide the email body.
    let implicit_head =
        "<html><head><meta charset=\"utf-8\"><title>t</title><body><p>visible</p></body></html>";
    assert_eq!(sanitize(implicit_head, false).html, "<p>visible</p>");

    // `<body>` inside `<template>` must stay hidden.
    let template_body = "<template><body>hidden</body></template><p>ok</p>";
    assert_eq!(sanitize(template_body, false).html, "<p>ok</p>");
}

#[test]
fn sanitizer_preserves_unfinished_markup_as_text() {
    let html = "<p>example <a title=\"unfinished <b>text";
    assert_eq!(
        sanitize(html, false).html,
        "<p>example &lt;a title=\"unfinished &lt;b>text</p>"
    );
}

#[test]
fn sanitizer_hardens_rawtext_slash_tags_literals_spans_and_balance() {
    // String literal containing `<script>` must not swallow subsequent body text.
    let s1 = sanitize(
        r#"<p>a</p><script>var s = "<script>";</script><p>b</p>"#,
        false,
    );
    assert_eq!(s1.html, "<p>a</p><p>b</p>");

    // HTML5 slash tag delimiter (`<script/x>`) and `<textarea>`/`<title>` must drop contents.
    let s2 = sanitize(
        r#"<script/src=x>alert(1)</script><textarea>hidden</textarea><title>t</title><p>ok</p>"#,
        false,
    );
    assert_eq!(s2.html, "<p>ok</p>");

    // Literal `<` in text must be escaped, not truncate the rest of the email.
    let s3 = sanitize("<p>1 < 2 and a <3 b</p>", false);
    assert_eq!(s3.html, "<p>1 &lt; 2 and a &lt;3 b</p>");

    // Quoted `>` inside attribute must not break tag parsing.
    let s4 = sanitize(r#"<p title="a>b">hi</p>"#, false);
    assert_eq!(s4.html, r#"<p title="a&gt;b">hi</p>"#);

    // Oversized colspan/rowspan are dropped; stray closing tags cannot break out; open tags close.
    let s5 = sanitize(
        r#"</table></div><table><tr><td colspan="999999" rowspan="2">x"#,
        false,
    );
    assert_eq!(s5.html, r#"<table><tr><td rowspan="2">x</td></tr></table>"#);

    // Comments inside `<script>` must not hide `</script>` or leak trailing markup.
    let s6 = sanitize(
        r#"<script><!--</script><img src="https://evil.example/px.png">--><p>tail</p>"#,
        false,
    );
    assert!(!s6.html.contains("evil.example"));
    assert_eq!(s6.blocked_remote_images, 1);
    assert!(s6.html.contains("<p>tail</p>"));
}

#[test]
fn depth_limit_keeps_void_elements_active_evidence_and_later_links() {
    let html = format!(
        r#"<a href="https://first.example">{}<br><img src="https://img.example/logo" alt="First"><input type="password"><a href="https://second.example">Second"#,
        "<div>".repeat(40_960)
    );
    let page = sanitize(&html, false);
    assert_eq!(page.facts.password_inputs, 1);
    assert_eq!(page.blocked_remote_images, 1);
    assert_eq!(page.facts.anchors.len(), 2);
    assert_eq!(page.facts.anchors[0].label, "First");
    assert_eq!(page.facts.anchors[1].label, "Second");
}

#[test]
fn entities_in_attributes_mean_what_a_browser_takes_them_for() {
    let html = r#"<a href="https&#58;//dmsg.net/?a=1&amp;copy=2&reg=3" title="Caf&eacute;">x</a><a href="java&#115;cript:x">y</a>"#;
    assert_eq!(
        sanitize(html, false).html,
        r#"<a href="https://dmsg.net/?a=1&amp;copy=2&amp;reg=3" rel="noopener noreferrer" target="_blank">x</a><a>y</a>"#
    );
    assert_eq!(
        sanitize(
            r#"<img src="cid:logo" alt="Caf&eacute; &quot;1&quot;">"#,
            false
        )
        .html,
        "Café &quot;1&quot;"
    );
}

/// The guard judges the notes, and the owner reads the copy.
#[test]
fn the_notes_tell_what_the_copy_shows() {
    for html in [
        r#"<p>One <a href="https://a.org/">two<br>three</a><td>four<div>five"#,
        r#"<a href="https://a.org/">one<a href="https://b.org/">two</a>three</a><a>four</a>"#,
        r#"<div><a href="https://a.org/"><img src="https://a.org/i.png" alt="Pay"></div>now</a>"#,
        r#"<style>a</style><p hidden>b<div>c &lt;d&gt; &amp;amp; 1 < 2 <e"#,
        r#"<a href="mailto:a@b.org" style="font-size:0">tiny</a><a href="ftp://c.org">none</a>"#,
    ] {
        let page = sanitize(html, true);
        let copy = sanitize(&page.html, true);
        assert_eq!(copy.html, page.html);
        assert_eq!(copy.facts.anchors, page.facts.anchors, "{html}");
        assert_eq!(copy.facts.visible_text, page.facts.visible_text, "{html}");
    }
    let page = sanitize(
        r#"<p>Hi</p><a href="https://a.org/"><b>Pay</b><div>now</div></a>&nbsp;!"#,
        false,
    );
    assert_eq!(page.facts.visible_text, "Hi\nPay\nnow\n!");
    assert_eq!(page.facts.anchors[0].label, "Pay now");

    // Unclosed `<a>` tags close the previous link rather than nesting to `MAX_TAG_DEPTH`.
    let many_links: String = (0..70)
        .map(|i| format!(r#"<a href="https://example.org/{i}">link{i} "#))
        .collect();
    let parsed = sanitize(&many_links, false);
    assert_eq!(parsed.facts.anchors.len(), 70);
    assert!(!parsed.html.contains(
        "<a href=\"https://example.org/0\" rel=\"noopener noreferrer\" target=\"_blank\">link0 <a"
    ));
}
