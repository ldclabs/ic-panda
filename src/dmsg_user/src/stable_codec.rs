use crate::{
    commerce::Month,
    pqc::AccountPqState,
    principal::AgentPrincipal,
    state::*,
    store::{CertMigration, Config},
};
use cbor2::Cbor;
use dmsg_runtime::{Budget, stable_types::*, storage::StableCodec};
use dmsg_types::{agent::*, billing::*, cose::*, handle::*, user::*, *};
use ic_auth_types::XidGenerator;
use std::collections::BTreeMap;

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_u8(value: &u8) -> bool {
    *value == 0
}

fn is_zero_u16(value: &u16) -> bool {
    *value == 0
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

#[allow(deprecated)]
fn pack_capabilities(caps: &[Capability]) -> Option<u32> {
    if caps.len() > 8 {
        return None;
    }
    let mut out = 0u32;
    for (i, cap) in caps.iter().enumerate() {
        let code: u32 = match cap {
            Capability::ContentSign => 1,
            Capability::VaultUnlock => 2,
            Capability::RootManage => 3,
            Capability::FormalApprove => 4,
            Capability::PaymentOffer => 5,
            Capability::WalletApprove => 6,
        };
        out |= code << (i * 4);
    }
    Some(out)
}

#[allow(deprecated)]
fn unpack_capabilities(mut bits: u32) -> Vec<Capability> {
    let mut out = Vec::new();
    while bits != 0 {
        let code = bits & 0x0f;
        out.push(match code {
            1 => Capability::ContentSign,
            2 => Capability::VaultUnlock,
            3 => Capability::RootManage,
            4 => Capability::FormalApprove,
            5 => Capability::PaymentOffer,
            6 => Capability::WalletApprove,
            other => panic!("unknown packed capability code {other}"),
        });
        bits >>= 4;
    }
    out
}

fn pack_hardware_policy(purposes: &[HardwarePurpose]) -> Option<u32> {
    if purposes.len() > 8 {
        return None;
    }
    let mut out = 0u32;
    for (i, purpose) in purposes.iter().enumerate() {
        let code: u32 = match purpose {
            HardwarePurpose::AccountControl => 1,
            HardwarePurpose::DeviceControl => 2,
            HardwarePurpose::PrincipalControl => 3,
            HardwarePurpose::Payment => 4,
            HardwarePurpose::Attestation => 5,
        };
        out |= code << (i * 4);
    }
    Some(out)
}

fn unpack_hardware_policy(mut bits: u32) -> Vec<HardwarePurpose> {
    let mut out = Vec::new();
    while bits != 0 {
        let code = bits & 0x0f;
        out.push(match code {
            1 => HardwarePurpose::AccountControl,
            2 => HardwarePurpose::DeviceControl,
            3 => HardwarePurpose::PrincipalControl,
            4 => HardwarePurpose::Payment,
            5 => HardwarePurpose::Attestation,
            other => panic!("unknown packed hardware purpose code {other}"),
        });
        bits >>= 4;
    }
    out
}

fn pack_key_purposes(purposes: &[KeyPurpose]) -> Option<u16> {
    if purposes.len() > 4 {
        return None;
    }
    let mut out = 0u16;
    for (i, purpose) in purposes.iter().enumerate() {
        let code: u16 = match purpose {
            KeyPurpose::AppAction => 1,
            KeyPurpose::FileAttestation => 2,
            KeyPurpose::Statement => 3,
        };
        out |= code << (i * 4);
    }
    Some(out)
}

fn unpack_key_purposes(mut bits: u16) -> Vec<KeyPurpose> {
    let mut out = Vec::new();
    while bits != 0 {
        let code = bits & 0x0f;
        out.push(match code {
            1 => KeyPurpose::AppAction,
            2 => KeyPurpose::FileAttestation,
            3 => KeyPurpose::Statement,
            other => panic!("unknown packed key purpose code {other}"),
        });
        bits >>= 4;
    }
    out
}

fn encode_root_suite(suite: &str) -> (Option<u8>, Option<String>) {
    match suite {
        "dmsg-root-v1" => (Some(1), None),
        "dmsg-root-v2" => (Some(2), None),
        "dmsg-root-v3" => (Some(3), None),
        ROOT_SUITE_V4 => (Some(4), None),
        other => (None, Some(other.to_owned())),
    }
}

fn decode_root_suite(code: Option<u8>, suite: Option<String>) -> String {
    match (code, suite) {
        (Some(1), _) => "dmsg-root-v1".into(),
        (Some(2), _) => "dmsg-root-v2".into(),
        (Some(3), _) => "dmsg-root-v3".into(),
        (Some(4), _) => ROOT_SUITE_V4.into(),
        (None, Some(s)) => s,
        (other, _) => panic!("unknown compact root suite code {other:?}"),
    }
}

fn encode_kem_suite(suite: &str) -> (Option<u8>, Option<String>) {
    if suite == XWING_SUITE {
        (Some(1), None)
    } else {
        (None, Some(suite.to_owned()))
    }
}

fn decode_kem_suite(code: Option<u8>, suite: Option<String>) -> String {
    match (code, suite) {
        (Some(1), _) => XWING_SUITE.into(),
        (None, Some(s)) => s,
        (other, _) => panic!("unknown compact pq kem suite code {other:?}"),
    }
}

fn encode_sig_suite(suite: Option<&str>) -> (Option<u8>, Option<String>) {
    match suite {
        None => (None, None),
        Some(s) if s == MLDSA65_SUITE => (Some(1), None),
        Some(other) => (None, Some(other.to_owned())),
    }
}

fn decode_sig_suite(code: Option<u8>, suite: Option<String>) -> Option<String> {
    match (code, suite) {
        (None, None) => None,
        (Some(1), _) => Some(MLDSA65_SUITE.into()),
        (None, Some(s)) => Some(s),
        (other, _) => panic!("unknown compact pq sig suite code {other:?}"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct XidGeneratorRepr {
    #[cbor(key = 1)]
    pub profile_version: u8,
    #[cbor(key = 2)]
    pub fingerprint: [u8; 5],
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_second: Option<u32>,
    #[cbor(key = 4)]
    pub next_counter: u32,
}

fn allocator_to_repr(value: &XidGenerator) -> XidGeneratorRepr {
    XidGeneratorRepr {
        profile_version: value.profile_version,
        fingerprint: value.fingerprint,
        last_second: value.last_second,
        next_counter: value.next_counter,
    }
}

fn allocator_from_repr(repr: XidGeneratorRepr) -> XidGenerator {
    XidGenerator {
        profile_version: repr.profile_version,
        fingerprint: repr.fingerprint,
        last_second: repr.last_second,
        next_counter: repr.next_counter,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct ConfigRepr {
    #[cbor(key = 1)]
    pub schema: u16,
    #[cbor(key = 2)]
    pub init: UserInitRepr,
    #[cbor(key = 3)]
    pub allocator: XidGeneratorRepr,
    #[cbor(key = 4)]
    pub allocator_namespace_digest: Hash,
    #[cbor(key = 5)]
    pub day: u64,
    #[cbor(key = 6)]
    pub created_today: u32,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_secret: Option<Hash>,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub execution_months: Vec<ExecutionMonthStatsRepr>,
    // None = Legacy (pre-schema-22), Some(1) = Migrating, Some(2) = Ready.
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_migration: Option<u8>,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_migration_cursor: Option<serde_bytes::ByteBuf>,
    // None or Some(true) = store raw PQ public keys on-chain; Some(false) = commitments only.
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_pq_blobs: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct ExecutionMonthStatsRepr {
    #[cbor(key = 1)]
    pub month_utc: u32,
    #[cbor(key = 2)]
    pub accounts: u64,
    #[cbor(key = 3)]
    pub attestations: u64,
    #[cbor(key = 4)]
    pub charged_units: u64,
}

impl StableCodec for Config {
    type Repr = ConfigRepr;

    fn to_repr(&self) -> Self::Repr {
        let (cert_migration, cert_migration_cursor) = match &self.cert_migration {
            CertMigration::Legacy => (None, None),
            CertMigration::Migrating { cursor } => {
                (Some(1), cursor.clone().map(serde_bytes::ByteBuf::from))
            }
            CertMigration::Ready => (Some(2), None),
        };
        ConfigRepr {
            schema: self.schema,
            init: self.init.to_repr(),
            allocator: allocator_to_repr(&self.allocator),
            allocator_namespace_digest: self.allocator_namespace_digest,
            day: self.day,
            created_today: self.created_today,
            master_secret: self.master_secret,
            execution_months: self
                .execution_months
                .iter()
                .map(|m| ExecutionMonthStatsRepr {
                    month_utc: m.month_utc,
                    accounts: m.accounts,
                    attestations: m.attestations,
                    charged_units: m.charged_units,
                })
                .collect(),
            cert_migration,
            cert_migration_cursor,
            store_pq_blobs: (!self.store_pq_blobs).then_some(false),
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        let cert_migration = match repr.cert_migration {
            None => CertMigration::Legacy,
            Some(1) => CertMigration::Migrating {
                cursor: repr
                    .cert_migration_cursor
                    .map(serde_bytes::ByteBuf::into_vec),
            },
            Some(2) => CertMigration::Ready,
            Some(other) => panic!("unknown cert migration state {other}"),
        };
        Self {
            schema: repr.schema,
            init: UserInit::from_repr(repr.init),
            allocator: allocator_from_repr(repr.allocator),
            allocator_namespace_digest: repr.allocator_namespace_digest,
            day: repr.day,
            created_today: repr.created_today,
            master_secret: repr.master_secret,
            execution_months: repr
                .execution_months
                .into_iter()
                .map(|m| ExecutionMonthStats {
                    month_utc: m.month_utc,
                    accounts: m.accounts,
                    attestations: m.attestations,
                    charged_units: m.charged_units,
                })
                .collect(),
            cert_migration,
            store_pq_blobs: repr.store_pq_blobs.unwrap_or(true),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct HandleAuthorizationRepr {
    #[cbor(key = 1)]
    pub intent: HandleIntentRepr,
    #[cbor(key = 2)]
    pub expires_at: u64,
}

impl StableCodec for HandleAuthorization {
    type Repr = HandleAuthorizationRepr;

    fn to_repr(&self) -> Self::Repr {
        HandleAuthorizationRepr {
            intent: self.intent.to_repr(),
            expires_at: self.expires_at,
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        Self {
            intent: HandleIntent::from_repr(repr.intent),
            expires_at: repr.expires_at,
        }
    }
}

// Flatten the small monthly ledger. Full resource projections and timeline
// segments are validated on refresh, not rewritten on every charge.
#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct MonthRepr {
    #[cbor(key = 1)]
    pub account_id: AccountId,
    #[cbor(key = 2)]
    pub month_utc: u32,
    #[cbor(key = 3)]
    pub month_revision: u64,
    #[cbor(key = 4)]
    pub business_revision: u64,
    #[cbor(key = 5)]
    pub lease_revision: u64,
    #[cbor(key = 6)]
    pub weight_policy_version: u64,
    #[cbor(key = 7)]
    pub allowed_units: u64,
    #[cbor(key = 9)]
    pub charged_units: u64,
    #[cbor(key = 10)]
    pub valid_until_ms: u64,
    #[cbor(key = 11)]
    pub ed25519_units: u64,
    #[cbor(key = 13)]
    pub entitlement_digest: Hash,
}

impl StableCodec for Month {
    type Repr = MonthRepr;

    fn to_repr(&self) -> Self::Repr {
        MonthRepr {
            account_id: self.usage.account_id,
            month_utc: self.usage.month_utc,
            month_revision: self.usage.month_revision,
            business_revision: self.usage.business_revision,
            lease_revision: self.usage.lease_revision,
            weight_policy_version: self.usage.weight_policy_version,
            allowed_units: self.usage.allowed_units,
            charged_units: self.usage.charged_units,
            valid_until_ms: self.usage.valid_until_ms,
            ed25519_units: self.weights.ed25519,
            entitlement_digest: self.entitlement_digest,
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        Self {
            usage: ExecutionUsage {
                account_id: repr.account_id,
                month_utc: repr.month_utc,
                month_revision: repr.month_revision,
                business_revision: repr.business_revision,
                lease_revision: repr.lease_revision,
                weight_policy_version: repr.weight_policy_version,
                allowed_units: repr.allowed_units,
                charged_units: repr.charged_units,
                valid_until_ms: repr.valid_until_ms,
            },
            weights: ExecutionWeights {
                version: repr.weight_policy_version,
                ed25519: repr.ed25519_units,
            },
            entitlement_digest: repr.entitlement_digest,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct RecoveryReceiptRepr {
    #[cbor(key = 1)]
    pub request_id: OpId,
    #[cbor(key = 2)]
    pub new_auth: candid::Principal,
    #[cbor(key = 3)]
    pub device_id: Hash,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_generation: Option<u64>,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<u64>,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "is_zero")]
    pub derivations: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct PendingBindingRepr {
    #[cbor(key = 1)]
    pub principal: candid::Principal,
    #[cbor(key = 2)]
    pub nonce: Hash,
    #[cbor(key = 3)]
    pub expires_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct CompactDeviceRepr {
    #[cbor(key = 1)]
    pub signing_pub: Hash,
    #[cbor(key = 2)]
    pub hpke_pub: Hash,
    // 0 = Administrator, 1 = Member.
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub role: u8,
    // Order-preserving 4-bit packed Capability nibbles (1..=6, 0 terminates).
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub cap_nibbles: u32,
    #[cbor(key = 5)]
    pub added_at: u64,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<Hash>,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<u64>,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub next_sequence: u64,
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities_fallback: Vec<Capability>,
}

fn compact_device_to_repr(device: &Device) -> CompactDeviceRepr {
    let role = match device.input.role {
        ControllerRole::Administrator => 0,
        ControllerRole::Member => 1,
    };
    let (cap_nibbles, capabilities_fallback) = match pack_capabilities(&device.input.capabilities) {
        Some(bits) => (bits, Vec::new()),
        None => (0, device.input.capabilities.clone()),
    };
    CompactDeviceRepr {
        signing_pub: device.input.signing_pub,
        hpke_pub: device.input.hpke_pub,
        role,
        cap_nibbles,
        added_at: device.added_at,
        added_by: device.added_by,
        revoked_at: device.revoked_at,
        next_sequence: device.next_sequence,
        capabilities_fallback,
    }
}

fn compact_device_from_repr(device_id: Hash, repr: CompactDeviceRepr) -> Device {
    let role = match repr.role {
        0 => ControllerRole::Administrator,
        1 => ControllerRole::Member,
        other => panic!("unknown compact controller role {other}"),
    };
    let capabilities = if !repr.capabilities_fallback.is_empty() {
        repr.capabilities_fallback
    } else {
        unpack_capabilities(repr.cap_nibbles)
    };
    Device {
        input: DeviceInput {
            device_id,
            signing_pub: repr.signing_pub,
            hpke_pub: repr.hpke_pub,
            role,
            capabilities,
        },
        added_at: repr.added_at,
        added_by: repr.added_by,
        revoked_at: repr.revoked_at,
        next_sequence: repr.next_sequence,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct CompactSensitivePolicyRepr {
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "is_false")]
    pub frozen: bool,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub purpose_nibbles: u16,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub daily_executions: u32,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub purposes_fallback: Vec<KeyPurpose>,
}

fn compact_policy_to_repr(policy: &SensitivePolicy) -> Option<CompactSensitivePolicyRepr> {
    if *policy == SensitivePolicy::default() {
        return None;
    }
    let (purpose_nibbles, purposes_fallback) = match pack_key_purposes(&policy.allowed_purposes) {
        Some(bits) => (bits, Vec::new()),
        None => (0, policy.allowed_purposes.clone()),
    };
    Some(CompactSensitivePolicyRepr {
        frozen: policy.frozen,
        purpose_nibbles,
        daily_executions: policy.daily_executions,
        purposes_fallback,
    })
}

fn compact_policy_from_repr(repr: CompactSensitivePolicyRepr) -> SensitivePolicy {
    let allowed_purposes = if !repr.purposes_fallback.is_empty() {
        repr.purposes_fallback
    } else {
        unpack_key_purposes(repr.purpose_nibbles)
    };
    SensitivePolicy {
        frozen: repr.frozen,
        allowed_purposes,
        daily_executions: repr.daily_executions,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct CompactContentRootRefRepr {
    #[cbor(key = 1)]
    pub generation: u64,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suite_code: Option<u8>,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suite: Option<String>,
    #[cbor(key = 4)]
    pub bundle_digest: Hash,
    #[cbor(key = 5)]
    pub recipients_digest: Hash,
    #[cbor(key = 6)]
    pub body_digest: Hash,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_enabled: Option<bool>,
}

fn compact_root_to_repr(root: &ContentRootRef) -> CompactContentRootRefRepr {
    let (suite_code, suite) = encode_root_suite(&root.suite);
    CompactContentRootRefRepr {
        generation: root.generation,
        suite_code,
        suite,
        bundle_digest: root.bundle_digest,
        recipients_digest: root.recipients_digest,
        body_digest: root.body_digest,
        recovery_enabled: root.recovery_enabled,
    }
}

fn compact_root_from_repr(repr: CompactContentRootRefRepr) -> ContentRootRef {
    ContentRootRef {
        generation: repr.generation,
        suite: decode_root_suite(repr.suite_code, repr.suite),
        bundle_digest: repr.bundle_digest,
        recipients_digest: repr.recipients_digest,
        body_digest: repr.body_digest,
        recovery_enabled: repr.recovery_enabled,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct AccountStateRepr {
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<AccountId>,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_user: Option<candid::Principal>,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_cose: Option<candid::Principal>,
    #[cbor(key = 4)]
    pub auth_bindings: Vec<candid::Principal>,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub account_version: u64,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub security_epoch: u64,
    // Legacy schema 14..=21 device map; schema 22 writes key 34 instead.
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub devices: BTreeMap<Hash, DeviceRepr>,
    #[cbor(key = 12)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_recovery: Option<PendingRecoveryRepr>,
    // Legacy schema 14..=21 root ref; schema 22 writes key 39 instead.
    #[cbor(key = 13)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_root: Option<ContentRootRefRepr>,
    #[cbor(key = 14)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_slot: Option<RootReservationRepr>,
    #[cbor(key = 15)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub next_root_generation: u64,
    // Legacy schema 14..=21 vault state; schema 22 writes key 35 instead.
    #[cbor(key = 16)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_write_state: Option<VaultWriteState>,
    // Legacy schema 14..=21 sensitive policy; schema 22 writes key 38 (omitted if default).
    #[cbor(key = 17)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive_policy: Option<SensitivePolicyRepr>,
    #[cbor(key = 18)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<BudgetRepr>,
    #[cbor(key = 19)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub next_execution_sequence: u64,
    // Legacy schema 14..=21 receipt list; schema 22 writes key 37 instead.
    #[cbor(key = 20)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<OperationReceiptRepr>,
    #[cbor(key = 21)]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub handle_authorizations: BTreeMap<OpId, HandleAuthorizationRepr>,
    #[cbor(key = 22)]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub execution_expirations: BTreeMap<OpId, Option<u64>>,
    #[cbor(key = 23)]
    pub created_at_ms: u64,
    #[cbor(key = 25)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal_updated_at: Option<u64>,
    #[cbor(key = 27)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_delay_ms: Option<u64>,
    #[cbor(key = 28)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_recovery: Option<RecoveryReceiptRepr>,
    #[cbor(key = 29)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_bindings: Vec<PendingBindingRepr>,
    #[cbor(key = 30)]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub approval_keys: BTreeMap<Hash, ApprovalKeyRepr>,
    // Legacy schema 15..=21 hardware policy (or >8 fallback); schema 22 writes key 36.
    #[cbor(key = 31)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hardware_policy: Vec<HardwarePurpose>,
    #[cbor(key = 32)]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub successions: BTreeMap<Hash, Hash>,
    #[cbor(key = 33)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_enabled: Option<bool>,
    #[cbor(key = 34)]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub compact_devices: BTreeMap<Hash, CompactDeviceRepr>,
    // None = Uninitialized, Some(1) = Ready, Some(2) = RekeyRequired.
    #[cbor(key = 35)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_state_code: Option<u8>,
    #[cbor(key = 36)]
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub hardware_policy_nibbles: u32,
    #[cbor(key = 37)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compact_operations: Vec<(OpId, Hash, u64)>,
    #[cbor(key = 38)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_sensitive_policy: Option<CompactSensitivePolicyRepr>,
    #[cbor(key = 39)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_root: Option<CompactContentRootRefRepr>,
}

impl AccountStateRepr {
    /// Build a compact row for `ACCOUNTS`, omitting `account_id` (already the map key)
    /// and constant canister IDs when they match the home's immutable defaults.
    pub(crate) fn for_store(
        state: &AccountState,
        default_home_user: Option<candid::Principal>,
        default_home_cose: Option<candid::Principal>,
    ) -> Self {
        let mut repr = state.to_repr();
        repr.account_id = None;
        if default_home_user == Some(state.home_user) {
            repr.home_user = None;
        }
        if default_home_cose == Some(state.home_cose) {
            repr.home_cose = None;
        }
        repr
    }

    /// Restore an `AccountState` from either a legacy schema 14..=21 row or a
    /// compact schema 22 row with omitted map/canister defaults.
    pub(crate) fn into_account(
        self,
        key_account_id: AccountId,
        default_home_user: impl FnOnce() -> candid::Principal,
        default_home_cose: impl FnOnce() -> candid::Principal,
    ) -> AccountState {
        let account_id = self.account_id.unwrap_or(key_account_id);
        let home_user = self.home_user.unwrap_or_else(default_home_user);
        let home_cose = self.home_cose.unwrap_or_else(default_home_cose);
        let devices = if !self.compact_devices.is_empty() {
            self.compact_devices
                .into_iter()
                .map(|(id, d)| (id, compact_device_from_repr(id, d)))
                .collect()
        } else {
            map_from_repr(self.devices)
        };
        let current_root = match (self.compact_root, self.current_root) {
            (Some(r), _) => Some(compact_root_from_repr(r)),
            (None, Some(r)) => Some(ContentRootRef::from_repr(r)),
            (None, None) => None,
        };
        let vault_write_state = match (self.vault_state_code, self.vault_write_state) {
            (Some(0), _) => VaultWriteState::Uninitialized,
            (Some(1), _) => VaultWriteState::Ready,
            (Some(2), _) => VaultWriteState::RekeyRequired,
            (Some(other), _) => panic!("unknown compact vault state {other}"),
            (None, Some(state)) => state,
            (None, None) => VaultWriteState::Uninitialized,
        };
        let sensitive_policy = match (self.compact_sensitive_policy, self.sensitive_policy) {
            (Some(p), _) => compact_policy_from_repr(p),
            (None, Some(p)) => SensitivePolicy::from_repr(p),
            (None, None) => SensitivePolicy::default(),
        };
        let budget = self.budget.map(Budget::from_repr).unwrap_or_default();
        let operations = if !self.compact_operations.is_empty() {
            self.compact_operations
                .into_iter()
                .map(|(id, digest, account_version)| OperationReceipt {
                    id,
                    digest,
                    account_version,
                })
                .collect()
        } else {
            self.operations
                .into_iter()
                .map(OperationReceipt::from_repr)
                .collect()
        };
        let hardware_policy = if self.hardware_policy_nibbles != 0 {
            unpack_hardware_policy(self.hardware_policy_nibbles)
        } else {
            self.hardware_policy
        };
        AccountState {
            created_at_ms: self.created_at_ms,
            account_id,
            home_user,
            home_cose,
            auth_bindings: self.auth_bindings,
            pending_bindings: self
                .pending_bindings
                .into_iter()
                .map(|b| PendingBinding {
                    principal: b.principal,
                    nonce: b.nonce,
                    expires_at: b.expires_at,
                })
                .collect(),
            account_version: self.account_version,
            security_epoch: self.security_epoch,
            devices,
            recovery_delay_ms: self.recovery_delay_ms.unwrap_or(DEFAULT_RECOVERY_DELAY_MS),
            recovery_enabled: self.recovery_enabled,
            pending_recovery: self.pending_recovery.map(PendingRecovery::from_repr),
            current_root,
            root_slot: self.root_slot.map(RootReservation::from_repr),
            next_root_generation: self.next_root_generation,
            vault_write_state,
            sensitive_policy,
            budget,
            next_execution_sequence: self.next_execution_sequence,
            operations,
            handle_authorizations: map_from_repr(self.handle_authorizations),
            execution_expirations: self.execution_expirations,
            principal_updated_at: self.principal_updated_at,
            completed_recovery: self.completed_recovery.map(|r| RecoveryReceipt {
                request_id: r.request_id,
                new_auth: r.new_auth,
                device_id: r.device_id,
                root_generation: r.root_generation,
                completed_at: r.completed_at,
                derivations: r.derivations,
            }),
            approval_keys: self
                .approval_keys
                .into_iter()
                .map(|(id, key)| (id, approval_key_from_repr(key)))
                .collect(),
            hardware_policy,
            successions: self.successions,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct ApprovalKeyRepr {
    #[cbor(key = 1)]
    pub key_id: Hash,
    #[cbor(key = 2)]
    pub public_key: serde_bytes::ByteBuf,
    #[cbor(key = 3)]
    pub registered_at: u64,
    #[cbor(key = 4)]
    pub registered_by: Hash,
}

fn approval_key_to_repr(key: &ApprovalKey) -> ApprovalKeyRepr {
    ApprovalKeyRepr {
        key_id: key.key_id,
        public_key: key.public_key.clone(),
        registered_at: key.registered_at,
        registered_by: key.registered_by,
    }
}

fn approval_key_from_repr(repr: ApprovalKeyRepr) -> ApprovalKey {
    ApprovalKey {
        key_id: repr.key_id,
        public_key: repr.public_key,
        registered_at: repr.registered_at,
        registered_by: repr.registered_by,
    }
}

impl StableCodec for AccountState {
    type Repr = AccountStateRepr;

    fn to_repr(&self) -> Self::Repr {
        let (hardware_policy_nibbles, hardware_policy) =
            match pack_hardware_policy(&self.hardware_policy) {
                Some(bits) => (bits, Vec::new()),
                None => (0, self.hardware_policy.clone()),
            };
        let vault_state_code = match self.vault_write_state {
            VaultWriteState::Uninitialized => None,
            VaultWriteState::Ready => Some(1),
            VaultWriteState::RekeyRequired => Some(2),
        };
        let budget = (self.budget != Budget::default()).then(|| self.budget.to_repr());
        AccountStateRepr {
            created_at_ms: self.created_at_ms,
            account_id: Some(self.account_id),
            home_user: Some(self.home_user),
            home_cose: Some(self.home_cose),
            auth_bindings: self.auth_bindings.clone(),
            pending_bindings: self
                .pending_bindings
                .iter()
                .map(|b| PendingBindingRepr {
                    principal: b.principal,
                    nonce: b.nonce,
                    expires_at: b.expires_at,
                })
                .collect(),
            account_version: self.account_version,
            security_epoch: self.security_epoch,
            devices: BTreeMap::new(),
            recovery_delay_ms: (self.recovery_delay_ms != DEFAULT_RECOVERY_DELAY_MS)
                .then_some(self.recovery_delay_ms),
            recovery_enabled: self.recovery_enabled,
            pending_recovery: self.pending_recovery.as_ref().map(StableCodec::to_repr),
            current_root: None,
            root_slot: self.root_slot.as_ref().map(StableCodec::to_repr),
            next_root_generation: self.next_root_generation,
            vault_write_state: None,
            sensitive_policy: None,
            budget,
            next_execution_sequence: self.next_execution_sequence,
            operations: Vec::new(),
            handle_authorizations: map_to_repr(&self.handle_authorizations),
            execution_expirations: self.execution_expirations.clone(),
            principal_updated_at: self.principal_updated_at,
            completed_recovery: self
                .completed_recovery
                .as_ref()
                .map(|r| RecoveryReceiptRepr {
                    request_id: r.request_id,
                    new_auth: r.new_auth,
                    device_id: r.device_id,
                    root_generation: r.root_generation,
                    completed_at: r.completed_at,
                    derivations: r.derivations,
                }),
            approval_keys: self
                .approval_keys
                .iter()
                .map(|(id, key)| (*id, approval_key_to_repr(key)))
                .collect(),
            hardware_policy,
            successions: self.successions.clone(),
            compact_devices: self
                .devices
                .iter()
                .map(|(id, device)| (*id, compact_device_to_repr(device)))
                .collect(),
            vault_state_code,
            hardware_policy_nibbles,
            compact_operations: self
                .operations
                .iter()
                .map(|r| (r.id, r.digest, r.account_version))
                .collect(),
            compact_sensitive_policy: compact_policy_to_repr(&self.sensitive_policy),
            compact_root: self.current_root.as_ref().map(compact_root_to_repr),
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        let id = repr.account_id.expect("account_id in standalone record");
        repr.into_account(
            id,
            || panic!("home_user in standalone record"),
            || panic!("home_cose in standalone record"),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct AgentPrincipalRepr {
    #[cbor(key = 1)]
    pub state: PrincipalStateRepr,
    #[cbor(key = 2)]
    pub published_version: u64,
}

impl StableCodec for AgentPrincipal {
    type Repr = AgentPrincipalRepr;

    fn to_repr(&self) -> Self::Repr {
        AgentPrincipalRepr {
            state: self.state.to_repr(),
            published_version: self.published_version,
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        Self {
            state: PrincipalState::from_repr(repr.state),
            published_version: repr.published_version,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct AttestationRepr {
    #[cbor(key = 1)]
    pub device_id: Hash,
    #[cbor(key = 2)]
    pub security_epoch: u64,
    #[cbor(key = 3)]
    pub approved_at: u64,
    #[cbor(key = 4)]
    pub expires_at: u64,
    #[cbor(key = 5)]
    pub origin: String,
    #[cbor(key = 6)]
    pub to_be_signed_digest: Hash,
    #[cbor(key = 7)]
    pub public_key_fingerprint: Hash,
    #[cbor(key = 8)]
    pub signature_digest: Hash,
    #[cbor(key = 9)]
    pub artifact: SignedArtifactRepr,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_to_be_signed_digest: Option<Hash>,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_public_key_fingerprint: Option<Hash>,
    #[cbor(key = 12)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_signature_digest: Option<Hash>,
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
#[allow(clippy::large_enum_variant)]
pub enum ExecutionRecordRepr {
    Attestation(AttestationRepr),
    Derivation {
        #[cbor(key = 1)]
        grant: ExecutionGrantRepr,
        #[cbor(key = 2)]
        result: ExecutionResultRepr,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct AuthorizedExecutionRepr {
    #[cbor(key = 1)]
    pub account_id: AccountId,
    #[cbor(key = 2)]
    pub request_id: OpId,
    #[cbor(key = 3)]
    pub command_digest: Hash,
    #[cbor(key = 4)]
    pub record: ExecutionRecordRepr,
}

impl StableCodec for AuthorizedExecution {
    type Repr = AuthorizedExecutionRepr;

    fn to_repr(&self) -> Self::Repr {
        AuthorizedExecutionRepr {
            account_id: self.account_id,
            request_id: self.request_id,
            command_digest: self.command_digest,
            record: match &self.record {
                ExecutionRecord::Attestation(a) => {
                    ExecutionRecordRepr::Attestation(AttestationRepr {
                        device_id: a.device_id,
                        security_epoch: a.security_epoch,
                        approved_at: a.approved_at,
                        expires_at: a.expires_at,
                        origin: a.origin.clone(),
                        to_be_signed_digest: a.to_be_signed_digest,
                        public_key_fingerprint: a.public_key_fingerprint,
                        signature_digest: a.signature_digest,
                        artifact: a.artifact.to_repr(),
                        pq_to_be_signed_digest: a.pq_to_be_signed_digest,
                        pq_public_key_fingerprint: a.pq_public_key_fingerprint,
                        pq_signature_digest: a.pq_signature_digest,
                    })
                }
                ExecutionRecord::Derivation { grant, result } => ExecutionRecordRepr::Derivation {
                    grant: grant.to_repr(),
                    result: result.to_repr(),
                },
            },
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        Self {
            account_id: repr.account_id,
            request_id: repr.request_id,
            command_digest: repr.command_digest,
            record: match repr.record {
                ExecutionRecordRepr::Attestation(a) => ExecutionRecord::Attestation(Attestation {
                    device_id: a.device_id,
                    security_epoch: a.security_epoch,
                    approved_at: a.approved_at,
                    expires_at: a.expires_at,
                    origin: a.origin,
                    to_be_signed_digest: a.to_be_signed_digest,
                    public_key_fingerprint: a.public_key_fingerprint,
                    signature_digest: a.signature_digest,
                    artifact: SignedArtifact::from_repr(a.artifact),
                    pq_to_be_signed_digest: a.pq_to_be_signed_digest,
                    pq_public_key_fingerprint: a.pq_public_key_fingerprint,
                    pq_signature_digest: a.pq_signature_digest,
                }),
                ExecutionRecordRepr::Derivation { grant, result } => ExecutionRecord::Derivation {
                    grant: ExecutionGrant::from_repr(grant),
                    result: ExecutionResult::from_repr(result),
                },
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct OfflinePqKitRepr {
    #[cbor(key = 1)]
    pub kit_id: serde_bytes::ByteArray<16>,
    #[cbor(key = 2)]
    pub suite: String,
    #[cbor(key = 3)]
    pub rk_pub: serde_bytes::ByteBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct CompactPqCommitmentRepr {
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kem_suite_code: Option<u8>,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kem_suite: Option<String>,
    #[cbor(key = 3)]
    pub kem_digest: Hash,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_suite_code: Option<u8>,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_suite: Option<String>,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_digest: Option<Hash>,
}

fn commitment_to_repr(c: &DevicePqCommitment) -> CompactPqCommitmentRepr {
    let (kem_suite_code, kem_suite) = encode_kem_suite(&c.kem_suite);
    let (sig_suite_code, sig_suite) = encode_sig_suite(c.sig_suite.as_deref());
    CompactPqCommitmentRepr {
        kem_suite_code,
        kem_suite,
        kem_digest: c.kem_digest,
        sig_suite_code,
        sig_suite,
        sig_digest: c.sig_digest,
    }
}

fn commitment_from_repr(repr: CompactPqCommitmentRepr) -> DevicePqCommitment {
    DevicePqCommitment {
        kem_suite: decode_kem_suite(repr.kem_suite_code, repr.kem_suite),
        kem_digest: repr.kem_digest,
        sig_suite: decode_sig_suite(repr.sig_suite_code, repr.sig_suite),
        sig_digest: repr.sig_digest,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct AccountPqStateRepr {
    // 0 = None, 1 = VetKdClassic, 2 = OfflinePqKit
    #[cbor(key = 1)]
    pub recovery_kind: u8,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_kit: Option<OfflinePqKitRepr>,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "is_false")]
    pub pq_lock: bool,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "is_false")]
    pub pq_root_strict: bool,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_since_generation: Option<u64>,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_root_reset_generation: Option<u64>,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_recovery_reset_generation: Option<u64>,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_recovery_committed_digest: Option<Hash>,
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_keys_root: Option<Hash>,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_recovery_digest: Option<Hash>,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commitments: Option<BTreeMap<Hash, CompactPqCommitmentRepr>>,
}

impl StableCodec for AccountPqState {
    type Repr = AccountPqStateRepr;

    fn to_repr(&self) -> Self::Repr {
        let (recovery_kind, offline_kit) = match &self.content_recovery {
            ContentRecoveryMode::None => (0, None),
            ContentRecoveryMode::VetKdClassic => (1, None),
            ContentRecoveryMode::OfflinePqKit {
                kit_id,
                suite,
                rk_pub,
            } => (
                2,
                Some(OfflinePqKitRepr {
                    kit_id: *kit_id,
                    suite: suite.clone(),
                    rk_pub: rk_pub.clone(),
                }),
            ),
        };
        AccountPqStateRepr {
            recovery_kind,
            offline_kit,
            pq_lock: self.pq_lock,
            pq_root_strict: self.pq_root_strict,
            pq_since_generation: self.pq_since_generation,
            content_root_reset_generation: self.content_root_reset_generation,
            post_recovery_reset_generation: self.post_recovery_reset_generation,
            offline_recovery_committed_digest: self.offline_recovery_committed_digest,
            pq_keys_root: self.pq_keys_root,
            offline_recovery_digest: self.offline_recovery_digest,
            commitments: self.commitments.as_ref().map(|map| {
                map.iter()
                    .map(|(id, c)| (*id, commitment_to_repr(c)))
                    .collect()
            }),
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        let content_recovery = match repr.recovery_kind {
            0 => ContentRecoveryMode::None,
            1 => ContentRecoveryMode::VetKdClassic,
            2 => {
                let kit = repr.offline_kit.expect("offline pq kit payload");
                ContentRecoveryMode::OfflinePqKit {
                    kit_id: kit.kit_id,
                    suite: kit.suite,
                    rk_pub: kit.rk_pub,
                }
            }
            other => panic!("unknown content recovery kind {other}"),
        };
        Self {
            content_recovery,
            pq_lock: repr.pq_lock,
            pq_root_strict: repr.pq_root_strict,
            pq_since_generation: repr.pq_since_generation,
            content_root_reset_generation: repr.content_root_reset_generation,
            post_recovery_reset_generation: repr.post_recovery_reset_generation,
            offline_recovery_committed_digest: repr.offline_recovery_committed_digest,
            pq_keys_root: repr.pq_keys_root,
            offline_recovery_digest: repr.offline_recovery_digest,
            commitments: repr.commitments.map(|map| {
                map.into_iter()
                    .map(|(id, c)| (id, commitment_from_repr(c)))
                    .collect()
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Cbor)]
pub struct DevicePqKeyEntryRepr {
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<Hash>,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kem_suite: Option<String>,
    #[cbor(key = 3)]
    pub kem_pub: serde_bytes::ByteBuf,
    #[cbor(key = 4)]
    pub kem_digest: Hash,
    #[cbor(key = 5)]
    pub registered_at: u64,
    #[cbor(key = 6)]
    pub registered_by: Hash,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_suite: Option<String>,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_pub: Option<serde_bytes::ByteBuf>,
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_digest: Option<Hash>,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kem_suite_code: Option<u8>,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_suite_code: Option<u8>,
}

impl DevicePqKeyEntryRepr {
    pub(crate) fn for_store(entry: &DevicePqKeyEntry) -> Self {
        let (kem_suite_code, kem_suite) = encode_kem_suite(&entry.kem_suite);
        let (sig_suite_code, sig_suite) = encode_sig_suite(entry.sig_suite.as_deref());
        DevicePqKeyEntryRepr {
            device_id: None,
            kem_suite,
            kem_pub: entry.kem_pub.clone(),
            kem_digest: entry.kem_digest,
            registered_at: entry.registered_at,
            registered_by: entry.registered_by,
            sig_suite,
            sig_pub: entry.sig_pub.clone(),
            sig_digest: entry.sig_digest,
            kem_suite_code,
            sig_suite_code,
        }
    }

    pub(crate) fn into_entry(self, key_device_id: Hash) -> DevicePqKeyEntry {
        DevicePqKeyEntry {
            device_id: self.device_id.unwrap_or(key_device_id),
            kem_suite: decode_kem_suite(self.kem_suite_code, self.kem_suite),
            kem_pub: self.kem_pub,
            kem_digest: self.kem_digest,
            registered_at: self.registered_at,
            registered_by: self.registered_by,
            sig_suite: decode_sig_suite(self.sig_suite_code, self.sig_suite),
            sig_pub: self.sig_pub,
            sig_digest: self.sig_digest,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use candid::Principal;
    use dmsg_runtime::storage::{compact_bytes, compact_from_bytes};

    fn p(n: u8) -> Principal {
        Principal::from_slice(&[n, 1])
    }

    #[allow(deprecated)]
    fn device(n: u8) -> Device {
        Device {
            input: DeviceInput {
                device_id: Hash::new([n; 32]),
                signing_pub: Hash::new([n.wrapping_add(1); 32]),
                hpke_pub: Hash::new([n.wrapping_add(2); 32]),
                role: ControllerRole::Administrator,
                capabilities: vec![
                    Capability::ContentSign,
                    Capability::VaultUnlock,
                    Capability::RootManage,
                    Capability::FormalApprove,
                    Capability::PaymentOffer,
                ],
            },
            added_at: 1_700_000_000_000 + u64::from(n),
            added_by: (n != 1).then_some(Hash::new([1; 32])),
            revoked_at: (n == 16).then_some(1_700_000_100_000),
            next_sequence: 42,
        }
    }

    fn account(populated: bool) -> AccountState {
        let mut state = AccountState {
            created_at_ms: 1,
            account_id: AccountId([8; 12]),
            home_user: p(5),
            home_cose: p(6),
            auth_bindings: vec![p(1)],
            pending_bindings: vec![],
            account_version: 0,
            security_epoch: 0,
            devices: BTreeMap::from([(Hash::new([1; 32]), device(1))]),
            recovery_delay_ms: DEFAULT_RECOVERY_DELAY_MS,
            recovery_enabled: None,
            pending_recovery: None,
            completed_recovery: None,
            current_root: None,
            root_slot: None,
            next_root_generation: 1,
            vault_write_state: VaultWriteState::Uninitialized,
            sensitive_policy: SensitivePolicy::default(),
            budget: Budget::default(),
            next_execution_sequence: 1,
            operations: vec![],
            handle_authorizations: BTreeMap::new(),
            execution_expirations: BTreeMap::new(),
            principal_updated_at: None,
            approval_keys: BTreeMap::new(),
            hardware_policy: vec![],
            successions: BTreeMap::new(),
        };
        if !populated {
            return state;
        }
        state.auth_bindings = (1..=8).map(p).collect();
        state.pending_bindings = (0..MAX_PENDING_BINDINGS as u8)
            .map(|n| PendingBinding {
                principal: p(n + 20),
                nonce: Hash::new([n + 120; 32]),
                expires_at: 1_700_000_600_000,
            })
            .collect();
        state.devices = (1..=16).map(|n| (Hash::new([n; 32]), device(n))).collect();
        state.account_version = 1_000;
        state.security_epoch = 20;
        state.recovery_delay_ms = DAY;
        state.pending_recovery = Some(PendingRecovery {
            request: RecoveryRequest {
                op_id: Hash::new([33; 32]),
                new_auth: p(9),
                device: device(9).input,
                expires_at: 1_700_086_400_000,
            },
            execute_after: 1_700_086_400_000,
        });
        state.completed_recovery = Some(RecoveryReceipt {
            request_id: Hash::new([44; 32]),
            new_auth: p(9),
            device_id: Hash::new([9; 32]),
            root_generation: Some(7),
            completed_at: None,
            derivations: 0,
        });
        state.current_root = Some(ContentRootRef {
            generation: 7,
            suite: "dmsg-root-v2".into(),
            recovery_enabled: None,
            bundle_digest: Hash::new([36; 32]),
            recipients_digest: Hash::new([38; 32]),
            body_digest: Hash::new([39; 32]),
        });
        state.root_slot = Some(RootReservation {
            op_id: Hash::new([37; 32]),
            expected_generation: 7,
            generation: 8,
            security_epoch: 20,
            expires_at: 1_700_000_900_000,
        });
        state.vault_write_state = VaultWriteState::Ready;
        state.principal_updated_at = Some(1_700_000_200_000);
        state.operations = (0..MAX_OPERATION_RECEIPTS as u8)
            .map(|n| OperationReceipt {
                id: Hash::new([n; 32]),
                digest: Hash::new([n.wrapping_add(1); 32]),
                account_version: u64::from(n),
            })
            .collect();
        state.handle_authorizations = (0..32)
            .map(|n| {
                let op_id = Hash::new([n + 64; 32]);
                (
                    op_id,
                    HandleAuthorization {
                        intent: HandleIntent {
                            handle_canister: p(7),
                            action: HandleAction::Register,
                            account_id: state.account_id,
                            target_account: Some(AccountId([2; 12])),
                            handle: format!("user-{n:02}"),
                            expected_version: u64::from(n),
                            op_id,
                            terms_digest: Hash::new([n + 96; 32]),
                        },
                        expires_at: 1_700_000_060_000,
                    },
                )
            })
            .collect();
        state.execution_expirations = (0..64)
            .map(|n| {
                (
                    Hash::new([n; 32]),
                    (n % 2 == 0).then_some(1_700_086_460_000),
                )
            })
            .collect();
        state
    }

    fn top_keys(bytes: &[u8]) -> Vec<i128> {
        let cbor2::Value::Map(entries) = cbor2::from_slice(bytes).unwrap() else {
            panic!("stable record must be a map")
        };
        entries
            .into_iter()
            .map(|(key, _)| match key {
                cbor2::Value::Integer(value) => value.into(),
                other => panic!("non-integer stable field key: {other:?}"),
            })
            .collect()
    }

    fn assert_public_text_keys<T: serde::Serialize>(value: &T) {
        let cbor2::Value::Map(entries) = cbor2::from_slice(&cbor2::to_vec(value).unwrap()).unwrap()
        else {
            panic!("public record must be a map")
        };
        assert!(
            entries
                .iter()
                .all(|(key, _)| matches!(key, cbor2::Value::Text(_)))
        );
    }

    #[test]
    fn legacy_accounts_keep_recovery_and_explicit_choices_survive_upgrade() {
        let mut state = account(false);
        let legacy = compact_bytes(&state);
        let restored = compact_from_bytes::<AccountState>(&legacy);
        assert_eq!(restored.recovery_enabled, None);
        assert_eq!(restored.snapshot("https://dmsg.test/u/").schema, 4);
        assert_eq!(compact_bytes(&restored), legacy);
        for enabled in [false, true] {
            state.recovery_enabled = Some(enabled);
            let restored = compact_from_bytes::<AccountState>(&compact_bytes(&state));
            assert_eq!(restored.recovery_enabled, Some(enabled));
            assert_eq!(restored.snapshot("https://dmsg.test/u/").schema, 5);
        }
    }

    #[test]
    fn account_state_round_trips_at_sparse_and_bounded_shapes() {
        let sparse = account(false);
        assert_public_text_keys(&sparse.devices.values().next().unwrap().input);
        let sparse_bytes = compact_bytes(&sparse);
        assert_eq!(compact_from_bytes::<AccountState>(&sparse_bytes), sparse);
        // Omitting map/canister defaults inside ACCOUNTS shrinks rows even further
        // (test principals are 2 bytes; real 10-byte IC canister IDs save ~38 bytes).
        let store_sparse = cbor2::to_vec(&AccountStateRepr::for_store(
            &sparse,
            Some(sparse.home_user),
            Some(sparse.home_cose),
        ))
        .unwrap();
        assert!(
            store_sparse.len() + 20 <= sparse_bytes.len(),
            "store_sparse={} sparse_bytes={}",
            store_sparse.len(),
            sparse_bytes.len()
        );
        let restored_sparse = cbor2::from_slice::<AccountStateRepr>(&store_sparse)
            .unwrap()
            .into_account(sparse.account_id, || sparse.home_user, || sparse.home_cose);
        assert_eq!(restored_sparse, sparse);

        // Legacy schema 14..=21 rows using verbose keys 8/13/16/17/18/20/31 still decode identically.
        let legacy_full = |s: &AccountState| -> Vec<u8> {
            cbor2::to_vec(&AccountStateRepr {
                account_id: Some(s.account_id),
                home_user: Some(s.home_user),
                home_cose: Some(s.home_cose),
                auth_bindings: s.auth_bindings.clone(),
                account_version: s.account_version,
                security_epoch: s.security_epoch,
                devices: map_to_repr(&s.devices),
                pending_recovery: s.pending_recovery.as_ref().map(StableCodec::to_repr),
                current_root: s.current_root.as_ref().map(StableCodec::to_repr),
                root_slot: s.root_slot.as_ref().map(StableCodec::to_repr),
                next_root_generation: s.next_root_generation,
                vault_write_state: Some(s.vault_write_state.clone()),
                sensitive_policy: Some(s.sensitive_policy.to_repr()),
                budget: Some(s.budget.to_repr()),
                next_execution_sequence: s.next_execution_sequence,
                operations: s.operations.iter().map(StableCodec::to_repr).collect(),
                handle_authorizations: map_to_repr(&s.handle_authorizations),
                execution_expirations: s.execution_expirations.clone(),
                created_at_ms: s.created_at_ms,
                principal_updated_at: s.principal_updated_at,
                recovery_delay_ms: Some(s.recovery_delay_ms),
                completed_recovery: s.completed_recovery.as_ref().map(|r| RecoveryReceiptRepr {
                    request_id: r.request_id,
                    new_auth: r.new_auth,
                    device_id: r.device_id,
                    root_generation: r.root_generation,
                    completed_at: r.completed_at,
                    derivations: r.derivations,
                }),
                pending_bindings: s
                    .pending_bindings
                    .iter()
                    .map(|b| PendingBindingRepr {
                        principal: b.principal,
                        nonce: b.nonce,
                        expires_at: b.expires_at,
                    })
                    .collect(),
                approval_keys: s
                    .approval_keys
                    .iter()
                    .map(|(id, key)| (*id, approval_key_to_repr(key)))
                    .collect(),
                hardware_policy: s.hardware_policy.clone(),
                successions: s.successions.clone(),
                recovery_enabled: s.recovery_enabled,
                compact_devices: BTreeMap::new(),
                vault_state_code: None,
                hardware_policy_nibbles: 0,
                compact_operations: Vec::new(),
                compact_sensitive_policy: None,
                compact_root: None,
            })
            .unwrap()
        };
        let legacy_sparse = legacy_full(&sparse);
        assert_eq!(compact_from_bytes::<AccountState>(&legacy_sparse), sparse);
        assert!(
            store_sparse.len() * 100 <= legacy_sparse.len() * 65,
            "compact sparse {0} B is not <= 65% of legacy {1} B",
            store_sparse.len(),
            legacy_sparse.len()
        );
        println!(
            "[stable_codec] sparse: legacy={} B, compact_standalone={} B, compact_store={} B (-{}%)",
            legacy_sparse.len(),
            sparse_bytes.len(),
            store_sparse.len(),
            (legacy_sparse.len() - store_sparse.len()) * 100 / legacy_sparse.len()
        );

        let full = account(true);
        let legacy_full_bytes = legacy_full(&full);
        assert_eq!(
            hex(&legacy_full_bytes),
            "2a5002d9b1af78b7abb38e2681dad52d0fc65f28a64df4e003aed28ee87b06d0"
        );
        assert_eq!(compact_from_bytes::<AccountState>(&legacy_full_bytes), full);
        let mut with_recovery_meta = full.clone();
        if let Some(receipt) = &mut with_recovery_meta.completed_recovery {
            receipt.completed_at = Some(1_700_086_500_000);
            receipt.derivations = 3;
        }
        assert_eq!(
            compact_from_bytes::<AccountState>(&compact_bytes(&with_recovery_meta)),
            with_recovery_meta
        );
        let compact = compact_bytes(&full);
        assert!(compact.len() + 1_500 < legacy_full_bytes.len());
        let plain = cbor2::to_vec(&full).unwrap();
        println!(
            "[stable_codec] full(bounded): plain={} B, legacy={} B, compact={} B (-{} B vs legacy)",
            plain.len(),
            legacy_full_bytes.len(),
            compact.len(),
            legacy_full_bytes.len() - compact.len()
        );
        assert_eq!(compact_from_bytes::<AccountState>(&compact), full);
        assert!(
            compact.len() * 100 <= plain.len() * 65,
            "{} !<= 65% of {}",
            compact.len(),
            plain.len()
        );

        // Approval keys and packed hardware policy preserve exact round-trip order.
        let mut keyed = full;
        keyed.approval_keys = (1..=16)
            .map(|n| {
                (
                    Hash::new([n; 32]),
                    ApprovalKey {
                        key_id: Hash::new([n + 50; 32]),
                        public_key: vec![2; 33].into(),
                        registered_at: 1_700_000_300_000,
                        registered_by: Hash::new([1; 32]),
                    },
                )
            })
            .collect();
        keyed.hardware_policy = vec![
            HardwarePurpose::Attestation,
            HardwarePurpose::AccountControl,
            HardwarePurpose::DeviceControl,
            HardwarePurpose::PrincipalControl,
            HardwarePurpose::Payment,
        ];
        let bytes = compact_bytes(&keyed);
        assert_eq!(compact_from_bytes::<AccountState>(&bytes), keyed);
        assert_eq!(
            compact_from_bytes::<AccountState>(&legacy_full(&keyed)),
            keyed
        );
        assert!(top_keys(&bytes).contains(&36));
        assert!(!top_keys(&bytes).contains(&31));
        assert!(
            bytes.len() - compact.len() < 2_550,
            "{}",
            bytes.len() - compact.len()
        );

        // A succession takes key 32.
        let mut handing_over = keyed;
        handing_over.successions = BTreeMap::from([(Hash::new([2; 32]), Hash::new([16; 32]))]);
        let succession = compact_bytes(&handing_over);
        assert_eq!(
            compact_from_bytes::<AccountState>(&succession),
            handing_over
        );
        assert!(top_keys(&succession).contains(&32));
        assert!(succession.len() - bytes.len() < 80);
    }

    fn hex(bytes: &[u8]) -> String {
        let digest = dmsg_protocol::sha256(bytes);
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn monthly_ledger_preserves_counters_and_weights_in_compact_storage() {
        let month = Month {
            usage: ExecutionUsage {
                account_id: AccountId([8; 12]),
                month_utc: 202609,
                month_revision: 11,
                business_revision: 12,
                lease_revision: 13,
                weight_policy_version: 14,
                allowed_units: 200,
                charged_units: 21,
                valid_until_ms: 1_790_000_000_000,
            },
            weights: ExecutionWeights {
                version: 14,
                ed25519: 1,
            },
            entitlement_digest: Hash::new([1; 32]),
        };
        let bytes = compact_bytes(&month);
        assert_eq!(compact_from_bytes::<Month>(&bytes), month);
        assert!(bytes.len() < 128, "monthly ledger: {} bytes", bytes.len());
    }

    #[test]
    #[allow(deprecated)]
    fn config_and_both_execution_records_round_trip() {
        let config = Config {
            schema: crate::store::STABLE_SCHEMA,
            init: UserInit {
                commerce_canister: candid::Principal::from_slice(&[88]),
                membership_canister: candid::Principal::from_slice(&[89]),
                environment: Environment::Production,
                issuer_namespace: "https://dmsg.example/u/".into(),
                home_cose: p(2),
                handle_canister: p(3),
                payment_canister: p(4),
                max_accounts: MAX_HOME_ACCOUNTS,
                daily_new_accounts: 10_000,
                principal_origin: "https://id.dmsg.example".into(),
                directory_canister: p(5),
                governance: p(6),
                admission_key: Some(Hash::new([7; 32])),
            },
            allocator: XidGenerator::new([1, 2, 3, 4, 5]),
            allocator_namespace_digest: Hash::new([6; 32]),
            day: 42,
            created_today: 7,
            master_secret: Some(Hash::new([9; 32])),
            execution_months: vec![ExecutionMonthStats {
                month_utc: 202609,
                accounts: 3,
                attestations: 5,
                charged_units: 8,
            }],
            cert_migration: CertMigration::Migrating {
                cursor: Some(vec![1, 2, 3]),
            },
            store_pq_blobs: false,
        };
        let decoded = compact_from_bytes::<Config>(&compact_bytes(&config));
        assert_eq!(decoded.cert_migration, config.cert_migration);
        assert!(!decoded.store_pq_blobs);
        assert_eq!(decoded.schema, crate::store::STABLE_SCHEMA);
        assert_eq!(decoded.master_secret, config.master_secret);
        assert_eq!(decoded.init, config.init);
        assert_eq!(decoded.execution_months, config.execution_months);

        let state = account(false);
        let derivation = AuthorizedExecution {
            account_id: state.account_id,
            request_id: Hash::new([7; 32]),
            command_digest: Hash::new([11; 32]),
            record: ExecutionRecord::Derivation {
                grant: ExecutionGrant {
                    account_id: state.account_id,
                    home_user: state.home_user,
                    home_cose: state.home_cose,
                    request_id: Hash::new([7; 32]),
                    execution_sequence: 9,
                    security_epoch: 2,
                    device_id: Hash::new([8; 32]),
                    device_sequence: 4,
                    approved_at: 100,
                    expires_at: 200,
                    generation: 3,
                    transport_key: [10; 48].into(),
                    max_cycles: 1_000,
                },
                result: ExecutionResult {
                    request_id: Hash::new([7; 32]),
                    outcome: ExecutionOutcome::Executing,
                    cycles_cost_upper_bound: 1_000,
                    cycles_charged: 600,
                },
            },
        };
        let bytes = compact_bytes(&derivation);
        assert_eq!(
            compact_from_bytes::<AuthorizedExecution>(&bytes),
            derivation
        );
        assert!(bytes.len() * 100 <= cbor2::to_vec(&derivation).unwrap().len() * 65);
        let attestation = AuthorizedExecution {
            record: ExecutionRecord::Attestation(Attestation {
                device_id: Hash::new([8; 32]),
                security_epoch: 2,
                approved_at: 100,
                expires_at: 200,
                origin: "https://example.com".into(),
                to_be_signed_digest: Hash::new([12; 32]),
                public_key_fingerprint: Hash::new([13; 32]),
                signature_digest: Hash::new([14; 32]),
                artifact: SignedArtifact {
                    cose_sign1: vec![16; 256].into(),
                    cose_key: vec![17; 96].into(),
                    pq_cose_key: None,
                },
                pq_to_be_signed_digest: None,
                pq_public_key_fingerprint: None,
                pq_signature_digest: None,
            }),
            ..derivation
        };
        assert_eq!(
            compact_from_bytes::<AuthorizedExecution>(&compact_bytes(&attestation)),
            attestation
        );
    }

    #[test]
    fn bounded_accounts_reduce_real_stable_btree_allocation() {
        use dmsg_runtime::storage::{CompactStored, Stored};
        use ic_stable_structures::{StableBTreeMap, VectorMemory};

        let plain_memory = VectorMemory::default();
        let compact_memory = VectorMemory::default();
        let mut plain =
            StableBTreeMap::<Vec<u8>, Stored<AccountState>, _>::init(plain_memory.clone());
        let mut compact =
            StableBTreeMap::<Vec<u8>, CompactStored<AccountState>, _>::init(compact_memory.clone());

        for n in 0..128_u64 {
            let mut state = account(true);
            let mut raw_id = [0_u8; 12];
            raw_id[4..].copy_from_slice(&n.to_be_bytes());
            state.account_id = AccountId(raw_id);
            let key = state.account_id.to_vec();
            plain.insert(key.clone(), Stored(state.clone()));
            compact.insert(key, CompactStored::new(&state));
        }

        let last_key = {
            let mut key = vec![0_u8; 12];
            key[4..].copy_from_slice(&127_u64.to_be_bytes());
            key
        };
        assert_eq!(
            plain.get(&last_key).unwrap().0.account_id,
            compact.get(&last_key).unwrap().into_inner().account_id
        );

        drop(plain);
        drop(compact);
        let plain_bytes = plain_memory.borrow().len();
        let compact_bytes = compact_memory.borrow().len();
        assert!(
            compact_bytes * 100 <= plain_bytes * 75,
            "compact allocation {compact_bytes} is not at least 25% below {plain_bytes}"
        );
    }

    #[test]
    #[allow(deprecated)]
    fn legacy_payment_canister_and_payment_offer_decode_with_invariant_devices_root() {
        let state = account(false);
        let expected_root = state.snapshot("https://dmsg.example/u/").devices_root;
        assert!(
            state.devices[&Hash::new([1; 32])]
                .input
                .capabilities
                .contains(&Capability::PaymentOffer)
        );
        let decoded: AccountState = compact_from_bytes(&compact_bytes(&state));
        assert_eq!(decoded, state);
        assert_eq!(
            decoded.snapshot("https://dmsg.example/u/").devices_root,
            expected_root
        );
        let init = UserInit {
            commerce_canister: candid::Principal::from_slice(&[88]),
            membership_canister: candid::Principal::from_slice(&[89]),
            environment: Environment::Production,
            issuer_namespace: "https://dmsg.example/u/".into(),
            home_cose: p(2),
            handle_canister: p(3),
            payment_canister: p(4),
            max_accounts: MAX_HOME_ACCOUNTS,
            daily_new_accounts: 10_000,
            principal_origin: "https://id.dmsg.example".into(),
            directory_canister: p(5),
            governance: p(6),
            admission_key: None,
        };
        let encoded_init = candid::encode_one(&init).unwrap();
        let decoded_init: UserInit = candid::decode_one(&encoded_init).unwrap();
        assert_eq!(decoded_init.payment_canister, p(4));
        let compact_init: UserInit = compact_from_bytes(&compact_bytes(&init));
        assert_eq!(compact_init.payment_canister, p(4));
    }
}
