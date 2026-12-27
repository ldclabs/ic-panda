use candid::{CandidType, Nat, Principal, utils::ArgumentEncoder};
use dmsg_protocol::*;
use dmsg_types::{cose::*, handle::*, user::*, *};
use ed25519_dalek::{Signer, SigningKey};
use icrc_ledger_types::icrc1::{
    account::Account,
    transfer::{TransferArg, TransferError},
};
use pocket_ic::{PocketIc, PocketIcBuilder};
use serde::{Deserialize, de::DeserializeOwned};
use serde_bytes::ByteBuf;
use std::{path::PathBuf, time::Duration};

#[path = "control_plane/review_regressions.rs"]
mod review_regressions;

#[path = "control_plane/cose_optimization.rs"]
mod cose_optimization;

#[path = "control_plane/handle.rs"]
mod handle_tests;

#[path = "control_plane/user.rs"]
mod user_tests;

#[path = "control_plane/user_review.rs"]
mod user_review;

#[path = "control_plane/commerce.rs"]
mod commerce;

#[path = "control_plane/agent.rs"]
mod agent;

#[path = "control_plane/principal_upgrade.rs"]
mod principal_upgrade;

#[path = "control_plane/hardware.rs"]
mod hardware;

#[path = "control_plane/user_homes.rs"]
mod user_homes;

#[path = "control_plane/governance.rs"]
mod governance;

#[path = "control_plane/wallet.rs"]
mod wallet;

/// `get_account` of the current module, or of one before approval keys,
/// which answers without them.
#[derive(CandidType, Deserialize)]
struct AnyAccountInfo {
    created_at_ms: u64,
    issuer: String,
    account_id: AccountId,
    home_user: Principal,
    home_cose: Principal,
    auth_bindings: Vec<Principal>,
    account_version: u64,
    security_epoch: u64,
    devices: std::collections::BTreeMap<Hash, Device>,
    recovery_delay_ms: u64,
    recovery_enabled: Option<bool>,
    pending_recovery: Option<PendingRecovery>,
    recovered_device: Option<(Hash, u64)>,
    current_root: Option<ContentRootRef>,
    root_slot: Option<RootReservation>,
    vault_write_state: VaultWriteState,
    sensitive_policy: SensitivePolicy,
    approval_keys: Option<std::collections::BTreeMap<Hash, ApprovalKey>>,
    hardware_policy: Option<Vec<HardwarePurpose>>,
    successions: Option<std::collections::BTreeMap<Hash, Hash>>,
}

impl From<AnyAccountInfo> for AccountInfo {
    fn from(a: AnyAccountInfo) -> Self {
        AccountInfo {
            created_at_ms: a.created_at_ms,
            issuer: a.issuer,
            account_id: a.account_id,
            home_user: a.home_user,
            home_cose: a.home_cose,
            auth_bindings: a.auth_bindings,
            account_version: a.account_version,
            security_epoch: a.security_epoch,
            devices: a.devices,
            recovery_delay_ms: a.recovery_delay_ms,
            recovery_enabled: a.recovery_enabled,
            pending_recovery: a.pending_recovery,
            recovered_device: a.recovered_device,
            current_root: a.current_root,
            root_slot: a.root_slot,
            vault_write_state: a.vault_write_state,
            sensitive_policy: a.sensitive_policy,
            approval_keys: a.approval_keys.unwrap_or_default(),
            hardware_policy: a.hardware_policy.unwrap_or_default(),
            successions: a.successions,
        }
    }
}

fn wasm(name: &str) -> Vec<u8> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("DMSG_WASM_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target/wasm32-unknown-unknown/release"));
    std::fs::read(target.join(format!("{name}.wasm")))
        .expect("build dMsg Wasm before running PocketIC tests")
}
fn update<A: ArgumentEncoder, R: CandidType + DeserializeOwned>(
    ic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
    args: A,
) -> R {
    let bytes = ic
        .update_call(id, caller, method, candid::encode_args(args).unwrap())
        .unwrap_or_else(|e| panic!("{method}: {e:?}"));
    candid::decode_one(&bytes).unwrap_or_else(|e| panic!("decode {method}: {e:?}"))
}

/// A caller without access is refused: the canister's inspect_message rejects
/// the ingress before execution, or the method replies Forbidden.
fn assert_denied<A: ArgumentEncoder>(
    ic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
    args: A,
) {
    match ic.update_call(id, caller, method, candid::encode_args(args).unwrap()) {
        Err(reject) => assert_eq!(
            reject.error_code,
            pocket_ic::ErrorCode::CanisterRejectedMessage,
            "{method}: {reject:?}"
        ),
        Ok(bytes) => {
            let reply: Result<candid::Reserved> = candid::decode_one(&bytes).unwrap();
            assert_eq!(reply.map(|_| ()), Err(Error::Forbidden), "{method}");
        }
    }
}

/// The canister's inspect_message refuses the ingress before the method runs.
fn assert_refused<A: ArgumentEncoder>(
    ic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
    args: A,
) {
    let reject = ic
        .update_call(id, caller, method, candid::encode_args(args).unwrap())
        .expect_err(method);
    assert_eq!(
        reject.error_code,
        pocket_ic::ErrorCode::CanisterRejectedMessage,
        "{method}: {reject:?}"
    );
}

fn attest_approval(home: Principal, request: &AttestRequest) -> Hash {
    approval_message(
        home,
        &request.account_id,
        ATTEST_APPROVAL_DOMAIN,
        &attest_approval_command(&request.statement, &request.origin, &request.signature),
        &request.approval,
    )
}

fn derive_approval(home: Principal, request: &DeriveRootRequest) -> Hash {
    approval_message(
        home,
        &request.account_id,
        DERIVE_APPROVAL_DOMAIN,
        &derive_approval_command(request),
        &request.approval,
    )
}

fn completed(result: &ExecutionResult) -> &EncryptedRootKey {
    let ExecutionOutcome::Completed(output) = &result.outcome else {
        panic!("execution is not completed: {:?}", result.outcome)
    };
    output
}

fn query<A: ArgumentEncoder, R: CandidType + DeserializeOwned>(
    ic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
    args: A,
) -> R {
    let bytes = ic
        .query_call(id, caller, method, candid::encode_args(args).unwrap())
        .unwrap_or_else(|e| panic!("{method}: {e:?}"));
    candid::decode_one(&bytes).unwrap()
}
fn void<A: ArgumentEncoder>(
    ic: &PocketIc,
    id: Principal,
    caller: Principal,
    method: &str,
    args: A,
) {
    ic.update_call(id, caller, method, candid::encode_args(args).unwrap())
        .unwrap();
}
fn time(ic: &PocketIc) -> u64 {
    nanos_to_millis(ic.get_time().as_nanos_since_unix_epoch())
}
fn account(owner: Principal) -> Account {
    Account {
        owner,
        subaccount: None,
    }
}
// Account the handle registry's charges pay.
fn handle_revenue() -> Account {
    account(person(62))
}
fn person(n: u8) -> Principal {
    Principal::self_authenticating([n; 32])
}
fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}
fn device(n: u8) -> DeviceInput {
    DeviceInput {
        device_id: Hash::new([n; 32]),
        signing_pub: key(n).verifying_key().to_bytes().into(),
        hpke_pub: Hash::new([n; 32]),
        role: ControllerRole::Administrator,
        capabilities: vec![
            Capability::RootManage,
            Capability::FormalApprove,
            Capability::VaultUnlock,
        ],
    }
}
const NAMESPACE: &str = "https://dmsg.test/u/";
const PRINCIPAL_ORIGIN: &str = "https://id.dmsg.test";
const DELEGATION_SERVICE: &str = "https://api.dmsg.test";

/// An account ID carrying `home`'s allocator fingerprint in the test namespace.
fn home_account(home: Principal, n: u8) -> AccountId {
    let digest =
        dmsg_protocol::agent::account_allocator_digest(&Environment::Local, NAMESPACE, home);
    let mut id = [n; 12];
    id[4..9].copy_from_slice(&digest[..5]);
    AccountId(id)
}
struct Fixture {
    ic: PocketIc,
    user: Principal,
    cose: Principal,
    handle: Principal,
    ledger: Principal,
    ledger2: Principal,
    commerce: Principal,
    membership: Principal,
    sns: Principal,
    directory: Principal,
    cose_config: CoseInit,
}
impl Fixture {
    fn new() -> Self {
        Self::with_policy(true)
    }
    fn commercial() -> Self {
        Self::with_policy(false)
    }
    fn with_policy(generous: bool) -> Self {
        Self::with_identity_modules(
            generous,
            |_| {},
            [
                wasm("dmsg_user"),
                wasm("dmsg_directory"),
                wasm("dmsg_handle"),
            ],
        )
    }

    fn with_identity_modules(
        generous: bool,
        configure_membership: impl FnOnce(&mut dmsg_types::membership::MembershipInit),
        [user_module, directory_module, handle_module]: [Vec<u8>; 3],
    ) -> Self {
        Self::with_modules(
            generous,
            configure_membership,
            [
                user_module,
                directory_module,
                handle_module,
                wasm("dmsg_commerce"),
            ],
        )
    }

    fn with_modules(
        generous: bool,
        configure_membership: impl FnOnce(&mut dmsg_types::membership::MembershipInit),
        modules: [Vec<u8>; 4],
    ) -> Self {
        Self::with_membership_module(generous, configure_membership, modules, wasm("membership"))
    }

    fn with_membership_module(
        generous: bool,
        configure_membership: impl FnOnce(&mut dmsg_types::membership::MembershipInit),
        [
            user_module,
            directory_module,
            handle_module,
            commerce_module,
        ]: [Vec<u8>; 4],
        membership_module: Vec<u8>,
    ) -> Self {
        let ic = PocketIcBuilder::new()
            .with_nns_subnet()
            .with_application_subnet()
            .with_fiduciary_subnet()
            .build();
        let user = ic.create_canister();
        let cose = ic.create_canister();
        let handle = ic.create_canister();
        let ledger = ic.create_canister();
        let ledger2 = ic.create_canister();
        let commerce = ic.create_canister();
        let membership = ic.create_canister();
        let sns = ic.create_canister();
        let directory = ic.create_canister();
        for id in [
            user, cose, handle, ledger, ledger2, commerce, membership, sns, directory,
        ] {
            ic.add_cycles(id, 10_000_000_000_000_000);
        }
        let cose_config = CoseInit {
            issuer_namespace: NAMESPACE.into(),
            environment: Environment::Local,
            executing_canister: cose,
            user_homes: vec![user],
            governance: sns,
            derivation_version: 2,
            master: MasterKey {
                key_name: "key_1".into(),
                expected_fingerprint: Hash::new([0; 32]),
            },
            daily_executions: 1000,
            daily_cycles: 10_000_000_000_000,
        };
        #[allow(deprecated)]
        let user_init = UserInit {
            commerce_canister: commerce,
            membership_canister: membership,
            issuer_namespace: NAMESPACE.into(),
            environment: Environment::Local,
            home_cose: cose,
            handle_canister: handle,
            // Non-anonymous placeholder so pre-upgrade historical dmsg_user Wasm init() passes.
            payment_canister: Principal::from_slice(&[84]),
            max_accounts: 1000,
            daily_new_accounts: 100,
            principal_origin: PRINCIPAL_ORIGIN.into(),
            directory_canister: directory,
            governance: sns,
            admission_key: None,
        };
        ic.install_canister(
            user,
            user_module,
            candid::encode_args((user_init,)).unwrap(),
            None,
        );
        ic.install_canister(
            directory,
            directory_module,
            candid::encode_args((dmsg_types::agent::DirectoryInit {
                environment: Environment::Local,
                issuer_namespace: NAMESPACE.into(),
                user_homes: vec![user],
                principal_origin: PRINCIPAL_ORIGIN.into(),
                controller_source: "https://dmsg.net".into(),
                delegation_service: DELEGATION_SERVICE.into(),
                profile_url_prefix: "https://dmsg.test/".into(),
                custom_domains: vec!["id.dmsg.test".into()],
                governance: sns,
            },))
            .unwrap(),
            None,
        );
        ic.install_canister(
            cose,
            wasm("dmsg_cose"),
            candid::encode_args((cose_config.clone(),)).unwrap(),
            None,
        );
        ic.install_canister(
            handle,
            handle_module,
            candid::encode_args((HandleInit {
                ledger,
                environment: Environment::Local,
                issuer_namespace: NAMESPACE.into(),
                user_homes: vec![user],
                registration_homes: vec![user],
                ledger_fee: 10,
                revenue: handle_revenue(),
                max_pending: 100,
                governance: sns,
            },))
            .unwrap(),
            None,
        );
        ic.install_canister(
            ledger,
            wasm("dmsg_test_ledger"),
            candid::encode_args(()).unwrap(),
            None,
        );
        ic.install_canister(
            sns,
            wasm("dmsg_test_sns"),
            candid::encode_args(()).unwrap(),
            None,
        );
        // Start on the original catalog so upgrade and exhaustion tests exercise existing accounts.
        let mut plans = dmsg_test_support::v1_plans();
        if generous {
            plans[0].limits.monthly_execution_units = 1000;
        }
        let catalog = dmsg_types::billing::Catalog {
            schema: 1,
            version: 1,
            effective_at_ms: 0,
            plans: plans.clone(),
            storage_products: vec![dmsg_types::billing::StorageProduct {
                product_id: Hash::new([120; 32]),
                storage_bytes: 1_073_741_824,
                price_cents: 100,
            }],
            terms_digest: Hash::new([99; 32]),
        };
        ic.install_canister(
            commerce,
            commerce_module,
            candid::encode_args((dmsg_types::billing::CommerceInit {
                environment: Environment::Local,
                governance: sns,
                membership_canister: membership,
                user_homes: vec![user],
                catalog,
                limits: dmsg_types::billing::CommerceLimits {
                    max_subjects: 1000,
                    max_hot_orders: 100_000,
                    max_orders: 1_000_000,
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
        ic.install_canister(
            ledger2,
            wasm("dmsg_test_ledger"),
            candid::encode_args(()).unwrap(),
            None,
        );
        let mut membership_init = dmsg_types::membership::MembershipInit {
            environment: Environment::Local,
            governance: sns,
            sns_root: sns,
            panda_ledger: sns,
        };
        configure_membership(&mut membership_init);
        ic.install_canister(
            membership,
            membership_module,
            candid::encode_args((membership_init,)).unwrap(),
            None,
        );
        let verified: Result<()> = update(&ic, membership, sns, "verify_sns_configuration", ());
        verified.unwrap();
        use dmsg_types::{integration::*, integration_billing::*, integration_membership::*};
        let configured: Result<()> = update(
            &ic,
            membership,
            sns,
            "configure_panda_service",
            (PandaServiceConfig {
                commerce_homes: vec![CommerceHome {
                    user_home: user,
                    commerce_canister: commerce,
                }],
                max_claims: 1000,
                hourly_applications: 100,
                qualifications_per_minute: 200,
                authorizations_per_minute: 200,
                product_calls_per_minute: 200,
            },),
        );
        configured.unwrap();
        let policy: Result<PandaRatePolicy> = update(
            &ic,
            membership,
            sns,
            "schedule_panda_rate",
            (PandaRatePolicy {
                version: 2,
                policy_version: 1,
                environment: Environment::Local,
                product_ids: vec!["dmsg".into(), "sample".into()],
                r_num: 5000,
                r_den: 1,
                published_at_ms: 0,
                effective_at_ms: POLICY_NOTICE_MS,
            },),
        );
        policy.unwrap();
        let product = ProductRegistration {
            version: 2,
            environment: Environment::Local,
            product_id: "dmsg".into(),
            config_version: 1,
            quote_authority: commerce,
            beneficiary_authorities: vec![user],
            adapter: commerce,
            subject_schema: "dmsg-account-v1".into(),
            subject_size: 12,
            merchant: account(person(60)),
            ledgers: vec![ledger, ledger2],
            terms_hash: Hash::new([99; 32]),
            paused: false,
        };
        let result: Result<()> = update(
            &ic,
            commerce,
            sns,
            "register_integration_product",
            (product,),
        );
        result.unwrap();
        let app = AppRegistration {
            version: 1,
            environment: Environment::Local,
            app_id: "dmsg".into(),
            config_version: 1,
            origins: vec!["https://dmsg.test".into(), "https://dmsg.net".into()],
            product_ids: vec!["dmsg".into()],
            capabilities: vec![AppCapability::Checkout],
            profiles: vec![],
            authentication_receiver: user,
            action_authority: user,
            action_schema: None,
            paused: false,
        };
        let result: Result<()> = update(&ic, commerce, sns, "register_integration_app", (app,));
        result.unwrap();
        for (ledger, kind) in [
            (ledger, SettlementAssetKind::CkUsdc),
            (ledger2, SettlementAssetKind::CkUsdt),
        ] {
            let result: Result<()> = update(
                &ic,
                commerce,
                sns,
                "register_settlement_asset",
                (SettlementAsset {
                    version: 2,
                    policy_version: 1,
                    environment: Environment::Local,
                    ledger,
                    asset: kind,
                    decimals: 6,
                    price_usd_micros: 1_000_000,
                    price_observed_at_ms: time(&ic),
                    price_valid_until_ms: time(&ic) + 30 * MINUTE,
                    network_fee_atomic: 10,
                    max_network_fee_atomic: 20,
                    enabled: true,
                },),
            );
            result.unwrap();
            let verified: Result<()> = update(
                &ic,
                commerce,
                sns,
                "verify_settlement_asset",
                (ledger, None::<u128>),
            );
            verified.unwrap();
        }
        Self {
            commerce,
            membership,
            sns,
            directory,
            ledger,
            ledger2,
            ic,
            user,
            cose,
            handle,
            cose_config,
        }
    }

    /// A statement signed by device `n` and approved for attestation.
    fn attest_request(&self, n: u8, id: &AccountId, statement: Statement) -> AttestRequest {
        self.attest_request_by(n, n, id, statement)
    }
    /// An attestation signed by device `n` and submitted by login `login`.
    fn attest_request_by(
        &self,
        login: u8,
        n: u8,
        id: &AccountId,
        statement: Statement,
    ) -> AttestRequest {
        let s = self.account_id(login, id);
        let sequence = s.devices[&Hash::new([n; 32])].next_sequence;
        let prepared =
            prepare_attestation(&statement, &key(n).verifying_key().to_bytes().into()).unwrap();
        let mut request = AttestRequest {
            account_id: *id,
            statement,
            origin: "https://example.com".into(),
            signature: key(n).sign(&prepared.to_be_signed).to_bytes().into(),
            approval: Approval {
                device_id: Hash::new([n; 32]),
                security_epoch: s.security_epoch,
                sequence,
                request_id: execution_request_id(
                    id,
                    s.security_epoch,
                    Hash::new([n; 32]),
                    sequence,
                ),
                expires_at: time(&self.ic) + MINUTE,
                signature: Default::default(),
                hardware: None,
            },
            pq_signature: None,
            pq_signing_pub: None,
        };
        request.approval.signature = key(n)
            .sign(attest_approval(self.user, &request).as_slice())
            .to_bytes()
            .into();
        request
    }
    fn attest(&self, n: u8, id: &AccountId, statement: Statement) -> Result<SignedArtifact> {
        self.attest_by(n, n, id, statement)
    }
    fn attest_by(
        &self,
        login: u8,
        n: u8,
        id: &AccountId,
        statement: Statement,
    ) -> Result<SignedArtifact> {
        let request = self.attest_request_by(login, n, id, statement);
        update(&self.ic, self.user, person(login), "attest", (request,))
    }
    fn create_input(&self, n: u8) -> CreateAccount {
        let expires = time(&self.ic) + MINUTE;
        let dev = device(n);
        let op = Hash::new([n; 32]);
        let proof = key(n)
            .sign(
                digest(
                    "dmsg/create-account/v1",
                    &(self.user, person(n), &dev, op, expires),
                )
                .as_slice(),
            )
            .to_bytes()
            .into();
        CreateAccount {
            device: dev,
            op_id: op,
            expires_at: expires,
            proof,
            admission: None,
            root_op_id: None,
        }
    }
    fn create(&self, n: u8) -> AccountId {
        let r: Result<AccountId> = update(
            &self.ic,
            self.user,
            person(n),
            "create_account",
            (self.create_input(n),),
        );
        r.unwrap()
    }
    fn account_id(&self, n: u8, id: &AccountId) -> AccountInfo {
        let r: Result<AnyAccountInfo> = query(&self.ic, self.user, person(n), "get_account", (id,));
        r.unwrap().into()
    }
    fn mutate(&self, n: u8, id: &AccountId, command: AccountCommand) -> Result<OperationReceipt> {
        self.mutate_by(n, n, id, command)
    }
    /// A mutation approved by device `n` and submitted by login `login`.
    fn mutate_by(
        &self,
        login: u8,
        n: u8,
        id: &AccountId,
        command: AccountCommand,
    ) -> Result<OperationReceipt> {
        let s = self.account_id(login, id);
        let mut m = AccountMutation {
            account_id: *id,
            expected_version: s.account_version,
            command,
            approval: Approval {
                device_id: Hash::new([n; 32]),
                security_epoch: s.security_epoch,
                sequence: s.devices[&Hash::new([n; 32])].next_sequence,
                request_id: digest("test-operation", &(id, s.account_version)),
                expires_at: time(&self.ic) + MINUTE,
                signature: Default::default(),
                hardware: None,
            },
        };
        m.approval.signature = key(n)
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
    /// Administrator device `admin` approves login `login`, which accepts it.
    fn bind(&self, admin: u8, login: u8, id: &AccountId, nonce: Hash) {
        self.mutate(
            admin,
            id,
            AccountCommand::BindAuth {
                principal: person(login),
                nonce,
            },
        )
        .unwrap();
        let accepted: Result<()> = update(
            &self.ic,
            self.user,
            person(login),
            "accept_auth_binding",
            (id, nonce),
        );
        accepted.unwrap();
    }
    /// Run the public execution cleanup from an empty cursor to the end;
    /// returns the number of pages.
    fn prune_executions(&self) -> usize {
        let mut cursor = ByteBuf::new();
        for page in 1.. {
            let next: Option<ByteBuf> = update(
                &self.ic,
                self.user,
                Principal::anonymous(),
                "prune_executions",
                (cursor,),
            );
            match next {
                Some(next) => cursor = next,
                None => return page,
            }
        }
        unreachable!()
    }
    /// The next root reference, wrapped to the account's active devices and
    /// the vetKD identity of `generation`, with an arbitrary body digest.
    fn root_ref(&self, n: u8, id: &AccountId, generation: u64) -> ContentRootRef {
        let s = self.account_id(n, id);
        let devices: Vec<Hash> = s
            .devices
            .iter()
            .filter(|(_, d)| d.revoked_at.is_none())
            .map(|(id, _)| *id)
            .collect();
        let recipients_digest = match s.recovery_enabled {
            Some(enabled) => root_recipients_digest_v2(&devices, generation, enabled),
            None => root_recipients_digest(&devices, generation),
        };
        let body_digest = Hash::new([12 + generation as u8; 32]);
        ContentRootRef {
            generation,
            suite: if s.recovery_enabled.is_some() {
                "dmsg-root-v3"
            } else {
                "dmsg-root-v2"
            }
            .into(),
            recovery_enabled: s.recovery_enabled,
            bundle_digest: root_bundle_digest(recipients_digest, body_digest),
            recipients_digest,
            body_digest,
        }
    }

    /// Reserve and commit the next root generation with device `n`.
    fn rekey(&self, n: u8, id: &AccountId) -> ContentRootRef {
        self.rekey_by(n, n, id)
    }
    fn rekey_by(&self, login: u8, n: u8, id: &AccountId) -> ContentRootRef {
        let s = self.account_id(login, id);
        let expected = s.current_root.as_ref().map_or(0, |r| r.generation);
        let op_id = digest("test-root", &(id, expected, s.account_version));
        self.mutate_by(
            login,
            n,
            id,
            AccountCommand::ReserveRoot {
                expected_generation: expected,
                op_id,
            },
        )
        .unwrap();
        let generation = self.account_id(login, id).root_slot.unwrap().generation;
        let root = self.root_ref(login, id, generation);
        self.mutate_by(
            login,
            n,
            id,
            AccountCommand::CommitRoot {
                expected_generation: expected,
                op_id,
                root: root.clone(),
            },
        )
        .unwrap();
        root
    }

    /// An account with recovery enabled and a committed generation-1 content root.
    fn root_account(&self, n: u8) -> AccountId {
        let account_id = self.create(n);
        self.enable_recovery(n, &account_id);
        self.rekey(n, &account_id);
        account_id
    }

    fn enable_recovery(&self, n: u8, id: &AccountId) {
        let state = self.account_id(n, id);
        if state.recovery_enabled == Some(false) {
            self.mutate(
                n,
                id,
                AccountCommand::SetRecoveryPolicy {
                    enabled: true,
                    delay_ms: state.recovery_delay_ms,
                },
            )
            .unwrap();
            if state.current_root.is_some() {
                self.rekey(n, id);
            }
        }
    }

    /// Recover an opted-in account of login `n` onto new device `m` after the delay.
    fn recover(&self, n: u8, m: u8, id: &AccountId) -> OpId {
        let s = self.account_id(n, id);
        let request = RecoveryRequest {
            op_id: digest("test-recovery", &(id, m, s.account_version)),
            new_auth: person(n),
            device: device(m),
            expires_at: time(&self.ic) + s.recovery_delay_ms + DAY,
        };
        let proof = ByteBuf::from(
            key(m)
                .sign(recovery_device_message(self.user, id, &request).as_slice())
                .to_bytes()
                .to_vec(),
        );
        let begun: Result<()> = update(
            &self.ic,
            self.user,
            person(n),
            "request_recovery",
            (id, request.clone(), proof),
        );
        begun.unwrap();
        self.ic
            .advance_time(Duration::from_millis(s.recovery_delay_ms + 1));
        let done: Result<()> = update(
            &self.ic,
            self.user,
            person(n),
            "complete_recovery",
            (id, request.op_id),
        );
        done.unwrap();
        request.op_id
    }

    fn mint(&self, who: Principal, n: u128) {
        void(
            &self.ic,
            self.ledger,
            Principal::anonymous(),
            "mint_test",
            (account(who), n),
        );
    }
    fn approve_handle(&self, who: Principal, amount: u128) {
        void(
            &self.ic,
            self.ledger,
            Principal::anonymous(),
            "approve_test",
            (account(who), account(self.handle), amount),
        );
    }
    fn derive_request(
        &self,
        n: u8,
        m: u8,
        account_id: &AccountId,
        transport_key: Vec<u8>,
    ) -> DeriveRootRequest {
        let s = self.account_id(n, account_id);
        let sequence = s.devices[&Hash::new([m; 32])].next_sequence;
        let mut request = DeriveRootRequest {
            account_id: *account_id,
            generation: s.current_root.as_ref().map_or(0, |r| r.generation),
            transport_public_key: serde_bytes::ByteArray::new(transport_key.try_into().unwrap()),
            max_cycles: 100_000_000_000,
            approval: Approval {
                device_id: Hash::new([m; 32]),
                security_epoch: s.security_epoch,
                sequence,
                request_id: execution_request_id(
                    account_id,
                    s.security_epoch,
                    Hash::new([m; 32]),
                    sequence,
                ),
                expires_at: time(&self.ic) + MINUTE,
                signature: Default::default(),
                hardware: None,
            },
        };
        request.approval.signature = key(m)
            .sign(derive_approval(self.user, &request).as_slice())
            .to_bytes()
            .into();
        request
    }

    /// Login `n`'s recovered device `m` derives the committed root.
    fn derive(
        &self,
        n: u8,
        m: u8,
        account_id: &AccountId,
        transport_key: Vec<u8>,
    ) -> ExecutionResult {
        let request = self.derive_request(n, m, account_id, transport_key);
        let result: Result<ExecutionResult> =
            update(&self.ic, self.user, person(n), "derive_root", (request,));
        result.unwrap()
    }
}

/// Install another `dmsg_user` sharing this deployment's services and buying
/// through `commerce`. The services route its accounts only after governance
/// lists it.
fn install_user_home(f: &Fixture, commerce: Principal) -> Principal {
    let home = f.ic.create_canister();
    f.ic.add_cycles(home, 10_000_000_000_000_000);
    #[allow(deprecated)]
    let init = UserInit {
        commerce_canister: commerce,
        membership_canister: f.membership,
        issuer_namespace: NAMESPACE.into(),
        environment: Environment::Local,
        home_cose: f.cose,
        handle_canister: f.handle,
        payment_canister: Principal::anonymous(),
        max_accounts: 1000,
        daily_new_accounts: 100,
        principal_origin: PRINCIPAL_ORIGIN.into(),
        directory_canister: f.directory,
        governance: f.sns,
        admission_key: None,
    };
    f.ic.install_canister(
        home,
        wasm("dmsg_user"),
        candid::encode_args((init,)).unwrap(),
        None,
    );
    home
}

// PocketIC is the trusted certificate source here. Match the witness against
// its certified_data and the exact path/value; the SDK also checks the BLS root.
fn certified_value(f: &Fixture, batch: CertifiedBatch, path: &[u8]) -> Vec<u8> {
    assert_eq!(batch.canister, f.user);
    assert_eq!(batch.entries.len(), 1);
    let entry = &batch.entries[0];
    assert_eq!(entry.key.as_ref(), path);
    let witness: ic_certification::HashTree = cbor2::from_slice(&entry.witness).unwrap();
    let cert: ic_certification::Certificate = cbor2::from_slice(&batch.certificate).unwrap();
    assert_eq!(
        cert.tree.lookup_path([
            b"canister".as_slice(),
            f.user.as_slice(),
            b"certified_data".as_slice()
        ]),
        ic_certification::LookupResult::Found(&witness.digest())
    );
    assert_eq!(
        witness.lookup_path([path]),
        ic_certification::LookupResult::Found(entry.value.as_ref().unwrap())
    );
    entry.value.as_ref().unwrap().to_vec()
}

#[test]
fn xid_allocation_is_atomic_idempotent_and_persistent() {
    let f = Fixture::new();
    let a = f.create(1);
    assert_eq!(a.as_slice().len(), 12);
    assert_eq!(a.to_string().len(), 20);
    let mut bad = f.create_input(2);
    bad.proof = [0; 64].into();
    let failed: Result<AccountId> = update(&f.ic, f.user, person(2), "create_account", (bad,));
    assert!(failed.is_err());
    let unbound: Option<AccountId> = query(&f.ic, f.user, person(2), "my_account", ());
    assert_eq!(unbound, None);
    assert_eq!(f.create(1), a);
    let b = f.create(2);
    assert!(a < b);
    let count = |id: &AccountId| u32::from_be_bytes([0, id[9], id[10], id[11]]);
    assert_eq!(count(&b), if a[..4] == b[..4] { count(&a) + 1 } else { 0 });
    let fingerprint = digest(
        "dmsg/account-id-generator/v1",
        &("dmsg", Environment::Local, NAMESPACE, f.user),
    );
    assert_eq!(&b[4..9], &fingerprint[..5]);
    f.ic.upgrade_canister(
        f.user,
        wasm("dmsg_user"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(f.create(2), b);
    let c = f.create(3);
    assert!(b < c);
    assert_eq!(count(&c), if b[..4] == c[..4] { count(&b) + 1 } else { 0 });
    let account = f.account_id(3, &c);
    assert_eq!(account.issuer, account_issuer(NAMESPACE, &c));
}

#[test]
fn identity_roots_certification_attestation_recovery_and_upgrade() {
    let f = Fixture::new();
    let account_id = f.create(1);
    f.enable_recovery(1, &account_id);
    assert_eq!(f.create(1), account_id);
    let root = f.rekey(1, &account_id);
    let s = f.account_id(1, &account_id);
    assert_eq!(s.current_root, Some(root.clone()));
    assert_eq!(s.recovery_delay_ms, DEFAULT_RECOVERY_DELAY_MS);
    let batch: Result<CertifiedBatch> = query(
        &f.ic,
        f.user,
        Principal::anonymous(),
        "security_snapshot_batch",
        (vec![&account_id],),
    );
    let batch = batch.unwrap();
    let witness: ic_certification::HashTree = cbor2::from_slice(&batch.entries[0].witness).unwrap();
    let cert: ic_certification::Certificate = cbor2::from_slice(&batch.certificate).unwrap();
    assert_eq!(
        cert.tree.lookup_path([
            b"canister".as_slice(),
            f.user.as_slice(),
            b"certified_data".as_slice()
        ]),
        ic_certification::LookupResult::Found(&witness.digest())
    );
    assert_eq!(
        witness.lookup_path([account_id.as_slice()]),
        ic_certification::LookupResult::Found(batch.entries[0].value.as_ref().unwrap())
    );
    let snapshot: SecuritySnapshot =
        decode_canonical(batch.entries[0].value.as_ref().unwrap()).unwrap();
    assert_eq!(snapshot.schema, 5);
    assert_eq!(snapshot.content_root_digest, Some(root.bundle_digest));

    // The unlock secret is served only to a bound login for an active device,
    // once the home has drawn its master secret.
    let stats: UserStats = query(&f.ic, f.user, Principal::anonymous(), "user_stats", ());
    assert!(stats.unlock_ready);
    assert_eq!((stats.accounts, stats.created_today), (1, 1));
    let secret: Result<Hash> = query(
        &f.ic,
        f.user,
        person(1),
        "unlock_secret",
        (&account_id, Hash::new([1; 32])),
    );
    let secret = secret.unwrap();
    let again: Result<Hash> = query(
        &f.ic,
        f.user,
        person(1),
        "unlock_secret",
        (&account_id, Hash::new([1; 32])),
    );
    assert_eq!(again, Ok(secret));
    let denied: Result<Hash> = query(
        &f.ic,
        f.user,
        person(2),
        "unlock_secret",
        (&account_id, Hash::new([1; 32])),
    );
    assert_eq!(denied, Err(Error::AuthRequired));
    let unknown: Result<Hash> = query(
        &f.ic,
        f.user,
        person(1),
        "unlock_secret",
        (&account_id, Hash::new([2; 32])),
    );
    assert_eq!(unknown, Err(Error::DeviceNotApproved));

    // A device-signed statement is certified in the same message.
    let payload = Statement {
        issuer: account_issuer(NAMESPACE, &account_id),
        subject: Some("release/spec".into()),
        issued_at: None,
        content: StatementContent::Digest {
            sha256: Hash::new([31; 32]),
            content_type: Some("application/pdf".into()),
            location: None,
        },
    };
    let request = f.attest_request(1, &account_id, payload.clone());
    let request_id = request.approval.request_id;
    let artifact: Result<SignedArtifact> =
        update(&f.ic, f.user, person(1), "attest", (request.clone(),));
    let artifact = artifact.unwrap();
    assert_eq!(verify_artifact(&artifact).unwrap(), payload);
    assert_eq!(
        key_thumbprint(&artifact.cose_key).unwrap(),
        key_thumbprint(&public_cose_key(&[], &key(1).verifying_key().to_bytes()).unwrap()).unwrap()
    );
    let batch: Result<CertifiedBatch> = query(
        &f.ic,
        f.user,
        person(1),
        "get_execution_receipt",
        (&account_id, request_id),
    );
    let batch = batch.unwrap();
    // Optional reproducible fixture for SDK certificate/receipt verification.
    // The root and account keys belong to this local PocketIC instance only.
    if let Some(path) = std::env::var_os("DMSG_EXPORT_RECEIPT") {
        std::fs::write(
            path,
            canonical(&(
                ByteBuf::from(f.ic.root_key().unwrap()),
                time(&f.ic),
                &batch,
                &artifact,
                &account_id,
                request_id,
                &payload.issuer,
            )),
        )
        .unwrap();
    }
    let receipt: ExecutionReceipt = decode_canonical(&certified_value(
        &f,
        batch,
        &execution_receipt_key(&account_id, request_id),
    ))
    .unwrap();
    match_execution_receipt(&artifact, &receipt).unwrap();
    assert_eq!(receipt.request_id, request_id);
    assert_eq!(receipt.account_id, account_id);
    assert_eq!(receipt.device_id, Hash::new([1; 32]));
    assert_eq!(receipt.origin, "https://example.com");
    let mut altered = receipt.clone();
    altered.to_be_signed_digest = Hash::new([99; 32]);
    assert_eq!(
        match_execution_receipt(&artifact, &altered),
        Err(Error::IntegrityFailed)
    );
    altered = receipt.clone();
    altered.public_key_fingerprint = Hash::new([99; 32]);
    assert_eq!(
        match_execution_receipt(&artifact, &altered),
        Err(Error::IntegrityFailed)
    );
    let denied: Result<CertifiedBatch> = query(
        &f.ic,
        f.user,
        person(2),
        "get_execution_receipt",
        (&account_id, request_id),
    );
    assert!(denied.is_err());
    let replay: Result<SignedArtifact> = update(&f.ic, f.user, person(1), "attest", (request,));
    assert_eq!(replay.unwrap(), artifact);
    let stored: Result<SignedArtifact> = query(
        &f.ic,
        f.user,
        person(1),
        "get_attestation",
        (&account_id, request_id),
    );
    assert_eq!(stored.unwrap(), artifact);

    // The root bundle's recovery envelope is encrypted offline to the
    // account's vetKD identity; only a recovered device may derive it.
    #[derive(CandidType, Deserialize)]
    struct KeyState {
        initialization: Initialization,
    }
    let init: Result<KeyState> =
        update(&f.ic, f.cose, Principal::anonymous(), "initialize_keys", ());
    assert_eq!(init.unwrap().initialization, Initialization::Ready);
    let described: Result<KeyDescriptor> = query(
        &f.ic,
        f.cose,
        Principal::anonymous(),
        "root_public_key",
        (&account_id, 1u64),
    );
    let described = described.unwrap();
    assert_eq!(described.home_cose, f.cose);
    assert_eq!(described.key_generation, 1);
    let public = ic_vetkeys::DerivedPublicKey::deserialize(&described.public_key).unwrap();
    let envelope = ic_vetkeys::IbeCiphertext::encrypt(
        &public,
        &ic_vetkeys::IbeIdentity::from_bytes(&canonical(&(&account_id, 1u64))),
        b"content root of generation 1",
        &ic_vetkeys::IbeSeed::from_bytes(&[7; 32]).unwrap(),
    );
    let transport = ic_vetkeys::TransportSecretKey::from_seed(vec![91; 32]).unwrap();
    let unrecovered = f.derive_request(1, 1, &account_id, transport.public_key());
    let refused: Result<ExecutionResult> =
        update(&f.ic, f.user, person(1), "derive_root", (unrecovered,));
    assert_eq!(refused, Err(Error::Forbidden));
    f.recover(1, 9, &account_id);
    let s = f.account_id(1, &account_id);
    assert_eq!(s.auth_bindings, vec![person(1)]);
    assert_eq!(s.devices.len(), 1);
    assert_eq!(s.recovered_device, Some((Hash::new([9; 32]), 1)));
    assert_eq!(s.vault_write_state, VaultWriteState::RekeyRequired);
    let derived = f.derive(1, 9, &account_id, transport.public_key());
    assert_eq!(derived.status(), ExecutionStatus::Completed);
    let output = completed(&derived);
    assert_eq!(output.key, described);
    let encrypted = ic_vetkeys::EncryptedVetKey::deserialize(&output.encrypted_key).unwrap();
    let vetkey = encrypted
        .decrypt_and_verify(&transport, &public, &canonical(&(&account_id, 1u64)))
        .unwrap();
    assert_eq!(
        envelope.decrypt(&vetkey).unwrap(),
        b"content root of generation 1"
    );
    assert!(
        encrypted
            .decrypt_and_verify(&transport, &public, &canonical(&(&account_id, 2u64)))
            .is_err()
    );
    // The recovered device rekeys and loses the derivation right.
    let rotated = f.rekey_by(1, 9, &account_id);
    assert_eq!(rotated.generation, 2);
    assert_eq!(f.account_id(1, &account_id).recovered_device, None);
    let again = f.derive_request(1, 9, &account_id, transport.public_key());
    let refused: Result<ExecutionResult> =
        update(&f.ic, f.user, person(1), "derive_root", (again,));
    assert_eq!(refused, Err(Error::Forbidden));
    f.ic.upgrade_canister(
        f.user,
        wasm("dmsg_user"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    f.ic.upgrade_canister(
        f.cose,
        wasm("dmsg_cose"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(f.account_id(1, &account_id).current_root, Some(rotated));
    // The recovery delay outlived the attestation's retention: the receipt is
    // now a certified absence, and the artifact is no longer served.
    let pruned: Result<CertifiedBatch> = query(
        &f.ic,
        f.user,
        person(1),
        "get_execution_receipt",
        (&account_id, request_id),
    );
    assert!(pruned.unwrap().entries[0].value.is_none());
    let expired: Result<SignedArtifact> = query(
        &f.ic,
        f.user,
        person(1),
        "get_attestation",
        (&account_id, request_id),
    );
    assert_eq!(expired, Err(Error::ResultExpired));
    // Both stores must rehydrate the independently persisted derivation after upgrade.
    let local: Result<ExecutionResult> = query(
        &f.ic,
        f.user,
        person(1),
        "get_execution",
        (&account_id, derived.request_id),
    );
    let remote: Result<ExecutionResult> = query(
        &f.ic,
        f.cose,
        f.user,
        "get_execution",
        (&account_id, derived.request_id),
    );
    assert_eq!(local.unwrap(), derived);
    assert_eq!(remote.unwrap(), derived);
    let replay: Result<ExecutionResult> = update(
        &f.ic,
        f.user,
        person(1),
        "reconcile_execution",
        (&account_id, derived.request_id),
    );
    assert_eq!(replay.unwrap(), derived);
    let secret_after: Result<Hash> = query(
        &f.ic,
        f.user,
        person(1),
        "unlock_secret",
        (&account_id, Hash::new([9; 32])),
    );
    assert!(secret_after.is_ok());
    let revoked_secret: Result<Hash> = query(
        &f.ic,
        f.user,
        person(1),
        "unlock_secret",
        (&account_id, Hash::new([1; 32])),
    );
    assert_eq!(revoked_secret, Err(Error::DeviceNotApproved));

    // Upgrades take no configuration; key descriptions stay as installed.
    let state: dmsg_types::cose::KeyState = query(&f.ic, f.cose, person(1), "key_state", ());
    assert_eq!(state.config, f.cose_config);
}

#[test]
fn frozen_names_cannot_be_sold_and_transfers_require_both_subjects() {
    let f = Fixture::new();
    let owner = f.create(1);
    let target = f.create(2);
    let legacy = LegacyReservation {
        handle: "alice".into(),
        legacy_owner: person(1),
        legacy_name_principal: None,
        frozen_admins: vec![],
        quarantined: false,
    };
    let snapshot = LegacySnapshot {
        source_canister: person(80),
        snapshot_id: Hash::new([5; 32]),
        freeze_version: 1,
        event_tip: Hash::new([7; 32]),
        count: 1,
        entries_digest: digest("dmsg/legacy-entry/v1", &(Hash::new([0u8; 32]), &legacy)),
    };
    let r: Result<()> = update(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "begin_legacy_snapshot",
        (snapshot.clone(),),
    );
    r.unwrap();
    let prematurely: Result<candid::Reserved> = update(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "seal_legacy_snapshot",
        (),
    );
    assert!(prematurely.is_err());
    let imported: Result<candid::Reserved> = update(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "import_legacy_handles",
        (snapshot.snapshot_id, 0u64, vec![legacy.clone()]),
    );
    imported.unwrap();
    let sealed: Result<candid::Reserved> = update(
        &f.ic,
        f.handle,
        Principal::anonymous(),
        "seal_legacy_snapshot",
        (),
    );
    sealed.unwrap();
    let intent = HandleIntent {
        handle_canister: f.handle,
        action: HandleAction::ClaimLegacy,
        account_id: owner,
        target_account: None,
        handle: "alice".into(),
        expected_version: 0,
        op_id: Hash::new([6; 32]),
        terms_digest: digest(
            "dmsg/legacy-claim/v1",
            &(snapshot.snapshot_id, &legacy, &owner),
        ),
    };
    f.mutate(
        1,
        &owner,
        AccountCommand::AuthorizeHandle {
            intent: intent.clone(),
        },
    )
    .unwrap();
    assert_refused(
        &f.ic,
        f.handle,
        person(2),
        "claim_legacy_handle",
        (intent.clone(), snapshot.snapshot_id),
    );
    let claimed: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "claim_legacy_handle",
        (intent, snapshot.snapshot_id),
    );
    assert_eq!(claimed.unwrap().owner_account, owner);
    let op_id = Hash::new([10; 32]);
    let terms = digest(
        "dmsg/handle-transfer/v1",
        &(f.handle, "alice", &owner, &target, 1u64, op_id),
    );
    let from = HandleIntent {
        handle_canister: f.handle,
        action: HandleAction::Transfer,
        account_id: owner,
        target_account: Some(target),
        handle: "alice".into(),
        expected_version: 1,
        op_id,
        terms_digest: terms,
    };
    let accept = HandleIntent {
        action: HandleAction::AcceptTransfer,
        account_id: target,
        target_account: Some(owner),
        ..from.clone()
    };
    f.mutate(
        1,
        &owner,
        AccountCommand::AuthorizeHandle {
            intent: from.clone(),
        },
    )
    .unwrap();
    let denied: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (from.clone(), accept.clone()),
    );
    assert!(denied.is_err());
    f.mutate(
        2,
        &target,
        AccountCommand::AuthorizeHandle {
            intent: accept.clone(),
        },
    )
    .unwrap();
    let transferred: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (from.clone(), accept.clone()),
    );
    let transferred = transferred.unwrap();
    assert_eq!(transferred.owner_account, target);
    let replay: Result<HandleRecord> = update(
        &f.ic,
        f.handle,
        person(1),
        "transfer_handle",
        (from, accept),
    );
    assert_eq!(replay.unwrap(), transferred);
    // A new name charges exactly once, without creating profile/namespace data.
    let amount = price("newname") - 10;
    let payer = account(person(1));
    let intent = HandleIntent {
        handle_canister: f.handle,
        action: HandleAction::Register,
        account_id: owner,
        target_account: None,
        handle: "newname".into(),
        expected_version: 0,
        op_id: Hash::new([11; 32]),
        terms_digest: charge_terms_digest(f.ledger, &payer, amount, 10u128),
    };
    f.mutate(
        1,
        &owner,
        AccountCommand::AuthorizeHandle {
            intent: intent.clone(),
        },
    )
    .unwrap();
    f.mint(person(1), amount + 10);
    f.approve_handle(person(1), amount + 10);
    let registration = Registration {
        display_handle: None,
        intent,
        payer,
        fee: 10,
    };
    let committed: Result<HandleOperation> = update(
        &f.ic,
        f.handle,
        person(1),
        "register_handle",
        (&registration,),
    );
    let committed = committed.unwrap();
    assert_eq!(committed.phase, HandlePhase::Committed);
    let replay: Result<HandleOperation> = update(
        &f.ic,
        f.handle,
        person(1),
        "register_handle",
        (&registration,),
    );
    assert_eq!(replay.unwrap(), committed);
    let balance: Nat = query(&f.ic, f.ledger, person(1), "icrc1_balance_of", (payer,));
    assert_eq!(balance, Nat::from(0u8));
    f.ic.upgrade_canister(
        f.handle,
        wasm("dmsg_handle"),
        candid::encode_args(()).unwrap(),
        None,
    )
    .unwrap();
    let proof: Result<CertifiedBatch> = query(
        &f.ic,
        f.handle,
        person(1),
        "resolve_handle_certified",
        (vec!["ALICE".to_string()],),
    );
    assert!(proof.unwrap().entries[0].value.is_some());
}
