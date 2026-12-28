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
