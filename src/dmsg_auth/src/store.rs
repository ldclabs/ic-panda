//! Compact stable records and bounded transient interactive state.
use candid::Principal;
use cbor2::Cbor;
use dmsg_runtime::storage::Stored;
use dmsg_types::{Hash, auth::*};
use ic_stable_structures::{
    DefaultMemoryImpl, Memory as StableMemory, StableBTreeMap, StableCell,
    memory_manager::{MemoryId, MemoryManager, VirtualMemory},
};
use serde_bytes::ByteBuf;
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    hash::{BuildHasher, Hasher},
};

type Memory = VirtualMemory<DefaultMemoryImpl>;

const USED_CHALLENGES_MEMORY_ID: u8 = 5;
const MAX_PRUNE_USED_PER_WRITE: usize = 16;

fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Clone, Cbor)]
pub(crate) struct Config {
    #[cbor(key = 1)]
    pub schema: u8,
    #[cbor(key = 2)]
    pub governance: Principal,
    #[cbor(key = 3)]
    pub salt: Option<Hash>,
    #[cbor(key = 4)]
    pub nonce: u64,
    #[cbor(key = 5)]
    pub admission_key: Option<Hash>,
    #[cbor(key = 6)]
    pub limits: Limits,
    #[cbor(key = 7)]
    pub day: u64,
    #[cbor(key = 8)]
    pub registered: u32,
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation_ttl_ms: Option<u64>,
}

#[derive(Clone, PartialEq, Eq, Cbor)]
pub(crate) struct Limits {
    #[cbor(key = 1)]
    identities: u64,
    #[cbor(key = 2)]
    daily: u32,
    #[cbor(key = 3)]
    requests: u32,
    #[cbor(key = 4)]
    renewals: u32,
    #[cbor(key = 5)]
    challenges: u32,
}

impl From<AuthLimits> for Limits {
    fn from(l: AuthLimits) -> Self {
        Self {
            identities: l.max_identities,
            daily: l.daily_registrations,
            requests: l.requests_per_minute,
            renewals: l.renewals_per_minute,
            challenges: l.max_challenges,
        }
    }
}

impl From<Limits> for AuthLimits {
    fn from(l: Limits) -> Self {
        Self {
            max_identities: l.identities,
            daily_registrations: l.daily,
            requests_per_minute: l.requests,
            renewals_per_minute: l.renewals,
            max_challenges: l.challenges,
        }
    }
}

#[derive(Clone, Cbor)]
pub(crate) struct Identity {
    #[cbor(key = 1)]
    pub public: ByteBuf,
    #[cbor(key = 2)]
    pub sessions: Vec<Principal>,
    #[cbor(key = 3)]
    pub logout_nonce: u64,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "is_zero")]
    pub logout_at_ms: u64,
}

#[derive(Clone, Cbor)]
pub(crate) struct Session {
    #[cbor(key = 1)]
    pub identity: Hash,
    #[cbor(key = 2)]
    pub renewed_at: u64,
    #[cbor(key = 3)]
    pub expiration: u64,
    #[cbor(key = 4)]
    pub public: ByteBuf,
}

#[derive(Clone)]
pub(crate) struct Pending {
    pub public: ByteBuf,
    pub challenge: AuthChallenge,
    pub nonce: u64,
}

/// Transient per-session cooldown and latest witness metadata so `renew()` stays stable read-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LiveGrant {
    pub renewed_at: u64,
    pub expiration: u64,
    pub seed_hash: [u8; 32],
    pub msg_hash: [u8; 32],
    pub sig_expires_at_ms: u64,
}

/// Per-minute secret-keyed SHA-256 `BuildHasher` so `wasm32-unknown-unknown`
/// never relies on deterministic `RandomState` stack/heap addresses.
/// A 16-byte key plus a 29-byte self-authenticating `Principal` stays inside one
/// 64-byte SHA-256 compression block.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CallerHashBuilder(pub(crate) [u8; 16]);

pub(crate) struct CallerHasher(Sha256);

impl CallerHashBuilder {
    pub(crate) fn from_digest(digest: &[u8; 32]) -> Self {
        let mut key = [0u8; 16];
        key.copy_from_slice(&digest[..16]);
        Self(key)
    }
}

impl BuildHasher for CallerHashBuilder {
    type Hasher = CallerHasher;

    fn build_hasher(&self) -> Self::Hasher {
        let mut hasher = Sha256::new();
        hasher.update(self.0);
        CallerHasher(hasher)
    }
}

impl Hasher for CallerHasher {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        let digest = self.0.clone().finalize();
        u64::from_le_bytes(digest[..8].try_into().expect("sha256 length"))
    }
}

#[derive(Default)]
pub(crate) struct Transient {
    pub pending: BTreeMap<Principal, Pending>,
    pub expirations: BTreeSet<(u64, Principal)>,
    pub used_expirations: BTreeSet<(u64, [u8; 32])>,
    /// Next stable key to index after an upgrade, inclusive.
    pub used_scan_from: Option<[u8; 32]>,
    pub live_grants: BTreeMap<Principal, LiveGrant>,
    pub grant_expirations: BTreeSet<(u64, Principal)>,
    pub nonce: Option<u64>,
    pub challenge_key: Option<(Hash, Hash)>,
    pub minute: u64,
    pub requests: u32,
    pub preparations: u32,
    pub callers: HashMap<Principal, u8, CallerHashBuilder>,
    pub renew_minute: u64,
    pub renewals: u32,
    pub cleanup_timer: Option<(u64, ic_cdk_timers::TimerId)>,
}

thread_local! {
    static MEMORY: RefCell<MemoryManager<DefaultMemoryImpl>> = RefCell::new(MemoryManager::init(DefaultMemoryImpl::default()));
    static CONFIG: RefCell<StableCell<Stored<Option<Config>>, Memory>> = RefCell::new(StableCell::init(memory(0), Stored(None)));
    pub(crate) static IDENTITIES: RefCell<StableBTreeMap<[u8; 32], Stored<Identity>, Memory>> = RefCell::new(StableBTreeMap::init(memory(1)));
    pub(crate) static SESSIONS: RefCell<StableBTreeMap<Vec<u8>, Stored<Session>, Memory>> = RefCell::new(StableBTreeMap::init(memory(2)));
    // One registration per hardware caller keeps an admission ticket from
    // creating more identities by logging out and registering repeatedly.
    pub(crate) static REGISTRATIONS: RefCell<StableBTreeMap<Vec<u8>, [u8; 32], Memory>> = RefCell::new(StableBTreeMap::init(memory(3)));
    // A new memory ID preserves every existing record layout and identity seed.
    static ANDROID_SIGNERS: RefCell<StableCell<Stored<Vec<Hash>>, Memory>> = RefCell::new(StableCell::init(memory(4), Stored(vec![])));
    // Persistent 5-minute replay set for completed stateless v2 challenges, lazily allocated on first v2 completion.
    pub(crate) static USED_CHALLENGES: RefCell<StableBTreeMap<[u8; 32], u64, Memory>> = RefCell::new(StableBTreeMap::init(memory(USED_CHALLENGES_MEMORY_ID)));
    pub(crate) static TRANSIENT: RefCell<Transient> = RefCell::new(Transient::default());
}

fn memory(id: u8) -> Memory {
    MEMORY.with_borrow(|m| m.get(MemoryId::new(id)))
}

fn used_challenges_allocated() -> bool {
    memory(USED_CHALLENGES_MEMORY_ID).size() > 0
}

pub(crate) fn android_signers() -> Vec<Hash> {
    ANDROID_SIGNERS.with_borrow(|cell| cell.get().0.clone())
}

pub(crate) fn with_android_signers<R>(f: impl FnOnce(&[Hash]) -> R) -> R {
    ANDROID_SIGNERS.with_borrow(|cell| f(&cell.get().0))
}

pub(crate) fn save_android_signers(signers: Vec<Hash>) {
    ANDROID_SIGNERS.with_borrow_mut(|cell| cell.set(Stored(signers)));
}

pub(crate) fn with_config<R>(f: impl FnOnce(&Config) -> R) -> R {
    CONFIG.with_borrow(|c| f(c.get().0.as_ref().expect("initialized")))
}

pub(crate) fn config() -> Config {
    with_config(Clone::clone)
}

pub(crate) fn save_config(config: Config) {
    CONFIG.with_borrow_mut(|c| c.set(Stored(Some(config))));
}

pub(crate) fn identity(id: &Hash) -> Option<Identity> {
    IDENTITIES.with_borrow(|m| m.get(&**id).map(|v| v.0))
}

pub(crate) fn has_identity(id: &Hash) -> bool {
    IDENTITIES.with_borrow(|m| m.contains_key(&**id))
}

pub(crate) fn session(caller: Principal) -> Option<Session> {
    SESSIONS.with_borrow(|m| m.get(&caller.as_slice().to_vec()).map(|v| v.0))
}

pub(crate) fn has_session(caller: Principal) -> bool {
    SESSIONS.with_borrow(|m| m.contains_key(&caller.as_slice().to_vec()))
}

pub(crate) fn has_registration(caller: Principal) -> bool {
    REGISTRATIONS.with_borrow(|m| m.contains_key(&caller.as_slice().to_vec()))
}

pub(crate) fn remove_pending(caller: Principal) {
    TRANSIENT.with_borrow_mut(|t| {
        if let Some(p) = t.pending.remove(&caller) {
            t.expirations.remove(&(p.challenge.expires_at, caller));
        }
    });
}

pub(crate) fn live_grant(caller: Principal) -> Option<LiveGrant> {
    TRANSIENT.with_borrow(|t| t.live_grants.get(&caller).copied())
}

pub(crate) fn record_grant(caller: Principal, grant: LiveGrant, now_ms: u64) -> Option<LiveGrant> {
    TRANSIENT.with_borrow_mut(|t| {
        prune_grants_locked(t, now_ms, 8);
        let previous = t.live_grants.insert(caller, grant);
        if let Some(old) = previous {
            t.grant_expirations.remove(&(old.sig_expires_at_ms, caller));
        }
        t.grant_expirations
            .insert((grant.sig_expires_at_ms, caller));
        previous
    })
}

pub(crate) fn remove_grant(caller: Principal) -> Option<LiveGrant> {
    TRANSIENT.with_borrow_mut(|t| {
        let grant = t.live_grants.remove(&caller)?;
        t.grant_expirations
            .remove(&(grant.sig_expires_at_ms, caller));
        Some(grant)
    })
}

pub(crate) fn prune_grants(now_ms: u64, max_steps: usize) -> usize {
    TRANSIENT.with_borrow_mut(|t| prune_grants_locked(t, now_ms, max_steps))
}

fn prune_grants_locked(t: &mut Transient, now_ms: u64, max_steps: usize) -> usize {
    let mut removed = 0;
    for _ in 0..max_steps {
        let Some(&(expires, who)) = t.grant_expirations.first() else {
            break;
        };
        if expires > now_ms {
            break;
        }
        t.grant_expirations.remove(&(expires, who));
        if t.live_grants
            .get(&who)
            .is_some_and(|g| g.sig_expires_at_ms == expires)
        {
            t.live_grants.remove(&who);
            removed += 1;
        }
    }
    removed
}

pub(crate) fn has_used_challenge(challenge: &Hash) -> bool {
    used_challenges_allocated() && USED_CHALLENGES.with_borrow(|m| m.contains_key(&**challenge))
}

pub(crate) fn used_challenges_len() -> u64 {
    if used_challenges_allocated() {
        USED_CHALLENGES.with_borrow(|m| m.len())
    } else {
        0
    }
}

pub(crate) fn record_used_challenge(challenge: Hash, expires_at: u64, now_ms: u64) {
    prune_used_challenges(now_ms, MAX_PRUNE_USED_PER_WRITE);
    USED_CHALLENGES.with_borrow_mut(|m| {
        m.insert(*challenge, expires_at);
    });
    TRANSIENT.with_borrow_mut(|t| {
        t.used_expirations.insert((expires_at, *challenge));
    });
}

pub(crate) fn prune_used_challenges(now_ms: u64, max_steps: usize) -> usize {
    if !used_challenges_allocated() {
        return 0;
    }
    let mut expired = Vec::new();
    TRANSIENT.with_borrow_mut(|t| {
        for _ in 0..max_steps {
            let Some(&(expires, key)) = t.used_expirations.first() else {
                break;
            };
            if expires > now_ms {
                break;
            }
            t.used_expirations.remove(&(expires, key));
            expired.push(key);
        }
    });
    let mut removed = 0;
    if !expired.is_empty() {
        USED_CHALLENGES.with_borrow_mut(|m| {
            for key in expired {
                if m.remove(&key).is_some() {
                    removed += 1;
                }
            }
        });
    }
    removed
}

pub(crate) fn start_used_challenge_restore() {
    if used_challenges_len() > 0 {
        TRANSIENT.with_borrow_mut(|t| t.used_scan_from = Some([0; 32]));
    }
}

/// Replay checks always read the stable map. Only its cleanup index needs rebuilding.
pub(crate) fn restore_used_challenges(max_steps: usize) {
    TRANSIENT.with_borrow_mut(|t| {
        let Some(start) = t.used_scan_from else {
            return;
        };
        USED_CHALLENGES.with_borrow(|m| {
            let mut entries = m.range(start..);
            for entry in entries.by_ref().take(max_steps) {
                t.used_expirations.insert((entry.value(), *entry.key()));
            }
            t.used_scan_from = entries.next().map(|entry| *entry.key());
        });
    });
}

/// Ensure transient nonce is initialized from persisted `Config.nonce` and return current value.
pub(crate) fn current_nonce() -> u64 {
    TRANSIENT.with_borrow_mut(|t| *t.nonce.get_or_insert_with(|| with_config(|c| c.nonce)))
}

/// Increment transient nonce strictly in heap memory (zero stable writes on `prepare_challenge`).
pub(crate) fn next_nonce() -> Option<u64> {
    TRANSIENT.with_borrow_mut(|t| {
        let slot = t.nonce.get_or_insert_with(|| with_config(|c| c.nonce));
        let next = slot.checked_add(1)?;
        *slot = next;
        Some(next)
    })
}

/// Flush the heap nonce high-water mark to stable `Config` when it has advanced.
pub(crate) fn persist_nonce() {
    let heap_nonce = TRANSIENT.with_borrow(|t| t.nonce);
    if let Some(nonce) = heap_nonce {
        let mut cfg = config();
        if nonce > cfg.nonce {
            cfg.nonce = nonce;
            save_config(cfg);
        }
    }
}

#[cfg(test)]
pub(crate) fn clear_used_challenges_for_test() {
    if used_challenges_allocated() {
        USED_CHALLENGES.with_borrow_mut(|m| m.clear_new());
    }
}
