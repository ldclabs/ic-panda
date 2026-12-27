//! Stable account control: login bindings, approved devices, recovery and root commitments.
//!
//! A login Principal authenticates a caller; a device key authorizes a sensitive
//! operation. AccountId survives changes to either. Public views are not storage
//! records. Times are Unix milliseconds unless a field explicitly says otherwise.
use crate::{agent::*, handle::HandleIntent, *};
use candid::{CandidType, Principal};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Maximum device records allowed by account protocol validation (16).
pub const MAX_DEVICES: usize = 16;
/// Maximum login Principal bindings per account (8).
pub const MAX_AUTH_BINDINGS: usize = 8;
/// Recovery waiting period of a new account (72 hours); `SetRecoveryDelay`
/// changes it within one to seven days.
pub const DEFAULT_RECOVERY_DELAY_MS: u64 = 3 * DAY;
/// Largest account capacity (`max_accounts`) one user home accepts (21,000,000).
pub const MAX_HOME_ACCOUNTS: u64 = 21_000_000;
/// Latest operation receipts an account keeps for idempotent replay (16).
pub const MAX_OPERATION_RECEIPTS: usize = 16;
/// Approved login bindings an account holds until the new login accepts them (4).
pub const MAX_PENDING_BINDINGS: usize = 4;
/// Time a new login has to accept an approved binding (ten minutes).
pub const BINDING_ACCEPT_MS: u64 = 10 * MINUTE;
/// How long a device that approved its successor still receives its unlock
/// secret, from the successor's enrollment (seven days).
pub const SUCCESSION_UNLOCK_MS: u64 = 7 * DAY;
/// Longest remaining lifetime of an account admission ticket (ten minutes).
pub const MAX_ADMISSION_TTL_MS: u64 = 10 * MINUTE;
/// Remote calls an account's logins may start per UTC hour (120).
pub const MAX_HOURLY_ACCOUNT_CALLS: u32 = 120;
/// Latest charged months whose execution totals `user_stats` reports (12).
pub const EXECUTION_STATS_MONTHS: usize = 12;
/// Post-quantum KEM HPKE suite for Phase 1 (`X-Wing + HKDF-SHA256 + AES-256-GCM`).
pub const XWING_SUITE: &str = "xwing-hkdf-sha256-aes256gcm";
/// Classical KEM HPKE suite (`X25519 + HKDF-SHA256 + AES-256-GCM`).
pub const CLASSIC_HPKE_SUITE: &str = "x25519-hkdf-sha256-aes256gcm";
/// Byte length of an X-Wing encapsulation (public) key.
pub const XWING_PUBLIC_LEN: usize = 1216;
/// Post-quantum signing suite for Phase 3 (`ML-DSA-65`, COSE alg `-49`).
pub const MLDSA65_SUITE: &str = "ml-dsa-65";
/// Byte length of an ML-DSA-65 public (verifying) key.
pub const MLDSA65_PUBLIC_LEN: usize = 1952;
/// Byte length of an ML-DSA-65 signature.
pub const MLDSA65_SIGNATURE_LEN: usize = 3309;
/// Byte length of an ML-DSA-65 private seed.
pub const MLDSA65_SEED_LEN: usize = 32;
/// Byte length of a `PQ Recovery Kit` identifier.
pub const PQ_RECOVERY_KIT_ID_LEN: usize = 16;
/// Public certified-leaf schema version of [`PqSnapshot`].
pub const PQ_SNAPSHOT_SCHEMA: u16 = 1;
/// Root bundle suite identifier for `RootBundle v4`.
pub const ROOT_SUITE_V4: &str = "dmsg-root-v4";

/// Account device role, distinct from ICP canister controller privileges.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ControllerRole {
    /// Device eligible for account administration, subject to required capabilities.
    Administrator,
    /// Device with limited capabilities; not an account administrator.
    Member,
}

/// Explicit device permission; authentication alone grants none of these rights.
#[allow(deprecated)]
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    /// Sign ordinary content under device authority.
    ContentSign,
    /// Read account ciphertext through the cloud service. The user home only
    /// records it: every active device receives a content-root envelope.
    VaultUnlock,
    /// Reserve and commit content roots.
    RootManage,
    /// Approve formal document attestations.
    FormalApprove,
    /// Deprecated: paid contact has been removed; kept only for existing stable
    /// storage, `devices_root` digests, and legacy Candid decoding compatibility.
    #[deprecated(
        note = "paid contact removed; kept for existing stable state and Candid compatibility"
    )]
    PaymentOffer,
    /// Create, join and decide on multisig wallet proposals.
    WalletApprove,
}

impl Capability {
    /// Whether this permission may be granted to a device today.
    #[allow(deprecated)]
    pub fn is_grantable(&self) -> bool {
        !matches!(self, Self::PaymentOffer)
    }
}

/// Public keys, role and capabilities proposed for a device.
/// The protocol validates keys and requires proof of possession for enrollment.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DeviceInput {
    /// 32-byte device identifier, distinct from its signing public key.
    pub device_id: Hash,
    /// 32-byte Ed25519 verification key; protocol validation rejects invalid/weak keys.
    pub signing_pub: Hash,
    /// 32-byte X25519 public key receiving content-root and channel HPKE envelopes.
    pub hpke_pub: Hash,
    /// Account device role; capabilities are checked separately.
    pub role: ControllerRole,
    /// Explicit operations permitted to this device.
    pub capabilities: Vec<Capability>,
}

/// Registered device and replay/revocation state.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// Device identity, keys and permissions registered at enrollment.
    pub input: DeviceInput,
    /// Enrollment time in Unix milliseconds.
    pub added_at: u64,
    /// Approving device ID, when enrollment had an existing-device sponsor.
    pub added_by: Option<Hash>,
    /// Revocation time in Unix milliseconds, or None if not revoked.
    pub revoked_at: Option<u64>,
    /// Next device approval sequence expected by the user home.
    pub next_sequence: u64,
}

/// Whether new vault writes may use the committed root.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum VaultWriteState {
    /// Required material has not been initialized.
    Uninitialized,
    /// Required material is initialized and ready for use.
    Ready,
    /// A new content root must be committed before writes can resume.
    RekeyRequired,
}

/// Commitment to an encrypted root bundle stored outside the user canister.
/// This contains neither the bundle nor a plaintext content key.
/// The commit checks that `recipients_digest` names exactly the active devices
/// and, when enabled, the vetKD recovery identity of this generation, and that
/// `bundle_digest = digest("dmsg/root-bundle-digest/2", (recipients_digest, body_digest))`.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ContentRootRef {
    /// Reserved content-root generation being committed.
    pub generation: u64,
    /// Root bundle suite: `dmsg-root-v4`, `dmsg-root-v3`, or legacy `dmsg-root-v2` with recovery enabled.
    pub suite: String,
    /// Whether the committed root carries a classical vetKD recovery envelope.
    /// Absent in legacy v2 (enabled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_enabled: Option<bool>,
    /// Commitment to the externally stored encrypted root bundle.
    pub bundle_digest: Hash,
    /// v4: `digest("dmsg/root-recipients/3", (sorted (device, suite, pub_digest), generation, has_vetkd, offline_digest))`;
    /// v3: `digest("dmsg/root-recipients/2", (sorted active device IDs, generation, recovery_enabled))`;
    /// legacy v2: `digest("dmsg/root-recipients/1", (sorted active device IDs, generation))`.
    pub recipients_digest: Hash,
    /// SHA-256 of the bundle body that carries the envelopes.
    pub body_digest: Hash,
}

/// Temporary compare-and-swap slot for a candidate content root.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RootReservation {
    /// Idempotency identifier; reuse only with identical operation parameters.
    pub op_id: OpId,
    /// Committed root generation expected for compare-and-swap.
    pub expected_generation: u64,
    /// Allocated candidate generation; abandoned reservations may leave gaps.
    pub generation: u64,
    /// Account security revision used to invalidate stale approvals.
    pub security_epoch: u64,
    /// Exclusive deadline in Unix milliseconds (`now < expires_at`).
    pub expires_at: u64,
}

/// Account limits on formal attestations and recovery derivations.
/// The default permits statement, file and app-action attestations, 20 per
/// day, which is also the user home's ceiling for root derivations.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SensitivePolicy {
    /// Whether sensitive execution is frozen by account policy.
    pub frozen: bool,
    /// Statement purposes allowed by this policy.
    pub allowed_purposes: Vec<KeyPurpose>,
    /// Maximum executions in a daily budget window.
    pub daily_executions: u32,
}

impl Default for SensitivePolicy {
    fn default() -> Self {
        Self {
            frozen: false,
            allowed_purposes: vec![
                KeyPurpose::FileAttestation,
                KeyPurpose::Statement,
                KeyPurpose::AppAction,
            ],
            daily_executions: 20,
        }
    }
}

/// What an account may require an approval-key proof for. Enabling the
/// requirement always includes the three control purposes.
#[derive(
    CandidType, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
pub enum HardwarePurpose {
    /// Approval keys, the hardware and sensitive-execution policies, the
    /// recovery delay and login bindings.
    AccountControl,
    /// Adding and revoking devices and changing their capabilities.
    DeviceControl,
    /// Enabling the Agent Delegation principal and registering or retiring
    /// its controllers.
    PrincipalControl,
    /// Checkout and PANDA subscription approvals and name authorizations.
    Payment,
    /// Formal attestations and third-party authentications.
    Attestation,
}

/// The purposes every enabled hardware policy includes.
pub const CONTROL_PURPOSES: [HardwarePurpose; 3] = [
    HardwarePurpose::AccountControl,
    HardwarePurpose::DeviceControl,
    HardwarePurpose::PrincipalControl,
];

/// A device's approval key as proposed: a P-256 key its platform keeps.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ApprovalKeyInput {
    /// SEC1 compressed P-256 public key (33 bytes).
    pub public_key: serde_bytes::ByteBuf,
    /// The key's proof of possession over
    /// `dmsg_protocol::approval_key_message`.
    pub proof: P256Signature,
}

/// A device's registered approval key. A registration claims nothing about
/// the hardware that keeps it.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ApprovalKey {
    /// `dmsg/hardware-key/v1` digest of the public key.
    pub key_id: Hash,
    /// SEC1 compressed P-256 public key (33 bytes).
    pub public_key: serde_bytes::ByteBuf,
    /// Registration time in Unix milliseconds.
    pub registered_at: u64,
    /// The device that approved the registration.
    pub registered_by: Hash,
}

/// Idempotent account mutation result, distinct from a certified execution receipt.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OperationReceipt {
    /// Operation identifier for idempotent lookup.
    pub id: OpId,
    /// Domain-separated commitment to this operation and its parameters.
    pub digest: Hash,
    /// Account mutation revision used for optimistic concurrency.
    pub account_version: u64,
}

/// Login-authorized proposal for a replacement device, executed after the
/// account's recovery delay unless an active device disputes it.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RecoveryRequest {
    /// Idempotency identifier; reuse only with identical operation parameters.
    pub op_id: OpId,
    /// Login Principal that submits the request and is bound after recovery completes.
    pub new_auth: Principal,
    /// Replacement device to enroll when recovery completes.
    pub device: DeviceInput,
    /// Exclusive deadline in Unix milliseconds (`now < expires_at`).
    pub expires_at: u64,
}

/// Delayed recovery state. A dispute by an active device cancels it.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PendingRecovery {
    /// Original delayed recovery proposal.
    pub request: RecoveryRequest,
    /// Earliest recovery execution time in Unix milliseconds.
    pub execute_after: u64,
}

/// Certified account security leaf (schema 5, or legacy schema 4 without a policy).
/// The leaf path is the single raw 12-byte account ID. `devices_root` commits
/// to the complete device map, including revocation and replay state. Verify
/// certificate, witness and freshness before using it as authority.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SecuritySnapshot {
    /// Canonical absolute issuer URI identifying the signer.
    pub issuer: String,
    /// Fixed COSE canister responsible for recovery derivation.
    pub home_cose: Principal,
    /// Version of this public certified-leaf format, not the storage schema.
    pub schema: u16,
    /// Stable 12-byte dMsg account identity; not a Principal or ledger account.
    pub account_id: AccountId,
    /// User canister authoritative for this account or deployment.
    pub home_user: Principal,
    /// Account mutation revision used for optimistic concurrency.
    pub account_version: u64,
    /// Account security revision used to invalidate stale approvals.
    pub security_epoch: u64,
    /// `dmsg/devices/v1` digest of the complete BTreeMap<Hash, Device>.
    pub devices_root: Hash,
    /// Configured recovery delay in milliseconds.
    pub recovery_delay_ms: u64,
    /// Whether login-authorized on-chain recovery is enabled. None is the
    /// legacy schema-4 policy (enabled); schema 5 always supplies a value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_enabled: Option<bool>,
    /// Commitment to pending recovery state, if any.
    pub pending_recovery_digest: Option<Hash>,
    /// Committed content-root generation; zero before initialization.
    pub content_root_generation: u64,
    /// Committed root-bundle digest, or None before initialization.
    pub content_root_digest: Option<Hash>,
    /// Whether vault writes may proceed with the current root.
    pub vault_write_state: VaultWriteState,
    /// `updated_at` of the account's current principal state, or None before
    /// the principal is enabled. A published document older than this is stale.
    pub principal_updated_at: Option<u64>,
}

/// Deployment configuration and account-creation limits for the user home.
#[allow(deprecated)]
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct UserInit {
    /// Deployment domain used in validation and derivation.
    pub environment: Environment,
    /// Fixed issuer URI prefix; ends in `/` or `:` with no query or fragment.
    pub issuer_namespace: String,
    /// Fixed COSE canister responsible for recovery derivation.
    pub home_cose: Principal,
    /// Name registry responsible for this operation/deployment.
    pub handle_canister: Principal,
    /// Deprecated: paid contact has been removed; kept only for mainnet `dmsg_user`
    /// stable storage (`UserInitRepr` key 5) and legacy Candid decoding compatibility.
    #[deprecated(
        note = "paid contact removed; kept for mainnet stable state and Candid compatibility"
    )]
    pub payment_canister: Principal,
    /// Fixed product commerce service, authoritative for resource leases.
    pub commerce_canister: Principal,
    /// Shared PANDA qualification service.
    pub membership_canister: Principal,
    /// Maximum accounts admitted by this home (1..=21,000,000, [`MAX_HOME_ACCOUNTS`]);
    /// adjustable by governance.
    pub max_accounts: u64,
    /// Account creation limit per UTC day (1..=100,000); adjustable by governance.
    pub daily_new_accounts: u32,
    /// HTTPS origin of Agent Delegation principal IDs, such as `https://id.dmsg.net`.
    /// Permanent: principal IDs never change.
    pub principal_origin: String,
    /// Directory canister that publishes principal documents.
    pub directory_canister: Principal,
    /// Fixed SNS governance caller allowed, besides controllers, to adjust
    /// account limits and the admission key.
    pub governance: Principal,
    /// Ed25519 public key of the account admission issuer. When set,
    /// `create_account` requires an [`AdmissionTicket`] signed by it; None
    /// admits any authenticated caller. Adjustable by governance.
    pub admission_key: Option<Hash>,
}

/// Operational counters of a user home.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct UserStats {
    /// Accounts this home allocated.
    pub accounts: u64,
    /// Configured account capacity.
    pub max_accounts: u64,
    /// UTC day (days since the Unix epoch) of `created_today`.
    pub day: u64,
    /// Accounts created on `day`.
    pub created_today: u32,
    /// Configured daily new-account quota.
    pub daily_new_accounts: u32,
    /// Whether the device unlock secret has been generated.
    pub unlock_ready: bool,
    /// Stable memory in 64 KiB pages.
    pub stable_pages: u64,
    /// Cycle balance.
    pub cycles: u128,
    /// Formal-execution totals of the latest charged months, newest first;
    /// a month without charges is absent.
    pub execution_months: Vec<ExecutionMonthStats>,
}

/// Formal executions one user home charged in a UTC month. Aggregate only:
/// per-account usage stays readable by the account's own logins.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecutionMonthStats {
    /// UTC month as YYYYMM.
    pub month_utc: u32,
    /// Accounts charged at least once in the month.
    pub accounts: u64,
    /// Attestations committed in the month.
    pub attestations: u64,
    /// Weighted units charged in the month.
    pub charged_units: u64,
}

/// Anti-abuse admission of one caller's account creation, signed by the home's
/// configured issuer over the `dmsg/account-admission/v1` digest of
/// `(home, caller, expires_at)`. It grants no account or device authority.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AdmissionTicket {
    /// Exclusive deadline in Unix milliseconds, at most ten minutes ahead.
    pub expires_at: u64,
    /// Issuer Ed25519 signature over the admission digest.
    pub signature: Ed25519Signature,
}

/// Authenticated account creation with initial-device proof of possession.
/// The user canister allocates the AccountId; clients do not choose it.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CreateAccount {
    /// Initial administrator device with its keys and requested capabilities.
    pub device: DeviceInput,
    /// Idempotency identifier; reuse only with identical operation parameters.
    pub op_id: OpId,
    /// Exclusive deadline in Unix milliseconds (`now < expires_at`).
    pub expires_at: u64,
    /// Initial device Ed25519 proof over the account-creation digest.
    pub proof: Ed25519Signature,
    /// Issuer ticket; required when the home has an `admission_key`.
    pub admission: Option<AdmissionTicket>,
    /// Optional idempotency identifier to pre-reserve generation-1 content root
    /// during account creation (same 15-minute slot semantics as `ReserveRoot`).
    /// Omitted from `dmsg/create-account/v1` so unupgraded user homes ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_op_id: Option<OpId>,
}

/// Pending login Principal binding proposed alongside a device enrollment.
/// Becomes active when that Principal calls `accept_auth_binding` with the
/// matching `nonce` within ten minutes.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PendingAuthBinding {
    /// Authenticated login Principal to bind.
    pub principal: Principal,
    /// One-time challenge from the joining login.
    pub nonce: Hash,
}

/// Sensitive account mutation covered by an [`Approval`].
/// Apply through [`AccountMutation`] with the expected account version.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum AccountCommand {
    /// Enroll a device (optionally replacing an active device or starting a
    /// succession handover from the approving device) and atomically record
    /// its X-Wing KEM key, hardware approval key and pending login binding.
    EnrollDevice {
        /// New device identity, keys and administrator-selected permissions.
        device: DeviceInput,
        /// New device Ed25519 proof of possession over `dmsg_protocol::device_enroll_message`.
        proof: Ed25519Signature,
        /// Optional X-Wing KEM public key (1,216 B) enrolled atomically.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pq_public_key: Option<serde_bytes::ByteBuf>,
        /// Optional P-256 hardware approval key registered atomically for this device.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_key: Option<ApprovalKeyInput>,
        /// Optional login Principal and challenge queued for `accept_auth_binding`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pending_auth: Option<PendingAuthBinding>,
        /// Optional active device to replace. Naming the approving device starts
        /// a quota-exempt succession handover; naming another active device
        /// revokes that device atomically in the same mutation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<Hash>,
    },
    /// Enroll a device with proof of possession.
    AddDevice {
        /// New device identity, keys and permissions to enroll.
        device: DeviceInput,
        /// New device Ed25519 proof of possession; use the matching protocol digest helper.
        proof: Ed25519Signature,
        /// X-Wing key approved with this enrollment. Absent in classic pairing requests.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pq_public_key: Option<serde_bytes::ByteBuf>,
    },
    /// Revoke a device and invalidate affected security state.
    RevokeDevice {
        /// 32-byte device identifier, distinct from its signing public key.
        device_id: Hash,
    },
    /// Change only an existing device's capabilities under administrator approval.
    SetDeviceCapabilities {
        /// Existing device identity; keys and device role remain unchanged.
        device_id: Hash,
        /// Complete replacement capability set, subject to normal device validation.
        capabilities: Vec<Capability>,
    },
    /// Approve binding another login Principal. It is bound when that
    /// Principal calls `accept_auth_binding` with the same nonce within ten
    /// minutes; any security-epoch change withdraws the approval.
    BindAuth {
        /// Login Principal to bind.
        principal: Principal,
        /// One-time challenge from the new login's binding request.
        nonce: Hash,
    },
    /// Remove a login Principal binding.
    RemoveAuth {
        /// Login Principal to bind or remove.
        principal: Principal,
    },
    /// Change the delayed-recovery waiting period (one to seven days).
    SetRecoveryDelay {
        /// Recovery waiting period in milliseconds.
        delay_ms: u64,
    },
    /// Opt into or out of login-authorized recovery and set its waiting period.
    SetRecoveryPolicy {
        /// New accounts start with recovery disabled.
        enabled: bool,
        /// Waiting period in milliseconds, from one to seven days.
        delay_ms: u64,
    },
    /// Replace sensitive execution policy.
    SetPolicy {
        /// New recovery or sensitive-execution policy, as selected by the command.
        policy: SensitivePolicy,
    },
    /// Reserve the next content-root generation using compare-and-swap.
    ReserveRoot {
        /// Committed root generation expected for compare-and-swap.
        expected_generation: u64,
        /// Idempotency identifier; reuse only with identical operation parameters.
        op_id: OpId,
    },
    /// Commit the bundle reference for an active root reservation.
    CommitRoot {
        /// Committed root generation expected for compare-and-swap.
        expected_generation: u64,
        /// Idempotency identifier; reuse only with identical operation parameters.
        op_id: OpId,
        /// Candidate encrypted root-bundle commitment to commit.
        root: ContentRootRef,
    },
    /// Authorize a specific operation at the configured name registry.
    AuthorizeHandle {
        /// Account-authorized name operation.
        intent: HandleIntent,
    },
    /// Cancel a pending recovery; any active device may approve this.
    DisputeRecovery {
        /// Operation ID of the pending recovery request.
        op_id: OpId,
    },
    /// Publish this account as an Agent Delegation principal with no controllers.
    EnablePrincipal {
        /// Display type of the principal.
        principal_type: PrincipalType,
    },
    /// Replace the public display members of an SDK PrincipalDocument.
    /// The canonical ID must match this account. Authority fields are not applied.
    UpdatePrincipal {
        /// UTF-8 PrincipalDocument JSON; bounded and validated by the user home.
        document: serde_bytes::ByteBuf,
    },
    /// Bind the next self-held controller key, proving possession of its
    /// private key with the matching protocol digest helper.
    RegisterController {
        /// Next unused controller generation.
        generation: u32,
        /// Raw Ed25519 public key of the controller.
        public_key: Hash,
        /// Optional display label.
        name: Option<String>,
        /// Explicit delegation ceiling chosen by the owner.
        delegation: DelegationAuthority,
        /// Controller Ed25519 proof of possession over the registration digest.
        proof: Ed25519Signature,
    },
    /// Retire a current controller; it can never sign or return.
    RetireController {
        /// Controller generation to retire.
        generation: u32,
    },
    /// Retire a controller if needed and record its earliest untrusted time.
    MarkControllerCompromised {
        /// Controller generation.
        generation: u32,
        /// New cutoff; may only be added or moved earlier, never before `valid_from`.
        invalid_from: u64,
    },
    /// Change only a controller's display label.
    RenameController {
        /// Controller generation.
        generation: u32,
        /// New label, or None to remove it.
        name: Option<String>,
    },
    /// Register or replace a device's approval key, or retire it with
    /// None. Any active device sets its own; another device's needs an
    /// administrator.
    SetApprovalKey {
        /// The device the key belongs to.
        device_id: Hash,
        /// The new key, or None to retire the current one.
        key: Option<ApprovalKeyInput>,
    },
    /// Require approval-key proofs for `purposes`, which then include the
    /// three control purposes; empty turns the requirement off. Enabling it
    /// needs the approving device's own proof.
    SetHardwarePolicy {
        /// The protected purposes, each once.
        purposes: Vec<HardwarePurpose>,
    },
    /// Enroll the approving device's successor, beyond the plan's device
    /// limit; an account has one succession at a time. Until it ends, the
    /// approving device approves only the successor's approval key, root
    /// rotations, recovery disputes and revoking either device, and it
    /// unlocks until `SUCCESSION_UNLOCK_MS` after the successor joined.
    /// Revoking either device or completing a recovery ends it.
    AddSuccessor {
        /// New device identity, keys and permissions, with no capability
        /// the approving device lacks.
        device: DeviceInput,
        /// New device Ed25519 proof of possession naming the approving
        /// device; use the matching protocol digest helper.
        proof: Ed25519Signature,
        /// X-Wing key approved with the handover, on the same terms as `AddDevice`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pq_public_key: Option<serde_bytes::ByteBuf>,
    },
    /// Register or rotate a device's post-quantum KEM public key. Any active
    /// device may register or rotate its own key.
    SetDevicePqKey {
        /// Existing active device identity.
        device_id: Hash,
        /// PQ KEM suite (currently [`XWING_SUITE`]).
        suite: String,
        /// Full PQ KEM public key bytes (1,216 B for X-Wing).
        public_key: serde_bytes::ByteBuf,
    },
    /// Register or rotate a device's post-quantum signing public key
    /// (`ML-DSA-65`). Requires an active device that already registered its PQ
    /// KEM key, with ML-DSA-65 proof of possession over
    /// `dmsg_protocol::pq_signing_key_message`.
    SetDevicePqSigningKey {
        /// Existing active device identity.
        device_id: Hash,
        /// PQ signing suite (currently [`MLDSA65_SUITE`]).
        suite: String,
        /// Full PQ signing public key bytes (1,952 B for ML-DSA-65).
        public_key: serde_bytes::ByteBuf,
        /// Proof of possession signed by the PQ signing private key (3,309 B).
        proof: serde_bytes::ByteBuf,
    },
    /// Configure delayed login takeover, content-recovery mode (none, classical
    /// vetKD or offline X-Wing paper card), waiting period and anti-downgrade lock.
    SetPqRecoveryPolicy {
        /// Whether bound logins may request delayed account takeover.
        takeover_enabled: bool,
        /// Waiting period in milliseconds, from one to seven days.
        delay_ms: u64,
        /// How encrypted content roots can be recovered after losing all devices.
        content_recovery: ContentRecoveryMode,
        /// One-way anti-downgrade lock rejecting classical vetKD and non-PQ roots.
        pq_lock: bool,
    },
    /// Explicitly abandon encrypted history after completing a delayed recovery
    /// when no content recovery material (or paper card) is available, committing
    /// a fresh root generation whose `previous` link is empty.
    ResetContentRoot {
        /// Committed root generation expected for compare-and-swap.
        expected_generation: u64,
        /// Idempotency identifier matching the active `ReserveRoot` slot.
        op_id: OpId,
        /// Candidate fresh root-bundle commitment to commit.
        root: ContentRootRef,
    },
}

/// Content-recovery mechanism configured for an account.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ContentRecoveryMode {
    /// No content recovery envelope; losing all devices loses encrypted history.
    None,
    /// Classical ic-vetkeys BLS12-381 IBE recovery envelope (requires `takeover_enabled` and `!pq_lock`).
    VetKdClassic,
    /// Offline asymmetric X-Wing `PQ Recovery Kit` paper card.
    OfflinePqKit {
        /// 16-byte kit identifier printed on the paper card.
        kit_id: serde_bytes::ByteArray<16>,
        /// PQ KEM suite (currently [`XWING_SUITE`]).
        suite: String,
        /// 1,216-byte X-Wing public key (`rk_pub`); private seed never touches devices.
        rk_pub: serde_bytes::ByteBuf,
    },
}

/// Compact per-device PQ key commitment hashed into `PqSnapshot.pq_keys_root`.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DevicePqCommitment {
    /// PQ KEM suite (currently [`XWING_SUITE`]).
    pub kem_suite: String,
    /// `dmsg/pq-kem-key/1` commitment digest of `(kem_suite, kem_pub)`.
    pub kem_digest: Hash,
    /// Optional PQ signing suite (currently [`MLDSA65_SUITE`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_suite: Option<String>,
    /// Optional `dmsg/pq-sig-key/1` commitment digest of `(sig_suite, sig_pub)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_digest: Option<Hash>,
}

/// Full per-device PQ public key record served from the separate `DEVICE_PQ_KEYS` table.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DevicePqKeyEntry {
    /// 32-byte device identifier.
    pub device_id: Hash,
    /// PQ KEM suite (currently [`XWING_SUITE`]).
    pub kem_suite: String,
    /// Full PQ KEM public key bytes (1,216 B for X-Wing).
    pub kem_pub: serde_bytes::ByteBuf,
    /// `dmsg/pq-kem-key/1` commitment digest matching [`DevicePqCommitment::kem_digest`].
    pub kem_digest: Hash,
    /// Registration time in Unix milliseconds.
    pub registered_at: u64,
    /// Approving device ID.
    pub registered_by: Hash,
    /// Optional PQ signing suite (currently [`MLDSA65_SUITE`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_suite: Option<String>,
    /// Optional full PQ signing public key bytes (1,952 B for ML-DSA-65).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_pub: Option<serde_bytes::ByteBuf>,
    /// Optional `dmsg/pq-sig-key/1` commitment digest matching [`DevicePqCommitment::sig_digest`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig_digest: Option<Hash>,
}

/// A bounded page of retained public keys for an operator to verify off-chain.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DevicePqBlobPage {
    /// Account and device key, ordered by the stable account/device key.
    pub entries: Vec<(AccountId, DevicePqKeyEntry)>,
    /// Binds the exact page for a subsequent prune after its blobs are mirrored.
    pub confirmation: Hash,
}

/// Certified independent post-quantum account leaf at `b"pq/" || account_id[12]`.
/// Shares the same ICP certificate tree as [`SecuritySnapshot`], keeping
/// `SecuritySnapshot` (schema 4/5) and `devices_root` unchanged for legacy
/// cross-account clients. Verify certificate, witness and exact equality of
/// `(security_epoch, content_root_generation)` against `SecuritySnapshot`.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PqSnapshot {
    /// Public certified-leaf version ([`PQ_SNAPSHOT_SCHEMA`]).
    pub schema: u16,
    /// Stable 12-byte dMsg account identity.
    pub account_id: AccountId,
    /// User canister authoritative for this account.
    pub home_user: Principal,
    /// Must match `SecuritySnapshot.security_epoch` under the same certificate.
    pub security_epoch: u64,
    /// Must match `SecuritySnapshot.content_root_generation` under the same certificate.
    pub content_root_generation: u64,
    /// `dmsg/pq-keys/v1` digest of active devices' `BTreeMap<Hash, DevicePqCommitment>`.
    pub pq_keys_root: Hash,
    /// One-way anti-downgrade lock configured by the account administrator.
    pub pq_lock: bool,
    /// Canister-computed: true iff the committed root is strictly PQ (`dmsg-root-v4`,
    /// all active `VaultUnlock` devices wrapped with X-Wing, and no classical vetKD).
    pub pq_root_strict: bool,
    /// Earliest generation from which every committed root up to current has been
    /// strictly PQ; cleared to `None` on any classical downgrade.
    pub pq_since_generation: Option<u64>,
    /// `dmsg/pq-recovery-kit-pub/1` digest when `OfflinePqKit` is configured.
    pub offline_recovery_digest: Option<Hash>,
    /// Latest root generation started with `ResetContentRoot` (`previous: None` allowed).
    pub content_root_reset_generation: Option<u64>,
}

/// Public query bundle returning an account's PQ commitments and full device PQ keys.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DevicePqKeysBundle {
    /// Current uncertified snapshot copy; verify against certified `pq/<account>` leaf.
    pub snapshot: Option<PqSnapshot>,
    /// Complete active-device commitment map matching `PqSnapshot.pq_keys_root`.
    pub commitments: BTreeMap<Hash, DevicePqCommitment>,
    /// Requested (or all active) device PQ public keys.
    pub keys: Vec<DevicePqKeyEntry>,
}

/// Authenticated query view of an account's post-quantum policy and key state.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AccountPqInfo {
    /// Stable 12-byte dMsg account identity.
    pub account_id: AccountId,
    /// User canister authoritative for this account.
    pub home_user: Principal,
    /// Whether delayed login takeover is enabled.
    pub takeover_enabled: bool,
    /// Configured delayed recovery waiting period in milliseconds.
    pub recovery_delay_ms: u64,
    /// Configured content-recovery mode.
    pub content_recovery: ContentRecoveryMode,
    /// One-way anti-downgrade lock.
    pub pq_lock: bool,
    /// Canister-computed strict PQ root flag.
    pub pq_root_strict: bool,
    /// Earliest continuous strict-PQ root generation, if active.
    pub pq_since_generation: Option<u64>,
    /// Commitment digest of the configured offline PQ recovery kit, if any.
    pub offline_recovery_digest: Option<Hash>,
    /// Generation where history was explicitly reset via `ResetContentRoot`, if any.
    pub content_root_reset_generation: Option<u64>,
    /// Root generation eligible for post-recovery `ResetContentRoot`, if pending.
    pub post_recovery_reset_generation: Option<u64>,
    /// All active devices' registered PQ public keys.
    pub device_keys: Vec<DevicePqKeyEntry>,
}

/// Compare-and-swap account update with device approval.
/// The approval binds both the expected version and the complete command.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AccountMutation {
    /// Stable 12-byte dMsg account identity; not a Principal or ledger account.
    pub account_id: AccountId,
    /// Current record version required for compare-and-swap.
    pub expected_version: u64,
    /// Complete account mutation covered by the approval.
    pub command: AccountCommand,
    /// Device approval binding the complete request and replay context.
    pub approval: Approval,
}

/// Account query view, not a stable-storage record or a certified proof by itself.
#[derive(CandidType, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AccountInfo {
    /// Immutable creation time recorded by the user home, in Unix milliseconds.
    pub created_at_ms: u64,
    /// Canonical absolute issuer URI identifying the signer.
    pub issuer: String,
    /// Stable 12-byte dMsg account identity; not a Principal or ledger account.
    pub account_id: AccountId,
    /// User canister authoritative for this account or deployment.
    pub home_user: Principal,
    /// Fixed COSE canister responsible for recovery derivation.
    pub home_cose: Principal,
    /// Login Principals bound to this stable dMsg account.
    pub auth_bindings: Vec<Principal>,
    /// Account mutation revision used for optimistic concurrency.
    pub account_version: u64,
    /// Account security revision used to invalidate stale approvals.
    pub security_epoch: u64,
    /// Complete device map keyed by device ID, including revoked devices.
    pub devices: BTreeMap<Hash, Device>,
    /// Configured recovery delay in milliseconds.
    pub recovery_delay_ms: u64,
    /// None denotes an older user home, whose recovery policy was enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_enabled: Option<bool>,
    /// Active delayed recovery procedure, if any.
    pub pending_recovery: Option<PendingRecovery>,
    /// Device enrolled by the latest completed recovery and the root generation
    /// it may derive; None once that device commits a new root.
    pub recovered_device: Option<(Hash, u64)>,
    /// Committed content-root bundle reference, if initialized.
    pub current_root: Option<ContentRootRef>,
    /// Outstanding root reservation, if present.
    pub root_slot: Option<RootReservation>,
    /// Whether vault writes may proceed with the current root.
    pub vault_write_state: VaultWriteState,
    /// Account-specific attestation restrictions and budgets.
    pub sensitive_policy: SensitivePolicy,
    /// Each device's registered approval key, by device ID.
    pub approval_keys: BTreeMap<Hash, ApprovalKey>,
    /// The purposes that need an approval-key proof; empty when off.
    pub hardware_policy: Vec<HardwarePurpose>,
    /// Active predecessor to successor mapping. Older homes omit this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub successions: Option<BTreeMap<Hash, Hash>>,
}
