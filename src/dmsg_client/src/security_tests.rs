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
