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
fn literal_hosts_are_recognized_in_html_plain_text_and_compact_markdown() {
    let guard = MailGuard::new();
    for (text, raw_html) in [
        (
            "",
            Some(r#"<a href="https://[2001:db8::1]:443/index">Visit</a>"#),
        ),
        ("See https://[2001:db8::1]/", None),
        ("|重置密码|http://192.0.2.7/|", None),
        ("请点击：https://192.0.2.7/。", None),
        ("请点击[http://198.51.100.7/login]核实", None),
        ("入口【https://198.51.100.7:8443/verify】", None),
        ("See [http://198.51.100.7:8080]", None),
        ("Visit [http://[2001:db8::1]:8080/login]", None),
        ("立即访问https://198.51.100.7:8080核实账户", None),
    ] {
        let msg = GuardMessage {
            text,
            raw_html,
            ..Default::default()
        };
        let v = guard.evaluate(&msg, &EmptyOracle, None, None);
        assert!(
            v.phishing
                .reasons
                .iter()
                .any(|r| r.code == GuardReasonCode::LinkIpAddress),
            "{text} {raw_html:?}"
        );
    }
}

#[test]
fn unquoted_link_with_trailing_slash_keeps_its_visible_label() {
    let html = r#"<a href=https://other.example/ title="no hidden files">studio.org</a>"#;
    let facts = scan_html(html);
    assert_eq!(facts.anchors[0].label, "studio.org");

    // A hidden unquoted anchor ending in `/` must still enter `hidden_depth` so its inner text
    // is neither treated as visible body text nor flagged as a visible anchor label mismatch.
    let hidden_unquoted = concat!(
        r#"<a hidden href=https://track.vendor.org/>https://other.example/decoy</a>"#,
        r#"<table style="display:none"><tr><td>table hidden stuffing words here</td></tr></table>"#,
        r#"<p style="display:none">implicitly closed hidden paragraph<p>Visible warning http://198.51.100.7/login"#,
    );
    let hidden_facts = scan_html(hidden_unquoted);
    assert_eq!(hidden_facts.anchors[0].label, "");
    assert!(!hidden_facts.visible_text.contains("other.example/decoy"));
    assert!(!hidden_facts.visible_text.contains("table hidden stuffing"));
    assert!(
        !hidden_facts
            .visible_text
            .contains("implicitly closed hidden")
    );
    assert!(
        hidden_facts
            .visible_text
            .contains("Visible warning http://198.51.100.7/login")
    );

    // Bracketed external URL in plain text must count as `links_outside_sender` and block false transactional immunity.
    let guard = MailGuard::new();
    let bracketed_external = GuardMessage {
        from: "Billing <billing@compromised-merchant.org>",
        subject: "电子发票核验",
        text: "请点击【https://metamask-sync.pages.dev/login】完成验证",
        auth: dmsg_mail_guard::TransportAuth {
            source: dmsg_mail_guard::MessageSource::SmtpInbound,
            dmarc_pass: Some(true),
            author_pass: Some(true),
            ..Default::default()
        },
        ..GuardMessage::default()
    };
    let v = guard.evaluate(&bracketed_external, &EmptyOracle, None, None);
    assert_eq!(v.phishing.level, RiskLevel::High);
    assert!(!v.spam.protected_known_or_transactional);
    assert!(
        v.phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::LinkFreeHostLogin)
    );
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
    assert!(is_builtin_dmarc_trusted("noreply@weixin.qq.com"));
    assert!(!is_builtin_dmarc_trusted("random@gmail.com"));
    assert!(!is_builtin_dmarc_trusted("random@qq.com"));
    assert!(!is_builtin_dmarc_trusted("random@icloud.com"));
}

#[test]
fn meta_refresh_inside_head_is_detected_without_leaking_head_text() {
    let guard = MailGuard::new();
    let html = r#"<html><head><title>Redirect</title><meta http-equiv="refresh" content="0;url=http://192.0.2.7/steal"></head><body><p>Loading document...</p></body></html>"#;
    let facts = scan_html(html);
    assert_eq!(facts.meta_refreshes, 1);
    assert_eq!(facts.meta_refresh_urls, vec!["http://192.0.2.7/steal"]);
    assert!(!facts.visible_text.contains("Redirect"));

    let verdict = guard.evaluate(
        &GuardMessage {
            from: "notice@mailer.org",
            subject: "Document",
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
            .any(|r| r.code == GuardReasonCode::HtmlMetaRefresh)
    );
    assert!(
        verdict
            .phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::LinkIpAddress)
    );
}

#[test]
fn nested_inner_closing_tags_and_hidden_anchor_stuffing_cannot_evade_scanner() {
    let guard = MailGuard::new();
    // 1. Inner `</p>` inside `<div style="display:none">` must not prematurely exit hidden state.
    let nested_hidden = concat!(
        r#"<div style="display:none"><p>first</p><span>secret decoy stuffing words that must stay hidden</span></div>"#,
        r#"<p>Visible line</p>"#,
    );
    let facts = scan_html(nested_hidden);
    assert!(!facts.visible_text.contains("secret decoy stuffing"));
    assert!(facts.hidden_text_bytes >= 50);

    // 2. 600 bytes of hidden padding inside `<a>` must not push visible claimed domain past 512-byte cap.
    let pad = "decoy ".repeat(110);
    let stuffed_anchor = format!(
        r#"<a href="https://evil-stealer.org/go"><span style="display:none">{pad}</span>paypal.com/verify</a>"#
    );
    let verdict = guard.evaluate(
        &GuardMessage {
            from: "alert@mailer.org",
            subject: "Verify",
            raw_html: Some(&stuffed_anchor),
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
}

#[test]
fn legitimate_colored_cta_buttons_and_fractional_rem_fonts_are_not_flagged_as_hidden() {
    let guard = MailGuard::new();
    let html = concat!(
        r##"<table><tr><td bgcolor="#111111"><span style="color:#ffffff;font-size:20px">NewStartup Security</span></td></tr>"##,
        r##"<tr><td bgcolor="#0070f3"><a href="https://app.newstartup.io/verify?t=1" style="color:#ffffff;font-size:16px">Verify your account now</a></td></tr>"##,
        r##"<tr><td bgcolor="#222222"><div style="color:white;font-size:0.875rem;line-height:1.4">© 2026 NewStartup Inc. All rights reserved. Need help? Visit https://app.newstartup.io/help</div></td></tr></table>"##,
    );
    let facts = scan_html(html);
    assert_eq!(facts.hidden_elements, 0);
    assert_eq!(facts.hidden_text_bytes, 0);
    assert!(facts.visible_text.contains("Verify your account now"));

    let verdict = guard.evaluate(
        &GuardMessage {
            from: "NewStartup <auth@newstartup.io>",
            subject: "Verify your account",
            text: "Verify your account at https://app.newstartup.io/verify?t=1",
            raw_html: Some(html),
            auth: dmsg_mail_guard::TransportAuth {
                source: dmsg_mail_guard::MessageSource::SmtpInbound,
                dmarc_pass: Some(true),
                author_pass: Some(true),
                ..Default::default()
            },
            ..GuardMessage::default()
        },
        &EmptyOracle,
        None,
        None,
    );
    assert_eq!(verdict.phishing.level, RiskLevel::None);
    assert!(!verdict.spam.flagged);
    assert!(verdict.spam.protected_known_or_transactional);
}
