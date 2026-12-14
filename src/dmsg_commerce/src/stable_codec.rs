//! Versioned, integer-keyed local records; public certification bytes stay independent.
//!
//! Schema 8 records were stored as top-level integer-keyed CBOR maps containing nested
//! string-keyed protocol structs. Schema 9 writes a 2-element CBOR array `[9, compact_map]`
//! where every nested record uses integer keys, `u8` enum tags, `user_homes` / catalog
//! references, and externalized versioned product/price snapshots. Reads dispatch on the
//! first CBOR major type (`map` -> legacy v8, `array` -> compact v9) for zero-downtime
//! lazy migration without scanning stable memory on upgrade.
use crate::{
    checkout_model::{Balance, Order, Transfer},
    checkout_store::{self, Asset},
    model::Subject,
    registrations,
    store::{self, Budget, CertMigration, Config},
};
use candid::Principal;
use cbor2::Cbor;
use dmsg_protocol::billing::{beneficiary as dmsg_beneficiary, beneficiary_account};
use dmsg_runtime::{stable_types::AccountRepr, storage::StableCodec};
use dmsg_types::{
    AccountId, Environment, Hash,
    app_store::StoreEnvironment,
    billing::*,
    google_play::{PlayEnvironment, PlayProductKind, PlayState},
    integration::*,
    integration_billing::*,
    membership::*,
    stripe::{StripeEnvironment, StripeInterval, StripeState},
};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, SeqAccess, Visitor},
    ser::SerializeTuple,
};
use serde_bytes::{ByteArray, ByteBuf};
use std::{collections::BTreeMap, fmt, marker::PhantomData};

const SCHEMA_V8: u16 = 8;
const SCHEMA_V9: u16 = 9;
const BAD_SCHEMA: &str = "incompatible commerce stable schema";

pub(crate) fn is_false(v: &bool) -> bool {
    !*v
}

pub(crate) fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

pub(crate) fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

pub(crate) fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

pub(crate) fn is_zero_u128(v: &u128) -> bool {
    *v == 0
}

/// Dual-format stable wrapper: always serializes as compact `[9, V9]`, and decodes both
/// `[9, V9]` and legacy CBOR maps (`L`) directly on the leading CBOR major type.
#[derive(Clone)]
pub enum Versioned<L, C> {
    Legacy(Box<L>),
    Compact(Box<C>),
}

impl<L, C> Versioned<L, C> {
    pub(crate) fn compact(value: C) -> Self {
        Self::Compact(Box::new(value))
    }
}

impl<L: Serialize, C: Serialize> Serialize for Versioned<L, C> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Compact(value) => {
                let mut tup = serializer.serialize_tuple(2)?;
                tup.serialize_element(&SCHEMA_V9)?;
                tup.serialize_element(value)?;
                tup.end()
            }
            Self::Legacy(value) => value.serialize(serializer),
        }
    }
}

impl<'de, L, C> Deserialize<'de> for Versioned<L, C>
where
    L: Deserialize<'de>,
    C: Deserialize<'de>,
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct DualVisitor<L, C>(PhantomData<(L, C)>);

        impl<'de, L, C> Visitor<'de> for DualVisitor<L, C>
        where
            L: Deserialize<'de>,
            C: Deserialize<'de>,
        {
            type Value = Versioned<L, C>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a legacy CBOR map or compact [schema, map] tuple")
            }

            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let schema: u16 = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(0, &self))?;
                assert_eq!(schema, SCHEMA_V9, "{BAD_SCHEMA}");
                let value: C = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(1, &self))?;
                Ok(Versioned::Compact(Box::new(value)))
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some(pair) = map.next_entry()? {
                    entries.push(pair);
                }
                let value = cbor2::Value::Map(entries)
                    .deserialized()
                    .map_err(de::Error::custom)?;
                Ok(Versioned::Legacy(Box::new(value)))
            }
        }

        deserializer.deserialize_any(DualVisitor(PhantomData))
    }
}

// --- Compact enum tag helpers ---

pub(crate) fn env_to_u8(e: &Environment) -> u8 {
    match e {
        Environment::Local => 0,
        Environment::Staging => 1,
        Environment::Production => 2,
    }
}

pub(crate) fn env_from_u8(v: u8) -> Environment {
    match v {
        0 => Environment::Local,
        1 => Environment::Staging,
        2 => Environment::Production,
        _ => panic!("{BAD_SCHEMA}: environment {v}"),
    }
}

pub(crate) fn plan_id_to_u8(p: &PlanId) -> u8 {
    match p {
        PlanId::Free => 0,
        PlanId::Plus => 1,
        PlanId::Pro => 2,
        PlanId::Max => 3,
    }
}

pub(crate) fn plan_id_from_u8(v: u8) -> PlanId {
    match v {
        0 => PlanId::Free,
        1 => PlanId::Plus,
        2 => PlanId::Pro,
        3 => PlanId::Max,
        _ => panic!("{BAD_SCHEMA}: plan_id {v}"),
    }
}

pub(crate) fn eligibility_to_u8(e: &Eligibility) -> u8 {
    match e {
        Eligibility::Eligible => 0,
        Eligibility::Ineligible => 1,
        Eligibility::Unverifiable => 2,
    }
}

pub(crate) fn eligibility_from_u8(v: u8) -> Eligibility {
    match v {
        0 => Eligibility::Eligible,
        1 => Eligibility::Ineligible,
        2 => Eligibility::Unverifiable,
        _ => panic!("{BAD_SCHEMA}: eligibility {v}"),
    }
}

fn source_status_to_u8(s: &SourceStatus) -> u8 {
    match s {
        SourceStatus::Free => 0,
        SourceStatus::Active => 1,
        SourceStatus::Expired => 2,
        SourceStatus::Closing => 3,
        SourceStatus::RepairRequired => 4,
        SourceStatus::Suspended => 5,
        SourceStatus::Unverifiable => 6,
    }
}

fn source_status_from_u8(v: u8) -> SourceStatus {
    match v {
        0 => SourceStatus::Free,
        1 => SourceStatus::Active,
        2 => SourceStatus::Expired,
        3 => SourceStatus::Closing,
        4 => SourceStatus::RepairRequired,
        5 => SourceStatus::Suspended,
        6 => SourceStatus::Unverifiable,
        _ => panic!("{BAD_SCHEMA}: source_status {v}"),
    }
}

pub(crate) fn store_env_to_u8(e: &StoreEnvironment) -> u8 {
    match e {
        StoreEnvironment::Production => 0,
        StoreEnvironment::Sandbox => 1,
    }
}

pub(crate) fn store_env_from_u8(v: u8) -> StoreEnvironment {
    match v {
        0 => StoreEnvironment::Production,
        1 => StoreEnvironment::Sandbox,
        _ => panic!("{BAD_SCHEMA}: store_env {v}"),
    }
}

pub(crate) fn play_env_to_u8(e: &PlayEnvironment) -> u8 {
    match e {
        PlayEnvironment::Production => 0,
        PlayEnvironment::Test => 1,
    }
}

pub(crate) fn play_env_from_u8(v: u8) -> PlayEnvironment {
    match v {
        0 => PlayEnvironment::Production,
        1 => PlayEnvironment::Test,
        _ => panic!("{BAD_SCHEMA}: play_env {v}"),
    }
}

pub(crate) fn stripe_env_to_u8(e: &StripeEnvironment) -> u8 {
    match e {
        StripeEnvironment::Live => 0,
        StripeEnvironment::Test => 1,
    }
}

pub(crate) fn stripe_env_from_u8(v: u8) -> StripeEnvironment {
    match v {
        0 => StripeEnvironment::Live,
        1 => StripeEnvironment::Test,
        _ => panic!("{BAD_SCHEMA}: stripe_env {v}"),
    }
}

pub(crate) fn stripe_interval_to_u8(i: &StripeInterval) -> u8 {
    match i {
        StripeInterval::Year => 0,
        StripeInterval::Month => 1,
    }
}

pub(crate) fn stripe_interval_from_u8(v: u8) -> StripeInterval {
    match v {
        0 => StripeInterval::Year,
        1 => StripeInterval::Month,
        _ => panic!("{BAD_SCHEMA}: stripe_interval {v}"),
    }
}

pub(crate) fn stripe_state_to_u8(s: &StripeState) -> u8 {
    match s {
        StripeState::Active => 0,
        StripeState::PastDue => 1,
        StripeState::Unpaid => 2,
        StripeState::Paused => 3,
        StripeState::Canceled => 4,
        StripeState::Revoked => 5,
    }
}

pub(crate) fn stripe_state_from_u8(v: u8) -> StripeState {
    match v {
        0 => StripeState::Active,
        1 => StripeState::PastDue,
        2 => StripeState::Unpaid,
        3 => StripeState::Paused,
        4 => StripeState::Canceled,
        5 => StripeState::Revoked,
        _ => panic!("{BAD_SCHEMA}: stripe_state {v}"),
    }
}

pub(crate) fn play_state_to_u8(s: &PlayState) -> u8 {
    match s {
        PlayState::Pending => 0,
        PlayState::Active => 1,
        PlayState::Grace => 2,
        PlayState::Canceled => 3,
        PlayState::Paused => 4,
        PlayState::OnHold => 5,
        PlayState::Expired => 6,
        PlayState::PendingCanceled => 7,
        PlayState::Refunded => 8,
    }
}

pub(crate) fn play_state_from_u8(v: u8) -> PlayState {
    match v {
        0 => PlayState::Pending,
        1 => PlayState::Active,
        2 => PlayState::Grace,
        3 => PlayState::Canceled,
        4 => PlayState::Paused,
        5 => PlayState::OnHold,
        6 => PlayState::Expired,
        7 => PlayState::PendingCanceled,
        8 => PlayState::Refunded,
        _ => panic!("{BAD_SCHEMA}: play_state {v}"),
    }
}

fn checkout_status_to_u8(s: &CheckoutStatus) -> u8 {
    match s {
        CheckoutStatus::Reserving => 0,
        CheckoutStatus::AwaitingFunding => 1,
        CheckoutStatus::Applying => 2,
        CheckoutStatus::Applied => 3,
        CheckoutStatus::RefundCommitted => 4,
        CheckoutStatus::Rejected => 5,
    }
}

fn checkout_status_from_u8(v: u8) -> CheckoutStatus {
    match v {
        0 => CheckoutStatus::Reserving,
        1 => CheckoutStatus::AwaitingFunding,
        2 => CheckoutStatus::Applying,
        3 => CheckoutStatus::Applied,
        4 => CheckoutStatus::RefundCommitted,
        5 => CheckoutStatus::Rejected,
        _ => panic!("{BAD_SCHEMA}: checkout_status {v}"),
    }
}

fn transfer_status_to_u8(s: &CashTransferStatus) -> u8 {
    match s {
        CashTransferStatus::Pending => 0,
        CashTransferStatus::InFlight => 1,
        CashTransferStatus::Unknown => 2,
        CashTransferStatus::Rejected => 3,
        CashTransferStatus::Succeeded => 4,
        CashTransferStatus::Superseded => 5,
    }
}

fn transfer_status_from_u8(v: u8) -> CashTransferStatus {
    match v {
        0 => CashTransferStatus::Pending,
        1 => CashTransferStatus::InFlight,
        2 => CashTransferStatus::Unknown,
        3 => CashTransferStatus::Rejected,
        4 => CashTransferStatus::Succeeded,
        5 => CashTransferStatus::Superseded,
        _ => panic!("{BAD_SCHEMA}: transfer_status {v}"),
    }
}

fn method_to_u8(m: &SettlementMethod) -> u8 {
    match m {
        SettlementMethod::Cash => 0,
        SettlementMethod::Panda => 1,
    }
}

fn method_from_u8(v: u8) -> SettlementMethod {
    match v {
        0 => SettlementMethod::Cash,
        1 => SettlementMethod::Panda,
        _ => panic!("{BAD_SCHEMA}: method {v}"),
    }
}

fn purpose_to_u8(p: &ApprovalPurpose) -> u8 {
    match p {
        ApprovalPurpose::CashCheckout => 0,
        ApprovalPurpose::PandaSubscription => 1,
        ApprovalPurpose::WalletCreate => 2,
        ApprovalPurpose::WalletProposal => 3,
        ApprovalPurpose::WalletJoin => 4,
    }
}

fn purpose_from_u8(v: u8) -> ApprovalPurpose {
    match v {
        0 => ApprovalPurpose::CashCheckout,
        1 => ApprovalPurpose::PandaSubscription,
        2 => ApprovalPurpose::WalletCreate,
        3 => ApprovalPurpose::WalletProposal,
        4 => ApprovalPurpose::WalletJoin,
        _ => panic!("{BAD_SCHEMA}: purpose {v}"),
    }
}

fn rejection_to_u8(r: &ProductRejection) -> u8 {
    match r {
        ProductRejection::RevisionConflict => 0,
        ProductRejection::Unauthorized => 1,
        ProductRejection::Expired => 2,
        ProductRejection::IntervalReserved => 3,
        ProductRejection::OfferMismatch => 4,
    }
}

fn rejection_from_u8(v: u8) -> ProductRejection {
    match v {
        0 => ProductRejection::RevisionConflict,
        1 => ProductRejection::Unauthorized,
        2 => ProductRejection::Expired,
        3 => ProductRejection::IntervalReserved,
        4 => ProductRejection::OfferMismatch,
        _ => panic!("{BAD_SCHEMA}: rejection {v}"),
    }
}

/// Compact encoding for [`PlayProductKind`], reused by `google_play.rs`.
#[derive(Clone, Cbor)]
pub(crate) struct CompactPlayKind {
    /// `0` = Plan, `1` = Storage.
    #[cbor(key = 1)]
    pub tag: u8,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<u8>,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<Hash>,
    #[cbor(key = 4)]
    pub option_id: String,
}

impl CompactPlayKind {
    pub(crate) fn encode(kind: &PlayProductKind) -> Self {
        match kind {
            PlayProductKind::Plan { plan, base_plan_id } => Self {
                tag: 0,
                plan: Some(plan_id_to_u8(plan)),
                product: None,
                option_id: base_plan_id.clone(),
            },
            PlayProductKind::Storage {
                product,
                purchase_option_id,
            } => Self {
                tag: 1,
                plan: None,
                product: Some(*product),
                option_id: purchase_option_id.clone(),
            },
        }
    }

    pub(crate) fn decode(self) -> PlayProductKind {
        match self.tag {
            0 => PlayProductKind::Plan {
                plan: plan_id_from_u8(self.plan.expect("play plan id")),
                base_plan_id: self.option_id,
            },
            1 => PlayProductKind::Storage {
                product: self.product.expect("play storage product"),
                purchase_option_id: self.option_id,
            },
            tag => panic!("{BAD_SCHEMA}: play kind {tag}"),
        }
    }
}

/// Compact beneficiary: encodes registered dMsg subjects as `(home_idx, account_id[12])`
/// (16 bytes vs ~125 bytes), with full inline fallback for external products or uninitialized tests.
#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum CompactBeneficiary {
    Dmsg(u8, ByteArray<12>),
    Full(String, Principal, String, ByteBuf),
}

impl CompactBeneficiary {
    pub(crate) fn encode(b: &Beneficiary) -> Self {
        if let Ok(account) = beneficiary_account(b)
            && let Some(idx) = store::try_user_home_index(b.authority_canister)
        {
            return Self::Dmsg(idx, ByteArray::new(account.0));
        }
        Self::Full(
            b.product_id.clone(),
            b.authority_canister,
            b.subject_schema.clone(),
            b.subject_bytes.clone(),
        )
    }

    pub(crate) fn decode(self) -> Beneficiary {
        match self {
            Self::Dmsg(idx, account) => {
                let home = store::try_user_home(idx).expect("registered user home index");
                dmsg_beneficiary(home, &AccountId(account.into_array()))
            }
            Self::Full(product_id, authority_canister, subject_schema, subject_bytes) => {
                Beneficiary {
                    product_id,
                    authority_canister,
                    subject_schema,
                    subject_bytes,
                }
            }
        }
    }
}

// --- Plan & Subject (v8 + v9) ---

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum CompactPlanVersion {
    /// Reference into `CATALOG_CACHE`: `(catalog_version, plan_id)`.
    Ref(u64, u8),
    /// Exact inline tuple fallback when the catalog is unavailable or synthetic.
    Inline(u8, u64, u64, u64, u64, u64, u64, u64, u64),
}

impl CompactPlanVersion {
    fn encode(p: &PlanVersion) -> Self {
        if store::try_catalog_plan(p.catalog_version, &p.plan_id).as_ref() == Some(p) {
            return Self::Ref(p.catalog_version, plan_id_to_u8(&p.plan_id));
        }
        Self::Inline(
            plan_id_to_u8(&p.plan_id),
            p.catalog_version,
            p.price_cents,
            p.limits.storage_bytes,
            p.limits.active_channels,
            p.limits.monthly_execution_units,
            p.weights.version,
            p.weights.ed25519,
            p.terms_version,
        )
    }

    fn decode(self) -> PlanVersion {
        match self {
            Self::Ref(ver, plan) => {
                store::try_catalog_plan(ver, &plan_id_from_u8(plan)).expect("cached catalog plan")
            }
            Self::Inline(
                plan,
                catalog_version,
                price_cents,
                storage_bytes,
                active_channels,
                monthly_execution_units,
                weight_version,
                ed25519,
                terms_version,
            ) => PlanVersion {
                plan_id: plan_id_from_u8(plan),
                catalog_version,
                price_cents,
                limits: ResourceLimits {
                    storage_bytes,
                    active_channels,
                    monthly_execution_units,
                },
                weights: ExecutionWeights {
                    version: weight_version,
                    ed25519,
                },
                terms_version,
            },
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactContractSource {
    /// `0`=Cash, `1`=Sns, `2`=AppStore, `3`=GooglePlay, `4`=Promo, `5`=Compensation.
    #[cbor(key = 1)]
    tag: u8,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<Hash>,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token_hash: Option<Hash>,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    env: Option<u8>,
}

impl CompactContractSource {
    fn encode(s: &ContractSource) -> Self {
        match s {
            ContractSource::Cash { order_id } => Self {
                tag: 0,
                id: Some(*order_id),
                token_hash: None,
                env: None,
            },
            ContractSource::Sns { claim_id } => Self {
                tag: 1,
                id: Some(*claim_id),
                token_hash: None,
                env: None,
            },
            ContractSource::AppStore {
                transaction_id,
                environment,
            } => Self {
                tag: 2,
                id: Some(*transaction_id),
                token_hash: None,
                env: environment.as_ref().map(store_env_to_u8),
            },
            ContractSource::GooglePlay {
                transaction_id,
                token_hash,
                environment,
            } => Self {
                tag: 3,
                id: Some(*transaction_id),
                token_hash: Some(*token_hash),
                env: Some(play_env_to_u8(environment)),
            },
            ContractSource::Promo { grant_id } => Self {
                tag: 4,
                id: Some(*grant_id),
                token_hash: None,
                env: None,
            },
            ContractSource::Compensation => Self {
                tag: 5,
                id: None,
                token_hash: None,
                env: None,
            },
            ContractSource::Stripe {
                transaction_id,
                subscription_hash,
                environment,
            } => Self {
                tag: 6,
                id: Some(*transaction_id),
                token_hash: Some(*subscription_hash),
                env: Some(stripe_env_to_u8(environment)),
            },
        }
    }

    fn decode(self) -> ContractSource {
        match self.tag {
            0 => ContractSource::Cash {
                order_id: self.id.expect("cash order_id"),
            },
            1 => ContractSource::Sns {
                claim_id: self.id.expect("sns claim_id"),
            },
            2 => ContractSource::AppStore {
                transaction_id: self.id.expect("apple transaction_id"),
                environment: self.env.map(store_env_from_u8),
            },
            3 => ContractSource::GooglePlay {
                transaction_id: self.id.expect("play transaction_id"),
                token_hash: self.token_hash.expect("play token_hash"),
                environment: play_env_from_u8(self.env.expect("play env")),
            },
            4 => ContractSource::Promo {
                grant_id: self.id.expect("promo grant_id"),
            },
            5 => ContractSource::Compensation,
            6 => ContractSource::Stripe {
                transaction_id: self.id.expect("stripe transaction_id"),
                subscription_hash: self.token_hash.expect("stripe subscription_hash"),
                environment: stripe_env_from_u8(self.env.expect("stripe env")),
            },
            tag => panic!("{BAD_SCHEMA}: contract source {tag}"),
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactContract {
    #[cbor(key = 1)]
    contract_id: Hash,
    #[cbor(key = 2)]
    plan: CompactPlanVersion,
    #[cbor(key = 3)]
    source: CompactContractSource,
    #[cbor(key = 4)]
    starts_at_ms: u64,
    #[cbor(key = 5)]
    expires_at_ms: u64,
    /// Omitted when equal to `starts_at_ms`.
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    term_starts_at_ms: Option<u64>,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    terminated_at_ms: Option<u64>,
    /// Omitted when `Eligibility::Eligible` (`0`).
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    eligibility: u8,
    /// Omitted when equal to `starts_at_ms`.
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_at_ms: Option<u64>,
    /// Omitted when equal to `expires_at_ms`.
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    qualified_until_ms: Option<u64>,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    resource_pauses: Vec<(u64, Option<u64>)>,
}

impl CompactContract {
    fn encode(c: &MembershipContract) -> Self {
        Self {
            contract_id: c.contract_id,
            plan: CompactPlanVersion::encode(&c.plan),
            source: CompactContractSource::encode(&c.source),
            starts_at_ms: c.starts_at_ms,
            expires_at_ms: c.expires_at_ms,
            term_starts_at_ms: (c.term_starts_at_ms != c.starts_at_ms)
                .then_some(c.term_starts_at_ms),
            terminated_at_ms: c.terminated_at_ms,
            eligibility: eligibility_to_u8(&c.eligibility),
            observed_at_ms: (c.observed_at_ms != c.starts_at_ms).then_some(c.observed_at_ms),
            qualified_until_ms: (c.qualified_until_ms != c.expires_at_ms)
                .then_some(c.qualified_until_ms),
            resource_pauses: c.resource_pauses.clone(),
        }
    }

    fn decode(self) -> MembershipContract {
        MembershipContract {
            term_starts_at_ms: self.term_starts_at_ms.unwrap_or(self.starts_at_ms),
            resource_pauses: self.resource_pauses,
            contract_id: self.contract_id,
            plan: self.plan.decode(),
            source: self.source.decode(),
            starts_at_ms: self.starts_at_ms,
            expires_at_ms: self.expires_at_ms,
            terminated_at_ms: self.terminated_at_ms,
            eligibility: eligibility_from_u8(self.eligibility),
            observed_at_ms: self.observed_at_ms.unwrap_or(self.starts_at_ms),
            qualified_until_ms: self.qualified_until_ms.unwrap_or(self.expires_at_ms),
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactAddon {
    #[cbor(key = 1)]
    contract_id: Hash,
    /// Omitted when equal to `contract_id`.
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    order_id: Option<Hash>,
    #[cbor(key = 3)]
    storage_bytes: u64,
    #[cbor(key = 4)]
    starts_at_ms: u64,
    #[cbor(key = 5)]
    expires_at_ms: u64,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    last_issued_until_ms: u64,
}

impl CompactAddon {
    fn encode(a: &StorageAddon) -> Self {
        Self {
            contract_id: a.contract_id,
            order_id: (a.order_id != a.contract_id).then_some(a.order_id),
            storage_bytes: a.storage_bytes,
            starts_at_ms: a.starts_at_ms,
            expires_at_ms: a.expires_at_ms,
            last_issued_until_ms: a.last_issued_until_ms,
        }
    }

    fn decode(self) -> StorageAddon {
        StorageAddon {
            contract_id: self.contract_id,
            order_id: self.order_id.unwrap_or(self.contract_id),
            storage_bytes: self.storage_bytes,
            starts_at_ms: self.starts_at_ms,
            expires_at_ms: self.expires_at_ms,
            last_issued_until_ms: self.last_issued_until_ms,
        }
    }
}

fn default_limits(plan: &PlanVersion, addons: &[StorageAddon]) -> ResourceLimits {
    let mut storage_bytes = plan.limits.storage_bytes;
    for addon in addons {
        storage_bytes = storage_bytes.saturating_add(addon.storage_bytes);
    }
    ResourceLimits {
        storage_bytes,
        active_channels: plan.limits.active_channels,
        monthly_execution_units: plan.limits.monthly_execution_units,
    }
}

fn default_sources(active: Option<Hash>, addons: &[StorageAddon]) -> Vec<Hash> {
    let mut ids = Vec::with_capacity(usize::from(active.is_some()) + addons.len());
    if let Some(id) = active {
        ids.push(id);
    }
    ids.extend(addons.iter().map(|a| a.contract_id));
    ids
}

#[derive(Clone, Cbor)]
struct CompactEntitlementView {
    /// Omitted when `1`.
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schema: Option<u16>,
    /// Omitted on wasm32 when equal to `ic_cdk::api::canister_self()`.
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    home_commerce: Option<Principal>,
    /// Omitted when equal to `Subject.beneficiary`.
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    beneficiary: Option<CompactBeneficiary>,
    /// Omitted when equal to `Subject.business_revision`.
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    business_revision: Option<u64>,
    /// Omitted when equal to `Subject.lease_revision`.
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lease_revision: Option<u64>,
    /// Index into `Subject.contracts` when present there.
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_contract_idx: Option<u8>,
    /// Fallback hash when `active_contract_id` is absent from `Subject.contracts`.
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_contract_id: Option<Hash>,
    #[cbor(key = 8)]
    plan_snapshot: CompactPlanVersion,
    /// Omitted when equal to `Subject.addons`.
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    addons_override: Option<Vec<CompactAddon>>,
    /// Omitted when equal to `plan_snapshot.limits + sum(addons.storage_bytes)`.
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effective_limits: Option<(u64, u64, u64)>,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_limit_change_at_ms: Option<u64>,
    /// Omitted when equal to `[active_contract_id?] ++ addons.contract_id`.
    #[cbor(key = 12)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lease_sources: Option<Vec<Hash>>,
    #[cbor(key = 13)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    source_status: u8,
    #[cbor(key = 14)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    eligibility_status: u8,
    /// Omitted when equal to the active contract's `observed_at_ms` (or `issued_at_ms` when Free).
    #[cbor(key = 15)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_at_ms: Option<u64>,
    #[cbor(key = 16)]
    issued_at_ms: u64,
    #[cbor(key = 17)]
    valid_until_ms: u64,
    #[cbor(key = 18)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effective_stop_at_ms: Option<u64>,
    #[cbor(key = 19)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repair_deadline_ms: Option<u64>,
    #[cbor(key = 20)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service_terminated_at_ms: Option<u64>,
}

impl CompactEntitlementView {
    fn encode(v: &EntitlementView, s: &Subject) -> Self {
        #[cfg(target_arch = "wasm32")]
        let home_commerce =
            (v.home_commerce != ic_cdk::api::canister_self()).then_some(v.home_commerce);
        #[cfg(not(target_arch = "wasm32"))]
        let home_commerce = Some(v.home_commerce);

        let (active_contract_idx, active_contract_id, default_obs) = match v.active_contract_id {
            Some(id) => match s.contracts.iter().position(|c| c.contract_id == id) {
                Some(idx) if u8::try_from(idx).is_ok() => {
                    (Some(idx as u8), None, s.contracts[idx].observed_at_ms)
                }
                _ => (None, Some(id), v.issued_at_ms),
            },
            None => (None, None, v.issued_at_ms),
        };
        let addons_override =
            (v.addons != s.addons).then(|| v.addons.iter().map(CompactAddon::encode).collect());
        let expected_limits = default_limits(&v.plan_snapshot, &v.addons);
        let effective_limits = (v.effective_limits != expected_limits).then_some((
            v.effective_limits.storage_bytes,
            v.effective_limits.active_channels,
            v.effective_limits.monthly_execution_units,
        ));
        let expected_sources = default_sources(v.active_contract_id, &v.addons);
        let lease_sources = (v.lease_source_contract_ids != expected_sources)
            .then(|| v.lease_source_contract_ids.clone());
        Self {
            schema: (v.schema != 1).then_some(v.schema),
            home_commerce,
            beneficiary: (v.beneficiary != s.beneficiary)
                .then(|| CompactBeneficiary::encode(&v.beneficiary)),
            business_revision: (v.business_revision != s.business_revision)
                .then_some(v.business_revision),
            lease_revision: (v.lease_revision != s.lease_revision).then_some(v.lease_revision),
            active_contract_idx,
            active_contract_id,
            plan_snapshot: CompactPlanVersion::encode(&v.plan_snapshot),
            addons_override,
            effective_limits,
            next_limit_change_at_ms: v.next_limit_change_at_ms,
            lease_sources,
            source_status: source_status_to_u8(&v.source_status),
            eligibility_status: eligibility_to_u8(&v.eligibility_status),
            observed_at_ms: (v.observed_at_ms != default_obs).then_some(v.observed_at_ms),
            issued_at_ms: v.issued_at_ms,
            valid_until_ms: v.valid_until_ms,
            effective_stop_at_ms: v.effective_stop_at_ms,
            repair_deadline_ms: v.repair_deadline_ms,
            service_terminated_at_ms: v.service_terminated_at_ms,
        }
    }

    fn decode(
        self,
        subject_beneficiary: &Beneficiary,
        subject_business_rev: u64,
        subject_lease_rev: u64,
        contracts: &[MembershipContract],
        subject_addons: &[StorageAddon],
    ) -> EntitlementView {
        #[cfg(target_arch = "wasm32")]
        let home_commerce = self
            .home_commerce
            .unwrap_or_else(ic_cdk::api::canister_self);
        #[cfg(not(target_arch = "wasm32"))]
        let home_commerce = self.home_commerce.expect("home_commerce on host");

        let (active_contract_id, default_obs) =
            match (self.active_contract_idx, self.active_contract_id) {
                (Some(idx), _) => {
                    let c = &contracts[usize::from(idx)];
                    (Some(c.contract_id), c.observed_at_ms)
                }
                (None, id) => (id, self.issued_at_ms),
            };
        let plan_snapshot = self.plan_snapshot.decode();
        let addons = match self.addons_override {
            Some(list) => list.into_iter().map(CompactAddon::decode).collect(),
            None => subject_addons.to_vec(),
        };
        let effective_limits = match self.effective_limits {
            Some((storage_bytes, active_channels, monthly_execution_units)) => ResourceLimits {
                storage_bytes,
                active_channels,
                monthly_execution_units,
            },
            None => default_limits(&plan_snapshot, &addons),
        };
        let lease_source_contract_ids = self
            .lease_sources
            .unwrap_or_else(|| default_sources(active_contract_id, &addons));
        EntitlementView {
            schema: self.schema.unwrap_or(1),
            home_commerce,
            beneficiary: self
                .beneficiary
                .map_or_else(|| subject_beneficiary.clone(), CompactBeneficiary::decode),
            business_revision: self.business_revision.unwrap_or(subject_business_rev),
            lease_revision: self.lease_revision.unwrap_or(subject_lease_rev),
            active_contract_id,
            plan_snapshot,
            addons,
            effective_limits,
            next_limit_change_at_ms: self.next_limit_change_at_ms,
            lease_source_contract_ids,
            source_status: source_status_from_u8(self.source_status),
            eligibility_status: eligibility_from_u8(self.eligibility_status),
            observed_at_ms: self.observed_at_ms.unwrap_or(default_obs),
            issued_at_ms: self.issued_at_ms,
            valid_until_ms: self.valid_until_ms,
            effective_stop_at_ms: self.effective_stop_at_ms,
            repair_deadline_ms: self.repair_deadline_ms,
            service_terminated_at_ms: self.service_terminated_at_ms,
        }
    }
}

#[derive(Clone, Cbor)]
pub struct SubjectReprV8 {
    #[cbor(key = 0)]
    pub schema: u16,
    #[cbor(key = 1)]
    pub beneficiary: Beneficiary,
    #[cbor(key = 2)]
    pub created_at_ms: Option<u64>,
    #[cbor(key = 3)]
    pub business_revision: u64,
    #[cbor(key = 4)]
    pub lease_revision: u64,
    #[cbor(key = 5)]
    pub contracts: Vec<MembershipContract>,
    #[cbor(key = 6)]
    pub addons: Vec<StorageAddon>,
    #[cbor(key = 9)]
    pub view: Option<EntitlementView>,
    #[cbor(key = 10)]
    pub last_service_end_ms: Option<u64>,
    #[cbor(key = 12)]
    pub retry_after_ms: u64,
    #[cbor(key = 13)]
    #[serde(default)]
    pub last_sandbox_service_end_ms: Option<u64>,
    #[cbor(key = 14)]
    #[serde(default)]
    pub store_qualifications: Option<BTreeMap<Hash, (u64, u64)>>,
    #[cbor(key = 15)]
    #[serde(default)]
    pub last_grant_end_ms: Option<u64>,
    #[cbor(key = 16)]
    #[serde(default)]
    pub attribution_grant_id: Option<Hash>,
}

#[derive(Clone, Cbor)]
pub struct SubjectReprV9 {
    #[cbor(key = 1)]
    beneficiary: CompactBeneficiary,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_at_ms: Option<u64>,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    business_revision: u64,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    lease_revision: u64,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    contracts: Vec<CompactContract>,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    addons: Vec<CompactAddon>,
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    view: Option<CompactEntitlementView>,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_service_end_ms: Option<u64>,
    #[cbor(key = 12)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    retry_after_ms: u64,
    #[cbor(key = 13)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_sandbox_service_end_ms: Option<u64>,
    #[cbor(key = 14)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    store_qualifications: Option<BTreeMap<Hash, (u64, u64)>>,
    #[cbor(key = 15)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_grant_end_ms: Option<u64>,
    #[cbor(key = 16)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attribution_grant_id: Option<Hash>,
}

impl StableCodec for Subject {
    type Repr = Versioned<SubjectReprV8, SubjectReprV9>;

    fn to_repr(&self) -> Self::Repr {
        let store_qualifications = self
            .store_qualifications
            .as_ref()
            .filter(|m| !m.is_empty())
            .cloned();
        Versioned::compact(SubjectReprV9 {
            beneficiary: CompactBeneficiary::encode(&self.beneficiary),
            created_at_ms: self.created_at_ms,
            business_revision: self.business_revision,
            lease_revision: self.lease_revision,
            contracts: self.contracts.iter().map(CompactContract::encode).collect(),
            addons: self.addons.iter().map(CompactAddon::encode).collect(),
            view: self
                .view
                .as_ref()
                .map(|v| CompactEntitlementView::encode(v, self)),
            last_service_end_ms: self.last_service_end_ms,
            retry_after_ms: self.retry_after_ms,
            last_sandbox_service_end_ms: self.last_sandbox_service_end_ms,
            store_qualifications,
            last_grant_end_ms: self.last_grant_end_ms,
            attribution_grant_id: self.attribution_grant_id,
        })
    }

    fn from_repr(repr: Self::Repr) -> Self {
        match repr {
            Versioned::Legacy(r) => {
                assert_eq!(r.schema, SCHEMA_V8, "{BAD_SCHEMA}");
                Self {
                    beneficiary: r.beneficiary,
                    created_at_ms: r.created_at_ms,
                    business_revision: r.business_revision,
                    lease_revision: r.lease_revision,
                    contracts: r.contracts,
                    addons: r.addons,
                    view: r.view,
                    last_service_end_ms: r.last_service_end_ms,
                    retry_after_ms: r.retry_after_ms,
                    last_sandbox_service_end_ms: r.last_sandbox_service_end_ms,
                    store_qualifications: r.store_qualifications,
                    last_grant_end_ms: r.last_grant_end_ms,
                    attribution_grant_id: r.attribution_grant_id,
                }
            }
            Versioned::Compact(r) => {
                let beneficiary = r.beneficiary.decode();
                let contracts: Vec<MembershipContract> = r
                    .contracts
                    .into_iter()
                    .map(CompactContract::decode)
                    .collect();
                let addons: Vec<StorageAddon> =
                    r.addons.into_iter().map(CompactAddon::decode).collect();
                let view = r.view.map(|v| {
                    v.decode(
                        &beneficiary,
                        r.business_revision,
                        r.lease_revision,
                        &contracts,
                        &addons,
                    )
                });
                Self {
                    beneficiary,
                    created_at_ms: r.created_at_ms,
                    business_revision: r.business_revision,
                    lease_revision: r.lease_revision,
                    contracts,
                    addons,
                    view,
                    last_service_end_ms: r.last_service_end_ms,
                    retry_after_ms: r.retry_after_ms,
                    last_sandbox_service_end_ms: r.last_sandbox_service_end_ms,
                    store_qualifications: r.store_qualifications,
                    last_grant_end_ms: r.last_grant_end_ms,
                    attribution_grant_id: r.attribution_grant_id,
                }
            }
        }
    }
}

// --- Config & Asset (top-level integer-keyed map, accepts schema 8 and 9) ---

#[derive(Clone, Cbor)]
pub struct ConfigRepr {
    #[cbor(key = 0)]
    pub schema: u16,
    #[cbor(key = 1)]
    pub environment: Environment,
    #[cbor(key = 2)]
    pub governance: Principal,
    #[cbor(key = 3)]
    pub membership_canister: Principal,
    #[cbor(key = 4)]
    pub user_homes: Vec<Principal>,
    #[cbor(key = 5)]
    pub limits: CommerceLimits,
    #[cbor(key = 6)]
    pub paused: bool,
    #[cbor(key = 7)]
    pub day: u64,
    #[cbor(key = 8)]
    pub orders: u32,
    #[cbor(key = 9)]
    pub minute: u64,
    #[cbor(key = 10)]
    pub reads: Budget,
    #[cbor(key = 11)]
    pub refreshes: Budget,
    #[cbor(key = 12)]
    pub authorizations: Budget,
    #[cbor(key = 13)]
    #[serde(default)]
    pub cert_migration: CertMigration,
}

impl StableCodec for Config {
    type Repr = ConfigRepr;

    fn to_repr(&self) -> Self::Repr {
        ConfigRepr {
            schema: SCHEMA_V9,
            environment: self.environment.clone(),
            governance: self.governance,
            membership_canister: self.membership_canister,
            user_homes: self.user_homes.clone(),
            limits: self.limits.clone(),
            paused: self.paused,
            day: self.day,
            orders: self.orders,
            minute: self.minute,
            reads: self.reads.totals(),
            refreshes: self.refreshes.totals(),
            authorizations: self.authorizations.totals(),
            cert_migration: self.cert_migration.clone(),
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        assert!(
            repr.schema == SCHEMA_V8 || repr.schema == SCHEMA_V9,
            "{BAD_SCHEMA}"
        );
        Self {
            environment: repr.environment,
            governance: repr.governance,
            membership_canister: repr.membership_canister,
            user_homes: repr.user_homes,
            limits: repr.limits,
            paused: repr.paused,
            day: repr.day,
            orders: repr.orders,
            minute: repr.minute,
            reads: repr.reads,
            refreshes: repr.refreshes,
            authorizations: repr.authorizations,
            cert_migration: repr.cert_migration,
        }
    }
}

#[derive(Clone, Cbor)]
pub struct AssetRepr {
    #[cbor(key = 0)]
    pub schema: u16,
    #[cbor(key = 1)]
    pub policy: SettlementAsset,
    #[cbor(key = 2)]
    pub verified: bool,
    #[cbor(key = 3)]
    pub fee: u128,
}

impl StableCodec for Asset {
    type Repr = AssetRepr;

    fn to_repr(&self) -> Self::Repr {
        AssetRepr {
            schema: SCHEMA_V9,
            policy: self.policy.clone(),
            verified: self.verified,
            fee: self.fee,
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        assert!(
            repr.schema == SCHEMA_V8 || repr.schema == SCHEMA_V9,
            "{BAD_SCHEMA}"
        );
        Self {
            policy: repr.policy,
            verified: repr.verified,
            fee: repr.fee,
        }
    }
}

// --- Order & Transfer (v8 + v9) ---

#[derive(Clone, Cbor)]
struct CompactBillingOffer {
    /// Omitted when `2`.
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<u16>,
    /// Omitted when equal to `product.environment`.
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    environment: Option<u8>,
    #[cbor(key = 3)]
    app_id: String,
    /// Omitted when equal to `product.product_id`.
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    product_id: Option<String>,
    #[cbor(key = 5)]
    offer_id: Hash,
    #[cbor(key = 6)]
    beneficiary: CompactBeneficiary,
    /// Omitted when equal to `product.quote_authority`.
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quote_authority: Option<Principal>,
    /// Omitted when equal to `product.adapter`.
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adapter: Option<Principal>,
    #[cbor(key = 9)]
    sku: String,
    /// Omitted when equal to `product.terms_hash`.
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    product_terms_hash: Option<Hash>,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    expected_business_revision: u64,
    #[cbor(key = 12)]
    amount_usd_micros: u128,
    #[cbor(key = 13)]
    starts_at_ms: u64,
    #[cbor(key = 14)]
    expires_at_ms: u64,
    #[cbor(key = 15)]
    issued_at_ms: u64,
    #[cbor(key = 16)]
    accept_by_ms: u64,
    #[cbor(key = 17)]
    operation_id: Hash,
    #[cbor(key = 18)]
    methods: Vec<u8>,
}

impl CompactBillingOffer {
    fn encode(o: &BillingOffer, p: &ProductRegistration) -> Self {
        Self {
            version: (o.version != 2).then_some(o.version),
            environment: (o.environment != p.environment).then(|| env_to_u8(&o.environment)),
            app_id: o.app_id.clone(),
            product_id: (o.product_id != p.product_id).then(|| o.product_id.clone()),
            offer_id: o.offer_id,
            beneficiary: CompactBeneficiary::encode(&o.beneficiary),
            quote_authority: (o.quote_authority != p.quote_authority).then_some(o.quote_authority),
            adapter: (o.adapter != p.adapter).then_some(o.adapter),
            sku: o.sku.clone(),
            product_terms_hash: (o.product_terms_hash != p.terms_hash)
                .then_some(o.product_terms_hash),
            expected_business_revision: o.expected_business_revision,
            amount_usd_micros: o.amount_usd_micros,
            starts_at_ms: o.starts_at_ms,
            expires_at_ms: o.expires_at_ms,
            issued_at_ms: o.issued_at_ms,
            accept_by_ms: o.accept_by_ms,
            operation_id: o.operation_id,
            methods: o
                .allowed_settlement_methods
                .iter()
                .map(method_to_u8)
                .collect(),
        }
    }

    fn decode(self, p: &ProductRegistration) -> BillingOffer {
        BillingOffer {
            version: self.version.unwrap_or(2),
            environment: self
                .environment
                .map_or_else(|| p.environment.clone(), env_from_u8),
            app_id: self.app_id,
            product_id: self.product_id.unwrap_or_else(|| p.product_id.clone()),
            offer_id: self.offer_id,
            beneficiary: self.beneficiary.decode(),
            quote_authority: self.quote_authority.unwrap_or(p.quote_authority),
            adapter: self.adapter.unwrap_or(p.adapter),
            sku: self.sku,
            product_terms_hash: self.product_terms_hash.unwrap_or(p.terms_hash),
            expected_business_revision: self.expected_business_revision,
            amount_usd_micros: self.amount_usd_micros,
            starts_at_ms: self.starts_at_ms,
            expires_at_ms: self.expires_at_ms,
            issued_at_ms: self.issued_at_ms,
            accept_by_ms: self.accept_by_ms,
            operation_id: self.operation_id,
            allowed_settlement_methods: self.methods.into_iter().map(method_from_u8).collect(),
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactCashQuote {
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<u16>,
    #[cbor(key = 2)]
    offer_hash: Hash,
    /// Omitted when equal to `asset.ledger`.
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ledger: Option<Principal>,
    #[cbor(key = 4)]
    amount_atomic: u128,
    #[cbor(key = 5)]
    conversion_hash: Hash,
    #[cbor(key = 6)]
    payer: AccountRepr,
    #[cbor(key = 7)]
    deposit: AccountRepr,
    /// Omitted when equal to `asset.max_network_fee_atomic`.
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_network_fee_atomic: Option<u128>,
    #[cbor(key = 9)]
    fee_reserve_atomic: u128,
    #[cbor(key = 10)]
    funding_deadline_ms: u64,
    #[cbor(key = 11)]
    activation_deadline_ms: u64,
}

impl CompactCashQuote {
    fn encode(c: &CashQuote, a: &SettlementAsset) -> Self {
        Self {
            version: (c.version != 2).then_some(c.version),
            offer_hash: c.offer_hash,
            ledger: (c.ledger != a.ledger).then_some(c.ledger),
            amount_atomic: c.amount_atomic,
            conversion_hash: c.conversion_hash,
            payer: c.payer.to_repr(),
            deposit: c.deposit.to_repr(),
            max_network_fee_atomic: (c.max_network_fee_atomic != a.max_network_fee_atomic)
                .then_some(c.max_network_fee_atomic),
            fee_reserve_atomic: c.fee_reserve_atomic,
            funding_deadline_ms: c.funding_deadline_ms,
            activation_deadline_ms: c.activation_deadline_ms,
        }
    }

    fn decode(self, a: &SettlementAsset) -> CashQuote {
        CashQuote {
            version: self.version.unwrap_or(2),
            offer_hash: self.offer_hash,
            ledger: self.ledger.unwrap_or(a.ledger),
            amount_atomic: self.amount_atomic,
            conversion_hash: self.conversion_hash,
            payer: StableCodec::from_repr(self.payer),
            deposit: StableCodec::from_repr(self.deposit),
            max_network_fee_atomic: self
                .max_network_fee_atomic
                .unwrap_or(a.max_network_fee_atomic),
            fee_reserve_atomic: self.fee_reserve_atomic,
            funding_deadline_ms: self.funding_deadline_ms,
            activation_deadline_ms: self.activation_deadline_ms,
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactCheckoutQuote {
    /// External reference `(product_id, config_version)` into `PRODUCT_HISTORY`.
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    product_ref: Option<(String, u64)>,
    /// Inline fallback if `PRODUCT_HISTORY` holds a conflicting synthetic snapshot.
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    product_inline: Option<ProductRegistration>,
    #[cbor(key = 3)]
    offer: CompactBillingOffer,
    #[cbor(key = 4)]
    cash: CompactCashQuote,
    /// External reference `(ledger, policy_version)` into `PRICE_ARCHIVE`.
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asset_ref: Option<(Principal, u64)>,
    /// Inline fallback if `PRICE_ARCHIVE` holds a conflicting synthetic snapshot.
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asset_inline: Option<SettlementAsset>,
    #[cbor(key = 7)]
    quoted_at_ms: u64,
}

impl CompactCheckoutQuote {
    fn encode(q: &CheckoutQuote) -> Self {
        let (product_ref, product_inline) = if registrations::intern_product(&q.product) {
            (
                Some((q.product.product_id.clone(), q.product.config_version)),
                None,
            )
        } else {
            (None, Some(q.product.clone()))
        };
        let (asset_ref, asset_inline) = if checkout_store::intern_asset_snapshot(&q.asset) {
            (Some((q.asset.ledger, q.asset.policy_version)), None)
        } else {
            (None, Some(q.asset.clone()))
        };
        Self {
            product_ref,
            product_inline,
            offer: CompactBillingOffer::encode(&q.offer, &q.product),
            cash: CompactCashQuote::encode(&q.cash, &q.asset),
            asset_ref,
            asset_inline,
            quoted_at_ms: q.quoted_at_ms,
        }
    }

    fn decode(self) -> CheckoutQuote {
        let product = match (self.product_ref, self.product_inline) {
            (Some((id, ver)), _) => {
                registrations::load_product_version(&id, ver).expect("archived product version")
            }
            (None, Some(inline)) => inline,
            (None, None) => panic!("{BAD_SCHEMA}: missing order product"),
        };
        let asset = match (self.asset_ref, self.asset_inline) {
            (Some((ledger, ver)), _) => {
                checkout_store::load_asset_snapshot(ledger, ver).expect("archived asset snapshot")
            }
            (None, Some(inline)) => inline,
            (None, None) => panic!("{BAD_SCHEMA}: missing order asset"),
        };
        let offer = self.offer.decode(&product);
        let cash = self.cash.decode(&asset);
        CheckoutQuote {
            product,
            offer,
            cash,
            asset,
            quoted_at_ms: self.quoted_at_ms,
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactAppApproval {
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<u16>,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    environment: Option<u8>,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app_id: Option<String>,
    #[cbor(key = 4)]
    app_config_version: u64,
    #[cbor(key = 5)]
    origin: String,
    #[cbor(key = 6)]
    approving_account: ByteArray<12>,
    #[cbor(key = 7)]
    service: Principal,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    beneficiary: Option<CompactBeneficiary>,
    #[cbor(key = 9)]
    actor: Principal,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    purpose: u8,
    #[cbor(key = 11)]
    action_digest: Hash,
    #[cbor(key = 12)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation_id: Option<Hash>,
    #[cbor(key = 13)]
    nonce: Hash,
    #[cbor(key = 14)]
    expires_at_ms: u64,
}

impl CompactAppApproval {
    fn encode(a: &ApplicationApproval, offer: &BillingOffer) -> Self {
        Self {
            version: (a.version != offer.version).then_some(a.version),
            environment: (a.environment != offer.environment).then(|| env_to_u8(&a.environment)),
            app_id: (a.app_id != offer.app_id).then(|| a.app_id.clone()),
            app_config_version: a.app_config_version,
            origin: a.origin.clone(),
            approving_account: ByteArray::new(a.approving_account.0),
            service: a.service,
            beneficiary: (a.beneficiary != offer.beneficiary)
                .then(|| CompactBeneficiary::encode(&a.beneficiary)),
            actor: a.actor,
            purpose: purpose_to_u8(&a.purpose),
            action_digest: a.action_digest,
            operation_id: (a.operation_id != offer.operation_id).then_some(a.operation_id),
            nonce: a.nonce,
            expires_at_ms: a.expires_at_ms,
        }
    }

    fn decode(self, offer: &BillingOffer) -> ApplicationApproval {
        ApplicationApproval {
            version: self.version.unwrap_or(offer.version),
            environment: self
                .environment
                .map_or_else(|| offer.environment.clone(), env_from_u8),
            app_id: self.app_id.unwrap_or_else(|| offer.app_id.clone()),
            app_config_version: self.app_config_version,
            origin: self.origin,
            approving_account: AccountId(self.approving_account.into_array()),
            service: self.service,
            beneficiary: self
                .beneficiary
                .map_or_else(|| offer.beneficiary.clone(), CompactBeneficiary::decode),
            actor: self.actor,
            purpose: purpose_from_u8(self.purpose),
            action_digest: self.action_digest,
            operation_id: self.operation_id.unwrap_or(offer.operation_id),
            nonce: self.nonce,
            expires_at_ms: self.expires_at_ms,
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactProductApproval {
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<u16>,
    #[cbor(key = 2)]
    approval_id: Hash,
    #[cbor(key = 3)]
    offer_hash: Hash,
    #[cbor(key = 4)]
    operator: Principal,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    method: u8,
    #[cbor(key = 6)]
    approved_at_ms: u64,
    #[cbor(key = 7)]
    expires_at_ms: u64,
}

impl CompactProductApproval {
    fn encode(p: &ProductApproval) -> Self {
        Self {
            version: (p.version != 2).then_some(p.version),
            approval_id: p.approval_id,
            offer_hash: p.offer_hash,
            operator: p.operator,
            method: method_to_u8(&p.method),
            approved_at_ms: p.approved_at_ms,
            expires_at_ms: p.expires_at_ms,
        }
    }

    fn decode(self) -> ProductApproval {
        ProductApproval {
            version: self.version.unwrap_or(2),
            approval_id: self.approval_id,
            offer_hash: self.offer_hash,
            operator: self.operator,
            method: method_from_u8(self.method),
            approved_at_ms: self.approved_at_ms,
            expires_at_ms: self.expires_at_ms,
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactAuthorization {
    /// Omitted when identical to `quote.offer` (100% of real orders).
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offer_override: Option<CompactBillingOffer>,
    #[cbor(key = 2)]
    account_approval: CompactAppApproval,
    /// Omitted when equal to `quote.offer.beneficiary.authority_canister`.
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_home: Option<Principal>,
    #[cbor(key = 4)]
    approval_id: Hash,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    product_approval: Option<CompactProductApproval>,
}

impl CompactAuthorization {
    fn encode(r: &ProductAuthorizationRequest, q: &CheckoutQuote) -> Self {
        Self {
            offer_override: (r.offer != q.offer)
                .then(|| CompactBillingOffer::encode(&r.offer, &q.product)),
            account_approval: CompactAppApproval::encode(&r.account_approval, &q.offer),
            user_home: (r.user_home != q.offer.beneficiary.authority_canister)
                .then_some(r.user_home),
            approval_id: r.approval_id,
            product_approval: r
                .product_approval
                .as_ref()
                .map(CompactProductApproval::encode),
        }
    }

    fn decode(self, q: &CheckoutQuote) -> ProductAuthorizationRequest {
        ProductAuthorizationRequest {
            offer: self
                .offer_override
                .map_or_else(|| q.offer.clone(), |o| o.decode(&q.product)),
            account_approval: self.account_approval.decode(&q.offer),
            user_home: self
                .user_home
                .unwrap_or(q.offer.beneficiary.authority_canister),
            approval_id: self.approval_id,
            product_approval: self.product_approval.map(CompactProductApproval::decode),
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactSettlementSource {
    /// `0` = Cash, `1` = Panda.
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    tag: u8,
    #[cbor(key = 2)]
    id: Hash,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ledger: Option<Principal>,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block_index: Option<u128>,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    amount_atomic: Option<u128>,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quote_hash: Option<Hash>,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    committed_until_ms: Option<u64>,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lease_until_ms: Option<u64>,
}

impl CompactSettlementSource {
    fn encode(s: &SettlementSource) -> Self {
        match s {
            SettlementSource::Cash {
                order_id,
                ledger,
                block_index,
                amount_atomic,
            } => Self {
                tag: 0,
                id: *order_id,
                ledger: Some(*ledger),
                block_index: Some(*block_index),
                amount_atomic: Some(*amount_atomic),
                quote_hash: None,
                committed_until_ms: None,
                lease_until_ms: None,
            },
            SettlementSource::Panda {
                claim_id,
                quote_hash,
                committed_until_ms,
                lease_until_ms,
            } => Self {
                tag: 1,
                id: *claim_id,
                ledger: None,
                block_index: None,
                amount_atomic: None,
                quote_hash: Some(*quote_hash),
                committed_until_ms: Some(*committed_until_ms),
                lease_until_ms: Some(*lease_until_ms),
            },
        }
    }

    fn decode(self) -> SettlementSource {
        match self.tag {
            0 => SettlementSource::Cash {
                order_id: self.id,
                ledger: self.ledger.expect("cash ledger"),
                block_index: self.block_index.expect("cash block_index"),
                amount_atomic: self.amount_atomic.expect("cash amount_atomic"),
            },
            1 => SettlementSource::Panda {
                claim_id: self.id,
                quote_hash: self.quote_hash.expect("panda quote_hash"),
                committed_until_ms: self.committed_until_ms.expect("panda committed"),
                lease_until_ms: self.lease_until_ms.expect("panda lease"),
            },
            tag => panic!("{BAD_SCHEMA}: settlement source {tag}"),
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactDecision {
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<u16>,
    /// Omitted when identical to `quote.offer`.
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offer_override: Option<CompactBillingOffer>,
    #[cbor(key = 3)]
    decision_id: Hash,
    #[cbor(key = 4)]
    source: CompactSettlementSource,
    #[cbor(key = 5)]
    decided_at_ms: u64,
    #[cbor(key = 6)]
    apply_by_ms: u64,
}

impl CompactDecision {
    fn encode(d: &ProductDecision, q: &CheckoutQuote) -> Self {
        Self {
            version: (d.version != 2).then_some(d.version),
            offer_override: (d.offer != q.offer)
                .then(|| CompactBillingOffer::encode(&d.offer, &q.product)),
            decision_id: d.decision_id,
            source: CompactSettlementSource::encode(&d.source),
            decided_at_ms: d.decided_at_ms,
            apply_by_ms: d.apply_by_ms,
        }
    }

    fn decode(self, q: &CheckoutQuote) -> ProductDecision {
        ProductDecision {
            version: self.version.unwrap_or(2),
            offer: self
                .offer_override
                .map_or_else(|| q.offer.clone(), |o| o.decode(&q.product)),
            decision_id: self.decision_id,
            source: self.source.decode(),
            decided_at_ms: self.decided_at_ms,
            apply_by_ms: self.apply_by_ms,
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactReceipt {
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<u16>,
    #[cbor(key = 2)]
    decision_id: Hash,
    #[cbor(key = 3)]
    decision_hash: Hash,
    /// Omitted when equal to `quote.product.adapter`.
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adapter: Option<Principal>,
    /// `0` = Applied, `1` = Rejected.
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    outcome_tag: u8,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    business_revision: Option<u64>,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contract_id: Option<Hash>,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    committed_until_ms: Option<u64>,
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<u8>,
    #[cbor(key = 10)]
    applied_at_ms: u64,
}

impl CompactReceipt {
    fn encode(r: &ProductReceipt, default_adapter: Principal) -> Self {
        let (outcome_tag, business_revision, contract_id, committed_until_ms, reason) =
            match &r.outcome {
                ProductOutcome::Applied {
                    business_revision,
                    contract_id,
                    committed_until_ms,
                } => (
                    0,
                    Some(*business_revision),
                    Some(*contract_id),
                    Some(*committed_until_ms),
                    None,
                ),
                ProductOutcome::Rejected { reason } => {
                    (1, None, None, None, Some(rejection_to_u8(reason)))
                }
            };
        Self {
            version: (r.version != 2).then_some(r.version),
            decision_id: r.decision_id,
            decision_hash: r.decision_hash,
            adapter: (r.adapter != default_adapter).then_some(r.adapter),
            outcome_tag,
            business_revision,
            contract_id,
            committed_until_ms,
            reason,
            applied_at_ms: r.applied_at_ms,
        }
    }

    fn decode(self, default_adapter: Principal) -> ProductReceipt {
        let outcome = match self.outcome_tag {
            0 => ProductOutcome::Applied {
                business_revision: self.business_revision.expect("receipt rev"),
                contract_id: self.contract_id.expect("receipt contract_id"),
                committed_until_ms: self.committed_until_ms.expect("receipt committed"),
            },
            1 => ProductOutcome::Rejected {
                reason: rejection_from_u8(self.reason.expect("receipt rejection")),
            },
            tag => panic!("{BAD_SCHEMA}: receipt outcome {tag}"),
        };
        ProductReceipt {
            version: self.version.unwrap_or(2),
            decision_id: self.decision_id,
            decision_hash: self.decision_hash,
            adapter: self.adapter.unwrap_or(default_adapter),
            outcome,
            applied_at_ms: self.applied_at_ms,
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactCancellation {
    /// Omitted when equal to `order.id`.
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    order_id: Option<Hash>,
    #[cbor(key = 2)]
    contract_id: Hash,
    #[cbor(key = 3)]
    decision_hash: Hash,
    #[cbor(key = 4)]
    cancelled_at_ms: u64,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "is_false")]
    cancelled: bool,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    business_revision: u64,
}

impl CompactCancellation {
    fn encode(c: &CashCancellationReceipt, default_order: Hash) -> Self {
        Self {
            order_id: (c.order_id != default_order).then_some(c.order_id),
            contract_id: c.contract_id,
            decision_hash: c.decision_hash,
            cancelled_at_ms: c.cancelled_at_ms,
            cancelled: c.cancelled,
            business_revision: c.business_revision,
        }
    }

    fn decode(self, default_order: Hash) -> CashCancellationReceipt {
        CashCancellationReceipt {
            order_id: self.order_id.unwrap_or(default_order),
            contract_id: self.contract_id,
            decision_hash: self.decision_hash,
            cancelled_at_ms: self.cancelled_at_ms,
            cancelled: self.cancelled,
            business_revision: self.business_revision,
        }
    }
}

#[derive(Clone, Cbor)]
pub struct OrderReprV8 {
    #[cbor(key = 0)]
    pub schema: u16,
    #[cbor(key = 1)]
    pub id: Hash,
    #[cbor(key = 2)]
    pub quote: CheckoutQuote,
    #[cbor(key = 3)]
    pub authorization: Option<ProductAuthorizationRequest>,
    #[cbor(key = 4)]
    pub input_hash: Hash,
    #[cbor(key = 5)]
    pub status: CheckoutStatus,
    #[cbor(key = 6)]
    pub balances: BTreeMap<Principal, Balance>,
    #[cbor(key = 7)]
    pub funding: Option<CashBlock>,
    #[cbor(key = 8)]
    pub decision: Option<ProductDecision>,
    #[cbor(key = 9)]
    pub receipt: Option<ProductReceipt>,
    #[cbor(key = 10)]
    pub cancellation: Option<CashCancellationReceipt>,
    #[cbor(key = 11)]
    pub cancellation_pending: bool,
    #[cbor(key = 12)]
    pub reservation_released: bool,
    #[cbor(key = 13)]
    pub next_transfer: u64,
    #[cbor(key = 14)]
    pub earned_allocated: u128,
    #[cbor(key = 15)]
    pub pending_transfers: u32,
    #[cbor(key = 16)]
    pub updated_at_ms: u64,
}

#[derive(Clone, Cbor)]
pub struct OrderReprV9 {
    #[cbor(key = 1)]
    id: Hash,
    #[cbor(key = 2)]
    quote: CompactCheckoutQuote,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authorization: Option<CompactAuthorization>,
    #[cbor(key = 4)]
    input_hash: Hash,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    status: u8,
    #[cbor(key = 6)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    balances: Vec<(Principal, u128, u128, u128, u128, u128)>,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    funding: Option<(Principal, u128)>,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decision: Option<CompactDecision>,
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt: Option<CompactReceipt>,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cancellation: Option<CompactCancellation>,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "is_false")]
    cancellation_pending: bool,
    #[cbor(key = 12)]
    #[serde(default, skip_serializing_if = "is_false")]
    reservation_released: bool,
    #[cbor(key = 13)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    next_transfer: u64,
    #[cbor(key = 14)]
    #[serde(default, skip_serializing_if = "is_zero_u128")]
    earned_allocated: u128,
    #[cbor(key = 15)]
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pending_transfers: u32,
    #[cbor(key = 16)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    updated_at_ms: u64,
}

impl StableCodec for Order {
    type Repr = Versioned<OrderReprV8, OrderReprV9>;

    fn to_repr(&self) -> Self::Repr {
        let balances = self
            .balances
            .iter()
            .map(|(ledger, b)| {
                (
                    *ledger,
                    b.incoming,
                    b.refundable,
                    b.service,
                    b.fees,
                    b.outgoing,
                )
            })
            .collect();
        Versioned::compact(OrderReprV9 {
            id: self.id,
            quote: CompactCheckoutQuote::encode(&self.quote),
            authorization: self
                .authorization
                .as_ref()
                .map(|a| CompactAuthorization::encode(a, &self.quote)),
            input_hash: self.input_hash,
            status: checkout_status_to_u8(&self.status),
            balances,
            funding: self.funding.as_ref().map(|b| (b.ledger, b.block_index)),
            decision: self
                .decision
                .as_ref()
                .map(|d| CompactDecision::encode(d, &self.quote)),
            receipt: self
                .receipt
                .as_ref()
                .map(|r| CompactReceipt::encode(r, self.quote.product.adapter)),
            cancellation: self
                .cancellation
                .as_ref()
                .map(|c| CompactCancellation::encode(c, self.id)),
            cancellation_pending: self.cancellation_pending,
            reservation_released: self.reservation_released,
            next_transfer: self.next_transfer,
            earned_allocated: self.earned_allocated,
            pending_transfers: self.pending_transfers,
            updated_at_ms: self.updated_at_ms,
        })
    }

    fn from_repr(repr: Self::Repr) -> Self {
        match repr {
            Versioned::Legacy(r) => {
                assert_eq!(r.schema, SCHEMA_V8, "{BAD_SCHEMA}");
                Self {
                    id: r.id,
                    quote: r.quote,
                    authorization: r.authorization,
                    input_hash: r.input_hash,
                    status: r.status,
                    balances: r.balances,
                    funding: r.funding,
                    decision: r.decision,
                    receipt: r.receipt,
                    cancellation: r.cancellation,
                    cancellation_pending: r.cancellation_pending,
                    reservation_released: r.reservation_released,
                    next_transfer: r.next_transfer,
                    earned_allocated: r.earned_allocated,
                    pending_transfers: r.pending_transfers,
                    updated_at_ms: r.updated_at_ms,
                }
            }
            Versioned::Compact(r) => {
                let quote = r.quote.decode();
                let balances = r
                    .balances
                    .into_iter()
                    .map(|(ledger, incoming, refundable, service, fees, outgoing)| {
                        (
                            ledger,
                            Balance {
                                incoming,
                                refundable,
                                service,
                                fees,
                                outgoing,
                            },
                        )
                    })
                    .collect();
                let adapter = quote.product.adapter;
                Self {
                    id: r.id,
                    authorization: r.authorization.map(|a| a.decode(&quote)),
                    decision: r.decision.map(|d| d.decode(&quote)),
                    receipt: r.receipt.map(|rec| rec.decode(adapter)),
                    cancellation: r.cancellation.map(|c| c.decode(r.id)),
                    quote,
                    input_hash: r.input_hash,
                    status: checkout_status_from_u8(r.status),
                    balances,
                    funding: r.funding.map(|(ledger, block_index)| CashBlock {
                        ledger,
                        block_index,
                    }),
                    cancellation_pending: r.cancellation_pending,
                    reservation_released: r.reservation_released,
                    next_transfer: r.next_transfer,
                    earned_allocated: r.earned_allocated,
                    pending_transfers: r.pending_transfers,
                    updated_at_ms: r.updated_at_ms,
                }
            }
        }
    }
}

#[derive(Clone, Cbor)]
pub struct TransferReprV8 {
    #[cbor(key = 0)]
    pub schema: u16,
    #[cbor(key = 1)]
    pub view: CashTransfer,
    #[cbor(key = 2)]
    pub updated_at_ms: u64,
}

#[derive(Clone, Cbor)]
pub struct TransferReprV9 {
    #[cbor(key = 1)]
    transfer_id: Hash,
    #[cbor(key = 2)]
    order_id: Hash,
    #[cbor(key = 3)]
    ledger: Principal,
    #[cbor(key = 4)]
    source_subaccount: Hash,
    #[cbor(key = 5)]
    to: AccountRepr,
    #[cbor(key = 6)]
    amount_atomic: u128,
    #[cbor(key = 7)]
    fee_atomic: u128,
    /// Omitted when equal to `fee_atomic`.
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_fee_atomic: Option<u128>,
    /// Omitted when equal to `transfer_id`.
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memo: Option<Hash>,
    #[cbor(key = 10)]
    created_at_time_ns: u64,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    status: u8,
    #[cbor(key = 12)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block_index: Option<u128>,
    #[cbor(key = 13)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expected_fee_atomic: Option<u128>,
    #[cbor(key = 14)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
    #[cbor(key = 15)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaces: Option<Hash>,
    #[cbor(key = 16)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced_by: Option<Hash>,
    #[cbor(key = 17)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    updated_at_ms: u64,
}

impl StableCodec for Transfer {
    type Repr = Versioned<TransferReprV8, TransferReprV9>;

    fn to_repr(&self) -> Self::Repr {
        let v = &self.view;
        Versioned::compact(TransferReprV9 {
            transfer_id: v.transfer_id,
            order_id: v.order_id,
            ledger: v.ledger,
            source_subaccount: v.source_subaccount,
            to: v.to.to_repr(),
            amount_atomic: v.amount_atomic,
            fee_atomic: v.fee_atomic,
            max_fee_atomic: (v.max_fee_atomic != v.fee_atomic).then_some(v.max_fee_atomic),
            memo: (v.memo != v.transfer_id).then_some(v.memo),
            created_at_time_ns: v.created_at_time_ns,
            status: transfer_status_to_u8(&v.status),
            block_index: v.block_index,
            expected_fee_atomic: v.expected_fee_atomic,
            error_code: v.error_code.clone(),
            replaces: v.replaces,
            replaced_by: v.replaced_by,
            updated_at_ms: self.updated_at_ms,
        })
    }

    fn from_repr(repr: Self::Repr) -> Self {
        match repr {
            Versioned::Legacy(r) => {
                assert_eq!(r.schema, SCHEMA_V8, "{BAD_SCHEMA}");
                Self {
                    view: r.view,
                    updated_at_ms: r.updated_at_ms,
                }
            }
            Versioned::Compact(r) => Self {
                view: CashTransfer {
                    transfer_id: r.transfer_id,
                    order_id: r.order_id,
                    ledger: r.ledger,
                    source_subaccount: r.source_subaccount,
                    to: StableCodec::from_repr(r.to),
                    amount_atomic: r.amount_atomic,
                    fee_atomic: r.fee_atomic,
                    max_fee_atomic: r.max_fee_atomic.unwrap_or(r.fee_atomic),
                    memo: r.memo.unwrap_or(r.transfer_id),
                    created_at_time_ns: r.created_at_time_ns,
                    status: transfer_status_from_u8(r.status),
                    block_index: r.block_index,
                    expected_fee_atomic: r.expected_fee_atomic,
                    error_code: r.error_code,
                    replaces: r.replaces,
                    replaced_by: r.replaced_by,
                },
                updated_at_ms: r.updated_at_ms,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{checkout_model::fixture, model};
    use dmsg_protocol::{billing::next_year, canonical, digest};
    use dmsg_runtime::storage::{compact_bytes, compact_from_bytes};
    use dmsg_types::DAY;

    #[test]
    fn order_roundtrip_keeps_the_exact_merchant_subaccount_in_the_quote_hash() {
        let mut order = Order::new(fixture::base::principal(8), fixture::open());
        order.quote.product.merchant.subaccount = None;
        let _ = compact_bytes(&order);
        order.quote.product.merchant.subaccount = Some([0; 32]);
        let expected = dmsg_protocol::commerce_v2::checkout_quote_hash(&order.quote);
        let restored: Order = compact_from_bytes(&compact_bytes(&order));
        assert_eq!(
            dmsg_protocol::commerce_v2::checkout_quote_hash(&restored.quote),
            expected
        );
    }

    #[test]
    fn local_subject_uses_integer_keys_without_changing_public_projection() {
        let mut subject = Subject::new(dmsg_beneficiary(
            Principal::from_slice(&[1]),
            &AccountId([2; 12]),
        ));
        subject.retry_after_ms = 42;
        let bytes = compact_bytes(&subject);
        assert_eq!(compact_from_bytes::<Subject>(&bytes), subject);
        let cbor2::Value::Array(items) = cbor2::from_slice(&bytes).unwrap() else {
            panic!("versioned compact tuple")
        };
        assert_eq!(items[0], cbor2::Value::Integer(SCHEMA_V9.into()));
        let cbor2::Value::Map(fields) = &items[1] else {
            panic!("compact integer map")
        };
        assert!(
            fields
                .iter()
                .all(|(key, _)| matches!(key, cbor2::Value::Integer(_)))
        );
        assert!(bytes.len() < cbor2::to_vec(&subject).unwrap().len());
    }

    #[test]
    fn previous_subject_schema_without_optional_store_fields_still_decodes() {
        let subject = Subject::new(dmsg_beneficiary(
            Principal::from_slice(&[1]),
            &AccountId([2; 12]),
        ));
        let v8 = SubjectReprV8 {
            schema: SCHEMA_V8,
            beneficiary: subject.beneficiary.clone(),
            created_at_ms: subject.created_at_ms,
            business_revision: subject.business_revision,
            lease_revision: subject.lease_revision,
            contracts: subject.contracts.clone(),
            addons: subject.addons.clone(),
            view: subject.view.clone(),
            last_service_end_ms: subject.last_service_end_ms,
            retry_after_ms: subject.retry_after_ms,
            last_sandbox_service_end_ms: None,
            store_qualifications: None,
            last_grant_end_ms: None,
            attribution_grant_id: None,
        };
        let cbor2::Value::Map(mut fields) =
            cbor2::from_slice(&cbor2::to_vec(&v8).unwrap()).unwrap()
        else {
            panic!("v8 record")
        };
        fields.retain(|(key, _)| {
            ![
                cbor2::Value::Integer(13.into()),
                cbor2::Value::Integer(14.into()),
                cbor2::Value::Integer(15.into()),
                cbor2::Value::Integer(16.into()),
            ]
            .contains(key)
        });
        let old = cbor2::to_vec(&cbor2::Value::Map(fields)).unwrap();
        assert_eq!(compact_from_bytes::<Subject>(&old), subject);
    }

    #[test]
    fn independent_store_qualification_survives_stable_roundtrip() {
        let mut subject = Subject::new(dmsg_beneficiary(
            Principal::from_slice(&[1]),
            &AccountId([2; 12]),
        ));
        subject.store_qualifications = Some(BTreeMap::from([(Hash::new([7; 32]), (100, 200))]));
        assert_eq!(
            compact_from_bytes::<Subject>(&compact_bytes(&subject)),
            subject
        );
    }

    #[test]
    fn schema_9_compacts_subject_order_and_transfer_losslessly() {
        let init = fixture::init();
        let catalog = init.catalog.clone();
        let home_user = init.user_homes[0];
        let home_commerce = fixture::base::principal(8);
        let at = fixture::base::NOW;
        store::set_config(Config::new(init));
        store::save_catalog(&catalog);

        // Subject compaction + byte-identical certified view projection.
        let started = at - 30 * DAY;
        let expires = next_year(started).unwrap();
        let mut s = Subject::new(dmsg_beneficiary(home_user, &AccountId([5; 12])));
        s.created_at_ms = Some(at - 60 * DAY);
        s.business_revision = 1;
        s.contracts.push(MembershipContract {
            term_starts_at_ms: started,
            resource_pauses: vec![],
            contract_id: digest("c", &1u64),
            plan: model::plan(&catalog, &PlanId::Plus).unwrap(),
            source: ContractSource::Cash {
                order_id: digest("o", &1u64),
            },
            starts_at_ms: started,
            expires_at_ms: expires,
            terminated_at_ms: None,
            eligibility: Eligibility::Eligible,
            observed_at_ms: started,
            qualified_until_ms: expires,
        });
        let view = model::project(home_commerce, &mut s, &catalog, at, None).unwrap();
        let v8_subject_bytes = cbor2::to_vec(&SubjectReprV8 {
            schema: SCHEMA_V8,
            beneficiary: s.beneficiary.clone(),
            created_at_ms: s.created_at_ms,
            business_revision: s.business_revision,
            lease_revision: s.lease_revision,
            contracts: s.contracts.clone(),
            addons: s.addons.clone(),
            view: s.view.clone(),
            last_service_end_ms: s.last_service_end_ms,
            retry_after_ms: s.retry_after_ms,
            last_sandbox_service_end_ms: s.last_sandbox_service_end_ms,
            store_qualifications: s.store_qualifications.clone(),
            last_grant_end_ms: s.last_grant_end_ms,
            attribution_grant_id: s.attribution_grant_id,
        })
        .unwrap();
        let v9_subject_bytes = compact_bytes(&s);
        let decoded_v8: Subject = compact_from_bytes(&v8_subject_bytes);
        let decoded_v9: Subject = compact_from_bytes(&v9_subject_bytes);
        assert_eq!(decoded_v8, s);
        assert_eq!(decoded_v9, s);
        assert_eq!(
            canonical(decoded_v9.view.as_ref().unwrap()),
            canonical(&view),
            "reconstructed certified view bytes must stay identical"
        );
        // On host, `home_commerce` stays inline (+~12 B); still well under 220 B vs ~980 B v8.
        assert!(
            v9_subject_bytes.len() * 4 <= v8_subject_bytes.len(),
            "subject v9={} B was not <= 25% of v8={} B",
            v9_subject_bytes.len(),
            v8_subject_bytes.len()
        );

        // Order compaction with 32 beneficiary_authorities in product registration.
        let mut open = fixture::open();
        for i in 100..132u8 {
            open.quote
                .product
                .beneficiary_authorities
                .push(fixture::base::principal(i));
        }
        let mut order = Order::new(home_commerce, open);
        order.status = CheckoutStatus::Applied;
        order.decision = Some(ProductDecision {
            version: 2,
            offer: order.quote.offer.clone(),
            decision_id: digest("dec", &1u64),
            source: SettlementSource::Cash {
                order_id: order.id,
                ledger: order.quote.asset.ledger,
                block_index: 99,
                amount_atomic: order.quote.cash.amount_atomic,
            },
            decided_at_ms: at,
            apply_by_ms: at + DAY,
        });
        let v8_order_bytes = cbor2::to_vec(&OrderReprV8 {
            schema: SCHEMA_V8,
            id: order.id,
            quote: order.quote.clone(),
            authorization: order.authorization.clone(),
            input_hash: order.input_hash,
            status: order.status.clone(),
            balances: order.balances.clone(),
            funding: order.funding.clone(),
            decision: order.decision.clone(),
            receipt: order.receipt.clone(),
            cancellation: order.cancellation.clone(),
            cancellation_pending: order.cancellation_pending,
            reservation_released: order.reservation_released,
            next_transfer: order.next_transfer,
            earned_allocated: order.earned_allocated,
            pending_transfers: order.pending_transfers,
            updated_at_ms: order.updated_at_ms,
        })
        .unwrap();
        let v9_order_bytes = compact_bytes(&order);
        assert_eq!(compact_from_bytes::<Order>(&v8_order_bytes), order);
        assert_eq!(compact_from_bytes::<Order>(&v9_order_bytes), order);
        assert!(
            v9_order_bytes.len() * 2 <= v8_order_bytes.len(),
            "order v9={} B was not <= 50% of v8={} B",
            v9_order_bytes.len(),
            v8_order_bytes.len()
        );

        // Cold archived order (authorization + decision cleared) shrinks even further.
        order.authorization = None;
        order.decision = None;
        let v9_cold_bytes = compact_bytes(&order);
        assert_eq!(compact_from_bytes::<Order>(&v9_cold_bytes), order);
        assert!(
            v9_cold_bytes.len() < 750,
            "cold order {} B",
            v9_cold_bytes.len()
        );

        // Transfer compaction.
        let tid = digest("tx", &1u64);
        let transfer = Transfer {
            view: CashTransfer {
                transfer_id: tid,
                order_id: order.id,
                ledger: order.quote.asset.ledger,
                source_subaccount: order.id,
                to: order.quote.product.merchant,
                amount_atomic: 1_000_000,
                fee_atomic: 10_000,
                max_fee_atomic: 10_000,
                memo: tid,
                created_at_time_ns: at * 1_000_000,
                status: CashTransferStatus::Succeeded,
                block_index: Some(123),
                expected_fee_atomic: None,
                error_code: None,
                replaces: None,
                replaced_by: None,
            },
            updated_at_ms: at,
        };
        let v8_tx_bytes = cbor2::to_vec(&TransferReprV8 {
            schema: SCHEMA_V8,
            view: transfer.view.clone(),
            updated_at_ms: transfer.updated_at_ms,
        })
        .unwrap();
        let v9_tx_bytes = compact_bytes(&transfer);
        assert_eq!(compact_from_bytes::<Transfer>(&v8_tx_bytes), transfer);
        assert_eq!(compact_from_bytes::<Transfer>(&v9_tx_bytes), transfer);
        assert!(
            v9_tx_bytes.len() * 2 <= v8_tx_bytes.len(),
            "transfer v9={} B was not <= 50% of v8={} B",
            v9_tx_bytes.len(),
            v8_tx_bytes.len()
        );
    }

    #[test]
    fn migrating_cert_map_dual_writes_and_cuts_over_identically() {
        use dmsg_runtime::cert_map::{CertMap, leaf_hash};
        use ic_stable_structures::VectorMemory;

        let legacy_leaves = VectorMemory::default();
        let legacy_nodes = VectorMemory::default();
        let mut legacy = CertMap::new(legacy_leaves.clone(), legacy_nodes.clone());
        let mut keys = Vec::new();
        for i in 0u32..50 {
            let k = leaf_hash(&i.to_be_bytes()).to_vec();
            legacy.set(k.clone(), leaf_hash(&(i + 100).to_be_bytes()));
            keys.push(k);
        }
        keys.sort();
        let mut map =
            store::MigratingCertMap::new(VectorMemory::default(), VectorMemory::default());
        map.resume(CertMigration::Legacy, legacy_leaves, legacy_nodes);
        let initial_root = map.root_hash();
        let mode = map.step_migration(20);
        assert!(matches!(mode, CertMigration::Migrating { .. }));
        // Update one key <= cursor (mirrored) and one key > cursor (copied on later step),
        // plus insert one brand-new key below cursor and one above cursor.
        map.set(keys[0].clone(), leaf_hash(b"updated-below"));
        map.set(keys[49].clone(), leaf_hash(b"updated-above"));
        let expected_root = map.root_hash();
        assert_ne!(expected_root, initial_root);
        while map.step_migration(15) != CertMigration::Ready {}
        assert_eq!(*map.mode(), CertMigration::Ready);
        assert_eq!(map.len(), 50);
        assert_eq!(map.root_hash(), expected_root);
        assert_eq!(map.get(&keys[0]), Some(leaf_hash(b"updated-below")));
        assert_eq!(map.get(&keys[49]), Some(leaf_hash(b"updated-above")));
    }
}
