//! One device's client: the workspace, the login and, while unlocked, the
//! keys. The daemon owns a single instance; mobile apps will too.
//!
//! Each account has its own workspace, so accounts sharing a device never
//! see each other's data: `accounts/<account>/` holds the workspace (and the
//! agent connectors' state) of an account, bound or waiting for approval,
//! and `logins/<principal>/` that of a login without an account, which
//! becomes `accounts/<account>/` once the login has one. A login selects the
//! workspace of the account it is bound to; `current` names the account
//! selected last, which a restart and fast unlock use.
//!
//! Login unlock uses the secret the user home releases only to a Principal
//! bound to the account. Fast unlock opens a second copy of the local data
//! key with a key the operating system keeps; a login unlock turns it on
//! unless the person turned it off. Only plain credential-store keys have
//! a thirty-day deadline after login unlock. Where hardware keeps the key
//! and asks for the person (a [`PresenceKey`], such as the Secure Enclave
//! behind Touch ID), the login is also kept, sealed under the local data
//! key, and fast unlock restores it until it expires without limiting local
//! access. Locking drops the login together with every key;
//! with "background online" (`background_online`, plan D-7)
//! only the device signing key stays, so presigned and already sealed
//! versions keep moving while nothing can be read.
//!
//! A workspace copied from other hardware is moved ([`crate::hardware`]):
//! it never unlocks.

use crate::account::{
    Security, device_bundle, fetch_pq_commitments_if_present, security_batch,
    verify_security_with_pq,
};
use crate::cloud::{Cloud, Evidence, EvidenceEntry, Prepared, Signer};
use crate::codec::{MAX_RECORD, canonical, decode};
use crate::config::{Config, environment_name};
use crate::content::VAULT;
use crate::crypto::Key;
use crate::hardware::Verdict;
use crate::hold::Hold;
use crate::ic::Ic;
use crate::library::blobs::Blobs;
use crate::library::catalog::Catalog;
use crate::login::{Delegated, KeptLogin};
use crate::now_ms;
use crate::root::RootKeys;
use crate::secure::{HardwareAnchor, Presence, PresenceKey, SecureStorage};
use crate::storage;
use crate::store::LOCAL;
use crate::sync::LastSync;
use crate::workspace::{AccountRef, Keys, Workspace};
use candid::Principal;
use dmsg_types::{AccountId, DAY, Environment, Error, Hash, Result, ensure, user::Device};
use futures_util::future::{Either, select, try_join_all};
use serde::{Deserialize, Serialize};
use serde_bytes::{ByteArray, ByteBuf};
use serde_json::Value as Json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use zeroize::Zeroizing;

/// Fast unlock without hardware user presence is refused this long after
/// the last login unlock. Hardware-protected local access has no login TTL.
pub const FAST_UNLOCK_MS: u64 = 30 * DAY;
/// How long a fast unlock waits for the network before opening what this
/// device already verified.
const FAST_UNLOCK_NETWORK: std::time::Duration = std::time::Duration::from_secs(1);
/// The login kept sealed under the LDK.
const KEPT_LOGIN: &str = "login";
/// The agent connectors' state file in the workspace directory.
const AGENT_RUNTIME: &str = "agents.sqlite";
/// The workspace file in its directory.
pub(crate) const WORKSPACE: &str = "workspace.sqlite";
/// The file library's chunk directory in the workspace directory.
const BLOBS: &str = "blobs";
/// The account selected last.
pub(crate) const CURRENT: &str = "current";

/// The workspace a client uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    /// None yet: an empty workspace in memory, until a login selects one.
    Idle,
    /// An account's workspace, bound or waiting for approval.
    Account(AccountId),
    /// The standalone workspace on this installation.
    Local,
    /// The workspace of a login that has no account.
    Login(Principal),
    /// A copy set aside under `moved/`, opened as the device it was.
    Moved(PathBuf),
}

/// An authenticated login: an agent with the delegated session identity.
#[derive(Clone)]
pub(crate) struct Login {
    pub(crate) ic: Ic,
    pub(crate) principal: Principal,
    pub(crate) expires_at: u64,
    /// What restores it after a fast unlock.
    pub(crate) kept: KeptLogin,
}

/// What the credential store keeps for fast unlock.
#[derive(Serialize, Deserialize)]
enum FastKey {
    /// The key itself.
    Plain(ByteArray<32>),
    /// A [`PresenceKey`]'s handle and peer, which recover the key's secret
    /// with the person present.
    Present { handle: ByteBuf, peer: ByteBuf },
}

/// Immutable context for user presence, recovered without borrowing Client.
pub struct FastUnlock {
    name: String,
    account: AccountId,
    generation: u64,
    deadline: Option<u64>,
    source: FastUnlockSource,
    hardware: Option<Arc<dyn PresenceKey>>,
}

enum FastUnlockSource {
    Fast(FastKey),
    Bound(BoundSlot),
}

impl FastUnlock {
    /// A plain key's login deadline; hardware presence has none.
    fn check_deadline(&self) -> Result<()> {
        ensure(
            self.deadline.is_none_or(|deadline| now_ms() < deadline),
            Error::AuthRequired,
        )
    }

    /// Ask for presence off the client's executor; contains no Client lock.
    ///
    /// # Errors
    /// Preserves cancellation, unavailable hardware and permanently lost keys.
    pub fn open(&self) -> Result<Zeroizing<Key>> {
        self.check_deadline()?;
        match (&self.source, &self.hardware) {
            (FastUnlockSource::Bound(slot), Some(hardware)) => slot.open(hardware.as_ref()),
            (FastUnlockSource::Bound(_), None) => Err(Error::Unavailable("no hardware key".into())),
            (FastUnlockSource::Fast(FastKey::Plain(key)), _) => Ok(Zeroizing::new(**key)),
            (FastUnlockSource::Fast(FastKey::Present { handle, peer }), Some(hardware)) => hardware
                .open(handle, peer, false)
                .map(|secret| presence_key(&secret, &self.name)),
            _ => Err(Error::IntegrityFailed),
        }
    }
}

/// Forget how the workspace `name` unlocks on this device: its fast-unlock
/// key and its device-bound slot, also one a migration left staged, with the
/// keys the hardware holds for them.
pub(crate) fn forget_hardware_slots(
    secure: &dyn SecureStorage,
    hardware: Option<&dyn PresenceKey>,
    name: &str,
) -> Result<()> {
    let mut handles = vec![];
    for (suffix, bound) in [
        ("fast-unlock", false),
        ("device-bound", true),
        ("device-bound:staging", true),
    ] {
        let entry = format!("{name}:{suffix}");
        if let Some(bytes) = secure.get(&entry)? {
            handles.extend(if bound {
                decode::<BoundSlot>(&bytes, MAX_RECORD)
                    .ok()
                    .map(|slot| slot.handle)
            } else {
                match decode(&bytes, MAX_RECORD) {
                    Ok(FastKey::Present { handle, .. }) => Some(handle),
                    _ => None,
                }
            });
        }
        secure.delete(&entry)?;
    }
    if let Some(hardware) = hardware {
        for handle in handles {
            let _ = hardware.discard_local_key(&handle);
        }
    }
    Ok(())
}

/// The fast-unlock key of a workspace from a [`PresenceKey`]'s secret.
fn presence_key(secret: &Key, name: &str) -> Zeroizing<Key> {
    crate::crypto::derive(secret, &("dmsg/fast-unlock/1", name))
}

/// The credential-store slot of a device-bound workspace: what recovers
/// its hardware secret. Apart from fast unlock's entry, so that signing out
/// or turning fast unlock off leaves it; only resetting the workspace or
/// unbinding it deletes it.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct BoundSlot {
    handle: ByteBuf,
    peer: ByteBuf,
    /// For a key that takes only the fingerprints enrolled when it was
    /// made: their digest then.
    biometry: Option<Hash>,
    #[serde(default)]
    biometry_only: bool,
    /// Zero for older slots, which predate the hardware anchor metadata.
    #[serde(default)]
    created_at: u64,
}

impl BoundSlot {
    fn biometry_only(&self) -> bool {
        self.biometry_only || self.biometry.is_some()
    }

    /// The slot's identifier, which the wrappings commit to.
    fn id(&self) -> Hash {
        crate::codec::digest(
            "dmsg/device-bound-key/v1",
            &serde_bytes::Bytes::new(&self.peer),
        )
    }

    /// Preserve the binding on cancellation, temporary unavailability or loss.
    fn open(&self, hardware: &dyn PresenceKey) -> Result<Zeroizing<Key>> {
        match hardware.open(&self.handle, &self.peer, self.biometry_only()) {
            Err(Error::Forbidden) => Err(Error::Forbidden),
            Err(_)
                if self.biometry.is_some_and(|state| {
                    hardware
                        .biometry_state()
                        .is_some_and(|current| current != state)
                }) =>
            {
                Err(Error::IntegrityFailed)
            }
            result => result,
        }
    }
}

/// A prepared hardware request for an existing slot or a new fast-unlock key.
/// Hosts run `open` outside their client executor and return the answer to
/// the same account and generation.
pub struct DevicePresence {
    account: AccountId,
    generation: u64,
    key: LoginKey,
    hardware: Arc<dyn PresenceKey>,
}

impl DevicePresence {
    /// Recover the slot's secret without holding the client.
    ///
    /// # Errors
    /// Preserves cancellation, temporary unavailability and permanent key loss.
    pub fn open(&self) -> Result<Zeroizing<Key>> {
        self.key.open(self.hardware.as_ref())
    }
}

/// A login unlock awaiting the hardware factor, with its login factor sealed
/// in zeroizing memory and its originating account/session fixed.
pub struct LoginUnlock {
    presence: DevicePresence,
    secret: Zeroizing<Key>,
}

/// Newly created hardware slot awaiting a same-session commit; dropping it
/// without taking its slot discards the orphan key on the platform.
struct PendingSlot {
    hardware: Arc<dyn PresenceKey>,
    made: OnceLock<(BoundSlot, Zeroizing<Key>)>,
}

impl PendingSlot {
    fn new(hardware: Arc<dyn PresenceKey>) -> Self {
        Self {
            hardware,
            made: OnceLock::new(),
        }
    }

    fn take(&mut self) -> Option<(BoundSlot, Zeroizing<Key>)> {
        self.made.take()
    }
}

impl Drop for PendingSlot {
    fn drop(&mut self) {
        if let Some((slot, _)) = self.made.take() {
            let _ = self.hardware.discard_local_key(&slot.handle);
        }
    }
}

/// The hardware key a login unlock opens.
enum LoginKey {
    /// The workspace's device-bound slot.
    Bound(BoundSlot),
    /// A pre-existing hardware fast-unlock key, verified and kept as the new
    /// binding, with its evidence about a late anchor after copying a
    /// workspace.
    Fast(BoundSlot),
    /// A new binding key, made with the answer outside the client, since
    /// some hardware (Android AES-GCM, Windows Hello) asks for the person to
    /// make one. It must recover the secret it returned at creation.
    New(PendingSlot),
    /// A separate fast key for an explicitly unbound workspace. Failure to
    /// enroll this optional key must not invalidate a successful login.
    NewFast(PendingSlot),
}

impl LoginUnlock {
    /// Ask for the hardware factor outside the client executor, first making
    /// a new binding's key.
    ///
    /// # Errors
    /// As [`DevicePresence::open`], plus creation failures, and
    /// `Error::IntegrityFailed` for a new key that returns another secret or
    /// a second attempt to make one.
    pub fn open(&self) -> Result<Zeroizing<Key>> {
        self.presence.open()
    }
}

impl LoginKey {
    fn open(&self, hardware: &dyn PresenceKey) -> Result<Zeroizing<Key>> {
        let pending = match self {
            LoginKey::Bound(slot) | LoginKey::Fast(slot) => return slot.open(hardware),
            LoginKey::New(pending) | LoginKey::NewFast(pending) => pending,
        };
        ensure(pending.made.get().is_none(), Error::IntegrityFailed)?;
        let created_at = now_ms();
        let (handle, peer, expected) = hardware.create(false)?;
        let slot = BoundSlot {
            handle: handle.into(),
            peer: peer.into(),
            biometry: None,
            biometry_only: false,
            created_at,
        };
        let secret = slot
            .open(hardware)
            .and_then(|secret| {
                ensure(*secret == *expected, Error::IntegrityFailed)?;
                Ok(secret)
            })
            .inspect_err(|_| {
                let _ = hardware.discard_local_key(&slot.handle);
            })?;
        let handle_copy = slot.handle.clone();
        pending.made.set((slot, expected)).map_err(|_| {
            let _ = hardware.discard_local_key(&handle_copy);
            Error::IntegrityFailed
        })?;
        Ok(secret)
    }

    /// The slot opened; for a new binding, once `open` made it.
    fn slot(&self) -> Option<&BoundSlot> {
        match self {
            LoginKey::Bound(slot) | LoginKey::Fast(slot) => Some(slot),
            LoginKey::New(pending) | LoginKey::NewFast(pending) => {
                pending.made.get().map(|(slot, _)| slot)
            }
        }
    }
}

/// Hardware initialization of a new device binding (or slot migration), before
/// anything depends on it. Creating and verifying the key runs without the
/// client.
pub struct DeviceBinding {
    account: AccountId,
    generation: u64,
    hardware: Arc<dyn PresenceKey>,
    biometry_only: bool,
    /// The slot a migration replaces, and its tier.
    replaces: Option<(Hash, &'static str)>,
}

/// A successfully verified binding, still awaiting a same-session commit.
/// Dropping before commit discards the newly created hardware key.
pub struct OpenedDeviceBinding {
    account: AccountId,
    generation: u64,
    hardware: Arc<dyn PresenceKey>,
    slot: Option<BoundSlot>,
    secret: Zeroizing<Key>,
    replaces: Option<Hash>,
}

impl Drop for OpenedDeviceBinding {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            let _ = self.hardware.discard_local_key(&slot.handle);
        }
    }
}

impl DeviceBinding {
    /// Create and open the new hardware key before storing it.
    ///
    /// # Errors
    /// Refuses unavailable biometry, cancellation, mismatched secrets and a
    /// replacement no better than the slot it replaces.
    pub fn open(self) -> Result<OpenedDeviceBinding> {
        let created_at = now_ms();
        ensure(
            !self.biometry_only || self.hardware.supports_biometry_only(),
            Error::Unavailable("hardware: biometry unavailable".into()),
        )?;
        let biometry = self
            .biometry_only
            .then(|| self.hardware.biometry_state())
            .flatten();
        let (handle, peer, created) = self.hardware.create(self.biometry_only)?;
        let slot = BoundSlot {
            handle: handle.into(),
            peer: peer.into(),
            biometry,
            biometry_only: self.biometry_only,
            created_at,
        };
        let improved = self.replaces.is_none_or(|(_, from)| {
            self.hardware
                .slot_tier(&slot.handle, &slot.peer)
                .is_some_and(|to| crate::secure::upgrades(from, to))
        });
        let secret = ensure(
            improved,
            Error::Unavailable("hardware: no better key now".into()),
        )
        .and_then(|()| slot.open(self.hardware.as_ref()))
        .and_then(|secret| {
            ensure(*secret == *created, Error::IntegrityFailed)?;
            Ok(secret)
        })
        .inspect_err(|_| {
            let _ = self.hardware.discard_local_key(&slot.handle);
        })?;
        Ok(OpenedDeviceBinding {
            account: self.account,
            generation: self.generation,
            hardware: self.hardware,
            slot: Some(slot),
            secret,
            replaces: self.replaces.map(|(id, _)| id),
        })
    }
}

/// What a client can do right now; nothing here is secret.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// Selected workspace kind and local unlock method, independent of a login.
    pub account_kind: &'static str,
    /// Available protection on creation, or the selected local workspace's protection.
    pub local_unlock_method: &'static str,
    /// Lowercase environment name.
    pub environment: String,
    /// This device's ID in the selected workspace; none before a login
    /// selects one.
    pub device_id: Option<String>,
    /// The account, once the device belongs to one.
    pub account: Option<String>,
    /// The account's user home.
    pub home: Option<String>,
    /// The login Principal, while logged in.
    pub principal: Option<String>,
    /// When the login's delegation expires, in Unix milliseconds.
    pub login_expires_at: Option<u64>,
    /// This login can renew without interactive authentication.
    pub login_renewable: bool,
    /// First-party Passkey entry is configured and hardware is available.
    pub passkey_available: bool,
    /// `logged_out`, `locked`, `no_account`, `pairing_required`,
    /// `root_required` or `unlocked`.
    pub state: &'static str,
    /// The content-root generation in use.
    pub root_generation: Option<u64>,
    /// The device has a saved registration or still needs its initial root.
    pub setup_pending: bool,
    /// Local versions the relay has not accepted yet.
    pub pending_sync: u64,
    /// Conflict copies waiting for a decision.
    pub conflicts: u64,
    /// The configured background-online policy.
    pub background_online: bool,
    /// The device key stays while locked.
    pub resident: bool,
    /// Fast unlock is enabled.
    pub fast_unlock: bool,
    /// How fast unlock checks the person, when hardware keeps its key.
    pub fast_presence: Option<Presence>,
    /// Every unlock of this workspace needs this device's hardware.
    pub device_bound: bool,
    /// The latest sync attempt.
    pub last_sync: Option<LastSync>,
    /// Approval requests waiting for a decision; counted while locked too.
    pub approvals_waiting: u64,
    /// Web requests fetched but not yet opened, as while locked.
    pub sealed_requests: u64,
    /// Unread channel messages, muted and hidden channels aside; while
    /// unlocked.
    pub channels_unread: u64,
    /// Unread visible inbox letters from unblocked peers; while unlocked.
    pub inbox_unread: u64,
}

/// The session fields of [`Status`], read without touching storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionState {
    /// Stored unlock method for a selected standalone workspace.
    pub local_unlock_method: Option<&'static str>,
    /// Selected workspace kind, independent of whether its keys are unlocked.
    pub account_kind: &'static str,
    /// As [`Status::state`].
    pub state: &'static str,
    /// As [`Status::account`].
    pub account: Option<String>,
    /// As [`Status::resident`].
    pub resident: bool,
}

impl SessionState {
    /// The account while unlocked.
    pub fn unlocked_account(&self) -> Option<&str> {
        self.account.as_deref().filter(|_| self.state == "unlocked")
    }
}

/// An account workspace on this device.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct LocalAccount {
    /// Stored protection for this standalone workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_unlock_method: Option<&'static str>,
    /// Local-only or cloud account.
    pub account_kind: &'static str,
    /// Account ID.
    pub account: String,
    /// This device's ID in the account.
    pub device_id: String,
    /// The device belongs to the account; otherwise it waits for approval
    /// or recovery.
    pub bound: bool,
    /// Fast unlock is enabled.
    pub fast_unlock: bool,
    /// The latest unlock through a login, in Unix milliseconds.
    pub login_unlocked_at: Option<u64>,
    /// The selected workspace.
    pub current: bool,
    /// The workspace came from other hardware and never unlocks here.
    pub moved: bool,
}

/// Work that started and has not settled. All of it is journaled and resumes
/// after a restart; an update waits for it rather than leaving it to
/// reconciliation.
#[derive(Serialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct InFlight {
    /// Approved requests whose outcome is not known yet.
    pub approvals: u64,
    /// A local snapshot import or publication still has a live worker.
    pub snapshot_work: bool,
    /// An account update whose outcome is not known yet; read while unlocked.
    pub account_update: bool,
    /// A root rotation that has not committed.
    pub root_rotation: bool,
}

impl InFlight {
    /// Whether anything is in flight.
    pub fn any(&self) -> bool {
        self.approvals > 0 || self.snapshot_work || self.account_update || self.root_rotation
    }
}

/// A device's client.
pub struct Client {
    pub(crate) vault_backup: Option<crate::vault::backup::Operation>,
    pub(crate) local_import: Option<Box<crate::vault::backup::direct::Import>>,
    pub(crate) lock_drafts: crate::draft_checkpoint::LockDraftCheckpoint,
    /// What the host calls this device; every workspace here shares it.
    pub(crate) device_hint: crate::device_meta::LocalDeviceHint,
    /// Mobile policy: hardware presence is required for every fast unlock.
    pub(crate) require_fast_presence: bool,
    /// Changes on every explicit lock, invalidating in-flight sync work and
    /// prepared unlocks.
    pub(crate) session_generation: u64,
    /// Changes when display caches are cleared, fencing all pending display work.
    pub(crate) display_generation: u64,
    /// Each count fences only the earlier reads of its own display kind.
    pub(crate) cache_invalidations: BTreeMap<crate::cache::Kind, u64>,
    pub(crate) secret_boot: String,
    pub(crate) active_snapshots: Vec<std::sync::Weak<str>>,
    pub(crate) secret_scans: BTreeMap<String, Arc<std::sync::atomic::AtomicBool>>,
    pub(crate) secret_mount_clock: Option<Arc<dyn crate::secrets::mounts::Clock>>,
    pub(crate) secret_mount_runtime: BTreeMap<String, crate::secrets::mounts::Runtime>,
    pub(crate) ssh_connections: BTreeMap<String, crate::secrets::ssh::Connection>,
    pub(crate) secret_active: BTreeMap<String, crate::secrets::run::ActiveUse>,
    pub(crate) config: Config,
    /// The environment's directory.
    pub(crate) dir: PathBuf,
    secure: Option<Arc<dyn SecureStorage>>,
    /// Hardware that keeps the fast-unlock key and asks for the person,
    /// also before a high-risk approval.
    pub(crate) presence: Option<Arc<dyn PresenceKey>>,
    /// Keeps a directory out of the system's backups, where the host can.
    exclude_from_backup: Option<fn(&Path) -> Result<()>>,
    /// Hardware that makes the workspaces' anchors.
    pub(crate) anchor: Option<Arc<dyn HardwareAnchor>>,
    /// What the anchor says about the selected workspace.
    pub(crate) hardware: Verdict,
    /// The account workspaces that came from other hardware.
    pub(crate) moved: BTreeSet<AccountId>,
    /// Accounts whose anchor has not answered yet; no background receiver
    /// may use their copied credentials until it has.
    pub(crate) hardware_pending: BTreeSet<AccountId>,
    pub(crate) slot: Slot,
    pub(crate) workspace: Workspace,
    pub(crate) cloud: Cloud,
    pub(crate) login: Option<Login>,
    pub(crate) passkey: Option<crate::passkey::DeviceLogin>,
    /// Serialize local hosting transitions while allowing other client operations during quota I/O.
    pub(crate) agent_hosting: Arc<tokio::sync::Mutex<()>>,
    pub(crate) login_renewal: Arc<tokio::sync::Mutex<()>>,
    pub(crate) login_renewal_sequence: u64,
    pub(crate) login_renewal_failure: Option<Error>,
    pub(crate) anonymous: Option<Ic>,
    pub(crate) keys: Option<Keys>,
    resident: Option<Zeroizing<Key>>,
    pub(crate) root: Option<RootKeys>,
    pub(crate) security: Option<Security>,
    /// Freshly verified full account state, consumed once by `reconciled_root_state`.
    pub(crate) verified_account: Option<crate::account::AccountState>,
    /// When the security the relay holds was certified.
    pub(crate) published: Option<u64>,
    pub(crate) located: Option<(Principal, AccountId)>,
    /// Cached account-admission ticket `(home, principal, ticket)` reused across setup retries.
    pub(crate) admission_cache: Option<(Principal, Principal, dmsg_types::user::AdmissionTicket)>,
    /// The deployment's user homes, read once from the handle registry.
    pub(crate) homes: Option<Vec<Principal>>,
    /// Cached [`crate::evidence::Trust`] sharing verified IC certificates across calls.
    pub(crate) trust_cache: Option<crate::evidence::Trust>,
    /// Approved attestations running in steps outside the client, by
    /// request ID, with when they started.
    pub(crate) running: BTreeMap<String, u64>,
    /// The user home of each other account read so far.
    peers: BTreeMap<AccountId, Principal>,
    /// The payer loaded from a PEM file, until the device locks.
    pub(crate) payer: Option<(Principal, Ic)>,
    /// This device's multisig wallet key and agent, until the device locks.
    pub(crate) wallet_ic: Option<(Principal, Ic)>,
    /// The multisig wallets' chain endpoints, once read.
    pub(crate) chains: Option<crate::wallet::rpc::Chains>,
    /// The platform keystore of cosigner keys.
    pub(crate) cosign: Option<Arc<dyn crate::wallet::cosign::CosignProvider>>,
    /// The hardware that keeps this device's approval keys.
    pub(crate) approval_keys: Option<Arc<dyn crate::secure::ApprovalKeys>>,
    /// Mobile hosts prepare authorization off their cancellable executor.
    pub(crate) require_prepared_approval: bool,
    /// The person's answer through the approval key, while the decision it
    /// answers runs.
    pub(crate) authorized: Option<Box<dyn crate::secure::Authorized>>,
    /// This device's registered approval key and the policy, as last read.
    pub(crate) hardware_seen: Option<crate::approval_key::Seen>,
    /// A second login waiting for its binding to this account.
    pub(crate) binding: Option<crate::security::PendingBinding>,
    /// Successfully bound logins and their delegation deadlines, kept
    /// until lock so their holders can claim legacy names directly.
    pub(crate) bound_logins: BTreeMap<Principal, (Ic, u64)>,
    /// The file library's chunk directory of the selected workspace.
    pub(crate) blobs: Option<Blobs>,
    /// The library's catalog, read on first use while unlocked.
    pub(crate) library: Option<Catalog>,
    /// Unlocked in-memory search caches (vault summaries and decoded message buckets); cleared on lock.
    pub(crate) search_cache: crate::search::SearchCache,
    /// The open mail headers; cleared on lock.
    pub(crate) email_index: crate::email::index::EmailIndex,
    /// Advanced by an owner clear of mail bodies; fences downloads begun before it.
    pub(crate) body_generation: std::sync::atomic::AtomicU64,
    /// The mailbox's receive, mark, archive, delivery and download lanes.
    pub(crate) mail: Arc<crate::email::lanes::Lanes>,
    pub(crate) projection_sync: Arc<tokio::sync::Mutex<()>>,
    /// The legacy mark command writes both flags, including on a partial email edit.
    pub(crate) legacy_mark_turns: crate::engine::ResourceLanes,
    pub(crate) read_only_previews: bool,
    pub(crate) thumbnail_budget: crate::library::import::ThumbnailBudget,
    /// When the library's maintenance last ran.
    pub(crate) library_maintained_at: Option<u64>,
    /// When the library's unreferenced chunks were last collected.
    pub(crate) library_collected_at: Option<u64>,
    /// Keeps key enrollment apart from what signs with the approval sequence.
    pub(crate) enrollment: crate::enrollment::Enrollment,
    /// Accounts whose user home rejected PQ commands in this session so
    /// background enrollment does not retry on every sync pass.
    pub(crate) pq_unsupported: BTreeSet<(Principal, AccountId)>,
    /// Whether each user home read in this session takes
    /// `AccountCommand::EnrollDevice`; see [`crate::account::enrolls_devices`].
    pub(crate) enroll_homes: BTreeMap<Principal, bool>,
    /// Earliest next relay publication per digest (in ms). Acknowledged blobs
    /// use u64::MAX for the lifetime of this relay client, including across locks.
    pub(crate) pq_mirror_after: BTreeMap<Hash, u64>,
    /// Newly enrolled peer/paired device PQ KEM keys awaiting relay acknowledgement
    /// (keyed by `(account_id, kem_digest)` -> `(device_id, upload_item)`), reused
    /// locally against certified commitments and retried outside the lock by `sync_device_pq_keys`.
    pub(crate) pending_pq_mirrors:
        BTreeMap<(AccountId, Hash), (Hash, crate::cloud::PqKeyUploadItem)>,
    /// A verified v4 root using vetKD stays non-strict until the user changes recovery.
    pub(crate) pq_v4_vetkd_root: Option<Hash>,
    /// A resumable file version has at most one writer in this session.
    pub(crate) import_writers: crate::engine::ResourceLanes,
    /// Set from outside the client to stop the imports under way; checked
    /// only while one is given.
    pub(crate) import_cancel: Option<Arc<AtomicBool>>,
}

/// The network a client's relay requests wait on, taken under the client by
/// [`Client::warmup`] and run without it; [`Client::warmed`] keeps what it
/// brings back. It holds public state and agents, never a key.
pub struct Warmup {
    account: AccountId,
    home: Principal,
    device: Hash,
    config: Config,
    cloud: Cloud,
    /// The login's agent or the anonymous one; `None` before there is one.
    ic: Option<Ic>,
    /// What the security needs: nothing, the home's answer, or fresh state
    /// handed to the relay, starting from the state at hand, if any.
    security: Option<Warm>,
    state: Option<Security>,
    /// Version already observed or confirmed locally when this read started.
    observed: crate::account::Seen,
    /// Whether the user homes are still to be read.
    homes: bool,
    /// Whether a public agent is still to be made.
    reader: bool,
}

/// What a [`Client::warmup`] brings the certified security to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Warm {
    /// Fresh evidence the relay holds, for signed relay requests.
    Relay,
    /// Re-read the user home after the relay rejected a cached policy.
    RelayFresh,
    /// The user home's answer now, for display; the relay is not involved.
    Home,
}

/// What a [`Warmup`] brought back.
pub struct Warmed {
    account: AccountId,
    /// What the user home answered.
    fetched: Option<Security>,
    /// The state handed to the relay, and whether the relay took it.
    handed: Option<(Security, Result<()>)>,
    homes: Option<Vec<Principal>>,
    /// The anonymous agent made on the way.
    anonymous: Option<Ic>,
}

impl Warmup {
    /// Ask the user home, and for [`Warm::Relay`] hand the state to the
    /// relay, which asks for a newer one when it holds newer; read the user
    /// homes. A failed read of the homes leaves them to whoever needs them
    /// next.
    ///
    /// # Errors
    /// Errors of the user home's queries; the relay's refusal is kept in
    /// [`Warmed`] for [`Client::warmed`].
    pub async fn run(self) -> Result<Warmed> {
        self.cloud.clone().while_online(self.run_online()).await
    }

    async fn run_online(self) -> Result<Warmed> {
        let mut warmed = Warmed {
            account: self.account,
            fetched: None,
            handed: None,
            homes: None,
            anonymous: None,
        };
        let mut ic = self.ic;
        if self.homes || self.reader {
            let ic = agent(&mut ic, &self.config, &mut warmed.anonymous).await?;
            if self.homes {
                let read =
                    crate::account::user_homes(&ic, self.config.handle, &self.config.user_homes)
                        .await;
                warmed.homes = read.ok().map(|config| config.user_homes);
            }
        }
        match self.security {
            None => return Ok(warmed),
            Some(Warm::Home) => {
                let ic = agent(&mut ic, &self.config, &mut warmed.anonymous).await?;
                let state = crate::account::fetch_security_checked(
                    &ic,
                    self.home,
                    &self.account,
                    self.observed,
                    true,
                )
                .await?;
                warmed.fetched = Some(state);
                return Ok(warmed);
            }
            Some(Warm::Relay | Warm::RelayFresh) => {}
        }
        let mut cached = self.state;
        let mut attempts = 0;
        loop {
            let state = match cached.take() {
                Some(state) => state,
                None => {
                    let ic = agent(&mut ic, &self.config, &mut warmed.anonymous).await?;
                    let state = crate::account::fetch_security_checked(
                        &ic,
                        self.home,
                        &self.account,
                        self.observed,
                        true,
                    )
                    .await?;
                    warmed.fetched = Some(state.clone());
                    state
                }
            };
            // The relay refuses a revoked device, which goes before asking.
            if state
                .device(&self.device)
                .is_some_and(|d| d.revoked_at.is_some())
            {
                warmed.handed = Some((state, Err(Error::DeviceNotApproved)));
                return Ok(warmed);
            }
            match self.cloud.publish_security(&state.evidence).await {
                // Replicas may answer with an older, still valid certificate.
                Err(Error::PolicyStale) if attempts < 2 => attempts += 1,
                handed => {
                    warmed.handed = Some((state, handed));
                    return Ok(warmed);
                }
            }
        }
    }
}

/// The agent of a [`Warmup`], an anonymous one made the first time it is
/// needed when there is none; `made` keeps that one for the client.
async fn agent(ic: &mut Option<Ic>, config: &Config, made: &mut Option<Ic>) -> Result<Ic> {
    if let Some(ic) = ic {
        return Ok(ic.clone());
    }
    let anonymous = Ic::anonymous(config).await?;
    *made = Some(anonymous.clone());
    *ic = Some(anonymous.clone());
    Ok(anonymous)
}

/// Other accounts' certified security, read without holding the client:
/// [`Client::peers_of`] takes the public agent, the user homes and the home
/// each account was met at, [`Peers::read`] asks the homes, and
/// [`Client::peers_met`] keeps what it learned. It holds no key.
pub struct Peers {
    accounts: Vec<AccountId>,
    config: Config,
    /// The login's agent or the anonymous one; `None` before there is one.
    ic: Option<Ic>,
    /// The anonymous agent made on the way.
    anonymous: Option<Ic>,
    homes: Option<Vec<Principal>>,
    /// The user home each account was met at.
    met: BTreeMap<AccountId, Principal>,
}

impl Peers {
    /// The accounts' certified security from their user homes, with the
    /// public queries: their device maps side by side, from the home each
    /// was met at or else the first that knows it, then one certified batch
    /// per home.
    ///
    /// # Errors
    /// Returns `Error::NotFound` when no user home knows an account.
    pub(crate) async fn read(&mut self) -> Result<Vec<(AccountId, Security)>> {
        let ic = agent(&mut self.ic, &self.config, &mut self.anonymous).await?;
        let homes = match &self.homes {
            Some(homes) => homes.clone(),
            None => {
                let config =
                    crate::account::user_homes(&ic, self.config.handle, &self.config.user_homes)
                        .await?;
                self.homes = Some(config.user_homes.clone());
                config.user_homes
            }
        };
        let lookups = self.accounts.iter().map(|account| {
            let candidates = self
                .met
                .get(account)
                .map_or_else(|| homes.clone(), |home| vec![*home]);
            let ic = &ic;
            async move {
                for home in candidates {
                    if let Ok((_, devices)) = device_bundle(ic, home, account).await? {
                        return Ok((home, devices));
                    }
                }
                Err(Error::NotFound)
            }
        });
        let mut by_home: BTreeMap<Principal, Vec<Peer>> = BTreeMap::new();
        for (account, (home, devices)) in self.accounts.iter().zip(try_join_all(lookups).await?) {
            by_home.entry(home).or_default().push((*account, devices));
        }
        let groups: Vec<(Principal, Vec<Peer>)> = by_home
            .into_iter()
            .flat_map(|(home, peers)| {
                peers
                    .chunks(dmsg_types::MAX_BATCH / 2)
                    .map(|chunk| (home, chunk.to_vec()))
                    .collect::<Vec<_>>()
            })
            .collect();
        let batches = try_join_all(groups.iter().map(|(home, peers)| {
            let ids: Vec<AccountId> = peers.iter().map(|(account, _)| *account).collect();
            let ic = &ic;
            async move { security_batch(ic, *home, &ids).await }
        }))
        .await?;
        let root_key = ic.root_key();
        let mut found = Vec::with_capacity(self.accounts.len());
        for ((home, peers), batch) in groups.into_iter().zip(batches) {
            let commitments =
                try_join_all(peers.iter().map(|(account, _)| {
                    fetch_pq_commitments_if_present(&ic, home, account, &batch)
                }))
                .await?;
            for ((account, devices), commitments) in peers.into_iter().zip(commitments) {
                let security = verify_security_with_pq(
                    home,
                    &account,
                    &batch,
                    devices,
                    commitments,
                    &root_key,
                    now_ms(),
                )?;
                self.met.insert(account, home);
                found.push((account, security));
            }
        }
        Ok(found)
    }
}

/// The deployment's user homes, checked against the configured pins: read
/// without the client the first time.
pub(crate) async fn homes<H: Hold>(h: &H) -> Result<Vec<Principal>> {
    let (homes, config) = h.with(|c| Ok((c.homes.clone(), c.config.clone()))).await?;
    if let Some(homes) = homes {
        return Ok(homes);
    }
    let ic = h.reader().await?;
    let read = crate::account::user_homes(&ic, config.handle, &config.user_homes).await?;
    h.with(|c| Ok(c.homes.get_or_insert(read.user_homes).clone()))
        .await
}

/// Whether `state` is the account's and has more than ten seconds left.
pub(crate) fn fresh(state: &Security, account: &AccountId) -> bool {
    state.snapshot.account_id == *account && state.expires_at() > now_ms() + 10_000
}

impl Client {
    /// For a host that runs whole operations on the client: take
    /// [`crate::enrollment::Enrollment::signing`] before the client.
    pub fn enrollment(&self) -> crate::enrollment::Enrollment {
        self.enrollment.clone()
    }

    /// Installation-wide notification state path. Contains no credentials.
    pub fn notification_runtime_path(&self) -> PathBuf {
        self.dir.join("notification-runtime.json")
    }

    /// Serialize minimal notification access through the Client owner without
    /// switching the active workspace or loading another account's content keys.
    /// Only an existing bound local account is eligible; no caller-supplied paths.
    pub fn with_notification_store<T>(
        &self,
        account: &AccountId,
        f: impl FnOnce(&crate::store::Store) -> Result<T>,
    ) -> Result<T> {
        ensure(!account.is_empty(), Error::NotFound)?;
        if self
            .workspace
            .meta
            .account
            .as_ref()
            .is_some_and(|a| a.id == *account)
        {
            return f(&self.workspace.store);
        }
        let path = self.slot_dir(&Slot::Account(*account)).join(WORKSPACE);
        ensure(path.exists(), Error::NotFound)?;
        let store = crate::store::Store::open(&path)?;
        let bound = store
            .meta::<crate::workspace::Meta>(crate::workspace::META)?
            .and_then(|meta| meta.account);
        ensure(bound.is_some_and(|a| a.id == *account), Error::NotFound)?;
        f(&store)
    }

    /// Visit every bound account's workspace, each opened once.
    pub fn each_notification_store(
        &self,
        mut f: impl FnMut(&LocalAccount, &crate::store::Store) -> Result<()>,
    ) -> Result<()> {
        for (local, store) in self.account_workspaces()? {
            if local.bound {
                f(&local, store.as_ref().unwrap_or(&self.workspace.store))?;
            }
        }
        Ok(())
    }

    /// Bound service workspaces eligible for installation-wide notifications.
    pub fn notification_accounts(&self) -> Result<impl Iterator<Item = LocalAccount>> {
        Ok(self
            .accounts()?
            .into_iter()
            .filter(|a| a.bound && a.account_kind == "cloud"))
    }

    /// Open the client of `config` with its workspaces under `dir`, on the
    /// account selected last. `secure` is the operating system's credential
    /// store; without it fast unlock is unavailable.
    ///
    /// # Errors
    /// An invalid configuration returns `Error::InvalidInput`; storage
    /// failures return `Error::Unavailable`.
    pub fn open(
        config: Config,
        dir: &Path,
        secure: Option<Arc<dyn SecureStorage>>,
    ) -> Result<Self> {
        let mut client = Self::empty(config, dir, secure)?;
        let current = std::fs::read_to_string(dir.join(CURRENT))
            .ok()
            .and_then(|text| text.trim().parse::<AccountId>().ok());
        if let Some(account) = current
            && client
                .slot_dir(&Slot::for_account(account))
                .join(WORKSPACE)
                .exists()
        {
            client.select(Slot::for_account(account))?;
        }
        Ok(client)
    }

    pub(crate) fn empty(
        config: Config,
        dir: &Path,
        secure: Option<Arc<dyn SecureStorage>>,
    ) -> Result<Self> {
        config.validate()?;
        std::fs::create_dir_all(dir).map_err(storage)?;
        let cloud = Cloud::new(
            &config.relay_origin(),
            config.environment == Environment::Local,
        )?;
        let workspace = idle(&config.environment)?;
        Ok(Self {
            vault_backup: None,
            local_import: None,
            lock_drafts: Default::default(),
            device_hint: Default::default(),
            require_fast_presence: false,
            session_generation: 0,
            display_generation: 0,
            cache_invalidations: BTreeMap::new(),
            secret_boot: hex::encode(crate::crypto::random_id()),
            active_snapshots: Vec::new(),
            secret_active: BTreeMap::new(),
            ssh_connections: BTreeMap::new(),
            secret_mount_runtime: BTreeMap::new(),
            secret_mount_clock: None,
            secret_scans: BTreeMap::new(),
            config,
            dir: dir.to_path_buf(),
            secure,
            presence: None,
            exclude_from_backup: None,
            anchor: None,
            hardware: Verdict::Native,
            moved: BTreeSet::new(),
            hardware_pending: BTreeSet::new(),
            running: BTreeMap::new(),
            slot: Slot::Idle,
            workspace,
            cloud,
            login: None,
            passkey: None,
            agent_hosting: Arc::default(),
            login_renewal: Arc::new(tokio::sync::Mutex::new(())),
            login_renewal_sequence: 0,
            login_renewal_failure: None,
            anonymous: None,
            keys: None,
            resident: None,
            root: None,
            security: None,
            verified_account: None,
            published: None,
            located: None,
            admission_cache: None,
            homes: None,
            peers: BTreeMap::new(),
            payer: None,
            wallet_ic: None,
            chains: None,
            cosign: None,
            approval_keys: None,
            require_prepared_approval: false,
            authorized: None,
            hardware_seen: None,
            binding: None,
            bound_logins: BTreeMap::new(),
            blobs: None,
            library: None,
            search_cache: crate::search::SearchCache::default(),
            body_generation: Default::default(),
            mail: Default::default(),
            email_index: Default::default(),
            projection_sync: Default::default(),
            legacy_mark_turns: Default::default(),
            trust_cache: None,
            thumbnail_budget: Default::default(),
            read_only_previews: false,
            library_maintained_at: None,
            library_collected_at: None,
            enrollment: Default::default(),
            pq_unsupported: BTreeSet::new(),
            enroll_homes: BTreeMap::new(),
            pq_mirror_after: BTreeMap::new(),
            pending_pq_mirrors: BTreeMap::new(),
            pq_v4_vetkd_root: None,
            import_writers: Default::default(),
            import_cancel: None,
        })
    }

    /// Keep the plain-text directories, opened copies and the mount's
    /// uploads, out of the system's backups with `exclude`.
    pub fn set_backup_exclusion(&mut self, exclude: fn(&Path) -> Result<()>) {
        self.exclude_from_backup = Some(exclude);
    }

    /// Create `dir` for plain text: the owner's only, and out of the
    /// system's backups where the host can say so. A backup that still
    /// copies it does not stop the work.
    pub(crate) fn plain_dir(&self, dir: &Path) -> Result<()> {
        crate::library::blobs::create_private_dir(dir)?;
        if let Some(exclude) = self.exclude_from_backup {
            let _ = exclude(dir);
        }
        Ok(())
    }

    /// Keep the fast-unlock key in `key`, which asks for the person; fast
    /// unlock turned on from now on uses it.
    pub fn set_presence_key(&mut self, key: Arc<dyn PresenceKey>) {
        self.presence = Some(key);
    }

    /// Require hardware presence; never create or read a Plain fast key.
    pub fn require_fast_presence(&mut self) {
        self.require_fast_presence = true;
    }

    /// The exclusive host dropped its operation future. Its persisted journals
    /// still need reconciliation, but no approval execution is live in memory.
    pub(crate) fn abandon_host_work(&mut self) {
        self.running.clear();
        self.authorized = None;
    }

    /// Prepare fast unlock before a potentially blocking system prompt.
    ///
    /// # Errors
    /// As [`Self::unlock_fast`]. Plain keys are removed under mobile policy.
    pub fn prepare_fast_unlock(&mut self) -> Result<FastUnlock> {
        let account = self.account()?.id;
        self.hardware_ready()?;
        ensure(self.workspace.meta.fast_unlock.is_some(), Error::NotFound)?;
        // Older hardware-capable workspaces migrate through a login, which
        // supplies the existing query's secret for the new bound wrapping.
        ensure(!self.default_binding_needed()?, Error::AuthRequired)?;
        let name = self.fast_name()?;
        let source = match self.bound_slot()? {
            Some(slot) => FastUnlockSource::Bound(slot),
            None => {
                let stored = self
                    .secure
                    .as_ref()
                    .ok_or(Error::NotFound)?
                    .get(&name)?
                    .and_then(|bytes| decode::<FastKey>(&bytes, MAX_RECORD).ok());
                let Some(stored) = stored else {
                    self.invalidate_fast_unlock()?;
                    return Err(Error::AuthRequired);
                };
                if self.require_fast_presence && matches!(stored, FastKey::Plain(_)) {
                    self.invalidate_fast_unlock()?;
                    return Err(Error::AuthRequired);
                }
                FastUnlockSource::Fast(stored)
            }
        };
        // Only a key that can be read without the person has a login deadline.
        // Use the actual wrapping source, not the display metadata.
        let deadline = matches!(source, FastUnlockSource::Fast(FastKey::Plain(_))).then(|| {
            self.workspace
                .meta
                .login_unlocked_at
                .unwrap_or(0)
                .saturating_add(FAST_UNLOCK_MS)
        });
        let prepared = FastUnlock {
            name,
            account,
            generation: self.session_generation,
            deadline,
            source,
            hardware: self.presence.clone(),
        };
        prepared.check_deadline()?;
        Ok(prepared)
    }

    /// Complete only the prepared account/session after presence returned.
    ///
    /// # Errors
    /// A lock, switch or expired grant rejects the prepared result.
    pub async fn complete_fast_unlock(
        &mut self,
        prepared: FastUnlock,
        key: Result<Zeroizing<Key>>,
    ) -> Result<Status> {
        ensure(
            self.session_generation == prepared.generation
                && self.account()?.id == prepared.account,
            Error::Locked,
        )?;
        prepared.check_deadline()?;
        self.hardware_ready()?;
        let key = match &prepared.source {
            FastUnlockSource::Bound(slot) => self.binding_hardware_key(slot, key),
            FastUnlockSource::Fast(_) => self.hardware_key(key),
        };
        let keys = match &prepared.source {
            FastUnlockSource::Bound(slot) => {
                ensure(self.bound_slot()?.as_ref() == Some(slot), Error::Locked)?;
                let key = key?;
                self.workspace.unlock_fast_bound(&key, slot.id())?
            }
            FastUnlockSource::Fast(_) => {
                ensure(!self.workspace.bound()?, Error::Locked)?;
                ensure(!self.default_binding_needed()?, Error::AuthRequired)?;
                let key = match key {
                    Err(Error::IntegrityFailed) => {
                        self.invalidate_fast_unlock()?;
                        return Err(Error::AuthRequired);
                    }
                    other => other?,
                };
                self.workspace.unlock_fast(&key)?
            }
        };
        self.lock();
        self.keys = Some(keys);
        let account = self.account()?.clone();
        let checked = match select(
            Box::pin(self.fast_unlock_checks(&account)),
            Box::pin(futures_timer::Delay::new(FAST_UNLOCK_NETWORK)),
        )
        .await
        {
            Either::Left((checked, _)) => Some(checked),
            Either::Right(_) => None,
        };
        match checked {
            Some(checked) => checked?,
            // Out of time, as when offline: open what this device verified and
            // let the first sync check security. Only a missing root must wait.
            None if self.root.is_none() => self.open_root().await?,
            None => {}
        }
        if self.workspace.meta.fast_presence {
            let _ = self.restore_login().await;
        }
        self.status()
    }

    async fn fast_unlock_checks(&mut self, account: &AccountRef) -> Result<()> {
        match self.refresh_security(account.home, &account.id).await {
            Ok(security) => self.check_revoked(&security)?,
            Err(Error::Unavailable(_)) => {}
            Err(error) => {
                self.lock();
                return Err(error);
            }
        }
        self.open_root().await
    }

    fn invalidate_fast_unlock(&mut self) -> Result<()> {
        let old_fast = if let (Some(secure), Ok(name)) = (&self.secure, self.fast_name()) {
            let old = secure
                .get(&name)?
                .and_then(|bytes| decode::<FastKey>(&bytes, MAX_RECORD).ok());
            secure.delete(&name)?;
            old
        } else {
            None
        };
        self.workspace.disable_fast().inspect_err(|_| self.lock())?;
        if let Some(FastKey::Present { handle, .. }) = old_fast
            && let Some(hw) = &self.presence
        {
            let _ = hw.discard_local_key(&handle);
        }
        self.workspace.delete_private(KEPT_LOGIN)
    }

    /// The directory of a workspace.
    pub(crate) fn slot_dir(&self, slot: &Slot) -> PathBuf {
        match slot {
            Slot::Idle => self.dir.clone(),
            Slot::Local => self.dir.join(crate::local::DIRECTORY),
            Slot::Account(account) => self.dir.join("accounts").join(account.to_string()),
            Slot::Login(principal) => self.dir.join("logins").join(principal.to_text()),
            Slot::Moved(dir) => dir.clone(),
        }
    }

    /// Use the workspace of `slot`, creating a new device in it on first
    /// use; the keys of the previous one go, the login stays. An account
    /// without a workspace here takes over the one its login used before
    /// it had the account.
    pub(crate) fn select(&mut self, slot: Slot) -> Result<()> {
        ensure(
            !matches!(slot, Slot::Account(id) if id.is_empty()),
            Error::IntegrityFailed,
        )?;
        if slot == self.slot {
            return Ok(());
        }
        self.library_lock();
        self.search_cache.clear();
        self.email_index.clear();
        self.mail = Arc::default();
        self.keys = None;
        self.resident = None;
        self.root = None;
        self.security = None;
        self.verified_account = None;
        self.published = None;
        self.located = None;
        self.admission_cache = None;
        self.payer = None;
        self.wallet_ic = None;
        self.chains = None;
        self.binding = None;
        self.bound_logins.clear();
        self.legacy_mark_turns.clear();
        self.import_writers.clear();
        self.trust_cache = None;
        // Close the database before its directory moves or another opens.
        self.workspace = idle(&self.config.environment)?;
        if self.is_local() {
            self.cloud.network(true);
        }
        self.slot = Slot::Idle;
        let dir = self.slot_dir(&slot);
        if let (Slot::Account(account), Some(login)) = (&slot, &self.login) {
            let from = self.slot_dir(&Slot::Login(login.principal));
            if !dir.join(WORKSPACE).exists() && from.join(WORKSPACE).exists() {
                self.move_workspace(&from, account)?;
            }
        }
        let workspace = if slot == Slot::Local {
            crate::local::workspace(&dir, &self.config.environment, false)?
        } else {
            std::fs::create_dir_all(&dir).map_err(storage)?;
            let ws = Workspace::open(&dir.join(WORKSPACE), &self.config.environment, now_ms())?;
            ensure(
                ws.meta.local.is_none()
                    && ws.meta.account.as_ref().is_none_or(|a| !a.id.is_empty()),
                Error::IntegrityFailed,
            )?;
            ws
        };
        if let Some(account) = slot.account_id() {
            self.write_current(account)?;
        }
        if slot == Slot::Local {
            self.cloud.network(false);
        }
        self.workspace = workspace;
        self.blobs = (slot != Slot::Idle).then(|| Blobs::new(dir.join(BLOBS)));
        self.slot = slot;
        self.check_hardware()
    }

    /// Move a login's workspace to the account it now belongs to.
    fn move_workspace(&self, from: &Path, account: &AccountId) -> Result<()> {
        let to = self.slot_dir(&Slot::Account(*account));
        std::fs::create_dir_all(self.dir.join("accounts")).map_err(storage)?;
        // A workspace left from before, without its database, gives way.
        if to.exists() {
            std::fs::remove_dir_all(&to).map_err(storage)?;
        }
        std::fs::rename(from, to).map_err(storage)
    }

    /// Move the selected login workspace, now bound to `account`, to the
    /// account's directory, keeping the keys and the login.
    pub(crate) fn adopt(&mut self, account: &AccountId) -> Result<()> {
        let Slot::Login(principal) = self.slot.clone() else {
            return Ok(());
        };
        let keys = self.keys.take();
        self.workspace = idle(&self.config.environment)?;
        self.slot = Slot::Idle;
        let target = self.slot_dir(&Slot::Account(*account));
        ensure(!target.join(WORKSPACE).exists(), Error::IntegrityFailed)?;
        self.move_workspace(&self.slot_dir(&Slot::Login(principal)), account)?;
        self.workspace =
            Workspace::open(&target.join(WORKSPACE), &self.config.environment, now_ms())?;
        std::fs::write(self.dir.join(CURRENT), account.to_string()).map_err(storage)?;
        self.blobs = Some(Blobs::new(target.join(BLOBS)));
        self.slot = Slot::Account(*account);
        self.keys = keys;
        Ok(())
    }

    /// The account workspaces on this device.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when storage fails.
    pub fn accounts(&self) -> Result<Vec<LocalAccount>> {
        let mut list = self.local_account()?.into_iter().collect::<Vec<_>>();
        list.extend(self.account_workspaces()?.into_iter().map(|(a, _)| a));
        list.sort_by_key(|a| std::cmp::Reverse(a.login_unlocked_at));
        Ok(list)
    }

    /// The cloud account workspaces, last unlocked first. Another account's
    /// store comes with its entry; the current one stays `self.workspace`.
    fn account_workspaces(&self) -> Result<Vec<(LocalAccount, Option<crate::store::Store>)>> {
        let mut list = Vec::new();
        let entries = match std::fs::read_dir(self.dir.join("accounts")) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(list),
            Err(e) => return Err(storage(e)),
        };
        for entry in entries {
            let entry = entry.map_err(storage)?;
            let Ok(account) = entry.file_name().to_string_lossy().parse::<AccountId>() else {
                continue;
            };
            ensure(!account.is_empty(), Error::IntegrityFailed)?;
            let current = self.slot == Slot::Account(account);
            let (meta, store) = if current {
                (Some(self.workspace.meta.clone()), None)
            } else if entry.path().join(WORKSPACE).exists() {
                let store = crate::store::Store::open(&entry.path().join(WORKSPACE))?;
                let meta = store.meta::<crate::workspace::Meta>(crate::workspace::META)?;
                (meta, Some(store))
            } else {
                continue;
            };
            let Some(meta) = meta else {
                continue;
            };
            let local = LocalAccount {
                account_kind: "cloud",
                local_unlock_method: None,
                account: account.to_string(),
                device_id: hex::encode(*meta.device_id),
                bound: meta.account.is_some_and(|a| a.id == account),
                fast_unlock: meta.fast_unlock.is_some(),
                login_unlocked_at: meta.login_unlocked_at,
                current,
                moved: self.moved.contains(&account),
            };
            list.push((local, store));
        }
        list.sort_by_key(|(a, _)| std::cmp::Reverse(a.login_unlocked_at));
        Ok(list)
    }

    /// Select another account's workspace on this device, locked; it then
    /// unlocks with its own login or fast unlock.
    ///
    /// # Errors
    /// Returns `Error::NotFound` for an account without a workspace here.
    pub fn switch_account(&mut self, account: &AccountId) -> Result<Status> {
        let slot = Slot::for_account(*account);
        ensure(
            self.slot_dir(&slot).join(WORKSPACE).exists(),
            Error::NotFound,
        )?;
        if self.slot != slot {
            self.lock();
            self.select(slot)?;
        }
        self.status()
    }

    /// The deployment parameters.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Where the agent connectors of the selected workspace keep their
    /// state; the daemon's agent host owns the file, a reset removes it.
    ///
    /// # Errors
    /// Returns `Error::AuthRequired` before a login selects a workspace.
    pub fn agent_runtime(&self) -> Result<PathBuf> {
        self.require_online()?;
        ensure(self.slot != Slot::Idle, Error::AuthRequired)?;
        Ok(self.slot_dir(&self.slot).join(AGENT_RUNTIME))
    }

    /// The current status.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when storage fails.
    pub fn status(&self) -> Result<Status> {
        let meta = &self.workspace.meta;
        let login = self.login.as_ref().filter(|l| l.expires_at > now_ms());
        let session = self.session_state();
        Ok(Status {
            account_kind: self.account_kind(),
            local_unlock_method: self.local_unlock_method(),
            environment: environment_name(&self.config.environment).into(),
            device_id: (self.slot != Slot::Idle).then(|| hex::encode(*meta.device_id)),
            account: session.account,
            home: meta.account.as_ref().map(|a| a.home.to_text()),
            principal: login
                .map(|l| l.principal)
                .or_else(|| self.remembered_principal())
                .map(|p| p.to_text()),
            login_expires_at: login.map(|l| l.expires_at),
            login_renewable: self.renewable(),
            passkey_available: self.passkey_available(),
            state: session.state,
            root_generation: self.root.as_ref().map(|r| r.generation),
            setup_pending: match session.state {
                "no_account" => self.registration_started()?,
                "locked" => self.locked_initial_setup_pending()?,
                "root_required" => self.initial_setup_pending()?,
                _ => false,
            },
            pending_sync: self.workspace.store.count_in(LOCAL)?,
            conflicts: self.workspace.store.count_conflicts(VAULT)?,
            background_online: !self.is_local() && self.config.background_online,
            resident: session.resident,
            fast_unlock: meta.fast_unlock.is_some()
                || (self.is_local() && self.local_unlock_method() == "hardware"),
            fast_presence: self
                .presence
                .as_ref()
                .filter(|_| meta.fast_unlock.is_some() && meta.fast_presence)
                .and_then(|key| key.presence()),
            device_bound: self.slot != Slot::Idle && self.workspace.bound()?,
            last_sync: self.last_sync()?,
            approvals_waiting: self.approvals_waiting()?,
            sealed_requests: self.sealed_requests()?,
            channels_unread: match session.state {
                "unlocked" => self.channels_unread().unwrap_or(0),
                _ => 0,
            },
            inbox_unread: match session.state {
                "unlocked" => self.email_inbox_unread().unwrap_or(0),
                _ => 0,
            },
        })
    }

    /// The lock state, the account and residency, for checks that run
    /// often; [`Self::status`] also reads the counts from storage.
    pub fn session_state(&self) -> SessionState {
        let account = self.workspace.meta.account.as_ref();
        let login = self.login.as_ref().filter(|l| l.expires_at > now_ms());
        let state = match (account, login, &self.keys) {
            _ if self.hardware == Verdict::Moved => "moved",
            _ if self.is_local() && self.root.is_some() && self.keys.is_some() => "unlocked",
            _ if self.is_local() => "locked",
            (None, None, _) => "logged_out",
            (None, Some(_), _) if self.located.is_some() => "pairing_required",
            (None, Some(_), _) => "no_account",
            (Some(_), _, None) => "locked",
            (Some(_), _, Some(_)) if self.root.is_none() => "root_required",
            (Some(_), _, Some(_)) => "unlocked",
        };
        SessionState {
            local_unlock_method: self
                .workspace
                .meta
                .local
                .as_ref()
                .map(crate::local::Protection::name),
            account_kind: self.account_kind(),
            state,
            account: if self.is_local() {
                Some(dmsg_types::LOCAL_ACCOUNT_ID.to_string())
            } else {
                account.map(|value| value.id.to_string())
            },
            resident: self.keys.is_none() && self.resident.is_some(),
        }
    }

    /// What has started and not settled.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when storage fails.
    pub fn in_flight(&self) -> Result<InFlight> {
        Ok(InFlight {
            approvals: self.approvals_unsettled()?,
            snapshot_work: self
                .active_snapshots
                .iter()
                .any(|work| work.strong_count() > 0),
            account_update: self.keys.is_some() && self.pending()?.is_some(),
            root_rotation: self
                .workspace
                .store
                .sealed(crate::root::ROOT_JOB)?
                .is_some(),
        })
    }

    /// Accept a login: find its account across every user home with the
    /// read-only `my_account`, select that account's workspace, or the
    /// login's own while it has none, then unlock. A failed check discards
    /// the login.
    ///
    /// # Errors
    /// Query failures discard the login; a workspace bound to another
    /// account or home returns `Error::IntegrityFailed`.
    pub async fn login(&mut self, login: Delegated) -> Result<Status> {
        match self.prepare_login(login).await? {
            Some(prepared) => {
                let key = prepared.open();
                self.complete_login_unlock(prepared, key).await
            }
            None => self.status(),
        }
    }

    /// Accept a login and prepare any device-bound hardware factor without
    /// asking for presence on the client executor. `None` means already open.
    ///
    /// # Errors
    /// As [`Self::login`].
    pub async fn prepare_login(&mut self, login: Delegated) -> Result<Option<LoginUnlock>> {
        self.require_online()?;
        ensure(login.expires_at > now_ms(), Error::Expired)?;
        let ic = Ic::connect(&self.config, login.identity).await?;
        let principal = ic.principal()?;
        self.lock();
        self.passkey = login.passkey;
        self.login = Some(Login {
            ic,
            principal,
            expires_at: login.expires_at,
            kept: login.kept,
        });
        self.prepare_enter().await
    }

    /// Select the workspace of the login's account, or the login's own
    /// while it has none, and unlock it; any failure discards the login.
    pub(crate) async fn prepare_enter(&mut self) -> Result<Option<LoginUnlock>> {
        let principal = self.session()?.principal;
        let found = self.locate().await.inspect_err(|_| self.lock())?;
        let slot = match found {
            Some((_, account)) => Slot::Account(account),
            None => Slot::Login(principal),
        };
        self.select(slot)
            .and_then(|_| match &self.workspace.meta.account {
                Some(account) => ensure(
                    found == Some((account.home, account.id)),
                    Error::IntegrityFailed,
                ),
                None => Ok(()),
            })
            .inspect_err(|_| self.lock())?;
        self.hardware_ready().inspect_err(|_| self.lock())?;
        self.prepare_located_unlock(found)
            .await
            .inspect_err(|_| self.lock())
    }

    /// Unlock with the current login: a bound workspace through its unlock
    /// secret, a provisional one with its provisional key. A provisional
    /// device the account has approved is bound on the way. A bound device
    /// then settles its journal and opens the root. The host schedules a
    /// sync once local content is available, without delaying this answer.
    ///
    /// # Errors
    /// Returns `Error::AuthRequired` without a valid login and
    /// `Error::DeviceNotApproved` for a revoked device, whose workspace is
    /// then erased.
    pub async fn unlock(&mut self) -> Result<Status> {
        match self.prepare_unlock().await? {
            Some(prepared) => {
                let key = prepared.open();
                self.complete_login_unlock(prepared, key).await
            }
            None => self.status(),
        }
    }

    /// Prepare a login unlock, including the first hardware binding on a
    /// capable device. All presence prompts run through the returned request.
    ///
    /// # Errors
    /// As [`Self::unlock`].
    pub async fn prepare_unlock(&mut self) -> Result<Option<LoginUnlock>> {
        self.hardware_ready()?;
        let found = if self.workspace.provisional() {
            self.locate().await?
        } else {
            None
        };
        self.prepare_located_unlock(found).await
    }

    async fn prepare_located_unlock(
        &mut self,
        found: Option<(Principal, AccountId)>,
    ) -> Result<Option<LoginUnlock>> {
        self.session()?;
        if self.workspace.provisional() {
            self.keys = Some(self.workspace.unlock_provisional()?);
            self.located = found;
            if let Some((home, account)) = self.located {
                let state = self.refresh(home, &account).await?;
                if state.active(&self.workspace.meta.device_id).is_ok() {
                    let (_, prepared) = self
                        .prepare_join_with_state(home, account, state, None)
                        .await?;
                    if prepared.is_some() {
                        return Ok(prepared);
                    }
                }
            }
        } else {
            let account = self.account()?.clone();
            let security = self.refresh_security(account.home, &account.id).await?;
            self.check_revoked(&security)?;
            let secret = self.unlock_secret(account.home, &account.id).await?;
            let prepared = self.prepare_login_keys(secret)?;
            if prepared.is_some() {
                return Ok(prepared);
            }
        }
        if !self.workspace.provisional() {
            if let Err(error) = self.resume().await
                && error != Error::Expired
            {
                return Err(error);
            }
            self.open_root().await?;
        }
        Ok(None)
    }

    /// Check a device join. Once the account workspace is open, only the
    /// certified device state and the content root may still be pending.
    ///
    /// # Errors
    /// As [`Self::prepare_unlock`]. A locked or provisional workspace still
    /// goes through the full login and hardware checks.
    pub async fn prepare_pairing_refresh(&mut self) -> Result<Option<LoginUnlock>> {
        if self.workspace.provisional() || self.keys.is_none() || self.default_binding_needed()? {
            return self.prepare_unlock().await;
        }
        self.hardware_ready()?;
        self.session()?;
        let account = self.account()?.clone();
        let security = self.refresh_security(account.home, &account.id).await?;
        self.check_revoked(&security)?;
        security.active(&self.workspace.meta.device_id)?;
        if let Err(error) = self.resume().await
            && error != Error::Expired
        {
            return Err(error);
        }
        self.open_root().await?;
        Ok(None)
    }

    /// A deliberate unbind is remembered for II; choosing Passkey again
    /// requires binding, so a Passkey login does not honour it.
    fn binding_declined(&self) -> bool {
        self.workspace.meta.bound_declined && self.passkey.is_none()
    }

    /// Opt a provisional workspace out of automatic initial hardware binding
    /// (and interactive fast-unlock enrollment) so code-gated sample
    /// workspaces can open without system authentication prompts.
    ///
    /// # Errors
    /// Returns `Error::Forbidden` if the workspace is no longer provisional,
    /// and `Error::Unavailable` when workspace metadata cannot be persisted.
    pub fn decline_initial_binding(&mut self) -> Result<()> {
        ensure(self.workspace.provisional(), Error::Forbidden)?;
        self.workspace.meta.bound_declined = true;
        if self
            .presence
            .as_ref()
            .is_some_and(|p| !p.creates_without_prompt())
        {
            self.workspace.meta.fast_declined = true;
        }
        self.workspace.save_meta()
    }

    /// Whether the next login must install a hardware factor. Without a
    /// keystore or usable hardware, the II path remains available.
    fn default_binding_needed(&self) -> Result<bool> {
        Ok(!self.workspace.provisional()
            && !self.binding_declined()
            && !self.workspace.bound()?
            && self.secure.is_some()
            && self
                .presence
                .as_ref()
                // An existing enclave anchor proves hardware support even
                // when the OS cannot currently offer a presence prompt.
                .is_some_and(|key| {
                    key.presence().is_some() || self.workspace.meta.anchor.is_some()
                }))
    }

    /// Whether binding and unlocking a newly approved workspace on this device
    /// will trigger an interactive platform presence/biometric prompt.
    pub(crate) fn join_needs_interactive_presence(&self) -> Result<bool> {
        Ok(!self.binding_declined()
            && !self.workspace.bound()?
            && self.secure.is_some()
            && self.presence.as_ref().is_some_and(|key| {
                key.presence().is_some() || self.workspace.meta.anchor.is_some()
            }))
    }

    /// Use the secret already returned by the login query. A new binding
    /// makes and verifies its key outside the client executor; no content
    /// keys are released until that verification finishes.
    pub(crate) fn prepare_login_keys(
        &mut self,
        secret: Zeroizing<Key>,
    ) -> Result<Option<LoginUnlock>> {
        self.keys = None;
        self.root = None;
        if let Some(slot) = self.bound_slot()? {
            return self.login_unlock(secret, LoginKey::Bound(slot)).map(Some);
        }
        if self.default_binding_needed()? {
            // A pre-existing fast key proves the old device's hardware. Do
            // not replace that proof with a new key on a migrated copy.
            let stored = if self.workspace.meta.fast_presence {
                self.secure
                    .as_ref()
                    .ok_or(Error::IntegrityFailed)?
                    .get(&self.fast_name()?)?
                    .map(|bytes| decode::<FastKey>(&bytes, MAX_RECORD))
                    .transpose()?
            } else {
                None
            };
            let key = match stored {
                Some(FastKey::Present { handle, peer }) => LoginKey::Fast(BoundSlot {
                    handle,
                    peer,
                    biometry: None,
                    biometry_only: false,
                    created_at: 0,
                }),
                _ => {
                    let hardware = self
                        .presence
                        .clone()
                        .ok_or_else(|| Error::Unavailable("hardware: no hardware key".into()))?;
                    LoginKey::New(PendingSlot::new(hardware))
                }
            };
            return self.login_unlock(secret, key).map(Some);
        }
        if let Some(presence) = self.optional_fast_enrollment()? {
            return Ok(Some(LoginUnlock { presence, secret }));
        }
        self.unlock_login_only(&secret, now_ms())?;
        self.after_login_unlock()?;
        Ok(None)
    }

    fn unlock_login_only(&mut self, secret: &Key, now: u64) -> Result<()> {
        self.keys = Some(self.workspace.unlock(secret)?);
        self.workspace.meta.login_unlocked_at = Some(now);
        self.workspace.save_meta()
    }

    fn login_unlock(&self, secret: Zeroizing<Key>, key: LoginKey) -> Result<LoginUnlock> {
        Ok(LoginUnlock {
            presence: self.device_presence(key)?,
            secret,
        })
    }

    fn check_login_unlock(&self, prepared: &LoginUnlock) -> Result<()> {
        ensure(
            self.session_generation == prepared.presence.generation
                && self.account()?.id == prepared.presence.account,
            Error::Locked,
        )?;
        match &prepared.presence.key {
            LoginKey::Bound(slot) => {
                ensure(self.bound_slot()?.as_ref() == Some(slot), Error::Locked)
            }
            LoginKey::NewFast(_) => ensure(
                !self.workspace.bound()? && !self.default_binding_needed()?,
                Error::Locked,
            ),
            LoginKey::Fast(_) | LoginKey::New(_) => ensure(
                !self.binding_declined() && !self.workspace.bound()?,
                Error::Locked,
            ),
        }
    }

    /// Apply only the hardware answer for this login. The async caller
    /// revalidates device authorization immediately before this local step.
    pub(crate) fn apply_login_keys(
        &mut self,
        prepared: LoginUnlock,
        device: &Key,
        now: u64,
    ) -> Result<()> {
        self.check_login_unlock(&prepared)?;
        let LoginUnlock { secret, presence } = prepared;
        let (slot, binding, new_slot) = match presence.key {
            LoginKey::Bound(slot) => (slot, false, false),
            LoginKey::Fast(slot) => {
                // Also verify the old fast wrapping before replacing it.
                self.workspace
                    .unlock_fast(&presence_key(device, &self.fast_name()?))?;
                (slot, true, false)
            }
            LoginKey::NewFast(_) => return Err(Error::IntegrityFailed),
            LoginKey::New(mut pending) => {
                let (slot, expected) = pending.take().ok_or(Error::IntegrityFailed)?;
                if *expected != *device {
                    if let Some(hw) = &self.presence {
                        let _ = hw.discard_local_key(&slot.handle);
                    }
                    return Err(Error::IntegrityFailed);
                }
                (slot, true, true)
            }
        };
        let id = slot.id();
        if binding {
            let unlocked = self.workspace.unlock(&secret);
            let unlocked = match unlocked {
                Ok(keys) => keys,
                Err(error) => {
                    if new_slot && let Some(hw) = &self.presence {
                        let _ = hw.discard_local_key(&slot.handle);
                    }
                    return Err(error);
                }
            };
            self.keys = Some(unlocked);
            let bound = self.bind_device_keys(slot, &secret, device, now, new_slot);
            bound.inspect_err(|_| self.lock())?;
        } else {
            self.keys = Some(self.workspace.unlock_bound(&secret, device, id)?);
        }
        self.workspace.meta.login_unlocked_at = Some(now);
        self.workspace.save_meta()?;
        self.after_bound_unlock(device, id)
    }

    /// Complete only the prepared account, generation and unchanged hardware
    /// slot. A cancelled or failed answer never alters either wrapping.
    ///
    /// # Errors
    /// As [`Self::unlock`], plus `Locked` for an obsolete request.
    pub async fn complete_login_unlock(
        &mut self,
        prepared: LoginUnlock,
        device: Result<Zeroizing<Key>>,
    ) -> Result<Status> {
        let mut pending = Some((prepared, device));
        self.try_complete_login_unlock(&mut pending).await
    }

    /// Retryable form of [`Self::complete_login_unlock`]. Leaves `pending`
    /// intact when a transient check fails before keys are applied, and clears
    /// it once keys are unlocked so a later retry resumes only the post-unlock
    /// steps without prompting hardware again.
    ///
    /// # Errors
    /// As [`Self::complete_login_unlock`].
    pub async fn try_complete_login_unlock(
        &mut self,
        pending: &mut Option<(LoginUnlock, Result<Zeroizing<Key>>)>,
    ) -> Result<Status> {
        if let Some((prepared, device)) = pending.as_ref() {
            self.check_login_unlock(prepared)?;
            self.session()?;
            self.hardware_ready()?;
            let fast_only = matches!(prepared.presence.key, LoginKey::NewFast(_));
            let checked = match (fast_only, prepared.presence.key.slot()) {
                (true, _) => device.clone(),
                (false, Some(slot)) => Ok(self.binding_hardware_key(slot, device.clone())?),
                (false, None) => {
                    return Err(device
                        .as_ref()
                        .err()
                        .cloned()
                        .unwrap_or(Error::IntegrityFailed));
                }
            };
            let account = self.account()?.clone();
            // Always check revocation after presence. Only initial setup also
            // needs the private account record to prepare its first root.
            let security = if self.locked_initial_setup_pending()? {
                self.refresh(account.home, &account.id).await?.security
            } else {
                self.refresh_security(account.home, &account.id).await?
            };
            self.check_revoked(&security)?;
            let (prepared, _) = pending.take().ok_or(Error::IntegrityFailed)?;
            if fast_only {
                self.unlock_login_only(&prepared.secret, now_ms())?;
                self.complete_optional_fast_unlock(prepared.presence, checked)?;
            } else {
                let device = checked?;
                self.apply_login_keys(prepared, &device, now_ms())?;
            }
        } else {
            self.keys()?;
            self.session()?;
            self.hardware_ready()?;
        }
        if let Err(error) = self.resume().await
            && error != Error::Expired
        {
            return Err(error);
        }
        self.open_root().await?;
        self.status()
    }

    /// Unlock without a login, with the fast-unlock key the operating
    /// system keeps; hardware that keeps it asks for the person first, and
    /// the login kept at the last login unlock comes back while it lasts.
    /// Online, the device then checks it is still approved.
    ///
    /// # Errors
    /// Returns `Error::NotFound` when fast unlock is off, `Error::Forbidden`
    /// when the person declines, `Error::AuthRequired` when a plain key's
    /// thirty-day login deadline passes or the key is gone, and
    /// `Error::DeviceNotApproved` for a revoked device, whose workspace is
    /// then erased.
    pub async fn unlock_fast(&mut self) -> Result<Status> {
        let prepared = self.prepare_fast_unlock()?;
        let key = prepared.open();
        self.complete_fast_unlock(prepared, key).await
    }

    /// After an unlock through a login: turn fast unlock on unless the
    /// person turned it off, and keep the login for the next fast unlock.
    pub(crate) fn after_login_unlock(&mut self) -> Result<()> {
        let meta = &self.workspace.meta;
        if meta.fast_unlock.is_none() && !meta.fast_declined && self.secure.is_some() {
            // A keystore that refuses leaves fast unlock off; the unlock
            // stands.
            if self.enable_fast_unlock().is_ok() {
                return Ok(());
            }
        }
        self.keep_login()
    }

    /// Called only on the login-only path, including immediately after unbinding.
    fn optional_fast_enrollment(&self) -> Result<Option<DevicePresence>> {
        let meta = &self.workspace.meta;
        if meta.fast_unlock.is_none()
            && !meta.fast_declined
            && self.secure.is_some()
            && let Some(hardware) = self
                .presence
                .clone()
                .filter(|p| !p.creates_without_prompt() && p.presence().is_some())
        {
            return self
                .device_presence(LoginKey::NewFast(PendingSlot::new(hardware)))
                .map(Some);
        }
        Ok(None)
    }

    /// A failed optional enrollment leaves the login usable. A lock or
    /// account switch while the prompt was open still invalidates the answer.
    pub fn complete_optional_fast_unlock(
        &mut self,
        prepared: DevicePresence,
        device: Result<Zeroizing<Key>>,
    ) -> Result<Status> {
        ensure(
            self.session_generation == prepared.generation
                && self.account()?.id == prepared.account,
            Error::Locked,
        )?;
        self.keys()?;
        if !self.workspace.meta.fast_declined && self.workspace.meta.fast_unlock.is_none() {
            match self.complete_enable_fast_unlock(prepared, device) {
                Ok(status) => return Ok(status),
                Err(Error::Locked) => return Err(Error::Locked),
                Err(_) => {
                    self.keys()?;
                }
            }
        }
        self.keep_login()?;
        self.status()
    }

    /// [`Self::after_login_unlock`] of a device-bound workspace, with the
    /// hardware secret the unlock recovered: fast unlock comes back without
    /// asking the person again.
    fn after_bound_unlock(&mut self, device: &Key, slot: Hash) -> Result<()> {
        let meta = &self.workspace.meta;
        if meta.fast_unlock.is_none() && !meta.fast_declined {
            let keys = self.keys.take().ok_or(Error::Locked)?;
            let enabled = self
                .workspace
                .enable_fast_bound(&keys, device, slot, now_ms());
            self.keys = Some(keys);
            enabled.inspect_err(|_| self.lock())?;
        }
        self.keep_login()
    }

    /// The name of the device-bound slot in the credential store.
    fn bound_name(&self) -> Result<String> {
        Ok(format!("{}:device-bound", self.workspace.name()?))
    }

    /// Staging credential-store slot used while migrating a bound slot to a
    /// newer hardware tier so crashes before or after SQLite commit stay safe.
    fn bound_staging_name(&self) -> Result<String> {
        Ok(format!("{}:device-bound:staging", self.workspace.name()?))
    }

    /// The slot of a device-bound workspace; `None` when it is not bound.
    ///
    /// # Errors
    /// A bound workspace whose slot is gone or unreadable returns
    /// `Error::IntegrityFailed`: it does not open any other way.
    fn bound_slot(&self) -> Result<Option<BoundSlot>> {
        if self.workspace.provisional() || !self.workspace.bound()? {
            return Ok(None);
        }
        let secure = self.secure.clone().ok_or(Error::IntegrityFailed)?;
        let primary = secure
            .get(&self.bound_name()?)?
            .and_then(|bytes| decode::<BoundSlot>(&bytes, MAX_RECORD).ok());
        if let Some(expected) = self.workspace.meta.bound_slot {
            if let Some(slot) = primary
                && slot.id() == expected
            {
                return Ok(Some(slot));
            }
            if let Some(slot) = secure
                .get(&self.bound_staging_name()?)?
                .and_then(|bytes| decode::<BoundSlot>(&bytes, MAX_RECORD).ok())
                && slot.id() == expected
            {
                return Ok(Some(slot));
            }
            return Err(Error::IntegrityFailed);
        }
        primary.map(Some).ok_or(Error::IntegrityFailed)
    }

    /// The hardware secret of `slot`, with the person present. Nothing is
    /// deleted on a failure: a fingerprint-only key whose fingerprints
    /// changed returns `Error::IntegrityFailed`, a key that cannot ask now
    /// `Error::Unavailable`.
    fn device_presence(&self, key: LoginKey) -> Result<DevicePresence> {
        let hardware = self
            .presence
            .clone()
            .ok_or_else(|| Error::Unavailable("hardware: no hardware key".into()))?;
        Ok(DevicePresence {
            account: self.account()?.id,
            generation: self.session_generation,
            key,
            hardware,
        })
    }

    /// A key made after the anchor cannot establish where older keys came
    /// from. Keep the same provenance rule as approval and wallet keys.
    fn binding_hardware_key(
        &mut self,
        slot: &BoundSlot,
        opened: Result<Zeroizing<Key>>,
    ) -> Result<Zeroizing<Key>> {
        if self
            .workspace
            .meta
            .anchor
            .as_ref()
            .is_some_and(|anchor| slot.created_at != 0 && slot.created_at >= anchor.created_at)
        {
            opened
        } else {
            self.hardware_key(opened)
        }
    }

    fn bound_tier(&self, slot: &BoundSlot) -> Option<&'static str> {
        self.presence.as_ref()?.slot_tier(&slot.handle, &slot.peer)
    }

    /// Local protection state, including copies outside the hardware binding.
    ///
    /// # Errors
    /// Returns storage errors or `Locked` when the workspace is not open.
    pub fn device_binding_status(&self) -> Result<Json> {
        self.keys()?;
        let bound = self.workspace.bound()?;
        // Losing a slot must not hide the account's remaining recovery and
        // key-management controls. This view never authorizes an unlock.
        let slot = match self.bound_slot() {
            Ok(slot) => slot,
            Err(Error::IntegrityFailed) => None,
            Err(error) => return Err(error),
        };
        let hardware_tier = self.presence.as_ref().and_then(|p| p.hardware_tier());
        let bound_tier = slot.as_ref().and_then(|s| self.bound_tier(s));
        let binding_upgrade_available = bound
            && bound_tier
                .zip(hardware_tier)
                .is_some_and(|(from, to)| crate::secure::upgrades(from, to));
        Ok(serde_json::json!({
            "device_bound": bound,
            "bound_key_available": slot.is_some(),
            "bound_biometry_only": slot.as_ref().map(|s| s.biometry_only()),
            "hardware_tier": hardware_tier,
            "bound_tier": bound_tier,
            "binding_upgrade_available": binding_upgrade_available,
            "unprotected": {
                "background_online": self.config.background_online,
                "resident_agents": self.agents()?.list.iter().filter(|a| a.resident).count(),
            },
        }))
    }

    /// Bind the workspace to this device's hardware: from now on every
    /// unlock, through a login or fast, needs a secret only this device's
    /// hardware recovers with the person present, who is asked once here
    /// to check it. The local data key stays; copies of the workspace made
    /// before keep opening with a login. Returns what the hardware does not
    /// cover: the device key kept while locked when background online is
    /// on, and resident Agent IDs' copies in the credential store.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked, `Error::AuthRequired` without
    /// a login, `Error::Unavailable` without presence hardware or a
    /// credential store, and `Error::Forbidden` when the person declines.
    pub async fn bind_device(&mut self, biometry_only: bool) -> Result<Json> {
        let prepared = self.prepare_device_binding(biometry_only)?.open()?;
        self.complete_device_binding(prepared).await
    }

    /// Prepare hardware initialization without invoking it on the client.
    ///
    /// # Errors
    /// As [`Self::bind_device`].
    pub fn prepare_device_binding(&self, biometry_only: bool) -> Result<DeviceBinding> {
        self.keys()?;
        self.session()?;
        ensure(!self.workspace.bound()?, Error::Forbidden)?;
        ensure(
            self.secure.is_some(),
            Error::Unavailable("no credential store".into()),
        )?;
        let hardware = self
            .presence
            .clone()
            .filter(|key| key.presence().is_some())
            .ok_or_else(|| Error::Unavailable("hardware: no hardware key".into()))?;
        Ok(DeviceBinding {
            account: self.account()?.id,
            generation: self.session_generation,
            hardware,
            biometry_only,
            replaces: None,
        })
    }

    /// Commit a verified hardware binding only into its originating session.
    ///
    /// # Errors
    /// As [`Self::bind_device`], plus `Locked` after a session change.
    pub async fn complete_device_binding(
        &mut self,
        mut prepared: OpenedDeviceBinding,
    ) -> Result<Json> {
        ensure(
            prepared.replaces.is_none()
                && self.session_generation == prepared.generation
                && self.account()?.id == prepared.account,
            Error::Locked,
        )?;
        self.keys()?;
        ensure(!self.workspace.bound()?, Error::Forbidden)?;
        let account = self.account()?.clone();
        let secret = self.unlock_secret(account.home, &account.id).await?;
        let slot = prepared.slot.take().ok_or(Error::IntegrityFailed)?;
        self.bind_device_keys(slot, &secret, &prepared.secret, now_ms(), true)
    }

    /// Prepare migrating an existing device-bound slot to the platform's
    /// better hardware tier (`rsa-oaep-v1` to `aes-gcm-256-v1` or
    /// `se-p256-v1` to `se-hybrid-v1`) without unbinding the workspace.
    ///
    /// # Errors
    /// Returns `Error::Locked`, `Error::AuthRequired`, `Error::NotFound` if
    /// unbound, or `Error::Unavailable` without better presence hardware.
    pub fn prepare_migrate_device_binding(&self) -> Result<DeviceBinding> {
        self.keys()?;
        self.session()?;
        let current = self.bound_slot()?.ok_or(Error::NotFound)?;
        ensure(
            self.secure.is_some(),
            Error::Unavailable("no credential store".into()),
        )?;
        let hardware = self
            .presence
            .clone()
            .filter(|key| key.presence().is_some())
            .ok_or_else(|| Error::Unavailable("hardware: no hardware key".into()))?;
        let from = self
            .bound_tier(&current)
            .filter(|from| {
                hardware
                    .hardware_tier()
                    .is_some_and(|to| crate::secure::upgrades(from, to))
            })
            .ok_or_else(|| Error::Unavailable("hardware: no better key now".into()))?;
        Ok(DeviceBinding {
            account: self.account()?.id,
            generation: self.session_generation,
            hardware,
            biometry_only: current.biometry_only(),
            replaces: Some((current.id(), from)),
        })
    }

    /// Commit a migrated hardware slot. Keeps the old slot and its platform
    /// key intact on any failure prior to SQLite commit + `wal_checkpoint(TRUNCATE)`.
    ///
    /// # Errors
    /// Returns `Error::Locked` after a session or slot change, `Error::NotFound`
    /// when unbound, or storage/network failures.
    pub async fn complete_migrate_device_binding(
        &mut self,
        prepared: OpenedDeviceBinding,
    ) -> Result<Json> {
        let expected_old = prepared.replaces.ok_or(Error::IntegrityFailed)?;
        ensure(
            self.session_generation == prepared.generation
                && self.account()?.id == prepared.account,
            Error::Locked,
        )?;
        self.keys()?;
        let old_slot = self.bound_slot()?.ok_or(Error::NotFound)?;
        ensure(old_slot.id() == expected_old, Error::Locked)?;
        let account = self.account()?.clone();
        let secret = self.unlock_secret(account.home, &account.id).await?;
        self.migrate_device_binding_keys(prepared, &secret, now_ms())
    }

    /// Commit a staged replacement slot with full rollback protection: old slot
    /// and platform key stay intact until both SQLite commit and
    /// `wal_checkpoint(TRUNCATE)` succeed.
    fn migrate_device_binding_keys(
        &mut self,
        mut prepared: OpenedDeviceBinding,
        secret: &Key,
        now: u64,
    ) -> Result<Json> {
        let expected_old = prepared.replaces.ok_or(Error::IntegrityFailed)?;
        ensure(
            self.session_generation == prepared.generation
                && self.account()?.id == prepared.account,
            Error::Locked,
        )?;
        self.keys()?;
        let old_slot = self.bound_slot()?.ok_or(Error::NotFound)?;
        ensure(old_slot.id() == expected_old, Error::Locked)?;
        let secure = self
            .secure
            .clone()
            .ok_or_else(|| Error::Unavailable("no credential store".into()))?;
        let bound_name = self.bound_name()?;
        let staging_name = self.bound_staging_name()?;
        if let Some(bytes) = secure.get(&staging_name)?
            && let Ok(staged) = decode::<BoundSlot>(&bytes, MAX_RECORD)
        {
            if staged.id() == expected_old {
                // A prior commit may have left the only usable slot in staging.
                // Finish that promotion before reusing the staging name.
                self.workspace.store.checkpoint()?;
                let previous = secure
                    .get(&bound_name)?
                    .and_then(|b| decode::<BoundSlot>(&b, MAX_RECORD).ok());
                secure.set(&bound_name, &bytes)?;
                if let Some(previous) = previous
                    && previous.handle != staged.handle
                {
                    let _ = prepared.hardware.discard_local_key(&previous.handle);
                }
            } else if staged.handle != old_slot.handle {
                let _ = prepared.hardware.discard_local_key(&staged.handle);
            }
        }
        let new_slot = prepared.slot.take().ok_or(Error::IntegrityFailed)?;
        let new_id = new_slot.id();
        let new_bytes = Zeroizing::new(canonical(&new_slot));
        if let Err(error) = secure.set(&staging_name, &new_bytes) {
            let _ = prepared.hardware.discard_local_key(&new_slot.handle);
            return Err(error);
        }
        let keys = self.keys.take().ok_or(Error::Locked)?;
        let rebound = self
            .workspace
            .rebind_device(&keys, secret, &prepared.secret, new_id, now);
        self.keys = Some(keys);
        if let Err(error) = rebound {
            self.lock();
            if self.workspace.meta.bound_slot != Some(new_id) {
                let _ = secure.delete(&staging_name);
                let _ = prepared.hardware.discard_local_key(&new_slot.handle);
            }
            return Err(error);
        }
        // SQLite transaction and `wal_checkpoint(TRUNCATE)` both succeeded.
        secure.set(&bound_name, &new_bytes)?;
        let _ = secure.delete(&staging_name);
        if old_slot.handle != new_slot.handle {
            let _ = prepared.hardware.discard_local_key(&old_slot.handle);
        }
        self.keep_login()?;
        let mut status = self.device_binding_status()?;
        status["biometry_only"] = new_slot.biometry_only().into();
        Ok(status)
    }

    /// Commit the local wrapping and its hardware factor together from the
    /// caller's point of view, including a failure after the SQLite commit.
    fn bind_device_keys(
        &mut self,
        slot: BoundSlot,
        secret: &Key,
        device: &Key,
        now: u64,
        discard_on_rollback: bool,
    ) -> Result<Json> {
        let secure = self
            .secure
            .clone()
            .ok_or_else(|| Error::Unavailable("no credential store".into()))?;
        let name = self.bound_name()?;
        let fast_name = self.fast_name()?;
        let old_fast = secure
            .get(&fast_name)?
            .and_then(|bytes| decode::<FastKey>(&bytes, MAX_RECORD).ok());
        if let Err(error) = secure.set(&name, &Zeroizing::new(canonical(&slot))) {
            if discard_on_rollback && let Some(hw) = &self.presence {
                let _ = hw.discard_local_key(&slot.handle);
            }
            return Err(error);
        }
        let keys = self.keys.take().ok_or(Error::Locked)?;
        let bound = self
            .workspace
            .bind_device(&keys, secret, device, slot.id(), now);
        self.keys = Some(keys);
        if let Err(error) = bound {
            self.lock();
            // A checkpoint can fail after the binding committed. Its slot
            // is then the only way back in; an unreadable database also
            // cannot prove it is safe to discard the factor.
            if matches!(self.workspace.bound(), Ok(false)) {
                secure.delete(&name)?;
                if discard_on_rollback && let Some(hw) = &self.presence {
                    let _ = hw.discard_local_key(&slot.handle);
                }
            }
            return Err(error);
        }
        // Fast unlock now opens with the slot alone; discard any obsolete fast
        // hardware key only after `bind_device` finished `wal_checkpoint(TRUNCATE)`.
        secure.delete(&fast_name)?;
        if let Some(FastKey::Present { handle, .. }) = old_fast
            && handle != slot.handle
            && let Some(hw) = &self.presence
        {
            let _ = hw.discard_local_key(&handle);
        }
        self.keep_login()?;
        let mut status = self.device_binding_status()?;
        status["biometry_only"] = slot.biometry_only().into();
        Ok(status)
    }

    /// Undo [`Self::bind_device`]: the LUK alone opens the workspace again,
    /// and fast unlock gets a key of its own. A renewable Passkey login is
    /// signed out, as [`crate::passkey::logout`] does.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked, `Error::AuthRequired` without
    /// a login and `Error::NotFound` for a workspace that is not bound.
    pub async fn unbind_device(&mut self) -> Result<Status> {
        if let Some(prepared) = self.prepare_unbind_device().await? {
            let key = prepared.open();
            return self.complete_optional_fast_unlock(prepared, key);
        }
        self.status()
    }

    /// Remove the binding and return any interactive fast-key enrollment to the host.
    pub async fn prepare_unbind_device(&mut self) -> Result<Option<DevicePresence>> {
        self.keys()?;
        let account = self.account()?.clone();
        let secret = self.unlock_secret(account.home, &account.id).await?;
        let old_slot = self.bound_slot().ok().flatten();
        // Only a bound workspace yields its remembered login.
        let remote = self.passkey_logout();
        let keys = self.keys.take().ok_or(Error::Locked)?;
        let unbound = self.workspace.unbind_device(&keys, &secret);
        self.keys = Some(keys);
        unbound.inspect_err(|_| self.lock())?;
        if let Some(secure) = &self.secure {
            secure.delete(&self.bound_name()?)?;
            let _ = secure.delete(&self.bound_staging_name()?);
        }
        if let (Some(slot), Some(hw)) = (old_slot, &self.presence) {
            let _ = hw.discard_local_key(&slot.handle);
        }
        if self.renewable() {
            // Unbinding signs this device out, ending its service session as
            // a local logout does; this caller already waits on the network.
            self.logout()?;
            if let Some(remote) = remote {
                remote.send().await;
            }
            return Ok(None);
        }
        if let Some(prepared) = self.optional_fast_enrollment()? {
            return Ok(Some(prepared));
        }
        self.after_login_unlock()?;
        Ok(None)
    }

    /// Seal the current login under the LDK while fast unlock asks for the
    /// person; without that, no login stays on disk.
    pub(crate) fn keep_login(&self) -> Result<()> {
        if self.passkey.is_some() {
            self.remember_passkey()?;
            return self.workspace.delete_private(KEPT_LOGIN);
        }
        if !self.workspace.meta.fast_presence {
            return self.workspace.delete_private(KEPT_LOGIN);
        }
        match &self.login {
            Some(login) => self
                .workspace
                .put_private(self.keys()?, KEPT_LOGIN, &login.kept),
            None => Ok(()),
        }
    }

    /// Restore the kept login while it lasts; an expired one is deleted.
    async fn restore_login(&mut self) -> Result<()> {
        let Some(kept) = self
            .workspace
            .private::<KeptLogin>(self.keys()?, KEPT_LOGIN)?
        else {
            return Ok(());
        };
        if kept.expires_at <= now_ms() {
            return self.workspace.delete_private(KEPT_LOGIN);
        }
        let login = kept.delegated()?;
        let ic = Ic::connect(&self.config, login.identity).await?;
        self.login = Some(Login {
            ic,
            principal: login.principal,
            expires_at: login.expires_at,
            kept: login.kept,
        });
        Ok(())
    }

    /// Load the root, fetching a newer committed one when needed.
    pub(crate) async fn open_root(&mut self) -> Result<()> {
        if let Some(security) = &self.security {
            crate::vault::backup::remember_permissions(self, security)?;
        }
        match self.load_root().await {
            // Approved, but no root is wrapped to this device yet.
            Err(Error::DeviceNotApproved) => {}
            // Offline after a fast unlock: the stored root still reads.
            Err(Error::Unavailable(_)) if self.root.is_some() && self.login.is_none() => {}
            result => result?,
        }
        Ok(())
    }

    fn fast_name(&self) -> Result<String> {
        Ok(format!("{}:fast-unlock", self.workspace.name()?))
    }

    /// Enable fast unlock on this device: a key in the operating system's
    /// credential store seals a copy of the local data key. With a
    /// [`PresenceKey`] the store keeps only what the hardware needs to
    /// recover the key with the person present, and the current login is
    /// kept too.
    ///
    /// # Errors
    /// Returns `Error::Locked` while locked and `Error::NotFound` without a
    /// credential store.
    pub fn enable_fast_unlock(&mut self) -> Result<Status> {
        match self.prepare_enable_fast_unlock()? {
            Some(prepared) => {
                let key = prepared.open();
                self.complete_enable_fast_unlock(prepared, key)
            }
            None => self.status(),
        }
    }

    /// Prepare re-enabling fast unlock. A bound workspace returns its hardware
    /// request, as does new enrollment on hardware that prompts at creation.
    ///
    /// # Errors
    /// As [`Self::enable_fast_unlock`].
    pub fn prepare_enable_fast_unlock(&mut self) -> Result<Option<DevicePresence>> {
        ensure(self.secure.is_some(), Error::NotFound)?;
        self.keys()?;
        if let Some(slot) = self.bound_slot()? {
            return Ok(Some(self.device_presence(LoginKey::Bound(slot))?));
        }
        let name = self.fast_name()?;
        let hardware = self.presence.clone().filter(|key| key.presence().is_some());
        let (stored, key) = match hardware {
            Some(hardware) if !hardware.creates_without_prompt() => {
                return self
                    .device_presence(LoginKey::NewFast(PendingSlot::new(hardware)))
                    .map(Some);
            }
            Some(hardware) => {
                let (handle, peer, secret) = hardware.create(false)?;
                let stored = FastKey::Present {
                    handle: handle.into(),
                    peer: peer.into(),
                };
                (stored, presence_key(&secret, &name))
            }
            None => {
                ensure(!self.require_fast_presence, Error::Forbidden)?;
                let key = Zeroizing::new(crate::crypto::random_key());
                (FastKey::Plain(ByteArray::new(*key)), key)
            }
        };
        self.store_fast_key(&name, &stored, &key)?;
        Ok(None)
    }

    fn store_fast_key(&mut self, name: &str, stored: &FastKey, key: &Key) -> Result<()> {
        let secure = self.secure.as_ref().ok_or(Error::NotFound)?;
        let old = secure
            .get(name)?
            .and_then(|bytes| decode::<FastKey>(&bytes, MAX_RECORD).ok());
        let new_handle = match stored {
            FastKey::Present { handle, .. } => Some(handle.as_slice()),
            FastKey::Plain(_) => None,
        };
        let presence = matches!(stored, FastKey::Present { .. });
        if let Err(error) = secure.set(name, &Zeroizing::new(canonical(stored))) {
            if let (Some(handle), Some(hw)) = (new_handle, &self.presence) {
                let _ = hw.discard_local_key(handle);
            }
            return Err(error);
        }
        let keys = self.keys.take().ok_or(Error::Locked)?;
        let enabled = self.workspace.enable_fast(&keys, key, now_ms(), presence);
        self.keys = Some(keys);
        if let Err(error) = enabled {
            self.lock();
            if self.workspace.meta.fast_unlock.is_none()
                && let (Some(handle), Some(hw)) = (new_handle, &self.presence)
            {
                let _ = hw.discard_local_key(handle);
            }
            return Err(error);
        }
        if let Some(FastKey::Present { handle, .. }) = old
            && Some(handle.as_slice()) != new_handle
            && let Some(hw) = &self.presence
        {
            let _ = hw.discard_local_key(&handle);
        }
        self.keep_login()
    }

    /// Re-enable fast unlock only after this session's hardware answer.
    ///
    /// # Errors
    /// As [`Self::enable_fast_unlock`], plus `Locked` for an obsolete answer.
    pub fn complete_enable_fast_unlock(
        &mut self,
        prepared: DevicePresence,
        device: Result<Zeroizing<Key>>,
    ) -> Result<Status> {
        ensure(
            self.session_generation == prepared.generation
                && self.account()?.id == prepared.account,
            Error::Locked,
        )?;
        self.keys()?;
        match prepared.key {
            LoginKey::Bound(slot) => {
                ensure(self.bound_slot()?.as_ref() == Some(&slot), Error::Locked)?;
                let device = device?;
                let keys = self.keys.take().ok_or(Error::Locked)?;
                let enabled = self
                    .workspace
                    .enable_fast_bound(&keys, &device, slot.id(), now_ms());
                self.keys = Some(keys);
                enabled.inspect_err(|_| self.lock())?;
                self.keep_login()?;
            }
            LoginKey::NewFast(mut pending) => {
                ensure(!self.workspace.bound()?, Error::Locked)?;
                let device = device?;
                let (slot, expected) = pending.take().ok_or(Error::IntegrityFailed)?;
                if *expected != *device {
                    if let Some(hw) = &self.presence {
                        let _ = hw.discard_local_key(&slot.handle);
                    }
                    return Err(Error::IntegrityFailed);
                }
                let name = self.fast_name()?;
                let stored = FastKey::Present {
                    handle: slot.handle,
                    peer: slot.peer,
                };
                self.store_fast_key(&name, &stored, &presence_key(&device, &name))?;
            }
            LoginKey::New(_) | LoginKey::Fast(_) => return Err(Error::IntegrityFailed),
        }
        self.status()
    }

    /// Disable fast unlock, delete its key and the kept login; a later login
    /// unlock leaves it off.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when storage fails.
    pub fn disable_fast_unlock(&mut self) -> Result<Status> {
        let old_fast = if let (Some(secure), Ok(name)) = (&self.secure, self.fast_name()) {
            let old = secure
                .get(&name)?
                .and_then(|bytes| decode::<FastKey>(&bytes, MAX_RECORD).ok());
            secure.delete(&name)?;
            old
        } else {
            None
        };
        self.workspace.disable_fast().inspect_err(|_| self.lock())?;
        if let Some(FastKey::Present { handle, .. }) = old_fast
            && let Some(hw) = &self.presence
        {
            let _ = hw.discard_local_key(&handle);
        }
        self.workspace.delete_private(KEPT_LOGIN)?;
        self.workspace.meta.fast_declined = true;
        self.workspace.save_meta()?;
        self.status()
    }

    pub(crate) fn pq_mirror_due(&self, digest: &Hash, now: u64) -> bool {
        self.pq_mirror_after
            .get(digest)
            .is_none_or(|after| *after <= now)
    }

    /// Queue a certified paired/successor device's KEM key for relay publication
    /// until acknowledged or superseded by a later commitment.
    pub(crate) fn queue_paired_pq_kem(
        &mut self,
        account: AccountId,
        device_id: Hash,
        suite: String,
        public_key: Vec<u8>,
    ) -> Hash {
        let digest = dmsg_protocol::pq_kem_key_digest(&suite, &public_key);
        if self.pq_mirror_after.get(&digest) == Some(&u64::MAX) {
            return digest;
        }
        let key = (account, digest);
        if !self.pending_pq_mirrors.contains_key(&key) && self.pending_pq_mirrors.len() >= 32 {
            self.pending_pq_mirrors.pop_first();
        }
        self.pending_pq_mirrors.insert(
            key,
            (
                device_id,
                crate::cloud::PqKeyUploadItem {
                    device_id: hex::encode(*device_id),
                    kind: "kem",
                    suite,
                    public_key: ByteBuf::from(public_key),
                },
            ),
        );
        digest
    }

    pub(crate) fn has_due_pending_pq_mirror(
        &self,
        account: &AccountId,
        security: &Security,
        now: u64,
    ) -> bool {
        self.pending_pq_mirrors
            .iter()
            .any(|((acc, digest), (dev_id, item))| {
                acc == account
                    && self.pq_mirror_due(digest, now)
                    && security.active(dev_id).is_ok()
                    && security
                        .pq_commitments
                        .get(dev_id)
                        .is_some_and(|c| c.kem_suite == item.suite && c.kem_digest == *digest)
            })
    }

    /// Own and pending paired KEM keys held in memory for `account`. Callers still
    /// verify every key against its IC-certified commitment before use.
    pub(crate) fn local_pq_kem_keys(&self, account: &AccountId) -> Vec<(Hash, Vec<u8>)> {
        let mut out = Vec::new();
        if self.account().is_ok_and(|a| a.id == *account)
            && let Some(key) = &self.workspace.meta.pq_hpke_pub
        {
            out.push((self.workspace.meta.device_id, key.to_vec()));
        }
        for ((acc, _), (dev_id, item)) in &self.pending_pq_mirrors {
            if acc == account && item.kind == "kem" {
                out.push((*dev_id, item.public_key.to_vec()));
            }
        }
        out
    }

    /// Lock: drop the login and every key. With background online the
    /// device signing key stays, so presigned and sealed versions still go
    /// out; nothing can be read or decided.
    pub fn lock(&mut self) {
        if !self.is_local() && !self.cloud.network_enabled() {
            self.cloud.network(true);
        }
        self.local_import = None;
        crate::vault::backup::clear(self);
        self.secret_abort(None, None);
        self.ssh_connections.clear();
        self.secret_mount_runtime.clear();
        for cancel in self.secret_scans.values() {
            cancel.store(true, std::sync::atomic::Ordering::Release);
        }
        self.secret_scans.clear();
        self.session_generation = self.session_generation.wrapping_add(1);
        self.library_lock();
        self.search_cache.clear();
        self.email_index.clear();
        self.enroll_homes.clear();
        // A pass still finishing in the old session cannot take new requests.
        self.mail = Arc::default();
        let signing = self.keys.as_ref().map(|k| k.signing.clone());
        if self.config.background_online && !self.is_local() {
            self.resident = signing.or(self.resident.take());
        } else {
            self.resident = None;
        }
        self.login = None;
        self.passkey = None;
        self.login_renewal_failure = None;
        self.keys = None;
        self.root = None;
        self.security = None;
        self.verified_account = None;
        self.published = None;
        self.located = None;
        self.admission_cache = None;
        self.payer = None;
        self.wallet_ic = None;
        self.chains = None;
        self.binding = None;
        self.bound_logins.clear();
        self.legacy_mark_turns.clear();
        self.trust_cache = None;
        self.authorized = None;
        self.hardware_seen = None;
    }

    /// Lock after inactivity. An already locked session keeps its generation,
    /// so work that runs while locked (the recovery watch, a resident key's
    /// reads) is not invalidated by every idle pass.
    pub fn lock_idle(&mut self) {
        if self.keys.is_some() || self.login.is_some() {
            self.lock();
        }
    }

    /// Drop everything, the resident key included, as the daemon exits.
    pub fn shutdown(&mut self) {
        self.lock();
        self.resident = None;
    }

    /// Sign out of this account, forgetting its saved login and fast-unlock
    /// key. Keep the workspace and the person's fast-unlock preference, so
    /// a new browser login can open the same data and enable fast unlock again.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when local storage cannot be updated.
    pub fn logout(&mut self) -> Result<Status> {
        if self.is_local() {
            return self.leave_local();
        }
        self.forget_passkey().inspect_err(|_| self.lock())?;
        let mut notifications = crate::notifications::settings(&self.workspace.store)?;
        if notifications.enabled {
            notifications.enabled = false;
            let revision = notifications.revision;
            crate::notifications::configure(&self.workspace.store, revision, notifications)?;
        }
        if self
            .workspace
            .store
            .meta::<serde_json::Value>("notification:receive")?
            .is_some()
        {
            self.workspace
                .store
                .set_meta("notification:revoke_pending", &true)?;
        }
        let old_fast = if let (Some(secure), Ok(name)) = (&self.secure, self.fast_name()) {
            let old = secure
                .get(&name)?
                .and_then(|bytes| decode::<FastKey>(&bytes, MAX_RECORD).ok());
            secure.delete(&name)?;
            old
        } else {
            None
        };
        self.workspace.disable_fast().inspect_err(|_| self.lock())?;
        if let Some(FastKey::Present { handle, .. }) = old_fast
            && let Some(hw) = &self.presence
        {
            let _ = hw.discard_local_key(&handle);
        }
        self.workspace.delete_private(KEPT_LOGIN)?;
        self.shutdown();
        match std::fs::remove_file(self.dir.join(CURRENT)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(storage(error));
            }
            _ => {}
        }
        self.workspace = idle(&self.config.environment)?;
        self.slot = Slot::Idle;
        self.blobs = None;
        self.status()
    }

    /// Remove only the selected account's device workspace and platform slots.
    pub fn remove_local_account(&mut self, expected: &str) -> Result<crate::Status> {
        self.keys()?;
        self.require_online()?;
        ensure(self.account()?.id.to_string() == expected, Error::Forbidden)?;
        let directory = self.dir.join("accounts").join(expected);
        self.reset()?;
        self.logout()?;
        std::fs::remove_dir_all(directory).map_err(crate::storage)?;
        self.status()
    }

    /// Erase the selected workspace and its fast-unlock key and start over
    /// as a new device in its place. Versions the relay has not accepted
    /// are lost; other accounts' workspaces stay.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when files cannot be removed.
    pub fn reset(&mut self) -> Result<Status> {
        self.require_online()?;
        // A moved workspace is set aside, never erased.
        ensure(
            self.hardware != Verdict::Moved && !matches!(self.slot, Slot::Moved(_)),
            Error::Forbidden,
        )?;
        self.drop_passkey().inspect_err(|_| self.lock())?;
        self.retire_notifications()?;
        if let (Some(secure), Ok(name)) = (self.secure.clone(), self.workspace.name()) {
            secure.delete(&self.hint_name()?)?;
            forget_hardware_slots(secure.as_ref(), self.presence.as_deref(), &name)?;
            // Resident Agent ID copies go with the workspace.
            for agent in self.agents()?.list {
                self.forget_resident(secure.as_ref(), &agent.agent_id)?;
            }
        }
        if let (Some(key), Some(hardware)) = (&self.workspace.meta.anchor, &self.anchor) {
            let _ = hardware.discard_local_key(&key.handle);
        }
        self.shutdown();
        let slot = std::mem::replace(&mut self.slot, Slot::Idle);
        // Close the database before removing its files.
        self.workspace = idle(&self.config.environment)?;
        if slot == Slot::Idle {
            return self.status();
        }
        let dir = self.slot_dir(&slot);
        for name in [
            WORKSPACE,
            "workspace.sqlite-wal",
            "workspace.sqlite-shm",
            crate::draft_checkpoint::FILE,
            crate::draft_checkpoint::TEMP,
            AGENT_RUNTIME,
            "agents.sqlite-wal",
            "agents.sqlite-shm",
        ] {
            match std::fs::remove_file(dir.join(name)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(storage(e)),
                _ => {}
            }
        }
        // The file library's chunks, opened copies and mount uploads go with
        // the workspace.
        for name in [
            BLOBS,
            crate::library::open::OPEN_DIR,
            crate::library::mount::MOUNT_DIR,
        ] {
            match std::fs::remove_dir_all(dir.join(name)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(storage(e)),
                _ => {}
            }
        }
        self.select(slot)?;
        self.status()
    }

    /// Erase the workspace of a device its account revoked.
    pub(crate) fn check_revoked(&mut self, security: &Security) -> Result<()> {
        let revoked = security
            .device(&self.workspace.meta.device_id)
            .is_some_and(|d| d.revoked_at.is_some());
        if revoked && !self.workspace.provisional() {
            if !matches!(self.slot, Slot::Moved(_)) {
                self.reset()?;
            }
            return Err(Error::DeviceNotApproved);
        }
        Ok(())
    }

    pub(crate) fn session(&self) -> Result<&Login> {
        self.require_online()?;
        self.login
            .as_ref()
            .filter(|l| l.expires_at > now_ms())
            .ok_or(Error::AuthRequired)
    }

    pub(crate) fn secure(&self) -> Option<Arc<dyn SecureStorage>> {
        self.secure.clone()
    }

    pub(crate) fn keys(&self) -> Result<&Keys> {
        self.keys.as_ref().ok_or(Error::Locked)
    }

    /// The device signing key: unlocked, or resident while locked.
    pub(crate) fn signing(&self) -> Result<&Key> {
        self.require_online()?;
        match (&self.keys, &self.resident) {
            (Some(keys), _) => Ok(&keys.signing),
            (None, Some(resident)) => Ok(resident),
            (None, None) => Err(Error::Locked),
        }
    }

    pub(crate) fn account(&self) -> Result<&AccountRef> {
        self.require_online()?;
        self.workspace
            .meta
            .account
            .as_ref()
            .ok_or(Error::RecoveryIncomplete)
    }

    /// This device's ID in the selected workspace.
    ///
    /// # Errors
    /// Returns `Error::Locked` without a selected workspace.
    pub fn device_id(&self) -> Result<Hash> {
        ensure(self.slot != Slot::Idle, Error::Locked)?;
        Ok(self.workspace.meta.device_id)
    }

    /// An agent for public queries: the login's, else an anonymous one.
    pub(crate) async fn reader(&mut self) -> Result<Ic> {
        if let Ok(login) = self.session() {
            return Ok(login.ic.clone());
        }
        self.anonymous().await
    }

    /// An anonymous agent, for canisters outside the login's delegation
    /// targets, such as commerce.
    pub(crate) async fn anonymous(&mut self) -> Result<Ic> {
        self.require_online()?;
        if self.anonymous.is_none() {
            self.anonymous = Some(Ic::anonymous(&self.config).await?);
        }
        self.anonymous.clone().ok_or(Error::AuthRequired)
    }

    /// Fresh certified security whose evidence the relay holds.
    ///
    /// # Errors
    /// Returns `Error::DeviceNotApproved` for a revoked device, whose
    /// workspace is then erased.
    pub(crate) async fn cloud_state(&mut self) -> Result<Security> {
        let (_, state) = self.hold().signed(Client::fresh).await?;
        Ok(state)
    }

    /// [`Self::fresh_state`], or `Error::PolicyStale` until a
    /// [`Self::warmup`] made it fresh.
    pub(crate) fn fresh(&mut self) -> Result<Security> {
        self.fresh_state().cloned().ok_or(Error::PolicyStale)
    }

    /// The certified security the relay holds, while it is fresh enough to
    /// sign requests with.
    pub(crate) fn fresh_state(&self) -> Option<&Security> {
        let account = self.account().ok()?;
        let state = self.security.as_ref()?;
        (self.published == Some(state.certified_at) && fresh(state, &account.id)).then_some(state)
    }

    /// What this client's requests wait on the network for, to run without
    /// holding the client: the certified security `warm` asks for, and the
    /// user homes. `None` when nothing is due.
    ///
    /// # Errors
    /// Returns `Error::RecoveryIncomplete` before the device has an account.
    pub fn warmup(&self, warm: Warm) -> Result<Option<Warmup>> {
        self.warmup_for(Some(warm), true)
    }

    /// [`Self::warmup`] of what `warm` asks for, if anything, and with
    /// `trust` of what checks other accounts' evidence: the user homes and
    /// a public agent.
    pub(crate) fn warmup_for(&self, warm: Option<Warm>, trust: bool) -> Result<Option<Warmup>> {
        let account = self.account()?.clone();
        let security = match warm {
            Some(Warm::Relay) if self.fresh_state().is_some() => None,
            warm => warm,
        };
        let homes = trust && self.homes.is_none();
        let reader = trust && self.session().is_err() && self.anonymous.is_none();
        if security.is_none() && !homes && !reader {
            return Ok(None);
        }
        let observed = if security.is_some() {
            self.seen(account.home, &account.id)?
        } else {
            crate::account::Seen::default()
        };
        Ok(Some(Warmup {
            home: account.home,
            device: self.workspace.meta.device_id,
            config: self.config.clone(),
            cloud: self.cloud.clone(),
            ic: match self.session() {
                Ok(login) => Some(login.ic.clone()),
                Err(_) => self.anonymous.clone(),
            },
            // State this device just read, such as on unlock, is handed over
            // as it is; the relay asks for newer when it has seen newer.
            state: match security {
                Some(Warm::Relay) => self
                    .security
                    .as_ref()
                    .filter(|s| fresh(s, &account.id) && s.check_version(observed).is_ok())
                    .cloned(),
                _ => None,
            },
            account: account.id,
            observed,
            security,
            homes,
            reader,
        }))
    }

    /// Keep what a [`Warmup`] brought back, unless the account changed while
    /// it ran; returns the security the relay now holds, or the home's
    /// answer when the relay was not involved.
    ///
    /// # Errors
    /// Returns `Error::DeviceNotApproved` for a revoked device, whose
    /// workspace is then erased, and the relay's refusal of the evidence.
    pub fn warmed(&mut self, warmed: Warmed) -> Result<Option<Security>> {
        ensure(
            self.account()?.id == warmed.account,
            Error::Unavailable("the account changed".into()),
        )?;
        if let Some(ic) = warmed.anonymous {
            self.anonymous.get_or_insert(ic);
        }
        if let Some(homes) = warmed.homes {
            self.homes = Some(homes);
        }
        if let Some(state) = &warmed.fetched {
            self.observe(&warmed.account, state)?;
        }
        let Some((state, handed)) = warmed.handed else {
            return Ok(warmed.fetched);
        };
        // The relay refuses a revoked device; the workspace is erased here.
        self.check_revoked(&state)?;
        handed?;
        self.published = Some(state.certified_at);
        Ok(Some(state))
    }

    /// A device-authenticated GET signed now, for the caller to send without
    /// the client; `Error::PolicyStale` until a [`Self::warmup`] made the
    /// relay's evidence fresh.
    pub(crate) fn signed_get(&self, path: &str) -> Result<Prepared> {
        let state = self.fresh_state().ok_or(Error::PolicyStale)?;
        self.cloud.prepare_get(&self.signer(state)?, path, now_ms())
    }

    /// A device-authenticated POST without a body, as [`Self::signed_get`].
    pub(crate) fn signed_post_empty(&self, path: &str) -> Result<Prepared> {
        let state = self.fresh_state().ok_or(Error::PolicyStale)?;
        self.cloud
            .prepare_empty_post(&self.signer(state)?, path, now_ms())
    }

    /// A device command signed now, as [`Self::signed_get`].
    pub(crate) fn signed_post<P: Serialize>(
        &self,
        path: &str,
        action: &str,
        payload: &P,
        request_id: &Hash,
    ) -> Result<Prepared> {
        self.signed_post_sealed(path, action, payload, request_id, None)
    }

    /// [`Self::signed_post`] with a sealed reply beside the command.
    pub(crate) fn signed_post_sealed<P: Serialize>(
        &self,
        path: &str,
        action: &str,
        payload: &P,
        request_id: &Hash,
        sealed: Option<&[u8]>,
    ) -> Result<Prepared> {
        let state = self.fresh_state().ok_or(Error::PolicyStale)?;
        self.cloud.prepare_post(
            &self.signer(state)?,
            path,
            action,
            payload,
            request_id,
            sealed,
            now_ms(),
        )
    }

    /// The upload of a chunk signed now, as [`Self::signed_get`].
    pub(crate) fn signed_put(&self, path: &str, bytes: &[u8]) -> Result<Prepared> {
        let state = self.fresh_state().ok_or(Error::PolicyStale)?;
        self.cloud
            .prepare_put(&self.signer(state)?, path, bytes, now_ms())
    }

    /// Prepare an inline account upload using local fresh security, attaching
    /// certified evidence only when the relay does not yet hold it.
    pub(crate) fn signed_inline_upload(
        &self,
        path: &str,
        plan: &crate::upload::UploadPlan,
        chunks: &[Vec<u8>],
        manifest: &[u8],
        request_id: &Hash,
    ) -> Result<(Prepared, Option<u64>)> {
        let account = self.account()?;
        let state = self
            .security
            .as_ref()
            .filter(|s| fresh(s, &account.id))
            .ok_or(Error::PolicyStale)?;
        let attach = self.published != Some(state.certified_at);
        let prepared = self.cloud.prepare_inline_upload(
            &self.signer(state)?,
            path,
            plan,
            chunks,
            manifest,
            attach.then_some(&state.evidence),
            request_id,
            now_ms(),
        )?;
        Ok((prepared, attach.then_some(state.certified_at)))
    }

    pub(crate) fn signer<'a>(&'a self, state: &'a Security) -> Result<Signer<'a>> {
        Ok(Signer {
            issuer: &state.snapshot.issuer,
            device_id: self.workspace.meta.device_id,
            security_epoch: state.snapshot.security_epoch,
            seed: self.signing()?,
            expires_at: state.expires_at(),
        })
    }

    /// The relay client, for the public reads that sign nothing, such as
    /// [`crate::principal::avatar`]: a caller can let go of the client while
    /// they wait on the network.
    pub fn relay(&self) -> Cloud {
        self.cloud.clone()
    }

    // Every relay request below signs with fresh evidence, so a long sequence
    // of them never outlives the 60-second certificate.

    /// A device-authenticated GET.
    pub(crate) async fn relay_get(&mut self, path: &str) -> Result<Json> {
        self.hold().get(path).await
    }

    /// A signed device command.
    pub(crate) async fn relay_post<P: Serialize + Sync>(
        &mut self,
        path: &str,
        action: &str,
        payload: &P,
        request_id: &Hash,
    ) -> Result<Json> {
        self.hold().post(path, action, payload, request_id).await
    }

    pub(crate) fn base(&self) -> Result<String> {
        Ok(format!("/v1/accounts/{}", self.account()?.id))
    }

    /// The deployment's user homes, checked against the configured pins.
    pub(crate) async fn homes(&mut self) -> Result<Vec<Principal>> {
        homes(&self.hold()).await
    }

    /// What other accounts' relay evidence is checked against.
    pub(crate) async fn trust(&mut self) -> Result<crate::evidence::Trust> {
        self.hold().trust().await
    }

    /// [`Self::trust`] once the user homes and a public agent are here;
    /// `None` before.
    pub(crate) fn trust_now(&mut self) -> Result<Option<crate::evidence::Trust>> {
        let account = self.account()?;
        let namespace = account
            .issuer
            .strip_suffix(&account.id.to_string())
            .ok_or(Error::IntegrityFailed)?
            .to_string();
        let reader = match self.session() {
            Ok(login) => Some(&login.ic),
            Err(_) => self.anonymous.as_ref(),
        };
        let (Some(homes), Some(reader)) = (&self.homes, reader) else {
            return Ok(None);
        };
        let root_key = reader.root_key();
        if let Some(cached) = &self.trust_cache
            && cached.homes == *homes
            && cached.namespace == namespace
            && cached.root_key == root_key
        {
            return Ok(Some(cached.clone()));
        }
        let trust = crate::evidence::Trust::new(homes.clone(), namespace, root_key);
        self.trust_cache = Some(trust.clone());
        Ok(Some(trust))
    }

    /// Another account's certified security from its user home, with the
    /// public queries; the relay is handed its evidence.
    ///
    /// # Errors
    /// Returns `Error::NotFound` when no user home knows the account.
    pub(crate) async fn peer_security(&mut self, account: &AccountId) -> Result<Security> {
        let mut peers = self.peers_security(std::slice::from_ref(account)).await?;
        peers.pop().map(|(_, s)| s).ok_or(Error::NotFound)
    }

    /// [`Self::peer_security`] of several accounts at once.
    pub(crate) async fn peers_security(
        &mut self,
        accounts: &[AccountId],
    ) -> Result<Vec<(AccountId, Security)>> {
        peers_security(&self.hold(), accounts).await
    }

    /// What reads `accounts` without the client, for a caller that lets go
    /// of it while the user homes answer; [`Self::peers_met`] keeps what it
    /// learned.
    pub fn peers_of(&self, accounts: &[AccountId]) -> Peers {
        Peers {
            accounts: accounts.to_vec(),
            config: self.config.clone(),
            ic: match self.session() {
                Ok(login) => Some(login.ic.clone()),
                Err(_) => self.anonymous.clone(),
            },
            anonymous: None,
            homes: self.homes.clone(),
            met: accounts
                .iter()
                .filter_map(|account| Some((*account, *self.peers.get(account)?)))
                .collect(),
        }
    }

    /// Keep what `peers` learned: the user homes, the anonymous agent made
    /// on the way and the home each account was met at.
    pub fn peers_met(&mut self, peers: Peers) {
        if let Some(ic) = peers.anonymous {
            self.anonymous.get_or_insert(ic);
        }
        if let Some(homes) = peers.homes {
            self.homes = Some(homes);
        }
        self.peers.extend(peers.met);
    }
}

/// Read peers' certified security without holding the client.
pub(crate) async fn read_peers_security<H: Hold>(
    h: &H,
    accounts: &[AccountId],
) -> Result<Vec<(AccountId, Security)>> {
    let mut peers = h.with(|c| Ok(c.peers_of(accounts))).await?;
    let found = peers.read().await;
    h.with(|c| {
        c.peers_met(peers);
        Ok(())
    })
    .await?;
    found
}

/// Read and publish peers' certified security without holding the client.
pub(crate) async fn peers_security<H: Hold>(
    h: &H,
    accounts: &[AccountId],
) -> Result<Vec<(AccountId, Security)>> {
    let found = read_peers_security(h, accounts).await?;
    let cloud = h.with(|c| Ok(c.relay())).await?;
    // One request per certificate, of at most 16 accounts' evidence.
    let mut grouped: BTreeMap<(&str, &str), Vec<EvidenceEntry>> = BTreeMap::new();
    for (_, security) in &found {
        let evidence = &security.evidence;
        grouped
            .entry((&evidence.canister, &evidence.certificate))
            .or_default()
            .extend(evidence.entries.iter().cloned());
    }
    let requests: Vec<Evidence> = grouped
        .into_iter()
        .flat_map(|((canister, certificate), entries)| {
            entries
                .chunks(16)
                .map(|chunk| Evidence {
                    schema: 1,
                    canister: canister.into(),
                    certificate: certificate.into(),
                    entries: chunk.to_vec(),
                })
                .collect::<Vec<_>>()
        })
        .collect();
    try_join_all(requests.iter().map(|e| cloud.publish_security(e))).await?;
    Ok(found)
}

/// Another account and the device map its home returned.
type Peer = (AccountId, BTreeMap<Hash, Device>);

/// The empty workspace of no selection.
pub(crate) fn idle(environment: &Environment) -> Result<Workspace> {
    Workspace::load(crate::store::Store::memory()?, environment, now_ms())
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
