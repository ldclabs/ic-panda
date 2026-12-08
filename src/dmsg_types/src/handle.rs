//! Canonical name ownership, registration charges, transfers and frozen imports.
//!
//! A handle is a mutable name pointing to a stable AccountId, not a login
//! Principal. Authorization and ledger charging are separate steps. Times are
//! Unix milliseconds and token amounts are integer ledger base units.
use crate::*;
use candid::{CandidType, Principal};
use icrc_ledger_types::icrc1::account::Account;
use serde::{Deserialize, Serialize};

/// Longest an account's authorization of a registration or legacy claim lasts.
pub const HANDLE_AUTHORIZATION_MS: u64 = MINUTE;
/// Longest an authorization of either side of a transfer lasts: one account
/// authorizes its side and hands the token over, and the other completes the
/// transfer within this time.
pub const TRANSFER_AUTHORIZATION_MS: u64 = 10 * MINUTE;

/// Name ownership operation authorized by an account.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum HandleAction {
    /// Register an available canonical name.
    Register,
    /// Propose transfer of an owned name.
    Transfer,
    /// Accept a proposed ownership transfer.
    AcceptTransfer,
    /// Claim a name reserved in a frozen legacy snapshot.
    ClaimLegacy,
}

/// Exact name operation authorized by the user home for the handle canister.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HandleIntent {
    /// Name registry responsible for this operation/deployment.
    pub handle_canister: Principal,
    /// Name ownership action being authorized.
    pub action: HandleAction,
    /// Stable 12-byte dMsg account identity; not a Principal or ledger account.
    pub account_id: AccountId,
    /// Recipient account for transfer-related operations, when required.
    pub target_account: Option<AccountId>,
    /// Canonical name: lowercase ASCII letters/digits/underscore, 1..19 bytes; no leading underscore.
    pub handle: String,
    /// Current record version required for compare-and-swap.
    pub expected_version: u64,
    /// Idempotency identifier; reuse only with identical operation parameters.
    pub op_id: OpId,
    /// Commitment to action-specific terms, including charge terms when applicable.
    pub terms_digest: Hash,
}

/// Name registry deployment, ledger and pending-operation limits.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HandleInit {
    /// Deployment domain of the user homes' account-ID allocators.
    pub environment: Environment,
    /// Account issuer namespace shared by the user homes.
    pub issuer_namespace: String,
    /// User homes whose allocated accounts authorize name operations; each
    /// account ID carries its home's allocator fingerprint. Append-only. This
    /// is the authoritative home list clients route accounts with.
    pub user_homes: Vec<Principal>,
    /// Subset of `user_homes` currently accepting new accounts; clients pick
    /// one at random. Governance replaces the whole list.
    pub registration_homes: Vec<Principal>,
    /// ICRC ledger canister for all amounts in this contract.
    pub ledger: Principal,
    /// Configured network fee in ledger base units.
    pub ledger_fee: u128,
    /// Account receiving registration charges directly; never this canister.
    /// Governance replaces it; each operation keeps the account it began with.
    #[serde(with = "crate::account::account_cbor")]
    pub revenue: Account,
    /// Maximum pending name operations allowed by this registry.
    pub max_pending: u32,
    /// Fixed SNS governance caller allowed, besides controllers, to run administrative operations.
    pub governance: Principal,
}

/// Manifest committing to frozen legacy name ownership for import.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LegacySnapshot {
    /// Legacy registry that produced the frozen snapshot.
    pub source_canister: Principal,
    /// Identifier of the frozen import snapshot.
    pub snapshot_id: Hash,
    /// Legacy state version at the write freeze.
    pub freeze_version: u64,
    /// Digest of the latest committed ownership event.
    pub event_tip: Hash,
    /// Number of name entries committed by the snapshot.
    pub count: u64,
    /// Commitment to the complete frozen name entries.
    pub entries_digest: Hash,
}

/// Frozen name claim; ambiguous ownership is quarantined for resolution.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LegacyReservation {
    /// Canonical name: lowercase ASCII letters/digits/underscore, 1..19 bytes; no leading underscore.
    pub handle: String,
    /// Owner Principal captured at the legacy freeze.
    pub legacy_owner: Principal,
    /// Legacy name-account Principal, if the name used one.
    pub legacy_name_principal: Option<Principal>,
    /// Frozen administrator principals, never ordinary delegators. Empty means
    /// an ambiguous name-account owner stays quarantined.
    pub frozen_admins: Vec<Principal>,
    /// Whether ambiguous ownership prevents ordinary claim activation.
    pub quarantined: bool,
}

/// Current canonical name ownership and event-chain tip.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HandleRecord {
    /// Canonical name: lowercase ASCII letters/digits/underscore, 1..19 bytes; no leading underscore.
    pub handle: String,
    /// Registration spelling for display; absent in pre-casing records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_handle: Option<String>,
    /// Stable dMsg account that currently owns the name.
    pub owner_account: AccountId,
    /// Revision of this record/authorization, used for stale-state checks.
    pub version: u64,
    /// Digest of the latest committed ownership event.
    pub event_tip: Hash,
}

/// Append-only ownership event linked to its predecessor by digest.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HandleEvent {
    /// Monotonic sequence number in this operation/event stream.
    pub sequence: u64,
    /// Digest of the preceding ownership event.
    pub previous: Hash,
    /// Canonical name: lowercase ASCII letters/digits/underscore, 1..19 bytes; no leading underscore.
    pub handle: String,
    /// Previous owner account; None when assigning an unowned name.
    pub from: Option<AccountId>,
    /// Account receiving ownership of this name.
    pub to: AccountId,
    /// Revision of this record/authorization, used for stale-state checks.
    pub version: u64,
    /// Ownership change time in Unix milliseconds.
    pub at: u64,
    /// Frozen snapshot commitment associated with the event.
    pub legacy_snapshot: Hash,
}

/// Authorized name intent and fixed ledger charge terms.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Registration {
    /// Account-authorized name operation.
    pub intent: HandleIntent,
    /// ICRC account whose allowance funds the registration charge.
    #[serde(with = "crate::account::account_cbor")]
    pub payer: Account,
    /// Ledger network fee in integer base units.
    pub fee: u128,
    /// Original spelling, bound by the account-authorized registration terms.
    /// Its lowercase form must equal intent.handle. None preserves the v1 terms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_handle: Option<String>,
}

/// Registration charge/commit lifecycle. Unknown charges require reconciliation.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum HandlePhase {
    /// Name and account are locked while the ledger charge is in flight.
    Charging,
    /// Ledger charge may have succeeded; reconcile before another charge.
    ChargeUnknown,
    /// Name ownership change is committed.
    Committed,
    /// The charge definitively did not execute; a new operation is required.
    Rejected {
        /// Ledger rejection or nonexecution diagnostic, retained for recovery.
        reason: String,
    },
}

/// Query view of a name registration and its ledger charge.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HandleOperation {
    /// Fixed registration intent and payment terms.
    pub registration: Registration,
    /// Domain-separated commitment to this operation and its parameters.
    pub digest: Hash,
    /// Current registration lifecycle phase.
    pub phase: HandlePhase,
    /// Ledger transfer amount in base units, excluding registration.fee.
    pub amount: u128,
    /// Account receiving the charge: the registry's revenue account when the
    /// operation began.
    #[serde(with = "crate::account::account_cbor")]
    pub payee: Account,
    /// Creation time in Unix milliseconds, also the ledger `created_at_time`.
    pub created_at: u64,
    /// Fixed 32-byte ledger memo used for transfer correlation/deduplication.
    pub memo: Hash,
    /// Confirmed ledger transaction index, if known.
    pub ledger_block: Option<u64>,
}

/// Progress of the restricted legacy name import process.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SnapshotProgress {
    /// Frozen import manifest, or None before an import begins.
    pub snapshot: Option<LegacySnapshot>,
    /// Number of frozen entries imported so far.
    pub imported: u64,
    /// Running commitment to the imported entry sequence.
    pub rolling_digest: Hash,
    /// Last imported canonical name, for ordered continuation.
    pub last_handle: Option<String>,
    /// Whether the imported snapshot has been finalized.
    pub sealed: bool,
}

/// One hour expressed in milliseconds.
const HOUR_MS: u64 = 60 * MINUTE;

/// Default maximum simultaneously active names plus pending charges (100M).
pub const DEFAULT_HANDLE_MAX_ACTIVE_NAMES: u64 = 100_000_000;
/// Hard ceiling on governance-configured `max_active_names` (500M).
pub const MAX_HANDLE_ACTIVE_NAMES_LIMIT: u64 = 500_000_000;
/// Default maximum concurrent pending ledger charges.
pub const DEFAULT_HANDLE_MAX_PENDING: u32 = 1_000;
/// Hard ceiling on governance-configured `max_pending`.
pub const MAX_HANDLE_PENDING_LIMIT: u32 = 100_000;
/// Default liquid cycle reserve kept before accepting new write operations (10B cycles).
pub const DEFAULT_HANDLE_MIN_LIQUID_CYCLES: u128 = 10_000_000_000;
/// Hard ceiling on `min_liquid_cycles` (100T cycles).
pub const MAX_HANDLE_MIN_LIQUID_CYCLES: u128 = 100_000_000_000_000;
/// Default retention for `Committed` registration operations in `OPS` (7 days).
pub const DEFAULT_HANDLE_OP_RETENTION_MS: u64 = 7 * DAY;
/// Minimum retention for `Committed` registration operations (1 hour).
pub const MIN_HANDLE_OP_RETENTION_MS: u64 = HOUR_MS;
/// Maximum retention for `Committed` registration operations (90 days).
pub const MAX_HANDLE_OP_RETENTION_MS: u64 = 90 * DAY;
/// Default retention for `Rejected` registration operations in `OPS` (24 hours).
pub const DEFAULT_HANDLE_REJECTED_OP_RETENTION_MS: u64 = DAY;
/// Minimum retention for `Rejected` registration operations (10 minutes).
pub const MIN_HANDLE_REJECTED_OP_RETENTION_MS: u64 = 10 * MINUTE;
/// Maximum retention for `Rejected` registration operations (30 days).
pub const MAX_HANDLE_REJECTED_OP_RETENTION_MS: u64 = 30 * DAY;
/// Default retention for `ClaimLegacy` and `Transfer` replay receipts (7 days).
pub const DEFAULT_HANDLE_OWNERSHIP_RETENTION_MS: u64 = 7 * DAY;
/// Minimum age before governance may retire an unresolved `ChargeUnknown` op (25 hours,
/// strictly past the standard 24-hour DFINITY ICRC ledger deduplication window plus drift).
pub const MIN_HANDLE_UNKNOWN_RETIRE_AFTER_MS: u64 = 25 * HOUR_MS;
/// Default age before governance may retire an unresolved `ChargeUnknown` op (7 days).
pub const DEFAULT_HANDLE_UNKNOWN_RETIRE_AFTER_MS: u64 = 7 * DAY;
/// Maximum age threshold for `unknown_retire_after_ms` (90 days).
pub const MAX_HANDLE_UNKNOWN_RETIRE_AFTER_MS: u64 = 90 * DAY;
/// Default rolling retention window for on-chain ownership events (1M most recent; `0` keeps all).
pub const DEFAULT_HANDLE_MAX_RETAINED_EVENTS: u64 = 1_000_000;
/// Hard ceiling on `max_retained_events` (500M).
pub const MAX_HANDLE_RETAINED_EVENTS_LIMIT: u64 = 500_000_000;
/// Default maximum concurrent outbound authorization checks to user homes.
pub const DEFAULT_HANDLE_MAX_INFLIGHT_AUTH: u32 = 256;
/// Hard ceiling on `max_inflight_auth`.
pub const MAX_HANDLE_INFLIGHT_AUTH_LIMIT: u32 = 10_000;
/// Default global authorization-check failures permitted per UTC minute (`0` pauses auth calls).
pub const DEFAULT_HANDLE_AUTH_FAILURES_PER_MINUTE: u32 = 120;
/// Hard ceiling on `auth_failures_per_minute`.
pub const MAX_HANDLE_AUTH_FAILURES_PER_MINUTE: u32 = 100_000;
/// Default rejected registrations permitted per account per UTC day (`0` pauses new registrations).
pub const DEFAULT_HANDLE_ACCOUNT_DAILY_REG_FAILURES: u32 = 16;
/// Hard ceiling on `account_daily_registration_failures`.
pub const MAX_HANDLE_ACCOUNT_DAILY_REG_FAILURES: u32 = 1_000;
/// Default ownership transfers permitted per source account per UTC day (`0` pauses transfers).
pub const DEFAULT_HANDLE_ACCOUNT_DAILY_TRANSFERS: u32 = 32;
/// Hard ceiling on `account_daily_transfers`.
pub const MAX_HANDLE_ACCOUNT_DAILY_TRANSFERS: u32 = 10_000;
/// Maximum per-handle transfer cooldown (7 days).
pub const MAX_HANDLE_TRANSFER_COOLDOWN_MS: u64 = 7 * DAY;
/// Default per-operation retry cooldown on `commit_handle` and `reconcile_handle_charge` (5 seconds).
pub const DEFAULT_HANDLE_OP_RETRY_COOLDOWN_MS: u64 = 5 * SECOND;
/// Maximum per-operation retry cooldown (1 hour).
pub const MAX_HANDLE_OP_RETRY_COOLDOWN_MS: u64 = HOUR_MS;
/// Default per-bucket active-name cap guarding against adversarial hash-bucket grinding.
pub const DEFAULT_HANDLE_MAX_BUCKET_NAMES: u32 = 1_024;
/// Minimum non-zero `max_bucket_names`.
pub const MIN_HANDLE_MAX_BUCKET_NAMES: u32 = 64;
/// Maximum `max_bucket_names`.
pub const MAX_HANDLE_MAX_BUCKET_NAMES: u32 = 100_000;

/// Governance-configurable capacity, TTL retention, cycle headroom and rate limits
/// for `dmsg_handle`.
///
/// Setting `paused = true` halts new registrations, legacy claims and transfers
/// while continuing to allow `commit_handle`, `reconcile_handle_charge` and replays.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HandleLimits {
    /// Maximum active names plus pending charges (`0` pauses additions; max `500_000_000`).
    pub max_active_names: u64,
    /// Maximum concurrent pending ledger charges (`0` pauses new registrations; max `100_000`).
    pub max_pending: u32,
    /// Minimum liquid cycle balance required to start new writes (`0` disables; max `100T`).
    pub min_liquid_cycles: u128,
    /// Emergency pause for new registrations, legacy claims and transfers.
    pub paused: bool,
    /// Retention for `Committed` registration operations in `OPS` (`1h..=90d`).
    pub op_retention_ms: u64,
    /// Retention for `Rejected` registration operations in `OPS` (`10m..=30d`).
    pub rejected_op_retention_ms: u64,
    /// Retention for `ClaimLegacy` and `Transfer` replay receipts (`1h..=90d`).
    pub ownership_retention_ms: u64,
    /// Minimum age before `admin_retire_unknown` may retire an unresolved charge (`25h..=90d`).
    pub unknown_retire_after_ms: u64,
    /// Rolling cap on retained on-chain ownership events (`0` retains all; max `500_000_000`).
    pub max_retained_events: u64,
    /// Maximum concurrent outbound authorization calls to user homes (`1..=10_000`).
    pub max_inflight_auth: u32,
    /// Global authorization failures permitted per UTC minute (`0` pauses; max `100_000`).
    pub auth_failures_per_minute: u32,
    /// Rejected registration charges permitted per account per UTC day (`0` pauses; max `1_000`).
    pub account_daily_registration_failures: u32,
    /// Ownership transfers permitted per source account per UTC day (`0` pauses; max `10_000`).
    pub account_daily_transfers: u32,
    /// Optional per-handle cooldown between transfers in milliseconds (`0` disables; max `7d`).
    pub handle_transfer_cooldown_ms: u64,
    /// Per-operation cooldown between failed/repeat `commit_handle` or `reconcile_handle_charge` attempts (`0` disables; max `1h`).
    pub op_retry_cooldown_ms: u64,
    /// Maximum active names allowed in a single certification bucket (`0` disables; otherwise `64..=100_000`).
    pub max_bucket_names: u32,
}

impl Default for HandleLimits {
    fn default() -> Self {
        Self {
            max_active_names: DEFAULT_HANDLE_MAX_ACTIVE_NAMES,
            max_pending: DEFAULT_HANDLE_MAX_PENDING,
            min_liquid_cycles: DEFAULT_HANDLE_MIN_LIQUID_CYCLES,
            paused: false,
            op_retention_ms: DEFAULT_HANDLE_OP_RETENTION_MS,
            rejected_op_retention_ms: DEFAULT_HANDLE_REJECTED_OP_RETENTION_MS,
            ownership_retention_ms: DEFAULT_HANDLE_OWNERSHIP_RETENTION_MS,
            unknown_retire_after_ms: DEFAULT_HANDLE_UNKNOWN_RETIRE_AFTER_MS,
            max_retained_events: DEFAULT_HANDLE_MAX_RETAINED_EVENTS,
            max_inflight_auth: DEFAULT_HANDLE_MAX_INFLIGHT_AUTH,
            auth_failures_per_minute: DEFAULT_HANDLE_AUTH_FAILURES_PER_MINUTE,
            account_daily_registration_failures: DEFAULT_HANDLE_ACCOUNT_DAILY_REG_FAILURES,
            account_daily_transfers: DEFAULT_HANDLE_ACCOUNT_DAILY_TRANSFERS,
            handle_transfer_cooldown_ms: 0,
            op_retry_cooldown_ms: DEFAULT_HANDLE_OP_RETRY_COOLDOWN_MS,
            max_bucket_names: DEFAULT_HANDLE_MAX_BUCKET_NAMES,
        }
    }
}

/// Active governance policy snapshot of `dmsg_handle`.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HandlePolicy {
    /// Stable storage layout schema version.
    pub schema: u16,
    /// Active capacity, retention, cycle and rate limits.
    pub limits: HandleLimits,
    /// Registered user homes currently paused by governance.
    pub paused_homes: Vec<Principal>,
    /// Whether an in-place stable-storage migration still has remaining batches.
    pub migration_pending: bool,
}

/// Live capacity, storage, migration and cycle counters of `dmsg_handle`.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HandleStats {
    /// Stable storage layout schema version.
    pub schema: u16,
    /// Total active canonical names across v2 and any unmigrated legacy map.
    pub active_names: u64,
    /// Active names still waiting in legacy `memory(1)` for background migration.
    pub legacy_names_pending: u64,
    /// Entries in the active owner-to-handle index.
    pub owners: u64,
    /// Imported frozen legacy name reservations.
    pub legacy_reservations: u64,
    /// Retained registration charge operations in `OPS`.
    pub ops: u64,
    /// Active pending name locks.
    pub locks: u64,
    /// Active pending account locks.
    pub active_accounts: u64,
    /// Retained claim/transfer replay receipts in `OWNERSHIP`.
    pub ownership_receipts: u64,
    /// Scheduled TTL expiration markers in `EXPIRY`.
    pub expiry_entries: u64,
    /// Cumulative monotonic ownership event count (next sequence number).
    pub events_total: u64,
    /// Ownership events currently retained on chain (`events_total - events_floor`).
    pub events_retained: u64,
    /// Lowest ownership event sequence not yet evicted by the rolling window.
    pub events_floor: u64,
    /// Durable count of unresolved `Charging` / `ChargeUnknown` operations.
    pub pending: u32,
    /// Live in-flight ledger charge / retry / reconcile guards on this instance.
    pub live_charges: u32,
    /// Live in-flight outbound `consume_*` calls on this instance.
    pub inflight_auth: u32,
    /// Number of registered user homes.
    pub user_homes: u32,
    /// Number of user homes accepting new account registrations.
    pub registration_homes: u32,
    /// Registered user homes currently paused by governance.
    pub paused_homes: Vec<Principal>,
    /// Whether an in-place stable-storage migration still has remaining batches.
    pub migration_pending: bool,
    /// Cumulative terminal registration operations pruned by TTL.
    pub pruned_ops: u64,
    /// Cumulative ownership replay receipts pruned by TTL.
    pub pruned_ownership: u64,
    /// Cumulative ownership events evicted by the rolling cap.
    pub pruned_events: u64,
    /// Cumulative unresolved charges retired via `admin_retire_unknown`.
    pub retired_unknown: u64,
    /// Failed outbound authorization checks counted in the current UTC minute.
    pub auth_failures_current_minute: u32,
    /// Total allocated stable memory in 64 KiB Wasm pages.
    pub stable_pages: u64,
    /// Current canister cycle balance.
    pub cycle_balance: u128,
    /// Current liquid (spendable) canister cycle balance.
    pub liquid_cycles: u128,
}

/// Summary returned by `prune_handle_history`.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HandlePruneReport {
    /// Expired `OPS` entries removed in this call.
    pub pruned_ops: u64,
    /// Expired `OWNERSHIP` receipts removed in this call.
    pub pruned_ownership: u64,
    /// Oldest ownership events evicted by `max_retained_events` in this call.
    pub pruned_events: u64,
    /// Remaining markers in `EXPIRY`.
    pub remaining_expiry: u64,
    /// Remaining retained events on chain.
    pub remaining_events: u64,
    /// Whether this call also ran a background migration batch.
    pub migrated_step: bool,
    /// Whether migration work still remains after this call.
    pub migration_pending: bool,
}
