//! PocketIC end-to-end integration tests for Phase 1 post-quantum support in
//! `dmsg_user.wasm` and `dmsg_client`:
//!
//! 1. Real ICP BLS subnet certificates certifying `pq/<account>` absence & presence
//!    via `security_snapshot_with_pq_batch` while keeping legacy `SecuritySnapshot`
//!    (schema 5) untouched for unupgraded peers.
//! 2. Strict PQ auto-activation (`pq_root_strict`, `pq_since_generation`), one-way
//!    `pq_lock` anti-downgrade enforcement, and downgrade resetting `pq_since_generation`.
//! 3. Offline `PQ Recovery Kit` (`DMSG-PQK1-...`) + delayed login takeover +
//!    blank-device recovery across a mixed `RootBundle v4 -> v3` chain +
//!    explicit `ResetContentRoot` for lost-card/no-recovery takeover.
//! 4. In-place `dmsg_user` canister upgrade preserving certified `PqSnapshot` and
//!    `DEVICE_PQ_KEYS`.

use candid::{CandidType, Principal, utils::ArgumentEncoder};
use dmsg_client::{
    codec::sha256,
    crypto::hpke_public,
    pqc::{PqRecoveryKit, xwing_public},
    root::{
        OfflineRecoveryTarget, PreviousLink, Recipient, RecipientKeyV4, RecipientV4, RootContext,
        bundle_digests_any, open_offline_recovered, parse_any_bundle, wrap_root, wrap_root_v4,
    },
};
use dmsg_protocol::{authentication::verify_certified_entry, *};
use dmsg_types::{user::*, *};
use ed25519_dalek::{Signer, SigningKey};
use pocket_ic::{PocketIc, PocketIcBuilder};
use serde::de::DeserializeOwned;
use serde_bytes::{ByteArray, ByteBuf};
use std::{path::PathBuf, time::Duration};

const NAMESPACE: &str = "https://dmsg.test/u/";
const PRINCIPAL_ORIGIN: &str = "https://id.dmsg.test";
const ENV_NAME: &str = "local";
const ROOT_SUITE_V3: &str = "dmsg-root-v3";

fn user_wasm() -> Vec<u8> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let candidates = [
        std::env::var_os("DMSG_WASM_DIR").map(PathBuf::from),
        Some(root.join("target/wasm32-unknown-unknown/mobile")),
        Some(root.join("target/wasm32-unknown-unknown/release")),
    ];
    for dir in candidates.into_iter().flatten() {
        let path = dir.join("dmsg_user.wasm");
        if path.exists() {
            return std::fs::read(&path).expect("read dmsg_user.wasm");
        }
    }
    panic!(
        "build dmsg_user.wasm first (e.g. cargo build --profile mobile --target wasm32-unknown-unknown -p dmsg_user)"
    );
}

fn person(n: u8) -> Principal {
    Principal::self_authenticating([n; 32])
}

fn sign_key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

fn device_input(n: u8, hpke_seed: [u8; 32]) -> DeviceInput {
    DeviceInput {
        device_id: Hash::new([n; 32]),
        signing_pub: sign_key(n).verifying_key().to_bytes().into(),
        hpke_pub: Hash::new(hpke_public(&hpke_seed)),
        role: ControllerRole::Administrator,
        capabilities: vec![
            Capability::ContentSign,
            Capability::VaultUnlock,
            Capability::RootManage,
            Capability::FormalApprove,
        ],
    }
}

fn now_ms(ic: &PocketIc) -> u64 {
    nanos_to_millis(ic.get_time().as_nanos_since_unix_epoch())
}

fn update<A: ArgumentEncoder, R: CandidType + DeserializeOwned>(
    ic: &PocketIc,
    canister: Principal,
    caller: Principal,
    method: &str,
    args: A,
) -> R {
    let bytes = ic
        .update_call(canister, caller, method, candid::encode_args(args).unwrap())
        .unwrap_or_else(|e| panic!("{method}: {e:?}"));
    candid::decode_one(&bytes).unwrap_or_else(|e| panic!("decode {method}: {e:?}"))
}

fn query<A: ArgumentEncoder, R: CandidType + DeserializeOwned>(
    ic: &PocketIc,
    canister: Principal,
    caller: Principal,
    method: &str,
    args: A,
) -> R {
    let bytes = ic
        .query_call(canister, caller, method, candid::encode_args(args).unwrap())
        .unwrap_or_else(|e| panic!("{method}: {e:?}"));
    candid::decode_one(&bytes).unwrap_or_else(|e| panic!("decode {method}: {e:?}"))
}

fn single_entry_batch(batch: &CertifiedBatch, key: &[u8]) -> CertifiedBatch {
    let entry = batch
        .entries
        .iter()
        .find(|e| e.key.as_slice() == key)
        .expect("expected certified entry")
        .clone();
    CertifiedBatch {
        schema: batch.schema,
        canister: batch.canister,
        certificate: batch.certificate.clone(),
        entries: vec![entry],
    }
}

fn verify_security_and_pq(
    batch: &CertifiedBatch,
    home: Principal,
    id: &AccountId,
    root_key: &[u8],
    now: u64,
) -> (SecuritySnapshot, Option<PqSnapshot>) {
    let sec_batch = single_entry_batch(batch, id.as_slice());
    let (sec_bytes, _) = verify_certified_entry(&sec_batch, id.as_slice(), home, root_key, now)
        .expect("verify SecuritySnapshot certificate");
    let sec_bytes = sec_bytes.expect("SecuritySnapshot present");
    let sec: SecuritySnapshot = decode_canonical(&sec_bytes).unwrap();

    let pq_key = pq_leaf_key(id);
    let pq_batch = single_entry_batch(batch, &pq_key);
    let (pq_bytes, _) = verify_certified_entry(&pq_batch, &pq_key, home, root_key, now)
        .expect("verify pq/<account> certificate");
    let pq = pq_bytes.map(|bytes| {
        let leaf: PqSnapshot = decode_canonical(&bytes).unwrap();
        match_pq_snapshot(&sec, &leaf).expect("PqSnapshot matches SecuritySnapshot");
        leaf
    });
    (sec, pq)
}

fn root_ref_from_bundle(bytes: &[u8], suite: &str, recovery_enabled: bool) -> ContentRootRef {
    let parsed = parse_any_bundle(bytes).unwrap();
    let digests = bundle_digests_any(&parsed).unwrap();
    let generation = match &parsed {
        dmsg_client::root::AnyRootBundle::V2V3(b) => b.body.context.generation,
        dmsg_client::root::AnyRootBundle::V4(b) => b.body.context.generation,
    };
    ContentRootRef {
        generation,
        suite: suite.into(),
        recovery_enabled: Some(recovery_enabled),
        bundle_digest: digests.bundle,
        recipients_digest: digests.recipients,
        body_digest: digests.body,
    }
}

struct UserEnv {
    ic: PocketIc,
    user: Principal,
    root_key: Vec<u8>,
}

impl UserEnv {
    fn new() -> Self {
        Self::install(user_wasm())
    }

    fn install(wasm: Vec<u8>) -> Self {
        let ic = PocketIcBuilder::new()
            .with_nns_subnet()
            .with_application_subnet()
            .build();
        let app = ic.topology().get_app_subnets()[0];
        let user = ic.create_canister_on_subnet(None, None, app);
        ic.add_cycles(user, 10_000_000_000_000_000);
        #[allow(deprecated)]
        let init = UserInit {
            commerce_canister: Principal::from_slice(&[80]),
            membership_canister: Principal::from_slice(&[81]),
            issuer_namespace: NAMESPACE.into(),
            environment: Environment::Local,
            home_cose: Principal::from_slice(&[82]),
            handle_canister: Principal::from_slice(&[83]),
            payment_canister: Principal::from_slice(&[84]),
            max_accounts: 1000,
            daily_new_accounts: 100,
            principal_origin: PRINCIPAL_ORIGIN.into(),
            directory_canister: Principal::from_slice(&[85]),
            governance: Principal::from_slice(&[86]),
            admission_key: None,
        };
        ic.install_canister(user, wasm, candid::encode_args((init,)).unwrap(), None);
        let root_key = ic.root_key().expect("PocketIC root key");
        Self { ic, user, root_key }
    }

    fn create_account(&self, login: u8, dev: DeviceInput, op_tag: u8) -> AccountId {
        let op = Hash::new([op_tag; 32]);
        let expires = now_ms(&self.ic) + MINUTE;
        let proof = sign_key(dev.device_id[0])
            .sign(
                digest(
                    "dmsg/create-account/v1",
                    &(self.user, person(login), &dev, op, expires),
                )
                .as_slice(),
            )
            .to_bytes()
            .into();
        let r: Result<AccountId> = update(
            &self.ic,
            self.user,
            person(login),
            "create_account",
            (CreateAccount {
                device: dev,
                op_id: op,
                expires_at: expires,
                proof,
                admission: None,
                root_op_id: None,
            },),
        );
        r.unwrap()
    }

    fn account(&self, login: u8, id: &AccountId) -> AccountInfo {
        let r: Result<AccountInfo> =
            query(&self.ic, self.user, person(login), "get_account", (id,));
        r.unwrap()
    }

    fn mutate(
        &self,
        login: u8,
        device_n: u8,
        id: &AccountId,
        command: AccountCommand,
    ) -> Result<OperationReceipt> {
        let info = self.account(login, id);
        let dev_id = Hash::new([device_n; 32]);
        let mut m = AccountMutation {
            account_id: *id,
            expected_version: info.account_version,
            command,
            approval: Approval {
                device_id: dev_id,
                security_epoch: info.security_epoch,
                sequence: info.devices[&dev_id].next_sequence,
                request_id: digest("pqc-test-op", &(id, info.account_version, dev_id)),
                expires_at: now_ms(&self.ic) + MINUTE,
                signature: Default::default(),
                hardware: None,
            },
        };
        m.approval.signature = sign_key(device_n)
            .sign(
                approval_message(
                    self.user,
                    id,
                    "dmsg/account/v2",
                    &(&m.expected_version, &m.command),
                    &m.approval,
                )
                .as_slice(),
            )
            .to_bytes()
            .into();
        update(&self.ic, self.user, person(login), "mutate_account", (m,))
    }

    fn snapshot_with_pq(&self, id: &AccountId) -> CertifiedBatch {
        let r: Result<CertifiedBatch> = query(
            &self.ic,
            self.user,
            Principal::anonymous(),
            "security_snapshot_with_pq_batch",
            (vec![*id],),
        );
        r.unwrap()
    }

    fn pq_keys_bundle(&self, id: &AccountId) -> DevicePqKeysBundle {
        let r: Result<DevicePqKeysBundle> = query(
            &self.ic,
            self.user,
            Principal::anonymous(),
            "get_device_pq_keys",
            (id, Vec::<Hash>::new()),
        );
        r.unwrap()
    }

    fn reserve_root(
        &self,
        login: u8,
        device_n: u8,
        id: &AccountId,
        op_tag: u8,
    ) -> (u64, u64, Hash, RootContext) {
        let info = self.account(login, id);
        let expected_generation = info.current_root.as_ref().map_or(0, |r| r.generation);
        let op_id = Hash::new([op_tag; 32]);
        self.mutate(
            login,
            device_n,
            id,
            AccountCommand::ReserveRoot {
                expected_generation,
                op_id,
            },
        )
        .unwrap();
        let after = self.account(login, id);
        let slot = after.root_slot.expect("active root reservation");
        let ctx = RootContext {
            account: id.to_string(),
            environment: ENV_NAME.into(),
            generation: slot.generation,
            op_id: hex::encode(*op_id),
            security_epoch: slot.security_epoch,
        };
        (expected_generation, slot.generation, op_id, ctx)
    }
}

#[test]
fn pocketic_pq_leaf_strict_lock_downgrade_and_upgrade_persistence() {
    let previous = std::env::var_os("DMSG_PRE_PQ_USER_WASM");
    let env = match &previous {
        Some(path) => UserEnv::install(std::fs::read(path).expect("pre-PQ user Wasm")),
        None => UserEnv::new(),
    };
    let dev1_hpke_seed = [0x11; 32];
    let dev1_pq_seed = [0x21; 32];
    let dev1_pq_pub = xwing_public(&dev1_pq_seed);
    let dev1 = device_input(1, dev1_hpke_seed);
    let dev1_id = dev1.device_id;
    let id = env.create_account(1, dev1.clone(), 1);
    if previous.is_some() {
        let before = env.account(1, &id);
        env.ic
            .upgrade_canister(
                env.user,
                user_wasm(),
                candid::encode_args(()).unwrap(),
                None,
            )
            .expect("upgrade an existing pre-PQ account");
        assert_eq!(env.account(1, &id), before);
    }

    // 1. Fresh account: legacy snapshot is schema 5, and `pq/<account>` has certified absence.
    let batch0 = env.snapshot_with_pq(&id);
    assert_eq!(batch0.entries.len(), 2);
    let (snap0, pq0) =
        verify_security_and_pq(&batch0, env.user, &id, &env.root_key, now_ms(&env.ic));
    assert_eq!(snap0.schema, 5);
    assert!(pq0.is_none());

    // 2. Register device X-Wing key -> certified `pq/<account>` leaf appears and binds `DEVICE_PQ_KEYS`.
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::SetDevicePqKey {
            device_id: dev1_id,
            suite: XWING_SUITE.into(),
            public_key: ByteBuf::from(dev1_pq_pub.to_vec()),
        },
    )
    .unwrap();
    let batch1 = env.snapshot_with_pq(&id);
    let (_snap1, pq1) =
        verify_security_and_pq(&batch1, env.user, &id, &env.root_key, now_ms(&env.ic));
    let pq1 = pq1.expect("certified PqSnapshot present");
    assert!(!pq1.pq_root_strict);
    assert_eq!(pq1.pq_since_generation, None);
    let bundle = env.pq_keys_bundle(&id);
    assert_eq!(pq_keys_root(&bundle.commitments), pq1.pq_keys_root);
    assert_eq!(bundle.keys.len(), 1);
    assert_eq!(bundle.keys[0].kem_pub.as_slice(), dev1_pq_pub.as_slice());

    // 3. Commit RootBundle v4 (X-Wing, no vetKD) -> canister automatically marks `pq_root_strict == true`.
    let (exp1, g1, op1, ctx1) = env.reserve_root(1, 1, &id, 10);
    assert_eq!(g1, 1);
    let vrk1 = [0x31; 32];
    let v4_g1 = wrap_root_v4(
        &ctx1,
        &vrk1,
        &[RecipientV4 {
            device: dev1_id,
            key: RecipientKeyV4::XWing(dev1_pq_pub.to_vec()),
        }],
        None,
        None,
        (&dev1_id, &[1u8; 32]),
        None,
    )
    .unwrap();
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::CommitRoot {
            expected_generation: exp1,
            op_id: op1,
            root: root_ref_from_bundle(&v4_g1, ROOT_SUITE_V4, false),
        },
    )
    .unwrap();

    let batch2 = env.snapshot_with_pq(&id);
    let (_snap2, pq2) =
        verify_security_and_pq(&batch2, env.user, &id, &env.root_key, now_ms(&env.ic));
    let pq2 = pq2.unwrap();
    assert!(pq2.pq_root_strict);
    assert_eq!(pq2.pq_since_generation, Some(1));

    // 4. Enable one-way `pq_lock = true` -> classical vetKD and classical roots are rejected.
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::SetPqRecoveryPolicy {
            takeover_enabled: false,
            delay_ms: 3 * DAY,
            content_recovery: ContentRecoveryMode::None,
            pq_lock: true,
        },
    )
    .unwrap();
    assert_eq!(
        env.mutate(
            1,
            1,
            &id,
            AccountCommand::SetPqRecoveryPolicy {
                takeover_enabled: true,
                delay_ms: 3 * DAY,
                content_recovery: ContentRecoveryMode::VetKdClassic,
                pq_lock: true,
            },
        ),
        Err(Error::Forbidden)
    );
    let (exp2, g2, op2, ctx2) = env.reserve_root(1, 1, &id, 11);
    assert_eq!(g2, 2);
    let vrk2 = [0x32; 32];
    let v3_classic = wrap_root(
        &ctx2,
        &vrk2,
        &[Recipient {
            device: dev1_id,
            hpke_pub: dev1.hpke_pub,
        }],
        None,
        (&dev1_id, &[1u8; 32]),
        None,
    )
    .unwrap();
    assert_eq!(
        env.mutate(
            1,
            1,
            &id,
            AccountCommand::CommitRoot {
                expected_generation: exp2,
                op_id: op2,
                root: root_ref_from_bundle(&v3_classic, ROOT_SUITE_V3, false),
            },
        ),
        Err(Error::Forbidden)
    );

    // 5. Upgrade `dmsg_user.wasm` in-place -> certified PQ state & keys survive intact!
    env.ic
        .upgrade_canister(
            env.user,
            user_wasm(),
            candid::encode_args(()).unwrap(),
            None,
        )
        .expect("in-place dmsg_user upgrade");
    let batch_up = env.snapshot_with_pq(&id);
    let (_snap_up, pq_up) =
        verify_security_and_pq(&batch_up, env.user, &id, &env.root_key, now_ms(&env.ic));
    let pq_up = pq_up.unwrap();
    assert!(pq_up.pq_lock);
    assert!(pq_up.pq_root_strict);
    assert_eq!(pq_up.pq_since_generation, Some(1));
    assert_eq!(env.pq_keys_bundle(&id).keys.len(), 1);

    // 6. Unlock `pq_lock = false`, reserve under the new security epoch, and commit a classical root
    // -> `pq_since_generation` resets to `None`!
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::SetPqRecoveryPolicy {
            takeover_enabled: false,
            delay_ms: 3 * DAY,
            content_recovery: ContentRecoveryMode::None,
            pq_lock: false,
        },
    )
    .unwrap();
    let (exp2b, g2b, op2b, ctx2b) = env.reserve_root(1, 1, &id, 12);
    assert_eq!(g2b, 3);
    let v3_classic_after = wrap_root(
        &ctx2b,
        &vrk2,
        &[Recipient {
            device: dev1_id,
            hpke_pub: dev1.hpke_pub,
        }],
        None,
        (&dev1_id, &[1u8; 32]),
        None,
    )
    .unwrap();
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::CommitRoot {
            expected_generation: exp2b,
            op_id: op2b,
            root: root_ref_from_bundle(&v3_classic_after, ROOT_SUITE_V3, false),
        },
    )
    .unwrap();
    let batch_down = env.snapshot_with_pq(&id);
    let (_snap_down, pq_down) =
        verify_security_and_pq(&batch_down, env.user, &id, &env.root_key, now_ms(&env.ic));
    let pq_down = pq_down.unwrap();
    assert!(!pq_down.pq_root_strict);
    assert_eq!(pq_down.pq_since_generation, None);
}

#[test]
fn pocketic_offline_pq_recovery_kit_mixed_chain_and_reset_content_root() {
    let env = UserEnv::new();
    let dev1_hpke_seed = [0x41; 32];
    let dev1_pq_seed = [0x42; 32];
    let dev1_pq_pub = xwing_public(&dev1_pq_seed);
    let dev1 = device_input(1, dev1_hpke_seed);
    let dev1_id = dev1.device_id;
    let id = env.create_account(1, dev1.clone(), 2);

    // Generation 1: classical RootBundle v3 (pre-PQ history).
    let (exp1, g1, op1, ctx1) = env.reserve_root(1, 1, &id, 20);
    assert_eq!(g1, 1);
    let vrk1 = [0x51; 32];
    let v3_g1_bytes = wrap_root(
        &ctx1,
        &vrk1,
        &[Recipient {
            device: dev1_id,
            hpke_pub: dev1.hpke_pub,
        }],
        None,
        (&dev1_id, &[1u8; 32]),
        None,
    )
    .unwrap();
    let v3_g1_sha = hex::encode(*sha256(&v3_g1_bytes));
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::CommitRoot {
            expected_generation: exp1,
            op_id: op1,
            root: root_ref_from_bundle(&v3_g1_bytes, ROOT_SUITE_V3, false),
        },
    )
    .unwrap();

    // Register PQ key and enable OfflinePqKit paper card + delayed login takeover + pq_lock.
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::SetDevicePqKey {
            device_id: dev1_id,
            suite: XWING_SUITE.into(),
            public_key: ByteBuf::from(dev1_pq_pub.to_vec()),
        },
    )
    .unwrap();
    let kit = PqRecoveryKit::from_parts([0x77; 16], [0x88; 32]);
    let card_text = kit.to_card_text();
    let rk_pub = kit.public_key();
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::SetPqRecoveryPolicy {
            takeover_enabled: true,
            delay_ms: DAY,
            content_recovery: ContentRecoveryMode::OfflinePqKit {
                kit_id: ByteArray::new(kit.kit_id),
                suite: XWING_SUITE.into(),
                rk_pub: ByteBuf::from(rk_pub.to_vec()),
            },
            pq_lock: true,
        },
    )
    .unwrap();

    // Generation 2: RootBundle v4 linking `previous` -> gen 1 (v3) + offline X-Wing recovery envelope.
    let (exp2, g2, op2, ctx2) = env.reserve_root(1, 1, &id, 21);
    assert_eq!(g2, 2);
    let vrk2 = [0x52; 32];
    let upload1 = "11".repeat(32);
    let v4_g2_bytes = wrap_root_v4(
        &ctx2,
        &vrk2,
        &[RecipientV4 {
            device: dev1_id,
            key: RecipientKeyV4::XWing(dev1_pq_pub.to_vec()),
        }],
        None,
        Some(&OfflineRecoveryTarget {
            kit_id: kit.kit_id,
            suite: XWING_SUITE.into(),
            public_key: rk_pub.to_vec(),
        }),
        (&dev1_id, &[1u8; 32]),
        Some(PreviousLink {
            digest: &v3_g1_sha,
            upload_id: &upload1,
            generation: g1,
            root: &vrk1,
        }),
    )
    .unwrap();
    let ref2 = root_ref_from_bundle(&v4_g2_bytes, ROOT_SUITE_V4, false);
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::CommitRoot {
            expected_generation: exp2,
            op_id: op2,
            root: ref2.clone(),
        },
    )
    .unwrap();

    // Total device loss: blank device 2 requests delayed takeover via bound login 1.
    let dev2_hpke_seed = [0x61; 32];
    let dev2_pq_seed = [0x62; 32];
    let dev2_pq_pub = xwing_public(&dev2_pq_seed);
    let dev2 = device_input(2, dev2_hpke_seed);
    let dev2_id = dev2.device_id;
    let req = RecoveryRequest {
        op_id: Hash::new([0x91; 32]),
        new_auth: person(1),
        device: dev2.clone(),
        expires_at: now_ms(&env.ic) + 3 * DAY,
    };
    let proof = sign_key(2)
        .sign(recovery_device_message(env.user, &id, &req).as_slice())
        .to_bytes();
    let r: Result<()> = update(
        &env.ic,
        env.user,
        person(1),
        "request_recovery",
        (id, req.clone(), ByteBuf::from(proof.to_vec())),
    );
    r.unwrap();
    env.ic.advance_time(Duration::from_millis(DAY + 1_000));
    let r: Result<()> = update(
        &env.ic,
        env.user,
        person(1),
        "complete_recovery",
        (id, req.op_id),
    );
    r.unwrap();

    // Blank device 2 parses the paper card, opens v4 gen 2 AND walks the full `v4 -> v3` chain back to pre-PQ gen 1 VRK!
    let parsed_kit = PqRecoveryKit::parse_card_text(&card_text).unwrap();
    let (opened_vrk2, history) = open_offline_recovered(
        &[v4_g2_bytes.clone(), v3_g1_bytes.clone()],
        &ref2.bundle_digest,
        (&id.to_string(), ENV_NAME, g2),
        &parsed_kit,
    )
    .unwrap();
    assert_eq!(*opened_vrk2, vrk2);
    assert_eq!(history.len(), 1);
    assert_eq!(history.get(&1).map(|k| **k), Some(vrk1));

    // Blank device 2 registers its own X-Wing key and commits new v4 generation 3.
    env.mutate(
        1,
        2,
        &id,
        AccountCommand::SetDevicePqKey {
            device_id: dev2_id,
            suite: XWING_SUITE.into(),
            public_key: ByteBuf::from(dev2_pq_pub.to_vec()),
        },
    )
    .unwrap();
    let (exp3, g3, op3, ctx3) = env.reserve_root(1, 2, &id, 22);
    assert_eq!(g3, 3);
    let vrk3 = [0x53; 32];
    let v4_g3 = wrap_root_v4(
        &ctx3,
        &vrk3,
        &[RecipientV4 {
            device: dev2_id,
            key: RecipientKeyV4::XWing(dev2_pq_pub.to_vec()),
        }],
        None,
        Some(&OfflineRecoveryTarget {
            kit_id: kit.kit_id,
            suite: XWING_SUITE.into(),
            public_key: rk_pub.to_vec(),
        }),
        (&dev2_id, &[2u8; 32]),
        None,
    )
    .unwrap();
    env.mutate(
        1,
        2,
        &id,
        AccountCommand::CommitRoot {
            expected_generation: exp3,
            op_id: op3,
            root: root_ref_from_bundle(&v4_g3, ROOT_SUITE_V4, false),
        },
    )
    .unwrap();
    assert_eq!(
        env.account(1, &id).vault_write_state,
        VaultWriteState::Ready
    );

    // Second takeover simulating a LOST paper card: `ResetContentRoot` unsticks `RekeyRequired`!
    let dev3_hpke_seed = [0x71; 32];
    let dev3_pq_seed = [0x72; 32];
    let dev3_pq_pub = xwing_public(&dev3_pq_seed);
    let dev3 = device_input(3, dev3_hpke_seed);
    let dev3_id = dev3.device_id;
    let req2 = RecoveryRequest {
        op_id: Hash::new([0x92; 32]),
        new_auth: person(1),
        device: dev3.clone(),
        expires_at: now_ms(&env.ic) + 3 * DAY,
    };
    let proof2 = sign_key(3)
        .sign(recovery_device_message(env.user, &id, &req2).as_slice())
        .to_bytes();
    let r: Result<()> = update(
        &env.ic,
        env.user,
        person(1),
        "request_recovery",
        (id, req2.clone(), ByteBuf::from(proof2.to_vec())),
    );
    r.unwrap();
    env.ic.advance_time(Duration::from_millis(DAY + 1_000));
    let r: Result<()> = update(
        &env.ic,
        env.user,
        person(1),
        "complete_recovery",
        (id, req2.op_id),
    );
    r.unwrap();

    env.mutate(
        1,
        3,
        &id,
        AccountCommand::SetDevicePqKey {
            device_id: dev3_id,
            suite: XWING_SUITE.into(),
            public_key: ByteBuf::from(dev3_pq_pub.to_vec()),
        },
    )
    .unwrap();
    let (exp4, g4, op4, ctx4) = env.reserve_root(1, 3, &id, 23);
    assert_eq!(g4, 4);
    let vrk4 = [0x54; 32];
    let v4_g4 = wrap_root_v4(
        &ctx4,
        &vrk4,
        &[RecipientV4 {
            device: dev3_id,
            key: RecipientKeyV4::XWing(dev3_pq_pub.to_vec()),
        }],
        None,
        Some(&OfflineRecoveryTarget {
            kit_id: kit.kit_id,
            suite: XWING_SUITE.into(),
            public_key: rk_pub.to_vec(),
        }),
        (&dev3_id, &[3u8; 32]),
        None,
    )
    .unwrap();
    env.mutate(
        1,
        3,
        &id,
        AccountCommand::ResetContentRoot {
            expected_generation: exp4,
            op_id: op4,
            root: root_ref_from_bundle(&v4_g4, ROOT_SUITE_V4, false),
        },
    )
    .unwrap();

    let batch_reset = env.snapshot_with_pq(&id);
    let (snap_reset, pq_reset) =
        verify_security_and_pq(&batch_reset, env.user, &id, &env.root_key, now_ms(&env.ic));
    let pq_reset = pq_reset.unwrap();
    assert_eq!(snap_reset.vault_write_state, VaultWriteState::Ready);
    assert!(pq_reset.pq_root_strict);
    assert_eq!(pq_reset.pq_since_generation, Some(4));
    assert_eq!(pq_reset.content_root_reset_generation, Some(4));
}

fn commerce_wasm() -> Vec<u8> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let candidates = [
        std::env::var_os("DMSG_WASM_DIR").map(PathBuf::from),
        Some(root.join("target/wasm32-unknown-unknown/mobile")),
        Some(root.join("target/wasm32-unknown-unknown/release")),
    ];
    for dir in candidates.into_iter().flatten() {
        let path = dir.join("dmsg_commerce.wasm");
        if path.exists() {
            return std::fs::read(&path).expect("read dmsg_commerce.wasm");
        }
    }
    panic!(
        "build dmsg_commerce.wasm first (e.g. cargo build --profile mobile --target wasm32-unknown-unknown -p dmsg_commerce)"
    );
}

#[test]
fn phase3_hybrid_attestation_schema3_anti_stripping_and_upgrade() {
    let ic = PocketIcBuilder::new()
        .with_nns_subnet()
        .with_application_subnet()
        .build();
    let app = ic.topology().get_app_subnets()[0];
    let user = ic.create_canister_on_subnet(None, None, app);
    let commerce = ic.create_canister_on_subnet(None, None, app);
    ic.add_cycles(user, 10_000_000_000_000_000);
    ic.add_cycles(commerce, 10_000_000_000_000_000);
    let governance = Principal::from_slice(&[86]);
    let membership = Principal::from_slice(&[81]);
    #[allow(deprecated)]
    let init = UserInit {
        commerce_canister: commerce,
        membership_canister: membership,
        issuer_namespace: NAMESPACE.into(),
        environment: Environment::Local,
        home_cose: Principal::from_slice(&[82]),
        handle_canister: Principal::from_slice(&[83]),
        payment_canister: Principal::from_slice(&[84]),
        max_accounts: 1000,
        daily_new_accounts: 100,
        principal_origin: PRINCIPAL_ORIGIN.into(),
        directory_canister: Principal::from_slice(&[85]),
        governance,
        admission_key: None,
    };
    ic.install_canister(
        user,
        user_wasm(),
        candid::encode_args((init,)).unwrap(),
        None,
    );
    let catalog = dmsg_types::billing::Catalog {
        schema: 1,
        version: 1,
        effective_at_ms: 0,
        plans: dmsg_test_support::v1_plans(),
        storage_products: vec![dmsg_types::billing::StorageProduct {
            product_id: Hash::new([120; 32]),
            storage_bytes: 1_073_741_824,
            price_cents: 100,
        }],
        terms_digest: Hash::new([99; 32]),
    };
    ic.install_canister(
        commerce,
        commerce_wasm(),
        candid::encode_args((dmsg_types::billing::CommerceInit {
            environment: Environment::Local,
            governance,
            membership_canister: membership,
            user_homes: vec![user],
            catalog,
            limits: dmsg_types::billing::CommerceLimits {
                max_subjects: 1000,
                max_hot_orders: 10_000,
                max_orders: 100_000,
                daily_orders: 100,
                calls_per_minute: 400,
                calls_per_caller: 40,
                authorizations_per_minute: 200,
                refreshes_per_minute: 200,
            },
        },))
        .unwrap(),
        None,
    );
    let root_key = ic.root_key().expect("PocketIC root key");
    let env = UserEnv { ic, user, root_key };

    // 1. Create account & register X-Wing KEM key.
    let dev1 = device_input(1, [0x11; 32]);
    let dev1_id = dev1.device_id;
    let id = env.create_account(1, dev1.clone(), 1);
    let dev1_xwing_pub = xwing_public(&[0x21; 32]);
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::SetDevicePqKey {
            device_id: dev1_id,
            suite: XWING_SUITE.into(),
            public_key: ByteBuf::from(dev1_xwing_pub.to_vec()),
        },
    )
    .unwrap();

    // 2. Register ML-DSA-65 signing key with PoP (measuring live wasm32 cycle cost).
    let pq_sig_seed = [0x42u8; 32];
    let pq_sig_pub = dmsg_client::pqc::mldsa65_public(&pq_sig_seed);
    let pop_msg = pq_signing_key_message(env.user, &id, dev1_id, MLDSA65_SUITE, &pq_sig_pub);
    let pop =
        dmsg_client::pqc::mldsa65_sign_deterministic(&pq_sig_seed, pop_msg.as_slice()).unwrap();
    let cycles_before_pop = env.ic.cycle_balance(env.user);
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::SetDevicePqSigningKey {
            device_id: dev1_id,
            suite: MLDSA65_SUITE.into(),
            public_key: ByteBuf::from(pq_sig_pub.to_vec()),
            proof: ByteBuf::from(pop),
        },
    )
    .unwrap();
    let pop_cycles = cycles_before_pop.saturating_sub(env.ic.cycle_balance(env.user));

    // Verify certified `pq/<account>` commits to `sig_suite` and `sig_digest`.
    let keys_bundle = env.pq_keys_bundle(&id);
    let commitment = keys_bundle.commitments.get(&dev1_id).unwrap();
    assert_eq!(commitment.sig_suite.as_deref(), Some(MLDSA65_SUITE));
    assert_eq!(
        commitment.sig_digest,
        Some(pq_sig_key_digest(MLDSA65_SUITE, &pq_sig_pub))
    );
    let batch = env.snapshot_with_pq(&id);
    let (_sec, pq_snap) =
        verify_security_and_pq(&batch, env.user, &id, &env.root_key, now_ms(&env.ic));
    assert_eq!(
        pq_snap.unwrap().pq_keys_root,
        pq_keys_root(&keys_bundle.commitments)
    );

    // 3. Anti-stripping: classical-only `attest` from a device with registered ML-DSA-65 MUST fail!
    let file_bytes = b"pocket-ic phase 3 hybrid attestation payload";
    let statement = Statement {
        issuer: account_issuer(NAMESPACE, &id),
        subject: Some("release/p3".into()),
        issued_at: Some(1_800_000_000),
        content: StatementContent::FileStatement {
            text: "Approve Phase 3 release".into(),
            sha256: sha256(file_bytes),
            content_type: Some("text/plain".into()),
            location: None,
        },
    };
    let origin = "https://dmsg.test";
    let info = env.account(1, &id);
    let seq = info.devices[&dev1_id].next_sequence;
    let req_id = execution_request_id(&id, info.security_epoch, dev1_id, seq);
    let at = now_ms(&env.ic);

    let classic_prep = prepare_attestation(&statement, &dev1.signing_pub).unwrap();
    let classic_sig: Ed25519Signature = sign_key(1)
        .sign(&classic_prep.to_be_signed)
        .to_bytes()
        .into();
    let mut classic_req = AttestRequest {
        account_id: id,
        statement: statement.clone(),
        origin: origin.into(),
        signature: classic_sig,
        approval: Approval {
            device_id: dev1_id,
            security_epoch: info.security_epoch,
            sequence: seq,
            request_id: req_id,
            expires_at: at + MINUTE,
            signature: Default::default(),
            hardware: None,
        },
        pq_signature: None,
        pq_signing_pub: None,
    };
    classic_req.approval.signature = sign_key(1)
        .sign(
            approval_message(
                env.user,
                &id,
                ATTEST_APPROVAL_DOMAIN,
                &attest_approval_command(
                    &classic_req.statement,
                    &classic_req.origin,
                    &classic_req.signature,
                ),
                &classic_req.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    let classic_res: Result<SignedArtifact> =
        update(&env.ic, env.user, person(1), "attest", (classic_req,));
    assert_eq!(classic_res, Err(Error::Forbidden));

    // 4. Hybrid `attest` succeeds, certifies ExecutionReceipt schema 3, and burns bounded cycles.
    let hybrid_prep =
        prepare_hybrid_attestation(&statement, &dev1.signing_pub, &pq_sig_pub).unwrap();
    let ed_sig: Ed25519Signature = sign_key(1)
        .sign(&hybrid_prep.classical_to_be_signed)
        .to_bytes()
        .into();
    let pq_sig =
        dmsg_client::pqc::mldsa65_sign_deterministic(&pq_sig_seed, &hybrid_prep.pq_to_be_signed)
            .unwrap();
    let mut hybrid_req = AttestRequest {
        account_id: id,
        statement: statement.clone(),
        origin: origin.into(),
        signature: ed_sig,
        approval: Approval {
            device_id: dev1_id,
            security_epoch: info.security_epoch,
            sequence: seq,
            request_id: req_id,
            expires_at: at + MINUTE,
            signature: Default::default(),
            hardware: None,
        },
        pq_signature: Some(ByteBuf::from(pq_sig.clone())),
        pq_signing_pub: None,
    };
    hybrid_req.approval.signature = sign_key(1)
        .sign(
            approval_message(
                env.user,
                &id,
                ATTEST_APPROVAL_DOMAIN_V2,
                &attest_approval_command_v2(
                    &hybrid_req.statement,
                    &hybrid_req.origin,
                    &hybrid_req.signature,
                    hybrid_req.pq_signature.as_ref().unwrap().as_slice(),
                ),
                &hybrid_req.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();

    let cycles_before_attest = env.ic.cycle_balance(env.user);
    let artifact: SignedArtifact =
        update::<_, Result<SignedArtifact>>(&env.ic, env.user, person(1), "attest", (hybrid_req,))
            .unwrap();
    let attest_cycles = cycles_before_attest.saturating_sub(env.ic.cycle_balance(env.user));
    eprintln!(
        "[Phase 3 wasm32] SetDevicePqSigningKey cycles={pop_cycles}, hybrid attest (incl. commerce refresh) cycles={attest_cycles}"
    );
    assert!(artifact.pq_cose_key.is_some());

    // Fetch certified schema 3 receipt and verify end-to-end as exported `dmsg-attestation/2` bundle!
    let receipt_batch: CertifiedBatch = query::<_, Result<CertifiedBatch>>(
        &env.ic,
        env.user,
        person(1),
        "get_execution_receipt",
        (id, req_id),
    )
    .unwrap();
    let (verified_stmt, leaf, _) = verify_attestation(
        &artifact,
        &receipt_batch,
        &id,
        req_id,
        env.user,
        &env.root_key,
    )
    .unwrap();
    assert_eq!(verified_stmt, statement);
    assert_eq!(leaf.schema, 3);
    assert_eq!(
        leaf.pq_public_key_fingerprint,
        Some(hybrid_prep.pq_thumbprint)
    );

    let bundle = dmsg_client::attest::Bundle {
        format: dmsg_client::attest::BUNDLE_FORMAT_V2.into(),
        account: id.to_string(),
        home: env.user.to_text(),
        request_id: hex::encode(*req_id),
        cose_sign1: dmsg_client::codec::b64(&artifact.cose_sign1),
        cose_key: dmsg_client::codec::b64(&artifact.cose_key),
        pq_cose_key: artifact
            .pq_cose_key
            .as_ref()
            .map(|k| dmsg_client::codec::b64(k)),
        receipt: dmsg_client::codec::b64(&canonical(&receipt_batch)),
    };
    let tmp = std::env::temp_dir().join("dmsg-p3-pocket-ic-file.bin");
    std::fs::write(&tmp, file_bytes).unwrap();
    let report =
        dmsg_client::attest::verify_bundle(&bundle, Some(&tmp), &env.root_key, &[env.user])
            .unwrap();
    let _ = std::fs::remove_file(&tmp);
    assert!(report.valid, "{report:?}");
    assert!(report.post_quantum);
    assert_eq!(report.content, "matches_file");

    // 5. In-place upgrade of `dmsg_user.wasm` preserves `DEVICE_PQ_KEYS` (`sig_pub`) + hybrid execution + schema 3 receipt!
    env.ic
        .upgrade_canister(
            env.user,
            user_wasm(),
            candid::encode_args(()).unwrap(),
            None,
        )
        .expect("in-place dmsg_user upgrade");
    let upgraded_artifact: SignedArtifact = query::<_, Result<SignedArtifact>>(
        &env.ic,
        env.user,
        person(1),
        "get_attestation",
        (id, req_id),
    )
    .unwrap();
    assert_eq!(upgraded_artifact, artifact);
    let upgraded_receipt: CertifiedBatch = query::<_, Result<CertifiedBatch>>(
        &env.ic,
        env.user,
        person(1),
        "get_execution_receipt",
        (id, req_id),
    )
    .unwrap();
    let (_, upgraded_leaf, _) = verify_attestation(
        &upgraded_artifact,
        &upgraded_receipt,
        &id,
        req_id,
        env.user,
        &env.root_key,
    )
    .unwrap();
    assert_eq!(upgraded_leaf.schema, 3);
    assert_eq!(
        env.pq_keys_bundle(&id).keys[0]
            .sig_pub
            .as_ref()
            .map(|b| b.as_slice()),
        Some(pq_sig_pub.as_slice())
    );

    // 6. Governance switches raw PQ blob storage off-chain, prunes `DEVICE_PQ_KEYS`,
    //    preserves certified commitments, keeps anti-stripping active, requires inline
    //    `pq_signing_pub` matching the committed digest, and supports rotation off-chain.
    let enabled: bool = query(
        &env.ic,
        env.user,
        Principal::anonymous(),
        "pq_blob_storage_enabled",
        (),
    );
    assert!(enabled);
    assert!(
        env.ic
            .update_call(
                env.user,
                person(1),
                "admin_set_pq_blob_storage",
                candid::encode_args((false,)).unwrap(),
            )
            .is_err()
    );
    assert!(
        env.ic
            .update_call(
                env.user,
                person(1),
                "prune_device_pq_blobs",
                candid::encode_args((ByteBuf::new(),)).unwrap(),
            )
            .is_err()
    );
    assert!(
        query::<_, Result<DevicePqBlobPage>>(
            &env.ic,
            env.user,
            person(1),
            "preview_device_pq_blobs",
            (ByteBuf::new(),),
        )
        .is_err()
    );
    let blocked_prune: Result<Option<ByteBuf>> = update(
        &env.ic,
        env.user,
        governance,
        "prune_device_pq_blobs",
        (ByteBuf::new(),),
    );
    assert_eq!(blocked_prune, Err(Error::Forbidden));
    assert_eq!(env.pq_keys_bundle(&id).keys.len(), 1);

    let val_same: std::result::Result<String, String> = query(
        &env.ic,
        env.user,
        Principal::anonymous(),
        "validate_admin_set_pq_blob_storage",
        (true,),
    );
    assert!(val_same.unwrap().contains("Same setting"));
    let val_off: std::result::Result<String, String> = query(
        &env.ic,
        env.user,
        Principal::anonymous(),
        "validate_admin_set_pq_blob_storage",
        (false,),
    );
    assert!(val_off.unwrap().contains("disabled"));

    update::<_, Result<()>>(
        &env.ic,
        env.user,
        governance,
        "admin_set_pq_blob_storage",
        (false,),
    )
    .unwrap();
    assert!(!query::<_, bool>(
        &env.ic,
        env.user,
        Principal::anonymous(),
        "pq_blob_storage_enabled",
        (),
    ));

    // Toggle persists across in-place canister upgrade.
    env.ic
        .upgrade_canister(
            env.user,
            user_wasm(),
            candid::encode_args(()).unwrap(),
            None,
        )
        .expect("in-place upgrade preserves store_pq_blobs=false");
    assert!(!query::<_, bool>(
        &env.ic,
        env.user,
        Principal::anonymous(),
        "pq_blob_storage_enabled",
        (),
    ));

    // Drain raw `DEVICE_PQ_KEYS` rows while preserving commitments + certified `pq/<account>`.
    let mut cursor = ByteBuf::new();
    let missing_conf: Result<Option<ByteBuf>> = update(
        &env.ic,
        env.user,
        governance,
        "prune_device_pq_blobs",
        (&cursor,),
    );
    assert_eq!(missing_conf, Err(Error::VersionConflict));
    let stale_conf: Result<Option<ByteBuf>> = update(
        &env.ic,
        env.user,
        governance,
        "prune_device_pq_blobs",
        (&cursor, Some(Hash::new([0xee; 32]))),
    );
    assert_eq!(stale_conf, Err(Error::VersionConflict));
    for _ in 0..8 {
        let page = query::<_, Result<DevicePqBlobPage>>(
            &env.ic,
            env.user,
            governance,
            "preview_device_pq_blobs",
            (&cursor,),
        )
        .unwrap();
        if cursor.is_empty() {
            assert_eq!(page.entries, vec![(id, keys_bundle.keys[0].clone())]);
        }
        match update::<_, Result<Option<ByteBuf>>>(
            &env.ic,
            env.user,
            governance,
            "prune_device_pq_blobs",
            (cursor, Some(page.confirmation)),
        )
        .unwrap()
        {
            Some(next) => cursor = next,
            None => break,
        }
    }
    let pruned_bundle = env.pq_keys_bundle(&id);
    assert!(pruned_bundle.keys.is_empty());
    assert_eq!(pruned_bundle.commitments, keys_bundle.commitments);
    let comm_only: DevicePqKeysBundle = query::<_, Result<DevicePqKeysBundle>>(
        &env.ic,
        env.user,
        Principal::anonymous(),
        "get_device_pq_commitments",
        (id,),
    )
    .unwrap();
    assert!(comm_only.keys.is_empty());
    assert_eq!(comm_only.commitments, keys_bundle.commitments);
    let pruned_batch = env.snapshot_with_pq(&id);
    let (_sec2, pq_snap2) =
        verify_security_and_pq(&pruned_batch, env.user, &id, &env.root_key, now_ms(&env.ic));
    assert_eq!(
        pq_snap2.unwrap().pq_keys_root,
        pq_keys_root(&comm_only.commitments)
    );

    // Anti-stripping still refuses classical `attest` with 0 on-chain blobs.
    let info2 = env.account(1, &id);
    let seq2 = info2.devices[&dev1_id].next_sequence;
    let req_id2 = execution_request_id(&id, info2.security_epoch, dev1_id, seq2);
    let at2 = now_ms(&env.ic);
    let mut classic_req2 = AttestRequest {
        account_id: id,
        statement: statement.clone(),
        origin: origin.into(),
        signature: classic_sig,
        approval: Approval {
            device_id: dev1_id,
            security_epoch: info2.security_epoch,
            sequence: seq2,
            request_id: req_id2,
            expires_at: at2 + MINUTE,
            signature: Default::default(),
            hardware: None,
        },
        pq_signature: None,
        pq_signing_pub: None,
    };
    classic_req2.approval.signature = sign_key(1)
        .sign(
            approval_message(
                env.user,
                &id,
                ATTEST_APPROVAL_DOMAIN,
                &attest_approval_command(
                    &classic_req2.statement,
                    &classic_req2.origin,
                    &classic_req2.signature,
                ),
                &classic_req2.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    assert_eq!(
        update::<_, Result<SignedArtifact>>(&env.ic, env.user, person(1), "attest", (classic_req2,)),
        Err(Error::Forbidden)
    );

    // Hybrid `attest` after pruning requires inline `pq_signing_pub` matching the commitment.
    let mut offchain_req = AttestRequest {
        account_id: id,
        statement: statement.clone(),
        origin: origin.into(),
        signature: ed_sig,
        approval: Approval {
            device_id: dev1_id,
            security_epoch: info2.security_epoch,
            sequence: seq2,
            request_id: req_id2,
            expires_at: at2 + MINUTE,
            signature: Default::default(),
            hardware: None,
        },
        pq_signature: Some(ByteBuf::from(pq_sig.clone())),
        pq_signing_pub: None,
    };
    offchain_req.approval.signature = sign_key(1)
        .sign(
            approval_message(
                env.user,
                &id,
                ATTEST_APPROVAL_DOMAIN_V2,
                &attest_approval_command_v2(
                    &offchain_req.statement,
                    &offchain_req.origin,
                    &offchain_req.signature,
                    offchain_req.pq_signature.as_ref().unwrap().as_slice(),
                ),
                &offchain_req.approval,
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    assert!(matches!(
        update::<_, Result<SignedArtifact>>(
            &env.ic,
            env.user,
            person(1),
            "attest",
            (offchain_req.clone(),)
        ),
        Err(Error::InvalidInput(_))
    ));
    let mut wrong_pub_req = offchain_req.clone();
    wrong_pub_req.pq_signing_pub = Some(ByteBuf::from(
        dmsg_client::pqc::mldsa65_public(&[0x99u8; 32]).to_vec(),
    ));
    assert_eq!(
        update::<_, Result<SignedArtifact>>(
            &env.ic,
            env.user,
            person(1),
            "attest",
            (wrong_pub_req,)
        ),
        Err(Error::IntegrityFailed)
    );
    offchain_req.pq_signing_pub = Some(ByteBuf::from(pq_sig_pub.to_vec()));
    let offchain_artifact = update::<_, Result<SignedArtifact>>(
        &env.ic,
        env.user,
        person(1),
        "attest",
        (offchain_req,),
    )
    .unwrap();
    let offchain_receipt = query::<_, Result<CertifiedBatch>>(
        &env.ic,
        env.user,
        person(1),
        "get_execution_receipt",
        (id, req_id2),
    )
    .unwrap();
    let (offchain_stmt, offchain_leaf, _) = verify_attestation(
        &offchain_artifact,
        &offchain_receipt,
        &id,
        req_id2,
        env.user,
        &env.root_key,
    )
    .unwrap();
    assert_eq!(offchain_stmt, statement);
    assert_eq!(offchain_leaf.schema, 3);
    assert_eq!(
        offchain_leaf.pq_public_key_fingerprint,
        Some(hybrid_prep.pq_thumbprint)
    );

    // KEM and ML-DSA-65 rotations succeed while `store_pq_blobs == false` and persist 0 blobs.
    let rotated_xwing_pub = xwing_public(&[0x29; 32]);
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::SetDevicePqKey {
            device_id: dev1_id,
            suite: XWING_SUITE.into(),
            public_key: ByteBuf::from(rotated_xwing_pub.to_vec()),
        },
    )
    .unwrap();
    let rotated_sig_seed = [0x49u8; 32];
    let rotated_sig_pub = dmsg_client::pqc::mldsa65_public(&rotated_sig_seed);
    let rotated_pop_msg =
        pq_signing_key_message(env.user, &id, dev1_id, MLDSA65_SUITE, &rotated_sig_pub);
    let rotated_pop =
        dmsg_client::pqc::mldsa65_sign_deterministic(&rotated_sig_seed, rotated_pop_msg.as_slice())
            .unwrap();
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::SetDevicePqSigningKey {
            device_id: dev1_id,
            suite: MLDSA65_SUITE.into(),
            public_key: ByteBuf::from(rotated_sig_pub.to_vec()),
            proof: ByteBuf::from(rotated_pop),
        },
    )
    .unwrap();
    let rotated_bundle = env.pq_keys_bundle(&id);
    assert!(rotated_bundle.keys.is_empty());
    let rotated_comm = &rotated_bundle.commitments[&dev1_id];
    assert_eq!(
        rotated_comm.kem_digest,
        pq_kem_key_digest(XWING_SUITE, &rotated_xwing_pub)
    );
    assert_eq!(
        rotated_comm.sig_digest,
        Some(pq_sig_key_digest(MLDSA65_SUITE, &rotated_sig_pub))
    );
}

#[test]
fn pocket_ic_smooth_rollout_epoch_preservation_and_locked_pairing() {
    let env = UserEnv::new();
    let dev1_hpke_seed = [0x61; 32];
    let dev1 = device_input(1, dev1_hpke_seed);
    let dev1_id = dev1.device_id;
    let id = env.create_account(1, dev1.clone(), 1);

    let before = env.account(1, &id);
    let initial_epoch = before.security_epoch;
    let initial_version = before.account_version;

    // 1. First-time X-Wing KEM + ML-DSA-65 signing enrollment must NOT bump security_epoch!
    let dev1_pq_seed = [0x62; 32];
    let dev1_pq_pub = xwing_public(&dev1_pq_seed);
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::SetDevicePqKey {
            device_id: dev1_id,
            suite: XWING_SUITE.into(),
            public_key: ByteBuf::from(dev1_pq_pub.to_vec()),
        },
    )
    .unwrap();
    let after_kem = env.account(1, &id);
    assert_eq!(after_kem.security_epoch, initial_epoch);
    assert_eq!(after_kem.account_version, initial_version + 1);

    let dev1_sig_seed = [0x63; 32];
    let dev1_sig_pub = dmsg_client::pqc::mldsa65_public(&dev1_sig_seed);
    let pop = dmsg_client::pqc::mldsa65_sign_deterministic(
        &dev1_sig_seed,
        pq_signing_key_message(env.user, &id, dev1_id, MLDSA65_SUITE, &dev1_sig_pub).as_slice(),
    )
    .unwrap();
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::SetDevicePqSigningKey {
            device_id: dev1_id,
            suite: MLDSA65_SUITE.into(),
            public_key: ByteBuf::from(dev1_sig_pub.to_vec()),
            proof: ByteBuf::from(pop),
        },
    )
    .unwrap();
    let after_sig = env.account(1, &id);
    assert_eq!(after_sig.security_epoch, initial_epoch);
    assert_eq!(after_sig.account_version, initial_version + 2);

    // 2. Commit strict v4 root and enable OfflinePqKit + pq_lock = true.
    let (exp1, g1, op1, ctx1) = env.reserve_root(1, 1, &id, 61);
    let v4_g1 = wrap_root_v4(
        &ctx1,
        &[0x64; 32],
        &[RecipientV4 {
            device: dev1_id,
            key: RecipientKeyV4::XWing(dev1_pq_pub.to_vec()),
        }],
        None,
        None,
        (&dev1_id, &[1u8; 32]),
        None,
    )
    .unwrap();
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::CommitRoot {
            expected_generation: exp1,
            op_id: op1,
            root: root_ref_from_bundle(&v4_g1, ROOT_SUITE_V4, false),
        },
    )
    .unwrap();

    let kit = PqRecoveryKit {
        kit_id: [0x65; 16],
        seed: [0x66; 32].into(),
    };
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::SetPqRecoveryPolicy {
            takeover_enabled: true,
            delay_ms: 3 * DAY,
            content_recovery: ContentRecoveryMode::OfflinePqKit {
                kit_id: ByteArray::new(kit.kit_id),
                suite: XWING_SUITE.into(),
                rk_pub: ByteBuf::from(kit.public_key().to_vec()),
            },
            pq_lock: true,
        },
    )
    .unwrap();
    let offline_target = OfflineRecoveryTarget {
        kit_id: kit.kit_id,
        suite: XWING_SUITE.into(),
        public_key: kit.public_key().to_vec(),
    };
    let (exp2, g2, op2, ctx2) = env.reserve_root(1, 1, &id, 62);
    let v4_g2 = wrap_root_v4(
        &ctx2,
        &[0x67; 32],
        &[RecipientV4 {
            device: dev1_id,
            key: RecipientKeyV4::XWing(dev1_pq_pub.to_vec()),
        }],
        None,
        Some(&offline_target),
        (&dev1_id, &[1u8; 32]),
        None,
    )
    .unwrap();
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::CommitRoot {
            expected_generation: exp2,
            op_id: op2,
            root: root_ref_from_bundle(&v4_g2, ROOT_SUITE_V4, false),
        },
    )
    .unwrap();
    assert_eq!(g2, g1 + 1);

    // 3. Legacy SetRecoveryPolicy MUST be rejected under OfflinePqKit.
    assert_eq!(
        env.mutate(
            1,
            1,
            &id,
            AccountCommand::SetRecoveryPolicy {
                enabled: false,
                delay_ms: 3 * DAY,
            },
        ),
        Err(Error::Forbidden)
    );

    // Under the lock the membership and X-Wing key must commit together.
    let dev2_hpke_seed = [0x71; 32];
    let dev2 = device_input(2, dev2_hpke_seed);
    let dev2_id = dev2.device_id;
    let dev2_pq_seed = [0x72; 32];
    let dev2_pq_pub = xwing_public(&dev2_pq_seed);
    let info_before_add = env.account(1, &id);
    let add_req_id = digest(
        "pqc-test-op",
        &(id, info_before_add.account_version, dev1_id),
    );
    let add_proof: Ed25519Signature = sign_key(2)
        .sign(
            digest(
                "dmsg/add-device/v1",
                &(
                    env.user,
                    &id,
                    &dev2,
                    info_before_add.account_version,
                    add_req_id,
                ),
            )
            .as_slice(),
        )
        .to_bytes()
        .into();
    assert_eq!(
        env.mutate(
            1,
            1,
            &id,
            AccountCommand::AddDevice {
                device: dev2.clone(),
                proof: add_proof,
                pq_public_key: None,
            }
        ),
        Err(Error::Forbidden)
    );
    assert_eq!(
        env.account(1, &id).account_version,
        info_before_add.account_version
    );
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::AddDevice {
            device: dev2,
            proof: add_proof,
            pq_public_key: Some(ByteBuf::from(dev2_pq_pub.to_vec())),
        },
    )
    .unwrap();
    assert_eq!(
        env.account(1, &id).security_epoch,
        info_before_add.security_epoch + 1
    );
    let (exp3, g3, op3, ctx3) = env.reserve_root(1, 1, &id, 63);
    let v4_g3 = wrap_root_v4(
        &ctx3,
        &[0x73; 32],
        &[
            RecipientV4 {
                device: dev1_id,
                key: RecipientKeyV4::XWing(dev1_pq_pub.to_vec()),
            },
            RecipientV4 {
                device: dev2_id,
                key: RecipientKeyV4::XWing(dev2_pq_pub.to_vec()),
            },
        ],
        None,
        Some(&offline_target),
        (&dev1_id, &[1u8; 32]),
        None,
    )
    .unwrap();
    env.mutate(
        1,
        1,
        &id,
        AccountCommand::CommitRoot {
            expected_generation: exp3,
            op_id: op3,
            root: root_ref_from_bundle(&v4_g3, ROOT_SUITE_V4, false),
        },
    )
    .unwrap();
    assert_eq!(g3, g2 + 1);
    let pq_snap = env.pq_keys_bundle(&id).snapshot.unwrap();
    assert!(pq_snap.pq_lock);
    assert!(pq_snap.pq_root_strict);
    assert_eq!(pq_snap.pq_since_generation, Some(g1));
}
