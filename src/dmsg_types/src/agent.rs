//! Agent Delegation 1.0 principal hosting: self-held controller keys and the
//! principal state published by the directory.
//!
//! A dMsg account may enable an Agent Delegation principal at
//! `principal_origin/<account_id>`. Its controllers are Ed25519 keys the
//! client generates and keeps in its vault; registration proves possession of
//! the private key, and delegation events are signed locally. The user home is
//! authoritative for controller changes; the directory only publishes the
//! resulting principal document. Delegation credentials are held by the
//! delegation service, which enforces the published ceilings.
//! Times are Unix milliseconds.
use crate::*;
use candid::{CandidType, Principal};
use serde::{Deserialize, Serialize};

/// Agent Delegation protocol identifier used in events and documents.
pub const AGENT_DELEGATION_PROTOCOL: &str = "agent-delegation/1.0";
/// Maximum current (unretired) controllers per principal (8).
pub const MAX_CURRENT_CONTROLLERS: usize = 8;
/// Maximum controller records, current and retired, per principal (32).
/// Retired records are never deleted, so this is also the controller generation limit.
pub const MAX_CONTROLLER_RECORDS: usize = 32;

/// Display type of a principal; it grants no authority.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum PrincipalType {
    /// A natural person.
    Person,
    /// A company or other legal organization.
    Organization,
    /// A team inside or across organizations.
    Team,
    /// A project.
    Project,
    /// Any other non-agent subject.
    Other,
}

/// Delegation ceiling of a controller, immutable once published.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum DelegationAuthority {
    /// `"*"`: any explicit scopes and audiences, and management of every credential
    /// of this principal. Always an explicit owner choice.
    Unrestricted,
    /// Only the listed exact scopes and relying-party audiences, and management of
    /// only the credentials whose scopes and audiences all fall within these lists.
    /// Both lists are nonempty.
    Restricted {
        /// Exact scope strings; no wildcard, prefix or hierarchy.
        scopes: Vec<String>,
        /// Relying-party origins or Agent IDs, matched exactly.
        audiences: Vec<String>,
    },
}

/// Controller record. The key is generated and held by the owner's client;
/// key, `valid_from` and `delegation` never change.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HostedController {
    /// Positive controller generation, allocated once and never reused.
    pub generation: u32,
    /// Raw Ed25519 public key of this generation; the Agent ID encodes it.
    pub public_key: Hash,
    /// Optional display label; the only field that may change.
    pub name: Option<String>,
    /// Binding start (inclusive): the user-home commit time.
    pub valid_from: u64,
    /// Delegation ceiling of this key.
    pub delegation: DelegationAuthority,
    /// Binding end (exclusive) once retired; None while current.
    pub retired_at: Option<u64>,
    /// Earliest untrusted signature time after compromise; requires retirement.
    pub invalid_from: Option<u64>,
}

/// Account principal state published by the directory.
/// `version` and `updated_at` both increase strictly on every change.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PrincipalState {
    /// Display type of the principal.
    pub principal_type: PrincipalType,
    /// Canonical JSON of the editable PrincipalDocument members. The directory
    /// derives identity, controllers, aliases, protocol and publication time.
    pub metadata: serde_bytes::ByteBuf,
    /// Current and retired controllers in generation order.
    pub controllers: Vec<HostedController>,
    /// Publication version; the directory rejects rollback.
    pub version: u64,
    /// Document `updated_at`: `max(now, previous + 1)` on every change.
    pub updated_at: u64,
}

/// Directory publication input. An optional metadata field keeps schema-14
/// homes callable during a rolling upgrade; new homes send the field directly.
#[derive(CandidType, Deserialize)]
pub struct PrincipalPublicationInput {
    /// Display type selected by the account home.
    pub principal_type: PrincipalType,
    /// Editable JSON members, absent in publications from schema-14 homes.
    pub metadata: Option<serde_bytes::ByteBuf>,
    /// Current and retired controllers in generation order.
    pub controllers: Vec<HostedController>,
    /// Monotonic publication version.
    pub version: u64,
    /// Monotonic document timestamp in milliseconds.
    pub updated_at: u64,
}

impl From<PrincipalPublicationInput> for PrincipalState {
    fn from(input: PrincipalPublicationInput) -> Self {
        Self {
            principal_type: input.principal_type,
            metadata: input.metadata.unwrap_or_else(|| b"{}".to_vec().into()),
            controllers: input.controllers,
            version: input.version,
            updated_at: input.updated_at,
        }
    }
}

/// Owner view of a principal, including publication state.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PrincipalInfo {
    /// Canonical principal URL `principal_origin/<account_id>`.
    pub principal_id: String,
    /// Current authoritative state in the user home.
    pub state: PrincipalState,
    /// Highest version the directory confirmed; the change is live only when it equals `state.version`.
    pub published_version: u64,
}

/// Directory deployment configuration. The principal origin and document
/// fields are permanent; governance may append user homes and replace the
/// custom domains.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DirectoryInit {
    /// Deployment domain; also part of each home's account-ID allocator fingerprint.
    pub environment: Environment,
    /// Account issuer namespace shared by the user homes.
    pub issuer_namespace: String,
    /// User homes allowed to publish accounts whose IDs they allocated;
    /// each account ID carries its home's allocator fingerprint. Append-only.
    pub user_homes: Vec<Principal>,
    /// HTTPS origin of principal IDs, such as `https://id.dmsg.net`.
    pub principal_origin: String,
    /// Controller `source` origin, such as `https://dmsg.net`.
    pub controller_source: String,
    /// Origin of the authoritative delegation service written into every
    /// document: the relay's API origin, such as `https://api.dmsg.net`.
    pub delegation_service: String,
    /// Prefix of the public profile link, such as `https://dmsg.net/`.
    pub profile_url_prefix: String,
    /// Custom domains served at `/.well-known/ic-domains`.
    pub custom_domains: Vec<String>,
    /// Fixed SNS governance caller allowed, besides controllers, to run administrative operations.
    pub governance: Principal,
}

/// Directory publication summary for one account.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Publication {
    /// Canonical principal URL of the account.
    pub principal_id: String,
    /// User home that published the account.
    pub home_user: Principal,
    /// Published principal-state version.
    pub version: u64,
    /// Published document `updated_at`.
    pub updated_at: u64,
    /// SHA-256 of the exact published JSON document bytes.
    pub document_digest: Hash,
}

/// Default maximum published accounts shared across all configured user homes (50,000,000).
pub const DEFAULT_DIRECTORY_MAX_PUBLICATIONS: u64 = 50_000_000;
/// Upper bound on governance-configured `max_publications` (500,000,000).
pub const MAX_DIRECTORY_PUBLICATIONS: u64 = 500_000_000;
/// Default minimum liquid cycle reserve required before a non-idempotent publish (10B cycles).
pub const DEFAULT_DIRECTORY_MIN_LIQUID_CYCLES: u128 = 10_000_000_000;
/// Upper bound on governance-configured `min_liquid_cycles` (100T cycles).
pub const MAX_DIRECTORY_MIN_LIQUID_CYCLES: u128 = 100_000_000_000_000;

/// Governance-configurable directory capacity and cycle-reserve guards.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DirectoryLimits {
    /// Maximum published accounts across all homes (`0` pauses new accounts while still
    /// allowing updates to already-published accounts; max `500_000_000`).
    pub max_publications: u64,
    /// Minimum liquid cycle balance required to accept a new write (`0` disables the check).
    pub min_liquid_cycles: u128,
}

impl Default for DirectoryLimits {
    fn default() -> Self {
        Self {
            max_publications: DEFAULT_DIRECTORY_MAX_PUBLICATIONS,
            min_liquid_cycles: DEFAULT_DIRECTORY_MIN_LIQUID_CYCLES,
        }
    }
}

/// Active directory governance policy and background maintenance state.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DirectoryPolicy {
    /// Stable storage schema version currently active.
    pub schema: u16,
    /// Capacity and liquid-cycle admission limits.
    pub limits: DirectoryLimits,
    /// Registered user homes whose `publish` calls are currently paused.
    pub paused_homes: Vec<Principal>,
    /// Whether any background schema/certification migration is still draining.
    pub migration_pending: bool,
    /// Whether an administrative HTTP response recertification pass is running.
    pub recertification_pending: bool,
}

/// Operational counters of the directory.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DirectoryStats {
    /// Published accounts (v2 index plus any unmigrated legacy records).
    pub publications: u64,
    /// Governance-configured maximum published accounts (`0` pauses new accounts).
    pub max_publications: u64,
    /// Number of currently paused user homes.
    pub paused_homes: u32,
    /// Stable memory in 64 KiB pages.
    pub stable_pages: u64,
    /// Wasm linear memory in 64 KiB pages.
    pub wasm_pages: u64,
    /// Total cycle balance.
    pub cycles: u128,
    /// Liquid cycle balance above the freezing reserve.
    pub liquid_cycles: u128,
    /// Legacy schema 6/7 records still awaiting incremental migration.
    pub legacy_records: u64,
    /// Migrated v2 records stored with raw deflate compression.
    pub compressed_documents: u64,
    /// Total uncompressed JSON bytes across migrated v2 records.
    pub raw_document_bytes: u64,
    /// Total stored blob payload bytes across migrated v2 records.
    pub stored_document_bytes: u64,
    /// Stable pages allocated to the compact HTTP certification tree (`memory(8..=9)`).
    pub http_cert_pages: u64,
    /// Stable pages allocated to the compact document certification tree (`memory(10..=11)`).
    pub doc_cert_pages: u64,
    /// Stable pages allocated to the v2 record index and blob arena (`memory(6..=7)`).
    pub blob_pages: u64,
    /// Whether any background schema/certification migration is still draining.
    pub migration_pending: bool,
    /// Whether an administrative HTTP response recertification pass is running.
    pub recertification_pending: bool,
}
