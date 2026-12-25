use super::*;
use crate::testing::TempDir;

#[test]
fn a_new_workspace_gives_collected_pages_back() {
    let dir = TempDir::new();
    let store = Store::open(&dir.path("workspace.sqlite")).unwrap();
    let pragma = |name: &str| -> i64 {
        store
            .conn()
            .query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(pragma("auto_vacuum"), 2);
    assert_eq!(pragma("synchronous"), 2, "WAL commits must use FULL");
    let digests: Vec<String> = (0..4u8)
        .map(|i| {
            let bytes = vec![i; 256 * 1024];
            let digest = hex::encode(*crate::codec::sha256(&bytes));
            store.put_chunk(&digest, &bytes).unwrap();
            digest
        })
        .collect();
    let full = pragma("page_count");
    store.delete_chunks(&digests).unwrap();
    assert_eq!(pragma("freelist_count"), 0);
    assert!(pragma("page_count") < full / 4);
}

#[test]
fn versions_written_in_the_same_millisecond_keep_their_write_order() {
    let store = Store::memory().unwrap();
    // Revisions are random, so the later version can sort first by key.
    for revision in ["z", "a"] {
        store
            .put_object(&ObjectRow {
                key: format!("item:{revision}"),
                item: "item".into(),
                revision: revision.into(),
                kind: "vault".into(),
                frame: vec![],
                state: LOCAL.into(),
                conflict: false,
                resolved: false,
                created_at: 1000,
            })
            .unwrap();
    }
    let revisions: Vec<String> = store
        .versions("item")
        .unwrap()
        .into_iter()
        .map(|row| row.revision)
        .collect();
    assert_eq!(revisions, ["z", "a"]);
}

#[test]
fn sealed_ranges_stop_at_their_prefix() {
    let store = Store::memory().unwrap();
    for key in ["a:", "a:1", "a:2", "a:3", "a;", "ab:1", "b:1"] {
        store.set_sealed(key, key).unwrap();
    }
    assert_eq!(
        store.sealed_keys("a:").unwrap(),
        ["a:", "a:1", "a:2", "a:3"]
    );
    assert_eq!(store.sealed_keys("ab:").unwrap(), ["ab:1"]);
    assert!(store.sealed_keys("c:").unwrap().is_empty());
    let page = |after: &str, limit| {
        store
            .sealed_after("a:", after, limit)
            .unwrap()
            .into_iter()
            .map(|(key, _)| key)
            .collect::<Vec<_>>()
    };
    assert_eq!(page("a:1", 10), ["a:2", "a:3"]);
    assert_eq!(page("a:1", 1), ["a:2"]);
    assert_eq!(page("", 10), ["a:", "a:1", "a:2", "a:3"]);
    assert!(page("a:3", 10).is_empty());
    assert_eq!(store.delete_sealed_prefix("a:").unwrap(), 4);
    assert!(store.sealed_keys("a:").unwrap().is_empty());
    assert_eq!(store.sealed("a;").unwrap().as_deref(), Some("a;"));
    assert_eq!(store.sealed("ab:1").unwrap().as_deref(), Some("ab:1"));
    store.set_sealed("k", "root").unwrap();
    store.set_sealed("k:0", "p0").unwrap();
    store.set_sealed("k:1", "p1").unwrap();
    store.set_sealed("k2", "keep").unwrap();
    store.delete_sealed_key_and_prefix("k", "k:").unwrap();
    assert!(store.sealed("k").unwrap().is_none());
    assert!(store.sealed_keys("k:").unwrap().is_empty());
    assert_eq!(store.sealed("k2").unwrap().as_deref(), Some("keep"));
}

#[test]
fn approvals_are_counted_and_pruned_by_state() {
    let store = Store::memory().unwrap();
    let row = |id: &str, state: &str, created_at: u64, expires_at: u64| ApprovalRow {
        id: id.into(),
        state: state.into(),
        class: "cli".into(),
        created_at,
        expires_at,
    };
    for approval in [
        row("a", "awaiting_user", 1, 100),
        row("b", "awaiting_user", 2, 50),
        row("c", "unknown", 3, 10),
        row("d", "done", 4, 10),
        row("e", "done", 40, 50),
    ] {
        store.put_approval(&approval).unwrap();
    }
    assert_eq!(store.count_approvals(&["awaiting_user"], 60).unwrap(), 1);
    assert_eq!(
        store.count_approvals(&["executing", "unknown"], 0).unwrap(),
        1
    );
    let ids = |rows: Vec<ApprovalRow>| rows.into_iter().map(|r| r.id).collect::<Vec<_>>();
    assert_eq!(
        ids(store.approvals(&["awaiting_user"]).unwrap()),
        ["a", "b"]
    );
    assert_eq!(ids(store.approvals(&[]).unwrap()).len(), 5);
    assert_eq!(store.prune_approvals(&["done"], 10).unwrap(), ["d"]);
    assert_eq!(ids(store.approvals(&[]).unwrap()), ["a", "b", "c", "e"]);
}

#[test]
fn the_audit_keeps_its_newest_entries() {
    let store = Store::memory().unwrap();
    let entry = |at: u64| AuditRow {
        seq: 0,
        at,
        actor: "owner".into(),
        via: "cli".into(),
        action: "test".into(),
        target: None,
        detail: None,
        outcome: "ok".into(),
    };
    for at in 1..=10 {
        store.put_audit(&entry(at), 0, 4).unwrap();
    }
    let kept: Vec<u64> = store
        .audit(u64::MAX, None, 100)
        .unwrap()
        .iter()
        .map(|r| r.at)
        .collect();
    assert_eq!(kept, [10, 9, 8, 7]);
    store.put_audit(&entry(11), 9, 4).unwrap();
    let kept: Vec<u64> = store
        .audit(u64::MAX, None, 100)
        .unwrap()
        .iter()
        .map(|r| r.at)
        .collect();
    assert_eq!(kept, [11, 10, 9]);
}

#[test]
fn mcp_events_keep_the_newest() {
    let store = Store::memory().unwrap();
    for n in 0..6u64 {
        store
            .put_mcp_event("e", &n.to_string(), "event", n, "sealed")
            .unwrap();
    }
    store.prune_mcp_events(1, 3).unwrap();
    let kept: Vec<String> = store
        .mcp_events(&["e".into()], 0, 10)
        .unwrap()
        .into_iter()
        .map(|r| r.webhook_id)
        .collect();
    assert_eq!(kept, ["3", "4", "5"]);
    assert_eq!(store.mcp_event_loss(&["e".into()]).unwrap(), 3);
}

#[test]
fn mcp_retention_loss_is_endpoint_scoped_durable_and_not_an_acknowledgement() {
    let dir = TempDir::new();
    let path = dir.path("workspace.sqlite");
    let store = Store::open(&path).unwrap();
    for (id, endpoint, at) in [
        ("1", "a", 1),
        ("2", "b", 100),
        ("3", "a", 3),
        ("4", "b", 100),
    ] {
        store
            .put_mcp_event(endpoint, id, "event", at, "sealed")
            .unwrap();
    }
    store.prune_mcp_events(10, 100).unwrap();
    assert_eq!(store.mcp_event_loss(&["a".into()]).unwrap(), 3);
    assert_eq!(store.mcp_event_loss(&["b".into()]).unwrap(), 0);
    store.delete_mcp_events(&["b".into()], 4).unwrap();
    assert_eq!(store.mcp_event_loss(&["b".into()]).unwrap(), 0);
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.mcp_event_loss(&["a".into()]).unwrap(), 3);
    assert!(
        store
            .mcp_events(&["a".into(), "b".into()], 0, 100)
            .unwrap()
            .is_empty()
    );
    store.forget_mcp_event_loss(&["a".into()]).unwrap();
    assert_eq!(store.mcp_event_loss(&["a".into()]).unwrap(), 0);
}

#[test]
fn mcp_pruning_rolls_back_its_loss_marker_on_failure() {
    let store = Store::memory().unwrap();
    store.put_mcp_event("a", "1", "event", 1, "sealed").unwrap();
    store.conn().execute_batch("CREATE TRIGGER reject_event_delete BEFORE DELETE ON mcp_events BEGIN SELECT RAISE(FAIL, 'test failure'); END;").unwrap();
    assert!(store.prune_mcp_events(10, 100).is_err());
    assert_eq!(store.mcp_event_loss(&["a".into()]).unwrap(), 0);
    assert_eq!(store.count_mcp_events("a").unwrap(), 1);
}

#[test]
fn mcp_count_retention_does_not_count_expired_rows() {
    let store = Store::memory().unwrap();
    for (id, at) in [("1", 100), ("2", 100), ("3", 1), ("4", 1)] {
        store.put_mcp_event("a", id, "event", at, "sealed").unwrap();
    }
    store.prune_mcp_events(10, 2).unwrap();
    assert_eq!(store.count_mcp_events("a").unwrap(), 2);
    assert_eq!(store.mcp_event_loss(&["a".into()]).unwrap(), 4);
    assert!(store.mcp_events(&["a".into()], u64::MAX, 10).is_err());
    assert!(store.delete_mcp_events(&["a".into()], u64::MAX).is_err());
}

#[test]
fn compacted_object_chunks_deduplicate_storage_and_verify_integrity() {
    let store = Store::memory().unwrap();
    let root = crate::crypto::random_key();
    let record = crate::content::EncryptedObject::seal(
        "local",
        (1, &root),
        "acc",
        &"11".repeat(32),
        "vault",
        "item1".into(),
        None,
        false,
        &vec![0x5a; 32 * 1024],
        1_700_000_000_000,
    );
    let container = crate::content::object_container(&record);
    let digest = hex::encode(*crate::codec::sha256(&container));
    store
        .put_object(&ObjectRow {
            key: record.key.clone(),
            item: record.id.clone(),
            revision: record.revision.clone(),
            kind: record.kind.clone(),
            frame: crate::codec::canonical(&record),
            state: SYNCED.into(),
            conflict: false,
            resolved: false,
            created_at: record.created_at,
        })
        .unwrap();
    store.put_chunk(&digest, &container).unwrap();
    store.compact_object_chunk(&digest, &record.key).unwrap();
    let stored_raw_len: i64 = store
        .conn()
        .query_row(
            "SELECT length(bytes) FROM chunks WHERE digest = ?1",
            [&digest],
            |r| r.get(0),
        )
        .unwrap();
    assert!(stored_raw_len < 128);
    assert!(store.has_chunk(&digest).unwrap());
    assert_eq!(store.chunk_size(&digest).unwrap(), container.len() as u64);
    assert_eq!(store.chunk(&digest).unwrap().unwrap(), container);
}

#[test]
fn mail_rollbacks_ignore_unrelated_transaction_failures() {
    let store = Store::memory().unwrap();
    assert_eq!(store.mail_rollbacks(), 0);
    let _: Result<()> = store.atomic(|s| {
        s.set_sealed("vault-draft:1", "x")?;
        Err(Error::Forbidden)
    });
    assert_eq!(store.rollbacks(), 1);
    assert_eq!(store.mail_rollbacks(), 0);

    let _: Result<()> = store.atomic(|s| {
        s.note_mail_write();
        Err(Error::Forbidden)
    });
    assert_eq!(store.mail_rollbacks(), 1);

    // Inner mail savepoint committed, outer transaction rolled back -> increments mail_rollbacks.
    let _: Result<()> = store.atomic(|s| {
        s.atomic(|inner| {
            inner.note_mail_write();
            Ok(())
        })?;
        Err(Error::Forbidden)
    });
    assert_eq!(store.mail_rollbacks(), 2);
}
