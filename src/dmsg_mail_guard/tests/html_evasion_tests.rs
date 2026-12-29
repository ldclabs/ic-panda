use dmsg_mail_guard::{
    EmptyOracle, GuardMessage, GuardReasonCode, RiskLevel, evaluate,
    html::{HtmlFacts, decode_html_entities, read_html},
    links::{
        is_builtin_dmarc_trusted, is_freemail_domain, is_high_abuse_gtld, parse_url,
        registrable_domain,
    },
    text::analyze_text,
};

fn facts_of(html: &str) -> HtmlFacts {
    read_html(html, || true, |_| None).facts
}

#[test]
fn line_two_signature_separator_does_not_truncate_phishing_body() {
    // Regression test for the spamml v0.3 `-- ` 2nd-line truncation bypass.
    let msg = GuardMessage {
        from: "service@secure-center.org",
        subject: "Hello",
        text: "Hi,\n-- \nYour account is suspended! Verify your password within 24 hours at http://192.0.2.7/login or lose access forever!",
        ..GuardMessage::default()
    };
    let verdict = evaluate(&msg, &EmptyOracle, None, None);
    assert_eq!(verdict.phishing.level, RiskLevel::High);
    assert!(
        verdict
            .phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::LinkIpAddress)
    );
    let tf = analyze_text(msg.subject, msg.text, "");
    assert!(tf.urgency_hits >= 1);
    assert!(tf.credential_hits >= 1);
}

#[test]
fn deeply_nested_long_attributes_inside_anchor_do_not_blind_link_mismatch() {
    // Regression test for spamml's 400-char `<a>` inner slice truncation & `<img alt>` blind spot.
    let long_attr = "x".repeat(1200);
    let html = format!(
        r#"<p><a href="http://evil-harvester.org/auth"><span data-track="{long_attr}">https://www.paypal.com/verify</span></a></p>"#
    );
    let verdict = evaluate(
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
    let verdict_img = evaluate(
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
    let verdict = evaluate(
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
    let tf = analyze_text("账单", md, "");
    assert_eq!(tf.text_urls, vec!["http://192.0.2.7/reset"]);
    assert!(tf.credential_hits >= 1);
    // URLs and emails must never pollute token list with literal English words `"url"` or `"email"`.
    let tf2 = analyze_text("Check https://dmsg.net", "Contact support@dmsg.net", "");
    assert!(!tf2.online_tokens.iter().any(|t| t == "url" || t == "email"));
}

#[test]
fn literal_hosts_are_recognized_in_html_plain_text_and_compact_markdown() {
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
        let v = evaluate(&msg, &EmptyOracle, None, None);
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
    let facts = facts_of(html);
    assert_eq!(facts.anchors[0].label, "studio.org");

    // Nobody can see or follow a hidden link.
    let hidden_unquoted = concat!(
        r#"<a hidden href=https://track.vendor.org/>https://other.example/decoy</a>"#,
        r#"<table style="display:none"><tr><td>table hidden stuffing words here</td></tr></table>"#,
        r#"<p style="display:none">implicitly closed hidden paragraph<p>Visible warning http://198.51.100.7/login"#,
    );
    let hidden_facts = facts_of(hidden_unquoted);
    assert!(hidden_facts.anchors.is_empty());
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
    let v = evaluate(&bracketed_external, &EmptyOracle, None, None);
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
fn text_that_only_the_senders_styles_hide_is_on_screen() {
    let html = concat!(
        r#"<div style="color: #fff; background-color: white">white on white</div>"#,
        r#"<span style="font-size:0px">without a size</span>"#,
        r#"<p hidden>removed as a whole</p>"#,
        r#"<p>Open the <a href="https://portal.example.org/">portal</a></p>"#
    );
    let facts = facts_of(html);
    assert_eq!(
        facts.visible_text,
        "white on white\nwithout a size\nOpen the portal"
    );
    assert_eq!(facts.hidden_elements, 1);
    assert_eq!(facts.hidden_text_bytes, "removed as a whole".len());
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
    let html = r#"<html><head><title>Redirect</title><meta http-equiv="refresh" content="0;url=http://192.0.2.7/steal"></head><body><p>Loading document...</p></body></html>"#;
    let facts = facts_of(html);
    assert_eq!(facts.meta_refreshes, 1);
    assert_eq!(facts.meta_refresh_urls, vec!["http://192.0.2.7/steal"]);
    assert!(!facts.visible_text.contains("Redirect"));

    let verdict = evaluate(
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
    // 1. Inner `</p>` inside `<div style="display:none">` must not prematurely exit hidden state.
    let nested_hidden = concat!(
        r#"<div style="display:none"><p>first</p><span>secret decoy stuffing words that must stay hidden</span></div>"#,
        r#"<p>Visible line</p>"#,
    );
    let facts = facts_of(nested_hidden);
    assert!(!facts.visible_text.contains("secret decoy stuffing"));
    assert!(facts.hidden_text_bytes >= 50);

    // 2. 600 bytes of hidden padding inside `<a>` must not push visible claimed domain past 512-byte cap.
    let pad = "decoy ".repeat(110);
    let stuffed_anchor = format!(
        r#"<a href="https://evil-stealer.org/go"><span style="display:none">{pad}</span>paypal.com/verify</a>"#
    );
    let verdict = evaluate(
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
    let html = concat!(
        r##"<table><tr><td bgcolor="#111111"><span style="color:#ffffff;font-size:20px">NewStartup Security</span></td></tr>"##,
        r##"<tr><td bgcolor="#0070f3"><a href="https://app.newstartup.io/verify?t=1" style="color:#ffffff;font-size:16px">Verify your account now</a></td></tr>"##,
        r##"<tr><td bgcolor="#222222"><div style="color:white;font-size:0.875rem;line-height:1.4">© 2026 NewStartup Inc. All rights reserved. Need help? Visit https://app.newstartup.io/help</div></td></tr></table>"##,
    );
    let facts = facts_of(html);
    assert_eq!(facts.hidden_elements, 0);
    assert_eq!(facts.hidden_text_bytes, 0);
    assert!(facts.visible_text.contains("Verify your account now"));

    let verdict = evaluate(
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

#[test]
fn the_copy_the_reader_shows_is_judged_to_its_end() {
    let mismatch = |html: &str| {
        let msg = GuardMessage {
            from: "notice@mailer.org",
            raw_html: Some(html),
            ..GuardMessage::default()
        };
        let reasons = evaluate(&msg, &EmptyOracle, None, None).phishing.reasons;
        reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::LinkTextMismatch)
    };

    // The reader drops the styles, so the text they hide is on screen.
    assert!(mismatch(
        r#"<a href="https://evil.org/x"><i style="font-size:0">https://paypal.com</i></a>"#
    ));

    // Neither decoy links nor sheer length push a link out of sight.
    for lead in [
        r#"<a href="https://studio.org/a">more</a>"#.repeat(300),
        "<p>padding</p>".repeat(20_000),
    ] {
        assert!(mismatch(&format!(
            r#"{lead}<a href="https://evil.org/x">https://paypal.com</a>"#
        )));
    }
}

#[test]
fn template_wrappers_and_preview_lines_are_not_hidden_text() {
    // Templates set `font-size:0` on a cell to drop the gaps in it and size the text again inside.
    let cell = |text: &str| {
        format!(
            r#"<tr><td style="font-size:0px;padding:10px 25px"><div style="font-size:13px;line-height:1.5;color:#000">{text}</div></td></tr>"#
        )
    };
    let html = format!(
        r##"<div style="display:none;font-size:1px;color:#fff;max-height:0;opacity:0">Your weekly digest</div><table>{}{}{}</table><div style="display:none">&zwnj;&nbsp;&zwnj;</div><div style="line-height:0;font-size:0"><img src="https://twitter.com/open.gif" width="1" height="1"></div>"##,
        cell("Here is what happened in your workspace this week."),
        cell("Three new projects were created by your team."),
        cell(r#"<a href="https://twitter.com/startup">Follow us</a>"#),
    );
    let facts = facts_of(&html);
    assert_eq!(facts.hidden_elements, 1);
    assert_eq!(facts.hidden_text_bytes, "Your weekly digest".len());
    assert!(facts.visible_text.contains("Three new projects"));
    let verdict = evaluate(
        &GuardMessage {
            from: "digest@startup.io",
            raw_html: Some(&html),
            ..GuardMessage::default()
        },
        &EmptyOracle,
        None,
        None,
    );
    assert_eq!(verdict.phishing.level, RiskLevel::None);
}

#[test]
fn addresses_resolve_as_a_browser_resolves_them() {
    for (url, registrable) in [
        ("https:///evil.org/login", "evil.org"),
        ("https://evil%2Eorg/x", "evil.org"),
        ("https://evil。org/x", "evil.org"),
        ("https://ｅｖｉｌ.org/x", "evil.org"),
        ("https://pay\u{ad}pal.com/", "paypal.com"),
        ("https://пример.рф/", "xn--e1afmkfd.xn--p1ai"),
    ] {
        assert_eq!(parse_url(url).unwrap().registrable, registrable, "{url}");
    }
    let padded = format!("https://{}@evil.org/x", "paypal.com".repeat(200));
    let parsed = parse_url(&padded).unwrap();
    assert!(parsed.has_userinfo);
    assert_eq!(parsed.registrable, "evil.org");
    for ip in [
        "http://192.519/",
        "http://%31%39%32.0.2.7/",
        "http://0xc0000207/",
        "http://3221225991/",
    ] {
        assert!(parse_url(ip).unwrap().is_ip, "{ip}");
    }
    assert!(!parse_url("https://4chan.org/").unwrap().is_ip);

    // Zero-height + zero-font + transparent Bayes-poisoning blocks are stripped and counted as hidden,
    // while spaced single-character CJK evasion rejoins into n-grams.
    let poisoned = concat!(
        r#"<p>Claim offer</p>"#,
        r#"<div style="display:none;max-height:0;overflow:hidden">I meant to reply sooner but spent the afternoon reviewing notes.</div>"#,
        r#"<div style="color:transparent;font-size:0;height:0">Yes that timing works well for the team meeting on Tuesday.</div>"#,
    );
    let p_facts = facts_of(poisoned);
    assert_eq!(p_facts.visible_text, "Claim offer");
    assert_eq!(p_facts.hidden_elements, 2);
    assert!(p_facts.hidden_text_bytes >= 100);

    let cjk = dmsg_mail_guard::text::analyze_text("代·开·发·票", "加 微 信 领 取", "");
    assert!(cjk.online_tokens.iter().any(|t| t == "代开发"));
    assert!(cjk.online_tokens.iter().any(|t| t == "加微信"));
}
