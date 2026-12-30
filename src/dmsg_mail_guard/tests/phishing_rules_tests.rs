use dmsg_mail_guard::{
    AttachmentMeta, CorrespondentOracle, EmptyOracle, GuardMessage, GuardReasonCode,
    MailGuardStateV1, MessageSource, RiskLevel, TransportAuth, derive_guard_salt, evaluate,
    is_lookalike_domain, person_key, text::analyze_text,
};

#[derive(Default)]
struct SampleContacts {
    trusted: Vec<String>,
    sent: Vec<String>,
    domains: Vec<String>,
    /// Name and address.
    people: Vec<(&'static str, &'static str)>,
}

impl CorrespondentOracle for SampleContacts {
    fn is_trusted_contact(&self, addr: &str) -> bool {
        self.trusted.iter().any(|a| a == addr)
    }

    fn is_previous_correspondent(&self, addr: &str) -> bool {
        self.sent.iter().any(|a| a == addr)
    }

    fn find_lookalike_correspondent_domain(&self, sender_reg_domain: &str) -> Option<String> {
        if self.domains.iter().any(|d| d == sender_reg_domain) {
            return None;
        }
        self.domains
            .iter()
            .find(|known| is_lookalike_domain(sender_reg_domain, known))
            .cloned()
    }

    fn addresses_of_person(&self, key: &str) -> Vec<String> {
        self.people
            .iter()
            .filter(|(name, _)| person_key(name).as_deref() == Some(key))
            .map(|(_, address)| (*address).to_owned())
            .collect()
    }
}

#[test]
fn double_extension_executable_and_standalone_html_attachments_are_flagged_while_inline_cid_svg_is_exempt()
 {
    // 1. Double-extension `.pdf.exe` attachment (which scored 0.16 ham in spamml v0.3!) -> High!
    let exe_att = [AttachmentMeta {
        filename: "Q4_schedule.pdf.exe",
        content_type: "application/octet-stream",
        size: 40_960,
        is_inline_cid: false,
        is_cloud_link: false,
    }];
    let v_exe = evaluate(
        &GuardMessage {
            from: "hr@partner.org",
            subject: "Q4 schedule",
            text: "See attached.",
            attachments: &exe_att,
            ..GuardMessage::default()
        },
        &EmptyOracle,
        None,
        None,
    );
    assert_eq!(v_exe.phishing.level, RiskLevel::High);
    assert!(
        v_exe
            .phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::DoubleExtensionAttachment)
    );

    // 2. Standalone `.html` attachment -> High!
    let html_att = [AttachmentMeta {
        filename: "remittance_advice.html",
        content_type: "text/html",
        size: 4_096,
        is_inline_cid: false,
        is_cloud_link: false,
    }];
    let v_html = evaluate(
        &GuardMessage {
            from: "finance@partner.org",
            subject: "Remittance",
            text: "Please open attachment.",
            attachments: &html_att,
            ..GuardMessage::default()
        },
        &EmptyOracle,
        None,
        None,
    );
    assert_eq!(v_html.phishing.level, RiskLevel::High);
    assert!(
        v_html
            .phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::HtmlAttachment)
    );

    // 3. Inline `cid:` SVG signature logo -> 0 false alarm!
    let inline_svg = [AttachmentMeta {
        filename: "company-logo.svg",
        content_type: "image/svg+xml",
        size: 1_200,
        is_inline_cid: true,
        is_cloud_link: false,
    }];
    let v_cid = evaluate(
        &GuardMessage {
            from: "colleague@partner.org",
            subject: "Meeting notes",
            text: "Thanks for joining today.",
            raw_html: Some(r#"<p>Thanks for joining today.</p><img src="cid:logo1" alt="Logo">"#),
            attachments: &inline_svg,
            auth: TransportAuth {
                source: MessageSource::SmtpInbound,
                dmarc_pass: Some(true),
                author_pass: Some(true),
                ..TransportAuth::default()
            },
            ..GuardMessage::default()
        },
        &EmptyOracle,
        None,
        None,
    );
    assert_eq!(v_cid.phishing.level, RiskLevel::None);
    assert!(!v_cid.spam.flagged);
}

#[test]
fn html_password_form_and_web3_brand_impersonation_are_caught() {
    let v_pw = evaluate(
        &GuardMessage {
            from: "it@partner.org",
            subject: "Portal",
            raw_html: Some(
                r#"<form action="https://collect.org/p"><input type="password" name="pw"></form>"#,
            ),
            ..GuardMessage::default()
        },
        &EmptyOracle,
        None,
        None,
    );
    assert_eq!(v_pw.phishing.level, RiskLevel::High);
    assert!(
        v_pw.phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::HtmlPasswordForm)
    );

    let v_web3 = evaluate(
        &GuardMessage {
            from: "MetaMask Security <alert@wallet-restore.io>",
            subject: "Wallet migration required",
            text: "Your wallet needs v2 sync. Connect now: https://metamask-sync.pages.dev/connect",
            ..GuardMessage::default()
        },
        &EmptyOracle,
        None,
        None,
    );
    assert_eq!(v_web3.phishing.level, RiskLevel::High);
    assert!(v_web3.phishing.reasons.iter().any(|r| matches!(
        r.code,
        GuardReasonCode::BrandImpersonation | GuardReasonCode::LinkResemblesTarget
    )));
}

#[test]
fn bec_lookalike_of_known_correspondent_domain_is_caught() {
    let contacts = SampleContacts {
        trusted: vec!["ap@acme-logistics.com".into()],
        sent: vec!["cfo@nordicfreight.io".into()],
        domains: vec!["acme-logistics.com".into(), "nordicfreight.io".into()],
        ..SampleContacts::default()
    };

    // Attacker registers `acmelogistics-billing.com` or visual homograph `nordicfrelght.io` / `acrne-logistics.com` with valid DMARC!
    for spoof_from in [
        "Accounts Receivable <ap@acme-logistics-billing.com>",
        "CFO <cfo@nordicfrelght.io>",
        "Billing <ap@acrne-logistics.com>",
    ] {
        let verdict = evaluate(
            &GuardMessage {
                from: spoof_from,
                subject: "Updated bank wire instructions",
                text: "Please route this month's invoice payment to our new bank account.",
                auth: TransportAuth {
                    source: MessageSource::SmtpInbound,
                    dmarc_pass: Some(true),
                    author_pass: Some(true),
                    ..TransportAuth::default()
                },
                ..GuardMessage::default()
            },
            &contacts,
            None,
            None,
        );
        assert_eq!(verdict.phishing.level, RiskLevel::High, "{spoof_from}");
        assert!(
            verdict
                .phishing
                .reasons
                .iter()
                .any(|r| r.code == GuardReasonCode::LookalikeCorrespondentDomain),
            "{spoof_from}"
        );
    }
}

#[test]
fn legitimate_chinese_einvoice_and_unknown_startup_verification_have_zero_false_positives() {
    // 1. Legitimate Chinese e-invoice (scored 0.9958 phishing in spamml v0.3!)
    let zh_invoice = GuardMessage {
        from: "电子发票服务 <billing@merchant.cn>",
        subject: "您的电子发票已开具",
        text: "尊敬的客户，您的订单电子发票（金额 ¥128.00 元）已生成，请点击下载：https://fapiao.merchant.cn/dl/123",
        auth: TransportAuth {
            source: MessageSource::SmtpInbound,
            dmarc_pass: Some(true),
            author_pass: Some(true),
            ..TransportAuth::default()
        },
        ..GuardMessage::default()
    };
    let v_zh = evaluate(&zh_invoice, &EmptyOracle, None, None);
    assert_eq!(v_zh.phishing.level, RiskLevel::None);
    assert!(!v_zh.spam.flagged);
    assert!(v_zh.spam.protected_known_or_transactional);

    // 2. Legitimate unknown SaaS email verification (scored 0.9980 phishing in spamml v0.3!)
    let saas_verify = GuardMessage {
        from: "NewStartup <auth@newstartup.io>",
        subject: "Verify your account",
        text: "Click below within 24 hours to verify your email address: https://app.newstartup.io/verify?token=abc123def456",
        auth: TransportAuth {
            source: MessageSource::SmtpInbound,
            dmarc_pass: None,
            author_pass: Some(true),
            ..TransportAuth::default()
        },
        ..GuardMessage::default()
    };
    let v_saas = evaluate(&saas_verify, &EmptyOracle, None, None);
    assert_eq!(v_saas.phishing.level, RiskLevel::None);
    assert!(!v_saas.spam.flagged);
    assert!(v_saas.spam.protected_known_or_transactional);

    // 3. Unit symbols fold into Greek letters under NFKC and are not homographs.
    let lab_report = GuardMessage {
        from: "lab@partner.org",
        subject: "Bench results",
        text: "p99 latency 50µs, sensor at 4.7kΩ, sample 20µg (Ελληνικά notes attached).",
        ..GuardMessage::default()
    };
    let v_lab = evaluate(&lab_report, &EmptyOracle, None, None);
    assert_eq!(v_lab.phishing.level, RiskLevel::None);

    // A Cyrillic `а` inside a Latin brand word is still a homograph.
    let homograph = GuardMessage {
        from: "lab@partner.org",
        subject: "Notice",
        text: "Sign in to your pаypal wallet.",
        ..GuardMessage::default()
    };
    let v_homograph = evaluate(&homograph, &EmptyOracle, None, None);
    assert!(
        v_homograph
            .phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::MixedScriptHomograph)
    );
}

#[test]
fn privacy_alias_unexpected_domain_triggers_targeted_phishing_warning() {
    let salt = derive_guard_salt(b"account-seed-1");
    let mut state = MailGuardStateV1::default();

    // Alias `bank-9k4x@dmsg.net` historically only received legitimate mail from `chase.com`.
    state.record_approved_alias_domain(&salt, "bank-9k4x@dmsg.net", "chase.com");
    state.record_approved_alias_domain(&salt, "bank-9k4x@dmsg.net", "chase.com");

    // Sudden credential lure from `PromoMailer.org` sent to `bank-9k4x@dmsg.net`!
    let verdict = evaluate(
        &GuardMessage {
            from: "Security Notice <notice@promomailer.org>",
            rcpt_to: Some("bank-9k4x@dmsg.net"),
            subject: "Action required on your account",
            text: "Verify your account details immediately at https://promomailer.org/check",
            auth: TransportAuth {
                source: MessageSource::SmtpInbound,
                dmarc_pass: Some(true),
                author_pass: Some(true),
                ..TransportAuth::default()
            },
            ..GuardMessage::default()
        },
        &EmptyOracle,
        Some((&state, &salt)),
        Some("email-alias-1"),
    );
    assert_eq!(verdict.phishing.level, RiskLevel::High);
    assert!(
        verdict
            .phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::AliasUnexpectedDomain)
    );
}

#[test]
fn agent_redaction_strips_all_body_and_header_strings() {
    let verdict = evaluate(
        &GuardMessage {
            from: "attacker@evil.org",
            subject: "Secret human subject",
            raw_html: Some(
                r#"<a href="http://192.0.2.7/steal">https://secret-internal-portal.com</a>"#,
            ),
            ..GuardMessage::default()
        },
        &EmptyOracle,
        None,
        None,
    );
    let redacted = verdict.redacted_for_agent();
    let json = serde_json::to_string(&redacted).unwrap();
    assert_eq!(redacted.phishing_level, RiskLevel::High);
    assert!(!json.contains("secret-internal-portal.com"));
    assert!(!json.contains("192.0.2.7"));
    assert!(!json.contains("Secret human subject"));
}

#[test]
fn freemail_brand_impersonation_and_parameterized_html_mime_are_caught() {
    // Consumer freemail accounts claiming protected brands must trigger BrandImpersonation
    // even though icloud.com / outlook.com / qq.com are consumer products of those companies.
    for spoof in [
        "Microsoft Security <m365-alert@outlook.com>",
        "Apple Support <apple-verify@icloud.com>",
        "微信支付 <123456789@qq.com>",
    ] {
        let v = evaluate(
            &GuardMessage {
                from: spoof,
                subject: "Account alert",
                text: "Please check your account.",
                ..GuardMessage::default()
            },
            &EmptyOracle,
            None,
            None,
        );
        assert_eq!(v.phishing.level, RiskLevel::High, "{spoof}");
        assert!(
            v.phishing
                .reasons
                .iter()
                .any(|r| r.code == GuardReasonCode::BrandImpersonation),
            "{spoof}"
        );
    }

    // Regular personal freemail users and official corporate subdomains must NOT trigger false alarms.
    for legit in [
        "Alice Smith <alice@outlook.com>",
        "Bob <bob@icloud.com>",
        "微信支付 <noreply@weixin.qq.com>",
        "Apple <noreply@email.apple.com>",
    ] {
        let v = evaluate(
            &GuardMessage {
                from: legit,
                subject: "Hello",
                text: "See you tomorrow.",
                ..GuardMessage::default()
            },
            &EmptyOracle,
            None,
            None,
        );
        assert_eq!(v.phishing.level, RiskLevel::None, "{legit}");
    }

    // Parameterized `text/html; charset=utf-8` attachment without `.html` extension -> High!
    let param_html_att = [AttachmentMeta {
        filename: "invoice_view",
        content_type: "text/html; charset=utf-8",
        size: 2048,
        is_inline_cid: false,
        is_cloud_link: false,
    }];
    let v_att = evaluate(
        &GuardMessage {
            from: "billing@vendor.org",
            subject: "Invoice",
            text: "Open attached view.",
            attachments: &param_html_att,
            ..GuardMessage::default()
        },
        &EmptyOracle,
        None,
        None,
    );
    assert_eq!(v_att.phishing.level, RiskLevel::High);
    assert!(
        v_att
            .phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::HtmlAttachment)
    );
}

fn proven() -> TransportAuth {
    TransportAuth {
        source: MessageSource::SmtpInbound,
        dmarc_pass: Some(true),
        author_pass: Some(true),
        ..TransportAuth::default()
    }
}

/// The parameters of the reason `code`, if the message gives it.
fn reason(
    msg: &GuardMessage<'_>,
    oracle: &dyn CorrespondentOracle,
    code: GuardReasonCode,
) -> Option<Vec<String>> {
    evaluate(msg, oracle, None, None)
        .phishing
        .reasons
        .into_iter()
        .find(|r| r.code == code)
        .map(|r| r.params)
}

/// The domain that a link to `target` wrongly promises with its text.
fn false_claim(label: &str, target: &str) -> Option<String> {
    let html = format!(r#"<a href="{target}">{label}</a>"#);
    let msg = GuardMessage {
        from: "news@letter.org",
        raw_html: Some(&html),
        ..GuardMessage::default()
    };
    reason(&msg, &EmptyOracle, GuardReasonCode::LinkTextMismatch).map(|p| p[0].clone())
}

#[test]
fn link_text_promises_a_destination_only_as_an_address() {
    let target = "https://click.letter.org/c/1";
    for label in [
        "Monday.com launches AI agents (3 minute read)",
        "ASP.NET Core 9 released",
        "How we moved from Heroku.com to Fly.io",
        "Amazon.com shares fall after earnings",
        "Fly.io",
        "Visit mybank.com",
        "jane@acme.com",
        "https://letter.org，立即查看",
        "letter.org。",
    ] {
        assert_eq!(false_claim(label, target), None, "{label}");
    }
    for (label, claimed) in [
        ("https://mybank.com/login", "mybank.com"),
        ("mybank.com", "mybank.com"),
        ("→ mybank.com/login", "mybank.com"),
        ("https://paypal.com，立即登录", "paypal.com"),
        ("请访问https://paypal.com登录", "paypal.com"),
        ("https://pay\u{200b}pal.com", "paypal.com"),
        ("PayPal.com", "paypal.com"),
        ("Log in at paypal.com", "paypal.com"),
    ] {
        assert_eq!(
            false_claim(label, target).as_deref(),
            Some(claimed),
            "{label}"
        );
    }
}

#[test]
fn rewritten_and_tracked_links_are_judged_by_where_they_lead() {
    let claim_from = |from: &str, auth: TransportAuth, label: &str, target: &str| {
        let html = format!(r#"<a href="{target}">{label}</a>"#);
        let msg = GuardMessage {
            from,
            raw_html: Some(&html),
            auth,
            ..GuardMessage::default()
        };
        reason(&msg, &EmptyOracle, GuardReasonCode::LinkTextMismatch).map(|p| p[0].clone())
    };
    let tracked = "https://u123.ct.sendgrid.net/ls/click?upn=u001.abc";
    for target in [
        "https://www.google.com/url?q=https%3A%2F%2Fapp.newstartup.io%2Fverify&amp;sa=D&amp;source=calendar",
        "https://nam02.safelinks.protection.outlook.com/?url=https%3A%2F%2Fapp.newstartup.io%2Fverify&amp;data=05",
        "https://urldefense.com/v3/__https://app.newstartup.io/verify__;!!abc$",
        "https://urldefense.proofpoint.com/v2/url?u=https-3A__app.newstartup.io_verify&amp;d=Dw",
        "https://x1.r.us-east-1.awstrack.me/L0/https:%2F%2Fapp.newstartup.io%2Fverify/1/0100",
        "https://l.facebook.com/l.php?u=https%3A%2F%2Fapp.newstartup.io%2Fverify&amp;h=AT0",
    ] {
        assert_eq!(
            false_claim("https://app.newstartup.io/verify", target),
            None,
            "{target}"
        );
    }
    // A proven sender may route its own verification link through an ESP, whereas a stranger or public
    // shortener claiming someone else's verification URL warns.
    assert_eq!(
        claim_from(
            "auth@newstartup.io",
            proven(),
            "https://app.newstartup.io/verify",
            tracked
        ),
        None
    );
    assert_eq!(
        false_claim("https://app.newstartup.io/verify", tracked).as_deref(),
        Some("newstartup.io")
    );
    assert_eq!(
        false_claim("https://app.newstartup.io/verify", "https://t.co/abc").as_deref(),
        Some("newstartup.io")
    );
    // An address written out in full is replaced like any other link by a proven sender's ESP (or X's own `t.co`).
    let filtered = "https://Click.mimecastprotect.com/c/1";
    for label in [
        "https://www.youtube.com/watch?v=abc",
        "https://github.com/foo/bar",
        "github.com/foo/bar",
    ] {
        assert_eq!(
            claim_from("news@letter.org", proven(), label, tracked),
            None,
            "{label}"
        );
        assert_eq!(
            claim_from("news@letter.org", proven(), label, filtered),
            None,
            "{label}"
        );
        assert_eq!(
            claim_from("info@x.com", proven(), label, "https://t.co/abc"),
            None,
            "{label}"
        );
    }
    // What a brand's customers publish on its servers is not the brand's own.
    for (label, target) in [
        (
            "https://accounts.google.com/signin",
            "https://sites.google.com/view/x",
        ),
        (
            "https://login.microsoftonline.com",
            "https://x-my.sharepoint.com/personal/x",
        ),
        (
            "https://portal.azure.com",
            "https://x.eastus.cloudapp.azure.com/",
        ),
    ] {
        assert!(false_claim(label, target).is_some(), "{target}");
    }
    // In a quoted reply the rewritten address itself is the text of the link.
    let quoted = "https://urldefense.com/v3/__https://app.newstartup.io/verify__;!!abc$";
    assert_eq!(false_claim(quoted, quoted), None);
    // None of the others covers for a false promise, nor do pages that merely mention the address.
    for target in [
        "https://nam02.safelinks.protection.outlook.com/?url=https%3A%2F%2Fevil.org%2F",
        "https://www.google.com/url?q=https%3A%2F%2Fevil.org%2F&amp;x=https%3A%2F%2Fpaypal.com",
        "https://www.google.com/amp/s/evil.org/?x=https://paypal.com",
        "https://sites.google.com/view/evil?x=https://paypal.com",
        "https://evil.org/url?q=https://paypal.com",
        "https://t.co/abc",
        tracked,
        filtered,
    ] {
        for label in ["https://paypal.com", "https://www.paypal.com/signin"] {
            assert_eq!(
                false_claim(label, target).as_deref(),
                Some("paypal.com"),
                "{target}"
            );
        }
    }
}

#[test]
fn brands_are_matched_by_whole_names_and_never_on_their_own_sites() {
    let imitates = |from: &str, oracle: &dyn CorrespondentOracle| {
        let msg = GuardMessage {
            from,
            auth: proven(),
            ..GuardMessage::default()
        };
        reason(&msg, oracle, GuardReasonCode::BrandImpersonation).is_some()
    };
    for from in [
        "Amazon.es <auto-confirm@amazon.es>",
        "PayPal <servicio@paypal.es>",
        "DHL Express <noreply@dhl.it>",
        "USPS Delivery <updates@notify.usps.com>",
        "HSBC <alerts@hsbc.co.in>",
        "Microsoft <no-reply@sharepointonline.com>",
        "Pineapple Labs <hi@pineapple.dev>",
        "Applebee's <news@applebees.com>",
    ] {
        assert!(!imitates(from, &EmptyOracle), "{from}");
    }
    for from in [
        "Amazon.es <pedido@amazon-es.top>",
        "USPS Delivery <updates@parcel.example>",
        "PayPal-Service <help@mailer.org>",
        "Office 365 <it@mailer.org>",
        "Microsoft365 <it@mailer.org>",
        "MyApple <id@mailer.org>",
        "Apple安全中心 <id@mailer.org>",
        "【微信 支付】通知 <pay@mailer.org>",
        "Apple Chen <apple.chen@studio.org>",
    ] {
        assert!(imitates(from, &EmptyOracle), "{from}");
    }
    let friends = SampleContacts {
        trusted: vec!["apple.chen@studio.org".into()],
        sent: vec![],
        domains: vec!["studio.org".into()],
        ..SampleContacts::default()
    };
    assert!(!imitates("Apple Chen <apple.chen@studio.org>", &friends));
}

#[test]
fn an_address_in_the_display_name_belongs_to_the_sender() {
    let another = |from: &str| {
        let msg = GuardMessage {
            from,
            ..GuardMessage::default()
        };
        reason(&msg, &EmptyOracle, GuardReasonCode::AddressInDisplayName).is_some()
    };
    for from in [
        "张三（zhangsan@corp.com） <zhangsan@corp.com>",
        "客服help@corp.com <no-reply@corp.com>",
        "alice@gmail.com <alice@gmail.com>",
    ] {
        assert!(!another(from), "{from}");
    }
    for from in [
        "ceo@corp.com <ceo@mailer.org>",
        "总经理（ceo@corp.com） <ceo@mailer.org>",
        "alice@gmail.com <bob@gmail.com>",
    ] {
        assert!(another(from), "{from}");
    }
}

#[test]
fn similar_names_of_other_companies_are_not_lookalikes() {
    for (sender, known) in [
        ("mail.ru", "gmail.com"),
        ("outlook.fr", "outlook.com"),
        ("ucloud.cn", "icloud.com"),
        ("strike.me", "stripe.com"),
        ("openapi.com", "openai.com"),
        ("phase.dev", "chase.com"),
    ] {
        assert!(!is_lookalike_domain(sender, known), "{sender}");
    }
    for (sender, known) in [
        ("paypa1.com", "paypal.com"),
        ("payapl.com", "paypal.com"),
        ("gooogle.com", "google.com"),
        ("acrne.com", "acme.com"),
        ("acme-billing.com", "acme.com"),
        ("nordicfrelght.io", "nordicfreight.io"),
        ("nordicfreigt.io", "nordicfreight.io"),
    ] {
        assert!(is_lookalike_domain(sender, known), "{sender}");
    }
}

#[test]
fn only_letters_posing_as_latin_ones_are_homographs() {
    for text in [
        "Отправил PDFку и SMSки",
        "в Excelе и VPNом",
        "СмартTV",
        "TNFα, αvβ3 and ΔG",
        "50µs at 4.7kΩ",
    ] {
        assert_eq!(analyze_text(text, "", "").mixed_script_words, 0, "{text}");
    }
    for text in ["sign in to pаypal", "gооgle", "Аpple"] {
        assert_eq!(analyze_text(text, "", "").mixed_script_words, 1, "{text}");
    }
    let msg = GuardMessage {
        from: "Pаypal <help@mailer.org>",
        ..GuardMessage::default()
    };
    assert!(reason(&msg, &EmptyOracle, GuardReasonCode::MixedScriptHomograph).is_some());

    // An internationalized domain is suspect only if it can be taken for a Latin one.
    let link = |url: &str| {
        let msg = GuardMessage {
            from: "info@bücher.de",
            text: url,
            ..GuardMessage::default()
        };
        reason(&msg, &EmptyOracle, GuardReasonCode::LinkPunycode).is_some()
    };
    assert!(!link("https://bücher.de/neu"));
    assert!(!link("https://пример.рф/"));
    assert!(link("https://pаypal.com/"));
    assert!(link("https://аррӏе.com/"));
}

#[test]
fn a_reply_address_elsewhere_warns_only_together_with_a_lure() {
    let level = |text: &str| {
        evaluate(
            &GuardMessage {
                from: "Google Calendar <calendar-notification@google.com>",
                reply_to: &["alice@gmail.com"],
                text,
                auth: proven(),
                ..GuardMessage::default()
            },
            &EmptyOracle,
            None,
            None,
        )
        .phishing
        .level
    };
    assert_eq!(level("Alice has invited you to Lunch"), RiskLevel::Low);
    assert_eq!(level("Verify your password now"), RiskLevel::Medium);
}

#[test]
fn addresses_on_the_readers_own_network_are_no_threat() {
    let ip = |text: &str| {
        let msg = GuardMessage {
            from: "dev@studio.org",
            text,
            ..GuardMessage::default()
        };
        reason(&msg, &EmptyOracle, GuardReasonCode::LinkIpAddress).is_some()
    };
    assert!(!ip(
        "Open http://127.0.0.1:3000 or http://192.168.1.10/admin"
    ));
    assert!(ip("Open http://198.51.100.7/admin"));
}

#[test]
fn a_known_persons_name_belongs_to_their_addresses() {
    let friends = SampleContacts {
        sent: vec!["alice.chen@acme.com".into()],
        people: vec![
            ("Alice Chen", "alice.chen@acme.com"),
            ("王伟", "wang.wei@huaxing.cn"),
        ],
        ..SampleContacts::default()
    };
    let judge = |from: &str, text: &str, has_list_headers: bool| {
        evaluate(
            &GuardMessage {
                from,
                text,
                has_list_headers,
                auth: proven(),
                ..GuardMessage::default()
            },
            &friends,
            None,
            None,
        )
        .phishing
    };
    let codes = |from: &str, text: &str| -> Vec<GuardReasonCode> {
        let reasons = judge(from, text, false).reasons;
        reasons.iter().map(|reason| reason.code).collect()
    };
    let hello = "Are you at your desk?";

    // Anyone can open a public mailbox, or one in that name at another domain.
    for from in [
        "Alice Chen <ceo.desk2207@gmail.com>",
        "CHEN, Alice <office@outlook.com>",
        "Alice Chen <alice.chen@acme-partners.net>",
        "王伟 <wangwei8821@163.com>",
    ] {
        let verdict = judge(from, hello, false);
        assert_eq!(verdict.level, RiskLevel::Medium, "{from}");
        assert_eq!(
            verdict.reasons[0].code,
            GuardReasonCode::KnownNameOtherAddress
        );
    }
    assert_eq!(
        judge("Alice Chen <a@gmail.com>", hello, false).reasons[0].params,
        ["alice.chen@acme.com"]
    );

    // A request for money makes it worse, and says nothing without the borrowed name.
    let money = "Please pay to our new bank account.";
    assert_eq!(
        judge("Alice Chen <a@gmail.com>", money, false).level,
        RiskLevel::High
    );
    assert_eq!(
        codes("Alice Chen <a@gmail.com>", money),
        [
            GuardReasonCode::KnownNameOtherAddress,
            GuardReasonCode::PaymentRequest
        ]
    );
    assert!(codes("Lena Vogt <lena@vogt.de>", money).is_empty());

    // Services write on behalf of people, and people publish.
    for (from, list) in [
        ("Alice Chen <notifications@github.com>", false),
        ("Alice Chen <alicechen@letters.org>", true),
    ] {
        assert_eq!(judge(from, hello, list).level, RiskLevel::Low, "{from}");
    }

    for from in [
        "Alice Chen <alice.chen@acme.com>",
        "Alice Chen <a.chen@acme.com>",
        "Alice <alice.moreau@gmail.com>",
        "Alice Chen (via Google Docs) <drive-shares-noreply@google.com>",
    ] {
        assert!(codes(from, money).is_empty(), "{from}");
    }
}

#[test]
fn only_the_mail_provider_speaks_for_the_mailbox() {
    let judge = |from: &str, text: &str, auth: TransportAuth| {
        evaluate(
            &GuardMessage {
                from,
                text,
                rcpt_to: Some("bob@corp.org"),
                auth,
                ..GuardMessage::default()
            },
            &EmptyOracle,
            None,
            None,
        )
        .phishing
    };
    let poses = |from: &str, text: &str| {
        judge(from, text, proven())
            .reasons
            .iter()
            .any(|reason| reason.code == GuardReasonCode::PosesAsMailProvider)
    };
    let full = "Your mailbox bob@corp.org is full.\nhttps://quick-panel.net/u/1";
    assert!(poses("Mail Admin <admin@quick-panel.net>", full));
    assert!(poses("Admin <mail.admin@gmail.com>", full));
    assert!(poses(
        "系统管理员 <a@quick-panel.net>",
        "您的邮箱 bob@corp.org 容量已满。\nhttps://quick-panel.net/cn"
    ));
    for name in [
        "corp.org IT Support",
        "IT (corp.org)",
        "mail.corp.org",
        "bob@corp.org",
    ] {
        assert!(
            poses(&format!("{name} <it@quick-panel.net>"), "Hello"),
            "{name}"
        );
    }

    // The provider itself, big services, and mail about other mailboxes or none.
    assert!(!poses("IT Desk <it@corp.org>", full));
    assert!(!poses("Google <no-reply@accounts.google.com>", full));
    let sender = "Harbor <alerts@harborhosting.net>";
    for text in [
        "The mailbox info@bobs-shop.org is full.\nhttps://harborhosting.net/mail",
        "This mailbox is not monitored. This message was sent to bob@corp.org.\nhttps://harborhosting.net",
        "您正在验证邮箱 bob@corp.org。\nhttps://harborhosting.net/v",
        "Harbor GmbH, Postfach 1203, Kiel. Gesendet an bob@corp.org.\nhttps://harborhosting.net",
        "Your mailbox bob@corp.org is full.",
    ] {
        assert!(!poses(sender, text), "{text}");
    }
    let forged = TransportAuth {
        dmarc_pass: Some(false),
        author_pass: Some(false),
        ..proven()
    };
    assert_eq!(
        judge("IT Desk <it@corp.org>", full, forged).level,
        RiskLevel::High
    );
}

#[test]
fn a_link_that_carries_the_readers_address_in_its_fragment_is_a_phishing_kit() {
    let carries = |url: &str| {
        let msg = GuardMessage {
            from: "Document Center <share@paperflow.net>",
            text: url,
            rcpt_to: Some("Bob@corp.org"),
            auth: proven(),
            ..GuardMessage::default()
        };
        reason(
            &msg,
            &EmptyOracle,
            GuardReasonCode::LinkCarriesReaderAddress,
        )
        .is_some()
    };
    assert!(carries("https://paperflow.net/v/#bob@corp.org"));
    assert!(carries("https://paperflow.net/v#BOB%40corp.org"));
    assert!(carries(
        "https://nam02.safelinks.protection.outlook.com/?url=https%3A%2F%2Fpaperflow.net%2Fv%23bob%2540corp.org"
    ));
    assert!(carries(
        "https://x1.r.us-east-1.awstrack.me/L0/https:%2F%2Fpaperflow.net%2Fv%23bob%40corp.org/1/0100018f"
    ));
    let ses_pdf = dmsg_mail_guard::links::parse_link(
        "https://x1.r.us-east-1.awstrack.me/L0/https:%2F%2Fstorage.googleapis.com%2Facme%2Finvoice.pdf/1/0100018f",
    )
    .unwrap();
    assert!(!ses_pdf.is_stored_page);
    let ses_root = dmsg_mail_guard::links::parse_link(
        "https://x1.r.us-east-1.awstrack.me/L0/https:%2F%2Fpaypal.com/1/0100018f",
    )
    .unwrap();
    assert!(ses_root.is_front_page);
    for url in [
        "https://paperflow.net/unsubscribe?email=bob@corp.org",
        "https://paperflow.net/app#/invite?email=bob@corp.org",
        "https://paperflow.net/docs#section-2",
    ] {
        assert!(!carries(url), "{url}");
    }
}

#[test]
fn rewriting_preserves_userinfo_and_tracking_requires_the_real_author() {
    let rewritten = "https://paperflow.net@www.google.com/url?q=https%3A%2F%2Fpaperflow.net";
    assert!(
        dmsg_mail_guard::links::parse_link(rewritten)
            .unwrap()
            .has_userinfo
    );

    for (from, label, href) in [
        (
            "news@paypal.example",
            "https://paypal.com",
            "https://track.example/c",
        ),
        (
            "notice@paypal.example",
            "https://paypal.com/signin",
            "https://go.paypal.example/c",
        ),
        (
            "news@someone.pages.dev",
            "https://someone.org/login",
            "https://mail.sendgrid.net/c",
        ),
        (
            "user@outlook.com",
            "https://microsoft.com",
            "https://track.example/c",
        ),
        (
            "user@dmsg.net",
            "https://dmsg.net/login",
            "https://mail.sendgrid.net/c",
        ),
        (
            "info@mybank.example",
            "https://mybank.org/login",
            "https://go.mybank.example/c",
        ),
    ] {
        let html = format!(r#"<a href="{href}">{label}</a>"#);
        let msg = GuardMessage {
            from,
            raw_html: Some(&html),
            auth: proven(),
            ..Default::default()
        };
        assert!(
            reason(&msg, &EmptyOracle, GuardReasonCode::LinkTextMismatch).is_some(),
            "{from}"
        );
    }
}

#[test]
fn spaced_cjk_requests_count_for_identity_warnings_too() {
    let msg = GuardMessage {
        from: "王伟 <new@unknown.example>",
        subject: "紧 急",
        text: "请 转·账 到 新 账 户",
        auth: proven(),
        ..Default::default()
    };
    let contacts = SampleContacts {
        people: vec![("王伟", "wang@studio.example")],
        ..Default::default()
    };
    let v = evaluate(&msg, &contacts, None, None);
    assert!(v.has_phishing_warning());
    assert!(
        v.phishing
            .reasons
            .iter()
            .any(|r| r.code == GuardReasonCode::PaymentRequest)
    );
    assert_eq!(
        analyze_text("紧 急", "请 重·置·密·码", "").credential_hits,
        1
    );
}

#[test]
fn swapped_letters_are_told_from_code_names() {
    let found = |text: &str| analyze_text(text, "", "").disguised_word;
    for word in [
        "cIaim",
        "pIan",
        "OnIy",
        "deIivery",
        "CompIimentary",
        "SampIer",
        "VaIued",
        "compIeteIy",
        "0nly",
        "0ffer",
        "1OO",
        "5OO",
        "9OO5",
    ] {
        assert_eq!(found(&format!("Today: {word}!")).as_deref(), Some(word));
    }
    assert_eq!(found("立即cIaim奖品").as_deref(), Some("cIaim"));
    assert_eq!(found("Save $1OO.OO now").as_deref(), Some("1OO"));
    for text in [
        // Names in code.
        "RemoteIp groupId busyIcon newInstance TaskInfo nextInt shouldIgnore vmImage LazyIterator checkIndex",
        "terraformIaC azureIoT webUI GenAI TypeI isIEEE IIa VIIe",
        // Names of people, companies and places.
        "McIan MacIntosh McIlroy DiIulio DeIuliis LinkedIn tIarla hIarnród",
        // Numbers, units and a missing space.
        "0x1f 0b11 0min 0users 0replies 0days 0wned 10K 2O 100 0 OOO H2OO",
        // Addresses.
        "https://go.studio.org/cIaim?x=1OO www.studio.org/deIivery anna.deIi@studio.org",
        "KızIlay énIa",
    ] {
        assert_eq!(found(text), None, "{text}");
    }
}

#[test]
fn a_stranger_who_disguises_words_is_folded_and_warned_about() {
    let judge = |from: &str, subject: &str, oracle: &dyn CorrespondentOracle| {
        let msg = GuardMessage {
            from,
            subject,
            auth: proven(),
            ..GuardMessage::default()
        };
        evaluate(&msg, oracle, None, None)
    };
    let from = "Rewards <news@rewards-club.net>";
    let verdict = judge(from, "CIaim your cIaim today", &EmptyOracle);
    assert_eq!(verdict.phishing.level, RiskLevel::Medium);
    assert_eq!(verdict.phishing.reasons[0].params, ["cIaim"]);
    assert!(verdict.spam.flagged);
    assert_eq!(verdict.spam.reasons[0].code, GuardReasonCode::DisguisedWord);
    let honest = judge(from, "Claim your reward today", &EmptyOracle);
    assert_eq!(honest.phishing.level, RiskLevel::None);
    assert!(!honest.spam.flagged);
    assert!(
        judge("VaIued Member <a@rewards-club.net>", "Hello", &EmptyOracle)
            .spam
            .flagged
    );

    // A friend may write as they like.
    let friends = SampleContacts {
        trusted: vec!["news@rewards-club.net".into()],
        ..SampleContacts::default()
    };
    let verdict = judge(from, "0nly for you: cIaim it", &friends);
    assert_eq!(verdict.phishing.level, RiskLevel::None);
    assert!(!verdict.spam.flagged);
}

#[test]
fn a_list_that_carries_over_github_comments_is_not_github() {
    let warned = |from: &str| {
        let msg = GuardMessage {
            from,
            subject: "Re: [PR] Add a retry to the uploader",
            auth: proven(),
            ..GuardMessage::default()
        };
        reason(&msg, &EmptyOracle, GuardReasonCode::BrandImpersonation).is_some()
    };
    for from in [
        "korin-moss (via GitHub) <git@kiln-project.org>",
        "\"review-helper[bot] (via GitHub)\" <git@kiln-project.org>",
        "Moss, Korin (via GitHub) <git@kiln-project.org>",
        "github-actions[bot] (via GitHub) <git@kiln-project.org>",
        "korin-GitHub76 (via GitHub) <git@kiln-project.org>",
    ] {
        assert!(!warned(from), "{from}");
    }
    for from in [
        "GitHub <git@kiln-project.org>",
        "(via GitHub) <git@kiln-project.org>",
        "GitHub (via GitHub) <git@kiln-project.org>",
        "GitHub Support (via GitHub) <git@kiln-project.org>",
        "Microsoft (via GitHub) <git@kiln-project.org>",
        "Security via GitHub <git@kiln-project.org>",
        "Korin Moss (via GitHub) Security <git@kiln-project.org>",
        "Korin Moss (via GitHub) <git@githuub.com>",
        "Korin Moss (via DocuSign) <git@kiln-project.org>",
        "Korin Moss (via Google Docs) <git@kiln-project.org>",
    ] {
        assert!(warned(from), "{from}");
    }
}

#[test]
fn a_proven_sender_may_count_the_clicks_on_its_own_links() {
    let claim = |from: &str, auth: TransportAuth, label: &str, target: &str| {
        let html = format!(r#"<a href="{target}">{label}</a>"#);
        let msg = GuardMessage {
            from,
            raw_html: Some(&html),
            auth,
            ..GuardMessage::default()
        };
        reason(&msg, &EmptyOracle, GuardReasonCode::LinkTextMismatch).map(|p| p[0].clone())
    };
    let shop = "Kiln Shop <news@mail.kilnshop.io>";
    let counter = "https://a7.clicks-of-many.net/c/9";
    for (label, target) in [
        // Its own address, counted by a service that no table knows.
        ("https://kilnshop.io/sale", counter),
        ("kilnshop.io", counter),
        // Someone else's address, counted by the sender.
        (
            "https://partner-of-kiln.org/talk",
            "https://go.kilnshop.io/c/9",
        ),
        ("partner-of-kiln.org", "https://go.kilnshop.com/c/9"),
        // Several addresses behind one domain, or the sender's among them.
        (
            "https://t.me/kiln</a> <a href='https://a7.clicks-of-many.net/c/8'>https://partner-of-kiln.org/b",
            counter,
        ),
        (
            "https://t.me/kiln</a> <a href='https://a7.clicks-of-many.net/c/8'>https://kilnshop.io/b",
            counter,
        ),
    ] {
        assert_eq!(
            claim(shop, proven(), label, target),
            None,
            "{label} -> {target}"
        );
        assert!(
            claim(shop, TransportAuth::default(), label, target).is_some(),
            "{label} -> {target} from nobody in particular"
        );
    }
    for (label, target, claimed) in [
        // Neither the address nor the target is the sender's.
        ("https://mybank.com/login", counter, "mybank.com"),
        ("mybank.com", counter, "mybank.com"),
        // Someone else may write from a stolen account.
        ("https://www.kilnshop.io/login", counter, "kilnshop.io"),
        // One company named over and over is still one company.
        (
            "https://mybank.com/a</a> <a href='https://a7.clicks-of-many.net/c/8'>https://mybank.com/b",
            counter,
            "mybank.com",
        ),
        // A brand's front door leads to the brand, whoever counts.
        (
            "https://paypal.com",
            "https://go.kilnshop.io/c/9",
            "paypal.com",
        ),
        (
            "https://www.paypal.com/signin",
            "https://go.kilnshop.io/c/9",
            "paypal.com",
        ),
    ] {
        assert_eq!(
            claim(shop, proven(), label, target).as_deref(),
            Some(claimed),
            "{label} -> {target}"
        );
    }
}

#[test]
fn news_and_mailing_lists_may_use_urgent_words() {
    let codes = |msg: &GuardMessage<'_>| {
        evaluate(msg, &EmptyOracle, None, None)
            .phishing
            .reasons
            .iter()
            .map(|r| r.code)
            .collect::<Vec<_>>()
    };
    let failed = TransportAuth {
        dmarc_pass: Some(false),
        author_pass: Some(false),
        ..TransportAuth::default()
    };
    let mut msg = GuardMessage {
        from: "Korin Moss <korin@kiln-project.org>",
        subject: "Draft expires next week",
        text: "Please send comments as soon as possible.",
        auth: failed,
        has_list_headers: true,
        ..GuardMessage::default()
    };
    assert!(codes(&msg).is_empty());
    msg.has_list_headers = false;
    assert_eq!(codes(&msg), [GuardReasonCode::DmarcFailed]);

    msg.auth = proven();
    msg.text = "The post: https://t.co/a1B2 Reply as soon as possible.";
    assert!(codes(&msg).is_empty());
    msg.text = "Verify your account: https://t.co/a1B2";
    assert_eq!(codes(&msg), [GuardReasonCode::LinkShortenerToLogin]);
    msg.from = "X <info@x.com>";
    assert!(codes(&msg).is_empty());
}

#[test]
fn mail_for_a_hidden_apple_address_keeps_the_name_of_its_sender() {
    let warned = |from: &str| {
        let msg = GuardMessage {
            from,
            auth: proven(),
            ..GuardMessage::default()
        };
        reason(&msg, &EmptyOracle, GuardReasonCode::BrandImpersonation).is_some()
    };
    assert!(!warned(
        "OpenAI <noreply_at_openai_com_a1b2@privaterelay.appleid.com>"
    ));
    assert!(!warned("Apple <no-reply@appleid.com>"));
    assert!(warned("OpenAI <noreply@appleid.com>"));
    assert!(warned("OpenAI <noreply@privaterelay-appleid.com>"));
}

#[test]
fn a_page_in_file_storage_is_suspect_but_a_download_is_not() {
    let judge = |url: &str, oracle: &dyn CorrespondentOracle| {
        let html = format!(r#"<p>Your order</p><a href="{url}">Open</a>"#);
        let msg = GuardMessage {
            from: "Kiln Shop <news@kilnshop.io>",
            raw_html: Some(&html),
            auth: proven(),
            ..GuardMessage::default()
        };
        evaluate(&msg, oracle, None, None)
    };
    for url in [
        "https://storage.googleapis.com/a81bucket/page.html#x9",
        "https://storage.googleapis.com/a81bucket/x9f2",
        "https://a81bucket.storage.googleapis.com/index.htm",
        "https://firebasestorage.googleapis.com/v0/b/a81/o/index.html?alt=media&token=1",
        "https://a81bucket.s3.us-east-1.amazonaws.com/go.html",
        "https://s3-eu-west-1.amazonaws.com/a81bucket/go",
        "https://a81.blob.core.windows.net/web/index.html",
    ] {
        let verdict = judge(url, &EmptyOracle);
        assert_eq!(verdict.phishing.level, RiskLevel::Medium, "{url}");
        let reason = &verdict.spam.reasons[0];
        assert!(verdict.spam.flagged && reason.code == GuardReasonCode::LinkStoredPage);
        assert!(url.contains(&reason.params[0]), "{url}");
    }
    for url in [
        // Documents and links that expire.
        "https://storage.googleapis.com/kiln-invoices/2026-12.pdf",
        "https://kiln.s3.amazonaws.com/export.csv?versionId=1",
        "https://kiln.s3.amazonaws.com/exports/81?X-Amz-Expires=900&X-Amz-Signature=ab",
        "https://kiln.blob.core.windows.net/exports/81?sv=2024&sig=ab",
        // Other services of the same companies, and hosting for whole sites.
        "https://maps.googleapis.com/maps/x",
        "https://ec2-1-2-3-4.compute.amazonaws.com/x",
        "https://kiln.github.io/docs/index.html",
        "https://d111.cloudfront.net/x",
        "https://notstorage.googleapis.com.kiln.org/x",
        "https://storage.googleapis.com/",
    ] {
        let verdict = judge(url, &EmptyOracle);
        assert!(!verdict.spam.flagged, "{url}");
        assert_eq!(verdict.phishing.level, RiskLevel::None, "{url}");
    }
    let friends = SampleContacts {
        trusted: vec!["news@kilnshop.io".into()],
        ..SampleContacts::default()
    };
    let verdict = judge("https://storage.googleapis.com/a81bucket/x9f2", &friends);
    assert!(!verdict.spam.flagged && verdict.phishing.level == RiskLevel::None);

    // Signed or `?sig=` query parameters must never exempt `.html` or `.svg` pages in storage.
    for url in [
        "https://a81bucket.s3.us-east-1.amazonaws.com/login.html?X-Amz-Signature=ab",
        "https://storage.googleapis.com/a81bucket/login.html?sig=1",
        "https://a81bucket.storage.googleapis.com/harvester.svg",
    ] {
        let verdict = judge(url, &EmptyOracle);
        assert!(verdict.spam.flagged, "{url}");
        assert_eq!(
            verdict.spam.reasons[0].code,
            GuardReasonCode::LinkStoredPage,
            "{url}"
        );
    }
}

#[test]
fn rewritten_links_shorteners_and_empty_or_multiuser_senders_do_not_hide_deception() {
    // 1. Case-insensitive, double-encoded, padded, and conflicting rewritten links still reveal the destination.
    for href in [
        "https://www.google.com/url?q=HTTPS://198.51.100.7/login",
        "https://www.google.com/url?q=https%253A%252F%252F198.51.100.7%252Flogin",
        "https://www.google.com/url?a=https://apple.com&b=https://apple.com&c=https://apple.com&q=https://198.51.100.7/login",
        "https://www.google.com/url?q=https://198.51.100.7/login&ref=https://other.example",
        "https://urldefense.com/v2/url?u=https-3A__198.51.100.7_login&d=DwMFaQ",
    ] {
        let html = format!(r#"<a href="{href}">https://www.google.com/account</a>"#);
        let msg = GuardMessage {
            from: "Notice <notice@news.example>",
            raw_html: Some(&html),
            auth: proven(),
            ..GuardMessage::default()
        };
        assert!(
            reason(&msg, &EmptyOracle, GuardReasonCode::LinkIpAddress).is_some(),
            "{href}"
        );
        assert!(
            reason(&msg, &EmptyOracle, GuardReasonCode::LinkTextMismatch).is_some(),
            "{href}"
        );
    }

    // 2. Public shorteners and third-party login claims are never exempted as click counters.
    for html in [
        r#"<a href="https://tinyurl.com/steal">https://sso.nordicfreight.io/login</a>"#,
        r#"<a href="https://bit.ly/steal">https://potters-guild.org/talks/12</a>"#,
        r#"<a href="https://evil-track.org/1">https://sso.nordicfreight.io/login</a><a href="https://evil-track.org/2">https://w3.org/x</a>"#,
        r#"<a href="https://evil-track.org/1">https://paypal.com/disputes/case-91</a><a href="https://evil-track.org/2">https://w3.org/x</a>"#,
    ] {
        let msg = GuardMessage {
            from: "Promo <info@promo-sender.org>",
            raw_html: Some(html),
            auth: proven(),
            ..GuardMessage::default()
        };
        assert!(
            reason(&msg, &EmptyOracle, GuardReasonCode::LinkTextMismatch).is_some(),
            "{html}"
        );
    }

    // 3. Empty `From` address still triggers `PosesAsMailProvider`, `LinkCarriesReaderAddress`, and `BrandImpersonation`.
    let empty_from = GuardMessage {
        from: "corp.org Mail System <>",
        rcpt_to: Some("bob@corp.org"),
        subject: "Your mailbox is full",
        raw_html: Some(r#"<a href="https://steal.example/in#bob@corp.org">Upgrade</a>"#),
        ..GuardMessage::default()
    };
    assert!(
        reason(
            &empty_from,
            &EmptyOracle,
            GuardReasonCode::PosesAsMailProvider
        )
        .is_some()
    );
    assert!(
        reason(
            &empty_from,
            &EmptyOracle,
            GuardReasonCode::LinkCarriesReaderAddress
        )
        .is_some()
    );

    // 4. Arbitrary multi-user `@dmsg.net` accounts cannot pose as official dMsg or mailbox admins.
    let fake_dmsg = GuardMessage {
        from: "dMsg Security <mallory@dmsg.net>",
        rcpt_to: Some("bob@dmsg.net"),
        subject: "Security alert",
        text: "Your mailbox bob@dmsg.net is almost full. Verify at https://check-quota.org",
        auth: proven(),
        ..GuardMessage::default()
    };
    assert!(
        reason(
            &fake_dmsg,
            &EmptyOracle,
            GuardReasonCode::BrandImpersonation
        )
        .is_some()
    );
    assert!(
        reason(
            &fake_dmsg,
            &EmptyOracle,
            GuardReasonCode::PosesAsMailProvider
        )
        .is_some()
    );
}

#[test]
fn locked_archives_quishing_and_edge_reputation_catch_modern_evasion() {
    // 1. Password-protected archive from an unknown sender with password in prose -> High risk.
    let zip_att = [AttachmentMeta {
        filename: "invoice_dec.zip",
        content_type: "application/zip",
        size: 12_400,
        is_inline_cid: false,
        is_cloud_link: false,
    }];
    let locked_zip = GuardMessage {
        from: "Billing <billing@unknown-vendor.org>",
        subject: "Overdue invoice",
        text: "Please review the attached statement. The archive password is 4921.",
        attachments: &zip_att,
        auth: proven(),
        ..GuardMessage::default()
    };
    let v_zip = evaluate(&locked_zip, &EmptyOracle, None, None);
    assert_eq!(v_zip.phishing.level, RiskLevel::High);
    assert!(
        reason(
            &locked_zip,
            &EmptyOracle,
            GuardReasonCode::RiskyExecutableAttachment
        )
        .is_some()
    );
    // Without a password disclosure, an ordinary `.zip` from a proven sender stays unflagged.
    let ordinary_zip = GuardMessage {
        text: "Here are the exported build logs from our release run.",
        ..locked_zip
    };
    assert_eq!(
        evaluate(&ordinary_zip, &EmptyOracle, None, None)
            .phishing
            .level,
        RiskLevel::None
    );

    // 2. Inline QR-only 2FA/authenticator phishing ("quishing") -> High risk.
    let qr_img = [AttachmentMeta {
        filename: "qr.png",
        content_type: "image/png",
        size: 2048,
        is_inline_cid: true,
        is_cloud_link: false,
    }];
    let quish = GuardMessage {
        from: "HR Portal <hr@unknown-portal.org>",
        subject: "Renew your authenticator",
        raw_html: Some(r#"<p>Scan the code with your phone to keep access.</p><img src="cid:qr">"#),
        attachments: &qr_img,
        auth: proven(),
        ..GuardMessage::default()
    };
    let v_quish = evaluate(&quish, &EmptyOracle, None, None);
    assert_eq!(v_quish.phishing.level, RiskLevel::High);
    assert!(reason(&quish, &EmptyOracle, GuardReasonCode::HtmlPasswordForm).is_some());

    // 3. L3 `dmsg-mx` newly-registered domain (< 14 days) and URI-DNSBL revocations.
    let nrd_lure = GuardMessage {
        from: "Support <desk@fresh-tenant.org>",
        subject: "Urgent account verification",
        raw_html: Some(
            r#"<p>Verify your account now:</p><a href="https://fresh-tenant.org/auth">Sign in</a>"#,
        ),
        auth: TransportAuth {
            domain_age_days: Some(3),
            ..proven()
        },
        ..GuardMessage::default()
    };
    let v_nrd = evaluate(&nrd_lure, &EmptyOracle, None, None);
    assert_eq!(v_nrd.phishing.level, RiskLevel::High);
    assert!(!v_nrd.spam.protected_known_or_transactional);
    assert!(
        reason(
            &nrd_lure,
            &EmptyOracle,
            GuardReasonCode::NewlyRegisteredDomain
        )
        .is_some()
    );

    let uri_dbl = GuardMessage {
        from: "Offers <news@listed-sender.org>",
        subject: "Hello",
        raw_html: Some(r#"<p>See details</p><a href="https://listed-sender.org/p">Open</a>"#),
        auth: TransportAuth {
            mx_uri_dnsbl_hits: 1,
            ..proven()
        },
        ..GuardMessage::default()
    };
    let v_dbl = evaluate(&uri_dbl, &EmptyOracle, None, None);
    assert_eq!(v_dbl.phishing.level, RiskLevel::High);
    assert!(v_dbl.spam.flagged);
    assert!(!v_dbl.spam.protected_known_or_transactional);
    assert!(reason(&uri_dbl, &EmptyOracle, GuardReasonCode::MxBlocklistHit).is_some());
}
