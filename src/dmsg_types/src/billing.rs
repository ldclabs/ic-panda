//! `dmsg-commerce/1`: fixed subscription terms, resource leases and merchant accounting.
//! Amounts are ledger atomic units; times are Unix milliseconds unless explicitly named.
//! Constructing or decoding these records performs no validation or authorization.
use crate::{Environment, Hash, membership::*};
use candid::{CandidType, Principal};
use serde::{Deserialize, Serialize};

/// A base term may be renewed this long before it ends; the renewal starts
/// where it ends.
pub const RENEWAL_WINDOW_MS: u64 = 30 * crate::DAY;

/// Base resource tier; it grants no account or cryptographic permissions.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum PlanId {
    /// Free base tier.
    Free,
    /// Plus base tier.
    Plus,
    /// Pro base tier.
    Pro,
    /// Max base tier.
    Max,
}

impl PlanId {
    /// Maximum active devices admitted by this tier. Revoked devices do not
    /// consume a slot; a downgrade never revokes existing devices. Derived
    /// from the tier so existing signed contracts and resource leases keep
    /// their original encoding.
    pub const fn device_limit(&self) -> usize {
        match self {
            Self::Free => 2,
            Self::Plus => 3,
            Self::Pro => 5,
            Self::Max => 10,
        }
    }

    /// Distinct managed Agent IDs across all devices of one account.
    pub const fn agent_id_limit(&self) -> usize {
        match self {
            Self::Free => 1,
            Self::Plus => 3,
            Self::Pro => 5,
            Self::Max => 10,
        }
    }
}

/// Logical storage, active-channel and formal-execution resource limits.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ResourceLimits {
    /// Logical retained ciphertext capacity in bytes.
    pub storage_bytes: u64,
    /// Number of active sponsored channel slots.
    pub active_channels: u64,
    /// Full UTC-month allowance of weighted formal-execution units.
    pub monthly_execution_units: u64,
}

/// Versioned integer cost of one formal attestation.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ExecutionWeights {
    /// Immutable version identifier within this policy or catalog.
    pub version: u64,
    /// Units charged for one Ed25519 device attestation.
    pub ed25519: u64,
}

/// Immutable base-plan price, limits, weights and policy snapshot.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PlanVersion {
    /// Base resource tier.
    pub plan_id: PlanId,
    /// Immutable catalog version containing this plan.
    pub catalog_version: u64,
    /// Integer annual or product price in USD cents.
    pub price_cents: u64,
    /// Base resource limits.
    pub limits: ResourceLimits,
    /// Versioned execution-cost weights.
    pub weights: ExecutionWeights,
    /// Version of the accepted service terms.
    pub terms_version: u64,
}

/// Additional storage product with fixed size and annual price.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StorageProduct {
    /// Product identifier within this protocol.
    pub product_id: Hash,
    /// Logical retained ciphertext capacity in bytes.
    pub storage_bytes: u64,
    /// Integer annual price in USD cents, prorated to the base term endpoint.
    pub price_cents: u64,
}

/// Certified commercial catalog; asset identity and governance approval require trusted evidence.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    /// Public record format version, independent of stable storage.
    pub schema: u16,
    /// Immutable version identifier within this policy or catalog.
    pub version: u64,
    /// Inclusive activation time in Unix milliseconds.
    pub effective_at_ms: u64,
    /// Available base-plan snapshots.
    pub plans: Vec<PlanVersion>,
    /// Additional storage products in this catalog.
    pub storage_products: Vec<StorageProduct>,
    /// Commitment to the accepted service terms.
    pub terms_digest: Hash,
}

/// Product commerce deployment, accepted asset and admission configuration.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CommerceInit {
    /// Deployment domain of the request or service.
    pub environment: Environment,
    /// Governance Principal controlling this service configuration.
    pub governance: Principal,
    /// Shared PANDA qualification authority.
    pub membership_canister: Principal,
    /// Permitted dMsg account-authority canisters.
    pub user_homes: Vec<Principal>,
    /// Fixed catalog snapshot.
    pub catalog: Catalog,
    /// Admission limits; governance can change them later.
    pub limits: CommerceLimits,
}

/// Commerce admission limits. Only new subjects, orders and outgoing calls are
/// refused when a limit is reached; recovery of accepted operations continues.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CommerceLimits {
    /// Maximum retained beneficiary subjects with a paid or granted contract.
    pub max_subjects: u64,
    /// Maximum orders kept in the hot table, including live subscriptions.
    pub max_hot_orders: u64,
    /// Maximum order identities ever admitted, hot and archived.
    pub max_orders: u64,
    /// New merchant-order limit per UTC day.
    pub daily_orders: u32,
    /// Funding, product and outgoing-transfer calls per UTC minute.
    pub calls_per_minute: u32,
    /// Share of `calls_per_minute` one caller may use; a dispatch job needs
    /// more than an end user.
    pub calls_per_caller: u32,
    /// Quote and checkout authorization calls per UTC minute.
    pub authorizations_per_minute: u32,
    /// PANDA qualification refreshes per UTC minute.
    pub refreshes_per_minute: u32,
}

/// Live record counts and resources of a commerce canister, read against its
/// limits to see how much admission headroom remains.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CommerceStats {
    /// Beneficiary subjects with a paid or granted contract.
    pub subjects: u64,
    /// Orders in the hot table.
    pub hot_orders: u64,
    /// Archived orders; hot and archived together count against `max_orders`.
    pub archived_orders: u64,
    /// Outgoing legs in the hot table, in any state.
    pub hot_transfers: u64,
    /// Archived outgoing legs.
    pub archived_transfers: u64,
    /// Applied orders with revenue their merchant has not collected.
    pub collectable_orders: u64,
    /// Certified keys: registrations, the catalog and one leaf per subject.
    pub certified_leaves: u64,
    /// Stable memory in 64 KiB pages.
    pub stable_pages: u64,
    /// Cycle balance.
    pub cycles: u128,
}

/// Source of the base benefit; SNS qualification is not cash revenue.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ContractSource {
    /// Benefit funded by a merchant order.
    Cash {
        /// Stable merchant order identity.
        order_id: Hash,
    },
    /// Benefit supported by a qualification claim.
    Sns {
        /// Stable qualification claim identity.
        claim_id: Hash,
    },
    /// Benefit paid through a verified App Store transaction.
    AppStore {
        /// Domain-separated identity of the Apple transaction.
        transaction_id: Hash,
        /// Apple environment. Legacy records are resolved from their stored transaction.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        environment: Option<crate::app_store::StoreEnvironment>,
    },
    /// Benefit paid through a separately verified Google Play purchase.
    GooglePlay {
        /// Stable order/consumable identity; never a bearer purchase token.
        transaction_id: Hash,
        /// Hashed token identifies the subscription that may be replaced.
        token_hash: Hash,
        /// Google's real/test purchase classification.
        environment: crate::google_play::PlayEnvironment,
    },
    /// Benefit paid through a separately verified Stripe subscription.
    Stripe {
        /// Stable contract segment identity; never a raw Stripe ID.
        transaction_id: Hash,
        /// Domain-separated hash of the Stripe subscription identifier.
        subscription_hash: Hash,
        /// Stripe live/test classification.
        environment: crate::stripe::StripeEnvironment,
    },
    /// Fixed-duration promotional grant issued by commerce.
    Promo {
        /// Idempotent delivery receipt identity.
        grant_id: Hash,
    },
    /// Product-granted compensation benefit.
    Compensation,
}

impl ContractSource {
    /// Gifted terms give resources without purchasing a subscription.
    pub fn is_grant(&self) -> bool {
        matches!(self, Self::Promo { .. } | Self::Compensation)
    }

    /// Formal sources take precedence over grants, then sandbox transactions.
    pub fn priority(&self) -> u8 {
        if self.is_sandbox() {
            0
        } else if self.is_grant() {
            1
        } else {
            2
        }
    }

    /// Sandbox contracts provide fallback resources, never replace formal membership.
    pub fn is_sandbox(&self) -> bool {
        matches!(
            self,
            Self::AppStore {
                environment: Some(crate::app_store::StoreEnvironment::Sandbox),
                ..
            } | Self::GooglePlay {
                environment: crate::google_play::PlayEnvironment::Test,
                ..
            } | Self::Stripe {
                environment: crate::stripe::StripeEnvironment::Test,
                ..
            }
        )
    }
}

/// Fixed base contract and its separately observed resource qualification.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MembershipContract {
    /// Original annual interval anchor, retained across cash upgrades.
    pub term_starts_at_ms: u64,
    /// Known or unverifiable qualification loss; closed intervals preserve monthly history.
    pub resource_pauses: Vec<(u64, Option<u64>)>,
    /// Product contract identity.
    pub contract_id: Hash,
    /// Requested tier or fixed plan snapshot.
    pub plan: PlanVersion,
    /// Cash, SNS or compensation origin of this contract.
    pub source: ContractSource,
    /// Inclusive interval start in Unix milliseconds.
    pub starts_at_ms: u64,
    /// Exclusive interval end in Unix milliseconds.
    pub expires_at_ms: u64,
    /// Service termination time in Unix milliseconds, when present.
    pub terminated_at_ms: Option<u64>,
    /// Most recent qualification assessment.
    pub eligibility: Eligibility,
    /// Time the supporting qualification observation began, in Unix milliseconds.
    pub observed_at_ms: u64,
    /// Exclusive known qualification deadline in Unix milliseconds.
    pub qualified_until_ms: u64,
}

/// Paid storage entitlement with its own interval and issued-lease deadline.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StorageAddon {
    /// Product contract identity.
    pub contract_id: Hash,
    /// Stable merchant order identity.
    pub order_id: Hash,
    /// Logical retained ciphertext capacity in bytes.
    pub storage_bytes: u64,
    /// Inclusive interval start in Unix milliseconds.
    pub starts_at_ms: u64,
    /// Exclusive interval end in Unix milliseconds.
    pub expires_at_ms: u64,
    /// Latest resource-lease deadline already issued, in Unix milliseconds.
    pub last_issued_until_ms: u64,
}

/// The first cash base contract of a beneficiary, refundable for its unused
/// time until `until_ms`.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RefundWindow {
    /// Product contract identity.
    pub contract_id: Hash,
    /// Merchant order whose payer may cancel it.
    pub order_id: Hash,
    /// Exclusive end of the self-service refund window in Unix milliseconds.
    pub until_ms: u64,
}

/// A beneficiary's base contracts and storage add-ons for display: terms,
/// sources and renewals. Rights come only from the certified
/// [`EntitlementView`].
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MembershipTerms {
    /// Base contracts ending this month or later, oldest first; a renewal
    /// follows the term it continues.
    pub contracts: Vec<MembershipContract>,
    /// Storage add-ons not yet expired.
    pub addons: Vec<StorageAddon>,
    /// The first cash purchase while it can still be refunded.
    pub refund: Option<RefundWindow>,
}

/// Current resource-source state, distinct from account security state.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum SourceStatus {
    /// Free base tier.
    Free,
    /// Benefit is active under its recorded terms.
    Active,
    /// The source interval has expired.
    Expired,
    /// Benefit closure is in progress.
    Closing,
    /// Known qualification loss within a repair period; retained for the
    /// existing commerce projection, never emitted after immediate termination.
    RepairRequired,
    /// New paid resource admission is suspended.
    Suspended,
    /// Current supporting facts cannot be verified.
    Unverifiable,
}

/// Certified resource lease projection; validate beneficiary, revisions and expiry before use.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EntitlementView {
    /// Public record format version, independent of stable storage.
    pub schema: u16,
    /// Commerce canister authoritative for this order or lease.
    pub home_commerce: Principal,
    /// Product subject receiving the benefit.
    pub beneficiary: Beneficiary,
    /// Revision of business terms or qualification, independent of lease refreshes.
    pub business_revision: u64,
    /// Monotonic projection/lease revision, including refreshes.
    pub lease_revision: u64,
    /// Currently selected base contract, absent for Free.
    pub active_contract_id: Option<Hash>,
    /// Base-plan terms used for this projection.
    pub plan_snapshot: PlanVersion,
    /// Separately valid paid storage entitlements.
    pub addons: Vec<StorageAddon>,
    /// Combined currently applicable resource limits.
    pub effective_limits: ResourceLimits,
    /// Next known resource-limit transition in Unix milliseconds.
    pub next_limit_change_at_ms: Option<u64>,
    /// Contracts supporting this issued lease.
    pub lease_source_contract_ids: Vec<Hash>,
    /// Current resource-source lifecycle.
    pub source_status: SourceStatus,
    /// Qualification assessment supporting this projection.
    pub eligibility_status: Eligibility,
    /// Time the supporting qualification observation began, in Unix milliseconds.
    pub observed_at_ms: u64,
    /// Projection issuance time in Unix milliseconds.
    pub issued_at_ms: u64,
    /// Exclusive validity deadline in Unix milliseconds.
    pub valid_until_ms: u64,
    /// Known resource stop time in Unix milliseconds.
    pub effective_stop_at_ms: Option<u64>,
    /// Qualification repair deadline in Unix milliseconds, when applicable.
    /// PANDA terminates immediately, so this is currently always `None`.
    pub repair_deadline_ms: Option<u64>,
    /// Known service termination time in Unix milliseconds.
    pub service_terminated_at_ms: Option<u64>,
}

/// Contiguous half-open UTC millisecond interval weighted by a full-month quota.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MonthSegment {
    /// Inclusive segment start in Unix milliseconds.
    pub start_ms: u64,
    /// Exclusive segment end in Unix milliseconds.
    pub end_ms: u64,
    /// Full-month units applicable during this segment.
    pub monthly_units: u64,
    /// Contract supporting the segment, or None for Free.
    pub source_contract_id: Option<Hash>,
}

/// Versioned monthly quota calculation; retain prior segments when terms change.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MonthEntitlement {
    /// Product subject receiving the benefit.
    pub beneficiary: Beneficiary,
    /// YYYYMM in UTC.
    pub month_utc: u32,
    /// Revision of the retained monthly calculation.
    pub month_revision: u64,
    /// Revision of business terms or qualification, independent of lease refreshes.
    pub business_revision: u64,
    /// Versioned execution-cost weights.
    pub weights: ExecutionWeights,
    /// Contiguous quota segments retaining each change of rate or supporting contract.
    pub segments: Vec<MonthSegment>,
    /// Total monthly units, rounding down once after summing weighted durations.
    pub allowed_units: u64,
    /// Version of the monthly allowance algorithm.
    pub calculation_version: u16,
}

/// Consistent resource lease and monthly formal-execution allocation.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ExecutionEntitlement {
    /// Resource qualification and lease projection.
    pub view: EntitlementView,
    /// Monthly quota calculation matching this beneficiary.
    pub month: MonthEntitlement,
}

/// User-home reservation for one approved formal execution, not a bearer authorization.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CommercialReservation {
    /// Execution request identity reserved exactly once.
    pub reservation_id: Hash,
    /// UTC year and month encoded as YYYYMM.
    pub month_utc: u32,
    /// Weighted formal-execution units reserved for this request.
    pub units: u64,
    /// Execution weight version used for this accounting.
    pub weight_policy_version: u64,
    /// Revision of business terms or qualification, independent of lease refreshes.
    pub business_revision: u64,
    /// Monotonic projection/lease revision, including refreshes.
    pub lease_revision: u64,
    /// Exclusive validity deadline in Unix milliseconds.
    pub valid_until_ms: u64,
}

/// Monthly execution counters of one account; retrying an attestation does not charge again.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ExecutionUsage {
    /// Stable 12-byte dMsg account identity.
    pub account_id: crate::AccountId,
    /// UTC year and month encoded as YYYYMM.
    pub month_utc: u32,
    /// Revision of the retained monthly calculation.
    pub month_revision: u64,
    /// Revision of business terms or qualification, independent of lease refreshes.
    pub business_revision: u64,
    /// Monotonic projection/lease revision, including refreshes.
    pub lease_revision: u64,
    /// Execution weight version used for this accounting.
    pub weight_policy_version: u64,
    /// Total monthly units, rounding down once after summing weighted durations.
    pub allowed_units: u64,
    /// Units charged to attestations; each is charged when it commits.
    pub charged_units: u64,
    /// Exclusive validity deadline in Unix milliseconds.
    pub valid_until_ms: u64,
}
