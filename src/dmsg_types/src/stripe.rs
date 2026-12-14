//! Stripe subscription facts submitted by governed verification services.
//! Checkout callbacks and client redirects never grant rights; entitlements
//! follow verified Stripe API observations applied to `dmsg_commerce`.
use crate::{Hash, billing::PlanId, membership::Beneficiary};
use candid::{CandidType, Principal};
use serde::{Deserialize, Serialize};

/// Stripe Live and Test modes are isolated independently of business staging.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum StripeEnvironment {
    /// A real Stripe live-mode subscription.
    Live,
    /// A Stripe test-mode subscription.
    Test,
}

/// Recurring billing cadence configured on the Stripe Price.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum StripeInterval {
    /// Annual recurring subscription.
    Year,
    /// Monthly recurring subscription (reserved for future phases).
    Month,
}

/// Entitlement granted by a governed Stripe Price mapping.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum StripeProductKind {
    /// Auto-renewing base membership tier.
    Plan {
        /// Governed dMsg plan tier.
        plan: PlanId,
        /// Recurring billing interval of the mapped Stripe Price.
        interval: StripeInterval,
    },
    /// Reserved for future one-time storage add-ons bound to a base contract.
    Storage {
        /// Governed dMsg storage product identifier.
        product: Hash,
    },
}

/// One governed Stripe Price mapping. Price IDs never infer a dMsg tier by name.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StripeProduct {
    /// Exact Stripe Price identifier (e.g. `price_...`).
    pub price_id: String,
    /// Entitlement controlled by governance.
    pub kind: StripeProductKind,
    /// Disabling new purchases retains verification of existing subscriptions.
    pub enabled: bool,
}

/// Independent Stripe admission policy; App Store and Google Play verifiers are
/// never implicitly admitted.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StripeConfig {
    /// Authorized Stripe verification service principals.
    pub verifiers: Vec<Principal>,
    /// Primary Stripe environment (`Live` in production).
    pub environment: StripeEnvironment,
    /// Explicit opt-in for isolated test-mode subscriptions on a live instance.
    pub accept_test: bool,
    /// Governed Stripe Price mappings.
    pub products: Vec<StripeProduct>,
}

impl StripeConfig {
    /// Whether a newly submitted subscription may enter this environment.
    pub fn accepts(&self, environment: &StripeEnvironment) -> bool {
        self.environment == *environment
            || (self.environment == StripeEnvironment::Live
                && *environment == StripeEnvironment::Test
                && self.accept_test)
    }
}

/// Current Stripe subscription state observed from the Stripe API.
/// Scheduled cancellation (`cancel_at_period_end`) remains `Active` until the
/// paid period ends.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum StripeState {
    /// Subscription is paid and active.
    Active,
    /// Renewal payment failed; Stripe Smart Retries are running within grace.
    PastDue,
    /// Retries exhausted and subscription is unpaid; rights suspended.
    Unpaid,
    /// Subscription is paused; rights suspended.
    Paused,
    /// Subscription ended or was canceled immediately.
    Canceled,
    /// Current period was fully refunded or placed under chargeback dispute.
    Revoked,
}

/// Verified Stripe subscription observation submitted by a governed verifier.
/// Raw Stripe subscription and customer identifiers remain off-chain.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StripeTransaction {
    /// Exact entitlement beneficiary bound when the subscription was created.
    pub beneficiary: Beneficiary,
    /// Domain-separated hash of `(environment, stripe_subscription_id)`.
    pub subscription_hash: Hash,
    /// Exact Stripe Price ID observed on `subscription.items.data[0].price.id`.
    pub price_id: String,
    /// Stripe Live or Test environment.
    pub environment: StripeEnvironment,
    /// Current verified subscription state.
    pub state: StripeState,
    /// Billing period anchor (`items.data[0].current_period_start * 1000`).
    pub term_starts_at_ms: u64,
    /// Inclusive start of this contract segment (equals `term_starts_at_ms` for
    /// new periods, or the upgrade timestamp for mid-period upgrades).
    pub starts_at_ms: u64,
    /// Exclusive end of this billing period (`items.data[0].current_period_end * 1000`).
    pub expires_at_ms: u64,
    /// Immediate cancellation, full refund or dispute timestamp when applicable.
    pub revoked_at_ms: Option<u64>,
    /// Start of the `PastDue` window, used for the hard grace ceiling.
    pub past_due_since_ms: Option<u64>,
    /// Reserved for future storage add-ons bound to a base contract.
    pub base_contract_id: Option<Hash>,
    /// Monotonic durable observation revision assigned per subscription.
    pub revision: u64,
    /// Timestamp when the verifier read live state from the Stripe API.
    pub checked_at_ms: u64,
}

/// Authority-side reconciliation receipt, readable only by configured verifiers.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StripeReceipt {
    /// Stable contract/transaction identity for this segment.
    pub transaction_id: Hash,
    /// Original immutable recipient.
    pub beneficiary: Beneficiary,
    /// Last accepted verifier observation revision.
    pub revision: u64,
    /// Last authoritative Stripe API check timestamp.
    pub checked_at_ms: u64,
    /// Whether this receipt has delivered an entitlement.
    pub delivered: bool,
    /// Current observed Stripe state.
    pub state: StripeState,
    /// Current billing period expiry.
    pub expires_at_ms: u64,
}
