//! Account control against the user home (`docs/protocol/account_root_zh.md`):
//! certified account state, account creation, device-approved mutations and
//! device pairing.
//!
//! Every update is written to an encrypted journal before it is sent. A lost
//! reply leaves the journal `unknown`; the next call reconciles it by its
//! operation ID and never signs a second request for the same intent.

use crate::client::{Client, LoginUnlock};
use crate::cloud::{Cloud, Evidence, EvidenceEntry, PqKeyUploadItem};
use crate::codec::{MAX_RECORD, b64, canonical, decode, digest, unb64};
use crate::config::Config;
use crate::crypto::{random_id, sign};
use crate::hold::Hold;
use crate::ic::Ic;
use crate::now_ms;
use crate::workspace::AccountRef;
use candid::{CandidType, Principal};
use dmsg_protocol::{
    approval_message,
    authentication::{verify_certified_entry, verify_recorded_leaf},
    command_purpose, match_pq_snapshot, pq_kem_key_digest, pq_keys_root, pq_leaf_key,
    validate_pq_kem_public, verify,
};
use dmsg_types::{
    AccountId, Approval, CertifiedBatch, Ed25519Signature, Error, Hash, Result, ensure,
    user::{
        AccountCommand, AccountInfo, AccountMutation, AccountPqInfo, AdmissionTicket,
        ControllerRole, CreateAccount, Device, DevicePqCommitment, DevicePqKeysBundle,
        HardwarePurpose, MAX_DEVICES, OperationReceipt, PqSnapshot, SecuritySnapshot, UserInit,
        XWING_PUBLIC_LEN, XWING_SUITE,
    },
};
use futures_util::future::{Either, join, join3, select, try_join, try_join_all};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

mod enroll;
mod prepared_approval;
#[cfg(test)]
pub(crate) use enroll::ActiveJoinRecord;
pub use enroll::{
    DEVICE_ENROLL, EnrollCosigner, EnrollPacket, LegacyEnrollFallback, MAX_ENROLL_TOKEN,
    account_device_quota, active_join_request, current_account_device_quota,
    enroll_comparison_code, poll_join_progress, resolve_join_target,
};
pub(crate) use enroll::{
    enrolls_devices, joined_here, prepare_handover_keys_for_enroll, settle_join, waiting_workspace,
    waiting_workspace_mut,
};
pub(crate) use prepared_approval::reconcile_one as reconcile_prepared_approval;
pub use prepared_approval::{
    HardwareAccountApproval, PreparedAccountApproval, PreparedAccountKey, ProvedAccountApproval,
    ProvedAccountKey,
};

/// Backoff for each step of one setup action: registration, the first
/// hardware unlock and the initial root. Every attempt resumes the client's
/// persisted operation, so a completed step leaves the next one the full
/// budget and only consecutive transient failures end the action. Hardware
/// prompts run outside this loop and a definite refusal or relay cooldown
/// stops it.
pub struct SetupRetries([Duration; 2]);

impl Default for SetupRetries {
    fn default() -> Self {
        Self([Duration::from_secs(1), Duration::from_secs(3)])
    }
}

impl SetupRetries {
    /// Run a journal-aware step, releasing the host between attempts.
    ///
    /// # Errors
    /// Returns a definitive error immediately, or the last transient failure
    /// when both delays have been used.
    pub async fn run<T, F: Future<Output = Result<T>>>(
        &self,
        attempt: impl Fn() -> F,
    ) -> Result<T> {
        let mut delays = self.0.into_iter();
        loop {
            let error = match attempt().await {
                Ok(value) => return Ok(value),
                Err(error) => error,
            };
            let transient = matches!(error, Error::ExecutionUnknown | Error::PolicyStale)
                || matches!(&error, Error::Unavailable(reason)
                    if reason.starts_with("network: ") || reason.starts_with("relay UNAVAILABLE:"));
            if transient && let Some(delay) = delays.next() {
                futures_timer::Delay::new(delay).await;
            } else {
                return Err(error);
            }
        }
    }
}

/// Short backoff for non-replicated IC queries immediately after an update or
/// when parallel queries hit replicas at different heights.
const REPLICA_CONVERGENCE: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
];

pub(crate) async fn until_converged<T, F: Future<Output = Result<T>>>(
    mut retry: impl FnMut(&Error) -> bool,
    mut work: impl FnMut() -> F,
) -> Result<T> {
    let mut delays = REPLICA_CONVERGENCE.into_iter();
    loop {
        match work().await {
            Ok(value) => return Ok(value),
            Err(error) if retry(&error) => match delays.next() {
                Some(delay) => futures_timer::Delay::new(delay).await,
                None => return Err(error),
            },
            Err(error) => return Err(error),
        }
    }
}

/// A home accepts approvals at most five minutes ahead; leave a skew margin.
pub(crate) const APPROVAL_MS: u64 = 270_000;
/// A name authorization at most one minute ahead.
const HANDLE_APPROVAL_MS: u64 = 50_000;
/// Minimum remaining validity to reuse a cached account-admission ticket.
const ADMISSION_CACHE_MARGIN_MS: u64 = 60_000;
/// Freshness window for reusing a just-verified `AccountState` in root setup.
const VERIFIED_ACCOUNT_MAX_AGE_MS: u64 = 30_000;
const JOURNAL: &str = "journal";
const PAIRING: &str = "dmsg-device-request/2";

enum RegistrationPreflight {
    Existing((Principal, AccountId)),
    Ready(Option<AdmissionTicket>),
}

fn pick_registration_home(
    homes: &[Principal],
    principal: Principal,
    cached: Option<&(Principal, Principal, AdmissionTicket)>,
    now: u64,
) -> Result<(Principal, Option<AdmissionTicket>)> {
    if let Some((home, cached_principal, ticket)) = cached
        && *cached_principal == principal
        && ticket.expires_at > now.saturating_add(ADMISSION_CACHE_MARGIN_MS)
        && homes.contains(home)
    {
        return Ok((*home, Some(ticket.clone())));
    }
    let index = usize::from(random_id()[0]) % homes.len().max(1);
    let home = *homes
        .get(index)
        .ok_or_else(|| Error::Unavailable("no registration home".into()))?;
    Ok((home, None))
}

async fn resolve_registration_preflight(
    found: impl Future<Output = Result<Option<(Principal, AccountId)>>>,
    init: impl Future<Output = Result<UserInit>>,
    admission: impl Future<Output = Result<AdmissionTicket>>,
) -> Result<RegistrationPreflight> {
    let enrollment = async {
        let (init, ticket) = match select(std::pin::pin!(init), std::pin::pin!(admission)).await {
            Either::Left((Ok(init), _)) if init.admission_key.is_none() => return Ok(None),
            Either::Left((init, ticket)) => (init, ticket.await),
            Either::Right((ticket, init)) => (init.await, ticket),
        };
        init?.admission_key.map(|_| ticket).transpose()
    };
    let (found, enrollment) = match select(std::pin::pin!(found), std::pin::pin!(enrollment)).await
    {
        Either::Left((Ok(Some(existing)), _)) => {
            return Ok(RegistrationPreflight::Existing(existing));
        }
        // Let an issued ticket reach the retry cache on a discovery or config failure.
        Either::Left((found, enrollment)) => (found, enrollment.await),
        Either::Right((enrollment, found)) => (found.await, enrollment),
    };
    match found? {
        Some(existing) => Ok(RegistrationPreflight::Existing(existing)),
        None => Ok(RegistrationPreflight::Ready(enrollment?)),
    }
}

/// An account's certified security leaf and complete device map: what the
/// relay verifies before trusting a device. Both queries are public, so a
/// device reads it without a login.
#[derive(Clone, Debug)]
pub struct Security {
    /// The certified security leaf.
    pub snapshot: SecuritySnapshot,
    /// The device map the leaf commits to.
    pub devices: BTreeMap<Hash, Device>,
    /// The same proof for the relay.
    pub evidence: Evidence,
    /// Certificate time in Unix milliseconds.
    pub certified_at: u64,
    /// Certified independent `pq/<account>` leaf proved under the same IC
    /// certificate, if the account has registered PQ keys or PQ policy.
    pub pq: Option<PqSnapshot>,
    /// Active devices' verified PQ key commitments matching `pq.pq_keys_root`.
    pub pq_commitments: BTreeMap<Hash, DevicePqCommitment>,
}

impl Security {
    /// The certificate stops being fresh 60 seconds after its time.
    pub fn expires_at(&self) -> u64 {
        self.certified_at + 60_000
    }

    pub(crate) fn version(&self) -> (u64, u64, u64) {
        (
            self.snapshot.account_version,
            self.snapshot.security_epoch,
            self.snapshot.content_root_generation,
        )
    }

    pub(crate) fn check_version(&self, seen: Seen) -> Result<()> {
        if let Some((version, epoch, generation)) = seen.version {
            let now = self.version();
            ensure(
                now.0 >= version && now.1 >= epoch && now.2 >= generation,
                Error::PolicyStale,
            )?;
        }
        ensure(!seen.pq || self.supports_pq(), Error::PolicyStale)
    }

    /// A device of the account, revoked or not.
    pub fn device(&self, id: &Hash) -> Option<&Device> {
        self.devices.get(id)
    }

    /// An active device.
    ///
    /// # Errors
    /// Returns `Error::DeviceNotApproved` for a missing or revoked device.
    pub fn active(&self, id: &Hash) -> Result<&Device> {
        self.device(id)
            .filter(|d| d.revoked_at.is_none())
            .ok_or(Error::DeviceNotApproved)
    }

    pub(crate) fn supports_pq(&self) -> bool {
        self.evidence
            .entries
            .iter()
            .any(|entry| entry.pq_witness.is_some())
    }

    /// Whether every active `VaultUnlock` device currently carries a certified
    /// X-Wing KEM commitment under `pq/<account>`.
    pub(crate) fn all_vault_devices_pq(&self) -> bool {
        let mut has_vault = false;
        for (id, device) in &self.devices {
            if device.revoked_at.is_none()
                && device
                    .input
                    .capabilities
                    .contains(&dmsg_types::user::Capability::VaultUnlock)
            {
                has_vault = true;
                if !self
                    .pq_commitments
                    .get(id)
                    .is_some_and(|c| c.kem_suite == XWING_SUITE)
                {
                    return false;
                }
            }
        }
        has_vault
    }
}

pub(crate) fn observed_security_key(account: &AccountId) -> String {
    format!("observed:{account}")
}

fn observed_pq_key(home: Principal) -> String {
    format!("observed-pq:{home}")
}

/// What this device saw of an account and its home before. An answer that
/// falls behind it comes from an old replica, or one that hides something.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Seen {
    /// The highest `(account_version, security_epoch, root generation)`.
    pub version: Option<(u64, u64, u64)>,
    /// The home certified post-quantum keys once, so it always does; an
    /// answer without them would quietly fall back to classical wrapping.
    pub pq: bool,
}

fn account_read_error(error: Error, known: bool) -> Error {
    match error {
        Error::NotFound if known => Error::PolicyStale,
        other => other,
    }
}

fn query_value<T>(reply: Result<T>) -> Result<Option<T>> {
    match reply {
        Ok(value) => Ok(Some(value)),
        Err(Error::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}

#[derive(Clone, Copy)]
pub(crate) enum AccountRead {
    Current,
    AfterRegistration,
    AfterRecovery,
}

/// Account state proven by an IC certificate: the owner's `get_account`
/// view checked against the certified [`Security`].
#[derive(Clone, Debug)]
pub struct AccountState {
    /// The account as `get_account` returned it, checked against the leaf.
    pub info: AccountInfo,
    /// The certified leaf and devices.
    pub security: Security,
}

impl AccountState {
    /// A device of the account, revoked or not.
    pub fn device(&self, id: &Hash) -> Option<&Device> {
        self.security.device(id)
    }

    /// An active device.
    ///
    /// # Errors
    /// Returns `Error::DeviceNotApproved` for a missing or revoked device.
    pub fn active(&self, id: &Hash) -> Result<&Device> {
        self.security.active(id)
    }
}

fn verify_certified_snapshot(
    home: Principal,
    account: &AccountId,
    batch: &CertifiedBatch,
    root_key: &[u8],
    now: u64,
) -> Result<(SecuritySnapshot, Vec<u8>, u64)> {
    let entry = batch
        .entries
        .iter()
        .find(|e| e.key.as_slice() == account.as_slice())
        .ok_or(Error::IntegrityFailed)?;
    let single = CertifiedBatch {
        schema: batch.schema,
        canister: batch.canister,
        certificate: batch.certificate.clone(),
        entries: vec![entry.clone()],
    };
    let (value, certified_at) =
        verify_certified_entry(&single, account.as_slice(), home, root_key, now).map_err(
            // Genuine but for its time: this device's clock is off, and
            // calling that tampering would send the person the wrong way.
            |error| match verify_recorded_leaf(&single, account.as_slice(), home, root_key) {
                Ok(_) => crate::clock_skew(),
                Err(_) => error,
            },
        )?;
    let value = value.ok_or(Error::NotFound)?;
    let snapshot: SecuritySnapshot = decode(&value, MAX_RECORD)?;
    ensure(
        ((snapshot.schema == 4 && snapshot.recovery_enabled.is_none())
            || (snapshot.schema == 5 && snapshot.recovery_enabled.is_some()))
            && snapshot.account_id == *account
            && snapshot.home_user == home,
        Error::IntegrityFailed,
    )?;
    Ok((snapshot, value, certified_at))
}

#[derive(Default)]
struct VerifiedPqLeaf {
    snapshot: Option<PqSnapshot>,
    commitments: BTreeMap<Hash, DevicePqCommitment>,
    value_b64: Option<String>,
    witness_b64: Option<String>,
    commitments_b64: Option<String>,
}

fn verify_certified_pq_leaf(
    home: Principal,
    account: &AccountId,
    security: &SecuritySnapshot,
    batch: &CertifiedBatch,
    commitments: Option<BTreeMap<Hash, DevicePqCommitment>>,
    root_key: &[u8],
    now: u64,
) -> Result<VerifiedPqLeaf> {
    let key = pq_leaf_key(account);
    let Some(pq_entry) = batch
        .entries
        .iter()
        .find(|e| e.key.as_slice() == key.as_slice())
    else {
        ensure(commitments.is_none(), Error::IntegrityFailed)?;
        return Ok(VerifiedPqLeaf::default());
    };
    let pq_batch = CertifiedBatch {
        schema: batch.schema,
        canister: batch.canister,
        certificate: batch.certificate.clone(),
        entries: vec![pq_entry.clone()],
    };
    let (pq_raw, _) = verify_certified_entry(&pq_batch, &key, home, root_key, now)?;
    let witness_b64 = Some(b64(&pq_entry.witness));
    match pq_raw {
        Some(bytes) => {
            let pq_snap: PqSnapshot = decode(&bytes, MAX_RECORD)?;
            match_pq_snapshot(security, &pq_snap)?;
            let map = commitments.ok_or(Error::PolicyStale)?;
            ensure(
                map.len() <= MAX_DEVICES && pq_keys_root(&map) == pq_snap.pq_keys_root,
                Error::IntegrityFailed,
            )?;
            let commitments_b64 = Some(b64(&canonical(&map)));
            Ok(VerifiedPqLeaf {
                snapshot: Some(pq_snap),
                commitments: map,
                value_b64: Some(b64(&bytes)),
                witness_b64,
                commitments_b64,
            })
        }
        None => {
            ensure(
                commitments.as_ref().is_none_or(BTreeMap::is_empty),
                Error::IntegrityFailed,
            )?;
            Ok(VerifiedPqLeaf {
                witness_b64,
                ..VerifiedPqLeaf::default()
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_security(
    home: Principal,
    account: &AccountId,
    batch: &CertifiedBatch,
    snapshot: SecuritySnapshot,
    value: Vec<u8>,
    certified_at: u64,
    devices: BTreeMap<Hash, Device>,
    pq_commitments: Option<BTreeMap<Hash, DevicePqCommitment>>,
    root_key: &[u8],
    now: u64,
) -> Result<Security> {
    ensure(
        snapshot.devices_root == digest("dmsg/devices/v1", &devices),
        Error::IntegrityFailed,
    )?;
    let entry = batch
        .entries
        .iter()
        .find(|e| e.key.as_slice() == account.as_slice())
        .ok_or(Error::IntegrityFailed)?;
    let pq = verify_certified_pq_leaf(
        home,
        account,
        &snapshot,
        batch,
        pq_commitments,
        root_key,
        now,
    )?;
    let evidence = Evidence {
        schema: 1,
        canister: home.to_text(),
        certificate: b64(&batch.certificate),
        entries: vec![EvidenceEntry {
            account_id: account.to_string(),
            value: b64(&value),
            witness: b64(&entry.witness),
            devices: b64(&canonical(&devices)),
            pq_value: pq.value_b64,
            pq_witness: pq.witness_b64,
            pq_commitments: pq.commitments_b64,
        }],
    };
    Ok(Security {
        snapshot,
        devices,
        evidence,
        certified_at,
        pq: pq.snapshot,
        pq_commitments: pq.commitments,
    })
}

/// Check the certified leaf of `account` and the device map it commits to.
///
/// # Errors
/// A certified absence proof returns `Error::NotFound`; anything inconsistent
/// returns `Error::IntegrityFailed`.
pub fn verify_security(
    home: Principal,
    account: &AccountId,
    batch: &CertifiedBatch,
    devices: BTreeMap<Hash, Device>,
    root_key: &[u8],
    now: u64,
) -> Result<Security> {
    verify_security_with_pq(home, account, batch, devices, None, root_key, now)
}

/// Check the certified security leaf, optional `pq/<account>` leaf, device map
/// and PQ commitments under a single IC certificate.
///
/// # Errors
/// A certified absence proof for `<account>` returns `Error::NotFound`;
/// anything inconsistent returns `Error::IntegrityFailed`.
pub fn verify_security_with_pq(
    home: Principal,
    account: &AccountId,
    batch: &CertifiedBatch,
    devices: BTreeMap<Hash, Device>,
    pq_commitments: Option<BTreeMap<Hash, DevicePqCommitment>>,
    root_key: &[u8],
    now: u64,
) -> Result<Security> {
    let (snapshot, value, certified_at) =
        verify_certified_snapshot(home, account, batch, root_key, now)?;
    finish_security(
        home,
        account,
        batch,
        snapshot,
        value,
        certified_at,
        devices,
        pq_commitments,
        root_key,
        now,
    )
}

#[allow(clippy::too_many_arguments)]
fn verify_security_bundle(
    home: Principal,
    account: &AccountId,
    batch: &CertifiedBatch,
    bundle: Result<(SecuritySnapshot, BTreeMap<Hash, Device>)>,
    pq_commitments: Option<BTreeMap<Hash, DevicePqCommitment>>,
    root_key: &[u8],
    now: u64,
) -> Result<Security> {
    let bundle = query_value(bundle)?;
    if let Some((reported, devices)) = &bundle {
        ensure(
            reported.account_id == *account
                && reported.home_user == home
                && reported.devices_root == digest("dmsg/devices/v1", devices),
            Error::IntegrityFailed,
        )?;
    }
    let (snapshot, value, certified_at) =
        verify_certified_snapshot(home, account, batch, root_key, now)
            .map_err(|error| account_read_error(error, bundle.is_some()))?;
    let (bundle_snapshot, devices) = bundle.ok_or(Error::PolicyStale)?;
    ensure(
        snapshot.account_version == bundle_snapshot.account_version
            && snapshot.security_epoch == bundle_snapshot.security_epoch,
        Error::PolicyStale,
    )?;
    finish_security(
        home,
        account,
        batch,
        snapshot,
        value,
        certified_at,
        devices,
        pq_commitments,
        root_key,
        now,
    )
}

/// Check `get_account`, the certified leaf and the device map against each
/// other; any mismatch rejects instead of mixing two versions.
///
/// # Errors
/// A concurrent change or replica version skew returns `Error::PolicyStale`;
/// anything inconsistent at the same version returns `Error::IntegrityFailed`.
pub fn verify_account(
    home: Principal,
    account: &AccountId,
    info: AccountInfo,
    batch: &CertifiedBatch,
    devices: BTreeMap<Hash, Device>,
    root_key: &[u8],
    now: u64,
) -> Result<AccountState> {
    let (snapshot, value, certified_at) =
        verify_certified_snapshot(home, account, batch, root_key, now)
            .map_err(|error| account_read_error(error, true))?;
    check_account_info(&info, &snapshot)?;
    // This public verifier receives a device map without its query version.
    ensure(info.devices == devices, Error::PolicyStale)?;
    let security = finish_security(
        home,
        account,
        batch,
        snapshot,
        value,
        certified_at,
        devices,
        None,
        root_key,
        now,
    )?;
    Ok(AccountState { info, security })
}

fn check_account_info(info: &AccountInfo, snapshot: &SecuritySnapshot) -> Result<()> {
    ensure(
        info.account_id == snapshot.account_id && info.home_user == snapshot.home_user,
        Error::IntegrityFailed,
    )?;
    ensure(
        snapshot.account_version == info.account_version
            && snapshot.security_epoch == info.security_epoch,
        Error::PolicyStale,
    )?;
    let pending = info
        .pending_recovery
        .as_ref()
        .map(|p| digest("dmsg/pending-recovery/v1", p));
    ensure(
        snapshot.issuer == info.issuer
            && snapshot.home_cose == info.home_cose
            && snapshot.vault_write_state == info.vault_write_state
            && snapshot.recovery_delay_ms == info.recovery_delay_ms
            && snapshot.recovery_enabled == info.recovery_enabled
            && snapshot.content_root_generation
                == info.current_root.as_ref().map_or(0, |r| r.generation)
            && snapshot.content_root_digest == info.current_root.as_ref().map(|r| r.bundle_digest)
            && snapshot.pending_recovery_digest == pending,
        Error::IntegrityFailed,
    )
}

/// One account update, journaled before dispatch.
#[allow(clippy::large_enum_variant)]
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// `create_account`.
    Create(CreateAccount),
    /// `mutate_account`.
    Mutate(AccountMutation),
}

/// Where a journaled update stands.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Written, not yet sent.
    Prepared,
    /// Sent; the reply was not seen.
    Unknown,
    /// The home confirmed it.
    Confirmed,
    /// The home refused it.
    Rejected,
}

/// The encrypted journal entry of the latest account update.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Journal {
    /// The user home.
    pub home: Principal,
    /// The login that sends it.
    pub caller: Principal,
    /// The account, once known.
    pub account: Option<AccountId>,
    /// The signed request.
    pub request: Request,
    /// Progress.
    pub stage: Stage,
}

fn receipt_matches(mutation: &AccountMutation, receipt: &OperationReceipt) -> bool {
    receipt.id == mutation.approval.request_id
        && receipt.digest == digest("dmsg/account-operation/v2", mutation)
        && mutation.expected_version.checked_add(1) == Some(receipt.account_version)
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct PairingPqKem {
    pub(crate) suite: String,
    #[serde(with = "serde_bytes")]
    pub(crate) public_key: Vec<u8>,
    pub(crate) proof: Ed25519Signature,
}

pub(crate) fn pairing_pq_kem_message(
    home: Principal,
    account: &AccountId,
    device_id: Hash,
    suite: &str,
    public_key: &[u8],
) -> Hash {
    digest(
        "dmsg/pairing-pq-kem/v1",
        &(
            home,
            account,
            device_id,
            suite,
            serde_bytes::Bytes::new(public_key),
        ),
    )
}

pub(crate) fn verify_pairing_pq_kem(
    home: Principal,
    account: &AccountId,
    device: &dmsg_types::user::DeviceInput,
    kem: Option<&PairingPqKem>,
) -> Result<Option<(String, Vec<u8>)>> {
    let Some(kem) = kem else {
        return Ok(None);
    };
    validate_pq_kem_public(&kem.suite, &kem.public_key)?;
    let msg = pairing_pq_kem_message(home, account, device.device_id, &kem.suite, &kem.public_key);
    verify(&device.signing_pub, msg.as_slice(), kem.proof.as_slice())?;
    Ok(Some((kem.suite.clone(), kem.public_key.clone())))
}

/// Whether a joining device may attach its X-Wing key to a pairing or
/// succession token. Older clients reject any unknown token field, so the key
/// travels only when every device that may approve has registered a PQ key, or
/// when the account no longer enrolls a classic vault device anyway.
pub(crate) fn token_carries_pq_kem<'a>(
    state: &AccountState,
    mut approvers: impl Iterator<Item = &'a Hash>,
) -> bool {
    let security = &state.security;
    security
        .pq
        .as_ref()
        .is_some_and(|p| p.pq_lock || p.offline_recovery_digest.is_some())
        || state
            .info
            .current_root
            .as_ref()
            .is_some_and(|root| root.suite == crate::pqc::ROOT_SUITE_V4)
        || approvers.all(|id| security.pq_commitments.contains_key(id))
}

pub(crate) fn check_pairing_pq_lock(security: &Security, pairing: &PairingRequest) -> Result<()> {
    if security
        .pq
        .as_ref()
        .is_some_and(|p| p.pq_lock || p.offline_recovery_digest.is_some())
        && pairing
            .device
            .capabilities
            .contains(&dmsg_types::user::Capability::VaultUnlock)
        && pairing.pq_kem.is_none()
    {
        return Err(Error::Forbidden);
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Pairing {
    format: String,
    home: Principal,
    request: AccountMutation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pq_kem: Option<PairingPqKem>,
}

/// A provisional device's request and metadata from the same session.
pub struct PairingToken {
    /// The existing `dmsg-device-request/2` proof.
    pub token: String,
    /// The requesting device.
    pub device_id: Hash,
    /// Its authenticated account's home.
    pub home: Principal,
    /// Its authenticated account.
    pub account: AccountId,
    /// The request deadline, in milliseconds.
    pub expires_at: u64,
}

/// A pairing request another device produced, after its checks.
#[derive(Clone, Debug)]
pub struct PairingRequest {
    /// The account the device asks to join.
    pub account: AccountId,
    /// The requesting device's enrollment record.
    pub device: dmsg_types::user::DeviceInput,
    /// The signed `AddDevice` / `AddSuccessor` mutation (or synthetic wrapper for `EnrollPacket`).
    pub mutation: AccountMutation,
    /// Optional verified PQ KEM public key carried by upgraded joining devices.
    pub pq_kem: Option<(String, Vec<u8>)>,
    /// Optional unified single-approval enrollment packet (`dmsg-device-enroll/1`).
    pub enroll: Option<EnrollPacket>,
    /// Optional active device to replace (`EnrollDevice.replaces`).
    pub replaces: Option<Hash>,
}

impl PairingRequest {
    pub(crate) fn from_enroll(packet: EnrollPacket, pq_kem: Option<(String, Vec<u8>)>) -> Self {
        let expected_version = packet
            .legacy_fallback
            .as_ref()
            .map_or(0, |legacy| legacy.expected_version);
        let mutation = AccountMutation {
            account_id: packet.account,
            expected_version,
            command: AccountCommand::EnrollDevice {
                device: packet.device.clone(),
                proof: packet.proof,
                pq_public_key: None,
                approval_key: packet.approval_key.clone(),
                pending_auth: packet.pending_auth.clone(),
                replaces: packet.replaces,
            },
            approval: Approval {
                device_id: packet.device.device_id,
                security_epoch: 0,
                sequence: 0,
                request_id: packet.request_id,
                expires_at: packet.expires_at,
                signature: Ed25519Signature::new([0; 64]),
                hardware: None,
            },
        };
        Self {
            account: packet.account,
            device: packet.device.clone(),
            mutation,
            pq_kem,
            replaces: packet.replaces,
            enroll: Some(packet),
        }
    }

    /// Apply administrator-chosen role, capabilities and replacement target.
    ///
    /// Unified `dmsg-device-enroll/1` tokens allow adjusting role, grantable
    /// capabilities and `replaces` without invalidating the joining device's PoP.
    /// Classic tokens only allow exact matches with what the joining device signed.
    pub fn apply_admin_choice(
        &mut self,
        chosen_device: dmsg_types::user::DeviceInput,
        chosen_replaces: Option<Hash>,
    ) -> Result<()> {
        ensure(
            chosen_device.device_id == self.device.device_id
                && chosen_device.signing_pub == self.device.signing_pub
                && chosen_device.hpke_pub == self.device.hpke_pub,
            Error::IntegrityFailed,
        )?;
        dmsg_protocol::DeviceInputExt::validate(&chosen_device)?;
        if self.enroll.is_some() {
            self.device = chosen_device;
            self.replaces = chosen_replaces;
            Ok(())
        } else {
            ensure(
                chosen_device == self.device && chosen_replaces == self.replaces,
                Error::UnsupportedProtocol,
            )?;
            Ok(())
        }
    }

    async fn prepare_enrollment<H: Hold>(
        &self,
        h: &H,
        state: &AccountState,
    ) -> Result<(AccountCommand, Option<(Hash, u64)>)> {
        check_pairing_pq_lock(&state.security, self)?;
        if self.pq_kem.is_none()
            && self
                .device
                .capabilities
                .contains(&dmsg_types::user::Capability::VaultUnlock)
        {
            Box::pin(crate::root::check_classic_pairing_root(h, state)).await?;
        }
        if let Some(enroll) = &self.enroll {
            let own_id = h.with(|c| Ok(c.workspace.meta.device_id)).await?;
            if enrolls_devices(h, state.info.home_user).await? {
                if let Some(target) = self.replaces {
                    let target_dev = state.active(&target)?;
                    if target == own_id {
                        dmsg_protocol::check_enroll_successor(&target_dev.input, &self.device)?;
                    }
                }
                let pq_public_key = self
                    .pq_kem
                    .as_ref()
                    .filter(|_| state.security.supports_pq())
                    .map(|(_, key)| serde_bytes::ByteBuf::from(key.clone()));
                return Ok((
                    AccountCommand::EnrollDevice {
                        device: self.device.clone(),
                        proof: enroll.proof,
                        pq_public_key,
                        approval_key: enroll.approval_key.clone(),
                        pending_auth: enroll.pending_auth.clone(),
                        replaces: self.replaces,
                    },
                    Some((enroll.request_id, state.info.account_version)),
                ));
            }
            // After AddSuccessor the predecessor may no longer bind a login.
            // A hardware-protected BindAuth needs a separate approval as well.
            // Refuse before registering a device its login cannot use.
            if enroll.pending_auth.as_ref().is_some_and(|auth| {
                !state.info.auth_bindings.contains(&auth.principal)
                    && (self.replaces.is_some()
                        || state
                            .info
                            .hardware_policy
                            .contains(&HardwarePurpose::AccountControl))
            }) {
                return Err(Error::UnsupportedProtocol);
            }
            let legacy = enroll
                .legacy_fallback
                .as_ref()
                .ok_or(Error::UnsupportedProtocol)?;
            ensure(
                enroll.device == self.device && legacy.predecessor == self.replaces,
                Error::UnsupportedProtocol,
            )?;
            ensure(
                legacy.expected_version == state.info.account_version,
                Error::VersionConflict,
            )?;
            let pq_public_key = self
                .pq_kem
                .as_ref()
                .filter(|_| state.security.supports_pq())
                .map(|(_, key)| serde_bytes::ByteBuf::from(key.clone()));
            let command = match legacy.predecessor {
                Some(pred) => {
                    ensure(pred == own_id, Error::UnsupportedProtocol)?;
                    AccountCommand::AddSuccessor {
                        device: self.device.clone(),
                        proof: legacy.proof,
                        pq_public_key,
                    }
                }
                None => AccountCommand::AddDevice {
                    device: self.device.clone(),
                    proof: legacy.proof,
                    pq_public_key,
                },
            };
            return Ok((command, Some((enroll.request_id, legacy.expected_version))));
        }
        ensure(
            self.mutation.expected_version == state.info.account_version,
            Error::VersionConflict,
        )?;
        let command = self.enrollment_command(&state.security)?;
        Ok((
            command,
            Some((
                self.mutation.approval.request_id,
                self.mutation.expected_version,
            )),
        ))
    }

    fn enrollment_command(&self, security: &Security) -> Result<AccountCommand> {
        check_pairing_pq_lock(security, self)?;
        let mut command = self.mutation.command.clone();
        let (AccountCommand::AddDevice { pq_public_key, .. }
        | AccountCommand::AddSuccessor { pq_public_key, .. }) = &mut command
        else {
            return Err(Error::IntegrityFailed);
        };
        // The joining device signed the token's companion key. Only the administrator
        // constructs the command; an upgraded home enrolls the key with the device,
        // which every policy that refuses classic vault devices requires.
        *pq_public_key = self
            .pq_kem
            .as_ref()
            .filter(|_| security.supports_pq())
            .map(|(_, key)| serde_bytes::ByteBuf::from(key.clone()));
        Ok(command)
    }
}

/// What the client reads of the registry's `get_handle_config`. The other
/// fields, such as the revenue account, stay the registry's own: a registry
/// that adds or lacks one still answers.
#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct HandleConfig {
    /// Every user home; the authoritative list accounts are routed with.
    pub user_homes: Vec<Principal>,
    /// The user homes accepting new accounts.
    pub registration_homes: Vec<Principal>,
    /// The ledger of registration charges.
    pub ledger: Principal,
    /// The ledger fee in base units.
    pub ledger_fee: u128,
}

async fn fetch_security_once(ic: &Ic, home: Principal, account: &AccountId) -> Result<Security> {
    let (batch, bundle) = Box::pin(join(
        security_batch(ic, home, std::slice::from_ref(account)),
        device_bundle(ic, home, account),
    ))
    .await;
    let batch = batch?;
    let pq_commitments = fetch_pq_commitments_if_present(ic, home, account, &batch).await?;
    verify_security_bundle(
        home,
        account,
        &batch,
        bundle?,
        pq_commitments,
        &ic.root_key(),
        now_ms(),
    )
}

/// The account's certified security as its user home answers now, read
/// with the public queries and verified, without a client.
///
/// # Errors
/// As [`verify_security`].
pub(crate) async fn fetch_security(
    ic: &Ic,
    home: Principal,
    account: &AccountId,
) -> Result<Security> {
    fetch_security_checked(ic, home, account, Seen::default(), false).await
}

pub(crate) async fn fetch_security_checked(
    ic: &Ic,
    home: Principal,
    account: &AccountId,
    seen: Seen,
    known: bool,
) -> Result<Security> {
    until_converged(
        |error| matches!(error, Error::PolicyStale),
        || async {
            let security = fetch_security_once(ic, home, account)
                .await
                .map_err(|error| account_read_error(error, known))?;
            security.check_version(seen)?;
            Ok(security)
        },
    )
    .await
}

/// The handle registry's user homes, checked against the configured pins.
///
/// # Errors
/// An inconsistent list returns `Error::IntegrityFailed`.
pub async fn user_homes(ic: &Ic, handle: Principal, pins: &[Principal]) -> Result<HandleConfig> {
    let config: HandleConfig = ic.query(handle, "get_handle_config", ()).await?;
    ensure(
        !config.user_homes.is_empty()
            && config
                .registration_homes
                .iter()
                .chain(pins)
                .all(|home| config.user_homes.contains(home)),
        Error::IntegrityFailed,
    )?;
    Ok(config)
}

/// The account of `ic`'s caller across `homes`, asking every home at once.
///
/// # Errors
/// Returns `Error::Unavailable` when any home cannot answer.
pub(crate) async fn find_account(
    ic: &Ic,
    homes: &[Principal],
) -> Result<Option<(Principal, AccountId)>> {
    let found = try_join_all(homes.iter().map(|home| async move {
        let found: Option<AccountId> = ic.query(*home, "my_account", ()).await?;
        Ok::<_, Error>(found.map(|account| (*home, account)))
    }))
    .await?;
    Ok(found.into_iter().flatten().next())
}

/// An account's certified security leaf (plus companion `pq/<account>` leaf
/// when the home supports schema 19) at `home`.
pub(crate) async fn security_batch(
    ic: &Ic,
    home: Principal,
    accounts: &[AccountId],
) -> Result<CertifiedBatch> {
    const METHOD: &str = "security_snapshot_with_pq_batch";
    match ic
        .query::<_, Result<CertifiedBatch>>(home, METHOD, (accounts,))
        .await
    {
        Ok(reply) => {
            let batch = query_value(reply)?.ok_or(Error::IntegrityFailed)?;
            for id in accounts {
                ensure(
                    batch
                        .entries
                        .iter()
                        .any(|e| e.key.as_slice() == pq_leaf_key(id)),
                    Error::IntegrityFailed,
                )?;
            }
            Ok(batch)
        }
        Err(error) if missing_query(&error, METHOD) => {
            let reply: Result<CertifiedBatch> = ic
                .query(home, "security_snapshot_batch", (accounts,))
                .await?;
            // Even an absent key has a witness in a successful batch.
            query_value(reply)?.ok_or(Error::IntegrityFailed)
        }
        Err(error) => Err(error),
    }
}

fn missing_query(error: &Error, method: &str) -> bool {
    matches!(error, Error::Unavailable(message)
        if message.contains(&format!("has no query method '{method}'")))
}

pub(crate) async fn fetch_pq_commitments_if_present(
    ic: &Ic,
    home: Principal,
    account: &AccountId,
    batch: &CertifiedBatch,
) -> Result<Option<BTreeMap<Hash, DevicePqCommitment>>> {
    let key = pq_leaf_key(account);
    let Some(certified) = batch
        .entries
        .iter()
        .find(|e| e.key.as_slice() == key.as_slice())
        .and_then(|e| e.value.as_ref())
    else {
        return Ok(None);
    };
    const METHOD: &str = "get_device_pq_commitments";
    let reply: Result<DevicePqKeysBundle> = match ic.query(home, METHOD, (account,)).await {
        Ok(reply) => reply,
        Err(error) if missing_query(&error, METHOD) => {
            ic.query(home, "get_device_pq_keys", (account, Vec::<Hash>::new()))
                .await?
        }
        Err(error) => return Err(error),
    };
    let Some(bundle) = query_value(reply)? else {
        return Ok(None);
    };
    // The two queries may straddle a key change: a different leaf is a stale
    // read to retry, while commitments that miss their own leaf are tampering.
    ensure(
        bundle.snapshot.as_ref().map(canonical).as_deref() == Some(certified.as_slice()),
        Error::PolicyStale,
    )?;
    Ok(Some(bundle.commitments))
}

/// Resolve the requested devices' X-Wing keys against their certified commitments.
/// Local keys (e.g. from a pairing token) and relay replies use the same checks.
/// A relay miss falls back to one batched canister query for the unresolved keys.
pub(crate) async fn fetch_verified_device_pq_keys(
    ic: &Ic,
    cloud: &Cloud,
    security: &Security,
    device_ids: Vec<Hash>,
    local_keys: &[(Hash, &[u8])],
) -> Result<BTreeMap<Hash, Vec<u8>>> {
    let commitments = &security.pq_commitments;
    let mut targets = device_ids;
    targets.retain(|id| commitments.contains_key(id));
    targets.sort();
    targets.dedup();

    // At most MAX_DEVICES certified recipients. One unavailable blob must not
    // prevent resolving another device whose only copy is on the relay.
    let reads = targets.into_iter().map(|id| async move {
        let expected = &commitments[&id];
        let local = local_keys.iter().find(|(device, key)| {
            *device == id && pq_kem_key_digest(&expected.kem_suite, key) == expected.kem_digest
        });
        let result = match local {
            Some((_, key)) => Ok(Some(key.to_vec())),
            None => cloud.public_pq_key("kem", &expected.kem_digest).await,
        };
        (id, result)
    });
    let mut verified = BTreeMap::new();
    let mut missing = BTreeMap::new();
    for (id, result) in futures_util::future::join_all(reads).await {
        match result {
            Ok(Some(key)) => {
                verify_kem_key(&commitments[&id], &key)?;
                verified.insert(id, key);
            }
            Ok(None) => {
                missing.insert(id, Error::IntegrityFailed);
            }
            Err(error @ Error::Unavailable(_)) => {
                missing.insert(id, error);
            }
            Err(error) => return Err(error),
        }
    }
    if !missing.is_empty() {
        let requested: Vec<Hash> = missing.keys().copied().collect();
        let reply: Result<DevicePqKeysBundle> = ic
            .query(
                security.snapshot.home_user,
                "get_device_pq_keys",
                (security.snapshot.account_id, requested),
            )
            .await?;
        let bundle = query_value(reply)?.ok_or(Error::PolicyStale)?;
        ensure(bundle.commitments == *commitments, Error::PolicyStale)?;
        for entry in bundle.keys {
            ensure(
                missing.remove(&entry.device_id).is_some(),
                Error::IntegrityFailed,
            )?;
            let expected = &commitments[&entry.device_id];
            ensure(
                entry.kem_suite == expected.kem_suite && entry.kem_digest == expected.kem_digest,
                Error::IntegrityFailed,
            )?;
            verify_kem_key(expected, &entry.kem_pub)?;
            verified.insert(entry.device_id, entry.kem_pub.into_vec());
        }
        if let Some(error) = missing_pq_key_error(missing) {
            return Err(error);
        }
    }
    Ok(verified)
}

/// Prefer `Error::Unavailable` deterministically when resolving multiple device
/// keys fails with a mix of relay outages and missing blobs, regardless of
/// `device_id` sort order (matching `dmsg_connect`).
fn missing_pq_key_error(missing: BTreeMap<Hash, Error>) -> Option<Error> {
    if missing.is_empty() {
        return None;
    }
    Some(
        missing
            .into_values()
            .find(|error| matches!(error, Error::Unavailable(_)))
            .unwrap_or(Error::IntegrityFailed),
    )
}

fn verify_kem_key(expected: &DevicePqCommitment, key: &[u8]) -> Result<()> {
    validate_pq_kem_public(&expected.kem_suite, key)?;
    ensure(
        pq_kem_key_digest(&expected.kem_suite, key) == expected.kem_digest,
        Error::IntegrityFailed,
    )
}

/// Fetch the authenticated account PQ policy view when the home supports schema 19.
pub(crate) async fn fetch_account_pq(
    ic: &Ic,
    security: &Security,
) -> Result<Option<AccountPqInfo>> {
    let Some(snapshot) = &security.pq else {
        return Ok(None);
    };
    let info: Result<AccountPqInfo> = ic
        .query(
            snapshot.home_user,
            "get_account_pq",
            (&snapshot.account_id,),
        )
        .await?;
    let info = info?;
    ensure(
        info.account_id == snapshot.account_id && info.home_user == snapshot.home_user,
        Error::IntegrityFailed,
    )?;
    ensure(
        info.pq_lock == snapshot.pq_lock
            && info.takeover_enabled == security.snapshot.recovery_enabled.unwrap_or(true)
            && info.recovery_delay_ms == security.snapshot.recovery_delay_ms
            && info.offline_recovery_digest == snapshot.offline_recovery_digest,
        Error::PolicyStale,
    )?;
    let digest = dmsg_protocol::validate_content_recovery_mode(&info.content_recovery)?;
    ensure(
        digest == snapshot.offline_recovery_digest,
        Error::IntegrityFailed,
    )?;
    Ok(Some(info))
}

/// An account's device map at `home`.
pub(crate) async fn device_bundle(
    ic: &Ic,
    home: Principal,
    account: &AccountId,
) -> Result<Result<(SecuritySnapshot, BTreeMap<Hash, Device>)>> {
    ic.query(home, "get_device_bundle", (account,)).await
}

/// Every canister a login delegation must reach: the registry and its
/// ledger, each user home with its COSE executor, commerce and
/// membership canisters, the ledgers those settle on, and the configured
/// wallet hub's ICP ledger, so the login's Principal can also pay as the payer.
///
/// # Errors
/// Returns `Error::Unavailable` when a query fails and
/// `Error::QuotaExceeded` beyond the 32 targets one login may name.
pub async fn login_targets(config: &Config) -> Result<Vec<Principal>> {
    let ic = Ic::anonymous(config).await?;
    let homes = user_homes(&ic, config.handle, &config.user_homes).await?;
    let mut targets = vec![config.handle, homes.ledger];
    let mut add = |canister: Principal| {
        if !targets.contains(&canister) {
            targets.push(canister);
        }
    };
    for home in homes.user_homes {
        let init: UserInit = ic.query(home, "user_config", ()).await?;
        for canister in [
            home,
            init.home_cose,
            init.commerce_canister,
            init.membership_canister,
        ] {
            add(canister);
        }
        let assets: Vec<dmsg_types::integration_billing::SettlementAssetView> = ic
            .query(init.commerce_canister, "settlement_assets", ())
            .await?;
        for asset in assets {
            add(asset.policy.ledger);
        }
    }
    if let Some(hub) = config.wallet.hub {
        let wallet: dmsg_types::wallet::HubInit = ic.query(hub, "get_hub_config", ()).await?;
        add(wallet.icp_ledger);
    }
    ensure(
        targets.len() <= crate::login::MAX_TARGETS,
        Error::QuotaExceeded,
    )?;
    Ok(targets)
}

/// A device as the account lists it.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct DeviceView {
    /// Device ID, hex.
    pub device_id: String,
    /// `Administrator` or `Member`.
    pub role: String,
    /// Capability names.
    pub capabilities: Vec<String>,
    /// Enrollment time in Unix milliseconds.
    pub added_at: u64,
    /// The approving device, hex.
    pub added_by: Option<String>,
    /// Revocation time in Unix milliseconds.
    pub revoked_at: Option<u64>,
    /// This device.
    pub current: bool,
    /// End-to-end encrypted human-readable device name, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// End-to-end encrypted platform summary (`macOS`, `iOS`, `Android`, etc.), when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

/// The account as this device last verified it.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct AccountView {
    /// Account ID.
    pub account: String,
    /// User home.
    pub home: String,
    /// Issuer URI.
    pub issuer: String,
    /// Account version.
    pub account_version: u64,
    /// Security epoch.
    pub security_epoch: u64,
    /// `Uninitialized`, `Ready` or `RekeyRequired`.
    pub vault_write_state: String,
    /// Committed root generation; 0 before the first.
    pub root_generation: u64,
    /// Every device, revoked ones included.
    pub devices: Vec<DeviceView>,
}

impl Client {
    /// The account's certified state, for display, from `state` already
    /// fetched, such as by a [`Self::warmup`] that ran without the client; no
    /// login needed.
    ///
    /// # Errors
    /// Returns `Error::RecoveryIncomplete` before the device has an account.
    pub fn account_view_of(&self, state: &Security) -> Result<AccountView> {
        let account = self.account()?.clone();
        ensure(
            state.snapshot.account_id == account.id,
            Error::Unavailable("the account changed".into()),
        )?;
        let meta_map = self.device_meta_map();
        let devices = state
            .devices
            .iter()
            .map(|(id, d)| {
                let meta = meta_map.get(id);
                DeviceView {
                    device_id: hex::encode(**id),
                    role: format!("{:?}", d.input.role),
                    capabilities: d
                        .input
                        .capabilities
                        .iter()
                        .map(|c| format!("{c:?}"))
                        .collect(),
                    added_at: d.added_at,
                    added_by: d.added_by.map(|h| hex::encode(*h)),
                    revoked_at: d.revoked_at,
                    current: *id == self.workspace.meta.device_id,
                    label: meta.and_then(|m| m.label.clone()),
                    platform: meta.and_then(|m| m.platform.clone()),
                }
            })
            .collect();
        let snapshot = &state.snapshot;
        Ok(AccountView {
            account: account.id.to_string(),
            home: account.home.to_text(),
            issuer: snapshot.issuer.clone(),
            account_version: snapshot.account_version,
            security_epoch: snapshot.security_epoch,
            vault_write_state: format!("{:?}", snapshot.vault_write_state),
            root_generation: snapshot.content_root_generation,
            devices,
        })
    }

    /// The login's account across every user home. A failed query leaves the
    /// answer unknown and is an error, never a reason to register again.
    ///
    /// # Errors
    /// Returns `Error::AuthRequired` without a login and `Error::Unavailable`
    /// when any home cannot answer.
    pub async fn locate(&self) -> Result<Option<(Principal, AccountId)>> {
        // Read the homes afresh: a home added since must not hide an
        // account and lead to a second registration.
        let ic = &self.session()?.ic;
        let homes = user_homes(ic, self.config.handle, &self.config.user_homes).await?;
        find_account(ic, &homes.user_homes).await
    }

    /// Fetch and verify the account's current state with the login,
    /// refusing anything older than this device has already seen.
    ///
    /// # Errors
    /// As [`verify_account`]; an older answer returns `Error::PolicyStale`.
    pub async fn refresh(&mut self, home: Principal, account: &AccountId) -> Result<AccountState> {
        self.refresh_checked(home, account, AccountRead::Current)
            .await
    }

    /// What this device saw of `account` and `home` before.
    pub(crate) fn seen(&self, home: Principal, account: &AccountId) -> Result<Seen> {
        let store = &self.workspace.store;
        Ok(Seen {
            version: store.meta(&observed_security_key(account))?,
            pq: store.meta(&observed_pq_key(home))?.unwrap_or(false),
        })
    }

    fn knows_account(&self, home: Principal, account: &AccountId) -> bool {
        self.located == Some((home, *account))
            || self
                .workspace
                .meta
                .account
                .as_ref()
                .is_some_and(|a| a.id == *account && a.home == home)
            || self
                .security
                .as_ref()
                .is_some_and(|s| s.snapshot.account_id == *account && s.snapshot.home_user == home)
    }

    async fn refresh_checked(
        &mut self,
        home: Principal,
        account: &AccountId,
        read: AccountRead,
    ) -> Result<AccountState> {
        let ic = self.session()?.ic.clone();
        let seen = self.seen(home, account)?;
        let known = !matches!(read, AccountRead::Current)
            || seen.version.is_some()
            || self.knows_account(home, account);
        let state = until_converged(
            |error| matches!(error, Error::PolicyStale),
            || async {
                let state = read_account_once(&ic, home, account)
                    .await
                    .map_err(|error| account_read_error(error, known))?;
                state.security.check_version(seen)?;
                if matches!(read, AccountRead::AfterRecovery) {
                    // An older replica may still have the pre-takeover device map.
                    ensure(
                        state.device(&self.workspace.meta.device_id).is_some(),
                        Error::PolicyStale,
                    )?;
                }
                Ok(state)
            },
        )
        .await?;
        self.record_verified_account(account, &state)?;
        Ok(state)
    }

    pub(crate) fn record_verified_account(
        &mut self,
        account: &AccountId,
        state: &AccountState,
    ) -> Result<()> {
        self.observe(account, &state.security)?;
        self.observe_recovery_deadline(state)?;
        self.observe_hardware(&state.info);
        self.verified_account = state.info.current_root.is_none().then(|| state.clone());
        Ok(())
    }

    pub(crate) fn take_fresh_verified_account(
        &mut self,
        account: &AccountId,
        now: u64,
    ) -> Result<Option<AccountState>> {
        let Some(state) = self.verified_account.take() else {
            return Ok(None);
        };
        let fresh = state.info.account_id == *account
            && now.saturating_sub(state.security.certified_at) <= VERIFIED_ACCOUNT_MAX_AGE_MS
            && self.security.as_ref().is_some_and(|s| {
                s.snapshot.account_id == *account && s.version() == state.security.version()
            })
            && state
                .security
                .check_version(self.seen(state.security.snapshot.home_user, account)?)
                .is_ok();
        Ok(fresh.then_some(state))
    }

    /// Fetch and verify the account's certified security with the public
    /// queries; works with or without a login.
    ///
    /// # Errors
    /// As [`verify_security`]; an older answer returns `Error::PolicyStale`.
    pub async fn refresh_security(
        &mut self,
        home: Principal,
        account: &AccountId,
    ) -> Result<Security> {
        let ic = self.reader().await?;
        let seen = self.seen(home, account)?;
        let known = seen.version.is_some() || self.knows_account(home, account);
        let security = fetch_security_checked(&ic, home, account, seen, known).await?;
        self.observe(account, &security)?;
        Ok(security)
    }

    /// Check this device's keys and the high-water mark, then keep `security`.
    pub(crate) fn observe(&mut self, account: &AccountId, security: &Security) -> Result<()> {
        if let Some(own) = security.device(&self.workspace.meta.device_id) {
            ensure(
                own.input.signing_pub == self.workspace.meta.signing_pub
                    && own.input.hpke_pub == self.workspace.meta.hpke_pub,
                Error::IntegrityFailed,
            )?;
        }
        let home = security.snapshot.home_user;
        let seen = self.seen(home, account)?;
        security.check_version(seen)?;
        self.workspace
            .store
            .set_meta(&observed_security_key(account), &security.version())?;
        if security.supports_pq() {
            if !seen.pq {
                self.workspace
                    .store
                    .set_meta(&observed_pq_key(home), &true)?;
            }
            self.pq_unsupported
                .remove(&(security.snapshot.home_user, security.snapshot.account_id));
        }
        self.observe_recovery(security)?;
        crate::vault::backup::remember_permissions(self, security)?;
        if self.verified_account.as_ref().is_some_and(|cached| {
            cached.info.account_id != *account
                || cached.security.version() != security.version()
                || cached.security.certified_at != security.certified_at
        }) {
            self.verified_account = None;
        }
        self.security = Some(security.clone());
        Ok(())
    }

    /// The pending journal entry, if the latest update is unsettled.
    ///
    /// # Errors
    /// Returns `Error::Locked` without unlocked keys.
    pub fn pending(&self) -> Result<Option<Journal>> {
        let journal: Option<Journal> = self.workspace.private(self.keys()?, JOURNAL)?;
        Ok(journal.filter(|j| matches!(j.stage, Stage::Prepared | Stage::Unknown)))
    }

    /// A provisional device can continue its own registration even after the
    /// home has confirmed it and the following binding read was interrupted.
    pub(crate) fn registration_started(&self) -> Result<bool> {
        let (Some(keys), Some(login)) = (&self.keys, &self.login) else {
            return Ok(false);
        };
        Ok(self
            .workspace
            .private::<Journal>(keys, JOURNAL)?
            .is_some_and(|journal| {
                journal.caller == login.principal
                    && journal.stage != Stage::Rejected
                    && matches!(journal.request, Request::Create(input)
                    if input.device.device_id == self.workspace.meta.device_id)
            }))
    }

    /// Discard this sample login's provisional workspace if registration has
    /// not started or was refused. Keep the device and journal once the home
    /// may have accepted them, so initial setup can resume.
    ///
    /// # Errors
    /// Returns a storage error if the registration journal or files cannot be accessed.
    pub fn discard_unregistered_sample(&mut self, principal: Principal) -> Result<()> {
        if self.slot != crate::client::Slot::Login(principal) || !self.workspace.provisional() {
            return Ok(());
        }
        let started = match &self.keys {
            Some(keys) => self
                .workspace
                .private::<Journal>(keys, JOURNAL)?
                .is_some_and(|journal| journal.stage != Stage::Rejected),
            None => self.workspace.store.sealed(JOURNAL)?.is_some(),
        };
        if started {
            return Ok(());
        }
        let anchor = self.workspace.meta.anchor.clone();
        let dir = self.slot_dir(&self.slot);
        self.logout()?;
        std::fs::remove_dir_all(dir).map_err(crate::storage)?;
        if let (Some(anchor), Some(hw)) = (anchor, &self.anchor) {
            hw.discard_local_key(&anchor.handle)?;
        }
        Ok(())
    }

    /// The pre-reserved generation-1 root operation ID from this device's
    /// confirmed `create_account` journal entry, if present.
    pub(crate) fn confirmed_create_root_op_id(&self, account: &AccountId) -> Result<Option<Hash>> {
        let keys = self.keys()?;
        Ok(self
            .workspace
            .private::<Journal>(keys, JOURNAL)?
            .and_then(|journal| match journal.request {
                Request::Create(input)
                    if journal.stage == Stage::Confirmed
                        && journal.account == Some(*account)
                        && input.device.device_id == self.workspace.meta.device_id =>
                {
                    input.root_op_id
                }
                _ => None,
            }))
    }

    /// A confirmed update consumes this version even if the following query fails.
    fn confirm_version(&self, mutation: &AccountMutation) -> Result<()> {
        let key = observed_security_key(&mutation.account_id);
        let mut floor: (u64, u64, u64) = self.workspace.store.meta(&key)?.unwrap_or_default();
        let version = mutation
            .expected_version
            .checked_add(1)
            .ok_or(Error::IntegrityFailed)?;
        if version > floor.0 {
            floor.0 = version;
            self.workspace.store.set_meta(&key, &floor)?;
        }
        Ok(())
    }

    fn save_journal(&self, journal: &Journal) -> Result<()> {
        let keys = self.keys()?;
        if let Request::Mutate(mutation) = &journal.request
            && journal.stage == Stage::Confirmed
        {
            self.confirm_version(mutation)?;
        }
        self.workspace.put_private(keys, JOURNAL, journal)
    }

    async fn dispatch(&mut self, mut journal: Journal) -> Result<Journal> {
        self.verified_account = None;
        let login = self.session()?;
        ensure(journal.caller == login.principal, Error::AuthRequired)?;
        // Record `unknown` first: the home may commit before the reply is lost.
        journal.stage = Stage::Unknown;
        self.save_journal(&journal)?;
        let reply = match &journal.request {
            Request::Create(input) => login
                .ic
                .update::<_, Result<AccountId>>(journal.home, "create_account", (input,))
                .await?
                .map(Some),
            Request::Mutate(mutation) => {
                match login
                    .ic
                    .update::<_, Result<OperationReceipt>>(
                        journal.home,
                        "mutate_account",
                        (mutation,),
                    )
                    .await?
                {
                    Ok(receipt) => {
                        ensure(receipt_matches(mutation, &receipt), Error::IntegrityFailed)?;
                        Ok(None)
                    }
                    Err(error) => Err(error),
                }
            }
        };
        match reply {
            Ok(account) => {
                if account.is_some() {
                    journal.account = account;
                }
                journal.stage = Stage::Confirmed;
                self.save_journal(&journal)?;
                Ok(journal)
            }
            Err(error) => {
                // An expired or pruned receipt after an earlier dispatch is no
                // proof the request never committed; keep it for reconciling.
                if !matches!(error, Error::ResultExpired | Error::Expired)
                    || matches!(journal.request, Request::Create(_))
                {
                    journal.stage = Stage::Rejected;
                    self.save_journal(&journal)?;
                }
                Err(error)
            }
        }
    }

    /// Settle an unsettled update by its operation ID before anything new.
    ///
    /// # Errors
    /// Returns the home's verdict; `Error::ExecutionUnknown` when it is still unknown.
    pub async fn resume(&mut self) -> Result<Option<Journal>> {
        let Some(mut journal) = self.pending()? else {
            return Ok(None);
        };
        match &journal.request {
            Request::Create(_) => {
                if let Some((home, account)) = self.locate().await? {
                    ensure(home == journal.home, Error::IntegrityFailed)?;
                    journal.account = Some(account);
                    journal.stage = Stage::Confirmed;
                    self.save_journal(&journal)?;
                    return Ok(Some(journal));
                }
            }
            Request::Mutate(mutation) => {
                let found: Result<OperationReceipt> = self
                    .session()?
                    .ic
                    .query(
                        journal.home,
                        "get_operation",
                        (&mutation.account_id, &mutation.approval.request_id),
                    )
                    .await?;
                // Missing receipts are ResultExpired. NotFound means the replica
                // cannot see the account that authorized this mutation yet.
                match found.map_err(|error| account_read_error(error, true)) {
                    Ok(receipt) => {
                        ensure(receipt_matches(mutation, &receipt), Error::IntegrityFailed)?;
                        journal.stage = Stage::Confirmed;
                        self.save_journal(&journal)?;
                        return Ok(Some(journal));
                    }
                    Err(Error::ResultExpired) => {
                        let mutation = mutation.clone();
                        let state = self.refresh(journal.home, &mutation.account_id).await?;
                        let device = state.device(&mutation.approval.device_id);
                        // A certified time past the deadline with the version and
                        // sequence unchanged proves the request can never apply.
                        if state.security.certified_at >= mutation.approval.expires_at
                            && state.info.account_version == mutation.expected_version
                            && device.map(|d| d.next_sequence) == Some(mutation.approval.sequence)
                        {
                            journal.stage = Stage::Rejected;
                            self.save_journal(&journal)?;
                            return Err(Error::Expired);
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        self.dispatch(journal).await.map(Some)
    }

    /// Create an account, or finish its interrupted initial root setup.
    /// Repeating this after setup opens the committed root without rotating it.
    ///
    /// # Errors
    /// As [`Self::create_account`], plus network, verification or device
    /// authorization failures while opening or committing the initial root.
    /// An existing account must already be bound to this unlocked device.
    pub async fn initialize_account(&mut self) -> Result<(AccountRef, u64)> {
        if let Some(prepared) = self.prepare_initialize_account().await? {
            let key = prepared.open();
            self.complete_login_unlock(prepared, key).await?;
        }
        self.finish_initialize_account().await
    }

    /// Finish the initial root on this already bound, unlocked workspace.
    /// Hosts can resume this phase without registering or prompting again.
    ///
    /// # Errors
    /// As [`Self::initialize_account`].
    pub async fn finish_initialize_account(&mut self) -> Result<(AccountRef, u64)> {
        self.keys()?;
        let account = self.account()?.clone();
        let generation = self.initialize_root().await?;
        Ok((account, generation))
    }

    /// Create and bind the account before root setup, returning any hardware
    /// confirmation for the host to run outside the client executor. After
    /// completing it, [`Self::finish_initialize_account`] finishes the root setup.
    ///
    /// # Errors
    /// As [`Self::initialize_account`].
    pub async fn prepare_initialize_account(&mut self) -> Result<Option<LoginUnlock>> {
        if self.keys.is_none() && self.locked_initial_setup_pending()? {
            return self.prepare_unlock().await;
        }
        self.keys()?;
        if self.workspace.provisional() {
            self.prepare_create_account()
                .await
                .map(|(_, prepared)| prepared)
        } else {
            Ok(None)
        }
    }

    /// Create the login's account with this provisional device as its first
    /// administrator, then bind the workspace to it.
    ///
    /// # Errors
    /// Returns `Error::Forbidden` when the workspace already has an account
    /// and `Error::IdempotencyConflict` when the login already owns one.
    pub async fn create_account(&mut self) -> Result<AccountRef> {
        let (account, prepared) = self.prepare_create_account().await?;
        if let Some(prepared) = prepared {
            let key = prepared.open();
            self.complete_login_unlock(prepared, key).await?;
        }
        Ok(account)
    }

    async fn prepare_create_account(&mut self) -> Result<(AccountRef, Option<LoginUnlock>)> {
        ensure(self.workspace.provisional(), Error::Forbidden)?;
        if let Err(error) = self.resume().await
            && !(error == Error::Expired && self.pending()?.is_none())
        {
            return Err(error);
        }
        // Registration can already be confirmed when the following device
        // check or unlock-secret read loses its reply. Finish that binding.
        if let Some(Journal {
            stage: Stage::Confirmed,
            request: Request::Create(input),
            account: Some(account),
            home,
            caller,
        }) = self.workspace.private(self.keys()?, JOURNAL)?
        {
            ensure(caller == self.session()?.principal, Error::AuthRequired)?;
            ensure(
                input.device.device_id == self.workspace.meta.device_id,
                Error::IntegrityFailed,
            )?;
            return self
                .prepare_join(home, account, AccountRead::AfterRegistration)
                .await;
        }
        let (ic, caller, cloud) = {
            let login = self.session()?;
            (login.ic.clone(), login.principal, self.cloud.clone())
        };
        let homes = user_homes(&ic, self.config.handle, &self.config.user_homes).await?;
        let selected = pick_registration_home(
            &homes.registration_homes,
            caller,
            self.admission_cache.as_ref(),
            now_ms(),
        );
        let home = selected
            .as_ref()
            .map(|(home, _)| *home)
            .map_err(Clone::clone);
        let preflight = Box::pin(resolve_registration_preflight(
            find_account(&ic, &homes.user_homes),
            async {
                ic.query::<_, UserInit>(home.clone()?, "user_config", ())
                    .await
            },
            async {
                let (home, cached_ticket) = selected?;
                let ticket = match cached_ticket {
                    Some(ticket) => ticket,
                    None => cloud.admission(home, caller).await?,
                };
                self.admission_cache = Some((home, caller, ticket.clone()));
                Ok(ticket)
            },
        ))
        .await?;
        let admission = match preflight {
            RegistrationPreflight::Existing(found) => {
                self.located = Some(found);
                return Err(Error::IdempotencyConflict);
            }
            RegistrationPreflight::Ready(ticket) => ticket,
        };
        let home = home?;
        let now = now_ms();
        let mut input = CreateAccount {
            device: self.workspace.device_input(ControllerRole::Administrator),
            op_id: Hash::new(random_id()),
            expires_at: now + APPROVAL_MS,
            proof: Ed25519Signature::new([0; 64]),
            admission,
            root_op_id: Some(Hash::new(random_id())),
        };
        let message = digest(
            "dmsg/create-account/v1",
            &(home, caller, &input.device, input.op_id, input.expires_at),
        );
        input.proof = Ed25519Signature::new(sign(&self.keys()?.signing, message.as_slice()));
        let journal = Journal {
            home,
            caller,
            account: None,
            request: Request::Create(input),
            stage: Stage::Prepared,
        };
        self.save_journal(&journal)?;
        // Retries after dispatch use the journal. A definitive rejection should
        // allow the next attempt to pick a different home or obtain a new ticket.
        self.admission_cache = None;
        let journal = self.dispatch(journal).await?;
        self.prepare_join(
            home,
            journal.account.ok_or(Error::IntegrityFailed)?,
            AccountRead::AfterRegistration,
        )
        .await
    }

    /// Bind a provisional workspace whose device the account has approved.
    ///
    /// # Errors
    /// Returns `Error::DeviceNotApproved` until an administrator approves it.
    pub async fn join(&mut self, home: Principal, account: AccountId) -> Result<AccountRef> {
        let (reference, prepared) = self
            .prepare_join(home, account, AccountRead::Current)
            .await?;
        if let Some(prepared) = prepared {
            let key = prepared.open();
            self.complete_login_unlock(prepared, key).await?;
        }
        Ok(reference)
    }

    pub(crate) async fn prepare_join(
        &mut self,
        home: Principal,
        account: AccountId,
        read: AccountRead,
    ) -> Result<(AccountRef, Option<LoginUnlock>)> {
        if !matches!(read, AccountRead::AfterRegistration) {
            let state = self.refresh_checked(home, &account, read).await?;
            return self
                .prepare_join_with_state(home, account, state, None)
                .await;
        }
        let ic = self.session()?.ic.clone();
        let device_id = self.workspace.meta.device_id;
        let (state, first_secret) = Box::pin(try_join(
            async {
                let state = self.refresh_checked(home, &account, read).await?;
                if let Err(error) = state.active(&device_id) {
                    // Another device registered first. Cancel the speculative
                    // secret query and let this device proceed to pairing.
                    self.located = Some((home, account));
                    return Err(error);
                }
                Ok(state)
            },
            async { Ok(fetch_unlock_secret_once(&ic, home, &account, device_id, true).await) },
        ))
        .await?;
        let secret = match first_secret {
            Ok(secret) => Some(secret),
            Err(Error::PolicyStale | Error::DeviceNotApproved) => None,
            Err(error) => return Err(error),
        };
        self.prepare_join_with_state(home, account, state, secret)
            .await
    }

    pub(crate) async fn prepare_join_with_state(
        &mut self,
        home: Principal,
        account: AccountId,
        state: AccountState,
        secret: Option<zeroize::Zeroizing<crate::crypto::Key>>,
    ) -> Result<(AccountRef, Option<LoginUnlock>)> {
        state.active(&self.workspace.meta.device_id)?;
        let secret = match secret {
            Some(secret) => secret,
            None => {
                until_converged(
                    |error| matches!(error, Error::PolicyStale | Error::DeviceNotApproved),
                    || self.unlock_secret(home, &account),
                )
                .await?
            }
        };
        let reference = AccountRef {
            id: account,
            home,
            issuer: state.info.issuer.clone(),
        };
        let keys = self.keys.take().ok_or(Error::Locked)?;
        let bound = self.workspace.bind(&keys, reference.clone(), &secret);
        self.keys = Some(keys);
        bound.inspect_err(|_| self.lock())?;
        self.workspace.meta.login_unlocked_at = Some(now_ms());
        self.workspace.save_meta()?;
        self.located = None;
        // A login's own workspace becomes the account's.
        self.adopt(&account)?;
        self.settle_joined_handover(&state)?;
        let prepared = self.prepare_login_keys(secret)?;
        Ok((reference, prepared))
    }

    /// The user home's unlock secret of this device.
    ///
    /// # Errors
    /// A revoked or unknown device returns `Error::DeviceNotApproved`.
    pub async fn unlock_secret(
        &self,
        home: Principal,
        account: &AccountId,
    ) -> Result<zeroize::Zeroizing<crate::crypto::Key>> {
        fetch_unlock_secret_once(
            &self.session()?.ic,
            home,
            account,
            self.workspace.meta.device_id,
            self.knows_account(home, account),
        )
        .await
    }

    /// Apply a device-approved mutation. An active device can dispute a
    /// recovery or manage its own approval key; other changes need an
    /// administrator with RootManage.
    /// `fixed` carries the request ID and version a pairing request bound.
    ///
    /// # Errors
    /// Returns `Error::Pending` while an earlier update is unsettled and
    /// `Error::Forbidden` for a device without the required rights.
    pub async fn mutate(
        &mut self,
        command: AccountCommand,
        fixed: Option<(Hash, u64)>,
    ) -> Result<AccountState> {
        ensure(self.pending()?.is_none(), Error::Pending)?;
        let account = self.account()?.clone();
        let state = self.refresh(account.home, &account.id).await?;
        if fixed.is_some() {
            return self.mutate_with_state(&state, command, fixed).await;
        }
        let done = self.mutate_with_state(&state, command.clone(), None).await;
        // Another device changed the account since it was read, such as by
        // adding its keys, and the home refused this change. Nothing here is
        // bound to the version read, so sign it once more for the new one.
        if !matches!(done, Err(Error::VersionConflict)) || self.pending()?.is_some() {
            return done;
        }
        let state = self.refresh(account.home, &account.id).await?;
        self.mutate_with_state(&state, command, None).await
    }

    /// Apply a device-approved mutation using freshly verified `state`.
    pub(crate) async fn mutate_with_state(
        &mut self,
        state: &AccountState,
        command: AccountCommand,
        fixed: Option<(Hash, u64)>,
    ) -> Result<AccountState> {
        let account = self.account()?.clone();
        self.dispatch_mutation_with_state(state, command, fixed)
            .await?;
        self.refresh(account.home, &account.id).await
    }

    /// Sign, journal and dispatch one device-approved mutation against `state`,
    /// stopping once the home's consensus receipt is confirmed and its version
    /// floor is persisted.
    pub(crate) async fn dispatch_mutation_with_state(
        &mut self,
        state: &AccountState,
        command: AccountCommand,
        fixed: Option<(Hash, u64)>,
    ) -> Result<()> {
        ensure(self.pending()?.is_none(), Error::Pending)?;
        let account = self.account()?.clone();
        let mutation = self.prepare_mutation(state, command, fixed)?;
        let journal = Journal {
            home: account.home,
            caller: self.session()?.principal,
            account: Some(account.id),
            request: Request::Mutate(mutation),
            stage: Stage::Prepared,
        };
        self.save_journal(&journal)?;
        self.dispatch(journal).await?;
        Ok(())
    }

    /// Check device rights and sign the mutation against freshly read
    /// account state, before journaling and sending it.
    pub(crate) fn prepare_mutation(
        &mut self,
        state: &AccountState,
        command: AccountCommand,
        fixed: Option<(Hash, u64)>,
    ) -> Result<AccountMutation> {
        let (mut mutation, message, purpose) =
            self.prepare_unsigned_mutation(state, command, fixed, u64::MAX, now_ms())?;
        mutation.approval.hardware = self.hardware_proof(&state.info, purpose, message)?;
        Ok(mutation)
    }

    /// Freeze replay fields and device signature before any hardware prompt.
    fn prepare_unsigned_mutation(
        &mut self,
        state: &AccountState,
        command: AccountCommand,
        fixed: Option<(Hash, u64)>,
        deadline: u64,
        now: u64,
    ) -> Result<(AccountMutation, Hash, Option<HardwarePurpose>)> {
        let account = self.account()?;
        let device = state.active(&self.workspace.meta.device_id)?;
        let anyone = match &command {
            AccountCommand::DisputeRecovery { .. } => true,
            AccountCommand::SetApprovalKey { device_id, .. }
            | AccountCommand::SetDevicePqKey { device_id, .. }
            | AccountCommand::SetDevicePqSigningKey { device_id, .. } => {
                *device_id == self.workspace.meta.device_id
            }
            _ => false,
        };
        ensure(
            anyone
                || (device.input.role == ControllerRole::Administrator
                    && device
                        .input
                        .capabilities
                        .contains(&dmsg_types::user::Capability::RootManage)),
            Error::Forbidden,
        )?;
        let ttl = match command {
            AccountCommand::AuthorizeHandle { .. } => HANDLE_APPROVAL_MS,
            _ => APPROVAL_MS,
        };
        let (request_id, version) =
            fixed.unwrap_or((Hash::new(random_id()), state.info.account_version));
        ensure(
            version == state.info.account_version,
            Error::VersionConflict,
        )?;
        let mut mutation = AccountMutation {
            account_id: account.id,
            expected_version: version,
            command,
            approval: Approval {
                device_id: self.workspace.meta.device_id,
                security_epoch: state.info.security_epoch,
                sequence: device.next_sequence,
                request_id,
                expires_at: (now + ttl).min(deadline),
                signature: Ed25519Signature::new([0; 64]),
                hardware: None,
            },
        };
        ensure(now < mutation.approval.expires_at, Error::Expired)?;
        let message = approval_message(
            account.home,
            &account.id,
            "dmsg/account/v2",
            &(mutation.expected_version, &mutation.command),
            &mutation.approval,
        );
        mutation.approval.signature =
            Ed25519Signature::new(sign(&self.keys()?.signing, message.as_slice()));
        let purpose = match &mutation.command {
            // With the policy off, a lost key must not prevent its own
            // replacement or retirement. A new key still proves possession.
            AccountCommand::SetApprovalKey { .. }
                if !state
                    .info
                    .hardware_policy
                    .contains(&HardwarePurpose::AccountControl) =>
            {
                None
            }
            AccountCommand::SetDevicePqKey { device_id, .. } => {
                let rotating = state.security.pq_commitments.contains_key(device_id);
                (*device_id != self.workspace.meta.device_id || rotating)
                    .then_some(HardwarePurpose::DeviceControl)
            }
            AccountCommand::SetDevicePqSigningKey { device_id, .. } => {
                let rotating = state
                    .security
                    .pq_commitments
                    .get(device_id)
                    .is_some_and(|c| c.sig_digest.is_some());
                (*device_id != self.workspace.meta.device_id || rotating)
                    .then_some(HardwarePurpose::DeviceControl)
            }
            AccountCommand::UpdatePrincipal { .. } => state
                .security
                .snapshot
                .principal_updated_at
                .is_none()
                .then_some(HardwarePurpose::PrincipalControl),
            command => command_purpose(command),
        };
        Ok((mutation, message, purpose))
    }

    /// A pairing request for the login's account, signed by this provisional
    /// device: a base64url token an administrator device approves.
    ///
    /// # Errors
    /// Returns `Error::NotFound` when the login has no account.
    pub async fn pair_request(&mut self, role: ControllerRole) -> Result<String> {
        Ok(pair_request(&self.hold(), role).await?.token)
    }

    fn pair_request_for(
        &mut self,
        home: Principal,
        account: AccountId,
        state: &AccountState,
        role: ControllerRole,
    ) -> Result<PairingToken> {
        ensure(self.workspace.provisional(), Error::Forbidden)?;
        ensure(
            state.device(&self.workspace.meta.device_id).is_none(),
            Error::IdempotencyConflict,
        )?;
        let device = self.workspace.device_input(role);
        let request_id = Hash::new(random_id());
        let message = digest(
            "dmsg/add-device/v1",
            &(
                home,
                &account,
                &device,
                state.info.account_version,
                request_id,
            ),
        );
        let proof = Ed25519Signature::new(sign(&self.keys()?.signing, message.as_slice()));
        let expires_at = now_ms() + APPROVAL_MS;
        let mutation = AccountMutation {
            account_id: account,
            expected_version: state.info.account_version,
            command: AccountCommand::AddDevice {
                device,
                proof,
                pq_public_key: None,
            },
            approval: Approval {
                device_id: self.workspace.meta.device_id,
                security_epoch: state.info.security_epoch,
                sequence: 0,
                request_id,
                expires_at,
                signature: Ed25519Signature::new([0; 64]),
                hardware: None,
            },
        };
        let approvers = state
            .info
            .devices
            .iter()
            .filter(|(_, d)| {
                d.revoked_at.is_none()
                    && d.input.role == ControllerRole::Administrator
                    && d.input
                        .capabilities
                        .contains(&dmsg_types::user::Capability::RootManage)
            })
            .map(|(id, _)| id);
        let pq_kem = if token_carries_pq_kem(state, approvers) {
            let pq_pub = self.ensure_local_pq_key()?;
            let proof = Ed25519Signature::new(sign(
                &self.keys()?.signing,
                pairing_pq_kem_message(
                    home,
                    &account,
                    self.workspace.meta.device_id,
                    XWING_SUITE,
                    &pq_pub,
                )
                .as_slice(),
            ));
            Some(PairingPqKem {
                suite: XWING_SUITE.into(),
                public_key: pq_pub.to_vec(),
                proof,
            })
        } else {
            None
        };
        self.located = Some((home, account));
        Ok(PairingToken {
            token: b64(&canonical(&Pairing {
                format: PAIRING.into(),
                home,
                request: mutation,
                pq_kem,
            })),
            device_id: self.workspace.meta.device_id,
            home,
            account,
            expires_at,
        })
    }

    /// The request a `DevicePair` approval enrolls, as the administrator set it.
    pub(crate) fn approved_pairing(
        &self,
        token: &str,
        device: &dmsg_types::user::DeviceInput,
        succession: bool,
        replaces: Option<Hash>,
    ) -> Result<PairingRequest> {
        // A handover comes in the unified format or in its own older one.
        let mut pairing = if succession && self.extract_enroll_packet(token)?.is_none() {
            self.inspect_succession(token)?.0
        } else {
            self.inspect_pairing(token)?
        };
        // Persisted legacy approvals predate the explicit replacement field.
        let replaces = if replaces.is_none() && succession && pairing.enroll.is_none() {
            pairing.replaces
        } else {
            replaces
        };
        pairing.apply_admin_choice(device.clone(), replaces)?;
        Ok(pairing)
    }

    /// The validated mutation used only by the approval state machine.
    pub(crate) fn inspect_pairing(&self, token: &str) -> Result<PairingRequest> {
        self.inspect_pairing_at(token, now_ms())
    }

    pub(crate) fn inspect_pairing_at(&self, token: &str, now: u64) -> Result<PairingRequest> {
        if let Ok(raw) = unb64(token)
            && raw.len() <= MAX_ENROLL_TOKEN
        {
            #[derive(Deserialize)]
            struct Header {
                format: String,
            }
            if let Ok(header) = cbor2::from_slice::<Header>(&raw)
                && header.format == DEVICE_ENROLL
            {
                return self.inspect_enroll_at(token, now);
            }
        }
        ensure(token.len() <= 4096, Error::QuotaExceeded)?;
        let packet: Pairing = decode(&unb64(token)?, 4096)?;
        let account = self.account()?;
        let request = packet.request;
        ensure(
            packet.format == PAIRING
                && packet.home == account.home
                && request.account_id == account.id,
            Error::IntegrityFailed,
        )?;
        ensure(
            request.approval.expires_at > now && request.approval.expires_at <= now + 300_000,
            Error::Expired,
        )?;
        let AccountCommand::AddDevice { device, proof, .. } = &request.command else {
            return Err(Error::IntegrityFailed);
        };
        let message = digest(
            "dmsg/add-device/v1",
            &(
                packet.home,
                &request.account_id,
                device,
                request.expected_version,
                request.approval.request_id,
            ),
        );
        verify(&device.signing_pub, message.as_slice(), proof.as_slice())?;
        let pq_kem = verify_pairing_pq_kem(
            packet.home,
            &request.account_id,
            device,
            packet.pq_kem.as_ref(),
        )?;
        Ok(PairingRequest {
            account: request.account_id,
            device: device.clone(),
            mutation: request,
            pq_kem,
            enroll: None,
            replaces: None,
        })
    }

    /// Extract and verify only the optional PQ KEM key carried in a pairing or
    /// succession token, without failing if the token's enrollment deadline
    /// has elapsed during post-commit follow-up or reconciliation.
    pub(crate) fn extract_pairing_pq_kem(
        &self,
        token: &str,
        succession: bool,
        expected_device: &dmsg_types::user::DeviceInput,
    ) -> Result<Option<(String, Vec<u8>)>> {
        if let Some(enroll) = self.extract_enroll_packet(token)? {
            ensure(
                enroll.device.device_id == expected_device.device_id
                    && enroll.device.signing_pub == expected_device.signing_pub
                    && enroll.device.hpke_pub == expected_device.hpke_pub,
                Error::IntegrityFailed,
            )?;
            return verify_pairing_pq_kem(
                enroll.home,
                &enroll.account,
                &enroll.device,
                enroll.pq_kem.as_ref(),
            );
        }
        if succession {
            return self.extract_succession_pq_kem(token, expected_device);
        }
        ensure(token.len() <= 4096, Error::QuotaExceeded)?;
        let packet: Pairing = decode(&unb64(token)?, 4096)?;
        let account = self.account()?;
        ensure(
            packet.format == PAIRING
                && packet.home == account.home
                && packet.request.account_id == account.id,
            Error::IntegrityFailed,
        )?;
        let AccountCommand::AddDevice { device, .. } = &packet.request.command else {
            return Err(Error::IntegrityFailed);
        };
        ensure(device == expected_device, Error::IntegrityFailed)?;
        verify_pairing_pq_kem(
            packet.home,
            &packet.request.account_id,
            device,
            packet.pq_kem.as_ref(),
        )
    }

    /// Approve a pairing request: enroll the device with one `EnrollDevice`, or
    /// with `AddDevice` / `AddSuccessor` at a user home not upgraded yet.
    ///
    /// # Errors
    /// As [`Self::mutate`].
    pub(crate) async fn approve_pairing(
        &mut self,
        request: &PairingRequest,
    ) -> Result<AccountState> {
        let account = self.account()?.clone();
        let state = self.refresh(account.home, &account.id).await?;
        let (command, fixed) = request.prepare_enrollment(&self.hold(), &state).await?;
        self.mutate_with_state(&state, command, fixed).await
    }

    /// Post-commit follow-up for a paired device or successor: register any
    /// unrecorded PQ KEM or approval key (against pre-upgrade homes or legacy
    /// tokens), rotate the content root when `RekeyRequired`, flush encrypted
    /// device display metadata, and queue any fallback login binding.
    pub(crate) async fn finish_device_pair(
        &mut self,
        token: &str,
        device: &dmsg_types::user::DeviceInput,
        succession: bool,
    ) -> Result<()> {
        let enroll = self.extract_enroll_packet(token)?;
        let legacy_succ_key = if enroll.is_none() && succession {
            self.extract_succession_approval_key(token, device)?
        } else {
            None
        };
        if let Some(pkt) = &enroll
            && (pkt.label.is_some() || pkt.platform.is_some())
        {
            let _ = self.record_device_meta(
                device.device_id,
                pkt.label.as_deref(),
                pkt.platform.as_deref(),
            );
        }
        let pq_kem = self.extract_pairing_pq_kem(token, succession, device)?;
        let account = self.account()?.clone();
        let mut state = self.refresh(account.home, &account.id).await?;
        if succession && let Some(packet) = &enroll {
            // A rejected or expired approval must not leave a handover task.
            self.ensure_enroll_succession_task(
                crate::succession::Side::Predecessor,
                packet,
                token,
                self.workspace.meta.device_id,
            )?;
        }
        let pq_lock = state.security.pq.as_ref().is_some_and(|p| p.pq_lock);
        if !state
            .security
            .pq_commitments
            .contains_key(&device.device_id)
        {
            if let Some((suite, public_key)) = &pq_kem {
                if !state.security.supports_pq()
                    || self.pq_unsupported.contains(&(account.home, account.id))
                {
                    ensure(!pq_lock, Error::Forbidden)?;
                } else {
                    match self
                        .mutate_with_state(
                            &state,
                            AccountCommand::SetDevicePqKey {
                                device_id: device.device_id,
                                suite: suite.clone(),
                                public_key: serde_bytes::ByteBuf::from(public_key.clone()),
                            },
                            None,
                        )
                        .await
                    {
                        Ok(updated) => state = updated,
                        Err(error) if !pq_lock && is_pq_unsupported_error(&error) => {
                            self.pq_unsupported.insert((account.home, account.id));
                        }
                        Err(error) => return Err(error),
                    }
                }
            } else if pq_lock
                && device
                    .capabilities
                    .contains(&dmsg_types::user::Capability::VaultUnlock)
            {
                return Err(Error::Forbidden);
            }
        }
        let fallback_key = enroll
            .as_ref()
            .and_then(|e| e.approval_key.clone())
            .or(legacy_succ_key);
        if let Some(key) = fallback_key
            && !state.info.approval_keys.contains_key(&device.device_id)
            && !state
                .info
                .hardware_policy
                .contains(&HardwarePurpose::AccountControl)
        {
            state = self
                .mutate_with_state(
                    &state,
                    AccountCommand::SetApprovalKey {
                        device_id: device.device_id,
                        key: Some(key),
                    },
                    None,
                )
                .await?;
        }
        if !succession
            && let Some(auth) = enroll.as_ref().and_then(|e| e.pending_auth.as_ref())
            && !state.info.auth_bindings.contains(&auth.principal)
            && !state
                .info
                .hardware_policy
                .contains(&HardwarePurpose::AccountControl)
            && !enrolls_devices(&self.hold(), account.home).await?
        {
            state = self
                .mutate_with_state(
                    &state,
                    AccountCommand::BindAuth {
                        principal: auth.principal,
                        nonce: auth.nonce,
                    },
                    None,
                )
                .await?;
        }
        let need_root_rotation = state.info.vault_write_state
            == dmsg_types::user::VaultWriteState::RekeyRequired
            || self.root_plan()?.is_some();
        if need_root_rotation {
            let pairing_key = pq_kem
                .as_ref()
                .map(|(_, key)| (device.device_id, key.as_slice()));
            self.rotate_root_with_pairing_key(pairing_key).await?;
        }
        let _ = self.flush_pending_device_meta();
        if let Some((suite, public_key)) = pq_kem {
            self.mirror_paired_pq_kem_best_effort(account.id, device.device_id, suite, public_key)
                .await;
        }
        Ok(())
    }

    /// Best-effort bounded relay upload of a newly paired/successor device's
    /// certified X-Wing KEM key so peers, web bridges, and immediate follow-up
    /// root rotations do not fail before the new device unlocks and syncs.
    /// If the upload fails or times out, the key stays queued in
    /// `pending_pq_mirrors` for local reuse and background retry.
    async fn mirror_paired_pq_kem_best_effort(
        &mut self,
        account: AccountId,
        device_id: Hash,
        suite: String,
        public_key: Vec<u8>,
    ) {
        let digest = pq_kem_key_digest(&suite, &public_key);
        let committed = self.security.as_ref().is_some_and(|sec| {
            sec.snapshot.account_id == account
                && sec.active(&device_id).is_ok()
                && sec
                    .pq_commitments
                    .get(&device_id)
                    .is_some_and(|c| c.kem_suite == suite && c.kem_digest == digest)
        });
        if !committed {
            return;
        }
        self.queue_paired_pq_kem(account, device_id, suite, public_key);
        let now = now_ms();
        if !self.pq_mirror_due(&digest, now) {
            return;
        }
        let prepared = {
            let Some(sec) = self.security.as_ref() else {
                return;
            };
            let Some((_, item)) = self.pending_pq_mirrors.get(&(account, digest)) else {
                return;
            };
            let Ok(signer) = self.signer(sec) else {
                return;
            };
            self.cloud.prepare_publish_pq_keys(
                &signer,
                &account,
                std::slice::from_ref(item),
                Some(&sec.evidence),
                now,
            )
        };
        let Ok(req) = prepared else {
            return;
        };
        self.pq_mirror_after
            .insert(digest, now + PQ_MIRROR_COOLDOWN_MS);
        let cloud = self.cloud.clone();
        if matches!(
            tokio::time::timeout(PAIRING_PQ_MIRROR_TIMEOUT, cloud.send(req)).await,
            Ok(Ok(_))
        ) {
            self.pq_mirror_after.insert(digest, u64::MAX);
            self.pending_pq_mirrors.remove(&(account, digest));
        }
    }

    /// Ensure this unlocked workspace holds an X-Wing device key sealed under
    /// `LDK` and return its 1,216-byte public key.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked and `Error::Unavailable` on storage failures.
    pub fn ensure_local_pq_key(&mut self) -> Result<[u8; XWING_PUBLIC_LEN]> {
        let keys = self.keys.as_mut().ok_or(Error::Locked)?;
        self.workspace.ensure_pq_key(keys)
    }

    /// Ensure this device's X-Wing public key is generated locally and
    /// registered under the account's certified `pq/<account>` leaf.
    ///
    /// Returns `Ok(true)` if a new `SetDevicePqKey` mutation was committed and
    /// `Ok(false)` if the certified leaf already commits to this device's key.
    ///
    /// # Errors
    /// Returns `Error::Locked`, `Error::AuthRequired`, or mutation errors.
    pub async fn ensure_device_pq_key(&mut self) -> Result<bool> {
        let pq_pub = self.ensure_local_pq_key()?;
        let account = self.account()?.clone();
        let device_id = self.workspace.meta.device_id;
        let state = self.refresh(account.home, &account.id).await?;
        state.active(&device_id)?;
        ensure(state.security.supports_pq(), Error::UnsupportedProtocol)?;
        let expected_digest = pq_kem_key_digest(XWING_SUITE, &pq_pub);
        if state
            .security
            .pq_commitments
            .get(&device_id)
            .is_some_and(|c| c.kem_suite == XWING_SUITE && c.kem_digest == expected_digest)
        {
            return Ok(false);
        }
        self.mutate_with_state(
            &state,
            AccountCommand::SetDevicePqKey {
                device_id,
                suite: XWING_SUITE.into(),
                public_key: serde_bytes::ByteBuf::from(pq_pub.to_vec()),
            },
            None,
        )
        .await?;
        Ok(true)
    }

    /// Ensure this device holds a local 32-byte ML-DSA-65 signing seed sealed
    /// under `LDK` and return its 1,952-byte public key.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked and `Error::Unavailable` on storage failures.
    pub fn ensure_local_pq_signing_key(&mut self) -> Result<[u8; crate::pqc::MLDSA65_PUBLIC_LEN]> {
        let keys = self.keys.as_mut().ok_or(Error::Locked)?;
        self.workspace.ensure_pq_signing_key(keys)
    }

    /// Ensure this device's ML-DSA-65 signing public key is generated locally
    /// and registered under the account's certified `pq/<account>` leaf
    /// (ensuring the X-Wing KEM key is registered first).
    ///
    /// Returns `Ok(true)` if a new `SetDevicePqSigningKey` mutation was
    /// committed and `Ok(false)` if the certified leaf already commits to it.
    ///
    /// # Errors
    /// Returns `Error::Locked`, `Error::AuthRequired`, or mutation errors.
    pub async fn ensure_device_pq_signing_key(&mut self) -> Result<bool> {
        let _ = self.ensure_device_pq_key().await?;
        let pq_sig_pub = self.ensure_local_pq_signing_key()?;
        let account = self.account()?.clone();
        let device_id = self.workspace.meta.device_id;
        let state = self.refresh(account.home, &account.id).await?;
        state.active(&device_id)?;
        let expected_digest = crate::pqc::pq_sig_key_digest(crate::pqc::MLDSA65_SUITE, &pq_sig_pub);
        if state
            .security
            .pq_commitments
            .get(&device_id)
            .is_some_and(|c| {
                c.sig_suite.as_deref() == Some(crate::pqc::MLDSA65_SUITE)
                    && c.sig_digest == Some(expected_digest)
            })
        {
            return Ok(false);
        }
        let pop_msg = crate::pqc::pq_signing_key_message(
            account.home,
            &account.id,
            device_id,
            crate::pqc::MLDSA65_SUITE,
            &pq_sig_pub,
        );
        let seed = self
            .keys()?
            .pq_signing
            .as_deref()
            .ok_or(Error::IntegrityFailed)?;
        let proof = crate::pqc::mldsa65_sign(seed, pop_msg.as_slice())?;
        self.mutate_with_state(
            &state,
            AccountCommand::SetDevicePqSigningKey {
                device_id,
                suite: crate::pqc::MLDSA65_SUITE.into(),
                public_key: serde_bytes::ByteBuf::from(pq_sig_pub.to_vec()),
                proof: serde_bytes::ByteBuf::from(proof),
            },
            None,
        )
        .await?;
        Ok(true)
    }

    /// Best-effort variant of [`Self::ensure_device_pq_key`] +
    /// [`Self::ensure_device_pq_signing_key`] that gracefully degrades when
    /// talking to a pre-upgrade `dmsg_user` canister.
    pub(crate) async fn ensure_device_pq_keys_best_effort(&mut self) -> bool {
        let Ok(account) = self.account().cloned() else {
            return false;
        };
        if self.pq_unsupported.contains(&(account.home, account.id)) {
            return false;
        }
        let mut changed = false;
        match self.ensure_device_pq_key().await {
            Ok(registered) => changed |= registered,
            Err(error) => {
                if is_pq_unsupported_error(&error) {
                    self.pq_unsupported.insert((account.home, account.id));
                }
                return false;
            }
        }
        changed |= self.ensure_device_pq_signing_key_best_effort().await;
        changed
    }

    /// Best-effort variant of [`Self::ensure_device_pq_signing_key`] that
    /// degrades silently when a pre-upgrade canister rejects `SetDevicePqSigningKey`.
    pub(crate) async fn ensure_device_pq_signing_key_best_effort(&mut self) -> bool {
        let Ok(account) = self.account().cloned() else {
            return false;
        };
        if self.pq_unsupported.contains(&(account.home, account.id)) {
            return false;
        }
        match self.ensure_device_pq_signing_key().await {
            Ok(registered) => registered,
            Err(error) => {
                if is_pq_unsupported_error(&error) {
                    self.pq_unsupported.insert((account.home, account.id));
                }
                false
            }
        }
    }
}

/// Outcome of a background or on-demand device PQ key enrollment pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPqOutcome {
    /// Whether this pass committed a new X-Wing KEM public key for this device.
    pub registered_kem: bool,
    /// Whether this pass committed a new ML-DSA-65 signing key for this device.
    pub registered_sig: bool,
    /// Whether this administrator device can now silently upgrade the account's
    /// content root to `RootBundle v4` (all active `VaultUnlock` devices have PQ keys).
    pub root_upgrade_ready: bool,
}

pub(crate) fn is_pq_unsupported_error(error: &Error) -> bool {
    match error {
        Error::UnsupportedProtocol => true,
        Error::Unavailable(message) => {
            let lower = message.to_ascii_lowercase();
            lower.contains("candid")
                || lower.contains("canister_error")
                || lower.contains("canister error")
                || lower.contains("unknown variant")
                || lower.contains("cannot parse")
                || lower.contains("fail to decode")
                || lower.contains("method not found")
                || lower.contains("ic0302")
                || lower.contains("ic0503")
                || lower.contains("has no update method")
                || lower.contains("has no query method")
        }
        _ => false,
    }
}

fn can_upgrade_pq_root(security: &Security, device_id: &Hash) -> bool {
    use dmsg_types::user::{Capability, VaultWriteState};
    security.snapshot.vault_write_state == VaultWriteState::Ready
        && security.pq.as_ref().is_some_and(|p| !p.pq_root_strict)
        && security.active(device_id).is_ok_and(|d| {
            d.input.role == ControllerRole::Administrator
                && d.input.capabilities.contains(&Capability::RootManage)
                && d.input.capabilities.contains(&Capability::VaultUnlock)
        })
        && security.all_vault_devices_pq()
}

pub(crate) fn is_pq_root_upgrade_ready(state: &AccountState, device_id: &Hash) -> bool {
    state.info.current_root.as_ref().is_some_and(|root| {
        root.suite != crate::pqc::ROOT_SUITE_V4 || root.recovery_enabled == Some(false)
    }) && can_upgrade_pq_root(&state.security, device_id)
}

/// Key updates advance the device's approval sequence. Keep the confirmed
/// version before querying, even if the replica still lags.
async fn enroll_device_key<H: Hold>(
    h: &H,
    ic: &Ic,
    account: &AccountRef,
    generation: u64,
    mutation: &AccountMutation,
) -> Result<Option<AccountState>> {
    let reply: Result<Result<OperationReceipt>> =
        ic.update(account.home, "mutate_account", (mutation,)).await;
    match reply {
        Ok(Ok(receipt)) => {
            ensure(receipt_matches(mutation, &receipt), Error::IntegrityFailed)?;
            h.with(|c| {
                ensure(c.session_generation == generation, Error::Locked)?;
                c.confirm_version(mutation)
            })
            .await?;
        }
        Ok(Err(error)) | Err(error) if is_pq_unsupported_error(&error) => {
            h.with(|c| {
                ensure(c.session_generation == generation, Error::Locked)?;
                c.pq_unsupported.insert((account.home, account.id));
                Ok(())
            })
            .await?;
            return Ok(None);
        }
        Ok(Err(error)) | Err(error) => return Err(error),
    }
    let state = read_known_account(h, ic, account.home, &account.id).await?;
    h.with(|c| {
        ensure(c.session_generation == generation, Error::Locked)?;
        c.observe(&account.id, &state.security)
    })
    .await?;
    Ok(Some(state))
}

/// Ensure this unlocked device's X-Wing KEM and ML-DSA-65 signing keys are
/// registered under `pq/<account>`, waiting on the user home without holding
/// the client lock.
///
/// Fast-paths with zero network calls once both keys are already committed in
/// cached certified security and neither key is due for relay publication
/// (unless an administrator can upgrade a classical root to `RootBundle v4`).
/// Degrades silently against pre-upgrade canisters.
///
/// # Errors
/// Returns `Error::Locked` if locked mid-pass or IC transport errors on
/// unexpected failures.
pub async fn sync_device_pq_keys<H: Hold>(h: &H) -> Result<SyncPqOutcome> {
    let prep = h
        .with(|c| {
            if c.keys.is_none() || c.session().is_err() || c.pending()?.is_some() {
                return Ok(None);
            }
            let Ok(account) = c.account().cloned() else {
                return Ok(None);
            };
            if c.pq_unsupported.contains(&(account.home, account.id)) {
                return Ok(None);
            }
            let pq_pub = c.ensure_local_pq_key()?;
            let pq_sig_pub = c.ensure_local_pq_signing_key()?;
            let kem_digest = pq_kem_key_digest(XWING_SUITE, &pq_pub);
            let sig_digest = crate::pqc::pq_sig_key_digest(crate::pqc::MLDSA65_SUITE, &pq_sig_pub);
            let device_id = c.workspace.meta.device_id;
            let mut mirror_only = None;
            let mut enrolled = false;
            if let Some(sec) = &c.security
                && sec.snapshot.account_id == account.id
                && sec.pq_commitments.get(&device_id).is_some_and(|entry| {
                    entry.kem_suite == XWING_SUITE
                        && entry.kem_digest == kem_digest
                        && entry.sig_suite.as_deref() == Some(crate::pqc::MLDSA65_SUITE)
                        && entry.sig_digest == Some(sig_digest)
                })
            {
                enrolled = true;
                let maybe_upgrade = sec.snapshot.content_root_digest != c.pq_v4_vetkd_root
                    && can_upgrade_pq_root(sec, &device_id);
                let now = now_ms();
                if !maybe_upgrade {
                    if !c.pq_mirror_due(&kem_digest, now)
                        && !c.pq_mirror_due(&sig_digest, now)
                        && !c.has_due_pending_pq_mirror(&account.id, sec, now)
                    {
                        return Ok(None);
                    }
                    if crate::client::fresh(sec, &account.id) && sec.active(&device_id).is_ok() {
                        mirror_only = Some(sec.clone());
                    }
                }
            }
            Ok(Some((
                account,
                device_id,
                c.session_generation,
                c.session()?.ic.clone(),
                pq_pub,
                pq_sig_pub,
                kem_digest,
                sig_digest,
                mirror_only,
                enrolled,
            )))
        })
        .await?;
    let Some((
        account,
        device_id,
        generation,
        ic,
        pq_pub,
        pq_sig_pub,
        kem_digest,
        sig_digest,
        mirror_only,
        enrolled,
    )) = prep
    else {
        return Ok(SyncPqOutcome::default());
    };

    if let Some(security) = mirror_only {
        mirror_device_pq_keys_hold(
            h,
            &account.id,
            generation,
            &security,
            device_id,
            &pq_pub,
            kem_digest,
            &pq_sig_pub,
            sig_digest,
        )
        .await;
        return Ok(SyncPqOutcome::default());
    }

    // From reading the account until the last key is in, nothing else signs
    // with this device's sequence.
    let alone = if enrolled {
        None
    } else {
        match crate::enrollment::adding_keys(h).await? {
            Some(alone) => Some(alone),
            None => return Ok(SyncPqOutcome::default()),
        }
    };
    let mut state = read_known_account(h, &ic, account.home, &account.id).await?;
    h.with(|c| {
        ensure(c.session_generation == generation, Error::Locked)?;
        c.observe(&account.id, &state.security)?;
        if !state.security.supports_pq() {
            c.pq_unsupported.insert((account.home, account.id));
        }
        c.pq_v4_vetkd_root = state
            .info
            .current_root
            .as_ref()
            .filter(|r| r.suite == crate::pqc::ROOT_SUITE_V4 && r.recovery_enabled == Some(true))
            .map(|r| r.bundle_digest);
        c.observe_hardware(&state.info);
        Ok(())
    })
    .await?;
    if state.active(&device_id).is_err() || !state.security.supports_pq() {
        return Ok(SyncPqOutcome::default());
    }

    let mut outcome = SyncPqOutcome::default();

    let need_kem = !state
        .security
        .pq_commitments
        .get(&device_id)
        .is_some_and(|entry| entry.kem_suite == XWING_SUITE && entry.kem_digest == kem_digest);
    if need_kem && alone.is_some() {
        let mutation = h
            .with(|c| {
                ensure(c.session_generation == generation, Error::Locked)?;
                if c.pending()?.is_some() {
                    return Ok(None);
                }
                let mutation = c.prepare_mutation(
                    &state,
                    AccountCommand::SetDevicePqKey {
                        device_id,
                        suite: XWING_SUITE.into(),
                        public_key: serde_bytes::ByteBuf::from(pq_pub.to_vec()),
                    },
                    None,
                )?;
                Ok(Some(mutation))
            })
            .await?;
        let Some(mutation) = mutation else {
            return Ok(outcome);
        };
        let Some(updated) = enroll_device_key(h, &ic, &account, generation, &mutation).await?
        else {
            return Ok(outcome);
        };
        state = updated;
        outcome.registered_kem = true;
    }

    let need_sig = !state
        .security
        .pq_commitments
        .get(&device_id)
        .is_some_and(|entry| {
            entry.sig_suite.as_deref() == Some(crate::pqc::MLDSA65_SUITE)
                && entry.sig_digest == Some(sig_digest)
        });
    if need_sig && alone.is_some() {
        let mutation = h
            .with(|c| {
                ensure(c.session_generation == generation, Error::Locked)?;
                if c.pending()?.is_some() {
                    return Ok(None);
                }
                let pop_msg = crate::pqc::pq_signing_key_message(
                    account.home,
                    &account.id,
                    device_id,
                    crate::pqc::MLDSA65_SUITE,
                    &pq_sig_pub,
                );
                let seed = c
                    .keys()?
                    .pq_signing
                    .as_deref()
                    .ok_or(Error::IntegrityFailed)?;
                let proof = crate::pqc::mldsa65_sign(seed, pop_msg.as_slice())?;
                let mutation = c.prepare_mutation(
                    &state,
                    AccountCommand::SetDevicePqSigningKey {
                        device_id,
                        suite: crate::pqc::MLDSA65_SUITE.into(),
                        public_key: serde_bytes::ByteBuf::from(pq_sig_pub.to_vec()),
                        proof: serde_bytes::ByteBuf::from(proof),
                    },
                    None,
                )?;
                Ok(Some(mutation))
            })
            .await?;
        let Some(mutation) = mutation else {
            return Ok(outcome);
        };
        let Some(updated) = enroll_device_key(h, &ic, &account, generation, &mutation).await?
        else {
            return Ok(outcome);
        };
        state = updated;
        outcome.registered_sig = true;
    }

    drop(alone);
    mirror_device_pq_keys_hold(
        h,
        &account.id,
        generation,
        &state.security,
        device_id,
        &pq_pub,
        kem_digest,
        &pq_sig_pub,
        sig_digest,
    )
    .await;

    outcome.root_upgrade_ready = is_pq_root_upgrade_ready(&state, &device_id);
    Ok(outcome)
}

const PQ_MIRROR_COOLDOWN_MS: u64 = 5 * dmsg_types::MINUTE;
const PAIRING_PQ_MIRROR_TIMEOUT: Duration = Duration::from_secs(3);

#[allow(clippy::too_many_arguments)]
async fn mirror_device_pq_keys_hold<H: Hold>(
    h: &H,
    account: &AccountId,
    generation: u64,
    security: &Security,
    device_id: Hash,
    pq_pub: &[u8; XWING_PUBLIC_LEN],
    kem_digest: Hash,
    pq_sig_pub: &[u8; crate::pqc::MLDSA65_PUBLIC_LEN],
    sig_digest: Hash,
) {
    let mut candidates = Vec::new();
    if let Some(commitment) = security.pq_commitments.get(&device_id) {
        if commitment.kem_suite == XWING_SUITE && commitment.kem_digest == kem_digest {
            candidates.push((
                kem_digest,
                PqKeyUploadItem {
                    device_id: hex::encode(*device_id),
                    kind: "kem",
                    suite: XWING_SUITE.into(),
                    public_key: serde_bytes::ByteBuf::from(pq_pub.to_vec()),
                },
            ));
        }
        if commitment.sig_suite.as_deref() == Some(crate::pqc::MLDSA65_SUITE)
            && commitment.sig_digest == Some(sig_digest)
        {
            candidates.push((
                sig_digest,
                PqKeyUploadItem {
                    device_id: hex::encode(*device_id),
                    kind: "sig",
                    suite: crate::pqc::MLDSA65_SUITE.into(),
                    public_key: serde_bytes::ByteBuf::from(pq_sig_pub.to_vec()),
                },
            ));
        }
    }
    let prepared = h
        .with(|c| {
            if c.session_generation != generation {
                return Ok(None);
            }
            // Drop queued paired device keys once acknowledged, revoked, or rotated.
            let mirror_after = &c.pq_mirror_after;
            c.pending_pq_mirrors
                .retain(|(acc, digest), (dev_id, item)| {
                    if acc != account {
                        return true;
                    }
                    mirror_after.get(digest) != Some(&u64::MAX)
                        && security.active(dev_id).is_ok()
                        && security.pq_commitments.get(dev_id).is_some_and(|cm| {
                            cm.kem_suite == item.suite && cm.kem_digest == *digest
                        })
                });
            let now = now_ms();
            let mut pending: Vec<(Hash, PqKeyUploadItem)> = candidates
                .into_iter()
                .filter(|(digest, _)| c.pq_mirror_due(digest, now))
                .collect();
            for ((acc, digest), (_, item)) in &c.pending_pq_mirrors {
                if pending.len() >= 32 {
                    break;
                }
                if acc == account
                    && c.pq_mirror_due(digest, now)
                    && !pending.iter().any(|(d, _)| d == digest)
                {
                    pending.push((*digest, item.clone()));
                }
            }
            if pending.is_empty() {
                return Ok(None);
            }
            let digests: Vec<Hash> = pending.iter().map(|(d, _)| *d).collect();
            let items: Vec<PqKeyUploadItem> = pending.into_iter().map(|(_, i)| i).collect();
            let Ok(signer) = c.signer(security) else {
                return Ok(None);
            };
            let Ok(req) = c.cloud.prepare_publish_pq_keys(
                &signer,
                account,
                &items,
                Some(&security.evidence),
                now,
            ) else {
                return Ok(None);
            };
            // Reserve this attempt before releasing the client; cancelled or
            // failed requests become eligible again after the same cooldown.
            for digest in &digests {
                c.pq_mirror_after
                    .insert(*digest, now + PQ_MIRROR_COOLDOWN_MS);
            }
            Ok(Some((c.cloud.clone(), req, digests)))
        })
        .await;
    let Ok(Some((cloud, req, digests))) = prepared else {
        return;
    };
    if cloud.send(req).await.is_ok() {
        let _ = h
            .with(|c| {
                if c.session_generation == generation {
                    for digest in digests {
                        c.pq_mirror_after.insert(digest, u64::MAX);
                        c.pending_pq_mirrors.remove(&(*account, digest));
                    }
                }
                Ok(())
            })
            .await;
    }
}

async fn fetch_unlock_secret_once(
    ic: &Ic,
    home: Principal,
    account: &AccountId,
    device_id: Hash,
    known: bool,
) -> Result<zeroize::Zeroizing<crate::crypto::Key>> {
    let secret: Result<Hash> = ic
        .query(home, "unlock_secret", (account, device_id))
        .await?;
    let secret = secret.map_err(|error| account_read_error(error, known))?;
    Ok(zeroize::Zeroizing::new(*secret))
}

async fn read_account_once(ic: &Ic, home: Principal, account: &AccountId) -> Result<AccountState> {
    // Boxed: the queries side by side would otherwise sit inside every
    // future that refreshes, on the runtime's small stacks.
    let (info, batch, bundle) = Box::pin(join3(
        ic.query::<_, Result<AccountInfo>>(home, "get_account", (account,)),
        security_batch(ic, home, std::slice::from_ref(account)),
        device_bundle(ic, home, account),
    ))
    .await;
    let info = query_value(info?)?;
    let batch = batch?;
    let pq_commitments = fetch_pq_commitments_if_present(ic, home, account, &batch).await?;
    let security = verify_security_bundle(
        home,
        account,
        &batch,
        bundle?,
        pq_commitments,
        &ic.root_key(),
        now_ms(),
    )
    .map_err(|error| account_read_error(error, info.is_some()))?;
    let info = info.ok_or(Error::PolicyStale)?;
    check_account_info(&info, &security.snapshot)?;
    // All three reads now agree on the version, so the maps must match exactly.
    ensure(info.devices == security.devices, Error::IntegrityFailed)?;
    Ok(AccountState { info, security })
}

/// The account's current state, fetched with the login's agent `ic` and
/// verified; [`Client::refresh`] keeps it.
///
/// # Errors
/// As [`verify_account`].
pub(crate) async fn read_account(
    ic: &Ic,
    home: Principal,
    account: &AccountId,
) -> Result<AccountState> {
    read_account_checked(ic, home, account, Seen::default(), false).await
}

/// Wait for a replica that includes the updates already confirmed on this device.
pub(crate) async fn read_known_account<H: Hold>(
    h: &H,
    ic: &Ic,
    home: Principal,
    account: &AccountId,
) -> Result<AccountState> {
    let seen = h.with(|c| c.seen(home, account)).await?;
    read_account_checked(ic, home, account, seen, true).await
}

async fn read_account_checked(
    ic: &Ic,
    home: Principal,
    account: &AccountId,
    seen: Seen,
    known: bool,
) -> Result<AccountState> {
    until_converged(
        |error| matches!(error, Error::PolicyStale),
        || async {
            let state = read_account_once(ic, home, account)
                .await
                .map_err(|error| account_read_error(error, known))?;
            state.security.check_version(seen)?;
            Ok(state)
        },
    )
    .await
}

/// Create a provisional device's pairing request without holding the client
/// during account discovery and certified reads.
///
/// # Errors
/// As [`Client::pair_request`]; locking or switching the workspace cancels it.
pub async fn pair_request<H: Hold>(h: &H, role: ControllerRole) -> Result<PairingToken> {
    h.ensure_login().await?;
    let h = crate::hold::Session::new(h).await?;
    let (ic, handle, pins) = h
        .with(|c| {
            ensure(c.workspace.provisional(), Error::Forbidden)?;
            Ok((
                c.session()?.ic.clone(),
                c.config.handle,
                c.config.user_homes.clone(),
            ))
        })
        .await?;
    let homes = user_homes(&ic, handle, &pins).await?;
    let (home, account) = find_account(&ic, &homes.user_homes)
        .await?
        .ok_or(Error::NotFound)?;
    let state = read_account(&ic, home, &account).await?;
    h.with(|c| {
        ensure(
            c.config.handle == handle && c.config.user_homes == pins,
            Error::VersionConflict,
        )?;
        c.observe(&account, &state.security)?;
        c.observe_recovery_deadline(&state)?;
        c.observe_hardware(&state.info);
        c.pair_request_for(home, account, &state, role)
    })
    .await
}

/// [`Client::refresh`] of the selected account, its user home waited on
/// without the client.
///
/// # Errors
/// Returns `Error::AuthRequired` without a login, and as [`Client::refresh`].
pub(crate) async fn refreshed<H: Hold>(h: &H) -> Result<AccountState> {
    h.ensure_login().await?;
    let (ic, account) = h
        .with(|c| Ok((c.session()?.ic.clone(), c.account()?.clone())))
        .await?;
    let mut overtaken = false;
    loop {
        let state = read_known_account(h, &ic, account.home, &account.id).await?;
        let kept = h
            .with(|c| {
                c.observe(&account.id, &state.security)?;
                c.observe_recovery_deadline(&state)?;
                c.observe_hardware(&state.info);
                Ok(())
            })
            .await;
        match kept {
            // The account changed while the answer was on its way; read it
            // once more after this device's own changes are done.
            Err(Error::PolicyStale) if !overtaken => {
                overtaken = true;
                crate::enrollment::settled(h).await?;
            }
            kept => return kept.map(|()| state),
        }
    }
}

/// [`Client::refresh_security`] of the selected account, its user home
/// waited on without the client.
///
/// # Errors
/// As [`Client::refresh_security`].
pub(crate) async fn refreshed_security<H: Hold>(h: &H) -> Result<Security> {
    let account = h.with(|c| c.account().cloned()).await?;
    let ic = h.reader().await?;
    let mut overtaken = false;
    loop {
        let seen = h.with(|c| c.seen(account.home, &account.id)).await?;
        let security = fetch_security_checked(&ic, account.home, &account.id, seen, true).await?;
        match h.with(|c| c.observe(&account.id, &security)).await {
            // As in [`refreshed`].
            Err(Error::PolicyStale) if !overtaken => {
                overtaken = true;
                crate::enrollment::settled(h).await?;
            }
            kept => return kept.map(|()| security),
        }
    }
}

#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;
