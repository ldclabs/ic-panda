use dmsg_mail_guard::{
    EmptyOracle, GuardMessage, GuardReasonCode, MailGuard, RiskLevel,
    html::{decode_html_entities, scan_html},
    links::{is_builtin_dmarc_trusted, is_freemail_domain, is_high_abuse_gtld, registrable_domain},
    text::analyze_text,
};

#[test]
fn line_two_signature_separator_does_not_truncate_phishing_body() {
    // Regression test for the spamml v0.3 `-- ` 2nd-line truncation bypass.
    let guard = MailGuard::new();
    let msg = GuardMessage {
        from: "service@secure-center.org",
        subject: "Hello",
        text: "Hi,\n-- \nYour account is suspended! Verify your password within 24 hours at http://192.0.2.7/login or lose access forever!",
        ..GuardMessage::default()
    };
    let verdict = guard.evaluate(&msg, &EmptyOracle, None, None);
    assert_eq!(verdict.phishing.level, RiskLevel::High);
    assert!(
        verdict
            .phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::LinkIpAddress)
    );
    let tf = analyze_text(msg.subject, msg.text);
    assert!(tf.urgency_hits >= 1);
    assert!(tf.credential_hits >= 1);
}

#[test]
fn deeply_nested_long_attributes_inside_anchor_do_not_blind_link_mismatch() {
    // Regression test for spamml's 400-char `<a>` inner slice truncation & `<img alt>` blind spot.
    let guard = MailGuard::new();
    let long_attr = "x".repeat(1200);
    let html = format!(
        r#"<p><a href="http://evil-harvester.org/auth"><span data-track="{long_attr}">https://www.paypal.com/verify</span></a></p>"#
    );
    let verdict = guard.evaluate(
        &GuardMessage {
            from: "notice@mailer.org",
            subject: "Security check",
            raw_html: Some(&html),
            ..GuardMessage::default()
        },
        &EmptyOracle,
        None,
        None,
    );
    assert_eq!(verdict.phishing.level, RiskLevel::High);
    assert!(
        verdict
            .phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::LinkTextMismatch)
    );

    // Image `alt` inside `<a>` claiming a trusted domain while linking elsewhere.
    let img_anchor_html = r#"<a href="https://login-stealer.net/go"><img src="cid:btn" alt="https://github.com/login"></a>"#;
    let verdict_img = guard.evaluate(
        &GuardMessage {
            from: "dev@mailer.org",
            subject: "Review",
            raw_html: Some(img_anchor_html),
            ..GuardMessage::default()
        },
        &EmptyOracle,
        None,
        None,
    );
    assert_eq!(verdict_img.phishing.level, RiskLevel::High);
    assert!(
        verdict_img
            .phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::LinkTextMismatch)
    );
}

#[test]
fn entity_encoded_and_control_padded_href_schemes_are_decoded() {
    assert_eq!(
        decode_html_entities("https&#58;//192.0.2.7/login"),
        "https://192.0.2.7/login"
    );
    // Semicolon-omitted HTML5 numeric entity + leading newline/tab inside href.
    let html = "<a href=\"\n\thttps&#x3a//192.0.2.7/login\">https://apple.com</a>";
    let guard = MailGuard::new();
    let verdict = guard.evaluate(
        &GuardMessage {
            from: "alert@unknown.org",
            subject: "Receipt",
            raw_html: Some(html),
            ..GuardMessage::default()
        },
        &EmptyOracle,
        None,
        None,
    );
    assert_eq!(verdict.phishing.level, RiskLevel::High);
    assert!(
        verdict
            .phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::LinkIpAddress)
    );
    assert!(
        verdict
            .phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::LinkTextMismatch)
    );
}

#[test]
fn markdown_tables_and_url_placeholders_are_preserved_cleanly() {
    let md = "| 项目 | 链接 |\n|---|---|\n| 重置密码 | http://192.0.2.7/reset |";
    let tf = analyze_text("账单", md);
    assert_eq!(tf.text_urls, vec!["http://192.0.2.7/reset"]);
    assert!(tf.credential_hits >= 1);
    // URLs and emails must never pollute token list with literal English words `"url"` or `"email"`.
    let tf2 = analyze_text("Check https://dmsg.net", "Contact support@dmsg.net");
    assert!(!tf2.online_tokens.iter().any(|t| t == "url" || t == "email"));
}

#[test]
fn white_on_white_and_zero_font_css_hiding_are_counted() {
    let html = concat!(
        r#"<div style="color: #fff; background-color: white">hidden padding words to fool statistical filters and stuff</div>"#,
        r#"<span style="font-size:0px">more invisible text padding right here</span>"#,
        r#"<p hidden>third hidden block with plenty of hidden characters inside</p>"#,
        r#"<p>Verify your password at <a href="https://collect.example.org/login">portal</a></p>"#
    );
    let facts = scan_html(html);
    assert_eq!(facts.hidden_elements, 3);
    assert!(facts.hidden_text_bytes >= 80);
    assert!(!facts.visible_text.contains("hidden padding words"));
}

#[test]
fn multi_tenant_cloud_suffixes_and_country_tlds_resolve_accurately() {
    assert_eq!(registrable_domain("phish.pages.dev"), "phish.pages.dev");
    assert_eq!(registrable_domain("legit.pages.dev"), "legit.pages.dev");
    assert_ne!(
        registrable_domain("phish.pages.dev"),
        registrable_domain("legit.pages.dev")
    );
    assert_eq!(registrable_domain("sub.merchant.com.cn"), "merchant.com.cn");
    assert_eq!(registrable_domain("portal.bank.co.uk"), "bank.co.uk");
    // Country TLDs like `.cn` are NEVER treated as high-abuse disposable gTLDs.
    assert!(!is_high_abuse_gtld("fapiao.merchant.cn"));
    assert!(is_high_abuse_gtld("verify-account.top"));
    assert!(is_freemail_domain("user.qq.com") || is_freemail_domain("qq.com"));
    assert!(is_freemail_domain("foxmail.com"));
    assert!(is_builtin_dmarc_trusted("noreply@github.com"));
    assert!(!is_builtin_dmarc_trusted("random@gmail.com"));
}
