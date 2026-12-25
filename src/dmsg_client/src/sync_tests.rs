use super::*;
use crate::testing::{TempDir, unlocked};
use crate::vault::{Changes, Filter, Keep};
use serde_json::json;

pub(super) fn item(title: &str) -> Changes {
    Changes {
        title: Some(title.into()),
        ..Changes::default()
    }
}

pub(super) use crate::testing::scripted_relay;

fn reply(data: serde_json::Value) -> Option<serde_json::Value> {
    Some(json!({"ok": true, "data": data}))
}

/// The contact projection read that ends every unlocked sync whose uploads are not paused.
pub(super) fn projection_read(account: &str) -> (&'static str, String, Option<serde_json::Value>) {
    (
        "GET",
        format!("/v1/inboxes/{account}/projection"),
        reply(json!({"applied_contact_updated_at": 0})),
    )
}

#[tokio::test]
async fn a_stale_relay_root_cannot_replace_local_keys_or_consume_pending_changes() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    client.vault_create("note", &item("local draft")).unwrap();
    client
        .workspace
        .store
        .set_meta(pull::CURSOR, &10u64)
        .unwrap();

    let base = client.base().unwrap();
    let previous = reply(json!({"root":{
        "root_generation":1,"upload_id":"11".repeat(32),"digest":"22".repeat(32)
    }}));
    let server = scripted_relay(&mut client, vec![("GET", format!("{base}/root"), previous)]).await;
    let mut security = crate::testing::account_state(&client).security;
    security.certified_at = now_ms();
    security.snapshot.content_root_generation = 4;
    security.snapshot.content_root_digest = Some(Hash::new([4; 32]));
    client.published = Some(security.certified_at);
    client.security = Some(security);

    assert_eq!(
        sync(&client.hold()).await.unwrap_err(),
        Error::IntegrityFailed
    );
    assert_eq!(client.roots().unwrap().generation, 1);
    assert_eq!(client.workspace.store.count_in(LOCAL).unwrap(), 1);
    assert_eq!(
        client.workspace.store.meta::<u64>(pull::CURSOR).unwrap(),
        Some(10)
    );
    assert_eq!(
        client.last_sync().unwrap().unwrap().stage,
        Some(SyncStage::Security)
    );
    server.await.unwrap();
}

#[tokio::test]
async fn a_relay_root_ahead_of_the_certificate_requests_fresh_security() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    let base = client.base().unwrap();
    let newer = reply(json!({"root":{
        "root_generation":2,"upload_id":"11".repeat(32),"digest":"22".repeat(32)
    }}));
    let server = scripted_relay(&mut client, vec![("GET", format!("{base}/root"), newer)]).await;

    assert_eq!(
        crate::root::root_bundles(&client.hold(), 1, false).await,
        Err(Error::PolicyStale)
    );
    server.await.unwrap();
}

#[tokio::test]
async fn a_refused_rekey_dispatch_clears_so_a_rotated_root_can_reseal() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    client.vault_create("note", &item("pending")).unwrap();
    let row = client.workspace.store.objects_in(LOCAL).unwrap().remove(0);
    let rec = record(&row).unwrap();
    let mut job = client.prepare_job(&rec, None, now_ms()).unwrap();
    job.vault.done = true;
    client.workspace.store.set_job(&row.key, &job).unwrap();

    let base = client.base().unwrap();
    let rekey = Some(json!({
        "ok": false, "error": {"code": "REKEY_REQUIRED", "message": "root rotated"}
    }));
    let server = scripted_relay(&mut client, vec![("POST", format!("{base}/vault"), rekey)]).await;

    assert_eq!(
        push_one(&client.hold(), row.clone()).await,
        Err(Error::RekeyRequired)
    );
    let updated: ContentJob = client.workspace.store.job(&row.key).unwrap().unwrap();
    assert!(updated.dispatch.is_none());
    server.await.unwrap();
}

#[tokio::test]
async fn a_stale_retry_keeps_an_unconfirmed_revision_until_reconciliation() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    client.vault_create("note", &item("pending")).unwrap();
    let row = client.workspace.store.objects_in(LOCAL).unwrap().remove(0);
    let mut job: ContentJob = client.workspace.store.job(&row.key).unwrap().unwrap();
    job.vault.done = true;
    client.workspace.store.set_job(&row.key, &job).unwrap();

    let base = client.base().unwrap();
    let status = format!("{base}/operations/{}", hex::encode(*job.request_id));
    let stale = Some(json!({"ok": false, "error": {"code": "POLICY_STALE"}}));
    let accepted = json!({"revision_id": row.revision, "head": row.revision, "conflict": false, "tombstone": false});
    let server = scripted_relay(
        &mut client,
        vec![
            ("POST", format!("{base}/vault"), None),
            ("GET", status.clone(), stale.clone()),
            ("GET", status.clone(), stale),
            (
                "GET",
                status,
                reply(json!({"found": true, "result": accepted})),
            ),
        ],
    )
    .await;

    assert_eq!(
        push_one(&client.hold(), row.clone()).await,
        Err(Error::PolicyStale)
    );
    let mut pending: ContentJob = client.workspace.store.job(&row.key).unwrap().unwrap();
    // Enter the five-second renewal window for the already submitted operation.
    pending
        .dispatch
        .as_mut()
        .expect("lost POST must remain journaled")
        .deadline = now_ms() + 2_000;
    client.workspace.store.set_job(&row.key, &pending).unwrap();
    assert_eq!(
        push_one(&client.hold(), row.clone()).await,
        Err(Error::PolicyStale)
    );
    let retained: ContentJob = client.workspace.store.job(&row.key).unwrap().unwrap();
    assert_eq!(retained.request_id, job.request_id);
    assert_eq!(retained.dispatch, pending.dispatch);

    reconcile(&client.hold()).await.unwrap();
    assert_eq!(client.workspace.store.count_in(SYNCED).unwrap(), 1);
    assert!(
        client
            .workspace
            .store
            .job::<ContentJob>(&row.key)
            .unwrap()
            .is_none()
    );
    server.await.unwrap();
}

#[tokio::test]
async fn a_failed_snapshot_records_its_stage_and_the_next_sync_clears_it() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    let base = client.base().unwrap();
    let start = reply(json!({
        "account": client.account().unwrap().id.to_string(),
        "scope": "cloud_snapshot", "through": 0, "counts": [],
        "content_sync": 1, "export_id": "aa".repeat(32), "expires_at": now_ms() + 60_000,
    }));
    let page = reply(json!({"entries": [], "next_cursor": 0, "inventory_end": true}));
    let unavailable = Some(json!({
        "ok": false, "error": {"code": "UNAVAILABLE", "message": "private relay detail"}
    }));
    let server = scripted_relay(
        &mut client,
        vec![
            ("POST", format!("{base}/exports"), start.clone()),
            ("GET", format!("{base}/exports/*"), unavailable),
            ("GET", format!("{base}/exports/*"), page),
            (
                "POST",
                format!("{base}/exports/{}/close", "aa".repeat(32)),
                reply(json!({"closed":true})),
            ),
        ],
    )
    .await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        assert!(matches!(
            sync(&client.hold()).await,
            Err(Error::Unavailable(_))
        ));
        let failed = client.last_sync().unwrap().unwrap();
        assert_eq!(failed.error.as_deref(), Some("UNAVAILABLE"));
        assert_eq!(failed.stage, Some(SyncStage::ExportPage));
        assert_eq!(failed.succeeded_at(), None);
        assert!(
            !serde_json::to_string(&failed)
                .unwrap()
                .contains("private relay detail")
        );
        assert_eq!(client.workspace.store.meta::<u64>(SNAPSHOT).unwrap(), None);
        let config = client.config.clone();
        drop(client);
        let mut client = Client::open(config, &dir.0, None).unwrap();
        client.keys = Some(client.workspace.unlock(&crate::testing::SECRET).unwrap());
        client.load_root().await.unwrap();
        crate::testing::warm(&mut client);
        let report = sync(&client.hold()).await.unwrap();
        assert_eq!(report.export_pages, 1);
        assert_eq!(
            (report.sent, report.pending, report.downloaded_bytes),
            (0, 0, 0)
        );
        let recovered = client.last_sync().unwrap().unwrap();
        assert_eq!(recovered.error, None);
        assert_eq!(recovered.stage, None);
        assert_eq!(recovered.succeeded_at(), Some(recovered.at));
        assert_eq!(
            client.workspace.store.meta::<u64>(SNAPSHOT).unwrap(),
            Some(0)
        );
        server.await.unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn saved_sync_status_without_a_stage_remains_readable() {
    let last: LastSync = serde_json::from_value(json!({"at": 42, "error": "UNAVAILABLE"})).unwrap();
    assert_eq!(last.stage, None);
    assert_eq!(last.succeeded_at(), None);
    // A success recorded before `ok_at` was kept still counts.
    let last: LastSync = serde_json::from_value(json!({"at": 42, "error": null})).unwrap();
    assert_eq!(last.succeeded_at(), Some(42));
    let last: LastSync =
        serde_json::from_value(json!({"at": 50, "error": "UNAVAILABLE", "ok_at": 42})).unwrap();
    assert_eq!(last.succeeded_at(), Some(42));
}

#[test]
fn every_failure_has_an_automatic_retry_and_only_a_relay_cooldown_resists_waking_early() {
    let failed = |code: &str, failures, retry_at| LastSync {
        at: 1_000,
        error: Some(code.into()),
        failures,
        retry_at,
        ..LastSync::default()
    };
    // Records written before every failure carried a retry time.
    for (failures, delay) in [(1, 15), (2, 30), (3, 60), (9, 60)] {
        assert_eq!(
            failed("INTEGRITY_FAILED", failures, None).automatic_at(),
            1_000 + delay * 60_000
        );
    }
    assert_eq!(failed("UNAVAILABLE", 1, None).automatic_at(), 6_000);
    assert_eq!(failed("UNAVAILABLE", 9, None).automatic_at(), 301_000);
    assert_eq!(failed("UNAVAILABLE", 9, Some(7)).automatic_at(), 7);

    let dir = TempDir::new();
    let client = unlocked(&dir.0, false, None);
    assert!(!retry_early(&client, RetryCause::Unlock).unwrap());
    let later = now_ms() + 3_600_000;
    let cases = [
        ("UNAVAILABLE", true, true),
        ("NETWORK_UNAVAILABLE", true, true),
        ("INTEGRITY_FAILED", false, true),
        ("AUTH_REQUIRED", false, true),
        ("SYNC_BUSY", false, false),
    ];
    for (code, network, unlock) in cases {
        for (cause, expected) in [(RetryCause::Network, network), (RetryCause::Unlock, unlock)] {
            let last = failed(code, 1, Some(later));
            client.workspace.store.set_meta(LAST_SYNC, &last).unwrap();
            assert_eq!(retry_early(&client, cause).unwrap(), expected, "{code}");
            let at = client.last_sync().unwrap().unwrap().automatic_at();
            assert_eq!(at <= now_ms(), expected, "{code}");
        }
    }
    let synced = LastSync {
        at: 1_000,
        ..LastSync::default()
    };
    client.workspace.store.set_meta(LAST_SYNC, &synced).unwrap();
    assert!(!retry_early(&client, RetryCause::Network).unwrap());
}

#[tokio::test]
async fn a_refused_version_waits_while_the_rest_of_the_queue_moves() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    let refused = client.vault_create("note", &item("refused")).unwrap();
    client
        .vault_edit(&refused.id, None, &item("refused again"))
        .unwrap();
    client.vault_create("note", &item("accepted")).unwrap();
    let rows = ordered(client.workspace.store.objects_in(LOCAL).unwrap()).unwrap();
    let base = client.base().unwrap();
    let job_replies = |client: &Client, row: &ObjectRow, answer: Option<serde_json::Value>| {
        let mut job: ContentJob = match client.workspace.store.job(&row.key).unwrap() {
            Some(job) => job,
            None => {
                let record = record(row).unwrap();
                let file = client.version_file(&record).unwrap();
                client
                    .prepare_job(&record, file.as_ref(), now_ms())
                    .unwrap()
            }
        };
        let was_dispatched = job.dispatch.is_some();
        job.vault.done = true;
        client.workspace.store.set_job(&row.key, &job).unwrap();
        let status = format!("{base}/operations/{}", hex::encode(*job.request_id));
        if was_dispatched {
            vec![
                ("GET", status, reply(json!({"found": false}))),
                ("POST", format!("{base}/vault"), answer),
            ]
        } else {
            vec![("POST", format!("{base}/vault"), answer)]
        }
    };
    let accepted = |row: &ObjectRow| {
        reply(
            json!({"revision_id": row.revision, "head": row.revision, "conflict": false, "tombstone": false}),
        )
    };
    let too_large = Some(json!({"ok": false, "error": {"code": "TOO_LARGE"}}));
    let mut replies = Vec::new();
    for row in &rows {
        match row.item == refused.id {
            true if row.revision == refused.revision => {
                replies.extend(job_replies(&client, row, too_large.clone()));
            }
            true => {}
            false => replies.extend(job_replies(&client, row, accepted(row))),
        }
    }
    let server = scripted_relay(&mut client, replies).await;
    assert_eq!(push(&client.hold()).await.unwrap(), (1, 0));
    server.await.unwrap();
    // Both versions of the refused item wait; the other item went out.
    assert_eq!(client.workspace.store.count_in(LOCAL).unwrap(), 2);
    let held = held_uploads(&client).unwrap();
    assert_eq!(held[&refused.id].code, "REQUEST_TOO_LARGE");
    assert_eq!(held[&refused.id].attempts, 1);
    assert!(held[&refused.id].retry_at > now_ms() + 14 * 60_000);
    assert_eq!(
        upload_error(&mut client).unwrap().as_deref(),
        Some("REQUEST_TOO_LARGE")
    );
    // Still cooling: nothing is sent, so nothing needs a relay.
    assert_eq!(push(&client.hold()).await.unwrap(), (0, 0));
    // A failure a second time waits longer.
    let mut due = held;
    due.get_mut(&refused.id).unwrap().retry_at = 0;
    set_held_uploads(&client, &due).unwrap();
    let rows = ordered(client.workspace.store.objects_in(LOCAL).unwrap()).unwrap();
    let replies = job_replies(&client, &rows[0], too_large.clone());
    let server = scripted_relay(&mut client, replies).await;
    assert_eq!(push(&client.hold()).await.unwrap(), (0, 0));
    server.await.unwrap();
    let held = held_uploads(&client).unwrap();
    assert_eq!(held[&refused.id].attempts, 2);
    assert!(held[&refused.id].retry_at > now_ms() + 29 * 60_000);
    // A manual retry sends it at once, and acceptance releases the item.
    retry_uploads(&mut client).unwrap();
    assert!(held_uploads(&client).unwrap().is_empty());
    let mut replies = job_replies(&client, &rows[0], accepted(&rows[0]));
    replies.extend(job_replies(&client, &rows[1], accepted(&rows[1])));
    let server = scripted_relay(&mut client, replies).await;
    assert_eq!(push(&client.hold()).await.unwrap(), (2, 0));
    server.await.unwrap();
    assert_eq!(client.workspace.store.count_in(LOCAL).unwrap(), 0);
    assert!(upload_error(&mut client).unwrap().is_none());
}

#[tokio::test]
async fn a_large_push_continues_after_a_committed_revisions_reply_is_lost() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    for i in 0..300 {
        client
            .vault_create("note", &item(&format!("item {i}")))
            .unwrap();
    }
    let rows = ordered(client.workspace.store.objects_in(LOCAL).unwrap()).unwrap();
    let base = client.base().unwrap();
    let mut replies = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let mut job: ContentJob = client.workspace.store.job(&row.key).unwrap().unwrap();
        job.vault.done = true;
        client.workspace.store.set_job(&row.key, &job).unwrap();
        let status = format!("{base}/operations/{}", hex::encode(*job.request_id));
        let verdict = json!({"revision_id": row.revision, "head": row.revision, "conflict": false, "tombstone": false});
        if i == 150 {
            replies.push(("POST", format!("{base}/vault"), None));
            replies.push((
                "GET",
                status,
                reply(json!({"found": true, "result": verdict})),
            ));
        } else {
            replies.push(("POST", format!("{base}/vault"), reply(verdict)));
        }
    }
    let server = scripted_relay(&mut client, replies).await;
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        assert_eq!(push(&client.hold()).await.unwrap(), (300, 0));
        let bodies = server.await.unwrap();
        // Exactly one POST per version, even when its acknowledgement was lost.
        assert_eq!(bodies.iter().filter(|b| !b.is_empty()).count(), 300);
    })
    .await
    .unwrap();
    assert_eq!(client.workspace.store.count_in(LOCAL).unwrap(), 0);
    assert_eq!(client.workspace.store.count_in(SYNCED).unwrap(), 300);
    assert!(
        client
            .workspace
            .store
            .jobs::<ContentJob>()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn persistent_revision_failure_keeps_the_same_command_and_pending_jobs() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    for title in ["first", "second"] {
        client.vault_create("note", &item(title)).unwrap();
    }
    let row = ordered(client.workspace.store.objects_in(LOCAL).unwrap())
        .unwrap()
        .remove(0);
    let mut job: ContentJob = client.workspace.store.job(&row.key).unwrap().unwrap();
    job.vault.done = true;
    client.workspace.store.set_job(&row.key, &job).unwrap();
    let base = client.base().unwrap();
    let status = format!("{base}/operations/{}", hex::encode(*job.request_id));
    let replies = vec![
        ("POST", format!("{base}/vault"), None),
        ("GET", status, reply(json!({"found": false}))),
        ("POST", format!("{base}/vault"), None),
    ];
    let server = scripted_relay(&mut client, replies).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        assert_eq!(push(&client.hold()).await, Err(Error::ExecutionUnknown));
        let bodies = server.await.unwrap();
        assert_eq!(bodies[0], bodies[2]);
    })
    .await
    .unwrap();
    let pending: ContentJob = client.workspace.store.job(&row.key).unwrap().unwrap();
    assert_eq!(pending.request_id, job.request_id);
    assert!(pending.dispatch.is_some());
    assert_eq!(client.workspace.store.count_in(LOCAL).unwrap(), 2);
}

#[tokio::test]
async fn a_legacy_upload_without_progress_checks_the_existing_reservation() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    client.vault_create("note", &item("resume")).unwrap();
    let row = client.workspace.store.objects_in(LOCAL).unwrap().remove(0);
    let store = &client.workspace.store;
    let job: ContentJob = store.job(&row.key).unwrap().unwrap();
    // Old clients could reserve a plan and stop before recording the first PUT.
    let mut legacy: BTreeMap<String, cbor2::Value> = store.job(&row.key).unwrap().unwrap();
    let Some(cbor2::Value::Map(fields)) = legacy.get_mut("vault") else {
        panic!("missing vault upload");
    };
    fields.retain(|(k, _)| matches!(k.as_text(), Some("plan" | "manifest" | "sent" | "done")));
    store.set_job(&row.key, &legacy).unwrap();

    let plan = job.vault.plan;
    let path = format!("{}/uploads/{}", client.base().unwrap(), plan.upload_id);
    let busy = Some(json!({"ok":false,"error":{"code":"SYNC_BUSY","retry_after_ms":90_000}}));
    let server = scripted_relay(&mut client, vec![("GET", path, busy)]).await;
    let result = send_upload(&client.hold(), &row.key, &record(&row).unwrap(), false).await;
    server.await.unwrap();
    assert_eq!(result, Err(crate::transport::busy(90_000)));
}

#[tokio::test]
async fn upload_retry_reconciles_a_lost_finalize_and_stops_on_persistent_failure() {
    for committed in [true, false] {
        let dir = TempDir::new();
        let mut client = unlocked(&dir.0, false, None);
        client.vault_create("note", &item("upload")).unwrap();
        let row = client.workspace.store.objects_in(LOCAL).unwrap().remove(0);
        let record = record(&row).unwrap();
        let mut job: ContentJob = client.workspace.store.job(&row.key).unwrap().unwrap();
        job.vault.sent = job.vault.plan.chunks.len() as u64;
        client.workspace.store.set_job(&row.key, &job).unwrap();
        let base = client.base().unwrap();
        let path = format!("{base}/uploads/{}", job.vault.plan.upload_id);
        let staging = reply(json!({"status": "staging", "plan": job.vault.plan}));
        let mut replies = vec![
            ("GET", path.clone(), staging.clone()),
            ("PUT", format!("{path}/chunks/manifest"), reply(json!({}))),
            ("POST", format!("{base}/uploads/finalize"), None),
        ];
        if committed {
            replies.push((
                "GET",
                path,
                reply(json!({"status": "committed", "plan": job.vault.plan})),
            ));
        } else {
            replies.extend([
                ("GET", path.clone(), staging),
                ("PUT", format!("{path}/chunks/manifest"), reply(json!({}))),
                ("POST", format!("{base}/uploads/finalize"), None),
            ]);
        }
        let server = scripted_relay(&mut client, replies).await;
        client.cloud.disable_upload_urls();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let result = send_upload(&client.hold(), &row.key, &record, false).await;
            assert_eq!(
                result,
                if committed {
                    Ok(())
                } else {
                    Err(Error::ExecutionUnknown)
                }
            );
            server.await.unwrap();
        })
        .await
        .unwrap();
        let kept: ContentJob = client.workspace.store.job(&row.key).unwrap().unwrap();
        assert_eq!(kept.vault.plan, job.vault.plan);
        assert_eq!(kept.vault.sent, job.vault.sent);
        assert_eq!(kept.vault.done, committed);
        assert_eq!(client.workspace.store.count_in(LOCAL).unwrap(), 1);
    }
}

#[tokio::test]
async fn a_locked_resident_sync_keeps_its_cursor_without_fetching_content() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, true, None);
    client.workspace.store.set_meta(SNAPSHOT, &42u64).unwrap();
    client.lock();
    crate::testing::warm(&mut client);
    let snapshot = &mut client.security.as_mut().unwrap().snapshot;
    snapshot.content_root_generation = 4;
    snapshot.content_root_digest = Some(Hash::new([8; 32]));
    // All endpoints are unreachable. With no pending writes, a locked
    // pass neither fetches the new root nor changes its last verified cursor.
    let report = sync(&client.hold()).await.unwrap();
    assert_eq!((report.through, report.revisions, report.sent), (42, 0, 0));
    assert!(client.keys.is_none() && client.root.is_none());
    assert_eq!(client.last_sync().unwrap().unwrap().error, None);
}

#[tokio::test]
async fn a_sync_response_cannot_follow_a_lock_and_reopen_of_the_same_account() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    let h = client.hold();
    let generation = h.with(|c| Ok(c.session_generation)).await.unwrap();
    let old = SyncSession { h: &h, generation };
    h.with(|c| {
        c.lock();
        c.keys = Some(c.workspace.unlock(&crate::testing::SECRET)?);
        c.root = Some(crate::root::RootKeys::single(1, [5; 32]));
        Ok(())
    })
    .await
    .unwrap();
    let empty = Snapshot {
        through: 0,
        plans: vec![],
        revisions: vec![],
    };
    assert_eq!(old.with(|c| c.apply(&empty)).await, Err(Error::Locked));
    h.with(|c| {
        assert_eq!(c.status()?.state, "unlocked");
        assert_eq!(c.workspace.store.meta::<u64>(SNAPSHOT)?, None);
        // A new pass under this unlock can apply the same valid response.
        c.apply(&empty)
    })
    .await
    .unwrap();
}

/// The relay's rules over vault revisions, in memory: a revision whose base
/// is not the head is stored as a conflict copy, unless a reset abandoned the
/// head; a tombstone needs the head as its base; a deleted item takes only an
/// explicit restore.
#[derive(Default)]
pub(super) struct Relay {
    through: u64,
    plans: Vec<UploadPlan>,
    revisions: Vec<(Revision, bool)>,
    heads: BTreeMap<String, String>,
    tombstones: BTreeMap<String, bool>,
    chunks: BTreeMap<String, Vec<u8>>,
    /// The root generation whose reset abandoned everything sealed before it.
    reset: u64,
}

impl Relay {
    /// Take the client's local versions, parents first, and settle each.
    pub(super) fn accept(&mut self, client: &mut Client) -> (usize, usize) {
        let (mut sent, mut refused) = (0, 0);
        let rows = ordered(client.workspace.store.objects_in(LOCAL).unwrap()).unwrap();
        for row in rows {
            let state = client
                .workspace
                .store
                .object(&row.key)
                .unwrap()
                .unwrap()
                .state;
            if state != LOCAL {
                continue;
            }
            let job: ContentJob = client.workspace.store.job(&row.key).unwrap().unwrap();
            let found = record(&row).unwrap();
            for upload in job.file.iter().chain([&job.vault]) {
                for chunk in &upload.plan.chunks {
                    let bytes = client
                        .workspace
                        .store
                        .chunk(&chunk.digest)
                        .unwrap()
                        .unwrap();
                    self.chunks.insert(chunk.digest.clone(), bytes);
                }
                self.chunks.insert(
                    upload.plan.manifest_digest.clone(),
                    upload.manifest.to_vec(),
                );
                self.plans.push(upload.plan.clone());
                self.through += 1;
            }
            let head = self.heads.get(&found.id).cloned();
            let deleted = head.as_ref().is_some_and(|h| self.tombstones[h]);
            let refuse = found
                .parent
                .as_ref()
                .is_some_and(|p| !self.tombstones.contains_key(p))
                || match deleted {
                    true => !(job.restore && found.parent == head && !found.tombstone),
                    false => job.restore,
                }
                || (found.tombstone && found.parent != head);
            if refuse {
                client.block(&row.key).unwrap();
                refused += 1;
                continue;
            }
            let abandoned = head.as_ref().is_some_and(|head| {
                self.plans
                    .iter()
                    .any(|p| p.version_id == *head && p.root_generation < self.reset)
            });
            let conflict = !abandoned && head != found.parent;
            self.tombstones
                .insert(found.revision.clone(), found.tombstone);
            if !conflict {
                self.heads.insert(found.id.clone(), found.revision.clone());
            }
            self.revisions.push((
                Revision {
                    item_id: found.id.clone(),
                    revision_id: found.revision.clone(),
                    base_revision: found.parent.clone(),
                    upload_id: (!found.tombstone).then(|| job.vault.plan.upload_id.clone()),
                    tombstone: found.tombstone,
                    restore: job.restore,
                },
                conflict,
            ));
            self.through += 1;
            let verdict = json!({
                "cursor": self.through,
                "revision_id": found.revision,
                "head": if conflict { head.unwrap() } else { found.revision.clone() },
                "conflict": conflict,
                "tombstone": found.tombstone,
            });
            client.settle(&row.key, &verdict).unwrap();
            sent += 1;
        }
        (sent, refused)
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        Snapshot {
            through: self.through,
            plans: self.plans.clone(),
            revisions: self.revisions.clone(),
        }
    }

    /// What a pull hands the client once the chunks are cached.
    pub(super) fn cache(&self, client: &Client) -> Result<()> {
        for (digest, bytes) in &self.chunks {
            client.workspace.store.put_chunk(digest, bytes)?;
        }
        Ok(())
    }

    pub(super) fn deliver(&self, client: &mut Client) -> Result<usize> {
        self.cache(client)?;
        client.apply(&self.snapshot())
    }
}

fn titles(client: &Client, trash: bool) -> Vec<String> {
    client
        .vault_list(&Filter {
            trash,
            ..Filter::default()
        })
        .unwrap()
        .into_iter()
        .map(|e| e.item.title)
        .collect()
}

/// An account whose history before root generation `reset` was abandoned.
fn reset_security(reset: u64) -> crate::account::Security {
    let mut security = crate::testing::security(3, BTreeMap::new());
    security.snapshot.content_root_generation = reset;
    security.pq = Some(dmsg_types::user::PqSnapshot {
        schema: 1,
        account_id: security.snapshot.account_id,
        home_user: security.snapshot.home_user,
        security_epoch: 3,
        content_root_generation: reset,
        pq_keys_root: dmsg_protocol::pq_keys_root(&BTreeMap::new()),
        pq_lock: true,
        pq_root_strict: true,
        pq_since_generation: Some(reset),
        offline_recovery_digest: None,
        content_root_reset_generation: Some(reset),
    });
    security
}

#[test]
fn reset_workspace_syncs_new_content_past_abandoned_history() {
    let (old_dir, new_dir, reader_dir) = (TempDir::new(), TempDir::new(), TempDir::new());
    let mut old = unlocked(&old_dir.0, false, None);
    let mut new = unlocked(&new_dir.0, false, None);
    let mut reader = unlocked(&reader_dir.0, false, None);
    let mut relay = Relay::default();
    old.vault_create("note", &item("abandoned")).unwrap();
    assert_eq!(relay.accept(&mut old), (1, 0));
    for c in [&mut new, &mut reader] {
        c.root = Some(crate::root::RootKeys::single(2, [8; 32]));
    }
    new.vault_create("note", &item("after reset")).unwrap();
    assert_eq!(relay.accept(&mut new), (1, 0));
    assert_eq!(relay.deliver(&mut reader), Err(Error::RecoveryIncomplete));
    reader.security = Some(reset_security(2));
    assert_eq!(relay.deliver(&mut reader), Ok(1));
    assert_eq!(titles(&reader, false), ["after reset"]);
    assert_eq!(
        reader.workspace.store.meta::<u64>(pull::CURSOR).unwrap(),
        Some(relay.through)
    );
}

#[test]
fn a_key_ring_restarted_after_a_reset_reaches_other_devices() {
    let (old_dir, new_dir, reader_dir) = (TempDir::new(), TempDir::new(), TempDir::new());
    let mut old = unlocked(&old_dir.0, false, None);
    let mut new = unlocked(&new_dir.0, false, None);
    let mut reader = unlocked(&reader_dir.0, false, None);
    let mut relay = Relay::default();
    old.ensure_email_key_ring(false).unwrap();
    assert_eq!(relay.accept(&mut old), (1, 0));
    relay.reset = 2;
    for c in [&mut new, &mut reader] {
        c.root = Some(crate::root::RootKeys::single(2, [8; 32]));
        c.security = Some(reset_security(2));
    }

    // The ring has one fixed item ID, and its abandoned version is still the
    // relay's head.
    let (ring, _) = new.ensure_email_key_ring(false).unwrap();
    assert_eq!(relay.accept(&mut new), (1, 0));
    for c in [&mut reader, &mut new] {
        relay.deliver(c).unwrap();
        assert_eq!(c.email_key_record().unwrap().as_ref(), Some(&ring));
        assert!(
            c.workspace
                .store
                .conflicts(crate::email::EMAIL_KEY_KIND)
                .unwrap()
                .is_empty()
        );
    }
}

#[cfg(feature = "desktop")]
#[test]
fn partial_legacy_history_syncs_with_its_encrypted_parts_to_another_device() {
    use crate::legacy::{Archive, Offer};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

    let (da, db) = (TempDir::new(), TempDir::new());
    let (mut a, mut b) = (unlocked(&da.0, false, None), unlocked(&db.0, false, None));
    let vectors = crate::vectors::load("legacy-v1.json");
    let transfer = &vectors["transfer"];
    let offer: Offer = serde_json::from_value(transfer["offer"].clone()).unwrap();
    let seed = hex::decode(transfer["seed_hex"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let opened = crate::legacy::open_transfer(
        &URL_SAFE_NO_PAD
            .decode(transfer["file_b64"].as_str().unwrap())
            .unwrap(),
        &offer,
        &seed,
        transfer["now"].as_u64().unwrap(),
    )
    .unwrap();
    let archive = Archive::decode(&opened.plain).unwrap();
    let checked = crate::legacy::verify(&archive);
    assert!(checked.partial);
    let id = a
        .keep_archive(
            &opened.plain,
            &archive,
            &crate::codec::hex_sha256(&opened.plain),
            checked.gaps.len(),
        )
        .unwrap();
    let mut relay = Relay::default();
    assert_eq!(relay.accept(&mut a), (2, 0));
    relay.deliver(&mut b).unwrap();
    let report = b.legacy_report(&id, 0, 100).unwrap();
    assert_eq!(report["stage"], "partial");
    assert_eq!(report["synced"], true);
    assert_eq!(report["total_messages"], 4);
    assert_eq!(
        b.legacy_channels().unwrap()["channels"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let removed = "nvdn4-5qaaa-aaaaj-qa4pq-cai/channel/1";
    a.legacy_delete_channel(&id, removed).unwrap();
    assert_eq!(relay.accept(&mut a), (3, 0));
    relay.deliver(&mut b).unwrap();
    let history = b.legacy_channels().unwrap();
    assert_eq!(history["channels"].as_array().unwrap().len(), 1);
    assert!(history["errors"].as_array().unwrap().is_empty());
    let report = b.legacy_report(&id, 0, 100).unwrap();
    assert_eq!(report["total_messages"], 0);
    assert_eq!(report["profile"]["name"], "Old Panda");
    assert_eq!(
        b.legacy_channel_report(&id, Some(removed), 0, 100).err(),
        Some(Error::NotFound)
    );
    a.legacy_delete_channel(&id, "nvdn4-5qaaa-aaaaj-qa4pq-cai/channel/2")
        .unwrap();
    assert_eq!(relay.accept(&mut a), (3, 0));
    relay.deliver(&mut b).unwrap();
    assert!(
        b.legacy_channels().unwrap()["channels"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn concurrent_edits_become_conflict_copies() {
    let (da, db) = (TempDir::new(), TempDir::new());
    let (mut a, mut b) = (unlocked(&da.0, false, None), unlocked(&db.0, false, None));
    let mut relay = Relay::default();
    let first = a.vault_create("note", &item("v1")).unwrap();
    assert_eq!(relay.accept(&mut a), (1, 0));
    relay.deliver(&mut b).unwrap();
    assert_eq!(titles(&b, false), ["v1"]);

    a.vault_edit(&first.id, None, &item("from a")).unwrap();
    let theirs = b.vault_edit(&first.id, None, &item("from b")).unwrap();
    assert_eq!(relay.accept(&mut a), (1, 0));
    // B pushes on a stale base: the relay keeps it as a conflict copy.
    assert_eq!(relay.accept(&mut b), (1, 0));
    relay.deliver(&mut b).unwrap();
    relay.deliver(&mut a).unwrap();
    for device in [&a, &b] {
        assert_eq!(titles(device, false), ["from a"]);
        let conflicts = device.vault_conflicts().unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].copy.revision, theirs.revision);
        assert_eq!(conflicts[0].copy.item.title, "from b");
        assert_eq!(device.status().unwrap().conflicts, 1);
    }

    // A adopts B's version; B learns the resolution from the new head.
    let key = format!("{}:{}", theirs.id, theirs.revision);
    a.vault_resolve(&key, &Keep::Theirs).unwrap();
    assert_eq!(relay.accept(&mut a), (1, 0));
    relay.deliver(&mut b).unwrap();
    relay.deliver(&mut a).unwrap();
    for device in [&a, &b] {
        assert_eq!(titles(device, false), ["from b"]);
        assert!(device.vault_conflicts().unwrap().is_empty());
    }
}

#[test]
fn a_tombstone_takes_only_an_explicit_restore() {
    let (da, db, dc) = (TempDir::new(), TempDir::new(), TempDir::new());
    let mut a = unlocked(&da.0, false, None);
    let mut b = unlocked(&db.0, false, None);
    let mut c = unlocked(&dc.0, false, None);
    let mut relay = Relay::default();
    let first = a.vault_create("note", &item("v1")).unwrap();
    relay.accept(&mut a);
    relay.deliver(&mut b).unwrap();
    relay.deliver(&mut c).unwrap();

    a.vault_delete(&first.id).unwrap();
    let late = b.vault_edit(&first.id, None, &item("late edit")).unwrap();
    let later = c.vault_edit(&first.id, None, &item("later edit")).unwrap();
    relay.accept(&mut a);
    // Pulled first, an older edit turns into a conflict copy, which the
    // relay then refuses against the tombstone.
    relay.deliver(&mut b).unwrap();
    assert!(titles(&b, false).is_empty());
    assert_eq!(titles(&b, true), ["v1"]);
    let key = format!("{}:{}", late.id, late.revision);
    let row = b.workspace.store.object(&key).unwrap().unwrap();
    assert_eq!((row.state.as_str(), row.conflict), (LOCAL, true));
    assert_eq!(b.vault_conflicts().unwrap().len(), 1);
    assert_eq!(relay.accept(&mut b), (0, 1));
    let row = b.workspace.store.object(&key).unwrap().unwrap();
    assert_eq!(row.state, BLOCKED);
    // Sent without a pull, it is refused the same way.
    assert_eq!(relay.accept(&mut c), (0, 1));
    let refused = format!("{}:{}", later.id, later.revision);
    let row = c.workspace.store.object(&refused).unwrap().unwrap();
    assert_eq!((row.state.as_str(), row.conflict), (BLOCKED, true));
    relay.deliver(&mut c).unwrap();
    assert_eq!(titles(&c, true), ["v1"]);
    assert_eq!(c.vault_conflicts().unwrap().len(), 1);

    // Adopting the late edit restores the item explicitly.
    let restored = b.vault_resolve(&key, &Keep::Theirs).unwrap();
    assert!(!restored.deleted);
    assert_eq!(relay.accept(&mut b), (1, 0));
    relay.deliver(&mut a).unwrap();
    assert_eq!(titles(&a, false), ["late edit"]);
}

#[test]
fn local_edits_on_the_relay_head_stay() {
    let (da, db) = (TempDir::new(), TempDir::new());
    let (mut a, mut b) = (unlocked(&da.0, false, None), unlocked(&db.0, false, None));
    let mut relay = Relay::default();
    let first = a.vault_create("note", &item("v1")).unwrap();
    relay.accept(&mut a);
    relay.deliver(&mut b).unwrap();
    let edit = b.vault_edit(&first.id, None, &item("pending")).unwrap();
    relay.deliver(&mut b).unwrap();
    assert_eq!(b.vault_show(&first.id).unwrap().revision, edit.revision);
    assert_eq!(b.status().unwrap().pending_sync, 1);
    assert_eq!(relay.accept(&mut b), (1, 0));
    relay.deliver(&mut a).unwrap();
    assert_eq!(titles(&a, false), ["pending"]);
}

#[test]
fn rollback_and_omission_are_refused() {
    let (da, db) = (TempDir::new(), TempDir::new());
    let (mut a, mut b) = (unlocked(&da.0, false, None), unlocked(&db.0, false, None));
    let mut relay = Relay::default();
    a.vault_create("note", &item("v1")).unwrap();
    a.vault_create("note", &item("v2")).unwrap();
    relay.accept(&mut a);
    relay.deliver(&mut b).unwrap();

    let mut older = relay.snapshot();
    older.through -= 1;
    assert_eq!(b.apply(&older).err(), Some(Error::IntegrityFailed));
    let mut dropped = relay.snapshot();
    dropped.revisions.pop();
    assert_eq!(b.apply(&dropped).err(), Some(Error::IntegrityFailed));
    let mut missing = relay.snapshot();
    missing.plans.pop();
    assert_eq!(b.apply(&missing).err(), Some(Error::RecoveryIncomplete));
    assert_eq!(titles(&b, false).len(), 2);
}

#[test]
fn a_diverged_branch_is_one_conflict() {
    let (da, db) = (TempDir::new(), TempDir::new());
    let (mut a, mut b) = (unlocked(&da.0, false, None), unlocked(&db.0, false, None));
    let mut relay = Relay::default();
    let first = a.vault_create("note", &item("v1")).unwrap();
    relay.accept(&mut a);
    relay.deliver(&mut b).unwrap();
    a.vault_edit(&first.id, None, &item("from a")).unwrap();
    b.vault_edit(&first.id, None, &item("b one")).unwrap();
    let tip = b.vault_edit(&first.id, None, &item("b two")).unwrap();
    relay.accept(&mut a);
    relay.deliver(&mut b).unwrap();
    assert_eq!(titles(&b, false), ["from a"]);
    let conflicts = b.vault_conflicts().unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].copy.revision, tip.revision);
    assert_eq!(relay.accept(&mut b), (2, 0));
    relay.deliver(&mut a).unwrap();
    assert_eq!(a.vault_conflicts().unwrap().len(), 1);
    // Keeping A's version settles the whole branch everywhere.
    let key = format!("{}:{}", tip.id, tip.revision);
    let kept = a.vault_resolve(&key, &Keep::Current).unwrap();
    assert_eq!(kept.item.title, "from a");
    assert_eq!(kept.item.resolved_conflicts.as_ref().unwrap().len(), 2);
    relay.accept(&mut a);
    relay.deliver(&mut b).unwrap();
    for device in [&a, &b] {
        assert!(device.vault_conflicts().unwrap().is_empty());
        assert_eq!(device.status().unwrap().conflicts, 0);
        assert_eq!(titles(device, false), ["from a"]);
    }
}

#[test]
fn collection_keeps_what_a_pull_or_an_upload_needs() {
    let (da, db) = (TempDir::new(), TempDir::new());
    let (mut a, mut b) = (unlocked(&da.0, false, None), unlocked(&db.0, false, None));
    let mut relay = Relay::default();
    a.vault_create("note", &item("note")).unwrap();
    relay.accept(&mut a);
    relay.deliver(&mut b).unwrap();

    // B has an unsent edit, a cached attachment and two channel uploads,
    // one of them lapsed.
    b.vault_create("note", &item("unsent")).unwrap();
    let put = |client: &Client, bytes: &[u8]| {
        let digest = hex::encode(*sha256(bytes));
        client.workspace.store.put_chunk(&digest, bytes).unwrap();
        digest
    };
    let cached = put(&b, b"a cached attachment");
    let (live, lapsed) = (put(&b, b"an envelope"), put(&b, b"a lapsed envelope"));
    let now = now_ms();
    let plan = |digest: &str, expires_at: u64| UploadPlan {
        management: None,
        upload_id: random_hex(),
        object_id: random_hex(),
        version_id: random_hex(),
        root_generation: 1,
        epoch: 1,
        control_head: Some(random_hex()),
        kind: "envelopes".into(),
        chunks: vec![ChunkRef {
            digest: digest.into(),
            size: 11,
        }],
        manifest_digest: random_hex(),
        manifest_size: 1,
        expires_at,
    };
    b.hold_uploads([&plan(&live, now + 60_000), &plan(&lapsed, now - 1)])
        .unwrap();
    assert_eq!(b.collect_chunks(now).unwrap(), 2);
    let has = |digest: &str| b.workspace.store.has_chunk(digest).unwrap();
    assert!(relay.chunks.keys().all(|d| has(d)));
    assert!(has(&live));
    assert!(!has(&cached) && !has(&lapsed));
    assert_eq!(b.collect_chunks(now).unwrap(), 0);
    // The unsent edit still uploads, and A reads it.
    assert_eq!(relay.accept(&mut b), (1, 0));
    relay.deliver(&mut a).unwrap();
    assert!(titles(&a, false).contains(&"unsent".to_string()));
}

#[test]
fn snapshot_entries_verify_against_the_evidence_of_their_epoch() {
    use crate::testing::{account, device, security, signed};
    use candid::Principal;

    const REVISION: &str = "dmsg/vault/revision/v1";
    type Payload = BTreeMap<String, String>;
    let trust = Trust::new(
        vec![Principal::from_slice(&[1])],
        "https://dmsg.test/u/".into(),
        vec![],
    );
    let id = account().id;
    let (a, active) = device(1, None);
    let cose = signed(1, 3, REVISION);
    let entry = json!({ "security_epoch": 3 });
    let mut epochs = BTreeMap::new();
    let verify = |epochs: &mut BTreeMap<u64, Security>, page: &Json, entry: &Json| {
        verify_signed_entry::<Payload>(&trust, &id, epochs, page, entry, &cose, REVISION, 20)
    };
    // An epoch with no evidence on the page, or evidence that does not check,
    // verifies nothing.
    assert_eq!(
        verify(&mut epochs, &json!({}), &entry).unwrap_err(),
        Error::IntegrityFailed
    );
    let foreign = json!({ "security": { "3": {
        "evidence": { "schema": 1, "canister": "aaaaa-aa", "certificate": "", "entries": [] },
        "stored_at": 15,
    } } });
    assert_eq!(
        verify(&mut epochs, &foreign, &entry).unwrap_err(),
        Error::IntegrityFailed
    );
    assert!(epochs.is_empty());
    // An epoch checked once in a pull is not checked again: its devices
    // decide, whatever the account has today.
    epochs.insert(3, security(3, BTreeMap::from([(a, active.clone())])));
    assert_eq!(verify(&mut epochs, &json!({}), &entry).unwrap()["by"], "1");
    // An entry that names another epoch than its command's, or none.
    epochs.insert(4, security(4, BTreeMap::from([(a, active)])));
    assert_eq!(
        verify(&mut epochs, &json!({}), &json!({ "security_epoch": 4 })).unwrap_err(),
        Error::IntegrityFailed
    );
    assert_eq!(
        verify(&mut epochs, &json!({}), &json!({})).unwrap_err(),
        Error::IntegrityFailed
    );
}

#[tokio::test]
async fn verified_attachment_survives_account_collection_and_offline_reopen() {
    use crate::channel_log::{ChannelType, Genesis, start};
    use crate::files::BlobStore;
    let dir = TempDir::new();
    let root = dir.path("workspace");
    let mut c = unlocked(&root, false, None);
    let path = dir.path("offline.txt");
    let plain = b"cached attachment survives vault sync";
    std::fs::write(&path, plain).unwrap();
    let imported = c
        .files_import(&path, "root", false, &mut |_, _| {})
        .unwrap();
    let (_, _, file) = c.library_manifest(&imported.file.id, None).unwrap();
    let channel = "ab".repeat(32);
    let author = c.account().unwrap().id.to_string();
    let mut ledger = start(
        &Genesis {
            channel_id: channel.clone(),
            nonce: "cd".repeat(32),
            kind: ChannelType::Collaboration,
        },
        &author,
        &"ef".repeat(32),
    )
    .unwrap();
    ledger.epoch = 1;
    let (reference, upload) = c
        .prepare_upload(&channel, &ledger, &file, c.blobs().unwrap())
        .unwrap();
    for chunk in &file.chunks {
        c.workspace
            .store
            .put_chunk(
                &chunk.digest,
                &c.blobs().unwrap().chunk(&chunk.digest).unwrap().unwrap(),
            )
            .unwrap();
    }
    c.keep_attachment(
        &channel,
        &reference,
        &author,
        &upload.plan,
        &upload.manifest,
    )
    .unwrap();
    c.workspace
        .put_private(c.keys().unwrap(), "test-attachment", &reference)
        .unwrap();
    c.collect_chunks(upload.plan.expires_at + 1).unwrap();
    assert!(c.workspace.store.has_chunk(&file.chunks[0].digest).unwrap());
    drop(c);
    let mut c = Client::open(crate::testing::config(false), &root, None).unwrap();
    c.keys = Some(c.workspace.unlock(&crate::testing::SECRET).unwrap());
    c.load_root().await.unwrap();
    let reference = c
        .workspace
        .private(c.keys().unwrap(), "test-attachment")
        .unwrap()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    crate::testing::relay_to(
        &mut c,
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    let opened = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        crate::channel::fetch_file(&c.hold(), &channel, &reference, &author),
    )
    .await
    .expect("cached attachment never waits on the network")
    .unwrap();
    let mut bytes = Vec::new();
    crate::files::read_file(&c.workspace.store, &opened, MAX_FILE, Some(&mut bytes)).unwrap();
    assert_eq!(bytes, plain);
    let status = c.cache_status().unwrap();
    assert!(
        status["domains"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["kind"] == "attachments" && d["sealed_bytes"].as_u64().unwrap() > 0)
    );
    c.workspace
        .put_private(c.keys().unwrap(), "lib-cloud-cursor", &42u64)
        .unwrap();
    c.workspace
        .put_private(c.keys().unwrap(), "lib-cloud-observed", &42u64)
        .unwrap();
    c.cache_clear().unwrap();
    assert!(!c.workspace.store.has_chunk(&file.chunks[0].digest).unwrap());
    assert!(
        c.workspace
            .store
            .sealed_keys("channel-file:")
            .unwrap()
            .is_empty()
    );
    assert!(
        c.workspace
            .store
            .sealed_keys("lib-cloud")
            .unwrap()
            .is_empty()
    );
    assert_eq!(c.files_cloud_observation().unwrap()["complete"], false);
    // The user-imported copy is separately encrypted and is not cache data.
    let (_, _, kept) = c.library_manifest(&imported.file.id, None).unwrap();
    let mut kept_bytes = Vec::new();
    crate::files::read_file(c.blobs().unwrap(), &kept, MAX_FILE, Some(&mut kept_bytes)).unwrap();
    assert_eq!(kept_bytes, plain);
    c.lock();
    assert!(matches!(
        crate::channel::fetch_file(&c.hold(), &channel, &reference, &author).await,
        Err(Error::Locked)
    ));
}

#[test]
fn local_write_watermark_changes_on_edits_but_not_reads() {
    let dir = TempDir::new();
    let mut c = unlocked(&dir.0, false, None);
    let before = c.local_change().unwrap();
    c.vault_create("note", &item("offline edit")).unwrap();
    let after = c.local_change().unwrap();
    assert!(after > before);
    c.vault_list(&Filter::default()).unwrap();
    assert_eq!(c.local_change().unwrap(), after);
}

#[tokio::test]
async fn daily_reads_use_only_the_incremental_endpoint_and_never_advance_on_failure() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    client
        .apply(&Snapshot {
            through: 42,
            ..Snapshot::default()
        })
        .unwrap();
    let base = client.base().unwrap();
    let account = client.account().unwrap().id.to_string();
    let path = format!("{base}/content/changes?after=42&limit=100");
    let mut responses = vec![(
        "GET",
        path.clone(),
        Some(json!({"ok":false,"error":{"code":"SYNC_BUSY","retry_after_ms":90_000}})),
    )];
    for _ in 0..20 {
        responses.push(("GET", path.clone(), reply(json!({"content_sync":1,"account":account,"entries":[],"through":42,"next_cursor":42,"end":true}))));
        responses.push(projection_read(&account));
    }
    let server = scripted_relay(&mut client, responses).await;
    let error = sync(&client.hold()).await.unwrap_err();
    assert_eq!(crate::error_code(&error), "SYNC_BUSY");
    let failed = client.last_sync().unwrap().unwrap();
    assert_eq!(failed.retry_at, Some(failed.at + 90_000));
    assert_eq!(
        retry_uploads(&mut client).map_err(|e| crate::error_code(&e)),
        Err("SYNC_BUSY".into())
    );
    assert_eq!(
        client.workspace.store.meta::<u64>(pull::CURSOR).unwrap(),
        Some(42)
    );
    for _ in 0..20 {
        let report = sync(&client.hold()).await.unwrap();
        assert!(!report.full_snapshot);
        assert_eq!(
            (
                report.delta_pages,
                report.export_pages,
                report.downloaded_bytes,
                report.revisions
            ),
            (1, 0, 0, 0)
        );
    }
    server.await.unwrap();
}

#[tokio::test]
async fn storage_quota_pauses_uploads_but_keeps_daily_reads_and_local_work() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    client.apply(&Snapshot::default()).unwrap();
    let entry = client.vault_create("note", &item("keep my draft")).unwrap();
    let key = format!("{}:{}", entry.id, entry.revision);
    let mut job: ContentJob = client.workspace.store.job(&key).unwrap().unwrap();
    job.vault.done = true;
    client.workspace.store.set_job(&key, &job).unwrap();
    let base = client.base().unwrap();
    let account = client.account().unwrap().id.to_string();
    let page = reply(
        json!({"content_sync":1,"account":account,"through":0,"entries":[],"next_cursor":0,"end":true}),
    );
    let server = scripted_relay(
        &mut client,
        vec![
            (
                "GET",
                format!("{base}/content/changes?after=0&limit=100"),
                page.clone(),
            ),
            (
                "POST",
                format!("{base}/vault"),
                Some(json!({"ok":false,"error":{"code":"QUOTA_EXCEEDED"}})),
            ),
            projection_read(&account),
            (
                "GET",
                format!("{base}/operations/{}", hex::encode(*job.request_id)),
                reply(json!({"found":false})),
            ),
            (
                "GET",
                format!("{base}/content/changes?after=0&limit=100"),
                page,
            ),
        ],
    )
    .await;
    for _ in 0..2 {
        let report = sync(&client.hold()).await.unwrap();
        assert_eq!(report.upload_error.as_deref(), Some("QUOTA_EXCEEDED"));
        assert_eq!((report.pending, report.sent, report.delta_pages), (1, 0, 1));
        let status = client.last_sync().unwrap().unwrap();
        assert!(status.error.is_none() && status.succeeded_at().is_none());
        assert!(
            client
                .workspace
                .store
                .job::<ContentJob>(&key)
                .unwrap()
                .is_some()
        );
    }
    server.await.unwrap();
    observe_storage(&mut client, 0).unwrap();
    observe_storage(&mut client, 0).unwrap();
    assert!(
        client
            .workspace
            .store
            .meta::<String>(pull::UPLOAD_BLOCKED)
            .unwrap()
            .is_some()
    );
    observe_storage(&mut client, 1024).unwrap();
    assert!(
        client
            .workspace
            .store
            .meta::<String>(pull::UPLOAD_BLOCKED)
            .unwrap()
            .is_none()
    );
    client
        .workspace
        .store
        .set_meta(pull::UPLOAD_BLOCKED, &"QUOTA_EXCEEDED")
        .unwrap();
    retry_uploads(&mut client).unwrap();
    assert!(
        client
            .workspace
            .store
            .meta::<String>(pull::UPLOAD_BLOCKED)
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn upload_status_and_revision_busy_responses_do_not_trigger_immediate_retries() {
    for revision in [false, true] {
        let dir = TempDir::new();
        let mut client = unlocked(&dir.0, false, None);
        client.apply(&Snapshot::default()).unwrap();
        let entry = client
            .vault_create("note", &item("wait for the relay"))
            .unwrap();
        let key = format!("{}:{}", entry.id, entry.revision);
        let mut job: ContentJob = client.workspace.store.job(&key).unwrap().unwrap();
        let base = client.base().unwrap();
        let account = client.account().unwrap().id.to_string();
        let mut replies = vec![(
            "GET",
            format!("{base}/content/changes?after=0&limit=100"),
            reply(
                json!({"content_sync":1,"account":account,"through":0,"entries":[],"next_cursor":0,"end":true}),
            ),
        )];
        let busy = Some(json!({"ok":false,"error":{"code":"SYNC_BUSY","retry_after_ms":90_000}}));
        if revision {
            job.vault.done = true;
            client.workspace.store.set_job(&key, &job).unwrap();
            replies.push(("POST", format!("{base}/vault"), busy));
        } else {
            job.vault.fresh = false;
            client.workspace.store.set_job(&key, &job).unwrap();
            replies.push((
                "GET",
                format!("{base}/uploads/{}", job.vault.plan.upload_id),
                busy,
            ));
        }
        let server = scripted_relay(&mut client, replies).await;
        assert_eq!(
            crate::error_code(&sync(&client.hold()).await.unwrap_err()),
            "SYNC_BUSY"
        );
        let last = client.last_sync().unwrap().unwrap();
        assert_eq!(last.retry_at, Some(last.at + 90_000));
        assert_eq!(client.workspace.store.count_in(LOCAL).unwrap(), 1);
        assert_eq!(flush(&client.hold()).await.unwrap(), 0);
        server.await.unwrap();
    }
}

#[test]
fn requiring_a_recovery_baseline_keeps_the_rollback_floor_and_local_work() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    client
        .apply(&Snapshot {
            through: 42,
            ..Snapshot::default()
        })
        .unwrap();
    let entry = client.vault_create("note", &item("local draft")).unwrap();
    require_full(&mut client).unwrap();
    assert_eq!(
        client.workspace.store.meta::<u64>(pull::CURSOR).unwrap(),
        None
    );
    assert_eq!(
        client.workspace.store.meta::<u64>(SNAPSHOT).unwrap(),
        Some(42)
    );
    assert_eq!(client.workspace.store.count_in(LOCAL).unwrap(), 1);
    assert!(
        client
            .workspace
            .store
            .job::<ContentJob>(&format!("{}:{}", entry.id, entry.revision))
            .unwrap()
            .is_some()
    );
    assert_eq!(
        client.apply(&Snapshot {
            through: 41,
            ..Snapshot::default()
        }),
        Err(Error::IntegrityFailed)
    );
}

#[test]
fn incremental_sync_wire_vectors_match() {
    use crate::cloud::{Signer, sign_command, sign_http};
    use crate::codec::canonical;
    use url::Url;
    let seed = [7u8; 32];
    let device = Hash::new([8; 32]);
    let account = crate::testing::account();
    let request_id = "09".repeat(32);
    let deadline = 1_800_000_045_000u64;
    let signer = Signer {
        issuer: &account.issuer,
        device_id: device,
        security_epoch: 3,
        seed: &seed,
        expires_at: deadline,
    };
    let export_id = "0a".repeat(32);
    let commands: Vec<Json> = [
        ("dmsg/export/start/v1", json!({"export_id": export_id, "mode":"sync"}), format!("/v1/accounts/{}/exports", account.id)),
        ("dmsg/export/close/v1", json!({"export_id": export_id}), format!("/v1/accounts/{}/exports/{export_id}/close", account.id)),
    ].into_iter().map(|(action, payload, path)| {
        let cose = sign_command(&signer, action, &payload, &request_id, deadline);
        let body = json!({"cose_sign1":cose});
        let bytes = canonical(&body);
        let url = Url::parse(&format!("https://api.dmsg.test{path}")).unwrap();
        json!({"action":action,"payload":payload,"body":body,"body_hex":hex::encode(&bytes),"url":url.as_str(),
            "http_pop":sign_http(&signer,&url,"POST",&bytes,&request_id,deadline).unwrap()})
    }).collect();
    let url = Url::parse(&format!(
        "https://api.dmsg.test/v1/accounts/{}/content/changes?through=15&after=7&limit=100",
        account.id
    ))
    .unwrap();
    let vector = json!({"format":"dmsg-content-sync/1","test_only":true,"generator":"dmsg_client::sync::tests::incremental_sync_wire_vectors_match",
        "context":{"issuer":account.issuer,"account":account.id.to_string(),"device":hex::encode(*device),"security_epoch":3,"request_id":request_id,"deadline":deadline},
        "public_key_hex":hex::encode(crate::crypto::signing_public(&seed)),"commands":commands,
        "read":{"url":url.as_str(),"target":crate::cloud::canonical_target(&url).unwrap(),"http_pop":sign_http(&signer,&url,"GET",&[],&request_id,deadline).unwrap()},
        "empty_page":{"content_sync":1,"account":account.id.to_string(),"through":15,"entries":[],"next_cursor":15,"end":true,"security":{}}});
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/vectors/client/sync-v1.json");
    if std::env::var_os("DMSG_WRITE_CLIENT_VECTORS").is_some() {
        std::fs::write(
            &path,
            format!("{}\n", serde_json::to_string_pretty(&vector).unwrap()),
        )
        .unwrap();
    }
    let saved: Json = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved, vector);
}

#[test]
fn what_waits_for_the_unlock_does_not_block_the_resident_pass() {
    // The daemon cannot run Due::Now while locked, so it never calls started.
    let at = |now, local_change| Moment {
        now,
        local_change,
        interval: dmsg_types::MINUTE,
        ..Moment::default()
    };
    let mut catch_up = Schedule::new(0);
    let connected = |now| Moment {
        hinted: true,
        ..at(now, 0)
    };
    assert_eq!(catch_up.due(&connected(1_000)), Due::No);
    assert_eq!(catch_up.due(&connected(7_000)), Due::Now);
    assert_eq!(catch_up.due(&connected(HINTED_SYNC_MS)), Due::Periodic);

    let mut edited = Schedule::new(0);
    assert_eq!(edited.due(&at(1_000, 7)), Due::No);
    assert_eq!(edited.due(&at(2_000, 7)), Due::Now);
    assert_eq!(edited.due(&at(dmsg_types::MINUTE, 7)), Due::Periodic);

    let failure = LastSync {
        at: 1_000,
        error: Some("UNAVAILABLE".into()),
        retry_at: Some(5_000),
        ..LastSync::default()
    };
    let failed = |now| Moment {
        last: Some(&failure),
        ..at(now, 0)
    };
    let mut retried = Schedule::new(0);
    assert_eq!(retried.due(&failed(5_000)), Due::Now);
    assert_eq!(
        retried.due(&failed(1_000 + dmsg_types::MINUTE)),
        Due::Periodic
    );
}

#[test]
fn the_schedule_waits_for_nothing_an_edit_needs_and_longer_when_nothing_moves() {
    const MINUTE: u64 = 60_000;
    let mut schedule = Schedule::new(1_000);
    let at = |now, local_change| Moment {
        now,
        account: Some("a"),
        local_change,
        interval: MINUTE,
        ..Moment::default()
    };
    assert_eq!(schedule.due(&at(2_000, 0)), Due::No);
    // An edit settles for a moment, then needs a pass at once.
    assert_eq!(schedule.due(&at(3_000, 7)), Due::No);
    assert_eq!(schedule.due(&at(3_500, 7)), Due::Now);
    schedule.started(3_500);
    schedule.finished(Some((1, 9)));
    assert_eq!(schedule.due(&at(4_000, 7)), Due::No);

    // A pass that moved nothing makes the next wait longer, up to five intervals.
    assert_eq!(schedule.due(&at(3_500 + MINUTE, 7)), Due::Periodic);
    let mut now = 3_500 + MINUTE;
    for rounds in 1..=6u64 {
        schedule.started(now);
        schedule.finished(Some((0, 9)));
        let wait = MINUTE * rounds.min(4) + MINUTE;
        assert_eq!(
            schedule.due(&at(now + wait - 1, 7)),
            Due::No,
            "round {rounds}"
        );
        assert_eq!(schedule.due(&at(now + wait, 7)), Due::Periodic);
        now += wait;
    }
    // A pass that moved something, or a new edit, starts over.
    schedule.started(now);
    schedule.finished(Some((0, 10)));
    assert_eq!(schedule.due(&at(now + MINUTE, 7)), Due::Periodic);

    // While hints arrive a periodic pass only backs up a lost one, and a
    // request comes first.
    let mut hinted = Schedule::new(0);
    let quiet = |now, requested| Moment {
        now,
        hinted: true,
        requested,
        interval: MINUTE,
        ..Moment::default()
    };
    assert_eq!(hinted.due(&quiet(MINUTE, false)), Due::No);
    // The relay may have hinted a change just before this channel connected,
    // and then none of the next: read once more when it hints again.
    assert_eq!(hinted.due(&quiet(MINUTE + 5_999, false)), Due::No);
    assert_eq!(hinted.due(&quiet(MINUTE + 6_000, false)), Due::Now);
    let read = MINUTE + 6_000;
    hinted.started(read);
    assert_eq!(hinted.due(&quiet(read + 14 * MINUTE, false)), Due::No);
    assert_eq!(hinted.due(&quiet(read + 14 * MINUTE, true)), Due::Now);
    assert_eq!(hinted.due(&quiet(read + 15 * MINUTE, false)), Due::Periodic);
    // So does every later connection.
    let again = read + MINUTE;
    let down = Moment {
        hinted: false,
        ..quiet(again, false)
    };
    assert_eq!(hinted.due(&down), Due::Periodic);
    hinted.started(again);
    assert_eq!(hinted.due(&quiet(again + 1_000, false)), Due::No);
    assert_eq!(hinted.due(&quiet(again + 7_000, false)), Due::Now);

    // No interval: nothing by itself, a failure's retry and a request aside.
    let mut manual = Schedule::new(0);
    let failed = LastSync {
        at: 1_000,
        error: Some("UNAVAILABLE".into()),
        retry_at: Some(5_000),
        ..LastSync::default()
    };
    let alone = |now, last, running| Moment {
        now,
        last,
        running,
        local_change: 7,
        hinted: true,
        ..Moment::default()
    };
    assert_eq!(manual.due(&alone(4_000, None, false)), Due::No);
    assert_eq!(manual.due(&alone(4_000 + 6_000, None, false)), Due::No);
    assert_eq!(manual.due(&alone(4_999, Some(&failed), false)), Due::No);
    assert_eq!(manual.due(&alone(5_000, Some(&failed), true)), Due::No);
    assert_eq!(manual.due(&alone(5_000, Some(&failed), false)), Due::Now);
}

#[tokio::test]
async fn concurrent_uploads_respect_the_longest_relay_cooldown() {
    use axum::{Json, Router, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    for title in ["one", "two"] {
        client.vault_create("note", &item(title)).unwrap();
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let both = Arc::new(tokio::sync::Barrier::new(2));
    let app = Router::new().route(
        "/v1/accounts/{account}/uploads/inline",
        post(move || {
            let first = seen.fetch_add(1, Ordering::Relaxed) == 0;
            let both = both.clone();
            async move {
                both.wait().await;
                if !first {
                    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                }
                let delay = if first { 1_000 } else { 90_000 };
                Json(json!({"ok":false,"error":{"code":"SYNC_BUSY","retry_after_ms":delay}}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    crate::testing::relay_to(
        &mut client,
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    crate::testing::warm(&mut client);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), push(&client.hold()))
        .await
        .unwrap();
    server.abort();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(result, Err(crate::transport::busy(90_000)));
    assert_eq!(client.workspace.store.count_in(LOCAL).unwrap(), 2);
}

#[tokio::test]
async fn concurrent_uploads_preserve_policy_refresh_and_auth_backoff_over_shorter_failures() {
    use axum::{Json, Router, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    // 1. A short cooldown or transient failure must not mask AUTH_REQUIRED / REKEY_REQUIRED.
    for (later_code, expected) in [
        ("AUTH_REQUIRED", Error::AuthRequired),
        ("REKEY_REQUIRED", Error::RekeyRequired),
    ] {
        let dir = TempDir::new();
        let mut client = unlocked(&dir.0, false, None);
        for title in ["one", "two"] {
            client.vault_create("note", &item(title)).unwrap();
        }
        let seen = Arc::new(AtomicUsize::new(0));
        let both = Arc::new(tokio::sync::Barrier::new(2));
        let app = Router::new().route(
            "/v1/accounts/{account}/uploads/inline",
            post({
                let seen = seen.clone();
                let both = both.clone();
                move || {
                    let first = seen.fetch_add(1, Ordering::Relaxed) == 0;
                    let both = both.clone();
                    async move {
                        both.wait().await;
                        if first {
                            Json(json!({"ok":false,"error":{"code":"SYNC_BUSY","retry_after_ms":1_000}}))
                        } else {
                            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                            Json(json!({"ok":false,"error":{"code":later_code}}))
                        }
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        crate::testing::relay_to(
            &mut client,
            &format!("http://{}", listener.local_addr().unwrap()),
        );
        crate::testing::warm(&mut client);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), push(&client.hold()))
            .await
            .unwrap();
        server.abort();
        assert_eq!(result, Err(expected));
    }

    // 2. Among transient failures, POLICY_STALE wins so `sync()` refreshes security at once.
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    for title in ["one", "two"] {
        client.vault_create("note", &item(title)).unwrap();
    }
    for row in client.workspace.store.objects_in(LOCAL).unwrap() {
        let mut job: ContentJob = client.workspace.store.job(&row.key).unwrap().unwrap();
        job.vault.done = true;
        client.workspace.store.set_job(&row.key, &job).unwrap();
    }
    let seen = Arc::new(AtomicUsize::new(0));
    let both = Arc::new(tokio::sync::Barrier::new(2));
    let app = Router::new().route(
        "/v1/accounts/{account}/vault",
        post({
            let seen = seen.clone();
            let both = both.clone();
            move || {
                let first = seen.fetch_add(1, Ordering::Relaxed) == 0;
                let both = both.clone();
                async move {
                    both.wait().await;
                    if first {
                        Json(json!({"ok":false,"error":{"code":"RESULT_EXPIRED"}}))
                    } else {
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        Json(json!({"ok":false,"error":{"code":"POLICY_STALE"}}))
                    }
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    crate::testing::relay_to(
        &mut client,
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    crate::testing::warm(&mut client);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), push(&client.hold()))
        .await
        .unwrap();
    server.abort();
    assert_eq!(result, Err(Error::PolicyStale));
}

#[tokio::test]
async fn fresh_small_items_push_in_two_rtts_with_concurrent_pipelining() {
    use axum::{Json as AxumJson, Router, body::Bytes, extract::Path as AxumPath, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    for i in 0..16 {
        client
            .vault_create("note", &item(&format!("fast-{i}")))
            .unwrap();
    }

    let signing_pub = client.workspace.meta.signing_pub;
    let inline_calls = Arc::new(AtomicUsize::new(0));
    let vault_calls = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));

    let extract_cose = |body: &[u8]| -> String {
        let cbor2::Value::Map(entries) = crate::codec::decode_value(body, 262_144).unwrap() else {
            panic!("expected CBOR map");
        };
        entries
            .into_iter()
            .find(|(k, _)| k.as_text() == Some("cose_sign1"))
            .and_then(|(_, v)| v.as_text().map(str::to_owned))
            .expect("cose_sign1")
    };

    let ic = inline_calls.clone();
    let ac1 = active.clone();
    let pk1 = peak.clone();
    let inline_handler = move |AxumPath(_account): AxumPath<String>, body: Bytes| {
        let (ic, ac, pk) = (ic.clone(), ac1.clone(), pk1.clone());
        async move {
            ic.fetch_add(1, Ordering::Relaxed);
            let cur = ac.fetch_add(1, Ordering::SeqCst) + 1;
            pk.fetch_max(cur, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(12)).await;
            ac.fetch_sub(1, Ordering::SeqCst);
            let cose = extract_cose(&body);
            let cmd = crate::cloud::SignedCommand::parse(&cose).unwrap();
            let plan: UploadPlan = cmd
                .verify(&signing_pub, Some("dmsg/upload/reserve/v1"))
                .unwrap()
                .payload;
            AxumJson(json!({
                "ok": true,
                "data": {
                    "upload_id": plan.upload_id,
                    "digest": plan.manifest_digest,
                    "object_id": plan.object_id,
                    "version_id": plan.version_id,
                }
            }))
        }
    };

    let vc = vault_calls.clone();
    let ac2 = active.clone();
    let pk2 = peak.clone();
    let vault_handler = move |AxumPath(_account): AxumPath<String>, body: Bytes| {
        let (vc, ac, pk) = (vc.clone(), ac2.clone(), pk2.clone());
        async move {
            vc.fetch_add(1, Ordering::Relaxed);
            let cur = ac.fetch_add(1, Ordering::SeqCst) + 1;
            pk.fetch_max(cur, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(12)).await;
            ac.fetch_sub(1, Ordering::SeqCst);
            let cose = extract_cose(&body);
            let cmd = crate::cloud::SignedCommand::parse(&cose).unwrap();
            let rev: serde_json::Value = cmd
                .verify(&signing_pub, Some("dmsg/vault/revision/v1"))
                .unwrap()
                .payload;
            let rev_id = rev["revision_id"].as_str().unwrap().to_owned();
            AxumJson(json!({
                "ok": true,
                "data": {
                    "revision_id": rev_id,
                    "head": rev_id,
                    "conflict": false,
                    "tombstone": false,
                    "cursor": 1,
                }
            }))
        }
    };

    let app = Router::new()
        .route(
            "/v1/accounts/{account}/uploads/inline",
            post(inline_handler),
        )
        .route("/v1/accounts/{account}/vault", post(vault_handler));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let serve = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    crate::testing::relay_to(&mut client, &origin);
    crate::testing::warm(&mut client);

    let (sent, blocked) = push(&client.hold()).await.unwrap();
    serve.abort();

    assert_eq!((sent, blocked), (16, 0));
    // Zero 404 GET probes: exactly 1 inline upload + 1 vault revision POST per item.
    assert_eq!(inline_calls.load(Ordering::Relaxed), 16);
    assert_eq!(vault_calls.load(Ordering::Relaxed), 16);
    assert!(
        peak.load(Ordering::SeqCst) >= 4,
        "expected concurrent push lanes, peak={}",
        peak.load(Ordering::SeqCst)
    );
    assert_eq!(client.workspace.store.count_in(LOCAL).unwrap(), 0);
    assert_eq!(client.workspace.store.count_in(SYNCED).unwrap(), 16);
}
