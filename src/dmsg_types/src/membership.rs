//! `membership/1`: product-neutral PANDA qualification and durable benefit decisions.
//! All business timestamps are UTC Unix milliseconds; intervals are [start, end).
//! Constructing or decoding these records performs no validation or authorization.
use crate::Environment;
use candid::{CandidType, Principal};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

/// Product, authority and opaque subject binding; decoding does not establish control.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Beneficiary {
    /// Product identifier within this protocol.
    pub product_id: String,
    /// Canister authoritative for the beneficiary subject.
    pub authority_canister: Principal,
    /// Registered schema identifying how to interpret subject_bytes.
    pub subject_schema: String,
    /// Opaque subject bytes in the registered schema.
    pub subject_bytes: ByteBuf,
}

/// Shared qualification service deployment and admission limits.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MembershipInit {
    /// Deployment separation.
    pub environment: Environment,
    /// PANDA SNS governance and this service's governance authority.
    pub governance: Principal,
    /// Pinned SNS root.
    pub sns_root: Principal,
    /// Pinned eight-decimal PANDA ledger.
    pub panda_ledger: Principal,
}

/// Record counts and resources of the membership canister, read against
/// `PandaServiceConfig` to see how much admission headroom remains.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MembershipStats {
    /// Claims occupying a neuron, including unresolved Apply; counted against `max_claims`.
    pub live_claims: u64,
    /// Complete records, live or retained after a terminal state.
    pub full_claims: u64,
    /// Compacted operations whose claim ID stays reserved (permanent and expirable pre-Apply).
    pub tombstones: u64,
    /// Stable memory in 64 KiB pages.
    pub stable_pages: u64,
    /// Cycle balance.
    pub cycles: u128,
}

/// Governed operational limits for the membership canister beyond `PandaServiceConfig`.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MembershipLimits {
    /// Per-actor per-minute share for authorization, activation, and product budgets.
    pub actor_calls_per_minute: u32,
    /// Per-actor per-minute share for direct SNS neuron qualification reads.
    pub actor_qualifications_per_minute: u32,
    /// Per-minute qualification calls reserved exclusively for `Active` claim lease renewals.
    pub reserved_active_qualifications: u32,
    /// Global concurrent in-flight authorization flows (`quote`/`request`/`advance`/`apply`).
    pub max_inflight_authorizations: u32,
    /// Global concurrent in-flight SNS `get_neuron` qualification calls.
    pub max_inflight_qualifications: u32,
    /// Global concurrent in-flight product adapter calls.
    pub max_inflight_product_calls: u32,
    /// Hard ceiling on simultaneously retained complete claim records.
    pub max_full_claims: u64,
    /// Hard ceiling on complete records plus retained tombstones.
    pub max_operations: u64,
    /// Retention duration (in ms) after compaction for pre-`Applying` tombstones (`Cancelled` or pre-Apply `Rejected`).
    pub pre_apply_tombstone_ttl_ms: u64,
    /// Minimum cooldown (in ms) before retrying a failed SNS configuration verification.
    pub sns_failure_cooldown_ms: u64,
    /// Whether routine `Active`/`Eligible` lease renewals rewrite the certified Merkle leaf.
    pub certify_lease_renewals: bool,
}

impl Default for MembershipLimits {
    fn default() -> Self {
        Self {
            actor_calls_per_minute: 10,
            actor_qualifications_per_minute: 10,
            reserved_active_qualifications: 100,
            max_inflight_authorizations: 128,
            max_inflight_qualifications: 128,
            max_inflight_product_calls: 128,
            max_full_claims: 5_000_000,
            max_operations: 100_000_000,
            pre_apply_tombstone_ttl_ms: 90 * crate::DAY,
            sns_failure_cooldown_ms: 15 * crate::SECOND,
            certify_lease_renewals: false,
        }
    }
}

/// Read-only operational snapshot returned by `membership_policy`.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MembershipPolicy {
    /// Immutable initialization pins.
    pub init: MembershipInit,
    /// Configured service limits and home-to-commerce map, if set.
    pub service: Option<crate::integration_membership::PandaServiceConfig>,
    /// Extended operational limits.
    pub limits: MembershipLimits,
    /// Whether new quotes, applications, and activations are globally paused.
    pub paused: bool,
    /// Individual user homes paused for new admissions.
    pub paused_homes: Vec<Principal>,
    /// Whether the last SNS configuration check succeeded.
    pub sns_verified: bool,
    /// Timestamp of the last successful SNS configuration check (Unix ms).
    pub sns_verified_at_ms: u64,
    /// Whether the stored SNS verification is fresh at query time.
    pub sns_fresh: bool,
    /// Current UTC hour bucket for `applications_in_hour`.
    pub application_hour: u64,
    /// Accepted applications written during `application_hour`.
    pub applications_in_hour: u64,
    /// Active stable memory schema version.
    pub schema: u16,
    /// Whether incremental background schema migration is still running.
    pub migration_pending: bool,
    /// Post-`Applying` tombstones retained permanently.
    pub permanent_tombstones: u64,
    /// Pre-`Applying` tombstones awaiting TTL expiry.
    pub expirable_tombstones: u64,
    /// Earliest scheduled expiry, retention compaction, or tombstone expiry (Unix ms).
    pub next_sweep_at_ms: Option<u64>,
    /// Total immutable rate policies retained in archive (active + superseded).
    pub policy_archive_count: u64,
}

/// Qualification observation; unverifiable is distinct from known ineligibility.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Eligibility {
    /// Known to satisfy the fixed qualification policy.
    Eligible,
    /// Known not to satisfy the policy.
    Ineligible,
    /// Current supporting facts cannot be verified.
    Unverifiable,
}
