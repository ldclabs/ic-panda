use super::*;
use dmsg_types::{Environment, handle::HandleInit};
use icrc_ledger_types::icrc1::account::Account;
use std::{cell::Cell, future::ready};

#[tokio::test]
async fn discard_unregistered_sample_preserves_dispatched_registrations() {
    use crate::client::Slot;

    let dir = crate::testing::TempDir::new();
    let mut client = Client::open(crate::testing::config(false), &dir.0, None).unwrap();
    let principal = crate::testing::login(&mut client, 11).await.principal;
    client.select(Slot::Login(principal)).unwrap();
    let path = client.slot_dir(&client.slot);

    client
        .discard_unregistered_sample(Principal::anonymous())
        .unwrap();
    assert!(path.exists());
    client.discard_unregistered_sample(principal).unwrap();
    assert!(!path.exists());

    crate::testing::login(&mut client, 11).await;
    client.select(Slot::Login(principal)).unwrap();
    client.keys = Some(client.workspace.unlock_provisional().unwrap());
    let mut journal = Journal {
        home: crate::testing::account().home,
        caller: principal,
        account: None,
        request: Request::Create(CreateAccount {
            device: client.workspace.device_input(ControllerRole::Administrator),
            op_id: Hash::new([1; 32]),
            expires_at: now_ms() + 60_000,
            proof: Ed25519Signature::new([0; 64]),
            admission: None,
            root_op_id: None,
        }),
        stage: Stage::Unknown,
    };
    for stage in [Stage::Unknown, Stage::Confirmed, Stage::Rejected] {
        journal.stage = stage;
        client.save_journal(&journal).unwrap();
        client.discard_unregistered_sample(principal).unwrap();
        if stage != Stage::Rejected {
            assert!(client.status().unwrap().setup_pending);
            let keys = client.keys.take();
            client.discard_unregistered_sample(principal).unwrap();
            assert!(path.exists());
            client.keys = keys;
        }
    }
    assert!(!path.exists());
    assert_eq!(client.session_state().state, "logged_out");
}

#[test]
fn discard_unregistered_sample_keeps_an_adopted_account_even_when_locked() {
    use crate::client::{Slot, WORKSPACE};

    let dir = crate::testing::TempDir::new();
    let mut client = Client::open(crate::testing::config(false), &dir.0, None).unwrap();
    let principal = Principal::from_slice(&[11; 29]);
    client.select(Slot::Login(principal)).unwrap();
    let keys = client.workspace.unlock_provisional().unwrap();
    let account = crate::testing::account();
    client
        .workspace
        .bind(&keys, account.clone(), &crate::testing::SECRET)
        .unwrap();
    client.keys = Some(keys);
    client.adopt(&account.id).unwrap();
    client.lock();
    client.discard_unregistered_sample(principal).unwrap();
    assert_eq!(client.session_state().account, Some(account.id.to_string()));
    assert!(client.slot_dir(&client.slot).join(WORKSPACE).exists());
}

#[test]
fn document_pending_reads_the_journal_and_excludes_other_account_operations() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    let account = client.account().unwrap().clone();
    assert!(!client.document_pending().unwrap());
    let mutation = AccountMutation {
        account_id: account.id,
        expected_version: 1,
        command: AccountCommand::UpdatePrincipal {
            document: b"{}".to_vec().into(),
        },
        approval: Approval {
            device_id: client.workspace.meta.device_id,
            security_epoch: 1,
            sequence: 0,
            request_id: Hash::new([1; 32]),
            expires_at: 1,
            signature: Ed25519Signature::new([0; 64]),
            hardware: None,
        },
    };
    let mut journal = Journal {
        home: account.home,
        caller: Principal::anonymous(),
        account: Some(account.id),
        request: Request::Mutate(mutation.clone()),
        stage: Stage::Prepared,
    };
    for (stage, pending) in [
        (Stage::Prepared, true),
        (Stage::Unknown, true),
        (Stage::Confirmed, false),
        (Stage::Rejected, false),
    ] {
        journal.stage = stage;
        client.save_journal(&journal).unwrap();
        assert_eq!(client.document_pending().unwrap(), pending);
    }
    journal.stage = Stage::Unknown;
    journal.request = Request::Mutate(AccountMutation {
        command: AccountCommand::EnablePrincipal {
            principal_type: dmsg_types::agent::PrincipalType::Person,
        },
        ..mutation
    });
    client.save_journal(&journal).unwrap();
    assert!(client.pending().unwrap().is_some());
    assert!(!client.document_pending().unwrap());
    client.lock();
    assert_eq!(client.document_pending(), Err(Error::Locked));
}

#[test]
fn confirming_a_device_key_rules_out_the_old_sequence_before_the_next_read() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    let state = crate::testing::account_state(&client);
    let account = state.info.account_id;
    client.observe(&account, &state.security).unwrap();
    let command = AccountCommand::SetDevicePqKey {
        device_id: client.workspace.meta.device_id,
        suite: XWING_SUITE.into(),
        public_key: client.ensure_local_pq_key().unwrap().to_vec().into(),
    };
    let mutation = client.prepare_mutation(&state, command, None).unwrap();
    client.confirm_version(&mutation).unwrap();

    let seen = client.seen(state.info.home_user, &account).unwrap();
    let mut replica = state.security;
    assert_eq!(replica.check_version(seen), Err(Error::PolicyStale));
    replica.snapshot.account_version += 1;
    replica
        .devices
        .get_mut(&mutation.approval.device_id)
        .unwrap()
        .next_sequence += 1;
    assert_eq!(replica.check_version(seen), Ok(()));
    assert!(client.pending().unwrap().is_none());
}

#[test]
fn confirmed_root_mutation_keeps_its_version_floor_after_reopen() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    let state = crate::testing::account_state(&client);
    let account = state.info.account_id;
    client.observe(&account, &state.security).unwrap();
    let mutation = client
        .prepare_mutation(
            &state,
            AccountCommand::ReserveRoot {
                expected_generation: 0,
                op_id: Hash::new([1; 32]),
            },
            None,
        )
        .unwrap();
    let mut journal = Journal {
        home: state.info.home_user,
        caller: Principal::anonymous(),
        account: Some(account),
        request: Request::Mutate(mutation),
        stage: Stage::Unknown,
    };
    client.save_journal(&journal).unwrap();
    client.record_verified_account(&account, &state).unwrap();
    journal.stage = Stage::Confirmed;
    client.save_journal(&journal).unwrap();
    assert!(
        client
            .take_fresh_verified_account(&account, state.security.certified_at)
            .unwrap()
            .is_none()
    );
    drop(client);

    let mut reopened = crate::testing::reopen_fixture(&dir.0).unwrap();
    assert!(reopened.pending().unwrap().is_none());
    assert_eq!(
        reopened.observe(&account, &state.security),
        Err(Error::PolicyStale)
    );
    let mut caught_up = state.security.clone();
    caught_up.snapshot.account_version += 1;
    reopened.observe(&account, &caught_up).unwrap();
    caught_up.snapshot.security_epoch -= 1;
    assert_eq!(
        reopened.observe(&account, &caught_up),
        Err(Error::PolicyStale)
    );
}

/// `get_handle_config` from a registry before the revenue account (schema
/// 9), as the mainnet handle answered on 2026-10-17.
const SCHEMA_9: &str = "4449444c036c08fc80e50d7995b487de0871a9cbadc30968d397c0ea0a01f0e2cb820b7dee9e89f00b02a2d2bea80c68c0ead8890e026b03cbf2f8607f9994c6bb027fdbcefad80f7f6d680100e80300001168747470733a2f2f646d73672e6e65742f010a00000000020000a7010101904e01010a000000000130926b0101010a00000000020000a6010101010a000000000130926b0101";

#[test]
fn handle_config_reads_registries_with_or_without_other_fields() {
    let old: HandleConfig = candid::decode_one(&hex::decode(SCHEMA_9).unwrap()).unwrap();
    assert_eq!(old.ledger_fee, 10_000);
    assert_eq!(old.registration_homes, old.user_homes);

    let current = HandleInit {
        environment: Environment::Production,
        issuer_namespace: "https://dmsg.net/".into(),
        user_homes: old.user_homes.clone(),
        registration_homes: old.registration_homes.clone(),
        ledger: old.ledger,
        ledger_fee: old.ledger_fee,
        revenue: Account::from(old.ledger),
        max_pending: 1_000,
        governance: old.ledger,
    };
    let read: HandleConfig = candid::decode_one(&candid::encode_one(&current).unwrap()).unwrap();
    assert_eq!(
        (read.user_homes, read.ledger, read.ledger_fee),
        (old.user_homes, old.ledger, old.ledger_fee)
    );
}

#[tokio::test]
async fn a_completed_setup_step_leaves_the_next_its_full_budget() {
    let retries = SetupRetries([Duration::ZERO; 2]);
    let registering = Cell::new(2);
    retries
        .run(|| {
            ready(if registering.get() > 0 {
                registering.set(registering.get() - 1);
                Err(Error::Unavailable("network: ic timeout".into()))
            } else {
                Ok(())
            })
        })
        .await
        .unwrap();
    let attempts = Cell::new(0);
    let result = retries
        .run(|| {
            attempts.set(attempts.get() + 1);
            ready(Err::<(), _>(Error::ExecutionUnknown))
        })
        .await;
    assert_eq!(result, Err(Error::ExecutionUnknown));
    assert_eq!(attempts.get(), 3);
}

#[tokio::test]
async fn setup_preserves_definitive_errors_and_relay_cooldowns() {
    for error in [
        Error::Locked,
        Error::AuthRequired,
        Error::QuotaExceeded,
        Error::DeviceNotApproved,
        Error::IntegrityFailed,
        Error::Forbidden,
        Error::Unavailable("busy: 90000".into()),
        Error::Unavailable("storage: io".into()),
    ] {
        let attempts = Cell::new(0);
        let result = SetupRetries([Duration::ZERO; 2])
            .run(|| {
                attempts.set(attempts.get() + 1);
                ready(Err::<(), _>(error.clone()))
            })
            .await;
        assert_eq!(result, Err(error));
        assert_eq!(attempts.get(), 1);
    }
}

fn certified_security_batch(
    home: Principal,
    account: &AccountId,
    snapshot: Option<&SecuritySnapshot>,
    now: u64,
) -> (CertifiedBatch, Vec<u8>) {
    use dmsg_types::CertifiedEntry;
    use ic_certification_v3::{Certificate, empty, fork, labeled, leaf};

    let (value, witness) = match snapshot {
        Some(snapshot) => {
            let value = canonical(snapshot);
            let witness = labeled(account.as_slice(), leaf(value.clone()));
            (Some(value.into()), witness)
        }
        None => (None, empty()),
    };
    let mut nanos = now * 1_000_000;
    let mut time = Vec::new();
    loop {
        let byte = (nanos & 127) as u8;
        nanos >>= 7;
        time.push(byte | if nanos > 0 { 128 } else { 0 });
        if nanos == 0 {
            break;
        }
    }
    let tree = fork(
        labeled(
            b"canister",
            labeled(
                home.as_slice(),
                labeled(b"certified_data", leaf(witness.digest())),
            ),
        ),
        labeled(b"time", leaf(time)),
    );
    let key = ic_verify_bls_signature::PrivateKey::deserialize(&[1; 32]).unwrap();
    let signature = key.sign(&[b"\x0dic-state-root".as_slice(), &tree.digest()].concat());
    let certificate = Certificate {
        tree,
        signature: signature.serialize().to_vec(),
        delegation: None,
    };
    let mut root =
        hex::decode("308182301d060d2b0601040182dc7c0503010201060c2b0601040182dc7c05030201036100")
            .unwrap();
    root.extend(key.public_key().serialize());
    let batch = CertifiedBatch {
        schema: 1,
        canister: home,
        certificate: [vec![0xd9, 0xd9, 0xf7], canonical(&certificate)]
            .concat()
            .into(),
        entries: vec![CertifiedEntry {
            key: account.as_slice().to_vec().into(),
            value,
            witness: canonical(&witness).into(),
        }],
    };
    (batch, root)
}

#[test]
fn verify_account_treats_version_skew_as_policy_stale_and_same_version_mismatch_as_integrity_failed()
 {
    let dir = crate::testing::TempDir::new();
    let client = crate::testing::unlocked(&dir.0, false, None);
    let mut state = crate::testing::account_state(&client);
    state.security.snapshot.devices_root = digest("dmsg/devices/v1", &state.security.devices);
    state.security.snapshot.content_root_generation = 0;
    let home = state.info.home_user;
    let account = state.info.account_id;
    let now = now_ms();

    let (batch, root) =
        certified_security_batch(home, &account, Some(&state.security.snapshot), now);
    // Matching version verifies cleanly.
    verify_account(
        home,
        &account,
        state.info.clone(),
        &batch,
        state.security.devices.clone(),
        &root,
        now,
    )
    .unwrap();

    // ReserveRoot / CommitRoot advances account_version without changing devices:
    // hitting two replicas across that update must return PolicyStale, not IntegrityFailed.
    let mut newer_info = state.info.clone();
    newer_info.account_version += 1;
    assert_eq!(
        verify_account(
            home,
            &account,
            newer_info,
            &batch,
            state.security.devices.clone(),
            &root,
            now,
        )
        .err(),
        Some(Error::PolicyStale)
    );

    // Certified absence alongside a present AccountInfo is replica lag -> PolicyStale.
    let (absent_batch, root_absent) = certified_security_batch(home, &account, None, now);
    assert_eq!(
        verify_account(
            home,
            &account,
            state.info.clone(),
            &absent_batch,
            state.security.devices.clone(),
            &root_absent,
            now,
        )
        .err(),
        Some(Error::PolicyStale)
    );

    // Forged absence (omitting value without an absence witness) stays IntegrityFailed.
    let mut forged = batch.clone();
    forged.entries[0].value = None;
    assert_eq!(
        verify_account(
            home,
            &account,
            state.info.clone(),
            &forged,
            state.security.devices.clone(),
            &root,
            now,
        )
        .err(),
        Some(Error::IntegrityFailed)
    );

    // A field mismatch at the same version and epoch stays IntegrityFailed.
    let mut tampered = state.info.clone();
    tampered.recovery_delay_ms += 1;
    assert_eq!(
        verify_account(
            home,
            &account,
            tampered,
            &batch,
            state.security.devices.clone(),
            &root,
            now,
        )
        .err(),
        Some(Error::IntegrityFailed)
    );
}

#[test]
fn verify_security_and_bundle_distinguish_certified_absence_and_version_skew() {
    let dir = crate::testing::TempDir::new();
    let client = crate::testing::unlocked(&dir.0, false, None);
    let mut state = crate::testing::account_state(&client);
    state.security.snapshot.devices_root = digest("dmsg/devices/v1", &state.security.devices);
    state.security.snapshot.content_root_generation = 0;
    let home = state.info.home_user;
    let account = state.info.account_id;
    let now = now_ms();

    let (absent, root) = certified_security_batch(home, &account, None, now);
    assert_eq!(
        verify_security_bundle(
            home,
            &account,
            &absent,
            Err(Error::NotFound),
            None,
            &root,
            now
        )
        .err(),
        Some(Error::NotFound)
    );
    assert_eq!(
        verify_security(
            home,
            &account,
            &absent,
            state.security.devices.clone(),
            &root,
            now,
        )
        .err(),
        Some(Error::NotFound)
    );

    let (batch, root) =
        certified_security_batch(home, &account, Some(&state.security.snapshot), now);
    // A genuine certificate that is minutes off is this device's clock; a
    // forged one stays tampering whatever the time.
    let read_at = |batch: &CertifiedBatch, now| {
        verify_security(
            home,
            &account,
            batch,
            state.security.devices.clone(),
            &root,
            now,
        )
        .err()
        .map(|error| crate::error_code(&error))
    };
    for off in [now + 3 * dmsg_types::MINUTE, now - 3 * dmsg_types::MINUTE] {
        assert_eq!(read_at(&batch, off).as_deref(), Some("CLOCK_SKEW"));
        let mut altered = batch.clone();
        altered.entries[0].value.as_mut().unwrap()[0] ^= 1;
        assert_eq!(read_at(&altered, off).as_deref(), Some("INTEGRITY_FAILED"));
    }
    let mut forged = batch.clone();
    forged.entries[0].value = None;
    // An absent device bundle cannot vouch for an invalid absence witness.
    assert_eq!(
        verify_security_bundle(
            home,
            &account,
            &forged,
            Err(Error::NotFound),
            None,
            &root,
            now
        )
        .err(),
        Some(Error::IntegrityFailed)
    );
    assert_eq!(
        verify_security_bundle(
            home,
            &account,
            &batch,
            Err(Error::NotFound),
            None,
            &root,
            now
        )
        .err(),
        Some(Error::PolicyStale)
    );
    assert_eq!(
        verify_security(
            home,
            &account,
            &forged,
            state.security.devices.clone(),
            &root,
            now,
        )
        .err(),
        Some(Error::IntegrityFailed)
    );

    // Cross-replica skew between security_snapshot_batch and get_device_bundle -> PolicyStale.
    let mut newer_bundle = state.security.snapshot.clone();
    newer_bundle.account_version += 1;
    assert_eq!(
        verify_security_bundle(
            home,
            &account,
            &batch,
            Ok((newer_bundle, state.security.devices.clone())),
            None,
            &root,
            now,
        )
        .err(),
        Some(Error::PolicyStale)
    );

    // Same-version tampered device map stays IntegrityFailed.
    let mut bad_bundle = state.security.snapshot.clone();
    bad_bundle.devices_root = Hash::new([9; 32]);
    assert_eq!(
        verify_security_bundle(
            home,
            &account,
            &batch,
            Ok((bad_bundle, state.security.devices.clone())),
            None,
            &root,
            now,
        )
        .err(),
        Some(Error::IntegrityFailed)
    );
}

#[tokio::test]
async fn registration_preflight_and_admission_cache_selection() {
    use futures_util::FutureExt;
    use std::future::pending;
    let home_a = Principal::from_slice(&[1, 1]);
    let home_b = Principal::from_slice(&[2, 2]);
    let home_c = Principal::from_slice(&[3, 3]);
    let caller = Principal::from_slice(&[9, 9]);
    let other_caller = Principal::from_slice(&[8, 8]);
    let now = 1_000_000;
    let ticket = AdmissionTicket {
        expires_at: now + 120_000,
        signature: Ed25519Signature::new([7; 64]),
    };

    // Reuse cached home and ticket across multi-home retries while > 60s remains.
    let cached = (home_b, caller, ticket.clone());
    assert_eq!(
        pick_registration_home(&[home_a, home_b], caller, Some(&cached), now).unwrap(),
        (home_b, Some(ticket.clone()))
    );

    // Near expiry (<= 60s), other caller, or retired home drops the cache.
    let (_, reused_near_expiry) =
        pick_registration_home(&[home_a, home_b], caller, Some(&cached), now + 60_000).unwrap();
    assert!(reused_near_expiry.is_none());
    let (_, reused_other) =
        pick_registration_home(&[home_a, home_b], other_caller, Some(&cached), now).unwrap();
    assert!(reused_other.is_none());
    let (picked, reused_retired) =
        pick_registration_home(&[home_a, home_c], caller, Some(&cached), now).unwrap();
    assert!(picked == home_a || picked == home_c);
    assert!(reused_retired.is_none());

    #[allow(deprecated)]
    let user_init = |admission_key: Option<Hash>| UserInit {
        environment: dmsg_types::Environment::Local,
        issuer_namespace: "https://dmsg.test/u/".into(),
        home_cose: home_a,
        handle_canister: home_a,
        payment_canister: Principal::anonymous(),
        commerce_canister: home_a,
        membership_canister: home_a,
        max_accounts: 100,
        daily_new_accounts: 10,
        principal_origin: "https://id.dmsg.test".into(),
        directory_canister: home_a,
        governance: home_a,
        admission_key,
    };

    // Admission errors are ignored when the home does not require admission.
    assert!(matches!(
        resolve_registration_preflight(ready(Ok(None)), ready(Ok(user_init(None))), pending(),)
            .now_or_never()
            .expect("optional requests must not delay the verdict"),
        Ok(RegistrationPreflight::Ready(None))
    ));

    // Admission errors propagate when the home requires admission.
    assert_eq!(
        resolve_registration_preflight(
            ready(Ok(None)),
            ready(Ok(user_init(Some(Hash::new([1; 32]))))),
            ready(Err(Error::Unavailable("relay UNAVAILABLE: down".into()))),
        )
        .await
        .err(),
        Some(Error::Unavailable("relay UNAVAILABLE: down".into()))
    );

    // Existing account takes precedence over admission failures.
    let existing = (home_a, AccountId([5; 12]));
    assert!(matches!(
        resolve_registration_preflight(
            ready(Ok(Some(existing))),
            pending(),
            pending(),
        ).now_or_never().expect("optional requests must not delay the verdict"),
        Ok(RegistrationPreflight::Existing(found)) if found == existing
    ));

    // Required admission succeeds and returns the ticket.
    assert!(matches!(
        resolve_registration_preflight(
            ready(Ok(None)),
            ready(Ok(user_init(Some(Hash::new([1; 32]))))),
            ready(Ok(ticket.clone())),
        ).await,
        Ok(RegistrationPreflight::Ready(Some(t))) if t == ticket
    ));

    // A temporarily failing home lookup still lets the issued ticket reach the retry cache.
    let mut cached = None;
    let result = resolve_registration_preflight(
        ready(Err(Error::PolicyStale)),
        ready(Err(Error::AuthRequired)),
        async {
            cached = Some(ticket.clone());
            Ok(ticket.clone())
        },
    )
    .await;
    assert_eq!(result.err(), Some(Error::PolicyStale));
    assert_eq!(cached, Some(ticket));
}

#[test]
fn verified_account_cache_invalidation_and_single_consumption() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    let mut state = crate::testing::account_state(&client);
    state.security.snapshot.devices_root = digest("dmsg/devices/v1", &state.security.devices);
    let account = state.info.account_id;
    let certified_at = state.security.certified_at;

    // Fresh entry is consumed once and tolerates small clock skew (now < certified_at).
    client.record_verified_account(&account, &state).unwrap();
    assert!(
        client
            .take_fresh_verified_account(&account, certified_at.saturating_sub(2_000))
            .unwrap()
            .is_some()
    );
    assert!(
        client
            .take_fresh_verified_account(&account, certified_at)
            .unwrap()
            .is_none()
    );

    // Entries older than 30s or belonging to another account are rejected.
    client.record_verified_account(&account, &state).unwrap();
    assert!(
        client
            .take_fresh_verified_account(&account, certified_at + VERIFIED_ACCOUNT_MAX_AGE_MS + 1)
            .unwrap()
            .is_none()
    );
    client.record_verified_account(&account, &state).unwrap();
    assert!(
        client
            .take_fresh_verified_account(&AccountId([9; 12]), certified_at)
            .unwrap()
            .is_none()
    );

    // Observing a newer Security clears any older verified_account.
    client.record_verified_account(&account, &state).unwrap();
    let mut newer = state.security.clone();
    newer.snapshot.account_version += 1;
    client.observe(&account, &newer).unwrap();
    assert!(
        client
            .take_fresh_verified_account(&account, certified_at)
            .unwrap()
            .is_none()
    );

    // lock() clears verified_account and admission_cache.
    state.security = newer;
    state.info.account_version += 1;
    client.record_verified_account(&account, &state).unwrap();
    client.admission_cache = Some((
        state.info.home_user,
        Principal::from_slice(&[7]),
        AdmissionTicket {
            expires_at: certified_at + 120_000,
            signature: Ed25519Signature::new([3; 64]),
        },
    ));
    client.lock();
    assert!(client.verified_account.is_none());
    assert!(client.admission_cache.is_none());
}

fn smtp_test_certificate(
    home: Principal,
    root_tree: &ic_certification_v3::HashTree,
    now: u64,
) -> (Vec<u8>, Vec<u8>) {
    use ic_certification_v3::{Certificate, HashTree, fork, labeled, leaf};
    let mut nanos = now * 1_000_000;
    let mut time = Vec::new();
    loop {
        let byte = (nanos & 127) as u8;
        nanos >>= 7;
        time.push(byte | if nanos > 0 { 128 } else { 0 });
        if nanos == 0 {
            break;
        }
    }
    let tree: HashTree = fork(
        labeled(
            b"canister",
            labeled(
                home.as_slice(),
                labeled(b"certified_data", leaf(root_tree.digest())),
            ),
        ),
        labeled(b"time", leaf(time)),
    );
    let key = ic_verify_bls_signature::PrivateKey::deserialize(&[2; 32]).unwrap();
    let signature = key.sign(&[b"\x0dic-state-root".as_slice(), &tree.digest()].concat());
    let certificate = Certificate {
        tree,
        signature: signature.serialize().to_vec(),
        delegation: None,
    };
    let mut root =
        hex::decode("308182301d060d2b0601040182dc7c0503010201060c2b0601040182dc7c05030201036100")
            .unwrap();
    root.extend(key.public_key().serialize());
    (
        [vec![0xd9, 0xd9, 0xf7], canonical(&certificate)].concat(),
        root,
    )
}

fn certified_security_with_pq_batch(
    home: Principal,
    account: &AccountId,
    snapshot: &SecuritySnapshot,
    pq_snapshot: Option<&PqSnapshot>,
    now: u64,
) -> (CertifiedBatch, Vec<u8>) {
    use dmsg_types::CertifiedEntry;
    use ic_certification_v3::{fork, labeled, leaf, pruned};

    let sec_bytes = canonical(snapshot);
    let pq_key = pq_leaf_key(account);
    let (pq_val, root_tree, sec_witness, pq_witness) = match pq_snapshot {
        Some(pq) => {
            let pq_bytes = canonical(pq);
            let sec_leaf = labeled(account.as_slice(), leaf(sec_bytes.clone()));
            let pq_leaf = labeled(pq_key.as_slice(), leaf(pq_bytes.clone()));
            let (full, sec_w, pq_w) = if account.as_slice() < pq_key.as_slice() {
                (
                    fork(sec_leaf.clone(), pq_leaf.clone()),
                    fork(sec_leaf.clone(), pruned(pq_leaf.digest())),
                    fork(pruned(sec_leaf.digest()), pq_leaf),
                )
            } else {
                (
                    fork(pq_leaf.clone(), sec_leaf.clone()),
                    fork(pruned(pq_leaf.digest()), sec_leaf.clone()),
                    fork(pq_leaf, pruned(sec_leaf.digest())),
                )
            };
            (Some(pq_bytes.into()), full, sec_w, pq_w)
        }
        None => {
            let sec_leaf = labeled(account.as_slice(), leaf(sec_bytes.clone()));
            // Single-leaf RbTree: `sec_leaf` itself is a valid witness for both
            // presence of `account` and certified absence of `pq/<account>`.
            (None, sec_leaf.clone(), sec_leaf.clone(), sec_leaf)
        }
    };

    let (certificate, root) = smtp_test_certificate(home, &root_tree, now);
    let batch = CertifiedBatch {
        schema: 1,
        canister: home,
        certificate: certificate.into(),
        entries: vec![
            CertifiedEntry {
                key: account.as_slice().to_vec().into(),
                value: Some(sec_bytes.into()),
                witness: canonical(&sec_witness).into(),
            },
            CertifiedEntry {
                key: pq_key.into(),
                value: pq_val,
                witness: canonical(&pq_witness).into(),
            },
        ],
    };
    (batch, root)
}

#[test]
fn verify_security_and_trust_evidence_with_certified_pq_leaf() {
    let dir = crate::testing::TempDir::new();
    let client = crate::testing::unlocked(&dir.0, false, None);
    let mut state = crate::testing::account_state(&client);
    state.security.snapshot.devices_root = digest("dmsg/devices/v1", &state.security.devices);
    state.security.snapshot.content_root_generation = 2;
    let home = state.info.home_user;
    let account = state.info.account_id;
    let now = now_ms();
    let device_id = client.workspace.meta.device_id;
    let pq_pub = crate::pqc::xwing_public(&[0x55; 32]);
    let commitment = DevicePqCommitment {
        kem_suite: XWING_SUITE.into(),
        kem_digest: pq_kem_key_digest(XWING_SUITE, &pq_pub),
        sig_suite: None,
        sig_digest: None,
    };
    let commitments = BTreeMap::from([(device_id, commitment)]);
    let pq_snap = PqSnapshot {
        schema: dmsg_types::user::PQ_SNAPSHOT_SCHEMA,
        account_id: account,
        home_user: home,
        security_epoch: state.security.snapshot.security_epoch,
        content_root_generation: state.security.snapshot.content_root_generation,
        pq_keys_root: pq_keys_root(&commitments),
        pq_lock: true,
        pq_root_strict: true,
        pq_since_generation: Some(2),
        offline_recovery_digest: None,
        content_root_reset_generation: None,
    };

    // Certified presence of `pq/<account>`.
    let (batch, root) = certified_security_with_pq_batch(
        home,
        &account,
        &state.security.snapshot,
        Some(&pq_snap),
        now,
    );
    let verified = verify_security_with_pq(
        home,
        &account,
        &batch,
        state.security.devices.clone(),
        Some(commitments.clone()),
        &root,
        now,
    )
    .unwrap();
    assert_eq!(verified.pq.as_ref(), Some(&pq_snap));
    assert_eq!(verified.pq_commitments, commitments);

    // Round-trip through `Trust::account` with full PQ evidence fields.
    let namespace = state
        .security
        .snapshot
        .issuer
        .strip_suffix(&account.to_string())
        .unwrap()
        .to_string();
    let trust = crate::evidence::Trust::new(vec![home], namespace.clone(), root.clone());
    let via_evidence = trust
        .account(&verified.evidence, &account, now, now)
        .unwrap();
    assert_eq!(via_evidence.pq.as_ref(), Some(&pq_snap));
    assert_eq!(via_evidence.pq_commitments, commitments);

    // A clone shares the cache, but its deployment settings can change independently.
    let mut other = trust.clone();
    other.namespace.push_str("other/");
    assert_eq!(
        other.account(&verified.evidence, &account, now, now).err(),
        Some(Error::IntegrityFailed)
    );
    let mut other = trust.clone();
    other.root_key.clear();
    assert!(
        other
            .account(&verified.evidence, &account, now, now)
            .is_err()
    );

    // Tampered pq_commitments fails IntegrityFailed.
    let mut bad_evidence = verified.evidence.clone();
    let mut bad_map = commitments.clone();
    bad_map.get_mut(&device_id).unwrap().kem_digest = Hash::new([0xaa; 32]);
    bad_evidence.entries[0].pq_commitments = Some(b64(&canonical(&bad_map)));
    assert_eq!(
        trust.account(&bad_evidence, &account, now, now).err(),
        Some(Error::IntegrityFailed)
    );

    // Half-populated PQ evidence fields (missing witness) fail IntegrityFailed.
    let mut half_evidence = verified.evidence.clone();
    half_evidence.entries[0].pq_witness = None;
    assert_eq!(
        trust.account(&half_evidence, &account, now, now).err(),
        Some(Error::IntegrityFailed)
    );

    // Certified absence of `pq/<account>` succeeds with `pq == None`.
    let (absent_batch, absent_root) =
        certified_security_with_pq_batch(home, &account, &state.security.snapshot, None, now);
    let verified_absent = verify_security_with_pq(
        home,
        &account,
        &absent_batch,
        state.security.devices.clone(),
        None,
        &absent_root,
        now,
    )
    .unwrap();
    assert!(verified_absent.pq.is_none());
    assert!(verified_absent.pq_commitments.is_empty());
    let trust_absent = crate::evidence::Trust::new(vec![home], namespace, absent_root);
    let via_absent = trust_absent
        .account(&verified_absent.evidence, &account, now, now)
        .unwrap();
    assert!(via_absent.pq.is_none());
    assert!(via_absent.evidence.entries[0].pq_witness.is_some());
    assert!(via_absent.evidence.entries[0].pq_value.is_none());

    // Once the home certified either answer, one that says nothing about
    // post-quantum keys is read again, never taken as an older home.
    let mut silent = verified_absent.clone();
    silent.evidence.entries[0].pq_witness = None;
    for pq in [false, true] {
        let seen = Seen { version: None, pq };
        assert_eq!(verified.check_version(seen), Ok(()));
        assert_eq!(verified_absent.check_version(seen), Ok(()));
    }
    assert_eq!(silent.check_version(Seen::default()), Ok(()));
    let seen = Seen {
        version: None,
        pq: true,
    };
    assert_eq!(silent.check_version(seen), Err(Error::PolicyStale));

    // The memory is the home's: it holds before this device knew the account.
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    let known = client.account().unwrap().id;
    let other = AccountId([9; 12]);
    assert_eq!(client.seen(home, &other).unwrap(), Seen::default());
    let mut own = verified_absent.clone();
    own.snapshot.account_id = known;
    client.observe(&known, &own).unwrap();
    assert!(client.seen(home, &other).unwrap().pq);
    own.evidence.entries[0].pq_witness = None;
    own.snapshot.account_version += 1;
    assert_eq!(client.observe(&known, &own), Err(Error::PolicyStale));
}

#[test]
fn pairing_carries_signed_pq_kem_and_respects_pq_lock_compatibility() {
    let dir_admin = crate::testing::TempDir::new();
    let dir_new = crate::testing::TempDir::new();
    let admin = crate::testing::unlocked(&dir_admin.0, false, None);
    let mut joining = Client::open(crate::testing::config(false), &dir_new.0, None).unwrap();
    joining.keys = Some(joining.workspace.unlock_provisional().unwrap());
    let account = admin.account().unwrap().clone();
    let now = now_ms();

    let (_, mut admin_dev) = crate::testing::device(1, None);
    admin_dev.input.device_id = admin.workspace.meta.device_id;
    admin_dev
        .input
        .capabilities
        .push(dmsg_types::user::Capability::RootManage);
    let mut security = crate::testing::security(
        1,
        BTreeMap::from([(admin.workspace.meta.device_id, admin_dev.clone())]),
    );
    let mut state = AccountState {
        info: AccountInfo {
            account_id: account.id,
            issuer: account.issuer.clone(),
            home_user: account.home,
            home_cose: Principal::anonymous(),
            auth_bindings: vec![],
            account_version: 2,
            security_epoch: 1,
            devices: security.devices.clone(),
            recovery_delay_ms: 3 * dmsg_types::DAY,
            recovery_enabled: Some(false),
            pending_recovery: None,
            recovered_device: None,
            current_root: None,
            root_slot: None,
            vault_write_state: dmsg_types::user::VaultWriteState::Ready,
            sensitive_policy: Default::default(),
            approval_keys: Default::default(),
            hardware_policy: vec![],
            successions: None,
            created_at_ms: 1000,
        },
        security: security.clone(),
    };

    // The token as a release before PQ decodes it: every field must be known.
    #[derive(serde::Serialize, serde::Deserialize)]
    struct LegacyPairing {
        format: String,
        home: Principal,
        request: AccountMutation,
    }

    // An approver without a PQ key may still run that release, so the token
    // stays classic and the older administrator can approve it.
    let classic = joining
        .pair_request_for(account.home, account.id, &state, ControllerRole::Member)
        .unwrap();
    let _: LegacyPairing = decode(&unb64(&classic.token).unwrap(), 4096).unwrap();
    let classic_parsed = admin.inspect_pairing_at(&classic.token, now).unwrap();
    assert!(classic_parsed.pq_kem.is_none());

    // A v4 root already refuses classic vault devices, so there the key
    // travels before every approver has registered one.
    let approver = admin.workspace.meta.device_id;
    let mut v4 = state.clone();
    v4.info.current_root = Some(dmsg_types::user::ContentRootRef {
        generation: 2,
        suite: crate::pqc::ROOT_SUITE_V4.into(),
        recovery_enabled: Some(true),
        bundle_digest: Hash::new([3; 32]),
        recipients_digest: Hash::new([4; 32]),
        body_digest: Hash::new([5; 32]),
    });
    assert!(token_carries_pq_kem(&v4, std::iter::once(&approver)));

    // Once every approver holds a PQ key, the token carries the signed X-Wing
    // key, well under the 4,096-byte token limit.
    security.pq_commitments.insert(
        admin.workspace.meta.device_id,
        dmsg_types::user::DevicePqCommitment {
            kem_suite: XWING_SUITE.into(),
            kem_digest: Hash::new([2; 32]),
            sig_suite: None,
            sig_digest: None,
        },
    );
    state.security = security.clone();
    let token = joining
        .pair_request_for(account.home, account.id, &state, ControllerRole::Member)
        .unwrap();
    assert!(token.token.len() <= 4096);
    assert!(decode::<LegacyPairing>(&unb64(&token.token).unwrap(), 4096).is_err());
    let image = crate::qr::png_data(&token.token).unwrap();
    use base64::{Engine, engine::general_purpose::STANDARD};
    let png = STANDARD
        .decode(image.strip_prefix("data:image/png;base64,").unwrap())
        .unwrap();
    assert_eq!(crate::qr::scan(&png).unwrap(), token.token);
    let parsed = admin.inspect_pairing_at(&token.token, now).unwrap();
    let (suite, pq_pub) = parsed
        .pq_kem
        .as_ref()
        .expect("upgraded pairing includes PQ KEM");
    assert_eq!(suite, XWING_SUITE);
    assert_eq!(pq_pub.len(), XWING_PUBLIC_LEN);

    // Without a lock, an upgraded home still enrolls the key with the device;
    // a home that predates PQ never receives the field.
    assert!(matches!(
        parsed.enrollment_command(&security).unwrap(),
        AccountCommand::AddDevice {
            pq_public_key: None,
            ..
        }
    ));
    security.evidence.entries.push(crate::cloud::EvidenceEntry {
        account_id: String::new(),
        value: String::new(),
        witness: String::new(),
        devices: String::new(),
        pq_value: None,
        pq_witness: Some(String::new()),
        pq_commitments: None,
    });
    assert!(matches!(parsed.enrollment_command(&security).unwrap(),
        AccountCommand::AddDevice { pq_public_key: Some(key), .. } if key.as_slice() == pq_pub));

    // Under pq_lock == true, upgraded pairing with pq_kem is accepted, while a
    // legacy VaultUnlock pairing without pq_kem is rejected upfront.
    security.pq = Some(PqSnapshot {
        schema: dmsg_types::user::PQ_SNAPSHOT_SCHEMA,
        account_id: account.id,
        home_user: account.home,
        security_epoch: 1,
        content_root_generation: 1,
        pq_keys_root: Hash::new([1; 32]),
        pq_lock: true,
        pq_root_strict: true,
        pq_since_generation: Some(1),
        offline_recovery_digest: None,
        content_root_reset_generation: None,
    });
    let mut locked = state.clone();
    locked.security.pq = security.pq.clone();
    locked.security.pq_commitments.clear();
    assert!(token_carries_pq_kem(&locked, std::iter::once(&approver)));
    check_pairing_pq_lock(&security, &parsed).unwrap();
    assert!(matches!(parsed.enrollment_command(&security).unwrap(),
        AccountCommand::AddDevice { pq_public_key: Some(key), .. } if key.as_slice() == pq_pub));

    let mut legacy_packet: Pairing = decode(&unb64(&token.token).unwrap(), 4096).unwrap();
    legacy_packet.pq_kem = None;
    let legacy_token = b64(&canonical(&legacy_packet));
    let legacy_parsed = admin.inspect_pairing_at(&legacy_token, now).unwrap();
    assert!(legacy_parsed.pq_kem.is_none());
    assert_eq!(
        check_pairing_pq_lock(&security, &legacy_parsed),
        Err(Error::Forbidden)
    );

    // Tampered PQ KEM possession proof must reject.
    let mut bad_packet: Pairing = decode(&unb64(&token.token).unwrap(), 4096).unwrap();
    bad_packet.pq_kem.as_mut().unwrap().public_key[0] ^= 1;
    let bad_token = b64(&canonical(&bad_packet));
    assert!(admin.inspect_pairing_at(&bad_token, now).is_err());
}

#[test]
fn smtp_recipient_proof_vector() {
    use dmsg_protocol::email::{EmailKeyDescriptorPayload, sign_email_key_descriptor};
    use dmsg_types::user::{Capability, DeviceInput, MLDSA65_SUITE, VaultWriteState};
    use ic_certification_v3::{labeled, leaf};
    use serde_json::json;
    let now = 1_800_000_000_000u64;
    let home = Principal::from_text("rrkah-fqaaa-aaaaa-aaaaq-cai").unwrap();
    let account: AccountId = "040g2081040g2081040g".parse().unwrap();
    let id = Hash::new([3; 32]);
    let ed = ed25519_dalek::SigningKey::from_bytes(&[4; 32]);
    let ml = [5; 32];
    let pq_pub = crate::pqc::mldsa65_public(&ml);
    let xwing = crate::pqc::xwing_public(&[0x39; 32]);
    let devices = BTreeMap::from([(
        id,
        Device {
            input: DeviceInput {
                device_id: id,
                signing_pub: ed.verifying_key().to_bytes().into(),
                hpke_pub: id,
                role: ControllerRole::Administrator,
                capabilities: vec![
                    Capability::ContentSign,
                    Capability::VaultUnlock,
                    Capability::RootManage,
                ],
            },
            added_at: 0,
            added_by: None,
            revoked_at: None,
            next_sequence: 0,
        },
    )]);
    let commitments = BTreeMap::from([(
        id,
        DevicePqCommitment {
            kem_suite: XWING_SUITE.into(),
            kem_digest: pq_kem_key_digest(XWING_SUITE, &xwing),
            sig_suite: Some(MLDSA65_SUITE.into()),
            sig_digest: Some(dmsg_protocol::pq_sig_key_digest(MLDSA65_SUITE, &pq_pub)),
        },
    )]);
    let snapshot = SecuritySnapshot {
        issuer: format!("https://dmsg.test/u/{account}"),
        home_cose: home,
        schema: 5,
        account_id: account,
        home_user: home,
        account_version: 1,
        security_epoch: 1,
        devices_root: digest("dmsg/devices/v1", &devices),
        recovery_delay_ms: 86_400_000,
        recovery_enabled: Some(true),
        pending_recovery_digest: None,
        content_root_generation: 1,
        content_root_digest: Some(id),
        vault_write_state: VaultWriteState::Ready,
        principal_updated_at: None,
    };
    let pq = PqSnapshot {
        schema: 1,
        account_id: account,
        home_user: home,
        security_epoch: 1,
        content_root_generation: 1,
        pq_keys_root: pq_keys_root(&commitments),
        pq_lock: true,
        pq_root_strict: true,
        pq_since_generation: Some(1),
        offline_recovery_digest: None,
        content_root_reset_generation: None,
    };
    let (batch, root) = certified_security_with_pq_batch(home, &account, &snapshot, Some(&pq), now);
    let security = verify_security_with_pq(
        home,
        &account,
        &batch,
        devices.clone(),
        Some(commitments.clone()),
        &root,
        now,
    )
    .unwrap();
    let payload = EmailKeyDescriptorPayload {
        v: 1,
        account_id: account.to_string(),
        email_key_gen: 1,
        created_root_generation: 1,
        bound_root_generation: 1,
        email_xwing_pub: xwing.to_vec().into(),
        pgp_cert_digest: None,
        grace_prev_gen: None,
        grace_until_ms: None,
        issued_at_ms: now,
    };
    let descriptor =
        sign_email_key_descriptor(&snapshot.issuer, &id, &payload, &ed, Some(&ml)).unwrap();
    let classic = sign_email_key_descriptor(&snapshot.issuer, &id, &payload, &ed, None).unwrap();
    let handle_proof = |version: u64| {
        let handle = "alice";
        let value = canonical(&dmsg_types::handle::HandleRecord {
            handle: handle.into(),
            display_handle: None,
            owner_account: account,
            version,
            event_tip: id,
        });
        let mut tree = labeled(handle.as_bytes(), leaf(value.clone()));
        let bucket = dmsg_protocol::handle_bucket(handle);
        for bit in 0..dmsg_protocol::HANDLE_BUCKET_BITS {
            tree = labeled(vec![((bucket >> bit) & 1) as u8], tree);
        }
        let (cert, _) = smtp_test_certificate(home, &tree, now);
        json!({"canister":home.to_text(),"value":b64(&value),"witness":b64(&canonical(&tree)),"certificate":b64(&cert)})
    };
    let vector = json!({"now":now,"root_hex":hex::encode(root),"account":account.to_string(),"canister":home.to_text(),"issuer_namespace":"https://dmsg.test/u/",
        "material":{"user_evidence":security.evidence,"descriptor_cose":b64(&descriptor),"pq_sig_pub":b64(&pq_pub),"handle_proof":handle_proof(1)},
        "transferred_handle":handle_proof(2),"classic_descriptor":b64(&classic)});
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/vectors/client/smtp-recipient-v2.json");
    if std::env::var_os("DMSG_WRITE_SMTP_VECTOR").is_some() {
        std::fs::write(
            &path,
            format!("{}\n", serde_json::to_string_pretty(&vector).unwrap()),
        )
        .unwrap();
    }
    assert_eq!(
        vector,
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap()).unwrap()
    );
}

#[tokio::test]
async fn root_recipients_can_use_local_and_pairing_keys_before_publication() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    crate::testing::login(&mut client, 11).await;
    let ic = client.session().unwrap().ic.clone();
    client.cloud.network(false);
    let own_id = client.workspace.meta.device_id;
    let own_key = client.ensure_local_pq_key().unwrap();
    let peer_id = Hash::new([42; 32]);
    let peer_key = crate::pqc::xwing_public(&[42; 32]);
    let known = [(own_id, own_key.as_slice()), (peer_id, peer_key.as_slice())];
    let mut security = crate::testing::account_state(&client).security;
    for (id, key) in known {
        security.pq_commitments.insert(
            id,
            DevicePqCommitment {
                kem_suite: XWING_SUITE.into(),
                kem_digest: pq_kem_key_digest(XWING_SUITE, key),
                sig_suite: None,
                sig_digest: None,
            },
        );
    }
    let keys =
        fetch_verified_device_pq_keys(&ic, &client.cloud, &security, vec![own_id, peer_id], &known)
            .await
            .unwrap();
    assert_eq!(keys[&own_id], own_key);
    assert_eq!(keys[&peer_id], peer_key);
    let stale = [(peer_id, own_key.as_slice())];
    assert!(
        fetch_verified_device_pq_keys(&ic, &client.cloud, &security, vec![peer_id], &stale)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn pq_mirror_retries_a_lost_reply_after_cooldown() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    let account = client.account().unwrap().id;
    let path = format!("/v1/accounts/{account}/pq-keys");
    let server = crate::testing::scripted_relay(
        &mut client,
        vec![
            ("POST", path.clone(), None),
            (
                "POST",
                path,
                Some(serde_json::json!({"ok": true, "data": {"items": []}})),
            ),
        ],
    )
    .await;
    crate::testing::login(&mut client, 11).await;
    let id = client.workspace.meta.device_id;
    let kem = client.ensure_local_pq_key().unwrap();
    let sig = client.ensure_local_pq_signing_key().unwrap();
    let kem_digest = pq_kem_key_digest(XWING_SUITE, &kem);
    let sig_digest = crate::pqc::pq_sig_key_digest(crate::pqc::MLDSA65_SUITE, &sig);
    let mut security = crate::testing::account_state(&client).security;
    security.certified_at = now_ms();
    security.pq_commitments.insert(
        id,
        DevicePqCommitment {
            kem_suite: XWING_SUITE.into(),
            kem_digest,
            sig_suite: Some(crate::pqc::MLDSA65_SUITE.into()),
            sig_digest: Some(sig_digest),
        },
    );
    client.security = Some(security);
    for attempt in 0..3 {
        if attempt == 2 {
            for deadline in client.pq_mirror_after.values_mut() {
                *deadline = now_ms() - 1;
            }
        }
        assert_eq!(
            sync_device_pq_keys(&client.hold()).await.unwrap(),
            SyncPqOutcome::default()
        );
        for digest in [&kem_digest, &sig_digest] {
            assert!(!client.pq_mirror_due(digest, now_ms()));
            assert_eq!(
                client.pq_mirror_due(digest, now_ms() + 6 * dmsg_types::MINUTE),
                attempt < 2
            );
        }
    }
    assert_eq!(server.await.unwrap().len(), 2);
    client.lock();
    assert!(!client.pq_mirror_due(&kem_digest, now_ms()));
}

#[tokio::test]
async fn paired_pq_kem_is_reused_locally_and_retried_by_sync_until_acknowledged() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    let account = client.account().unwrap().id;
    let path = format!("/v1/accounts/{account}/pq-keys");
    let server = crate::testing::scripted_relay(
        &mut client,
        vec![
            ("POST", path.clone(), None),
            (
                "POST",
                path,
                Some(serde_json::json!({"ok": true, "data": {"items": []}})),
            ),
        ],
    )
    .await;
    crate::testing::login(&mut client, 11).await;
    let own_id = client.workspace.meta.device_id;
    let own_kem = client.ensure_local_pq_key().unwrap();
    let own_sig = client.ensure_local_pq_signing_key().unwrap();
    let own_kem_digest = pq_kem_key_digest(XWING_SUITE, &own_kem);
    let own_sig_digest = crate::pqc::pq_sig_key_digest(crate::pqc::MLDSA65_SUITE, &own_sig);
    // Mark own keys already acknowledged so sync triggers solely for the queued paired key.
    client.pq_mirror_after.insert(own_kem_digest, u64::MAX);
    client.pq_mirror_after.insert(own_sig_digest, u64::MAX);

    let paired_id = Hash::new([77; 32]);
    let paired_kem = crate::pqc::xwing_public(&[77; 32]);
    let paired_digest = pq_kem_key_digest(XWING_SUITE, &paired_kem);
    let mut security = crate::testing::account_state(&client).security;
    security.certified_at = now_ms();
    let mut paired_dev = security.devices[&own_id].clone();
    paired_dev.input.device_id = paired_id;
    security.devices.insert(paired_id, paired_dev);
    security.pq_commitments.insert(
        own_id,
        DevicePqCommitment {
            kem_suite: XWING_SUITE.into(),
            kem_digest: own_kem_digest,
            sig_suite: Some(crate::pqc::MLDSA65_SUITE.into()),
            sig_digest: Some(own_sig_digest),
        },
    );
    security.pq_commitments.insert(
        paired_id,
        DevicePqCommitment {
            kem_suite: XWING_SUITE.into(),
            kem_digest: paired_digest,
            sig_suite: None,
            sig_digest: None,
        },
    );
    client.security = Some(security);

    // Also queue a stale device key not present in `pq_commitments` to verify cleanup.
    let stale_id = Hash::new([88; 32]);
    let stale_digest = client.queue_paired_pq_kem(
        account,
        stale_id,
        XWING_SUITE.into(),
        crate::pqc::xwing_public(&[88; 32]).to_vec(),
    );

    // First immediate attempt fails (dropped reply): key stays queued & reusable locally.
    client
        .mirror_paired_pq_kem_best_effort(
            account,
            paired_id,
            XWING_SUITE.into(),
            paired_kem.to_vec(),
        )
        .await;
    assert!(
        client
            .pending_pq_mirrors
            .contains_key(&(account, paired_digest))
    );
    let local = client.local_pq_kem_keys(&account);
    assert!(local.iter().any(|(id, k)| *id == own_id && k == &own_kem));
    assert!(
        local
            .iter()
            .any(|(id, k)| *id == paired_id && k == &paired_kem)
    );
    assert!(!client.pq_mirror_due(&paired_digest, now_ms()));

    // Within cooldown, sync fast-paths with zero network requests.
    assert_eq!(
        sync_device_pq_keys(&client.hold()).await.unwrap(),
        SyncPqOutcome::default()
    );

    // After cooldown, sync retries outside the lock, clears pending + stale entries, and locks at u64::MAX.
    client.pq_mirror_after.insert(paired_digest, now_ms() - 1);
    assert_eq!(
        sync_device_pq_keys(&client.hold()).await.unwrap(),
        SyncPqOutcome::default()
    );
    assert!(
        !client
            .pending_pq_mirrors
            .contains_key(&(account, paired_digest))
    );
    assert!(
        !client
            .pending_pq_mirrors
            .contains_key(&(account, stale_digest))
    );
    assert_eq!(client.pq_mirror_after.get(&paired_digest), Some(&u64::MAX));
    assert_eq!(server.await.unwrap().len(), 2);
}

#[test]
fn missing_pq_key_error_prefers_unavailable_regardless_of_device_id_order() {
    let low = Hash::new([0x01; 32]);
    let high = Hash::new([0xfe; 32]);
    let unavail = Error::Unavailable("relay: HTTP 503".into());

    let a = BTreeMap::from([(low, Error::IntegrityFailed), (high, unavail.clone())]);
    let b = BTreeMap::from([(low, unavail.clone()), (high, Error::IntegrityFailed)]);
    assert_eq!(missing_pq_key_error(a), Some(unavail.clone()));
    assert_eq!(missing_pq_key_error(b), Some(unavail));

    let only_missing = BTreeMap::from([
        (low, Error::IntegrityFailed),
        (high, Error::IntegrityFailed),
    ]);
    assert_eq!(
        missing_pq_key_error(only_missing),
        Some(Error::IntegrityFailed)
    );
    assert_eq!(missing_pq_key_error(BTreeMap::new()), None);
}
