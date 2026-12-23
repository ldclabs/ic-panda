use super::{
    policy::{Context, Decision, evaluate, expires_at, retry_at},
    *,
};
use serde_json::json;

fn enabled_settings() -> Settings {
    Settings {
        enabled: true,
        ..Settings::default()
    }
}

fn enabled_runtime() -> Runtime {
    let mut runtime = Runtime::default();
    runtime.settings.enabled = true;
    runtime
}

fn bg_context(now: u64) -> Context {
    Context {
        now,
        allowed: true,
        foreground: false,
        active_account: None,
        active_target: None,
        quiet_until: None,
        can_update: false,
        remote_owner: false,
        withheld: Vec::new(),
        unlocked_account: None,
    }
}

#[test]
fn notifications_v2_policy_matches_shared_vectors() {
    let raw = include_str!("../../../../tests/vectors/client/notifications-v2.json");
    let doc: serde_json::Value = serde_json::from_str(raw).unwrap();
    assert_eq!(doc["version"], 2);
    let base = &doc["base"];
    let base_account = base["account"].as_str().unwrap();
    let base_target: Target = serde_json::from_value(base["target"].clone()).unwrap();
    let base_version: u64 = base["version"].as_str().unwrap().parse().unwrap();
    let base_unread = base["unread"].as_u64();
    let base_first = base["first_at"].as_u64().unwrap();
    let base_now = base["now"].as_u64().unwrap();

    for case in doc["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let mut item = Item::new(
            base_account.into(),
            base_target.clone(),
            base_version,
            base_first,
        );
        item.unread = base_unread;
        if let Some(patch) = case.get("item").and_then(|v| v.as_object()) {
            let mut value = serde_json::to_value(&item).unwrap();
            for (k, v) in patch {
                value[k] = v.clone();
            }
            item = serde_json::from_value(value).unwrap();
        }
        let mut settings = enabled_settings();
        if let Some(enabled) = case.get("enabled").and_then(|v| v.as_bool()) {
            settings.enabled = enabled;
        }
        if let Some(sound) = case.get("sound").and_then(|v| v.as_bool()) {
            settings.categories.get_mut(&item.category()).unwrap().sound = sound;
        }
        let mut runtime = enabled_runtime();
        if let Some(patch) = case.get("runtime").and_then(|v| v.as_object()) {
            let mut value = serde_json::to_value(&runtime).unwrap();
            for (k, v) in patch {
                value[k] = v.clone();
            }
            runtime = serde_json::from_value(value).unwrap();
        }
        let mut ctx = bg_context(base_now);
        if let Some(patch) = case.get("context").and_then(|v| v.as_object()) {
            let mut value = serde_json::to_value(&ctx).unwrap();
            for (k, v) in patch {
                value[k] = v.clone();
            }
            ctx = serde_json::from_value(value).unwrap();
        }
        let expected: Decision = serde_json::from_value(case["expected"].clone()).unwrap();
        assert_eq!(
            evaluate(&item, &settings, &runtime, &ctx),
            expected,
            "{name}"
        );
    }

    for entry in doc["identities"].as_array().unwrap() {
        let account = entry["account"].as_str().unwrap();
        let target: Target = serde_json::from_value(entry["target"].clone()).unwrap();
        assert_eq!(item_id(account, &target), entry["id"].as_str().unwrap());
    }

    for entry in doc["actionable"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        let target: Target = serde_json::from_value(entry["target"].clone()).unwrap();
        let mut item = Item::new(base_account.into(), target, 1, 0);
        item.open = entry["open"].as_bool().unwrap();
        item.deadline = entry["deadline"].as_u64();
        let now = entry["now"].as_u64().unwrap();
        assert_eq!(
            item.is_actionable(now),
            entry["expected"].as_bool().unwrap(),
            "{name}"
        );
    }

    for entry in doc["lifetimes"].as_array().unwrap() {
        let category: Category = serde_json::from_value(entry["category"].clone()).unwrap();
        let now = entry["now"].as_u64().unwrap();
        let deadline = entry["deadline"].as_u64();
        assert_eq!(
            expires_at(category, now, deadline),
            entry["expires"].as_u64().unwrap()
        );
    }
}

#[tokio::test]
async fn email_sync_keeps_a_full_pages_arrival_until_the_empty_tail_confirms_the_feed() {
    let dir = crate::testing::TempDir::new();
    let mut c = crate::testing::unlocked(&dir.0, false, None);
    let account = c.account().unwrap().id.to_string();
    let mut baseline = Item::new(account.clone(), Target::Email(None), 0, 1);
    baseline.sync_seq = 8;
    upsert(&c.workspace.store, baseline.clone()).unwrap();
    c.workspace
        .store
        .set_meta(
            EMAIL_FEED,
            &EmailFeed {
                seq: 8,
                pending: true,
            },
        )
        .unwrap();
    c.workspace
        .store
        .set_meta(crate::email::EMAIL_CURSOR_KEY, &0u64)
        .unwrap();
    let rows = (1..=100).map(|cursor| json!({
        "cursor":cursor,"value":{"email_id":format!("{cursor:064x}"),"source":"dmsg_internal","stored_at":1}
    })).collect::<Vec<_>>();
    let mut requests = Vec::new();
    for (stream, after, next, entries) in [
        ("emails", 0, 100, rows),
        ("emails", 100, 100, vec![]),
        ("emails-index", 0, 0, vec![]),
        ("emails-sent", 0, 0, vec![]),
    ] {
        requests.push((
            "GET",
            format!("/v1/inboxes/{account}/{stream}?after={after}&limit=100"),
            Some(json!({"ok":true,"data":{"entries":entries,"next_cursor":next}})),
        ));
    }
    requests.insert(
        1,
        (
            "GET",
            format!("/v1/inboxes/{account}/emails?after=100&limit=100"),
            Some(json!({"ok":false,"error":{"code":"UNAVAILABLE"}})),
        ),
    );
    let server = crate::testing::scripted_relay(&mut c, requests).await;
    assert!(crate::testing::sync_mail(&c.hold()).await.is_err());
    let retry = crate::testing::sync_mail(&c.hold()).await.unwrap();
    assert_eq!(retry["synced_incoming"], 0);
    assert_eq!(retry["changed"], true);
    let item = c
        .workspace
        .store
        .notification_item(&baseline.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        (item.version, item.sync_seq, item.unread, item.notified),
        (100, 8, Some(100), 0)
    );
    assert!(c.pending_email_update().unwrap().is_none());
    server.await.unwrap();
}

#[tokio::test]
async fn email_sync_empty_echo_clears_pending_without_reporting_changed() {
    let dir = crate::testing::TempDir::new();
    let mut c = crate::testing::unlocked(&dir.0, false, None);
    let account = c.account().unwrap().id.to_string();
    let mut item = Item::new(account.clone(), Target::Email(None), 5, 1);
    item.sync_seq = 6;
    item.unread = Some(2);
    item.notified = 5;
    item.quiet = true;
    upsert(&c.workspace.store, item).unwrap();
    c.workspace
        .store
        .set_meta(crate::email::EMAIL_CURSOR_KEY, &5u64)
        .unwrap();
    c.workspace
        .store
        .set_meta(crate::email::EMAIL_UNREAD_KEY, &2u64)
        .unwrap();
    c.workspace
        .store
        .set_meta(crate::inbox::UNREAD, &0u64)
        .unwrap();
    c.workspace
        .store
        .set_meta(
            EMAIL_FEED,
            &EmailFeed {
                seq: 6,
                pending: true,
            },
        )
        .unwrap();
    let requests = [("emails", 5), ("emails-index", 0), ("emails-sent", 0)]
        .into_iter()
        .map(|(stream, after)| {
            (
                "GET",
                format!("/v1/inboxes/{account}/{stream}?after={after}&limit=100"),
                Some(json!({"ok":true,"data":{"entries":[],"next_cursor":after}})),
            )
        })
        .collect();
    let server = crate::testing::scripted_relay(&mut c, requests).await;
    let report = crate::testing::sync_mail(&c.hold()).await.unwrap();
    assert_eq!(report["changed"], false);
    assert!(c.pending_email_update().unwrap().is_none());
    server.await.unwrap();
}

#[test]
fn notifications_action_center_lists_only_actionable_items_in_priority_order() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    let account = "00000000000000000000";
    let now = 10_000_u64;

    let mut channel = Item::new(account.into(), Target::Channel("11".repeat(32)), 5, now);
    channel.unread = Some(3);
    upsert(&store, channel).unwrap();

    let mut email = Item::new(account.into(), Target::Email(None), 2, now);
    email.unread = Some(4);
    upsert(&store, email).unwrap();

    let mut plan_far = Item::new(account.into(), Target::Plan("22".repeat(32)), 1, now);
    plan_far.deadline = Some(now + PLAN_ACTIONABLE_MS + 1);
    upsert(&store, plan_far).unwrap();

    let mut plan_soon = Item::new(account.into(), Target::Plan("33".repeat(32)), 1, now);
    plan_soon.deadline = Some(now + PLAN_ACTIONABLE_MS);
    upsert(&store, plan_soon.clone()).unwrap();

    let mut approval = Item::new(account.into(), Target::Approval("44".repeat(32)), 1, now);
    approval.deadline = Some(now + 60_000);
    upsert(&store, approval.clone()).unwrap();

    let recovery = Item::new(account.into(), Target::Recovery("55".repeat(32)), 1, now);
    upsert(&store, recovery.clone()).unwrap();

    let page = list(&store, 0, 50, now).unwrap();
    let ids: Vec<_> = page.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            recovery.id.as_str(),
            approval.id.as_str(),
            plan_soon.id.as_str()
        ]
    );

    let totals = counts(&store.notification_items().unwrap(), now);
    assert_eq!(totals.actionable, 3);
    assert_eq!(totals.unread, 7);
    assert!(!totals.unverified);

    // At T+1ms the far plan crosses the 24h boundary without any DB rewrite.
    assert_eq!(
        counts(&store.notification_items().unwrap(), now + 1).actionable,
        4
    );
}

#[test]
fn notifications_active_target_suppresses_without_advancing_notified() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    let account = "00000000000000000000";
    let target = Target::Channel("aa".repeat(32));
    configure(&store, 0, enabled_settings()).unwrap();

    let mut item = Item::new(account.into(), target.clone(), 10, 1_000);
    item.unread = Some(2);
    upsert(&store, item.clone()).unwrap();

    let mut runtime = enabled_runtime();
    let fg_same = Context {
        now: 5_000,
        allowed: true,
        foreground: true,
        active_account: Some(account.into()),
        active_target: Some(target),
        ..Default::default()
    };
    let batch = next(&store, &mut runtime, &fg_same, |_| Ok(())).unwrap();
    assert!(batch.plans.is_empty());
    assert_eq!(
        store.notification_item(&item.id).unwrap().unwrap().notified,
        0
    );

    // Switching to background while messages are still unread triggers the alert once.
    let batch = next(&store, &mut runtime, &bg_context(5_000), |_| Ok(())).unwrap();
    assert_eq!(batch.plans.len(), 1);
    assert_eq!(
        store.notification_item(&item.id).unwrap().unwrap().notified,
        10
    );
}

#[test]
fn notifications_email_mark_unread_and_screener_allow_never_realert_and_ignore_stale_sync_seq() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    let account = "00000000000000000000";
    let email_id = "ab".repeat(32);
    configure(&store, 0, enabled_settings()).unwrap();
    let mut runtime = enabled_runtime();

    // Screener allow baseline (no direct arrival): counts as unread without alerting.
    let mut allowed = Item::new(account.into(), Target::Email(None), 1, 1_000);
    allowed.sync_seq = 2;
    allowed.unread = Some(1);
    allowed.notified = 1;
    allowed.quiet = true;
    upsert(&store, allowed.clone()).unwrap();
    assert_eq!(
        counts(&store.notification_items().unwrap(), 5_000).unread,
        1
    );
    assert!(
        next(&store, &mut runtime, &bg_context(5_000), |_| Ok(()))
            .unwrap()
            .plans
            .is_empty()
    );

    // Direct inbox arrival bumps version -> alerts with single-email hint_id route.
    let mut arrival = Item::new(account.into(), Target::Email(None), 5, 6_000);
    arrival.sync_seq = 5;
    arrival.unread = Some(1);
    arrival.hint_id = Some(email_id.clone());
    upsert(&store, arrival).unwrap();
    let batch = next(&store, &mut runtime, &bg_context(10_000), |_| Ok(())).unwrap();
    assert_eq!(batch.plans.len(), 1);
    assert_eq!(batch.plans[0].target, Target::Email(Some(email_id)));

    // Read -> open=false, delivery removed.
    let mut read = Item::new(account.into(), Target::Email(None), 5, 11_000);
    read.sync_seq = 6;
    read.unread = Some(0);
    read.open = false;
    upsert(&store, read.clone()).unwrap();
    let removed = next(&store, &mut runtime, &bg_context(11_000), |_| Ok(())).unwrap();
    assert_eq!(removed.remove.len(), 1);
    assert_eq!(
        counts(&store.notification_items().unwrap(), 11_000).unread,
        0
    );

    // Mark unread again -> badge restores to 1 without re-alerting.
    let mut unread = Item::new(account.into(), Target::Email(None), 5, 12_000);
    unread.sync_seq = 7;
    unread.unread = Some(1);
    unread.open = true;
    upsert(&store, unread).unwrap();
    assert_eq!(
        counts(&store.notification_items().unwrap(), 12_000).unread,
        1
    );
    assert!(
        next(&store, &mut runtime, &bg_context(80_000), |_| Ok(()))
            .unwrap()
            .plans
            .is_empty()
    );

    // Stale sync_seq cannot overwrite the newer unread state.
    assert!(!upsert(&store, read).unwrap());
    assert_eq!(
        counts(&store.notification_items().unwrap(), 80_000).unread,
        1
    );
}

#[test]
fn notifications_v1_storage_and_runtime_migrate_in_place_without_replay() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    let account = "00000000000000000000";
    let target = Target::Channel("cc".repeat(32));
    let id = item_id(account, &target);

    // Seed raw v1 CBOR row containing deprecated fields.
    let legacy_row = json!({
        "id": id,
        "account": account,
        "target": { "kind": "channel", "id": "cc".repeat(32) },
        "group": id,
        "version": "12",
        "open": true,
        "actionable": false,
        "unread": 2,
        "unverified": false,
        "first_at": 1000,
        "updated_at": 2000,
        "deadline": null,
        "observed": "12",
        "read_version": "12",
        "notified": "12",
        "stage": 1,
        "attempted_at": 1500,
        "pending_since": 1000,
        "snoozed_until": null,
        "muted": false,
        "muted_until": null,
        "quiet": false
    });
    rusqlite::Connection::open(dir.path("workspace.sqlite"))
        .unwrap()
        .execute(
            "INSERT INTO notification_items (key, open, updated_at, deadline, value) VALUES (?1, 1, 2000, NULL, ?2)",
            rusqlite::params![id, crate::codec::canonical(&legacy_row)],
        )
        .unwrap();
    store
        .set_meta(
            "notification:settings",
            &json!({
                "revision": 3,
                "enabled": true,
                "merge_devices": false,
                "categories": {
                    "security": { "enabled": true, "sound": true },
                    "action": { "enabled": true, "sound": false },
                    "message": { "enabled": true, "sound": false },
                    "service": { "enabled": true, "sound": false }
                },
                "agent_mail": {},
                "remote_revision": 3
            }),
        )
        .unwrap();
    store
        .set_meta(&format!("notification:remote-observed:{id}"), &12u64)
        .unwrap();
    store
        .set_meta(&format!("notification:observed-ack:{id}"), &12u64)
        .unwrap();
    store.set_meta("notification:cleared_at", &2000u64).unwrap();
    store.set_meta("notification:cursor", &99u64).unwrap();

    store.migrate_notifications_v2().unwrap();
    let migrated = store.notification_item(&id).unwrap().unwrap();
    assert_eq!(migrated.notified, 12);
    assert_eq!(migrated.stage, 1);
    assert_eq!(migrated.unread, Some(2));
    // Old local read_version no longer hides real business unread counts.
    assert_eq!(counts(&[migrated], 5_000).unread, 2);
    assert_eq!(settings(&store).unwrap().revision, 3);
    assert_eq!(store.meta::<u64>("notification:cursor").unwrap(), Some(0));
    assert!(
        store
            .meta::<u64>("notification:cleared_at")
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .meta::<u64>(&format!("notification:remote-observed:{id}"))
            .unwrap()
            .is_none()
    );

    // v1 runtime JSON migrates in place without creating `.corrupt`.
    let runtime_path = dir.path("notification-runtime.json");
    let mut v1 = enabled_runtime();
    v1.version = 1;
    v1.save(&runtime_path).unwrap();
    let loaded = Runtime::load(&runtime_path, 5_000).unwrap();
    assert_eq!(loaded.version, VERSION);
    assert!(loaded.settings.enabled);
    assert!(!runtime_path.with_extension("corrupt").exists());
}

#[test]
fn notifications_legacy_inbox_items_are_not_double_counted_with_email_summary() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    let account = "00000000000000000000";

    let mut legacy = Item::new(
        account.into(),
        Target::Inbox(Some("11".repeat(32))),
        1,
        1_000,
    );
    legacy.unread = Some(1);
    upsert(&store, legacy).unwrap();
    assert_eq!(
        counts(&store.notification_items().unwrap(), 2_000).unread,
        1
    );

    let mut email = Item::new(account.into(), Target::Email(None), 1, 1_000);
    email.unread = Some(3); // already includes legacy unread letter
    upsert(&store, email).unwrap();

    let totals = counts(&store.notification_items().unwrap(), 2_000);
    assert_eq!(totals.unread, 3);
    assert_eq!(totals.actionable, 0);
}

#[test]
fn notifications_snooze_recovery_phases_and_retry_bounds() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    let account = "00000000000000000000";
    configure(&store, 0, enabled_settings()).unwrap();
    let mut runtime = enabled_runtime();

    let mut recovery = Item::new(account.into(), Target::Recovery("dd".repeat(32)), 1, 1_000);
    recovery.deadline = Some(2 * 86_400_000);
    upsert(&store, recovery.clone()).unwrap();

    // Reject snooze past business deadline.
    assert!(snooze(&store, &recovery.id, 1, Some(2 * 86_400_000), 1_000).is_err());
    snooze(&store, &recovery.id, 1, Some(900_000), 1_000).unwrap();
    assert!(
        next(&store, &mut runtime, &bg_context(899_999), |_| Ok(()))
            .unwrap()
            .plans
            .is_empty()
    );

    // Snooze stays actionable in the Action Center and fires at deadline.
    assert_eq!(
        counts(&store.notification_items().unwrap(), 500_000).actionable,
        1
    );
    let fired = next(&store, &mut runtime, &bg_context(900_000), |_| Ok(())).unwrap();
    assert_eq!(fired.plans.len(), 1);
    assert_eq!(fired.plans[0].category, Category::Security);
    result(
        &store,
        &fired.plans[0].system_id,
        &fired.plans[0].delivery_id,
        DeliveryResult::Shown,
        900_000,
    )
    .unwrap();

    // 24h and 1h security phases still fire even after opening recovery view earlier.
    let stage2 = next(&store, &mut runtime, &bg_context(86_400_000), |_| Ok(())).unwrap();
    assert_eq!(stage2.plans.len(), 1);
    assert_eq!(stage2.plans[0].covered[0].stage, 2);
    result(
        &store,
        &stage2.plans[0].system_id,
        &stage2.plans[0].delivery_id,
        DeliveryResult::Shown,
        86_400_000,
    )
    .unwrap();

    let stage3 = next(
        &store,
        &mut runtime,
        &bg_context(2 * 86_400_000 - 3_600_000),
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(stage3.plans.len(), 1);
    assert_eq!(stage3.plans[0].covered[0].stage, 3);

    // Retry bounds.
    assert_eq!(retry_at(1, 0, 100_000), Some(5_000));
    assert_eq!(retry_at(12, 0, 100_000_000), None);
    assert_eq!(retry_at(1, 96_000, 100_000), None);
}

#[test]
fn notifications_health_waits_fifteen_minutes_for_transient_network_errors() {
    let dir = crate::testing::TempDir::new();
    let client = crate::testing::unlocked(&dir.0, false, None);
    assert_eq!(client.notification_health(1_000).unwrap(), None);

    // Seed a pending local record and transient failure.
    client
        .write("note", "ee".repeat(32), None, false, b"draft", None)
        .unwrap();
    client
        .workspace
        .store
        .set_meta(
            "last-sync",
            &json!({"at": 1_000, "error": "NETWORK_UNAVAILABLE", "pushed": 0, "pulled": 0}),
        )
        .unwrap();
    assert_eq!(client.notification_health(1_000).unwrap(), Some(901_000));
    assert_eq!(
        counts(
            &client.workspace.store.notification_items().unwrap(),
            900_999
        )
        .actionable,
        0
    );
    client.notification_health(901_000).unwrap();
    assert_eq!(
        counts(
            &client.workspace.store.notification_items().unwrap(),
            901_000
        )
        .actionable,
        1
    );

    // Recovery ends the episode.
    client
        .workspace
        .store
        .set_meta(
            "last-sync",
            &json!({"at": 902_000, "error": null, "pushed": 1, "pulled": 0}),
        )
        .unwrap();
    client.notification_health(902_000).unwrap();
    assert_eq!(
        counts(
            &client.workspace.store.notification_items().unwrap(),
            902_000
        )
        .actionable,
        0
    );
}

#[test]
fn notifications_remote_active_tracks_open_unread_muted_snoozed_and_disabled() {
    let now = 1_000_000;
    let mut runtime = Runtime::default();
    runtime.settings.enabled = true;
    let mut pref = Settings {
        enabled: true,
        ..Default::default()
    };
    let mut email = Item::new("040g2081040g2081040g".into(), Target::Email(None), 2, now);
    email.unread = Some(1);
    assert!(remote_active(&email, &pref, &runtime, now));

    // Read email clears remote notification.
    let mut read = email.clone();
    read.open = false;
    read.unread = Some(0);
    assert!(!remote_active(&read, &pref, &runtime, now));

    // Verified zero unread also clears even if open flag lags.
    let mut zero = email.clone();
    zero.unread = Some(0);
    assert!(!remote_active(&zero, &pref, &runtime, now));

    // Unverified zero unread retains until verified.
    let mut unverified = zero.clone();
    unverified.unverified = true;
    assert!(remote_active(&unverified, &pref, &runtime, now));

    // Muted, snoozed, local-only, and disabled category all clear.
    let mut muted = email.clone();
    muted.muted = true;
    assert!(!remote_active(&muted, &pref, &runtime, now));

    let mut snoozed = email.clone();
    snoozed.snoozed_until = Some(now + 60_000);
    assert!(!remote_active(&snoozed, &pref, &runtime, now));
    assert!(remote_active(&snoozed, &pref, &runtime, now + 60_000));

    let local = Item::new(
        "040g2081040g2081040g".into(),
        Target::Task("sync_failed:1".into()),
        1,
        now,
    );
    assert!(!remote_active(&local, &pref, &runtime, now));

    pref.categories.get_mut(&Category::Message).unwrap().enabled = false;
    assert!(!remote_active(&email, &pref, &runtime, now));
}

/// One opted-in account with an unread channel that is ready to alert.
fn unread_channel(store: &Store, id: &str, version: u64, now: u64) -> Item {
    let mut item = Item::new(
        "00000000000000000000".into(),
        Target::Channel(id.repeat(32)),
        version,
        now,
    );
    item.unread = Some(version);
    upsert(store, item.clone()).unwrap();
    item
}

fn settle(store: &Store, plan: &Delivery) {
    result(
        store,
        &plan.system_id,
        &plan.delivery_id,
        DeliveryResult::Shown,
        plan.attempted_at,
    )
    .unwrap();
}

#[test]
fn notifications_shown_message_stays_until_its_replacement_or_the_open_app() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    configure(&store, 0, enabled_settings()).unwrap();
    let mut runtime = enabled_runtime();
    let mut pass = |context: &Context| next(&store, &mut runtime, context, |_| Ok(())).unwrap();

    unread_channel(&store, "aa", 1, 1_000);
    let first = pass(&bg_context(4_000)).plans.remove(0);
    settle(&store, &first);

    // The next message waits for its interval; the shown alert still stands.
    unread_channel(&store, "aa", 2, 10_000);
    let waiting = pass(&bg_context(20_000));
    assert!(waiting.plans.is_empty() && waiting.remove.is_empty());
    let second = pass(&bg_context(64_000));
    assert!(second.remove.is_empty());
    assert_eq!(second.plans[0].system_id, first.system_id);
    settle(&store, &second.plans[0]);

    // In the open app the page's own unread state takes over.
    unread_channel(&store, "aa", 3, 70_000);
    let open = Context {
        foreground: true,
        ..bg_context(80_000)
    };
    assert_eq!(pass(&open).remove, std::slice::from_ref(&first.system_id));
    assert!(store.notification_deliveries().unwrap().is_empty());

    // A plan that never reached the OS gives way to the newer message.
    let third = pass(&bg_context(130_000)).plans.remove(0);
    assert_eq!(third.covered[0].version, 3);
    unread_channel(&store, "aa", 4, 131_000);
    let superseded = pass(&bg_context(136_000));
    assert!(superseded.plans.is_empty());
    assert_eq!(superseded.remove, [first.system_id]);
}

#[test]
fn notifications_summary_replaces_the_single_alerts_it_covers() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    configure(&store, 0, enabled_settings()).unwrap();
    let mut runtime = enabled_runtime();
    let mut pass = |now| next(&store, &mut runtime, &bg_context(now), |_| Ok(())).unwrap();

    unread_channel(&store, "aa", 1, 1_000);
    let single = pass(4_000).plans.remove(0);
    settle(&store, &single);
    unread_channel(&store, "aa", 2, 60_000);
    unread_channel(&store, "bb", 1, 60_000);
    let batch = pass(70_000);
    assert_eq!(batch.plans.len(), 1);
    assert_eq!(batch.plans[0].target, Target::Summary(Category::Message));
    assert_eq!(batch.remove, [single.system_id]);
    settle(&store, &batch.plans[0]);

    // A resolved item leaves no delivery row behind.
    for id in ["aa", "bb"] {
        let mut read = unread_channel(&store, id, 2, 71_000);
        read.unread = Some(0);
        upsert(&store, read).unwrap();
    }
    assert_eq!(pass(72_000).remove, [batch.plans[0].system_id.clone()]);
    assert!(store.notification_deliveries().unwrap().is_empty());
    assert!(pass(73_000).remove.is_empty());
}

#[test]
fn notifications_early_plan_reminder_waits_for_the_open_app_without_spending_its_stage() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    configure(&store, 0, enabled_settings()).unwrap();
    let mut runtime = enabled_runtime();
    let day = 86_400_000;
    let mut plan = Item::new(
        "00000000000000000000".into(),
        Target::Plan("22".repeat(32)),
        1,
        day,
    );
    plan.deadline = Some(8 * day);
    upsert(&store, plan.clone()).unwrap();
    let now = 2 * day;
    let background = next(&store, &mut runtime, &bg_context(now), |_| Ok(())).unwrap();
    assert!(background.plans.is_empty());
    assert_eq!(background.next_due, Some(7 * day));
    let stage = |store: &Store| store.notification_item(&plan.id).unwrap().unwrap().stage;
    assert_eq!(stage(&store), 0);
    let open = Context {
        foreground: true,
        ..bg_context(now)
    };
    let shown = next(&store, &mut runtime, &open, |_| Ok(())).unwrap();
    assert!(shown.plans[0].in_app);
    assert_eq!(stage(&store), 2);
}

#[test]
fn notifications_quiet_hours_silence_one_phase_only() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    configure(&store, 0, enabled_settings()).unwrap();
    let mut runtime = enabled_runtime();
    let day = 86_400_000;
    let mut recovery = Item::new(
        "00000000000000000000".into(),
        Target::Recovery("dd".repeat(32)),
        1,
        1_000,
    );
    recovery.deadline = Some(3 * day);
    upsert(&store, recovery).unwrap();
    let mut pass = |context: Context| next(&store, &mut runtime, &context, |_| Ok(())).unwrap();
    let quiet = Context {
        quiet_until: Some(9_000),
        ..bg_context(5_000)
    };
    assert!(pass(quiet).plans.is_empty());
    let first = pass(bg_context(9_000)).plans.remove(0);
    assert!(!first.sound);
    settle(&store, &first);
    let second = pass(bg_context(2 * day)).plans.remove(0);
    assert!(second.sound, "a daytime phase uses the owner's own setting");
}

#[test]
fn notifications_push_taken_by_the_open_app_alerts_once_after_leaving_it() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    configure(&store, 0, enabled_settings()).unwrap();
    let mut runtime = enabled_runtime();
    let item = unread_channel(&store, "aa", 1, 1_000);
    let mobile = Context {
        remote_owner: true,
        ..bg_context(4_000)
    };
    let group = group_id(&runtime.installation, Category::Message, &item.group);
    let mut pass = |context: &Context| next(&store, &mut runtime, context, |_| Ok(())).unwrap();
    assert!(pass(&mobile).plans.is_empty(), "the service owns the alert");
    let left = Context {
        withheld: vec![group.clone()],
        ..mobile
    };
    let batch = pass(&left);
    // The next push replaces it: both use the service's own group.
    assert_eq!(batch.plans[0].system_id, group);
    settle(&store, &batch.plans[0]);
    assert!(pass(&left).plans.is_empty());
}

#[test]
fn notifications_auto_renewing_plans_never_warn_of_an_expiry() {
    let dir = crate::testing::TempDir::new();
    let client = crate::testing::unlocked(&dir.0, false, None);
    let now = 1_000;
    let status = |method: &str| {
        json!({
            "notification_revision": 2,
            "current": {"contract": "ab".repeat(32), "method": method, "ends_at_ms": now + 60_000},
        })
    };
    let open = || {
        client
            .workspace
            .store
            .open_notification_items(u64::MAX)
            .unwrap()
            .len()
    };
    for (method, reminders) in [
        ("Cash", 1),
        ("AppStore", 0),
        ("GooglePlay", 0),
        ("Stripe", 0),
        ("Panda", 1),
    ] {
        let mut status = status(method);
        status["current"]["contract"] =
            hex::encode(*crate::codec::sha256(method.as_bytes())).into();
        client.project_plan_notification(&status, now).unwrap();
        assert_eq!(open(), reminders, "{method}");
    }
}

#[test]
fn notifications_runtime_of_a_later_version_keeps_settings_and_revocations() {
    let dir = crate::testing::TempDir::new();
    let path = dir.path("notification-runtime.json");
    let mut value = serde_json::to_value(enabled_runtime()).unwrap();
    value["version"] = (VERSION + 1).into();
    value["added_later"] = true.into();
    value["settings"]["added_later"] = true.into();
    value["removals"] = json!(["ab".repeat(32)]);
    std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    let loaded = Runtime::load(&path, 5_000).unwrap();
    assert!(loaded.settings.enabled);
    assert_eq!((loaded.version, loaded.removals.len()), (VERSION, 1));
    assert!(!path.with_extension("corrupt").exists());
    std::fs::write(&path, b"{").unwrap();
    assert!(!Runtime::load(&path, 5_000).unwrap().settings.enabled);
    assert!(path.with_extension("corrupt").exists());
}

#[test]
fn notifications_old_task_delivery_cannot_retry_as_an_approval() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    configure(&store, 0, enabled_settings()).unwrap();
    let mut runtime = enabled_runtime();
    let task = Item::new(
        "00000000000000000000".into(),
        Target::Task("conflicts:1".into()),
        1,
        1_000,
    );
    upsert(&store, task.clone()).unwrap();
    let mut old = next(&store, &mut runtime, &bg_context(4_000), |_| Ok(()))
        .unwrap()
        .plans
        .remove(0);
    store.delete_notification_delivery(&old.system_id).unwrap();
    old.category = Category::Action;
    old.system_id = group_id(&task.account, old.category, &task.group);
    store.set_notification_delivery(&old).unwrap();
    let mut settings = enabled_settings();
    settings
        .categories
        .get_mut(&Category::Service)
        .unwrap()
        .enabled = false;
    configure(&store, 1, settings).unwrap();
    let batch = next(&store, &mut runtime, &bg_context(9_000), |_| Ok(())).unwrap();
    assert_eq!(batch.remove, [old.system_id]);
    assert!(batch.plans.is_empty());
}

#[test]
fn notifications_snooze_taken_back_does_not_alert_again() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    configure(&store, 0, enabled_settings()).unwrap();
    let mut runtime = enabled_runtime();
    let task = Item::new(
        "00000000000000000000".into(),
        Target::Task("conflicts:1".into()),
        1,
        1_000,
    );
    assert_eq!(task.category(), Category::Service);
    upsert(&store, task.clone()).unwrap();
    let mut pass = |now| next(&store, &mut runtime, &bg_context(now), |_| Ok(())).unwrap();
    let first = pass(2_000).plans.remove(0);
    settle(&store, &first);
    snooze(&store, &task.id, 1, Some(900_000), 3_000).unwrap();
    assert_eq!(pass(4_000).remove, [first.system_id]);
    snooze(&store, &task.id, 1, None, 5_000).unwrap();
    let after = pass(900_000);
    assert!(after.plans.is_empty() && after.next_due.is_none());
    let item = store.notification_item(&task.id).unwrap().unwrap();
    assert!(item.is_actionable(900_000) && item.snoozed_until.is_none());
}

#[test]
fn notifications_status_counts_unsent_work_that_needs_its_owner_while_locked_too() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    let channel = "ab".repeat(32);
    crate::testing::joined_channel(&mut client, &channel);
    let runtime = enabled_runtime();
    let actionable = |client: &crate::Client| {
        let status = client
            .notification_status(&runtime, crate::now_ms())
            .unwrap();
        assert_eq!(status["badge"], status["counts"]["actionable"]);
        status["accounts"][0]["counts"]["actionable"].clone()
    };
    let mut message = client.queue_message(&channel, "hello").unwrap();
    message.error = Some("NETWORK_UNAVAILABLE".into());
    message.retry_at = u64::MAX;
    client.save_message_intent(&message).unwrap();
    assert_eq!(actionable(&client), 0, "it retries by itself");
    message.error = Some("DEVICE_NOT_APPROVED".into());
    client.save_message_intent(&message).unwrap();
    assert_eq!(actionable(&client), 1);
    client.lock();
    assert_eq!(actionable(&client), 1);
}

#[test]
fn notifications_withheld_push_alerts_immediately_even_within_merge_window() {
    let dir = crate::testing::TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    configure(&store, 0, enabled_settings()).unwrap();
    let mut runtime = enabled_runtime();
    let item = unread_channel(&store, "aa", 1, 1_000);
    let group = group_id(&runtime.installation, Category::Message, &item.group);
    let leaving = Context {
        remote_owner: true,
        withheld: vec![group.clone()],
        ..bg_context(2_000)
    };
    let batch = next(&store, &mut runtime, &leaving, |_| Ok(())).unwrap();
    assert_eq!(batch.plans.len(), 1);
    assert_eq!(batch.plans[0].system_id, group);
}

#[test]
fn notifications_status_keeps_closed_mailbox_suppressing_legacy_inbox() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    let account = client.account().unwrap().id.to_string();
    let now = crate::now_ms();
    let mut legacy = Item::new(
        account.clone(),
        Target::Inbox(Some("ab".repeat(32))),
        1,
        now,
    );
    legacy.unread = Some(1);
    upsert(&client.workspace.store, legacy).unwrap();
    let mut mailbox = Item::new(account, Target::Email(None), 1, now);
    mailbox.open = false;
    mailbox.unread = Some(0);
    upsert(&client.workspace.store, mailbox).unwrap();
    client.lock();
    let status = client.notification_status(&enabled_runtime(), now).unwrap();
    assert_eq!(status["counts"]["unread"], 0);
    assert_eq!(status["accounts"][0]["counts"]["unread"], 0);
}
