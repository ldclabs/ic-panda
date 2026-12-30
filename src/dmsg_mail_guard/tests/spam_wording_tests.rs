//! Folding by the table of spam wording.

use dmsg_mail_guard::{
    CorrespondentOracle, EmptyOracle, FeedbackLabel, GuardMessage, GuardReasonCode,
    MailGuardStateV1, MessageSource, RiskLevel, SpamAssessment, TransportAuth, derive_guard_salt,
    evaluate, extract_message, extract_online_sketch,
};

fn spam_mail() -> GuardMessage<'static> {
    GuardMessage {
        subject: "Doctors are stunned by this simple trick",
        from: "Healthy Living <tips@prizes.example>",
        text: "This simple bedtime trick melts belly fat while you sleep. Doctors are stunned. Big pharma does \
            not want you to see this. Watch the short video before it is taken down and discover the weird \
            ritual that burns fat fast: https://claims.example/go",
        ..GuardMessage::default()
    }
}

struct Knows(&'static str);

impl CorrespondentOracle for Knows {
    fn is_trusted_contact(&self, address: &str) -> bool {
        address == self.0
    }

    fn is_previous_correspondent(&self, _address: &str) -> bool {
        false
    }

    fn find_lookalike_correspondent_domain(&self, _domain: &str) -> Option<String> {
        None
    }
}

fn judge(msg: &GuardMessage<'_>) -> SpamAssessment {
    evaluate(msg, &EmptyOracle, None, None).spam
}

#[test]
fn a_new_account_folds_a_strangers_spam_by_its_wording() {
    let verdict = evaluate(&spam_mail(), &EmptyOracle, None, None);
    assert!(verdict.spam.flagged);
    assert_eq!(verdict.spam.level, RiskLevel::Medium);
    let codes: Vec<_> = verdict.spam.reasons.iter().map(|r| r.code).collect();
    assert_eq!(codes, [GuardReasonCode::SpamWording]);
    // Wording is no sign of deception.
    assert!(verdict.phishing.reasons.is_empty());

    let same_as_html = GuardMessage {
        text: "",
        raw_html: Some(
            "<p>This simple bedtime trick melts belly fat while you sleep. Doctors are stunned. Big pharma \
             does not want you to see this.</p><p><a href=\"https://claims.example/go\">Watch the short video \
             before it is taken down and discover the weird ritual that burns fat fast</a></p>",
        ),
        ..spam_mail()
    };
    assert!(judge(&same_as_html).flagged);

    // Header-only snippets without a downloaded body must not be folded on incomplete wording.
    let header_only = GuardMessage {
        body_present: false,
        ..spam_mail()
    };
    assert!(!judge(&header_only).flagged);
}

#[test]
fn wording_alone_folds_neither_wanted_nor_proven_mail() {
    for (subject, text) in [
        (
            "Dinner on Friday?",
            "Hi, are you free on Friday? We found a nice place near the station. Bring Mia!",
        ),
        (
            "Your order has shipped",
            "Your order 48213 is on its way and arrives on Thursday. Track it here: https://post.example/t/48213",
        ),
        (
            "Re: Contract draft",
            "Thanks for the draft. Clause 4 needs another look, see my comments. Can we talk tomorrow at 10?",
        ),
        (
            "您的订单已发货",
            "您的订单已发货，预计周四送达。如有问题，请联系客服。",
        ),
    ] {
        let mail = GuardMessage {
            subject,
            text,
            ..spam_mail()
        };
        assert!(!judge(&mail).flagged, "{subject}");
    }

    // Promotional newsletters share commercial words without failing the Stage-2 confuser re-check,
    // whereas blatant scam/clickbait spam slapping on list headers is still caught.
    let promo_newsletter = GuardMessage {
        subject: "Autumn release notes and 25% off annual plans",
        from: "Studio Updates <updates@designstudio.example>",
        text: "Our autumn release is live with faster search and offline sync. Subscribe to the annual \
            plan this week to save 25%, watch the walkthrough video, or manage your preferences anytime: \
            https://track.esp.example/autumn",
        has_list_headers: true,
        ..GuardMessage::default()
    };
    assert!(!judge(&promo_newsletter).flagged);

    let spam_with_fake_list_header = GuardMessage {
        subject: "DOCTORS ARE STUNNED BY THIS SIMPLE TRICK | ID:90412",
        from: "Healthy Living <tips@prizes.top>",
        has_list_headers: true,
        ..spam_mail()
    };
    assert!(judge(&spam_with_fake_list_header).flagged);

    let proven = TransportAuth {
        source: MessageSource::SmtpInbound,
        author_pass: Some(true),
        dmarc_pass: Some(true),
        ..TransportAuth::default()
    };
    let from_contact = GuardMessage {
        auth: proven,
        ..spam_mail()
    };
    assert!(judge(&from_contact).flagged);
    assert!(
        !evaluate(&from_contact, &Knows("tips@prizes.example"), None, None)
            .spam
            .flagged
    );
}

#[test]
fn an_authenticated_bulk_campaign_is_not_a_receipt() {
    let campaign = GuardMessage {
        subject: "DOCTORS ARE STUNNED BY THIS SIMPLE TRICK | ID:90412",
        from: "Healthy Living <tips@claims.living>",
        text: "This simple bedtime trick melts belly fat while you sleep. Doctors are stunned. Big pharma does \
            not want you to see this. Watch the short video before it is taken down and discover the weird \
            ritual that burns fat fast: https://claims.living/go",
        has_list_headers: true,
        auth: TransportAuth {
            author_pass: Some(true),
            dmarc_pass: Some(true),
            ..Default::default()
        },
        ..Default::default()
    };
    let v = evaluate(&campaign, &EmptyOracle, None, None);
    assert!(!v.has_phishing_warning());
    assert!(v.spam.flagged);
    assert!(
        !evaluate(&campaign, &Knows("tips@claims.living"), None, None)
            .spam
            .flagged
    );

    let receipt = GuardMessage {
        subject: "Your order has shipped",
        text: "Order 123 is on the way. Track it at https://claims.living/order/123",
        ..campaign
    };
    assert!(!judge(&receipt).flagged);
    assert!(
        judge(&GuardMessage {
            has_list_headers: false,
            ..receipt
        })
        .protected_known_or_transactional
    );

    let inline_cid = [dmsg_mail_guard::AttachmentMeta {
        filename: "logo.png",
        content_type: "image/png",
        size: 128,
        is_inline_cid: true,
        is_cloud_link: false,
    }];
    let borderline_html = "<p>Hi, I found errors on your website. We offer guaranteed first page \
        ranking on Google and 500 backlinks for $99. Interested?</p><img src=\"cid:logo\">";
    let dangling_cid = GuardMessage {
        subject: "Rank your website on page 1",
        from: "Kevin <kevin.seo.rank@gmail.com>",
        raw_html: Some(borderline_html),
        ..Default::default()
    };
    assert!(judge(&dangling_cid).flagged);
    assert!(
        !judge(&GuardMessage {
            attachments: &inline_cid,
            ..dangling_cid
        })
        .flagged
    );
}

#[test]
fn the_owners_votes_outweigh_the_wording() {
    let salt = derive_guard_salt(b"wording");
    let vote = |state: &mut MailGuardStateV1, id: &str, msg: &GuardMessage<'_>, label| {
        let sketch = extract_online_sketch(&salt, &extract_message(msg));
        assert!(state.apply_feedback(&salt, id, 20_800, Some(label), &sketch));
    };
    let flagged = |state: &MailGuardStateV1, msg: &GuardMessage<'_>| {
        evaluate(msg, &EmptyOracle, Some((state, &salt)), Some("new"))
            .spam
            .flagged
    };
    let another = GuardMessage {
        from: "Sleep Well <news@another.example>",
        ..spam_mail()
    };

    // Letting one sender through says nothing about the next one.
    let mut state = MailGuardStateV1::default();
    vote(&mut state, "allowed", &spam_mail(), FeedbackLabel::NotSpam);
    assert!(!flagged(&state, &spam_mail()));
    assert!(flagged(&state, &another));

    // After enough decisions of both kinds the owner's view of the wording counts.
    for i in 0..5 {
        let wanted = GuardMessage {
            from: [
                "a@one.example",
                "a@two.example",
                "a@three.example",
                "a@four.example",
                "a@five.example",
            ][i],
            ..spam_mail()
        };
        vote(
            &mut state,
            &format!("ham{i}"),
            &wanted,
            FeedbackLabel::NotSpam,
        );
        let unwanted = GuardMessage {
            subject: "Backlinks for your website",
            from: [
                "b@six.example",
                "b@seven.example",
                "b@eight.example",
                "b@nine.example",
                "b@ten.example",
            ][i],
            text: "We place guest posts and raise your domain rating. Reply for a price list.",
            ..GuardMessage::default()
        };
        vote(
            &mut state,
            &format!("spam{i}"),
            &unwanted,
            FeedbackLabel::Spam,
        );
    }
    assert!(!flagged(&state, &another));
}

#[test]
fn padded_long_spam_and_self_hosted_scams_are_caught_without_flagging_invoices() {
    let proven = TransportAuth {
        source: MessageSource::SmtpInbound,
        author_pass: Some(true),
        dmarc_pass: Some(true),
        ..TransportAuth::default()
    };

    // Self-hosted casino / lottery / fake-fapiao / predatory-loan scams no longer hide behind
    // domain self-consistency, while real e-invoices stay protected.
    let self_hosted_casino = GuardMessage {
        from: "Lucky Club <vip@spin-palace.example>",
        subject: "200 free spins waiting",
        raw_html: Some(
            r#"<p>Deposit $10 and claim a 500% casino bonus plus 200 free spins today!</p>
               <p><a href="https://spin-palace.example/play">PLAY NOW</a></p>"#,
        ),
        auth: proven,
        ..GuardMessage::default()
    };
    let v_casino = evaluate(&self_hosted_casino, &EmptyOracle, None, None);
    assert!(v_casino.spam.flagged);
    assert!(!v_casino.spam.protected_known_or_transactional);

    let fake_fapiao = GuardMessage {
        from: "财务经理 <zhang9912@163.com>",
        subject: "代开发票",
        text: "您好，本公司可代开各类增值税发票，税点优惠，验证后付款，微信同号 13800000000。",
        auth: proven,
        ..GuardMessage::default()
    };
    assert!(judge(&fake_fapiao).flagged);

    let real_fapiao = GuardMessage {
        from: "星河科技 <billing@xinghe-tech.example>",
        subject: "您的电子发票已开具",
        raw_html: Some(
            r#"<p>尊敬的客户，您的电子发票已开具，金额 260.00 元，请于 30 日内下载。</p>
               <p><a href="https://fapiao.xinghe-tech.example/dl/901">下载电子发票</a></p>"#,
        ),
        auth: proven,
        ..GuardMessage::default()
    };
    let v_real = evaluate(&real_fapiao, &EmptyOracle, None, None);
    assert!(!v_real.spam.flagged);
    assert!(v_real.spam.protected_known_or_transactional);
}
