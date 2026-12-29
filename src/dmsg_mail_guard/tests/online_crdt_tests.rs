use dmsg_mail_guard::{
    EmptyOracle, FeedbackLabel, GuardMessage, MailGuard, MailGuardStateV1, derive_guard_salt,
    extract_message, extract_online_sketch,
};

#[test]
fn crdt_learner_converges_fast_and_supports_exact_reversible_undo() {
    let guard = MailGuard::new();
    let salt = derive_guard_salt(b"test-account-vrk");
    let mut state = MailGuardStateV1::default();

    let spam_sample = GuardMessage {
        from: "promo@growth-leads-agency.io",
        subject: "10x B2B leads guaranteed for your SaaS",
        text: "Hi founder, we generate 50 qualified B2B sales calls every month on performance basis. Book a call at https://growth-leads-agency.io/book",
        ..GuardMessage::default()
    };
    let extracted = extract_message(&spam_sample);
    let sketch = extract_online_sketch(&salt, &extracted);

    // Before feedback: cold-start does not falsely flag a plain cold outreach email.
    let v0 = guard.evaluate(
        &spam_sample,
        &EmptyOracle,
        Some((&state, &salt)),
        Some("m1"),
    );
    assert!(!v0.spam.flagged);

    // One explicit spam feedback on `m1` -> both `m1` and a brand-new similar email `m2` from same campaign are flagged!
    assert!(state.apply_feedback(&salt, "m1", 20_800, Some(FeedbackLabel::Spam), &sketch));
    assert_eq!(state.total_spam, 1);

    let similar_m2 = GuardMessage {
        from: "sales@growth-leads-agency.io",
        subject: "Guaranteed B2B sales calls this quarter",
        text: "We book qualified B2B leads on performance basis: https://growth-leads-agency.io/demo",
        ..GuardMessage::default()
    };
    let v_m2 = guard.evaluate(&similar_m2, &EmptyOracle, Some((&state, &salt)), Some("m2"));
    assert!(v_m2.spam.flagged);

    // User flips `m1` to `NotSpam` -> exact rollback of `total_spam` + increment of `total_ham`!
    assert!(state.apply_feedback(&salt, "m1", 20_800, Some(FeedbackLabel::NotSpam), &sketch));
    assert_eq!(state.total_spam, 0);
    assert_eq!(state.total_ham, 1);
    let v_m2_after_flip =
        guard.evaluate(&similar_m2, &EmptyOracle, Some((&state, &salt)), Some("m2"));
    assert!(!v_m2_after_flip.spam.flagged);

    // User clears feedback (`None`) -> state returns cleanly to zero counts!
    assert!(state.apply_feedback(&salt, "m1", 20_800, None, &sketch));
    assert_eq!(state.total_spam, 0);
    assert_eq!(state.total_ham, 0);
    assert!(state.features.is_empty());

    // Zero plaintext check on serialized JSON/state.
    let _ = state.apply_feedback(&salt, "m3", 20_800, Some(FeedbackLabel::Spam), &sketch);
    let serialized = serde_json::to_string(&state).unwrap();
    assert!(!serialized.contains("growth-leads-agency"));
    assert!(!serialized.contains("founder"));
}

#[test]
fn multi_device_crdt_merge_is_commutative_and_idempotent() {
    let salt = derive_guard_salt(b"multi-device-seed");
    let mut base = MailGuardStateV1::default();

    let msg_base = GuardMessage {
        from: "news@digest.example",
        subject: "Weekly engineering digest",
        text: "Rust compiler performance and systems architecture notes",
        ..GuardMessage::default()
    };
    let sk_base = extract_online_sketch(&salt, &extract_message(&msg_base));
    base.apply_feedback(&salt, "e0", 100, Some(FeedbackLabel::NotSpam), &sk_base);
    base.record_approved_alias_domain(&salt, "dev-7x8y@dmsg.net", "github.com");

    // Device A and Device B fork offline from `base`.
    let mut dev_a = base.clone();
    let mut dev_b = base.clone();

    let msg_a = GuardMessage {
        from: "spammer@casino-bonus.biz",
        subject: "Claim 500% crypto casino bonus",
        text: "Play slots and claim instant bonus tokens today",
        ..GuardMessage::default()
    };
    dev_a.apply_feedback(
        &salt,
        "ea",
        101,
        Some(FeedbackLabel::Spam),
        &extract_online_sketch(&salt, &extract_message(&msg_a)),
    );

    let msg_b = GuardMessage {
        from: "receipts@shop-local.cn",
        subject: "订单支付成功通知",
        text: "感谢您的购买，您的订单已发货",
        ..GuardMessage::default()
    };
    dev_b.apply_feedback(
        &salt,
        "eb",
        102,
        Some(FeedbackLabel::NotSpam),
        &extract_online_sketch(&salt, &extract_message(&msg_b)),
    );
    dev_b.record_approved_alias_domain(&salt, "shop-2k9m@dmsg.net", "shop-local.cn");

    // Commutativity: `A ⊔ B == B ⊔ A`
    let mut ab = dev_a.clone();
    ab.merge_crdt(&dev_b);

    let mut ba = dev_b.clone();
    ba.merge_crdt(&dev_a);

    assert_eq!(ab, ba);

    // Idempotency: `(A ⊔ B) ⊔ A == A ⊔ B` (no ancestor double-counting!)
    let mut aba = ab.clone();
    aba.merge_crdt(&dev_a);
    assert_eq!(aba, ab);
}

#[test]
fn concurrent_feedback_counts_each_message_once_and_respects_undo() {
    let salt = [5; 16];
    let sketch = extract_online_sketch(
        &salt,
        &extract_message(&GuardMessage {
            from: "weekly@vendor.org",
            text: "weekly digest subscription",
            ..Default::default()
        }),
    );
    let mut a = MailGuardStateV1::default();
    let mut b = a.clone();
    a.apply_feedback(&salt, "a", 1, Some(FeedbackLabel::Spam), &sketch);
    b.apply_feedback(&salt, "b", 1, Some(FeedbackLabel::Spam), &sketch);
    let stale = a.clone();
    a.merge_crdt(&b);
    assert_eq!(a.total_spam, 2);
    assert!(a.features.iter().all(|f| f.spam == 2));
    // A header-only view may not reproduce the original body features.
    a.apply_feedback(&salt, "a", 2, None, &Default::default());
    assert!(a.features.iter().all(|f| f.spam == 1));
    b.apply_feedback(&salt, "b", 2, None, &sketch);
    a.merge_crdt(&b);
    a.merge_crdt(&stale);
    assert_eq!(a.total_spam, 0);
    assert!(a.features.is_empty());
    let mut other = b.clone();
    other.merge_crdt(&a);
    assert_eq!(a, other);
}

#[test]
fn merging_an_old_replica_does_not_replay_votes_outside_the_ring() {
    let salt = [4; 16];
    let mut state = MailGuardStateV1::default();
    let sketch =
        dmsg_mail_guard::build_sketch_features(&salt, "sales@vendor.org", "vendor.org", &[], &[]);
    state.apply_feedback(&salt, "first", 1, Some(FeedbackLabel::Spam), &sketch);
    let old = state.clone();
    for i in 0..256 {
        state.apply_feedback(&salt, &i.to_string(), 2, Some(FeedbackLabel::Spam), &sketch);
    }
    let mut merged = state.clone();
    merged.merge_crdt(&old);
    assert_eq!(merged, state);

    // Even after > 800 events (overflowing both `recent_feedback` and `archived_tags`),
    // merging an ancient stale replica never double-counts its rolled-off votes.
    for i in 256..850 {
        state.apply_feedback(
            &salt,
            &i.to_string(),
            3,
            Some(FeedbackLabel::Allowed),
            &sketch,
        );
    }
    let mut merged_ancient = state.clone();
    merged_ancient.merge_crdt(&old);
    assert_eq!(merged_ancient, state);
}

#[test]
fn offline_low_seq_votes_and_explicit_overrides_survive_high_volume_screener_merge() {
    let salt = derive_guard_salt(b"offline-branch-floor-regression");
    let mut base = MailGuardStateV1::default();
    let base_sketch =
        dmsg_mail_guard::build_sketch_features(&salt, "init@base.org", "base.org", &[], &[]);
    for i in 0..10 {
        base.apply_feedback(
            &salt,
            &format!("base-{i}"),
            100,
            Some(FeedbackLabel::Allowed),
            &base_sketch,
        );
    }

    // Device A and Device B diverge from `base` (`next_seq == 11`).
    let mut dev_a = base.clone();
    let mut dev_b = base.clone();

    // Device A processes 270 Screener `allow` decisions (`seq 11..=280`), overflowing the 256-entry ring.
    let screener_sketch =
        dmsg_mail_guard::build_sketch_features(&salt, "news@list.org", "list.org", &[], &[]);
    for i in 0..270 {
        dev_a.apply_feedback(
            &salt,
            &format!("dev-a-screener-{i}"),
            101,
            Some(FeedbackLabel::Allowed),
            &screener_sketch,
        );
    }

    // Offline Device B records 2 explicit Spam votes and 2 explicit NotSpam overrides (`seq 11..=14`).
    let spam_sketch =
        dmsg_mail_guard::build_sketch_features(&salt, "bad@spammer.biz", "spammer.biz", &[], &[]);
    let vip_sketch =
        dmsg_mail_guard::build_sketch_features(&salt, "vip@partner.org", "partner.org", &[], &[]);
    for i in 0..2 {
        dev_b.apply_feedback(
            &salt,
            &format!("dev-b-spam-{i}"),
            101,
            Some(FeedbackLabel::Spam),
            &spam_sketch,
        );
        dev_b.apply_feedback(
            &salt,
            &format!("dev-b-not-spam-{i}"),
            101,
            Some(FeedbackLabel::NotSpam),
            &vip_sketch,
        );
    }

    let mut ab = dev_a.clone();
    ab.merge_crdt(&dev_b);

    let mut ba = dev_b.clone();
    ba.merge_crdt(&dev_a);

    // Commutative & idempotent across ring overflow!
    assert_eq!(ab, ba);
    let mut aba = ab.clone();
    aba.merge_crdt(&dev_a);
    assert_eq!(aba, ab);
    let mut abb = ab.clone();
    abb.merge_crdt(&dev_b);
    assert_eq!(abb, ab);

    // None of Device B's offline low-seq votes were dropped, and base's 10 votes were counted once!
    assert_eq!(ab.total_spam, 2);
    assert_eq!(ab.total_ham, 10 + 270 + 2);
    for i in 0..2 {
        assert_eq!(
            ab.user_verdict(&salt, &format!("dev-b-spam-{i}")),
            Some(FeedbackLabel::Spam)
        );
        assert_eq!(
            ab.user_verdict(&salt, &format!("dev-b-not-spam-{i}")),
            Some(FeedbackLabel::NotSpam)
        );
    }
}

#[test]
fn authenticated_receipt_is_not_folded_for_shared_words_alone() {
    let salt = [2; 16];
    let mut state = MailGuardStateV1::default();
    let msg = GuardMessage {
        from: "offers@marketing.example",
        text: "Your account verification code expires within ten minutes",
        ..Default::default()
    };
    let sketch = extract_online_sketch(&salt, &extract_message(&msg));
    state.apply_feedback(&salt, "first", 1, Some(FeedbackLabel::Spam), &sketch);
    let receipt = GuardMessage {
        from: "billing@merchant.org",
        auth: dmsg_mail_guard::TransportAuth {
            author_pass: Some(true),
            dmarc_pass: Some(true),
            ..Default::default()
        },
        ..msg
    };
    let guard = MailGuard::new();
    let verdict = guard.evaluate(
        &receipt,
        &EmptyOracle,
        Some((&state, &salt)),
        Some("receipt"),
    );
    assert!(!verdict.spam.flagged);
    assert!(verdict.spam.protected_known_or_transactional);
    let sketch = extract_online_sketch(&salt, &extract_message(&receipt));
    state.apply_feedback(&salt, "receipt", 2, Some(FeedbackLabel::Spam), &sketch);
    let next = guard.evaluate(&receipt, &EmptyOracle, Some((&state, &salt)), Some("next"));
    assert!(next.spam.flagged);
}

#[test]
fn class_imbalance_never_inverts_ham_or_spam_predictions() {
    let guard = MailGuard::new();
    let salt = derive_guard_salt(b"imbalance-seed");

    // 1. Heavy ham skew (`total_ham = 20, total_spam = 1`): ham-only tokens must NEVER flag as spam!
    let mut ham_heavy = MailGuardStateV1::default();
    for i in 0..20 {
        let from = format!("colleague{i}@partner{i}.example");
        let text = format!("Quarterly engineering roadmap review notes milestone{i}");
        let msg = GuardMessage {
            from: &from,
            subject: "Weekly engineering sync",
            text: &text,
            ..GuardMessage::default()
        };
        let sk = extract_online_sketch(&salt, &extract_message(&msg));
        ham_heavy.apply_feedback(
            &salt,
            &format!("ham-{i}"),
            20_800,
            Some(FeedbackLabel::NotSpam),
            &sk,
        );
    }
    let one_spam = GuardMessage {
        from: "junk@casino-deals.biz",
        subject: "Win free jackpot spins now",
        text: "Claim unlimited slot tokens today",
        ..GuardMessage::default()
    };
    ham_heavy.apply_feedback(
        &salt,
        "spam-0",
        20_800,
        Some(FeedbackLabel::Spam),
        &extract_online_sketch(&salt, &extract_message(&one_spam)),
    );

    let fresh_legit = GuardMessage {
        from: "newpeer@freshcompany.example",
        subject: "Engineering sync follow-up",
        text: "Sharing the quarterly roadmap review notes from today.",
        ..GuardMessage::default()
    };
    let v_legit = guard.evaluate(
        &fresh_legit,
        &EmptyOracle,
        Some((&ham_heavy, &salt)),
        Some("fresh-1"),
    );
    assert!(
        !v_legit.spam.flagged,
        "ham-only tokens must not be flagged under ham-heavy imbalance: {v_legit:?}"
    );
    assert!(v_legit.spam.probability_bps < 5_000);

    // 2. Heavy spam skew (`total_spam = 10, total_ham = 0`): a blocked spammer must STILL be flagged!
    let mut spam_heavy = MailGuardStateV1::default();
    for i in 0..10 {
        let from = format!("promo@spammer{i}.biz");
        let text = format!("Exclusive bulk offer campaign{i} buy today");
        let msg = GuardMessage {
            from: &from,
            subject: "Special promo",
            text: &text,
            ..GuardMessage::default()
        };
        let sk = extract_online_sketch(&salt, &extract_message(&msg));
        spam_heavy.apply_feedback(
            &salt,
            &format!("sp-{i}"),
            20_800,
            Some(FeedbackLabel::Spam),
            &sk,
        );
    }
    let repeat_spammer = GuardMessage {
        from: "promo@spammer3.biz",
        subject: "Completely different subject",
        text: "Checking in again with another pitch",
        ..GuardMessage::default()
    };
    let v_repeat = guard.evaluate(
        &repeat_spammer,
        &EmptyOracle,
        Some((&spam_heavy, &salt)),
        Some("sp-repeat"),
    );
    assert!(
        v_repeat.spam.flagged,
        "blocked spammer must still be flagged when total_spam >> total_ham: {v_repeat:?}"
    );
}

fn learn(
    state: &mut MailGuardStateV1,
    salt: &[u8; 16],
    id: &str,
    label: FeedbackLabel,
    msg: &GuardMessage<'_>,
) {
    let sketch = extract_online_sketch(salt, &extract_message(msg));
    assert!(state.apply_feedback(salt, id, 1, Some(label), &sketch));
}

#[test]
fn one_spam_vote_says_nothing_about_other_strangers() {
    let salt = [7; 16];
    let mut state = MailGuardStateV1::default();
    let mail = |from, text| GuardMessage {
        from,
        text,
        ..GuardMessage::default()
    };
    let spam = mail(
        "promo123@gmail.com",
        "Hello, please claim your prize today. Best regards",
    );
    learn(&mut state, &salt, "m1", FeedbackLabel::Spam, &spam);
    let flagged = |msg: &GuardMessage<'_>| {
        MailGuard::new()
            .evaluate(msg, &EmptyOracle, Some((&state, &salt)), None)
            .spam
            .flagged
    };
    assert!(flagged(&mail("promo123@gmail.com", "One more prize")));
    // Another user of the same mail service, and a stranger with the same everyday words.
    assert!(!flagged(&mail(
        "alice@gmail.com",
        "Are we still on for noon?"
    )));
    assert!(!flagged(&mail(
        "carol@partner.org",
        "Hello, please find the quote you asked for. Best regards, Carol",
    )));
}

#[test]
fn content_alone_flags_a_stranger_once_enough_votes_agree() {
    let salt = [8; 16];
    let mut state = MailGuardStateV1::default();
    let casino = "Play slots and claim your casino bonus tokens now";
    for n in 0..5 {
        let from = format!("offer@casino-{n}.biz");
        let spam = GuardMessage {
            from: &from,
            text: casino,
            ..GuardMessage::default()
        };
        learn(
            &mut state,
            &salt,
            &format!("s{n}"),
            FeedbackLabel::Spam,
            &spam,
        );
        let from = format!("team@studio-{n}.org");
        let ham = GuardMessage {
            from: &from,
            text: "Here are the notes from the design review, see you now and then",
            ..GuardMessage::default()
        };
        learn(
            &mut state,
            &salt,
            &format!("h{n}"),
            FeedbackLabel::Allowed,
            &ham,
        );
    }
    let flagged = |text| {
        MailGuard::new()
            .evaluate(
                &GuardMessage {
                    from: "hello@unseen.biz",
                    text,
                    ..GuardMessage::default()
                },
                &EmptyOracle,
                Some((&state, &salt)),
                None,
            )
            .spam
            .flagged
    };
    assert!(flagged("Claim the casino bonus and play slots"));
    assert!(!flagged("The notes from our review are ready"));
}
