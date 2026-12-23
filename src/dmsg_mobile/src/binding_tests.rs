use super::*;
use dmsg_client::testing;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn fixture(origin: &str) -> (MobileEngine, testing::TempDir, String) {
    let dir = testing::TempDir::new();
    let mut client = testing::unlocked(&dir.0, false, None);
    testing::ic_to(&mut client, origin);
    let delegated = testing::login(&mut client, 42).await;
    testing::login(&mut client, 7).await;
    let engine = MobileEngine {
        config: client.config().clone(),
        host: ScopedHost::new(Host::start(client, runtime().handle()), 0),
        platform: Arc::new(crate::platform::tests::PasscodeFallback::default()),
        login: Arc::default(),
        staging: dir.path("staging"),
        approval_turn: Arc::default(),
        read_turns: Arc::default(),
        sync_tracker: Arc::default(),
        hints_redial: Arc::default(),
        sync_signal: Arc::default(),
        plan_checked: Arc::default(),
        reconciled: Arc::default(),
        invitations: Arc::default(),
        transfers: Arc::default(),
        nearby: Arc::default(),
    };
    let mut session = LoginSession::ios(
        &[testing::account().home],
        "https://dmsg.net",
        dmsg_types::MINUTE,
        dmsg_client::now_ms(),
    )
    .unwrap();
    session.deadline = 0; // Already verified; binding recovery must not restart authentication.
    let bytes = vec![1, 2, 3];
    engine.login.lock().unwrap().pending = Some(PendingLogin {
        session: session.into(),
        binding_generation: Some(0),
        resetting: false,
        callback: Some(bytes.clone()),
        delegated: Some(delegated),
    });
    let callback = format!(
        "{}#{}",
        dmsg_protocol::login::IOS_CALLBACK,
        dmsg_client::codec::b64(&bytes)
    );
    (engine, dir, callback)
}

#[tokio::test]
async fn mobile_invitation_belongs_to_the_session_across_scoped_calls() {
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let first = engine.scoped(engine.control_generation()).unwrap();
    let second = engine.scoped(engine.control_generation()).unwrap();
    assert!(Arc::ptr_eq(&first.invitations, &second.invitations));
    engine.lock_now();
    assert!(first.account_invitation_status("old".into()).await.is_err());
}

#[tokio::test]
async fn system_export_policy_is_local_and_requires_the_unlocked_workspace() {
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let snapshot = engine.system_export_policy().await.unwrap();
    let policy: serde_json::Value = serde_json::from_str(&snapshot.json).unwrap();
    assert_eq!(policy["biometry_only"], false);
    assert_eq!(policy["biometry_available"], false);
    engine.lock_now();
    assert!(
        matches!(engine.system_export_policy().await, Err(MobileError::Failure { code }) if code == "LOCKED")
    );
}

#[tokio::test]
async fn binding_read_failure_keeps_the_verified_identity_and_rejects_foreign_retries() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(AtomicU64::new(0));
    let reads = count.clone();
    let server = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 8192];
            let size = socket.read(&mut bytes).await.unwrap();
            if size == 0 {
                continue;
            }
            let request = String::from_utf8_lossy(&bytes[..size]);
            let path = request.lines().next().unwrap();
            assert!(!path.contains("/call "), "Retry must only read: {path}");
            if path.contains("/query ") {
                reads.fetch_add(1, Ordering::Relaxed);
            }
            socket
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        }
    });
    let (engine, _dir, callback) = fixture(&origin).await;
    for _ in 0..2 {
        assert!(
            matches!(engine.complete_binding(callback.clone()).await, Err(MobileError::Failure { code }) if code == "UNAVAILABLE")
        );
        assert!(
            engine
                .login
                .lock()
                .unwrap()
                .pending
                .as_ref()
                .unwrap()
                .delegated
                .is_some()
        );
        assert_eq!(engine.session_state().await.unwrap().state, "unlocked");
    }
    assert_eq!(count.load(Ordering::Relaxed), 2);
    let foreign = format!("{}#BAUG", dmsg_protocol::login::IOS_CALLBACK);
    assert!(
        matches!(engine.complete_binding(foreign).await, Err(MobileError::Failure { code }) if code == "INTEGRITY_FAILED")
    );
    assert!(engine.login.lock().unwrap().pending.is_some());
    engine.lock_now();
    assert!(engine.login.lock().unwrap().pending.is_none());
    engine.shutdown().await.unwrap();
    server.abort();
}

#[tokio::test]
async fn cancelling_binding_stops_the_pending_network_step_without_restoring_it() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (engine, _dir, callback) =
        fixture(&format!("http://{}", listener.local_addr().unwrap())).await;
    let engine = Arc::new(engine);
    let run = engine.clone();
    let task = tokio::spawn(async move { run.complete_binding(callback).await });
    let (_socket, _) = listener.accept().await.unwrap();
    engine.cancel_login();
    assert!(
        matches!(tokio::time::timeout(std::time::Duration::from_secs(1), task).await.unwrap().unwrap(), Err(MobileError::Failure { code }) if code == "LOCKED")
    );
    assert!(engine.login.lock().unwrap().pending.is_none());
    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn capacity_reset_preserves_the_current_account_and_rejects_a_stale_completion() {
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let before = engine.session_state().await.unwrap();
    let after = engine
        .finish_passkey_logout(Some(before.generation))
        .await
        .unwrap();
    assert_eq!(after.state, "unlocked");
    assert_eq!(after.account, before.account);
    assert_eq!(after.generation, before.generation);
    engine.suspend();
    engine.resume(engine.control_generation()).await.unwrap();
    assert!(
        matches!(engine.finish_passkey_logout(Some(before.generation)).await,
        Err(MobileError::Failure { code }) if code == "LOCKED")
    );
    assert_eq!(engine.session_state().await.unwrap().state, "unlocked");
    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn action_center_lists_only_actionable_items_and_snooze_checks_version() {
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let selected = testing::account().id;
    let now = dmsg_client::now_ms();
    let id = engine
        .host
        .run(move |c| {
            Box::pin(async move {
                c.with_notification_store(&selected, |s| {
                    s.set_meta("notification:registration_required", &true)?;
                    let service = dmsg_client::notifications::Item::new(
                        selected.to_string(),
                        dmsg_client::notifications::Target::Service("registration:1".into()),
                        1,
                        now,
                    );
                    let id = service.id.clone();
                    dmsg_client::notifications::upsert(s, service)?;
                    let mut message = dmsg_client::notifications::Item::new(
                        selected.to_string(),
                        dmsg_client::notifications::Target::Channel("ab".repeat(32)),
                        1,
                        now,
                    );
                    message.unread = Some(3);
                    dmsg_client::notifications::upsert(s, message)?;
                    Ok(id)
                })
            })
        })
        .await
        .unwrap();
    let before = engine.session_state().await.unwrap();
    let status: serde_json::Value =
        serde_json::from_str(&engine.notification_status().await.unwrap().json).unwrap();
    assert_eq!(status["counts"]["actionable"], 1);
    assert_eq!(status["counts"]["unread"], 3);
    assert_eq!(status["badge"], 4);
    let preferences: serde_json::Value = serde_json::from_str(
        &engine
            .notification_preferences(Some(selected.to_string()))
            .await
            .unwrap()
            .json,
    )
    .unwrap();
    assert_eq!(preferences["registration_required"], true);
    let items: serde_json::Value = serde_json::from_str(
        &engine
            .notification_items(selected.to_string(), 0)
            .await
            .unwrap()
            .json,
    )
    .unwrap();
    assert_eq!(items["items"].as_array().unwrap().len(), 1);
    assert_eq!(items["items"][0]["id"], id);
    assert_eq!(items["items"][0]["open"], true);

    // Snoozing requires the exact current version and does not resolve the action.
    assert!(
        engine
            .notification_snooze(
                selected.to_string(),
                id.clone(),
                "2".into(),
                Some(now + 60_000)
            )
            .await
            .is_err()
    );
    engine
        .notification_snooze(
            selected.to_string(),
            id.clone(),
            "1".into(),
            Some(now + 60_000),
        )
        .await
        .unwrap();
    let after: serde_json::Value =
        serde_json::from_str(&engine.notification_status().await.unwrap().json).unwrap();
    assert_eq!(after["counts"]["actionable"], 1);
    assert_eq!(
        engine.session_state().await.unwrap().account,
        before.account
    );
    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn notification_preferences_flags_v1_upgrade_and_refresh_reports_email_pending() {
    use dmsg_client::notifications as notice;
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let selected = testing::account().id;
    let now = dmsg_client::now_ms();
    let device = engine.session_state().await.unwrap().device_id.unwrap();
    engine
        .host
        .run(move |c| {
            Box::pin(async move {
                let path = c.notification_runtime_path();
                let mut runtime = notice::Runtime::load(&path, now)?;
                runtime.settings.enabled = true;
                runtime.save(&path)?;
                c.with_notification_store(&selected, |s| {
                    notice::configure(
                        s,
                        0,
                        notice::Settings {
                            enabled: true,
                            ..Default::default()
                        },
                    )?;
                    s.set_meta("notification:remote_v2", &true)?;
                    s.set_meta(
                        "notification:receive",
                        &notice::remote::ReceiveContext {
                            protocol_version: 0,
                            account: selected.to_string(),
                            device,
                            installation: "11".repeat(32),
                            registration: "22".repeat(32),
                            revision: 1,
                            expires_at: now + 3 * 86_400_000,
                        },
                    )?;
                    let mut email = notice::Item::new(
                        selected.to_string(),
                        notice::Target::Email(None),
                        4,
                        now,
                    );
                    email.sync_seq = 4;
                    email.unread = Some(2);
                    notice::upsert(s, email)?;
                    s.set_meta(
                        "notification:email-feed",
                        &serde_json::json!({"seq": 4u64, "pending": true}),
                    )
                })
            })
        })
        .await
        .unwrap();

    let preferences: serde_json::Value = serde_json::from_str(
        &engine
            .notification_preferences(Some(selected.to_string()))
            .await
            .unwrap()
            .json,
    )
    .unwrap();
    assert_eq!(preferences["registration_required"], true);

    let refreshed: serde_json::Value =
        serde_json::from_str(&engine.notification_refresh().await.unwrap().json).unwrap();
    assert_eq!(refreshed["email_pending"], true);

    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn notification_refresh_checks_the_plan_hourly_and_at_once_for_another_account() {
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let selected = testing::account().id.to_string();
    let checked = || engine.plan_checked.lock().unwrap().clone().unwrap();
    let recent = dmsg_client::now_ms() - 60_000;

    // The first refresh after an unlock rebuilds the projections, but the same
    // account's recent check still counts.
    *engine.plan_checked.lock().unwrap() = Some((selected.clone(), recent));
    engine.notification_refresh().await.unwrap();
    assert_ne!(engine.reconciled.load(Ordering::Relaxed), 0);
    assert_eq!(checked(), (selected.clone(), recent));

    // Another account's check does not.
    *engine.plan_checked.lock().unwrap() = Some(("080g2081040g2081040g".into(), recent));
    engine.notification_refresh().await.unwrap();
    let (account, at) = checked();
    assert_eq!(account, selected);
    assert!(at > recent);

    // An hour later the same account is read again.
    let old = at - 3_600_000;
    *engine.plan_checked.lock().unwrap() = Some((selected.clone(), old));
    engine.notification_refresh().await.unwrap();
    assert!(checked().1 >= at);
    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn notification_next_removes_resolved_remote_groups_and_keeps_unread_ones() {
    use dmsg_client::notifications as notice;
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let selected = testing::account().id;
    let installation = "11".repeat(32);
    let now = dmsg_client::now_ms();
    let email = notice::Item::new(selected.to_string(), notice::Target::Email(None), 2, now);
    let email_remote_id = notice::group_id(&installation, notice::Category::Message, &email.group);
    let message_summary_id = notice::group_id(&installation, notice::Category::Message, "summary");
    let wallet_group = "33".repeat(32);
    let wallet_remote_id = notice::group_id(&installation, notice::Category::Action, &wallet_group);
    let device = engine.session_state().await.unwrap().device_id.unwrap();
    engine
        .host
        .run(move |c| {
            Box::pin(async move {
                let path = c.notification_runtime_path();
                let mut runtime = notice::Runtime::load(&path, now)?;
                runtime.settings.enabled = true;
                runtime.save(&path)?;
                c.with_notification_store(&selected, |s| {
                    notice::configure(
                        s,
                        0,
                        notice::Settings {
                            enabled: true,
                            ..Default::default()
                        },
                    )?;
                    let receiver = notice::remote::ReceiveContext {
                        protocol_version: notice::VERSION,
                        account: selected.to_string(),
                        device,
                        installation,
                        registration: "22".repeat(32),
                        revision: 1,
                        expires_at: now + 86_400_000,
                    };
                    s.set_meta("notification:receive", &receiver)?;
                    s.set_meta("notification:feed-checked", &(receiver.registration, now))?;
                    for (proposal, open) in [("1", false), ("2", true)] {
                        let mut item = notice::Item::new(
                            selected.to_string(),
                            notice::Target::Wallet {
                                wallet: "aaaaa-aa".into(),
                                proposal: proposal.into(),
                            },
                            1,
                            now,
                        );
                        item.group = wallet_group.clone();
                        item.open = open;
                        notice::upsert(s, item)?;
                    }
                    let mut unread = notice::Item::new(
                        selected.to_string(),
                        notice::Target::Email(None),
                        2,
                        now,
                    );
                    unread.unread = Some(2);
                    notice::upsert(s, unread)
                })
            })
        })
        .await
        .unwrap();

    // Unread email keeps its remote notification active even while browsing Email.
    let while_unread: serde_json::Value = serde_json::from_str(
        &engine
            .notification_next(NotificationPresentationContext {
                allowed: true,
                foreground: true,
                quiet_until: None,
                active_target_json: Some(r#"{"kind":"email","id":null}"#.into()),
                withheld: vec![],
            })
            .await
            .unwrap()
            .json,
    )
    .unwrap();
    let remove_before = while_unread["remote_remove_before"].as_object().unwrap();
    assert!(!remove_before.contains_key(&wallet_remote_id));
    assert!(!remove_before.contains_key(&email_remote_id));
    assert!(!remove_before.contains_key(&message_summary_id));

    // Once the email is read, both the per-mailbox remote ID and category summary are removed.
    engine
        .host
        .run(move |c| {
            Box::pin(async move {
                c.with_notification_store(&selected, |s| {
                    let mut read = notice::Item::new(
                        selected.to_string(),
                        notice::Target::Email(None),
                        2,
                        now + 1,
                    );
                    read.open = false;
                    read.unread = Some(0);
                    notice::upsert(s, read)
                })
            })
        })
        .await
        .unwrap();
    let after_read: serde_json::Value = serde_json::from_str(
        &engine
            .notification_next(NotificationPresentationContext {
                allowed: true,
                foreground: true,
                quiet_until: None,
                active_target_json: None,
                withheld: vec![],
            })
            .await
            .unwrap()
            .json,
    )
    .unwrap();
    assert_eq!(after_read["remote_remove_before"][&email_remote_id], now);
    assert_eq!(after_read["remote_remove_before"][&message_summary_id], now);

    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn notification_withheld_before_immediate_lock_uses_the_locked_generation() {
    use dmsg_client::notifications as notice;
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let group = engine
        .host
        .with(|c| {
            let now = dmsg_client::now_ms();
            let path = c.notification_runtime_path();
            let mut runtime = notice::Runtime::load(&path, now)?;
            runtime.settings.enabled = true;
            runtime.save(&path)?;
            let account = testing::account().id;
            c.with_notification_store(&account, |store| {
                let mut settings = notice::settings(store)?;
                settings.enabled = true;
                notice::configure(store, settings.revision, settings)?;
                let mut item = notice::Item::new(
                    account.to_string(),
                    notice::Target::Channel("ab".repeat(32)),
                    1,
                    now,
                );
                item.unread = Some(1);
                let group = notice::group_id(&runtime.installation, item.category(), &item.group);
                notice::upsert(store, item)?;
                Ok(group)
            })
        })
        .await
        .unwrap();
    engine.lock_now();
    assert!(engine.notification_preferences(None).await.is_err());
    let locked = engine.scoped(engine.control_generation()).unwrap();
    locked.notification_preferences(None).await.unwrap();
    let context = NotificationPresentationContext {
        allowed: true,
        foreground: false,
        quiet_until: None,
        active_target_json: None,
        withheld: vec![group.clone()],
    };
    let snapshot = locked.notification_next(context).await.unwrap();
    let batch: serde_json::Value = serde_json::from_str(&snapshot.json).unwrap();
    assert_eq!(batch["plans"][0]["system_id"], group);
    assert_eq!(locked.session_state().await.unwrap().state, "locked");
    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn due_network_warning_is_in_the_first_mobile_delivery_batch() {
    use dmsg_client::notifications as notice;
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    engine
        .host
        .with(|c| {
            c.vault_create(
                "login",
                &dmsg_client::vault::Changes {
                    title: Some("Pending sync".into()),
                    ..Default::default()
                },
            )?;
            let now = dmsg_client::now_ms();
            let path = c.notification_runtime_path();
            let mut runtime = notice::Runtime::load(&path, now)?;
            runtime.settings.enabled = true;
            runtime.save(&path)?;
            c.with_notification_store(&testing::account().id, |s| {
                notice::configure(
                    s,
                    0,
                    notice::Settings {
                        enabled: true,
                        ..Default::default()
                    },
                )?;
                s.set_meta(
                    "last-sync",
                    &serde_json::json!({
                        "at":now - 900_000, "error":"NETWORK_UNAVAILABLE", "pushed":0, "pulled":0
                    }),
                )
            })
        })
        .await
        .unwrap();
    let result = engine
        .notification_next(NotificationPresentationContext {
            allowed: true,
            foreground: true,
            quiet_until: None,
            active_target_json: None,
            withheld: vec![],
        })
        .await
        .unwrap();
    let batch: serde_json::Value = serde_json::from_str(&result.json).unwrap();
    assert!(
        batch["plans"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["target"]["id"] == "network:1")
    );
    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn ordinary_passkey_logout_still_ends_the_current_local_session() {
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let after = engine.finish_passkey_logout(None).await.unwrap();
    assert_ne!(after.state, "unlocked");
    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn file_edits_compare_original_fields_and_version_deletion_never_targets_a_new_head() {
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let (id, first, second) = engine
        .host
        .run(|c| {
            Box::pin(async {
                let first = c.files_write("root", "Reviewed.txt", b"First version")?;
                let second = c.files_write("root", "Reviewed.txt", b"Second version")?;
                Ok((first.file.id, first.version, second.version))
            })
        })
        .await
        .unwrap();
    let before = FileMetadata {
        tags: vec![],
        note: String::new(),
        starred: false,
    };
    engine
        .update_file_metadata(
            id.clone(),
            before.clone(),
            FileMetadata {
                tags: vec!["review".into()],
                note: "Kept note".into(),
                starred: true,
            },
        )
        .await
        .unwrap();
    assert!(
        matches!(engine.update_file_metadata(id.clone(), before.clone(), before).await, Err(MobileError::Failure { code }) if code == "VERSION_CONFLICT")
    );
    engine
        .use_file_version(id.clone(), first.clone(), second.clone())
        .await
        .unwrap();
    assert!(
        matches!(engine.delete_file_version(id.clone(), second.clone(), second.clone()).await, Err(MobileError::Failure { code }) if code == "VERSION_CONFLICT")
    );
    assert!(
        matches!(engine.delete_file_version(id.clone(), first.clone(), first.clone()).await, Err(MobileError::Failure { code }) if code == "VERSION_CONFLICT")
    );
    let result = engine
        .delete_file_version(id.clone(), second, first)
        .await
        .unwrap();
    assert!(result.json.contains("Kept note"));
    assert!(engine.purge_file(id.clone()).await.is_err());
    assert!(engine.file_details(id.clone()).await.is_ok());
    engine.trash_file(id.clone()).await.unwrap();
    engine.purge_file(id.clone()).await.unwrap();
    assert!(engine.file_details(id).await.is_err());
    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn locking_after_a_letter_queue_commit_does_not_revive_it_or_drop_other_drafts() {
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let account = testing::account().id.to_string();
    let sent = "a1".repeat(32);
    let unfinished = "b2".repeat(32);
    engine
        .queue_free_letter(
            sent.clone(),
            account.clone(),
            "Original letter".into(),
            None,
        )
        .await
        .unwrap();
    engine
        .lock_with_drafts(
            account.clone(),
            vec![],
            vec![
                LetterDraftInput {
                    id: sent.clone(),
                    recipient: account.clone(),
                    text: "Late editor".into(),
                    invitation: None,
                },
                LetterDraftInput {
                    id: unfinished.clone(),
                    recipient: account,
                    text: "Last authored line".into(),
                    invitation: None,
                },
            ],
            None,
            vec![],
            None,
        )
        .await
        .unwrap();
    let generation = engine.host.inner.generation();
    engine
        .host
        .inner
        .with_at(generation, |c| {
            testing::unlock_fixture(c);
            let drafts = c.letter_drafts()?;
            assert_eq!(drafts.len(), 1);
            assert_eq!(drafts[0].id, unfinished);
            assert_eq!(drafts[0].text, "Last authored line");
            let history = c.letter_history()?;
            assert_eq!(history[0]["id"], sent);
            assert_eq!(history[0]["text"], "Original letter");
            Ok(())
        })
        .await
        .unwrap();
    engine.shutdown().await.unwrap();
}

#[test]
fn channel_links_require_exact_routes_and_keep_expiry_as_unsigned_integer() {
    let value = serde_json::json!({
        "format":"dmsg-channel-invitation/1", "channel":"ab".repeat(32), "genesis":"bc".repeat(32),
        "head":"cd".repeat(32), "invitation":"de".repeat(32), "account":"040g2081040g2081040g",
        "name":"Review this channel", "expires_at":u64::MAX
    });
    let encoded = dmsg_client::codec::b64(&serde_json::to_vec(&value).unwrap());
    let link = format!("dmsg://channel/join#{encoded}");
    assert_eq!(
        super::parse_channel_invitation(&link).unwrap().expires_at,
        u64::MAX
    );
    for link in [
        format!("dmsg://channel/join?approve=true#{encoded}"),
        format!("dmsg://channel.evil/join#{encoded}"),
        format!("dmsg://channel/join#{encoded}="),
        format!("dmsg://channel/join/{encoded}"),
    ] {
        assert!(super::parse_channel_invitation(&link).is_err());
    }
    let mut wrong = value.clone();
    wrong["account"] = "invalid-account".into();
    assert!(super::parse_channel_invitation(&wrong.to_string()).is_err());
}

#[tokio::test]
async fn vault_drafts_cross_pause_and_lock_barriers_without_accepting_old_handles() {
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let mut draft = vault::VaultDraftInput {
        id: "d4".repeat(32),
        item_id: None,
        base_revision: None,
        revision: 1,
        form: r#"{"title":"Before background","password":"private draft"}"#.into(),
        active: true,
    };
    assert_eq!(
        engine.checkpoint_vault_draft(draft.clone()).await.unwrap(),
        DraftState::Saved
    );
    engine.suspend();
    let state = engine.resume(engine.control_generation()).await.unwrap();
    let resumed = engine.scoped(state.generation).unwrap();
    assert!(engine.checkpoint_vault_draft(draft.clone()).await.is_err());
    assert!(
        resumed
            .vault_drafts()
            .await
            .unwrap()
            .json
            .contains("Before background")
    );
    draft.revision = 2;
    draft.form = r#"{"title":"Last keystroke before lock","password":"private draft"}"#.into();
    let locked = resumed
        .lock_with_drafts(
            testing::account().id.to_string(),
            vec![],
            vec![],
            None,
            vec![draft.clone()],
            None,
        )
        .await
        .unwrap();
    assert!(resumed.vault_drafts().await.is_err());
    engine
        .host
        .inner
        .with_at(locked.generation, |c| {
            testing::unlock_fixture(c);
            Ok(())
        })
        .await
        .unwrap();
    let reopened = engine.scoped(locked.generation).unwrap();
    assert!(
        reopened
            .vault_drafts()
            .await
            .unwrap()
            .json
            .contains("Last keystroke before lock")
    );
    reopened
        .discard_vault_draft(draft.id.clone())
        .await
        .unwrap();
    assert_eq!(
        reopened.checkpoint_vault_draft(draft).await.unwrap(),
        DraftState::Consumed
    );
    assert_eq!(reopened.vault_drafts().await.unwrap().json, "[]");
    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn android_draft_lock_survives_pause_a_dropped_waiter_and_workspace_restart() {
    let (engine, dir, _) = fixture("http://127.0.0.1:9").await;
    let state = engine.session_state().await.unwrap();
    let account = state.account.unwrap();
    let channel = "ab".repeat(32);
    engine
        .host
        .inner
        .with_at(state.generation, |c| {
            testing::joined_channel(c, &channel);
            Ok(())
        })
        .await
        .unwrap();
    let queued = "a1".repeat(32);
    engine
        .queue_free_letter(
            queued.clone(),
            account.clone(),
            "already queued".into(),
            None,
        )
        .await
        .unwrap();
    let last = "刚输入的最后一行🔒";
    let mail = serde_json::json!({"version":1,"drafts":{"a":{"body":last}}});
    let letter = |id| LetterDraftInput {
        id,
        recipient: String::new(),
        text: last.into(),
        invitation: None,
    };
    engine.suspend();
    let lock = engine.begin_draft_lock(
        account.clone(),
        state.device_id.unwrap(),
        vec![MessageDraft {
            channel,
            text: last.into(),
            stamp: Some(MessageDraftStamp {
                writer: "ab".repeat(16),
                revision: 2,
            }),
            attachments: vec![ComposerAttachment {
                file: "33".repeat(32),
                version: "44".repeat(32),
                name: "photo.png".into(),
            }],
            reply_sequence: Some(3),
            reply_digest: Some("55".repeat(32)),
        }],
        vec![letter(queued.clone()), letter("b2".repeat(32))],
        Some(FeedbackDraftInput {
            id: "c3".repeat(32),
            revision: 0,
            text: last.into(),
            context: "Android".into(),
            files: vec![],
        }),
        vec![vault::VaultDraftInput {
            id: "d4".repeat(32),
            item_id: None,
            base_revision: None,
            revision: 2,
            form: serde_json::json!({"field":last,"tags":"unfinished,"}).to_string(),
            active: true,
        }],
        Some(email::EmailEditorCheckpoint {
            revision: 5,
            state: mail.to_string(),
        }),
    );
    drop(lock);
    assert!(engine.scoped(state.generation).is_err());
    engine.lock_now();
    engine.shutdown().await.unwrap();
    let file = dir.path(&format!("accounts/{account}/mobile-lock-drafts.v1"));
    assert!(!std::fs::read_to_string(&file).unwrap().contains(last));
    let mut reopened = testing::reopen_fixture(&dir.0).unwrap();
    let restored = crate::draft_lock::recover(&mut reopened).unwrap();
    assert!(restored.is_none());
    let stored = |c: &Client| {
        let (revision, state) = c.email_editor_checkpoint().unwrap().unwrap();
        (
            revision,
            serde_json::from_str::<serde_json::Value>(&state).unwrap(),
        )
    };
    assert_eq!(stored(&reopened), (5, mail.clone()));
    let empty = serde_json::json!({"version":1,"drafts":{}});
    reopened
        .save_email_editor_checkpoint(6, &empty.to_string())
        .unwrap();
    reopened
        .save_email_editor_checkpoint(5, &mail.to_string())
        .unwrap();
    assert_eq!(stored(&reopened), (6, empty));

    let composer = &reopened.message_composers().unwrap()[0]["draft"];
    assert_eq!(composer["text"], last);
    assert_eq!(composer["reply_to"]["seq"], 3);
    assert_eq!(composer["attachments"][0]["name"], "photo.png");
    let letters = reopened.letter_drafts().unwrap();
    assert_eq!(letters.len(), 1);
    assert_eq!(letters[0].text, last);
    assert_eq!(reopened.letter_history().unwrap()[0]["id"], queued);
    assert_eq!(reopened.feedback().unwrap().unwrap().text, last);
    assert!(reopened.vault_drafts().unwrap()[0].form.contains(last));
    assert!(!file.exists());
}

#[tokio::test]
async fn rejected_letter_remains_editable_after_unlock_until_corrected() {
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    let state = engine.session_state().await.unwrap();
    let id = "38".repeat(32);
    let pasted = "a".repeat(33 * 1024);
    engine
        .begin_draft_lock(
            state.account.unwrap(),
            state.device_id.unwrap(),
            vec![],
            vec![LetterDraftInput {
                id: id.clone(),
                recipient: String::new(),
                text: pasted.clone(),
                invitation: None,
            }],
            None,
            vec![],
            None,
        )
        .finish()
        .await
        .unwrap();
    let generation = engine.control_generation();
    engine
        .host
        .inner
        .with_at(generation, |c| {
            testing::unlock_fixture(c);
            Ok(())
        })
        .await
        .unwrap();
    let current = engine.scoped(generation).unwrap();
    assert_eq!(current.session_state().await.unwrap().state, "unlocked");
    let restored = current.restore_editor_drafts().await.unwrap().unwrap();
    assert_eq!(restored.letters[0].text, pasted);
    assert!(current.restore_editor_drafts().await.unwrap().is_some());
    current
        .save_letter_draft(id, String::new(), "corrected".into(), None)
        .await
        .unwrap();
    assert!(current.restore_editor_drafts().await.unwrap().is_none());
    assert!(
        current
            .letter_drafts()
            .await
            .unwrap()
            .json
            .contains("corrected")
    );
    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn invalidated_cloud_totals_are_absent_until_refreshed() {
    use dmsg_client::cache::Kind;
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    engine
        .host
        .with(|c| {
            c.cache_save(
                Kind::Usage,
                "",
                &serde_json::json!({"committed":42}),
                dmsg_client::now_ms(),
            )
        })
        .await
        .unwrap();
    let saved: serde_json::Value =
        serde_json::from_str(&engine.cached_account_usage().await.unwrap().json).unwrap();
    assert_eq!(saved["cloud"]["committed"], 42);
    engine
        .host
        .with(|c| c.cache_invalidate(&[Kind::Usage]))
        .await
        .unwrap();
    let next: serde_json::Value =
        serde_json::from_str(&engine.cached_account_usage().await.unwrap().json).unwrap();
    assert!(next["cloud"].is_null());
    assert_eq!(next["cloud_error"], "CACHE_MISSING");
    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelling_cloud_storage_breakdown_stops_a_stalled_read() {
    use tokio::time::{Duration, timeout};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (engine, _dir, _) = fixture(&origin).await;
    engine
        .host
        .with(|client| {
            testing::relay_to(client, &origin);
            testing::warm(client);
            Ok(())
        })
        .await
        .unwrap();
    let operation = OperationToken::new();
    let read = engine.cloud_storage_breakdown(operation.clone());
    tokio::pin!(read);
    // Wait until the read is actually on the network, then leave it unanswered.
    let (_socket, _) = tokio::select! {
        connection = timeout(Duration::from_secs(5), listener.accept()) => connection.unwrap().unwrap(),
        _ = &mut read => panic!("the report finished before the relay answered"),
    };
    operation.cancel();
    assert!(
        matches!(timeout(Duration::from_secs(1), read).await.unwrap(), Err(MobileError::Failure { code }) if code == "CANCELLED")
    );
    assert_eq!(engine.session_state().await.unwrap().state, "unlocked");
    engine.shutdown().await.unwrap();
}

#[tokio::test]
async fn cloud_storage_breakdown_requires_unlocked_session() {
    let (engine, _dir, _) = fixture("http://127.0.0.1:9").await;
    engine.lock_now();
    assert!(
        matches!(engine.cloud_storage_breakdown(OperationToken::new()).await, Err(MobileError::Failure { code }) if code == "LOCKED")
    );
    engine.shutdown().await.unwrap();
}
