use super::*;
use crate::approval::Action;
use crate::codec::{canonical, decode};

#[test]
fn recovery_view_binds_the_entire_certified_request_not_only_its_operation_id() {
    let (device, input) = crate::testing::device(9, None);
    let mut pending = dmsg_types::user::PendingRecovery {
        request: dmsg_types::user::RecoveryRequest {
            op_id: Hash::new([7; 32]),
            new_auth: Principal::from_slice(&[8; 29]),
            device: input.input,
            expires_at: 5000,
        },
        execute_after: 4000,
    };
    let original = recovery_view(&pending, &device);
    assert_eq!(
        original["digest"],
        hex::encode(*dmsg_protocol::digest("dmsg/pending-recovery/v1", &pending))
    );
    pending.execute_after += 1;
    let changed = recovery_view(&pending, &device);
    assert_eq!(original["op_id"], changed["op_id"]);
    assert_ne!(original["digest"], changed["digest"]);
}

#[tokio::test]
async fn removing_a_login_discards_its_retained_signing_identity() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    let expires = now_ms() + 60_000;
    let delegated = crate::login::kept_for_tests(42, expires)
        .delegated()
        .unwrap();
    let principal = delegated.principal;
    let ic = Ic::connect(&client.config, delegated.identity)
        .await
        .unwrap();
    client.bound_logins.insert(principal, (ic, expires));
    client
        .accept_pending(&AccountCommand::RemoveAuth { principal })
        .await
        .unwrap();
    assert!(client.bound_logins.is_empty());
}

#[test]
fn changes_survive_the_approval_record() {
    let login = Principal::from_slice(&[7; 29]);
    let changes = [
        AccountChange::BindLogin {
            principal: login.to_text(),
            nonce: Hash::new([1; 32]),
        },
        AccountChange::RemoveLogin {
            principal: login.to_text(),
        },
        AccountChange::Policy {
            policy: SensitivePolicy::default(),
            previous: Some(SensitivePolicy::default()),
        },
        AccountChange::RecoveryDelay { delay_ms: 2 * DAY },
        AccountChange::RecoveryPolicy {
            enabled: false,
            delay_ms: 2 * DAY,
        },
        AccountChange::PqRecoveryPolicy {
            takeover_enabled: true,
            delay_ms: 3 * DAY,
            content_recovery: ContentRecoveryMode::OfflinePqKit {
                kit_id: serde_bytes::ByteArray::new([0x11; 16]),
                suite: dmsg_types::user::XWING_SUITE.into(),
                rk_pub: serde_bytes::ByteBuf::from(crate::pqc::xwing_public(&[0x22; 32]).to_vec()),
            },
            pq_lock: false,
            previous_pq_lock: true,
        },
        AccountChange::DisputeRecovery {
            op_id: Hash::new([2; 32]),
        },
    ];
    let pq_view = changes[5].view();
    assert_eq!(pq_view["change"], "pq_recovery_policy");
    assert_eq!(pq_view["content_recovery"], "offline_pq_kit");
    assert_eq!(pq_view["takeover_authority_warning"], true);
    assert_eq!(pq_view["pq_unlock_history_exposure_warning"], true);
    for change in changes {
        let action = Action::Account {
            change: change.clone(),
        };
        let back: Action = decode(&canonical(&action), 4096).unwrap();
        assert_eq!(back, action);
        change.command().unwrap();
    }
    assert_eq!(
        AccountChange::BindLogin {
            principal: login.to_text(),
            nonce: Hash::new([1; 32]),
        }
        .command()
        .unwrap(),
        AccountCommand::BindAuth {
            principal: login,
            nonce: Hash::new([1; 32]),
        }
    );
    assert!(
        AccountChange::RemoveLogin {
            principal: "not a principal".into()
        }
        .command()
        .is_err()
    );
}

#[tokio::test]
async fn security_view_reports_offline_pq_kit_ready_and_not_stuck_updating() {
    let dir = crate::testing::TempDir::new();
    let mut client = crate::testing::unlocked(&dir.0, false, None);
    let expires = now_ms() + 60_000;
    let kept = crate::login::kept_for_tests(1, expires);
    let delegated = kept.delegated().unwrap();
    let ic = Ic::connect(&client.config, delegated.identity)
        .await
        .unwrap();
    client.login = Some(crate::client::Login {
        principal: delegated.principal,
        ic,
        expires_at: expires,
        kept,
    });
    let account = client.account().unwrap().clone();
    let dev_id = client.workspace.meta.device_id;
    let (_, mut dev) = crate::testing::device(1, None);
    dev.input.device_id = dev_id;
    dev.input.signing_pub = client.workspace.meta.signing_pub;
    dev.input.hpke_pub = client.workspace.meta.hpke_pub;
    dev.input
        .capabilities
        .push(dmsg_types::user::Capability::RootManage);
    let devices = std::collections::BTreeMap::from([(dev_id, dev)]);
    let mut security = crate::testing::security(2, devices.clone());
    let kit_id = serde_bytes::ByteArray::new([0x44; 16]);
    let rk_pub = crate::pqc::xwing_public(&[0x55; 32]);
    let offline_digest = dmsg_protocol::pq_recovery_kit_digest(
        kit_id.as_ref(),
        dmsg_types::user::XWING_SUITE,
        &rk_pub,
    );
    security.pq = Some(dmsg_types::user::PqSnapshot {
        schema: dmsg_types::user::PQ_SNAPSHOT_SCHEMA,
        account_id: account.id,
        home_user: account.home,
        security_epoch: 2,
        content_root_generation: 2,
        pq_keys_root: Hash::new([1; 32]),
        pq_lock: true,
        pq_root_strict: true,
        pq_since_generation: Some(2),
        offline_recovery_digest: Some(offline_digest),
        content_root_reset_generation: None,
    });
    security.pq_commitments.insert(
        dev_id,
        dmsg_types::user::DevicePqCommitment {
            kem_suite: dmsg_types::user::XWING_SUITE.into(),
            kem_digest: Hash::new([2; 32]),
            sig_suite: None,
            sig_digest: None,
        },
    );
    let mut info = dmsg_types::user::AccountInfo {
        account_id: account.id,
        issuer: account.issuer.clone(),
        home_user: account.home,
        home_cose: Principal::anonymous(),
        auth_bindings: vec![delegated.principal],
        account_version: 5,
        security_epoch: 2,
        devices,
        recovery_delay_ms: 3 * DAY,
        recovery_enabled: Some(true),
        pending_recovery: None,
        recovered_device: None,
        current_root: Some(dmsg_types::user::ContentRootRef {
            generation: 2,
            suite: crate::pqc::ROOT_SUITE_V4.into(),
            recovery_enabled: Some(false),
            bundle_digest: Hash::new([3; 32]),
            recipients_digest: Hash::new([4; 32]),
            body_digest: Hash::new([5; 32]),
        }),
        root_slot: None,
        vault_write_state: dmsg_types::user::VaultWriteState::Ready,
        sensitive_policy: SensitivePolicy::default(),
        approval_keys: Default::default(),
        hardware_policy: vec![],
        successions: None,
        created_at_ms: 1000,
    };
    let pq_info = dmsg_types::user::AccountPqInfo {
        account_id: account.id,
        home_user: account.home,
        takeover_enabled: true,
        recovery_delay_ms: 3 * DAY,
        content_recovery: ContentRecoveryMode::OfflinePqKit {
            kit_id,
            suite: dmsg_types::user::XWING_SUITE.into(),
            rk_pub: serde_bytes::ByteBuf::from(rk_pub.to_vec()),
        },
        pq_lock: true,
        pq_root_strict: true,
        pq_since_generation: Some(2),
        offline_recovery_digest: Some(offline_digest),
        content_root_reset_generation: None,
        post_recovery_reset_generation: None,
        device_keys: vec![],
    };
    let state = AccountState {
        info: info.clone(),
        security: security.clone(),
    };
    let stale = AccountChange::PqRecoveryPolicy {
        takeover_enabled: true,
        delay_ms: 3 * DAY,
        content_recovery: ContentRecoveryMode::None,
        pq_lock: false,
        previous_pq_lock: false,
    };
    assert_eq!(stale.reviewed_command(&state), Err(Error::PolicyStale));
    // A schema-4 account on an upgraded home can rewrap its devices while
    // keeping its existing vetKD recovery envelope.
    let mut legacy = state.clone();
    let root = legacy.info.current_root.as_mut().unwrap();
    root.suite = "dmsg-root-v2".into();
    root.recovery_enabled = None;
    legacy.info.recovery_enabled = None;
    legacy.security.snapshot.schema = 4;
    legacy.security.snapshot.recovery_enabled = None;
    let pq = legacy.security.pq.as_mut().unwrap();
    pq.pq_lock = false;
    pq.pq_root_strict = false;
    pq.pq_since_generation = None;
    pq.offline_recovery_digest = None;
    assert!(crate::account::is_pq_root_upgrade_ready(&legacy, &dev_id));
    let root = legacy.info.current_root.as_mut().unwrap();
    root.suite = crate::pqc::ROOT_SUITE_V4.into();
    root.recovery_enabled = Some(true);
    assert!(!crate::account::is_pq_root_upgrade_ready(&legacy, &dev_id));
    let view = client.security_view(&state, Some(&pq_info)).unwrap();
    assert_eq!(view["recovery_updating"], false);
    assert_eq!(view["pq"]["offline_recovery_ready"], true);
    assert_eq!(view["pq"]["content_recovery"], "offline_pq_kit");

    // While RekeyRequired is set (before v4 root commits), recovery_updating is true.
    info.vault_write_state = dmsg_types::user::VaultWriteState::RekeyRequired;
    let pending_state = AccountState { info, security };
    let pending_view = client
        .security_view(&pending_state, Some(&pq_info))
        .unwrap();
    assert_eq!(pending_view["recovery_updating"], true);
    assert_eq!(pending_view["pq"]["offline_recovery_ready"], false);
}
