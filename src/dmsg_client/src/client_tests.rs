use super::*;
use crate::testing::{MemoryStorage, TempDir, unlocked};
use crate::vault::{Changes, Filter};

#[tokio::test]
async fn retired_letter_approvals_preserve_history_and_stop_waiting() {
    use crate::approval::{Action, State};

    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    let revoke = Action::DeviceRevoke {
        device_id: Hash::new([1; 32]),
    };
    let expires = now_ms() + 60_000;
    let mut legacy = client
        .approval_create("gui", revoke.clone(), expires)
        .unwrap();
    legacy.action = Action::Letter {
        recipient: client.account().unwrap().id.to_string(),
        order: "ab".repeat(32),
        digest: Hash::new([2; 32]),
        amount: "42".into(),
        ledger: candid::Principal::anonymous().to_text(),
    };
    client.save_approval(&legacy).unwrap();

    let created = client.approval_create("gui", revoke, expires).unwrap();
    let pending = client.approvals(false).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["id"], created.id);
    let history = client.approvals(true).unwrap();
    let retired = history.iter().find(|row| row["id"] == legacy.id).unwrap();
    assert_eq!(retired["state"], "failed");
    assert_eq!(retired["error"], "UNSUPPORTED_PROTOCOL");
    assert_eq!(retired["detail"]["order"], "ab".repeat(32));

    legacy.state = State::Unknown;
    legacy.started = true;
    client.save_approval(&legacy).unwrap();
    assert_eq!(client.approvals_reconcile_legacy().await.unwrap(), 1);
    assert_eq!(
        client.approval_record(&legacy.id).unwrap().state,
        State::Lost
    );
}

#[test]
fn relay_warmup_skips_precommit_evidence_and_carries_the_confirmed_version_floor() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    crate::testing::warm(&mut client);
    client.published = None;
    let cached = client.security.clone().unwrap();
    let (version, epoch, generation) = cached.version();
    let floor = (version + 1, epoch, generation);
    let key = crate::account::observed_security_key(&cached.snapshot.account_id);
    client.workspace.store.set_meta(&key, &floor).unwrap();

    let warm = client.warmup(Warm::Relay).unwrap().unwrap();
    assert!(warm.state.is_none());
    assert_eq!(warm.observed.version, Some(floor));
    assert_eq!(cached.check_version(warm.observed), Err(Error::PolicyStale));

    client.security = None;
    assert_eq!(
        client
            .warmup(Warm::Relay)
            .unwrap()
            .unwrap()
            .observed
            .version,
        Some(floor)
    );
}

#[tokio::test]
async fn mobile_presence_policy_refuses_plain_keys_and_lock_invalidates_a_prompt() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    // Exercise the explicit unbound compatibility path; default enrollment
    // has separate coverage below.
    client.workspace.meta.bound_declined = true;
    client.require_fast_presence();
    assert_eq!(client.enable_fast_unlock().err(), Some(Error::Forbidden));
    assert!(!client.status().unwrap().fast_unlock);
    client.set_presence_key(Arc::new(Hardware::default()));
    client.enable_fast_unlock().unwrap();
    client.lock();
    let prepared = client.prepare_fast_unlock().unwrap();
    let key = prepared.open();
    client.lock();
    assert_eq!(
        client.complete_fast_unlock(prepared, key).await.err(),
        Some(Error::Locked)
    );
    assert!(client.keys().is_err());

    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.enable_fast_unlock().unwrap();
    let name = client.fast_name().unwrap();
    client.require_fast_presence();
    client.lock();
    assert_eq!(
        client.prepare_fast_unlock().err(),
        Some(Error::AuthRequired)
    );
    assert!(!client.status().unwrap().fast_unlock);
    assert!(storage.get(&name).unwrap().is_none());
}

#[tokio::test]
async fn fast_unlock_opens_what_this_device_verified_while_the_network_stalls() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, Some(Arc::new(MemoryStorage::default())));
    client.vault_create("note", &note("kept")).unwrap();
    client.enable_fast_unlock().unwrap();
    client.lock();
    // Accepts connections and never answers.
    let stalled = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", stalled.local_addr().unwrap());
    crate::testing::ic_to(&mut client, &origin);
    let started = std::time::Instant::now();
    let status = client.unlock_fast().await.unwrap();
    assert_eq!(status.state, "unlocked");
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    assert_eq!(client.vault_list(&Filter::default()).unwrap().len(), 1);
}

#[test]
fn idle_lock_keeps_a_locked_generation_for_work_that_runs_while_locked() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    let open = client.session_generation;
    client.lock_idle();
    assert!(client.keys().is_err());
    let locked = client.session_generation;
    assert_ne!(locked, open);
    // The daemon repeats its idle check every pass while locked.
    client.lock_idle();
    assert_eq!(client.session_generation, locked);
    client.lock();
    assert_ne!(client.session_generation, locked);
}

#[tokio::test]
async fn prepared_device_bound_unlock_preserves_the_binding_and_rejects_late_answers() {
    use std::sync::atomic::Ordering::SeqCst;
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.require_fast_presence();
    client.set_presence_key(hardware.clone());
    bind_offline(&mut client, &hardware, &storage, false);
    let name = client.bound_name().unwrap();
    let slot = storage.get(&name).unwrap().unwrap();
    // Bound fast unlock has no independent fast-key record.
    assert!(storage.get(&client.fast_name().unwrap()).unwrap().is_none());
    client.lock();
    assert!(client.join_needs_interactive_presence().unwrap());
    let count = hardware.opened.load(SeqCst);
    let prepared = client.prepare_fast_unlock().unwrap();
    assert_eq!(hardware.opened.load(SeqCst), count);
    let key = prepared.open();
    assert_eq!(hardware.opened.load(SeqCst), count + 1);
    client.lock();
    assert_eq!(
        client.complete_fast_unlock(prepared, key).await.err(),
        Some(Error::Locked)
    );
    assert_eq!(storage.get(&name).unwrap().unwrap(), slot);
    assert!(client.keys().is_err());

    let prepared = client.prepare_fast_unlock().unwrap();
    let key = prepared.open();
    let status = client.complete_fast_unlock(prepared, key).await.unwrap();
    assert_eq!(status.state, "unlocked");
    assert!(status.device_bound && status.fast_unlock);
}

#[tokio::test]
async fn prepared_login_factor_cannot_unlock_after_lock_or_slot_replacement() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.set_presence_key(hardware.clone());
    bind_offline(&mut client, &hardware, &storage, false);
    let slot = client.bound_slot().unwrap().unwrap();
    let prepared = client
        .login_unlock(
            Zeroizing::new(crate::testing::SECRET),
            LoginKey::Bound(slot),
        )
        .unwrap();
    let key = prepared.open();
    client.lock();
    assert_eq!(
        client.complete_login_unlock(prepared, key).await.err(),
        Some(Error::Locked)
    );
    assert!(client.keys().is_err());
    let slot = client.bound_slot().unwrap().unwrap();
    let prepared = client
        .login_unlock(
            Zeroizing::new(crate::testing::SECRET),
            LoginKey::Bound(slot),
        )
        .unwrap();
    let key = prepared.open();
    let mut replacement = client.bound_slot().unwrap().unwrap();
    replacement.handle = vec![99; 10].into();
    storage
        .set(&client.bound_name().unwrap(), &canonical(&replacement))
        .unwrap();
    assert_eq!(
        client.complete_login_unlock(prepared, key).await.err(),
        Some(Error::Locked)
    );
    assert!(client.workspace.bound().unwrap());
    assert!(client.keys().is_err());
}

#[tokio::test]
async fn enabling_bound_fast_unlock_waits_off_client_and_preserves_slot_on_cancellation() {
    use std::sync::atomic::Ordering::SeqCst;
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.set_presence_key(hardware.clone());
    bind_offline(&mut client, &hardware, &storage, false);
    client.disable_fast_unlock().unwrap();
    let slot = storage.get(&client.bound_name().unwrap()).unwrap().unwrap();
    let count = hardware.opened.load(SeqCst);
    let prepared = client.prepare_enable_fast_unlock().unwrap().unwrap();
    assert_eq!(hardware.opened.load(SeqCst), count);
    hardware.declines.store(true, SeqCst);
    let key = prepared.open();
    assert_eq!(
        client.complete_enable_fast_unlock(prepared, key).err(),
        Some(Error::Forbidden)
    );
    assert!(!client.status().unwrap().fast_unlock);
    assert_eq!(
        storage.get(&client.bound_name().unwrap()).unwrap().unwrap(),
        slot
    );
    hardware.declines.store(false, SeqCst);
    let prepared = client.prepare_enable_fast_unlock().unwrap().unwrap();
    let key = prepared.open();
    assert!(
        client
            .complete_enable_fast_unlock(prepared, key)
            .unwrap()
            .fast_unlock
    );
    client.disable_fast_unlock().unwrap();
    let prepared = client.prepare_enable_fast_unlock().unwrap().unwrap();
    let key = prepared.open();
    client.lock();
    assert_eq!(
        client.complete_enable_fast_unlock(prepared, key).err(),
        Some(Error::Locked)
    );
    assert!(!client.status().unwrap().fast_unlock);
}

#[tokio::test]
async fn new_binding_is_not_persisted_before_presence_or_after_a_session_change() {
    use std::sync::atomic::Ordering::SeqCst;
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.set_presence_key(hardware.clone());
    log_in(&mut client, 3, now_ms() + DAY).await;
    let name = client.bound_name().unwrap();
    let prepared = client.prepare_device_binding(true).unwrap();
    assert_eq!(hardware.opened.load(SeqCst), 0);
    assert!(storage.get(&name).unwrap().is_none());
    let opened = prepared.open().unwrap();
    assert_eq!(hardware.opened.load(SeqCst), 1);
    assert!(storage.get(&name).unwrap().is_none());
    client.lock();
    assert_eq!(
        client.complete_device_binding(opened).await.err(),
        Some(Error::Locked)
    );
    assert!(!client.workspace.bound().unwrap());
    assert!(storage.get(&name).unwrap().is_none());
}

#[tokio::test]
async fn pausing_host_work_drops_its_hardware_approval_authorization() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    struct Answer(Arc<AtomicBool>);
    impl crate::secure::Authorized for Answer {
        fn sign(&self, _: &[u8], _: &Hash) -> Result<[u8; 64]> {
            Err(Error::Forbidden)
        }
    }
    impl Drop for Answer {
        fn drop(&mut self) {
            self.0.store(true, SeqCst);
        }
    }

    let dir = TempDir::new();
    let client = unlocked(&dir.0, false, None);
    let host = crate::host::Host::start(client, &tokio::runtime::Handle::current());
    let dropped = Arc::new(AtomicBool::new(false));
    let (started, ready) = tokio::sync::oneshot::channel();
    let pending = tokio::spawn({
        let host = host.clone();
        let dropped = dropped.clone();
        async move {
            host.run(move |client| {
                Box::pin(async move {
                    client.authorized = Some(Box::new(Answer(dropped)));
                    started.send(()).unwrap();
                    std::future::pending::<Result<()>>().await
                })
            })
            .await
        }
    });
    ready.await.unwrap();
    host.pause();
    assert_eq!(pending.await.unwrap(), Err(Error::Locked));
    host.resume_if(host.generation()).unwrap();
    assert!(
        host.run(|client| Box::pin(async move {
            Ok(client.authorized.is_none() && client.keys().is_ok())
        }))
        .await
        .unwrap()
    );
    assert!(dropped.load(SeqCst));
    host.close();
    host.closed().await.unwrap();
}

fn note(title: &str) -> Changes {
    Changes {
        title: Some(title.into()),
        ..Changes::default()
    }
}

#[cfg(feature = "desktop")]
#[tokio::test]
async fn legacy_pairing_requires_a_ready_account() {
    let dir = TempDir::new();
    let mut client = Client::open(crate::testing::config(false), &dir.0, None).unwrap();
    let kept = crate::login::kept_for_tests(61, now_ms() + 60_000);
    let delegated = kept.delegated().unwrap();
    let principal = delegated.principal;
    let ic = Ic::connect(&client.config, delegated.identity)
        .await
        .unwrap();
    client.login = Some(Login {
        ic,
        principal,
        expires_at: delegated.expires_at,
        kept,
    });
    client.select(Slot::Login(principal)).unwrap();
    client.keys = Some(client.workspace.unlock_provisional().unwrap());
    assert_eq!(client.status().unwrap().state, "no_account");
    assert_eq!(
        client.legacy_pair("https://dmsg.net").err(),
        Some(Error::RecoveryIncomplete)
    );
    let account = crate::testing::account();
    client.located = Some((account.home, account.id));
    assert_eq!(client.status().unwrap().state, "pairing_required");
    assert_eq!(
        client.legacy_pair("https://dmsg.net").err(),
        Some(Error::RecoveryIncomplete)
    );
    assert!(client.legacy_pairs().unwrap().is_empty());

    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    crate::testing::warm(&mut client);
    client.root = None;
    let status = client.status().unwrap();
    assert_eq!(status.state, "root_required");
    assert!(status.setup_pending);
    assert_eq!(
        client.legacy_pair("https://dmsg.net").err(),
        Some(Error::RecoveryIncomplete)
    );
    assert!(client.legacy_pairs().unwrap().is_empty());
    // The account may have a committed root that this device cannot open.
    // That calls for device approval/recovery, never initial setup.
    client
        .security
        .as_mut()
        .unwrap()
        .snapshot
        .content_root_digest = Some(Hash::new([1; 32]));
    assert!(!client.status().unwrap().setup_pending);
    client
        .security
        .as_mut()
        .unwrap()
        .snapshot
        .content_root_digest = None;
    client.load_root().await.unwrap();
    assert_eq!(client.status().unwrap().state, "unlocked");
    assert!(!client.status().unwrap().setup_pending);
    assert!(client.legacy_pair("https://dmsg.net").is_ok());
    client.lock();
    assert!(!client.status().unwrap().setup_pending);
    assert_eq!(
        client.legacy_pair("https://dmsg.net").err(),
        Some(Error::Locked)
    );
    assert_eq!(client.initialize_account().await.err(), Some(Error::Locked));
}

#[tokio::test]
async fn locked_initial_setup_pending_tracks_interrupted_first_hardware_binding() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    crate::testing::warm(&mut client);
    let expires_at = now_ms() + 60_000;
    let login = crate::login::kept_for_tests(9, expires_at)
        .delegated()
        .unwrap();
    client.login = Some(Login {
        ic: Ic::connect(&client.config, login.identity).await.unwrap(),
        principal: login.principal,
        expires_at,
        kept: login.kept,
    });
    // Simulate a newly bound workspace right after prepare_login_keys cleared
    // keys for the first hardware prompt, before any root was stored.
    client.workspace.delete_private("root").unwrap();
    client.root = None;
    client.keys = None;
    client
        .security
        .as_mut()
        .unwrap()
        .snapshot
        .content_root_digest = None;
    let status = client.status().unwrap();
    assert_eq!(status.state, "locked");
    assert!(status.setup_pending);

    // Once the account already has a committed root, locked does not resume initial setup.
    client
        .security
        .as_mut()
        .unwrap()
        .snapshot
        .content_root_digest = Some(Hash::new([7; 32]));
    assert!(!client.status().unwrap().setup_pending);

    // Explicitly locking clears login and security, so setup_pending becomes false
    // and initialize_account returns Locked.
    client
        .security
        .as_mut()
        .unwrap()
        .snapshot
        .content_root_digest = None;
    assert!(client.status().unwrap().setup_pending);
    client.lock();
    assert!(!client.status().unwrap().setup_pending);
    assert_eq!(client.initialize_account().await.err(), Some(Error::Locked));
}

#[tokio::test]
async fn plain_fast_unlock_works_offline_for_thirty_days() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.vault_create("note", &note("kept")).unwrap();
    assert!(client.enable_fast_unlock().unwrap().fast_unlock);
    client.lock();
    assert_eq!(client.status().unwrap().state, "locked");
    assert_eq!(
        client.vault_list(&Filter::default()).err(),
        Some(Error::Locked)
    );

    // Offline: the stored root reads before the host starts its background sync.
    let status = client.unlock_fast().await.unwrap();
    assert_eq!(status.state, "unlocked");
    assert!(status.last_sync.is_none());
    assert_eq!(client.vault_list(&Filter::default()).unwrap().len(), 1);

    client.lock();
    // Display metadata cannot turn a plain key into hardware authentication.
    client.workspace.meta.fast_presence = true;
    client.workspace.meta.login_unlocked_at = Some(now_ms() - FAST_UNLOCK_MS - 1);
    assert_eq!(client.unlock_fast().await.err(), Some(Error::AuthRequired));
    client.workspace.meta.login_unlocked_at = Some(now_ms());

    let mut prepared = client.prepare_fast_unlock().unwrap();
    let key = prepared.open();
    prepared.deadline = Some(now_ms() - 1);
    assert_eq!(prepared.open().err(), Some(Error::AuthRequired));
    assert_eq!(
        client.complete_fast_unlock(prepared, key).await.err(),
        Some(Error::AuthRequired)
    );
    assert_eq!(client.session_state().state, "locked");

    // A key gone from the credential store turns fast unlock off.
    storage.delete(&client.fast_name().unwrap()).unwrap();
    assert_eq!(client.unlock_fast().await.err(), Some(Error::AuthRequired));
    assert!(!client.status().unwrap().fast_unlock);
    assert_eq!(client.unlock_fast().await.err(), Some(Error::NotFound));
}

#[tokio::test]
async fn hardware_fast_unlock_reads_local_secrets_after_login_expires() {
    use std::sync::atomic::Ordering::SeqCst;
    for bound in [false, true] {
        let dir = TempDir::new();
        let storage = Arc::new(MemoryStorage::default());
        let hardware = Arc::new(Hardware::default());
        let mut client = unlocked(&dir.0, false, Some(storage.clone()));
        client.require_fast_presence();
        client.set_presence_key(hardware.clone());
        if bound {
            bind_offline(&mut client, &hardware, &storage, false);
        } else {
            client.workspace.meta.bound_declined = true;
            client.enable_fast_unlock().unwrap();
        }
        let changes = Changes {
            title: Some("Saved password".into()),
            fields: Some(vec![crate::vault::FieldChange {
                id: Some("password".into()),
                value: Some("synthetic-password".into()),
                ..Default::default()
            }]),
            ..Default::default()
        };
        let item = client.vault_create("login", &changes).unwrap();
        let expired = crate::login::kept_for_tests(3, now_ms() - 1);
        client
            .workspace
            .put_private(client.keys().unwrap(), KEPT_LOGIN, &expired)
            .unwrap();
        client.workspace.meta.login_unlocked_at = Some(now_ms() - 90 * DAY);
        client.lock();

        hardware.declines.store(true, SeqCst);
        assert_eq!(client.unlock_fast().await.err(), Some(Error::Forbidden));
        assert_eq!(client.session_state().state, "locked");
        hardware.declines.store(false, SeqCst);
        let status = client.unlock_fast().await.unwrap();
        assert_eq!(status.state, "unlocked");
        assert_eq!(status.principal, None);
        assert_eq!(status.login_expires_at, None);
        assert_eq!(client.session().err(), Some(Error::AuthRequired));
        assert!(client.workspace.store.sealed(KEPT_LOGIN).unwrap().is_none());
        assert_eq!(
            client
                .vault_show(&item.id)
                .unwrap()
                .item
                .field("password")
                .unwrap()
                .value,
            "synthetic-password"
        );
        assert_eq!(hardware.opened.load(SeqCst), 2);
        client.lock();
        assert_eq!(client.vault_show(&item.id).err(), Some(Error::Locked));
    }
}

#[tokio::test]
async fn a_matching_local_root_opens_without_publishing_security_to_the_relay() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    crate::testing::warm(&mut client);
    let root = client.root.as_ref().unwrap();
    let state = client.security.as_mut().unwrap();
    state.snapshot.content_root_generation = root.generation;
    state.snapshot.content_root_digest = root.committed_digest();
    client.root = None;
    client.published = None;
    // Both endpoints are unreachable. Local data still opens, without
    // waiting for evidence publication, an export or an upload.
    client.load_root().await.unwrap();
    assert!(client.root.is_some());
    assert_eq!(client.published, None);
    assert!(client.last_sync().unwrap().is_none());
    // A different certified root must still be fetched and verified.
    client
        .security
        .as_mut()
        .unwrap()
        .snapshot
        .content_root_generation += 1;
    assert!(client.load_root().await.is_err());
}

/// A [`PresenceKey`] that answers as the person tells it to. Each key it
/// makes has its own secret: the first byte of the handle and peer.
#[derive(Default)]
struct Hardware {
    declines: std::sync::atomic::AtomicBool,
    forgot: std::sync::atomic::AtomicBool,
    /// The person cannot be asked now, such as without a Touch ID keyboard.
    away: std::sync::atomic::AtomicBool,
    opened: std::sync::atomic::AtomicU32,
    made: std::sync::atomic::AtomicU8,
    /// The enrolled fingerprints.
    fingerprints: std::sync::atomic::AtomicU8,
    create_fails: std::sync::atomic::AtomicBool,
    interactive_create: std::sync::atomic::AtomicBool,
    wrong_secret: std::sync::atomic::AtomicBool,
    no_presence: std::sync::atomic::AtomicBool,
    discarded: std::sync::Mutex<Vec<Vec<u8>>>,
    tier: std::sync::Mutex<Option<&'static str>>,
    /// Keys up to this one were made in the older tier; the first always was.
    older: std::sync::atomic::AtomicU8,
}

impl PresenceKey for Hardware {
    fn discard_local_key(&self, handle: &[u8]) -> Result<()> {
        self.discarded.lock().unwrap().push(handle.to_vec());
        Ok(())
    }

    fn creates_without_prompt(&self) -> bool {
        !self
            .interactive_create
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    fn hardware_tier(&self) -> Option<&'static str> {
        *self.tier.lock().unwrap()
    }

    fn slot_tier(&self, handle: &[u8], _peer: &[u8]) -> Option<&'static str> {
        let older = self.older.load(std::sync::atomic::Ordering::SeqCst).max(7);
        if handle.first().is_some_and(|n| *n <= older) {
            Some("rsa-oaep-v1")
        } else {
            self.hardware_tier()
        }
    }

    fn presence(&self) -> Option<Presence> {
        (!self.no_presence.load(std::sync::atomic::Ordering::SeqCst))
            .then_some(Presence::Biometrics)
    }

    fn create(&self, _: bool) -> Result<(Vec<u8>, Vec<u8>, Zeroizing<Key>)> {
        ensure(
            !self.create_fails.load(std::sync::atomic::Ordering::SeqCst),
            Error::Unavailable("cannot create a key".into()),
        )?;
        let n = self.made.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 7;
        Ok((vec![n; 10], vec![n; 65], Zeroizing::new([n + 2; 32])))
    }

    fn open(&self, handle: &[u8], peer: &[u8], _: bool) -> Result<Zeroizing<Key>> {
        use std::sync::atomic::Ordering::SeqCst;
        assert_eq!((handle.len(), peer.len(), handle[0]), (10, 65, peer[0]));
        self.opened.fetch_add(1, SeqCst);
        match (
            self.declines.load(SeqCst),
            self.away.load(SeqCst),
            self.forgot.load(SeqCst),
        ) {
            (true, _, _) => Err(Error::Forbidden),
            (_, true, _) => Err(Error::Unavailable("not now".into())),
            (_, _, true) => Err(Error::IntegrityFailed),
            _ if self.wrong_secret.load(SeqCst) => Ok(Zeroizing::new([0; 32])),
            _ => Ok(Zeroizing::new([handle[0] + 2; 32])),
        }
    }

    fn biometry_state(&self) -> Option<Hash> {
        use std::sync::atomic::Ordering::SeqCst;
        (!self.away.load(SeqCst)).then(|| Hash::new([self.fingerprints.load(SeqCst); 32]))
    }

    fn confirm(&self, _what: &str) -> Result<()> {
        use std::sync::atomic::Ordering::SeqCst;
        match self.declines.load(SeqCst) {
            true => Err(Error::Forbidden),
            false => Ok(()),
        }
    }
}

#[tokio::test]
async fn interactive_fast_enrollment_is_optional_and_bound_to_its_session() {
    use std::sync::atomic::Ordering::SeqCst;
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    hardware.interactive_create.store(true, SeqCst);
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.set_presence_key(hardware.clone());
    client.workspace.meta.bound_declined = true;
    let prepared = client
        .prepare_login_keys(Zeroizing::new(crate::testing::SECRET))
        .unwrap()
        .unwrap();
    assert!(matches!(prepared.presence.key, LoginKey::NewFast(_)));
    assert_eq!(hardware.made.load(SeqCst), 0);
    assert!(client.keys().is_err());
    hardware.declines.store(true, SeqCst);
    let answer = prepared.open();
    assert_eq!(answer.as_ref().unwrap_err(), &Error::Forbidden);
    // Apply the already-authorized login as the network completion does.
    client
        .unlock_login_only(&prepared.secret, now_ms())
        .unwrap();
    let status = client
        .complete_optional_fast_unlock(prepared.presence, answer)
        .unwrap();
    assert!(!status.fast_unlock);
    assert!(client.keys().is_ok());

    // Interactive hardware (Android AES-GCM, Windows Hello) is exposed for
    // async native-wallet creation; sync `wallet_native_create` still refuses
    // so prompts never run under the client lock.
    assert_eq!(
        client.wallet_native_status(None).unwrap()["hardware"],
        "biometrics"
    );
    assert!(matches!(
        client.wallet_native_create(false, false),
        Err(Error::Unavailable(_))
    ));
    assert_eq!(hardware.made.load(SeqCst), 1);
    hardware.declines.store(false, SeqCst);
    let prepared = client.prepare_enable_fast_unlock().unwrap().unwrap();
    let key = prepared.open();
    assert!(
        client
            .complete_enable_fast_unlock(prepared, key)
            .unwrap()
            .fast_unlock
    );
    client.disable_fast_unlock().unwrap();
    let name = client.fast_name().unwrap();
    let prepared = client.prepare_enable_fast_unlock().unwrap().unwrap();
    let key = prepared.open();
    let orphan_handle = prepared.key.slot().unwrap().handle.to_vec();
    client.lock();
    assert_eq!(
        client
            .complete_enable_fast_unlock(prepared, key)
            .unwrap_err(),
        Error::Locked
    );
    assert!(storage.get(&name).unwrap().is_none());
    assert!(hardware.discarded.lock().unwrap().contains(&orphan_handle));
}

/// Log `client` in as the test login `seed`, which expires at `expires_at`.
async fn log_in(client: &mut Client, seed: u8, expires_at: u64) -> Principal {
    let login = crate::login::kept_for_tests(seed, expires_at)
        .delegated()
        .unwrap();
    let principal = login.principal;
    client.login = Some(Login {
        ic: Ic::connect(&client.config, login.identity).await.unwrap(),
        principal,
        expires_at,
        kept: login.kept,
    });
    principal
}

#[tokio::test]
async fn default_binding_requires_proven_hardware_before_releasing_content_keys() {
    use std::sync::atomic::Ordering::SeqCst;
    for fast_declined in [false, true] {
        let dir = TempDir::new();
        let storage = Arc::new(MemoryStorage::default());
        let hardware = Arc::new(Hardware::default());
        let mut client = unlocked(&dir.0, false, Some(storage.clone()));
        client.set_presence_key(hardware.clone());
        log_in(&mut client, 3, now_ms() + DAY).await;
        client.workspace.meta.fast_declined = fast_declined;
        let prepared = client
            .prepare_login_keys(Zeroizing::new(crate::testing::SECRET))
            .unwrap()
            .unwrap();
        assert!(matches!(prepared.presence.key, LoginKey::New(_)));
        assert_eq!(hardware.opened.load(SeqCst), 0);
        assert!(client.keys().is_err());
        assert!(client.root.is_none());
        assert!(
            storage
                .get(&client.bound_name().unwrap())
                .unwrap()
                .is_none()
        );
        let device = prepared.open().unwrap();
        client
            .apply_login_keys(prepared, &device, now_ms())
            .unwrap();
        client.load_root().await.unwrap();
        assert_eq!(client.session_state().state, "unlocked");
        assert!(client.workspace.bound().unwrap());
        assert_eq!(client.status().unwrap().fast_unlock, !fast_declined);
        assert!(client.workspace.unlock(&crate::testing::SECRET).is_err());
        assert!(
            storage
                .get(&client.bound_name().unwrap())
                .unwrap()
                .is_some()
        );
        assert!(storage.get(&client.fast_name().unwrap()).unwrap().is_none());

        // Later logins use the existing slot, with no new key or extra prompt.
        let made = hardware.made.load(SeqCst);
        let prepared = client
            .prepare_login_keys(Zeroizing::new(crate::testing::SECRET))
            .unwrap()
            .unwrap();
        assert!(matches!(prepared.presence.key, LoginKey::Bound(_)));
        let device = prepared.open().unwrap();
        client
            .apply_login_keys(prepared, &device, now_ms())
            .unwrap();
        assert_eq!(hardware.made.load(SeqCst), made);
        assert_eq!(hardware.opened.load(SeqCst), 2);
    }
}

#[tokio::test]
async fn default_binding_reuses_old_hardware_proof_instead_of_blessing_a_copy() {
    use std::sync::atomic::Ordering::SeqCst;
    for moved in [false, true] {
        let dir = TempDir::new();
        let storage = Arc::new(MemoryStorage::default());
        let hardware = Arc::new(Hardware::default());
        let mut client = unlocked(&dir.0, false, Some(storage.clone()));
        client.set_presence_key(hardware.clone());
        client.enable_fast_unlock().unwrap();
        client.workspace.meta.anchor = Some(crate::workspace::Anchor {
            handle: vec![1].into(),
            public: vec![2].into(),
            created_at: 1,
            late: true,
            foreign: false,
        });
        let made = hardware.made.load(SeqCst);
        let prepared = client
            .prepare_login_keys(Zeroizing::new(crate::testing::SECRET))
            .unwrap()
            .unwrap();
        assert!(matches!(prepared.presence.key, LoginKey::Fast(_)));
        assert_eq!(hardware.made.load(SeqCst), made);
        hardware.forgot.store(moved, SeqCst);
        let opened = prepared.open();
        let key = client.binding_hardware_key(prepared.presence.key.slot().unwrap(), opened);
        if moved {
            assert_eq!(key.err(), Some(Error::Forbidden));
            assert!(client.workspace.meta.anchor.as_ref().unwrap().foreign);
            assert!(!client.workspace.bound().unwrap());
            assert!(client.keys().is_err());
            continue;
        }
        assert!(!client.workspace.meta.anchor.as_ref().unwrap().late);
        client
            .apply_login_keys(prepared, &key.unwrap(), now_ms())
            .unwrap();
        assert!(client.workspace.bound().unwrap());
        assert!(storage.get(&client.fast_name().unwrap()).unwrap().is_none());
        assert!(client.workspace.unlock(&crate::testing::SECRET).is_err());
    }
}

#[tokio::test]
async fn a_new_binding_key_cannot_settle_an_older_late_anchor() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let mut client = unlocked(&dir.0, false, Some(storage));
    client.set_presence_key(Arc::new(Hardware::default()));
    client.workspace.meta.anchor = Some(crate::workspace::Anchor {
        handle: vec![1].into(),
        public: vec![2].into(),
        created_at: 1,
        late: true,
        foreign: false,
    });
    let prepared = client
        .prepare_login_keys(Zeroizing::new(crate::testing::SECRET))
        .unwrap()
        .unwrap();
    let opened = prepared.open();
    let key = client
        .binding_hardware_key(prepared.presence.key.slot().unwrap(), opened)
        .unwrap();
    assert!(client.workspace.meta.anchor.as_ref().unwrap().late);
    client.apply_login_keys(prepared, &key, now_ms()).unwrap();
    client.lock();
    assert_eq!(client.unlock_fast().await.unwrap().state, "unlocked");
    assert!(client.workspace.meta.anchor.as_ref().unwrap().late);
}

#[tokio::test]
async fn default_binding_failure_never_falls_back_to_login_only_keys() {
    use std::sync::atomic::Ordering::SeqCst;
    for failure in ["cancel", "unavailable", "lost", "mismatch", "creation"] {
        let dir = TempDir::new();
        let storage = Arc::new(MemoryStorage::default());
        let hardware = Arc::new(Hardware::default());
        let mut client = unlocked(&dir.0, false, Some(storage.clone()));
        client.set_presence_key(hardware.clone());
        log_in(&mut client, 3, now_ms() + DAY).await;
        hardware.declines.store(failure == "cancel", SeqCst);
        hardware.away.store(failure == "unavailable", SeqCst);
        hardware.forgot.store(failure == "lost", SeqCst);
        hardware.wrong_secret.store(failure == "mismatch", SeqCst);
        hardware.create_fails.store(failure == "creation", SeqCst);
        // A new binding makes its key with the answer, outside the client.
        let prepared = client
            .prepare_login_keys(Zeroizing::new(crate::testing::SECRET))
            .unwrap()
            .unwrap();
        let key = prepared.open();
        assert!(key.is_err());
        // Rejection happens before any network authorization or commit.
        assert!(client.complete_login_unlock(prepared, key).await.is_err());
        assert!(client.keys().is_err());
        assert!(client.root.is_none());
        assert!(!client.workspace.bound().unwrap());
        assert!(!client.workspace.meta.bound_declined);
        assert!(
            storage
                .get(&client.bound_name().unwrap())
                .unwrap()
                .is_none()
        );
        assert_eq!(client.prepare_fast_unlock().err(), Some(Error::NotFound));
    }
}

#[tokio::test]
async fn default_binding_rejects_late_or_mismatched_hardware_answers() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.set_presence_key(Arc::new(Hardware::default()));
    log_in(&mut client, 3, now_ms() + DAY).await;
    let prepared = client
        .prepare_login_keys(Zeroizing::new(crate::testing::SECRET))
        .unwrap()
        .unwrap();
    assert_eq!(
        client.apply_login_keys(prepared, &[0; 32], now_ms()),
        Err(Error::IntegrityFailed)
    );
    assert!(client.keys().is_err());
    let prepared = client
        .prepare_login_keys(Zeroizing::new(crate::testing::SECRET))
        .unwrap()
        .unwrap();
    let key = prepared.open();
    client.lock();
    assert_eq!(
        client.complete_login_unlock(prepared, key).await.err(),
        Some(Error::Locked)
    );
    assert!(!client.workspace.bound().unwrap());
    assert!(
        storage
            .get(&client.bound_name().unwrap())
            .unwrap()
            .is_none()
    );
}

#[test]
fn default_binding_does_not_treat_temporarily_unavailable_enclave_as_unsupported() {
    use std::sync::atomic::Ordering::SeqCst;
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    let mut client = unlocked(&dir.0, false, Some(storage));
    client.set_presence_key(hardware.clone());
    client.workspace.meta.anchor = Some(crate::workspace::Anchor {
        handle: vec![1].into(),
        public: vec![2].into(),
        created_at: 1,
        late: false,
        foreign: false,
    });
    hardware.no_presence.store(true, SeqCst);
    hardware.create_fails.store(true, SeqCst);
    let prepared = client
        .prepare_login_keys(Zeroizing::new(crate::testing::SECRET))
        .unwrap()
        .unwrap();
    assert!(matches!(prepared.open(), Err(Error::Unavailable(_))));
    assert!(prepared.presence.key.slot().is_none());
    assert!(client.keys().is_err());
    assert!(!client.workspace.meta.bound_declined);
}

#[test]
fn default_binding_respects_a_persisted_explicit_unbind() {
    use std::sync::atomic::Ordering::SeqCst;
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.set_presence_key(hardware.clone());
    bind_offline(&mut client, &hardware, &storage, false);
    let keys = client.keys.take().unwrap();
    client
        .workspace
        .unbind_device(&keys, &crate::testing::SECRET)
        .unwrap();
    storage.delete(&client.bound_name().unwrap()).unwrap();
    drop(client);
    let mut client = Client::open(crate::testing::config(false), &dir.0, Some(storage)).unwrap();
    client.set_presence_key(hardware.clone());
    let made = hardware.made.load(SeqCst);
    assert!(client.workspace.meta.bound_declined);
    assert!(
        client
            .prepare_login_keys(Zeroizing::new(crate::testing::SECRET))
            .unwrap()
            .is_none()
    );
    // Fast unlock may create its own key; automatic binding remains off.
    assert!(!client.workspace.bound().unwrap());
    assert_eq!(hardware.made.load(SeqCst), made + 1);
    client.workspace.unlock(&crate::testing::SECRET).unwrap();
}

#[tokio::test]
async fn old_unbound_fast_unlock_requires_login_before_hardware_migration() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let mut client = unlocked(&dir.0, false, Some(storage));
    client.enable_fast_unlock().unwrap();
    client.lock();
    let prepared = client.prepare_fast_unlock().unwrap();
    let key = prepared.open();
    client.set_presence_key(Arc::new(Hardware::default()));
    assert_eq!(
        client.prepare_fast_unlock().err(),
        Some(Error::AuthRequired)
    );
    assert_eq!(
        client.complete_fast_unlock(prepared, key).await.err(),
        Some(Error::AuthRequired)
    );
    assert!(client.keys().is_err());
}

#[test]
fn default_binding_keeps_compatibility_without_hardware_or_a_credential_store() {
    for has_store in [false, true] {
        let dir = TempDir::new();
        let storage =
            has_store.then(|| Arc::new(MemoryStorage::default()) as Arc<dyn SecureStorage>);
        let mut client = unlocked(&dir.0, false, storage);
        if !has_store {
            client.set_presence_key(Arc::new(Hardware::default()));
        }
        assert!(
            client
                .prepare_login_keys(Zeroizing::new(crate::testing::SECRET))
                .unwrap()
                .is_none()
        );
        assert!(!client.workspace.bound().unwrap());
        client.workspace.unlock(&crate::testing::SECRET).unwrap();
    }
}

#[tokio::test]
async fn fast_unlock_with_the_person_restores_the_login() {
    use std::sync::atomic::Ordering::SeqCst;
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    // Hardware fast unlock is still available after an explicit device unbind.
    client.workspace.meta.bound_declined = true;
    client.set_presence_key(hardware.clone());
    let principal = log_in(&mut client, 3, now_ms() + DAY).await;

    // A login unlock turns fast unlock on and keeps the login.
    client.after_login_unlock().unwrap();
    let status = client.status().unwrap();
    assert!(status.fast_unlock);
    assert_eq!(status.fast_presence, Some(Presence::Biometrics));
    // The store keeps only the hardware's handle and peer.
    let stored = storage.get(&client.fast_name().unwrap()).unwrap().unwrap();
    assert!(matches!(
        decode::<FastKey>(&stored, MAX_RECORD).unwrap(),
        FastKey::Present { .. }
    ));
    client.lock();
    assert_eq!(client.status().unwrap().principal, None);

    // Declining leaves the device locked, with fast unlock on.
    hardware.declines.store(true, SeqCst);
    assert_eq!(client.unlock_fast().await.err(), Some(Error::Forbidden));
    let status = client.status().unwrap();
    assert_eq!(status.state, "locked");
    assert!(status.fast_unlock);

    hardware.declines.store(false, SeqCst);
    let status = client.unlock_fast().await.unwrap();
    assert_eq!(status.state, "unlocked");
    assert_eq!(status.principal, Some(principal.to_text()));
    assert_eq!(hardware.opened.load(SeqCst), 2);
    // Turned off and on again, the restored login is kept again.
    client.disable_fast_unlock().unwrap();
    client.enable_fast_unlock().unwrap();
    assert!(client.workspace.store.sealed(KEPT_LOGIN).unwrap().is_some());

    // An expired login is not restored, and goes.
    let expired = crate::login::kept_for_tests(3, now_ms() - 1);
    client
        .workspace
        .put_private(client.keys().unwrap(), KEPT_LOGIN, &expired)
        .unwrap();
    client.lock();
    assert_eq!(client.unlock_fast().await.unwrap().principal, None);
    assert!(client.workspace.store.sealed(KEPT_LOGIN).unwrap().is_none());

    // Turned off by the person: the kept login goes and a login unlock
    // leaves fast unlock off.
    log_in(&mut client, 3, now_ms() + DAY).await;
    client.after_login_unlock().unwrap();
    assert!(client.workspace.store.sealed(KEPT_LOGIN).unwrap().is_some());
    assert!(!client.disable_fast_unlock().unwrap().fast_unlock);
    assert!(client.workspace.store.sealed(KEPT_LOGIN).unwrap().is_none());
    client.after_login_unlock().unwrap();
    assert!(!client.status().unwrap().fast_unlock);
    // Turned on again by the person, it keeps the login again.
    assert!(client.enable_fast_unlock().unwrap().fast_unlock);
    assert!(client.workspace.store.sealed(KEPT_LOGIN).unwrap().is_some());

    // A key the hardware no longer opens turns fast unlock off.
    client.lock();
    hardware.forgot.store(true, SeqCst);
    assert_eq!(client.unlock_fast().await.err(), Some(Error::AuthRequired));
    assert!(!client.status().unwrap().fast_unlock);
}

#[tokio::test]
async fn logout_forgets_login_and_fast_unlock_but_keeps_account_data() {
    for locked in [false, true] {
        let dir = TempDir::new();
        let storage = Arc::new(MemoryStorage::default());
        let mut client = unlocked(&dir.0, true, Some(storage.clone()));
        client.set_presence_key(Arc::new(Hardware::default()));
        log_in(&mut client, 3, now_ms() + DAY).await;
        client.after_login_unlock().unwrap();
        client
            .vault_create("note", &note("kept after logout"))
            .unwrap();
        let account = client.account().unwrap().id;
        let device = client.workspace.meta.device_id;
        let fast_name = client.fast_name().unwrap();
        assert!(storage.get(&fast_name).unwrap().is_some());
        assert!(
            !client
                .workspace
                .store
                .sealed_keys(KEPT_LOGIN)
                .unwrap()
                .is_empty()
        );
        if locked {
            client.lock();
            assert!(client.resident.is_some());
        }
        let status = client.logout().unwrap();
        assert_eq!(status.state, "logged_out");
        assert_eq!(status.account, None);
        assert!(!status.fast_unlock);
        assert!(!status.resident);
        assert!(client.login.is_none());
        assert!(storage.get(&fast_name).unwrap().is_none());
        assert_eq!(client.accounts().unwrap().len(), 1);
        assert_eq!(client.logout().unwrap().state, "logged_out");

        drop(client);
        let mut reopened =
            Client::open(crate::testing::config(true), &dir.0, Some(storage)).unwrap();
        assert_eq!(reopened.status().unwrap().state, "logged_out");
        reopened.switch_account(&account).unwrap();
        assert_eq!(reopened.workspace.meta.device_id, device);
        assert!(
            !reopened.workspace.meta.fast_declined,
            "logout keeps the preference"
        );
        assert!(
            reopened
                .workspace
                .store
                .sealed_keys(KEPT_LOGIN)
                .unwrap()
                .is_empty()
        );
        assert_eq!(reopened.unlock_fast().await.err(), Some(Error::NotFound));
        // The new browser login opens the same encrypted workspace.
        reopened.keys = Some(reopened.workspace.unlock(&crate::testing::SECRET).unwrap());
        crate::testing::warm(&mut reopened);
        reopened.load_root().await.unwrap();
        assert_eq!(
            reopened.vault_list(&Filter::default()).unwrap()[0]
                .item
                .title,
            "kept after logout"
        );
        log_in(&mut reopened, 3, now_ms() + DAY).await;
        reopened.after_login_unlock().unwrap();
        assert!(reopened.status().unwrap().fast_unlock);
    }
}

#[tokio::test]
async fn fast_unlock_without_the_person_keeps_no_login() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    log_in(&mut client, 3, now_ms() + DAY).await;
    client.after_login_unlock().unwrap();
    let status = client.status().unwrap();
    assert!(status.fast_unlock);
    assert_eq!(status.fast_presence, None);
    assert!(client.workspace.store.sealed(KEPT_LOGIN).unwrap().is_none());
    client.lock();
    let status = client.unlock_fast().await.unwrap();
    assert_eq!((status.state, status.principal), ("unlocked", None));

    // A credential store that does not decode is a key that is gone.
    storage.set(&client.fast_name().unwrap(), &[1; 32]).unwrap();
    client.lock();
    assert_eq!(client.unlock_fast().await.err(), Some(Error::AuthRequired));
    assert!(!client.status().unwrap().fast_unlock);
}

#[test]
fn background_online_keeps_only_the_device_key() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, true, None);
    let signing = client.keys().unwrap().signing.clone();
    client.lock();
    let status = client.status().unwrap();
    assert_eq!(status.state, "locked");
    assert!(status.resident && status.background_online);
    assert_eq!(*client.signing().unwrap(), *signing);
    assert_eq!(client.keys().err(), Some(Error::Locked));
    assert_eq!(client.roots().err(), Some(Error::Locked));
    assert_eq!(client.vault_show("x").err(), Some(Error::NotFound));
    client.shutdown();
    assert_eq!(client.signing().err(), Some(Error::Locked));

    let other = TempDir::new();
    let mut plain = unlocked(&other.0, false, None);
    plain.lock();
    assert!(!plain.status().unwrap().resident);
    assert_eq!(plain.signing().err(), Some(Error::Locked));
}

#[test]
fn reset_starts_a_new_device() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.vault_create("note", &note("gone")).unwrap();
    client.enable_fast_unlock().unwrap();
    let name = client.fast_name().unwrap();
    let hint = client.hint_name().unwrap();
    let other_dir = TempDir::new();
    let other = unlocked(&other_dir.0, false, Some(storage.clone()));
    let token = crate::connect::HintToken {
        token: "fixture".into(),
        expires_at: u64::MAX,
    };
    for slot in [&hint, &other.hint_name().unwrap()] {
        storage
            .set(slot, &serde_json::to_vec(&token).unwrap())
            .unwrap();
    }
    let before = client.status().unwrap().device_id;
    let status = client.reset().unwrap();
    assert!(status.device_id.is_some());
    assert_ne!(status.device_id, before);
    assert_eq!(status.state, "logged_out");
    assert_eq!(status.pending_sync, 0);
    assert!(storage.get(&name).unwrap().is_none());
    assert!(storage.get(&hint).unwrap().is_none());
    assert_eq!(other.stored_hint_token().unwrap(), Some(token));
    // The new workspace is the one on disk.
    drop(client);
    let reopened = Client::open(crate::testing::config(false), &dir.0, None).unwrap();
    assert_eq!(reopened.status().unwrap().device_id, status.device_id);
}

fn other_account() -> AccountRef {
    AccountRef {
        id: "0k0g2081040g2081040g".parse().unwrap(),
        home: Principal::from_text("aaaaa-aa").unwrap(),
        issuer: "https://dmsg.test/u/0k0g2081040g2081040g".into(),
    }
}

#[test]
fn accounts_keep_separate_workspaces() {
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, None);
    let first = crate::testing::account();
    client.vault_create("note", &note("first")).unwrap();
    let first_device = client.status().unwrap().device_id;

    // A second account on the same device: its own device and data.
    let second = other_account();
    client.select(Slot::Account(second.id)).unwrap();
    assert_eq!(client.keys().err(), Some(Error::Locked));
    let keys = client.workspace.unlock_provisional().unwrap();
    client
        .workspace
        .bind(&keys, second.clone(), &crate::testing::SECRET)
        .unwrap();
    client.keys = Some(client.workspace.unlock(&crate::testing::SECRET).unwrap());
    let root = crate::root::RootKeys::single(1, [6; 32]);
    client.save_root(&root).unwrap();
    client.root = Some(root);
    assert_ne!(client.status().unwrap().device_id, first_device);
    assert!(client.vault_list(&Filter::default()).unwrap().is_empty());
    client.vault_create("note", &note("second")).unwrap();

    let listed = client.accounts().unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|a| a.bound));
    assert_eq!(
        listed.iter().find(|a| a.current).unwrap().account,
        second.id.to_string()
    );

    // Switching locks; the other account's data is not readable from here.
    let status = client.switch_account(&first.id).unwrap();
    assert_eq!(status.state, "locked");
    assert_eq!(status.account, Some(first.id.to_string()));
    assert_eq!(status.device_id, first_device);
    assert_eq!(
        client
            .switch_account(&"0m0g2081040g2081040g".parse().unwrap())
            .err(),
        Some(Error::NotFound)
    );

    // A restart opens the account selected last.
    drop(client);
    let reopened = Client::open(crate::testing::config(false), &dir.0, None).unwrap();
    assert_eq!(
        reopened.status().unwrap().account,
        Some(first.id.to_string())
    );
}

#[test]
fn a_login_workspace_becomes_its_account() {
    let dir = TempDir::new();
    let mut client = Client::open(crate::testing::config(false), &dir.0, None).unwrap();
    let status = client.status().unwrap();
    assert_eq!((status.state, status.device_id), ("logged_out", None));
    assert_eq!(client.agent_runtime().err(), Some(Error::AuthRequired));

    let principal = Principal::from_slice(&[7; 29]);
    client.select(Slot::Login(principal)).unwrap();
    let device = client.status().unwrap().device_id;
    assert!(device.is_some());
    client.keys = Some(client.workspace.unlock_provisional().unwrap());
    let account = crate::testing::account();
    let keys = client.keys.take().unwrap();
    client
        .workspace
        .bind(&keys, account.clone(), &crate::testing::SECRET)
        .unwrap();
    client.keys = Some(keys);
    client.adopt(&account.id).unwrap();
    assert!(client.keys().is_ok());
    assert_eq!(client.status().unwrap().device_id, device);
    assert!(
        !dir.path("logins")
            .join(principal.to_text())
            .join(WORKSPACE)
            .exists()
    );
    assert!(
        client
            .agent_runtime()
            .unwrap()
            .starts_with(dir.path("accounts").join(account.id.to_string()))
    );
    assert_eq!(client.accounts().unwrap().len(), 1);
}

/// Bind `client`'s workspace to a new key of `hardware`, as
/// [`Client::bind_device`] does once the user home answered.
fn bind_offline(client: &mut Client, hardware: &Hardware, storage: &MemoryStorage, biometry: bool) {
    let (handle, peer, secret) = hardware.create(biometry).unwrap();
    let slot = BoundSlot {
        handle: handle.into(),
        peer: peer.into(),
        biometry: biometry.then(|| hardware.biometry_state().unwrap()),
        biometry_only: false,
        created_at: 0,
    };
    storage
        .set(&client.bound_name().unwrap(), &canonical(&slot))
        .unwrap();
    let keys = client.keys.take().unwrap();
    client
        .workspace
        .bind_device(&keys, &crate::testing::SECRET, &secret, slot.id(), now_ms())
        .unwrap();
    client.keys = Some(keys);
}

#[tokio::test]
async fn a_committed_binding_keeps_its_hardware_slot_when_wal_cleanup_is_blocked() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.set_presence_key(hardware.clone());
    let (handle, peer, secret) = hardware.create(false).unwrap();
    let slot = BoundSlot {
        handle: handle.into(),
        peer: peer.into(),
        biometry: None,
        biometry_only: false,
        created_at: 0,
    };
    let name = client.bound_name().unwrap();
    let reader = rusqlite::Connection::open(client.slot_dir(&client.slot).join(WORKSPACE)).unwrap();
    reader
        .execute_batch("BEGIN; SELECT value FROM sealed;")
        .unwrap();
    assert!(matches!(
        client.bind_device_keys(slot, &crate::testing::SECRET, &secret, now_ms(), true),
        Err(Error::Unavailable(_))
    ));
    assert!(client.workspace.bound().unwrap());
    assert!(storage.get(&name).unwrap().is_some());
    assert!(hardware.discarded.lock().unwrap().is_empty());
    assert!(client.keys().is_err());
    assert!(client.root.is_none());
    reader.execute_batch("ROLLBACK").unwrap();
    // The same slot recovers the committed LDK and content after retrying
    // cleanup. Deleting it on the earlier error would lose this workspace.
    assert_eq!(client.unlock_fast().await.unwrap().state, "unlocked");
}

#[test]
fn failed_fast_unlock_cleanup_locks_the_client_until_it_can_retry() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.enable_fast_unlock().unwrap();
    let reader = rusqlite::Connection::open(client.slot_dir(&client.slot).join(WORKSPACE)).unwrap();
    reader
        .execute_batch("BEGIN; SELECT value FROM sealed;")
        .unwrap();
    assert!(matches!(
        client.disable_fast_unlock(),
        Err(Error::Unavailable(_))
    ));
    assert!(client.keys().is_err());
    assert!(client.root.is_none());
    assert!(storage.get(&client.fast_name().unwrap()).unwrap().is_none());
    reader.execute_batch("ROLLBACK").unwrap();
    let status = client.disable_fast_unlock().unwrap();
    assert!(!status.fast_unlock);
    client.workspace.unlock(&crate::testing::SECRET).unwrap();
}

#[test]
fn a_rolled_back_binding_discards_only_its_unused_hardware_slot() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.set_presence_key(hardware.clone());
    let (handle, peer, secret) = hardware.create(false).unwrap();
    let slot = BoundSlot {
        handle: handle.into(),
        peer: peer.into(),
        biometry: None,
        biometry_only: false,
        created_at: 0,
    };
    let name = client.bound_name().unwrap();
    let database =
        rusqlite::Connection::open(client.slot_dir(&client.slot).join(WORKSPACE)).unwrap();
    database.execute_batch("CREATE TRIGGER reject_binding BEFORE INSERT ON sealed WHEN NEW.key = 'ldk-bound' BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
    let handle_bytes = slot.handle.to_vec();
    assert!(matches!(
        client.bind_device_keys(slot, &crate::testing::SECRET, &secret, now_ms(), true),
        Err(Error::Unavailable(_))
    ));
    assert!(!client.workspace.bound().unwrap());
    assert!(storage.get(&name).unwrap().is_none());
    assert!(hardware.discarded.lock().unwrap().contains(&handle_bytes));
    assert!(client.keys().is_err());
    // The original login wrapping remains usable after the rollback.
    client.workspace.unlock(&crate::testing::SECRET).unwrap();
}

#[tokio::test]
async fn a_device_bound_workspace_keeps_its_slot_through_failures_and_logout() {
    use std::sync::atomic::Ordering::SeqCst;
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.set_presence_key(hardware.clone());
    log_in(&mut client, 3, now_ms() + DAY).await;
    client.after_login_unlock().unwrap();
    let fast_name = client.fast_name().unwrap();
    bind_offline(&mut client, &hardware, &storage, false);
    // What binding leaves: the slot, and fast unlock through it alone.
    storage.delete(&fast_name).unwrap();
    let bound_name = client.bound_name().unwrap();
    let status = client.status().unwrap();
    assert!(status.device_bound && status.fast_unlock);

    // Fast unlock asks the hardware for the slot's secret.
    client.lock();
    let opened = hardware.opened.load(SeqCst);
    assert_eq!(client.unlock_fast().await.unwrap().state, "unlocked");
    assert_eq!(hardware.opened.load(SeqCst), opened + 1);

    // Declined, unavailable now, or even lost: nothing is deleted and
    // nothing falls back.
    for flag in [&hardware.declines, &hardware.away, &hardware.forgot] {
        client.lock();
        flag.store(true, SeqCst);
        assert!(client.unlock_fast().await.is_err());
        flag.store(false, SeqCst);
        assert!(storage.get(&bound_name).unwrap().is_some());
        let status = client.status().unwrap();
        assert!(status.device_bound && status.fast_unlock);
    }

    // Fast unlock off and on again, then a logout: the slot stays.
    client.unlock_fast().await.unwrap();
    assert!(!client.disable_fast_unlock().unwrap().fast_unlock);
    assert!(client.enable_fast_unlock().unwrap().fast_unlock);
    assert!(storage.get(&fast_name).unwrap().is_none());
    client.logout().unwrap();
    assert!(storage.get(&bound_name).unwrap().is_some());
}

#[tokio::test]
async fn a_fingerprint_only_slot_is_lost_once_the_fingerprints_change() {
    use std::sync::atomic::Ordering::SeqCst;
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.set_presence_key(hardware.clone());
    bind_offline(&mut client, &hardware, &storage, true);
    let name = client.bound_name().unwrap();
    let slot = storage.get(&name).unwrap().unwrap();
    client.lock();
    // Without its Touch ID keyboard the key is only unavailable now.
    hardware.away.store(true, SeqCst);
    assert!(hardware.biometry_state().is_none());
    assert!(matches!(
        client.unlock_fast().await,
        Err(Error::Unavailable(_))
    ));
    assert_eq!(storage.get(&name).unwrap().unwrap(), slot);
    assert!(client.status().unwrap().fast_unlock);
    assert!(client.workspace.bound().unwrap());
    // Reconnecting restores fast unlock with the original slot.
    hardware.away.store(false, SeqCst);
    assert_eq!(client.unlock_fast().await.unwrap().state, "unlocked");
    client.lock();
    // Other fingerprints: the key is gone for good, and still nothing
    // is deleted.
    hardware.fingerprints.store(1, SeqCst);
    hardware.forgot.store(true, SeqCst);
    assert_eq!(
        client.unlock_fast().await.err(),
        Some(Error::IntegrityFailed)
    );
    assert_eq!(storage.get(&name).unwrap().unwrap(), slot);
    assert!(client.workspace.bound().unwrap());
}

#[tokio::test]
async fn strict_biometry_does_not_require_an_enrollment_digest() {
    struct CurrentSet;
    impl PresenceKey for CurrentSet {
        fn presence(&self) -> Option<Presence> {
            Some(Presence::Biometrics)
        }
        fn supports_biometry_only(&self) -> bool {
            true
        }
        fn biometry_state(&self) -> Option<Hash> {
            None
        }
        fn create(&self, only: bool) -> Result<(Vec<u8>, Vec<u8>, Zeroizing<Key>)> {
            assert!(only);
            Ok((vec![1], vec![2], Zeroizing::new([7; 32])))
        }
        fn open(&self, handle: &[u8], context: &[u8], only: bool) -> Result<Zeroizing<Key>> {
            assert_eq!(handle, &[1]);
            assert_eq!(context, &[2]);
            assert!(only);
            Ok(Zeroizing::new([7; 32]))
        }
        fn confirm(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }
    let dir = TempDir::new();
    let mut client = unlocked(&dir.0, false, Some(Arc::new(MemoryStorage::default())));
    log_in(&mut client, 3, now_ms() + DAY).await;
    client.set_presence_key(Arc::new(CurrentSet));
    let opened = client.prepare_device_binding(true).unwrap().open().unwrap();
    let slot = opened.slot.as_ref().unwrap();
    assert_eq!(slot.biometry, None);
    assert!(slot.biometry_only());
    let saved: BoundSlot = crate::codec::decode(&crate::codec::canonical(slot), 4096).unwrap();
    assert!(saved.biometry_only());
    assert_eq!(*saved.open(&CurrentSet).unwrap(), [7; 32]);
    // Existing iOS records infer their policy from the enrollment digest.
    let legacy = BoundSlot {
        handle: vec![1].into(),
        peer: vec![2].into(),
        biometry: Some(Hash::new([3; 32])),
        biometry_only: false,
        created_at: 0,
    };
    assert!(legacy.biometry_only());
    assert_eq!(saved.id(), legacy.id());
}

#[tokio::test]
async fn migrating_a_bound_slot_preserves_old_key_until_checkpoint_and_recovers_staging() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    *hardware.tier.lock().unwrap() = Some("aes-gcm-256-v1");
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.set_presence_key(hardware.clone());
    log_in(&mut client, 3, now_ms() + DAY).await;

    // Initial legacy binding (handle[0] == 7 -> reported as "rsa-oaep-v1").
    let (h1, p1, s1) = hardware.create(false).unwrap();
    let legacy_slot = BoundSlot {
        handle: h1.clone().into(),
        peer: p1.into(),
        biometry: None,
        biometry_only: false,
        created_at: 100,
    };
    client
        .bind_device_keys(legacy_slot, &crate::testing::SECRET, &s1, now_ms(), true)
        .unwrap();
    assert_eq!(
        client.device_binding_status().unwrap()["bound_tier"],
        "rsa-oaep-v1"
    );

    // 1. Cancelled/dropped migration before commit discards orphan and keeps legacy slot intact.
    let opened = client
        .prepare_migrate_device_binding()
        .unwrap()
        .open()
        .unwrap();
    let cancelled_handle = opened.slot.as_ref().unwrap().handle.to_vec();
    drop(opened);
    assert!(
        hardware
            .discarded
            .lock()
            .unwrap()
            .contains(&cancelled_handle)
    );
    assert!(!hardware.discarded.lock().unwrap().contains(&h1));
    assert_eq!(
        client.device_binding_status().unwrap()["bound_tier"],
        "rsa-oaep-v1"
    );

    // 2. SQLite rollback before commit cleans up staging and orphan key, leaving old slot intact.
    let opened = client
        .prepare_migrate_device_binding()
        .unwrap()
        .open()
        .unwrap();
    let rolled_back_handle = opened.slot.as_ref().unwrap().handle.to_vec();
    let db = rusqlite::Connection::open(client.slot_dir(&client.slot).join(WORKSPACE)).unwrap();
    db.execute_batch("CREATE TRIGGER reject_rebind BEFORE INSERT ON sealed WHEN NEW.key = 'ldk-bound' BEGIN SELECT RAISE(ABORT, 'rebind failure'); END;").unwrap();
    assert!(matches!(
        client.migrate_device_binding_keys(opened, &crate::testing::SECRET, now_ms()),
        Err(Error::Unavailable(_))
    ));
    db.execute_batch("DROP TRIGGER reject_rebind;").unwrap();
    assert!(
        hardware
            .discarded
            .lock()
            .unwrap()
            .contains(&rolled_back_handle)
    );
    assert!(!hardware.discarded.lock().unwrap().contains(&h1));
    assert!(
        storage
            .get(&client.bound_staging_name().unwrap())
            .unwrap()
            .is_none()
    );
    // Legacy slot still unlocks after rollback.
    assert_eq!(client.unlock_fast().await.unwrap().state, "unlocked");
    log_in(&mut client, 3, now_ms() + DAY).await;

    // 3. Post-commit checkpoint failure keeps staging slot recoverable and does NOT delete old alias.
    let opened = client
        .prepare_migrate_device_binding()
        .unwrap()
        .open()
        .unwrap();
    let staged_handle = opened.slot.as_ref().unwrap().handle.to_vec();
    let reader = rusqlite::Connection::open(client.slot_dir(&client.slot).join(WORKSPACE)).unwrap();
    reader
        .execute_batch("BEGIN; SELECT value FROM sealed;")
        .unwrap();
    assert!(matches!(
        client.migrate_device_binding_keys(opened, &crate::testing::SECRET, now_ms()),
        Err(Error::Unavailable(_))
    ));
    assert_eq!(
        client.bound_slot().unwrap().unwrap().handle.as_slice(),
        staged_handle.as_slice()
    );
    assert!(!hardware.discarded.lock().unwrap().contains(&h1));
    assert!(!hardware.discarded.lock().unwrap().contains(&staged_handle));
    reader.execute_batch("ROLLBACK").unwrap();
    assert_eq!(client.unlock_fast().await.unwrap().state, "unlocked");
    log_in(&mut client, 3, now_ms() + DAY).await;

    // A better tier since then: a retry that rolls back must not overwrite the
    // sole usable staged slot.
    hardware
        .older
        .store(staged_handle[0], std::sync::atomic::Ordering::SeqCst);
    let retry = client
        .prepare_migrate_device_binding()
        .unwrap()
        .open()
        .unwrap();
    db.execute_batch("CREATE TRIGGER reject_retry BEFORE INSERT ON sealed WHEN NEW.key = 'ldk-bound' BEGIN SELECT RAISE(ABORT, 'retry failure'); END;").unwrap();
    assert!(
        client
            .migrate_device_binding_keys(retry, &crate::testing::SECRET, now_ms())
            .is_err()
    );
    db.execute_batch("DROP TRIGGER reject_retry").unwrap();
    assert_eq!(
        client.bound_slot().unwrap().unwrap().handle.as_slice(),
        staged_handle
    );
    assert!(hardware.discarded.lock().unwrap().contains(&h1));
    assert_eq!(client.unlock_fast().await.unwrap().state, "unlocked");
    log_in(&mut client, 3, now_ms() + DAY).await;

    // A clean migration now promotes the final key and discards the previous key.
    let opened = client
        .prepare_migrate_device_binding()
        .unwrap()
        .open()
        .unwrap();
    let final_handle = opened.slot.as_ref().unwrap().handle.to_vec();
    let status = client
        .migrate_device_binding_keys(opened, &crate::testing::SECRET, now_ms())
        .unwrap();
    assert_eq!(status["bound_tier"], "aes-gcm-256-v1");
    assert_eq!(status["binding_upgrade_available"], false);
    assert!(
        storage
            .get(&client.bound_staging_name().unwrap())
            .unwrap()
            .is_none()
    );
    assert!(hardware.discarded.lock().unwrap().contains(&staged_handle));
    assert!(!hardware.discarded.lock().unwrap().contains(&final_handle));
    client.lock();
    assert_eq!(client.unlock_fast().await.unwrap().state, "unlocked");
    assert_eq!(
        client.device_binding_status().unwrap()["bound_tier"],
        "aes-gcm-256-v1"
    );
}

#[tokio::test]
async fn a_weaker_or_equal_hardware_tier_never_replaces_a_slot() {
    let dir = TempDir::new();
    let hardware = Arc::new(Hardware::default());
    // The first handle this double makes counts as the older Android tier.
    hardware.made.store(1, std::sync::atomic::Ordering::SeqCst);
    *hardware.tier.lock().unwrap() = Some("se-hybrid-v1");
    let mut client = unlocked(&dir.0, false, Some(Arc::new(MemoryStorage::default())));
    client.set_presence_key(hardware.clone());
    log_in(&mut client, 3, now_ms() + DAY).await;
    let (handle, peer, secret) = hardware.create(false).unwrap();
    let slot = BoundSlot {
        handle: handle.into(),
        peer: peer.into(),
        biometry: None,
        biometry_only: false,
        created_at: 100,
    };
    client
        .bind_device_keys(slot, &crate::testing::SECRET, &secret, now_ms(), true)
        .unwrap();
    for (now, better) in [
        ("se-hybrid-v1", false),
        ("se-p256-v1", false),
        ("windows-hello-v1", false),
    ] {
        *hardware.tier.lock().unwrap() = Some(now);
        assert_eq!(
            client.device_binding_status().unwrap()["binding_upgrade_available"],
            better
        );
        assert!(matches!(
            client.prepare_migrate_device_binding(),
            Err(Error::Unavailable(_))
        ));
    }
    assert!(hardware.discarded.lock().unwrap().is_empty());

    // The better key was there when asked, but creating it fell back.
    let made = DeviceBinding {
        account: client.account().unwrap().id,
        generation: client.session_generation,
        hardware: hardware.clone(),
        biometry_only: false,
        replaces: Some((Hash::new([1; 32]), "se-p256-v1")),
    };
    *hardware.tier.lock().unwrap() = Some("se-p256-v1");
    assert!(matches!(made.open(), Err(Error::Unavailable(_))));
    assert_eq!(hardware.discarded.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn resetting_releases_every_unlock_key_the_hardware_holds() {
    let dir = TempDir::new();
    let storage = Arc::new(MemoryStorage::default());
    let hardware = Arc::new(Hardware::default());
    let mut client = unlocked(&dir.0, false, Some(storage.clone()));
    client.set_presence_key(hardware.clone());
    log_in(&mut client, 3, now_ms() + DAY).await;
    client
        .bind_device_keys(
            BoundSlot {
                handle: vec![21; 10].into(),
                peer: vec![21; 65].into(),
                biometry: None,
                biometry_only: false,
                created_at: 100,
            },
            &crate::testing::SECRET,
            &[23; 32],
            now_ms(),
            true,
        )
        .unwrap();
    // A migration stopped before its commit left a staged slot.
    let staged = client.bound_staging_name().unwrap();
    storage
        .set(
            &staged,
            &canonical(&BoundSlot {
                handle: vec![31; 10].into(),
                peer: vec![31; 65].into(),
                biometry: None,
                biometry_only: false,
                created_at: 200,
            }),
        )
        .unwrap();
    let bound = client.bound_name().unwrap();
    client.reset().unwrap();
    assert!(storage.get(&bound).unwrap().is_none());
    assert!(storage.get(&staged).unwrap().is_none());
    let discarded = hardware.discarded.lock().unwrap();
    assert!(discarded.contains(&vec![21; 10]) && discarded.contains(&vec![31; 10]));
}

#[test]
fn decline_initial_binding_skips_hardware_prompts_on_provisional_setup() {
    use std::sync::atomic::Ordering::SeqCst;
    for interactive_create in [false, true] {
        let dir = TempDir::new();
        let storage = Arc::new(MemoryStorage::default());
        let hardware = Arc::new(Hardware::default());
        hardware
            .interactive_create
            .store(interactive_create, SeqCst);
        let mut client =
            Client::open(crate::testing::config(false), &dir.0, Some(storage)).unwrap();
        client.set_presence_key(hardware.clone());
        client.require_fast_presence();

        let principal = Principal::from_slice(&[9; 29]);
        client.select(Slot::Login(principal)).unwrap();
        let keys = client.workspace.unlock_provisional().unwrap();
        client.workspace.meta.anchor = Some(crate::workspace::Anchor {
            handle: vec![1].into(),
            public: vec![2].into(),
            created_at: 1,
            late: false,
            foreign: false,
        });
        client.decline_initial_binding().unwrap();

        let account = crate::testing::account();
        client
            .workspace
            .bind(&keys, account.clone(), &crate::testing::SECRET)
            .unwrap();
        client.keys = Some(keys);
        client.adopt(&account.id).unwrap();

        assert!(
            client
                .prepare_login_keys(Zeroizing::new(crate::testing::SECRET))
                .unwrap()
                .is_none()
        );
        assert!(client.keys().is_ok());
        assert!(!client.workspace.bound().unwrap());
        assert!(client.workspace.meta.bound_declined);
        assert_eq!(client.workspace.meta.fast_declined, interactive_create);
        assert_eq!(hardware.opened.load(SeqCst), 0);
        if interactive_create {
            assert_eq!(hardware.made.load(SeqCst), 0);
            assert!(!client.status().unwrap().fast_unlock);
        } else {
            assert_eq!(hardware.made.load(SeqCst), 1);
            assert!(client.status().unwrap().fast_unlock);
        }
        assert_eq!(client.decline_initial_binding(), Err(Error::Forbidden));
    }
}
