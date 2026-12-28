use dmsg_mail_guard::{
    AttachmentMeta, CorrespondentOracle, EmptyOracle, GuardMessage, GuardReasonCode, MailGuard,
    MailGuardStateV1, MessageSource, RiskLevel, TransportAuth, derive_guard_salt,
    is_lookalike_domain,
};

struct SampleContacts {
    trusted: Vec<String>,
    sent: Vec<String>,
    domains: Vec<String>,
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
}

#[test]
fn double_extension_executable_and_standalone_html_attachments_are_flagged_while_inline_cid_svg_is_exempt()
 {
    let guard = MailGuard::new();

    // 1. Double-extension `.pdf.exe` attachment (which scored 0.16 ham in spamml v0.3!) -> High!
    let exe_att = [AttachmentMeta {
        filename: "Q4_schedule.pdf.exe",
        content_type: "application/octet-stream",
        size: 40_960,
        is_inline_cid: false,
        is_cloud_link: false,
    }];
    let v_exe = guard.evaluate(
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
    let v_html = guard.evaluate(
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
    let v_cid = guard.evaluate(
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
    let guard = MailGuard::new();

    let v_pw = guard.evaluate(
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

    let v_web3 = guard.evaluate(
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
    let guard = MailGuard::new();
    let contacts = SampleContacts {
        trusted: vec!["ap@acme-logistics.com".into()],
        sent: vec!["cfo@nordicfreight.io".into()],
        domains: vec!["acme-logistics.com".into(), "nordicfreight.io".into()],
    };

    // Attacker registers `acmelogistics-billing.com` or visual homograph `nordicfrelght.io` / `acrne-logistics.com` with valid DMARC!
    for spoof_from in [
        "Accounts Receivable <ap@acme-logistics-billing.com>",
        "CFO <cfo@nordicfrelght.io>",
        "Billing <ap@acrne-logistics.com>",
    ] {
        let verdict = guard.evaluate(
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
    let guard = MailGuard::new();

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
    let v_zh = guard.evaluate(&zh_invoice, &EmptyOracle, None, None);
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
    let v_saas = guard.evaluate(&saas_verify, &EmptyOracle, None, None);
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
    let v_lab = guard.evaluate(&lab_report, &EmptyOracle, None, None);
    assert_eq!(v_lab.phishing.level, RiskLevel::None);

    // A Cyrillic `а` inside a Latin brand word is still a homograph.
    let homograph = GuardMessage {
        from: "lab@partner.org",
        subject: "Notice",
        text: "Sign in to your pаypal wallet.",
        ..GuardMessage::default()
    };
    let v_homograph = guard.evaluate(&homograph, &EmptyOracle, None, None);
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
    let guard = MailGuard::new();
    let salt = derive_guard_salt(b"account-seed-1");
    let mut state = MailGuardStateV1::default();

    // Alias `bank-9k4x@dmsg.net` historically only received legitimate mail from `chase.com`.
    state.record_approved_alias_domain(&salt, "bank-9k4x@dmsg.net", "chase.com");
    state.record_approved_alias_domain(&salt, "bank-9k4x@dmsg.net", "chase.com");

    // Sudden credential lure from `PromoMailer.org` sent to `bank-9k4x@dmsg.net`!
    let verdict = guard.evaluate(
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
    let guard = MailGuard::new();
    let verdict = guard.evaluate(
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
    let guard = MailGuard::new();

    // Consumer freemail accounts claiming protected brands must trigger BrandImpersonation
    // even though icloud.com / outlook.com / qq.com are consumer products of those companies.
    for spoof in [
        "Microsoft Security <m365-alert@outlook.com>",
        "Apple Support <apple-verify@icloud.com>",
        "微信支付 <123456789@qq.com>",
    ] {
        let v = guard.evaluate(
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
        let v = guard.evaluate(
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
    let v_att = guard.evaluate(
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
