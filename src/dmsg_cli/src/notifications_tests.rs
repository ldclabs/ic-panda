use super::*;
use dmsg_client::{notifications as notice, testing};
use futures_util::FutureExt;

fn fixture(dir: &testing::TempDir) -> (Daemon, String) {
    let c = testing::unlocked(&dir.path("workspace"), false, None);
    let account = testing::account().id;
    let now = now_ms();
    let item = notice::Item::new(
        account.to_string(),
        notice::Target::Approval("request".into()),
        1,
        now.saturating_sub(4_000),
    );
    c.with_notification_store(&account, |store| {
        notice::configure(
            store,
            0,
            notice::Settings {
                enabled: true,
                ..Default::default()
            },
        )?;
        notice::upsert(store, item.clone())?;
        Ok(())
    })
    .unwrap();
    let path = c.notification_runtime_path();
    let mut runtime = notice::Runtime::load(&path, now).unwrap();
    runtime.settings.enabled = true;
    runtime.save(&path).unwrap();
    (daemon(dir, c), item.id)
}

fn daemon(dir: &testing::TempDir, c: dmsg_client::Client) -> Daemon {
    let home = Home {
        dir: dir.path("home"),
    };
    Daemon::new(
        "owner".into(),
        0,
        home.settings().unwrap(),
        c,
        dmsg_agent::Runtime::new(&dmsg_agent::Options::default()).unwrap(),
        crate::mcp_events::McpEvents::new(&[]).unwrap(),
    )
}

#[tokio::test]
async fn notifications_reconcile_each_unlock_even_when_lock_wakeup_is_coalesced() {
    let dir = testing::TempDir::new();
    let mut c = testing::unlocked(
        &dir.path("workspace"),
        false,
        Some(Arc::new(testing::MemoryStorage::default())),
    );
    c.enable_fast_unlock().unwrap();
    let d = Arc::new(daemon(&dir, c));
    let mut events = d.events.subscribe();
    let task = tokio::spawn(crate::notifications::inbox_run(d.clone()));
    let wait = async |events: &mut tokio::sync::broadcast::Receiver<Value>| {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if events.recv().await.unwrap()["type"] == "inbox/hint" {
                    break;
                }
            }
        })
        .await
        .unwrap();
    };
    wait(&mut events).await;
    // Consume the initial projection's invalidation, if any.
    while d.notifications.wake.notified().now_or_never().is_some() {}

    d.client().lock().await.lock();
    d.notification_hint(&testing::account().id.to_string(), "inbox", None)
        .await;
    assert_eq!(
        d.call_notifications("notifications/status", &json!({}))
            .await
            .unwrap()["counts"]["unverified"],
        true
    );
    while d.notifications.wake.notified().now_or_never().is_some() {}
    // The offline fixture unlock is deliberately serialized so the loop never
    // observes the intermediate locked state, just like a coalesced wakeup.
    d.under_lock(async |c| c.unlock_fast().await).await.unwrap();
    d.notifications.inbox.notify_one();
    wait(&mut events).await;
    task.abort();
    let _ = task.await;
    let status = d
        .call_notifications("notifications/status", &json!({}))
        .await
        .unwrap();
    assert_eq!(status["counts"]["unverified"], false);
    assert!(
        d.notifications.wake.notified().now_or_never().is_some(),
        "publish the reconciled state to visible reminders"
    );
}

#[tokio::test]
async fn notifications_headless_queries_do_not_consume_the_native_presentation() {
    let dir = testing::TempDir::new();
    let (d, id) = fixture(&dir);
    let status = d
        .call_notifications("notifications/status", &json!({}))
        .await
        .unwrap();
    assert_eq!(status["counts"]["actionable"], 1);
    let next = d
        .call_notifications("notifications/next", &json!({}))
        .await
        .unwrap();
    assert_eq!(next["plans"], json!([]));
    assert_eq!(
        d.client()
            .lock()
            .await
            .with_notification_store(&testing::account().id, |store| Ok(store
                .notification_item(&id)?
                .unwrap()
                .notified))
            .unwrap(),
        0
    );

    // Only an initialized native owner connection consumes plans. HTTP/CLI
    // queries cannot take the desktop's plans or extend the idle lock.
    let before = d.activity.load(Ordering::Relaxed);
    let request = RpcRequest {
        jsonrpc: "2.0".into(),
        id: json!(1),
        method: "notifications/next".into(),
        params: json!({}),
    };
    let denied = d.dispatch(request, &Session::Owner, false).await;
    assert_eq!(denied["error"]["data"]["code"], "FORBIDDEN");
    assert_eq!(before, d.activity.load(Ordering::Relaxed));
    let session = d.status().await.unwrap()["session"].clone();
    let context = notice::policy::Context {
        allowed: true,
        ..Default::default()
    };
    d.call_notifications(
        "notifications/context",
        &json!({"session":session,"context":context}),
    )
    .await
    .unwrap();
    let next = d
        .call_notifications("notifications/next", &json!({}))
        .await
        .unwrap();
    assert_eq!(next["plans"].as_array().unwrap().len(), 1);
    let item = d
        .client()
        .lock()
        .await
        .with_notification_store(&testing::account().id, |store| {
            Ok(store.notification_item(&id)?.unwrap())
        })
        .unwrap();
    assert!(item.open && item.is_actionable(now_ms()));
}

#[tokio::test]
async fn notifications_active_target_suppresses_without_advancing_notified() {
    let dir = testing::TempDir::new();
    let (d, id) = fixture(&dir);
    let session = d.status().await.unwrap()["session"].clone();
    let context = notice::policy::Context {
        allowed: true,
        foreground: true,
        active_target: Some(notice::Target::Approval("request".into())),
        ..Default::default()
    };
    d.call_notifications(
        "notifications/context",
        &json!({"session":session,"context":context}),
    )
    .await
    .unwrap();
    let next = d
        .call_notifications("notifications/next", &json!({}))
        .await
        .unwrap();
    assert_eq!(next["plans"], json!([]));
    let notified = d
        .client()
        .lock()
        .await
        .with_notification_store(&testing::account().id, |store| {
            Ok(store.notification_item(&id)?.unwrap().notified)
        })
        .unwrap();
    assert_eq!(notified, 0);

    // Switching away to another route allows the alert without re-triggering from business state.
    let away = notice::policy::Context {
        allowed: true,
        foreground: true,
        active_target: Some(notice::Target::Email(None)),
        ..Default::default()
    };
    d.call_notifications(
        "notifications/context",
        &json!({"session":session,"context":away}),
    )
    .await
    .unwrap();
    let next = d
        .call_notifications("notifications/next", &json!({}))
        .await
        .unwrap();
    assert_eq!(next["plans"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn notifications_removed_methods_recent_scope_and_foreign_cursors_are_rejected() {
    let dir = testing::TempDir::new();
    let (d, id) = fixture(&dir);
    for method in [
        "notifications/observed",
        "notifications/mark_read",
        "notifications/mark_all_read",
        "notifications/clear_recent",
    ] {
        assert!(!crate::notifications::METHODS.contains(&method));
        let err = d
            .call_notifications(method, &json!({"id":id,"version":"1"}))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)), "{method}: {err:?}");
    }
    let session = d.status().await.unwrap()["session"].clone();
    d.client().lock().await.lock();
    assert_eq!(
        d.call_notifications(
            "notifications/context",
            &json!({"session":session,"context":notice::policy::Context::default()})
        )
        .await
        .unwrap_err(),
        Error::Locked
    );
    let refused_scope = d
        .call_notifications("notifications/list", &json!({"scope":"recent"}))
        .await;
    assert!(matches!(refused_scope, Err(Error::InvalidInput(_))));
    let by_id = d
        .call_notifications("notifications/list", &json!({"id":id, "scope":"recent"}))
        .await;
    assert!(matches!(by_id, Err(Error::InvalidInput(_))));
    let refused_cursor = d
        .call_notifications(
            "notifications/list",
            &json!({"cursor":format!("{}:recent:1",testing::account().id)}),
        )
        .await;
    assert!(matches!(refused_cursor, Err(Error::InvalidInput(_))));
    let status = d
        .call_notifications("notifications/status", &json!({}))
        .await
        .unwrap();
    assert_eq!(status["counts"]["actionable"], 1);
    let items = d
        .call_notifications("notifications/list", &json!({}))
        .await
        .unwrap();
    assert_eq!(items["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn notifications_settings_revision_rejects_an_overwritten_ui_draft() {
    let dir = testing::TempDir::new();
    let (d, _) = fixture(&dir);
    let read = d
        .call_notifications("notifications/settings", &json!({}))
        .await
        .unwrap();
    let mut draft = read["account"].clone();
    draft["enabled"] = false.into();
    let args = json!({"scope":"account","expected_revision":1,"settings":draft});
    d.call_notifications("notifications/settings_set", &args)
        .await
        .unwrap();
    assert_eq!(
        d.call_notifications("notifications/settings_set", &args)
            .await
            .unwrap_err(),
        Error::VersionConflict
    );
    let read = d
        .call_notifications("notifications/settings", &json!({}))
        .await
        .unwrap();
    assert_eq!(read["account"]["enabled"], false);
    assert_eq!(read["account"]["revision"], 2);
    assert_eq!(read["account"]["remote_revision"], 0);
}

#[tokio::test]
async fn notifications_legacy_stages_are_imported_once_without_guessing_the_account() {
    let dir = testing::TempDir::new();
    let (d, _) = fixture(&dir);
    let contract = "a1".repeat(32);
    let result = d
        .call_notifications(
            "notifications/migrate",
            &json!({"plans":{contract.clone():7}}),
        )
        .await
        .unwrap();
    assert_eq!(result["awaiting_account"], 1);
    // Reopening the old file cannot become a second settings authority.
    d.call_notifications(
        "notifications/migrate",
        &json!({"plans":{contract.clone():1}}),
    )
    .await
    .unwrap();
    let path = d.client().lock().await.notification_runtime_path();
    let runtime = notice::Runtime::load(&path, now_ms()).unwrap();
    assert_eq!(runtime.legacy_plans.get(&contract), Some(&2));
    let rows = d
        .call_notifications("notifications/list", &json!({}))
        .await
        .unwrap();
    assert!(
        rows["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["target"]["kind"] != "plan")
    );
}

#[tokio::test]
async fn notifications_upgrade_keeps_the_selected_accounts_alerts_once() {
    let dir = testing::TempDir::new();
    let d = daemon(&dir, testing::unlocked(&dir.path("workspace"), false, None));
    d.call_notifications("notifications/migrate", &json!({"plans":{}}))
        .await
        .unwrap();
    let read = d
        .call_notifications("notifications/settings", &json!({}))
        .await
        .unwrap();
    assert_eq!(read["global"]["enabled"], true);
    assert_eq!(read["account"]["enabled"], true);
    // A later opt-out is the owner's choice; the next launch does not undo it.
    let mut global = read["global"].clone();
    global["enabled"] = false.into();
    d.call_notifications(
        "notifications/settings_set",
        &json!({"scope":"installation","expected_revision":1,"settings":global}),
    )
    .await
    .unwrap();
    d.call_notifications("notifications/migrate", &json!({"plans":{}}))
        .await
        .unwrap();
    let read = d
        .call_notifications("notifications/settings", &json!({}))
        .await
        .unwrap();
    assert_eq!(read["global"]["enabled"], false);
}

#[tokio::test]
async fn notifications_fresh_install_stays_opt_in() {
    let dir = testing::TempDir::new();
    let c =
        dmsg_client::Client::open(testing::config(false), &dir.path("workspace"), None).unwrap();
    let d = daemon(&dir, c);
    d.call_notifications("notifications/migrate", &json!({"plans":{}}))
        .await
        .unwrap();
    let read = d
        .call_notifications("notifications/settings", &json!({}))
        .await
        .unwrap();
    assert_eq!(read["global"]["enabled"], false);
    assert!(read["account"].is_null());
}

#[tokio::test]
async fn notifications_email_control_hint_wakes_unlocked_sync_without_locked_alert() {
    let dir = testing::TempDir::new();
    let d = std::sync::Arc::new(daemon(
        &dir,
        testing::unlocked(&dir.path("workspace"), false, None),
    ));
    let account = d.client().lock().await.session_state().account.unwrap();
    let control = dmsg_client::hint_channel::Hint {
        account: account.clone(),
        kind: "email".into(),
        resource: None,
        event: Some("control".into()),
        cursor: None,
    };

    // Unlocked: wakes email sync without triggering a spurious feed poll.
    let email_wake = d.notifications.email.notified();
    let receive_wake = d.notifications.receive.notified();
    tokio::pin!(email_wake);
    tokio::pin!(receive_wake);
    email_wake.as_mut().enable();
    receive_wake.as_mut().enable();
    crate::hints::handle(&d, &account, &control).await;
    tokio::time::timeout(std::time::Duration::from_millis(200), email_wake)
        .await
        .expect("unlocked email control hint should wake email sync");
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), receive_wake)
            .await
            .is_err(),
        "unlocked email control hint should not wake notification feed"
    );

    // Locked without receiver credential: ignored without unverified alert or feed wake.
    d.client().lock().await.lock();
    let receive_locked = d.notifications.receive.notified();
    tokio::pin!(receive_locked);
    receive_locked.as_mut().enable();
    crate::hints::handle(&d, &account, &control).await;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), receive_locked)
            .await
            .is_err(),
        "locked email control hint should not wake notification feed"
    );
    let status = d
        .call_notifications("notifications/status", &json!({}))
        .await
        .unwrap();
    assert_eq!(status["counts"]["actionable"], 0);
    assert_eq!(status["counts"]["unread"], 0);
    assert_eq!(status["counts"]["unverified"], false);
}
