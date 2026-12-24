//! One device's workspace: its keys, its local data key (LDK) and the unlock
//! chain of the account root contract (`docs/protocol/account_root_zh.md`,
//! "本机解锁").
//!
//! A new workspace generates the device's signing and HPKE seeds and a random
//! LDK, all sealed under the LDK, and wraps the LDK under a provisional key
//! kept in plain text: the device can sign its own account or pairing request,
//! nothing more. Once the device belongs to an account the LDK is rewrapped
//! under `LUK = HKDF(unlock_secret, ["dmsg/local-unlock/2", name])` with
//! `name = "dmsg:" + environment + ":" + account + ":" + device`, and the
//! provisional key is deleted. Every later unlock needs the user home's
//! login-gated `unlock_secret`.
//!
//! Fast unlock seals a second copy of the LDK under a key the operating
//! system keeps, or that hardware recovers only with the person present
//! (encryption design §5.2; plan D-6). Only the plain credential-store key
//! is refused thirty days after the last unlock through a login; hardware
//! presence has no such deadline.
//!
//! A device-bound workspace keeps the same LDK but no copy under the LUK
//! alone: a hardware secret `S` from a credential-store slot of its own
//! joins the LUK for the login unlock (`ldk-bound`) and alone opens fast
//! unlock (`ldk-fast`), so every unlock needs this device's hardware. It
//! protects only copies of the workspace made afterwards.

use crate::codec::{MAX_RECORD, canonical, decode_local};
use crate::config::environment_name;
use crate::crypto::{
    Key, aes_cipher, hpke_public, open, open_bounded_with_cipher, open_with_cipher, random_key,
    seal, seal_with_cipher, signing_public,
};
use crate::pqc::{MLDSA65_PUBLIC_LEN, XWING_PUBLIC_LEN, mldsa65_public, xwing_public};
use crate::store::Store;
use aes_gcm::Aes256Gcm;
use candid::Principal;
use dmsg_types::{
    AccountId, Environment, Error, Hash, Result, ensure,
    user::{Capability, ControllerRole, DeviceInput},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_bytes::{ByteArray, ByteBuf};
use std::path::Path;
use zeroize::{Zeroize, Zeroizing};

pub(crate) const META: &str = "workspace";
const PROVISIONAL: &str = "provisional";
const LDK: &str = "ldk";
const FAST_LDK: &str = "ldk-fast";
const BOUND_LDK: &str = "ldk-bound";
/// The format of the device-bound wrapping.
const BOUND_FORMAT: u16 = 1;
const DEVICE: &str = "device";
const DEVICE_PQ: &str = "device-pq";
/// Largest value [`Workspace::private`] decodes.
pub(crate) const MAX_PRIVATE: usize = 2 * 1024 * 1024;

/// Plaintext facts about the workspace; nothing here is secret.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Meta {
    /// Lowercase environment name.
    pub environment: String,
    /// This device's ID.
    pub device_id: Hash,
    /// This device's Ed25519 public key.
    pub signing_pub: Hash,
    /// This device's X25519 public key.
    pub hpke_pub: Hash,
    /// Creation time in Unix milliseconds.
    pub created_at: u64,
    /// The account once the device belongs to it.
    pub account: Option<AccountRef>,
    /// Present only in a standalone workspace, never in a provisional or cloud workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<crate::local::Protection>,
    /// The latest unlock through a login, in Unix milliseconds.
    pub login_unlocked_at: Option<u64>,
    /// When fast unlock was enabled, if it is.
    pub fast_unlock: Option<u64>,
    /// Fast unlock asks for the person: hardware keeps its key.
    #[serde(default)]
    pub fast_presence: bool,
    /// The person turned fast unlock off; a login unlock leaves it off.
    #[serde(default)]
    pub fast_declined: bool,
    /// The person explicitly unbound this workspace; do not bind it again
    /// automatically on the next login.
    #[serde(default)]
    pub bound_declined: bool,
    /// The hardware anchor, once this hardware made one.
    #[serde(default)]
    pub anchor: Option<Anchor>,
    /// A weak fallback for Macs without Secure Enclave, bound to this device.
    #[serde(default)]
    pub platform: Option<Hash>,
    /// This device's 1,216-byte X-Wing public key, once generated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_hpke_pub: Option<ByteBuf>,
    /// This device's 1,952-byte ML-DSA-65 public signing key, once generated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_signing_pub: Option<ByteBuf>,
    /// Identifier of the active device-bound hardware slot committed in SQLite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_slot: Option<Hash>,
}

/// A key the hardware running the workspace made for it
/// ([`crate::secure::HardwareAnchor`]); it is kept in plain text because the
/// check runs before any unlock. It guards against copies a migration or
/// restore makes, not against a local user who rewrites this file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Anchor {
    /// The key's opaque handle.
    pub handle: ByteBuf,
    /// The key's SEC1 public key.
    pub public: ByteBuf,
    /// When it was made, in Unix milliseconds.
    pub created_at: u64,
    /// Made after the workspace already held hardware keys, which may come
    /// from other hardware; the first of them that opens settles it.
    #[serde(default)]
    pub late: bool,
    /// One of those keys failed on this hardware: the workspace came from
    /// other hardware.
    #[serde(default)]
    pub foreign: bool,
}

/// The account a workspace belongs to.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AccountRef {
    /// Account ID.
    pub id: AccountId,
    /// The account's user home.
    pub home: Principal,
    /// The account's issuer URI.
    pub issuer: String,
}

/// Unlocked key material; dropping it zeroes every key.
pub struct Keys {
    pub(crate) ldk: Zeroizing<Key>,
    pub(crate) ldk_cipher: Aes256Gcm,
    /// Device Ed25519 seed.
    pub signing: Zeroizing<Key>,
    /// Device HPKE seed.
    pub hpke: Zeroizing<Key>,
    /// Independent 32-byte raw X-Wing seed, lazily initialized for pre-PQ workspaces.
    pub pq_hpke: Option<Zeroizing<Key>>,
    /// Independent 32-byte FIPS 204 ML-DSA-65 signing seed, lazily initialized for pre-Phase 3 workspaces.
    pub pq_signing: Option<Zeroizing<Key>>,
}

impl Keys {
    /// A purpose-scoped local key; retaining it cannot open other LDK records.
    pub(crate) fn derive<C: Serialize>(&self, context: &C) -> Zeroizing<Key> {
        crate::crypto::derive(self.ldk.as_slice(), context)
    }
}

#[derive(Serialize, Deserialize)]
struct DeviceSecrets {
    signing: ByteArray<32>,
    hpke: ByteArray<32>,
}

impl Drop for DeviceSecrets {
    fn drop(&mut self) {
        self.signing.as_mut_slice().zeroize();
        self.hpke.as_mut_slice().zeroize();
    }
}

#[derive(Serialize, Deserialize)]
struct DevicePqSecrets {
    pq_hpke: ByteArray<32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pq_signing: Option<ByteArray<32>>,
}

impl Drop for DevicePqSecrets {
    fn drop(&mut self) {
        self.pq_hpke.as_mut_slice().zeroize();
        if let Some(sig) = &mut self.pq_signing {
            sig.as_mut_slice().zeroize();
        }
    }
}

/// A workspace database and its metadata.
pub struct Workspace {
    /// The database.
    pub store: Store,
    /// Plaintext metadata.
    pub meta: Meta,
}

/// Named records, and the name to continue after.
type Page<T> = (Vec<(String, T)>, Option<String>);

impl Workspace {
    /// Open the workspace at `path`, creating a new device if it is empty.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` on storage failures and
    /// `Error::IntegrityFailed` when the file belongs to another environment.
    pub fn open(path: &Path, environment: &Environment, now: u64) -> Result<Self> {
        Self::load(Store::open(path)?, environment, now)
    }

    /// [`Self::open`] on an existing store.
    ///
    /// # Errors
    /// As [`Self::open`].
    pub fn load(store: Store, environment: &Environment, now: u64) -> Result<Self> {
        let name = environment_name(environment);
        if let Some(meta) = store.meta::<Meta>(META)? {
            ensure(meta.environment == name, Error::IntegrityFailed)?;
            // Also clean up older releases and a commit interrupted before
            // its old key wrappings could be removed from the WAL.
            store.checkpoint()?;
            return Ok(Self { store, meta });
        }
        let (workspace, keys) = Self::fresh(
            store,
            environment,
            now,
            Hash::new(crate::crypto::random_id()),
            None,
        );
        let provisional = Zeroizing::new(random_key());
        workspace.store.atomic(|store| {
            store.set_meta(PROVISIONAL, &ByteArray::new(*provisional))?;
            store.set_sealed(
                LDK,
                &seal(
                    &provisional,
                    keys.ldk.as_slice(),
                    &workspace.provisional_context(),
                ),
            )?;
            workspace.seal_device(&keys)?;
            store.set_meta(META, &workspace.meta)
        })?;
        Ok(workspace)
    }

    pub(crate) fn fresh(
        store: Store,
        environment: &Environment,
        now: u64,
        device_id: Hash,
        local: Option<crate::local::Protection>,
    ) -> (Self, Keys) {
        let ldk = Zeroizing::new(random_key());
        let signing = Zeroizing::new(random_key());
        let hpke = Zeroizing::new(random_key());
        let pq_hpke = Zeroizing::new(random_key());
        let pq_pub = xwing_public(&pq_hpke);
        let pq_signing = Zeroizing::new(random_key());
        let pq_sig_pub = mldsa65_public(&pq_signing);
        let meta = Meta {
            environment: environment_name(environment).into(),
            device_id,
            signing_pub: Hash::new(signing_public(&signing)),
            hpke_pub: Hash::new(hpke_public(&hpke)),
            created_at: now,
            account: None,
            local,
            login_unlocked_at: None,
            fast_unlock: None,
            fast_presence: false,
            fast_declined: false,
            bound_declined: false,
            anchor: None,
            platform: None,
            pq_hpke_pub: Some(ByteBuf::from(pq_pub.to_vec())),
            pq_signing_pub: Some(ByteBuf::from(pq_sig_pub.to_vec())),
            bound_slot: None,
        };
        let workspace = Self { store, meta };
        let ldk_cipher = aes_cipher(&ldk);
        let keys = Keys {
            ldk,
            ldk_cipher,
            signing,
            hpke,
            pq_hpke: Some(pq_hpke),
            pq_signing: Some(pq_signing),
        };
        (workspace, keys)
    }

    fn provisional_context(&self) -> (&'static str, String) {
        (
            "dmsg/local-key/2",
            format!("provisional:{}", hex::encode(*self.meta.device_id)),
        )
    }

    pub(crate) fn seal_device(&self, keys: &Keys) -> Result<()> {
        let secrets = DeviceSecrets {
            signing: ByteArray::new(*keys.signing),
            hpke: ByteArray::new(*keys.hpke),
        };
        let bytes = Zeroizing::new(canonical(&secrets));
        self.put_sealed(keys, DEVICE, &bytes)?;
        if let Some(pq_seed) = &keys.pq_hpke {
            let pq_secrets = DevicePqSecrets {
                pq_hpke: ByteArray::new(**pq_seed),
                pq_signing: keys.pq_signing.as_ref().map(|s| ByteArray::new(**s)),
            };
            let pq_bytes = Zeroizing::new(canonical(&pq_secrets));
            self.put_sealed(keys, DEVICE_PQ, &pq_bytes)?;
        }
        Ok(())
    }

    /// Ensure this workspace holds an independent 32-byte X-Wing seed sealed
    /// under `LDK`, initializing one lazily for workspaces created before PQ.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` on storage failures.
    pub fn ensure_pq_key(&mut self, keys: &mut Keys) -> Result<[u8; XWING_PUBLIC_LEN]> {
        if let Some(seed) = &keys.pq_hpke {
            let public = xwing_public(seed);
            if self.meta.pq_hpke_pub.as_ref().map(|b| b.as_slice()) != Some(public.as_slice()) {
                let mut meta = self.meta.clone();
                meta.pq_hpke_pub = Some(ByteBuf::from(public.to_vec()));
                self.store.set_meta(META, &meta)?;
                self.meta = meta;
            }
            return Ok(public);
        }
        let seed = Zeroizing::new(random_key());
        let public = xwing_public(&seed);
        let pq_secrets = DevicePqSecrets {
            pq_hpke: ByteArray::new(*seed),
            pq_signing: keys.pq_signing.as_ref().map(|s| ByteArray::new(**s)),
        };
        let pq_bytes = Zeroizing::new(canonical(&pq_secrets));
        let wrapped = self.seal_record(keys, DEVICE_PQ, &pq_bytes);
        let mut meta = self.meta.clone();
        meta.pq_hpke_pub = Some(ByteBuf::from(public.to_vec()));
        self.store.atomic(|store| {
            store.set_sealed(DEVICE_PQ, &wrapped)?;
            store.set_meta(META, &meta)
        })?;
        self.meta = meta;
        keys.pq_hpke = Some(seed);
        Ok(public)
    }

    /// Ensure this workspace holds an independent 32-byte ML-DSA-65 signing
    /// seed sealed under `LDK`, initializing one lazily for pre-Phase 3 workspaces.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` on storage failures.
    pub fn ensure_pq_signing_key(&mut self, keys: &mut Keys) -> Result<[u8; MLDSA65_PUBLIC_LEN]> {
        let _ = self.ensure_pq_key(keys)?;
        if let Some(seed) = &keys.pq_signing {
            let public = mldsa65_public(seed);
            if self.meta.pq_signing_pub.as_ref().map(|b| b.as_slice()) != Some(public.as_slice()) {
                let mut meta = self.meta.clone();
                meta.pq_signing_pub = Some(ByteBuf::from(public.to_vec()));
                self.store.set_meta(META, &meta)?;
                self.meta = meta;
            }
            return Ok(public);
        }
        let pq_hpke_seed = keys.pq_hpke.as_ref().ok_or(Error::IntegrityFailed)?;
        let seed = Zeroizing::new(random_key());
        let public = mldsa65_public(&seed);
        let pq_secrets = DevicePqSecrets {
            pq_hpke: ByteArray::new(**pq_hpke_seed),
            pq_signing: Some(ByteArray::new(*seed)),
        };
        let pq_bytes = Zeroizing::new(canonical(&pq_secrets));
        let wrapped = self.seal_record(keys, DEVICE_PQ, &pq_bytes);
        let mut meta = self.meta.clone();
        meta.pq_signing_pub = Some(ByteBuf::from(public.to_vec()));
        self.store.atomic(|store| {
            store.set_sealed(DEVICE_PQ, &wrapped)?;
            store.set_meta(META, &meta)
        })?;
        self.meta = meta;
        keys.pq_signing = Some(seed);
        Ok(public)
    }

    /// `dmsg:<environment>:<account>:<device>`, the name the LUK binds.
    ///
    /// # Errors
    /// Returns `Error::RecoveryIncomplete` before the device has an account.
    pub fn name(&self) -> Result<String> {
        name_of(&self.meta)
    }

    /// Whether the workspace still waits for its account.
    pub fn provisional(&self) -> bool {
        self.meta.account.is_none() && self.meta.local.is_none()
    }

    /// Unlock a workspace that has no account yet.
    ///
    /// # Errors
    /// Returns `Error::Forbidden` once the workspace belongs to an account.
    pub fn unlock_provisional(&self) -> Result<Keys> {
        ensure(self.provisional(), Error::Forbidden)?;
        let key: ByteArray<32> = self
            .store
            .meta(PROVISIONAL)?
            .ok_or(Error::IntegrityFailed)?;
        self.open_keys(&Zeroizing::new(*key), LDK, &self.provisional_context())
    }

    /// Unlock with the user home's unlock secret for this device.
    ///
    /// # Errors
    /// A wrong secret returns `Error::IntegrityFailed`.
    pub fn unlock(&self, secret: &Key) -> Result<Keys> {
        let name = self.name()?;
        let luk = crate::crypto::unlock_key(secret, &name);
        self.open_keys(&luk, LDK, &("dmsg/local-key/2", name.as_str()))
    }

    fn fast_context(&self) -> Result<(&'static str, String)> {
        Ok(("dmsg/local-key/2", format!("fast:{}", self.name()?)))
    }

    /// Seal a second copy of the LDK under `key`, which the caller keeps in
    /// the operating system's credential store; `presence` when hardware
    /// recovers it only with the person present.
    ///
    /// # Errors
    /// Returns `Error::RecoveryIncomplete` before the device has an account.
    pub fn enable_fast(&mut self, keys: &Keys, key: &Key, now: u64, presence: bool) -> Result<()> {
        let wrapped = seal(key, keys.ldk.as_slice(), &self.fast_context()?);
        let mut meta = self.meta.clone();
        meta.fast_unlock = Some(now);
        meta.fast_presence = presence;
        meta.fast_declined = false;
        self.commit_key_change(meta, |store| store.set_sealed(FAST_LDK, &wrapped))
    }

    /// Unlock with the fast-unlock key.
    ///
    /// # Errors
    /// Returns `Error::NotFound` when fast unlock is off and
    /// `Error::IntegrityFailed` for another key.
    pub fn unlock_fast(&self, key: &Key) -> Result<Keys> {
        ensure(self.meta.fast_unlock.is_some(), Error::NotFound)?;
        self.open_keys(key, FAST_LDK, &self.fast_context()?)
    }

    /// Whether the LDK is bound to this device's hardware.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when storage fails.
    pub fn bound(&self) -> Result<bool> {
        Ok(self.store.sealed(BOUND_LDK)?.is_some())
    }

    /// Whether an unlock opens a hardware key of the workspace: the
    /// device-bound slot or a fast-unlock key that asks for the person.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when storage fails.
    pub(crate) fn holds_hardware(store: &Store, meta: &Meta) -> Result<bool> {
        Ok(meta.fast_unlock.is_some() && meta.fast_presence
            || store.sealed(BOUND_LDK)?.is_some()
            || store.sealed("approval-keys")?.is_some()
            || store.sealed("wallet-cosigners")?.is_some())
    }

    /// What the device-bound keys and wrappings commit to: the format, the
    /// environment, the account, this device and the hardware slot.
    fn bound_context(&self, slot: Hash) -> Result<(u16, String, String, String, Hash)> {
        let account = self
            .meta
            .account
            .as_ref()
            .ok_or(Error::RecoveryIncomplete)?;
        Ok((
            BOUND_FORMAT,
            self.meta.environment.clone(),
            account.id.to_string(),
            hex::encode(*self.meta.device_id),
            slot,
        ))
    }

    /// The login wrapping key of a device-bound workspace, from the user
    /// home's unlock secret and the hardware secret.
    fn bound_login_key(&self, secret: &Key, device: &Key, slot: Hash) -> Result<Zeroizing<Key>> {
        let luk = crate::crypto::unlock_key(secret, &self.name()?);
        let joined = Zeroizing::new([luk.as_slice(), device.as_slice()].concat());
        Ok(crate::crypto::derive(
            &joined,
            &("dmsg/local-login-bound/v1", self.bound_context(slot)?),
        ))
    }

    /// The fast-unlock wrapping key of a device-bound workspace.
    fn bound_fast_key(&self, device: &Key, slot: Hash) -> Result<Zeroizing<Key>> {
        Ok(crate::crypto::derive(
            device,
            &("dmsg/local-fast-bound/v1", self.bound_context(slot)?),
        ))
    }

    /// Bind the LDK to the hardware secret `device` of `slot`: in one
    /// transaction seal it under the login and fast-unlock keys that need
    /// `device`, and delete the copy under the LUK alone. The LDK and every
    /// record it seals stay as they are.
    ///
    /// # Errors
    /// Returns `Error::Forbidden` for a workspace already bound.
    pub fn bind_device(
        &mut self,
        keys: &Keys,
        secret: &Key,
        device: &Key,
        slot: Hash,
        now: u64,
    ) -> Result<()> {
        ensure(!self.bound()?, Error::Forbidden)?;
        let context = self.bound_context(slot)?;
        let login = seal(
            &*self.bound_login_key(secret, device, slot)?,
            keys.ldk.as_slice(),
            &("login", &context),
        );
        let fast = seal(
            &*self.bound_fast_key(device, slot)?,
            keys.ldk.as_slice(),
            &("fast", &context),
        );
        let mut meta = self.meta.clone();
        meta.fast_unlock = (!meta.fast_declined).then_some(now);
        meta.fast_presence = meta.fast_unlock.is_some();
        meta.bound_declined = false;
        meta.bound_slot = Some(slot);
        let fast_enabled = meta.fast_unlock.is_some();
        self.commit_key_change(meta, |store| {
            store.set_sealed(BOUND_LDK, &login)?;
            if fast_enabled {
                store.set_sealed(FAST_LDK, &fast)?;
            } else {
                store.delete_sealed(FAST_LDK)?;
            }
            store.delete_sealed(LDK)
        })
    }

    /// Atomically replace the active device-bound wrapping with a newly
    /// verified hardware slot (for example, migrating `rsa-oaep-v1` to
    /// `aes-gcm-256-v1` or `se-p256-v1` to `se-hybrid-v1`). Commits both
    /// SQLite records and metadata, then runs `wal_checkpoint(TRUNCATE)`.
    ///
    /// # Errors
    /// Returns `Error::NotFound` for a workspace that is not bound.
    pub fn rebind_device(
        &mut self,
        keys: &Keys,
        secret: &Key,
        device: &Key,
        slot: Hash,
        now: u64,
    ) -> Result<()> {
        ensure(self.bound()?, Error::NotFound)?;
        let context = self.bound_context(slot)?;
        let login = seal(
            &*self.bound_login_key(secret, device, slot)?,
            keys.ldk.as_slice(),
            &("login", &context),
        );
        let fast = seal(
            &*self.bound_fast_key(device, slot)?,
            keys.ldk.as_slice(),
            &("fast", &context),
        );
        let mut meta = self.meta.clone();
        let fast_enabled = meta.fast_unlock.is_some();
        if fast_enabled {
            meta.fast_unlock = Some(now);
            meta.fast_presence = true;
        }
        meta.bound_slot = Some(slot);
        self.commit_key_change(meta, |store| {
            store.set_sealed(BOUND_LDK, &login)?;
            if fast_enabled {
                store.set_sealed(FAST_LDK, &fast)?;
            } else {
                store.delete_sealed(FAST_LDK)?;
            }
            Ok(())
        })
    }

    /// Unlock a device-bound workspace through a login: the unlock secret
    /// and the hardware secret of `slot`.
    ///
    /// # Errors
    /// Returns `Error::IntegrityFailed` for either secret wrong.
    pub fn unlock_bound(&self, secret: &Key, device: &Key, slot: Hash) -> Result<Keys> {
        let context = self.bound_context(slot)?;
        self.open_keys(
            &*self.bound_login_key(secret, device, slot)?,
            BOUND_LDK,
            &("login", &context),
        )
    }

    /// Fast-unlock a device-bound workspace with the hardware secret alone.
    ///
    /// # Errors
    /// Returns `Error::NotFound` when fast unlock is off and
    /// `Error::IntegrityFailed` for another secret.
    pub fn unlock_fast_bound(&self, device: &Key, slot: Hash) -> Result<Keys> {
        ensure(self.meta.fast_unlock.is_some(), Error::NotFound)?;
        let context = self.bound_context(slot)?;
        self.open_keys(
            &*self.bound_fast_key(device, slot)?,
            FAST_LDK,
            &("fast", &context),
        )
    }

    /// Turn fast unlock of a device-bound workspace on.
    ///
    /// # Errors
    /// Returns `Error::RecoveryIncomplete` before the device has an account.
    pub fn enable_fast_bound(
        &mut self,
        keys: &Keys,
        device: &Key,
        slot: Hash,
        now: u64,
    ) -> Result<()> {
        let context = self.bound_context(slot)?;
        let fast = seal(
            &*self.bound_fast_key(device, slot)?,
            keys.ldk.as_slice(),
            &("fast", &context),
        );
        let mut meta = self.meta.clone();
        meta.fast_unlock = Some(now);
        meta.fast_presence = true;
        meta.fast_declined = false;
        self.commit_key_change(meta, |store| store.set_sealed(FAST_LDK, &fast))
    }

    /// Undo [`Self::bind_device`]: seal the LDK under the LUK again and
    /// delete the device-bound copies, fast unlock's included.
    ///
    /// # Errors
    /// Returns `Error::NotFound` for a workspace that is not bound.
    pub fn unbind_device(&mut self, keys: &Keys, secret: &Key) -> Result<()> {
        ensure(self.bound()?, Error::NotFound)?;
        let name = self.name()?;
        let luk = crate::crypto::unlock_key(secret, &name);
        let wrapped = seal(
            &luk,
            keys.ldk.as_slice(),
            &("dmsg/local-key/2", name.as_str()),
        );
        let mut meta = self.meta.clone();
        meta.fast_unlock = None;
        meta.fast_presence = false;
        meta.bound_declined = true;
        meta.bound_slot = None;
        self.commit_key_change(meta, |store| {
            store.set_sealed(LDK, &wrapped)?;
            store.delete_sealed(BOUND_LDK)?;
            store.delete_sealed(FAST_LDK)
        })
    }

    /// Delete the fast-unlock copy of the LDK.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when storage fails.
    pub fn disable_fast(&mut self) -> Result<()> {
        let mut meta = self.meta.clone();
        meta.fast_unlock = None;
        meta.fast_presence = false;
        self.commit_key_change(meta, |store| store.delete_sealed(FAST_LDK))
    }

    fn open_keys<C: Serialize>(&self, key: &Key, record: &str, context: &C) -> Result<Keys> {
        // Retry a cleanup that failed after committing a key change, before
        // releasing any keys to a new unlocked session.
        self.store.checkpoint()?;
        let sealed = self.store.sealed(record)?.ok_or(Error::IntegrityFailed)?;
        let ldk = open(key, &sealed, context)?;
        let ldk: Key = ldk
            .as_slice()
            .try_into()
            .map_err(|_| Error::IntegrityFailed)?;
        self.device_keys(Zeroizing::new(ldk))
    }

    pub(crate) fn device_keys(&self, ldk: Zeroizing<Key>) -> Result<Keys> {
        let ldk_cipher = aes_cipher(&ldk);
        let mut keys = Keys {
            ldk,
            ldk_cipher,
            signing: Zeroizing::new([0; 32]),
            hpke: Zeroizing::new([0; 32]),
            pq_hpke: None,
            pq_signing: None,
        };
        let device = self
            .open_sealed(&keys, DEVICE)?
            .ok_or(Error::IntegrityFailed)?;
        let secrets: DeviceSecrets = decode_local(&device, MAX_RECORD)?;
        keys.signing = Zeroizing::new(*secrets.signing);
        keys.hpke = Zeroizing::new(*secrets.hpke);
        ensure(
            signing_public(&keys.signing) == *self.meta.signing_pub
                && hpke_public(&keys.hpke) == *self.meta.hpke_pub,
            Error::IntegrityFailed,
        )?;
        if let Some(pq_bytes) = self.open_sealed(&keys, DEVICE_PQ)? {
            let pq_secrets: DevicePqSecrets = decode_local(&pq_bytes, MAX_RECORD)?;
            let pq_seed = Zeroizing::new(*pq_secrets.pq_hpke);
            if let Some(expected_pub) = &self.meta.pq_hpke_pub {
                ensure(
                    xwing_public(&pq_seed).as_slice() == expected_pub.as_slice(),
                    Error::IntegrityFailed,
                )?;
            }
            keys.pq_hpke = Some(pq_seed);
            if let Some(pq_sig) = pq_secrets.pq_signing {
                let pq_sig_seed = Zeroizing::new(*pq_sig);
                if let Some(expected_pub) = &self.meta.pq_signing_pub {
                    ensure(
                        mldsa65_public(&pq_sig_seed).as_slice() == expected_pub.as_slice(),
                        Error::IntegrityFailed,
                    )?;
                }
                keys.pq_signing = Some(pq_sig_seed);
            }
        }
        Ok(keys)
    }

    /// Move a provisional workspace into its account: rewrap the LDK under
    /// the LUK and delete the provisional key in one transaction.
    ///
    /// # Errors
    /// Returns `Error::Forbidden` when the workspace already has an account.
    pub fn bind(&mut self, keys: &Keys, account: AccountRef, secret: &Key) -> Result<()> {
        ensure(self.provisional(), Error::Forbidden)?;
        let mut meta = self.meta.clone();
        meta.account = Some(account);
        let name = name_of(&meta)?;
        let luk = crate::crypto::unlock_key(secret, &name);
        let wrapped = seal(
            &luk,
            keys.ldk.as_slice(),
            &("dmsg/local-key/2", name.as_str()),
        );
        self.commit_key_change(meta, |store| {
            store.set_sealed(LDK, &wrapped)?;
            store.delete_meta(PROVISIONAL)
        })
    }

    /// A committed change stays committed even if its WAL cleanup fails.
    /// Keep metadata in step with the database and retain the new wrapping's
    /// factors; loading or unlocking the workspace retries the cleanup.
    fn commit_key_change(
        &mut self,
        meta: Meta,
        change: impl FnOnce(&Store) -> Result<()>,
    ) -> Result<()> {
        self.store.atomic(|store| {
            change(store)?;
            store.set_meta(META, &meta)
        })?;
        self.meta = meta;
        self.store.checkpoint()
    }

    /// Persist changed metadata.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when storage fails.
    pub fn save_meta(&self) -> Result<()> {
        self.store.set_meta(META, &self.meta)
    }

    fn sealed_context<'a>(
        &self,
        buf: &'a mut [u8; 64],
        key: &'a str,
    ) -> (&'static str, &'a str, &'a str) {
        hex::encode_to_slice(*self.meta.device_id, buf).expect("32-byte device id");
        let device = std::str::from_utf8(buf).expect("hex is ASCII");
        ("dmsg/local-private/1", device, key)
    }

    /// Seal bytes under the LDK for a record named `key`, which only that
    /// name opens; for tables of their own, such as MCP events.
    pub fn seal_record(&self, keys: &Keys, key: &str, bytes: &[u8]) -> String {
        let mut buf = [0u8; 64];
        seal_with_cipher(&keys.ldk_cipher, bytes, &self.sealed_context(&mut buf, key))
    }

    /// Open a [`Self::seal_record`] result under the same name.
    ///
    /// # Errors
    /// A record sealed under another key or name returns `Error::IntegrityFailed`.
    pub fn open_record(&self, keys: &Keys, key: &str, sealed: &str) -> Result<Zeroizing<Vec<u8>>> {
        let mut buf = [0u8; 64];
        open_with_cipher(
            &keys.ldk_cipher,
            sealed,
            &self.sealed_context(&mut buf, key),
        )
    }

    /// Seal bytes under the LDK.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when storage fails.
    pub fn put_sealed(&self, keys: &Keys, key: &str, bytes: &[u8]) -> Result<()> {
        self.store
            .set_sealed(key, &self.seal_record(keys, key, bytes))
    }

    /// Open bytes sealed under the LDK.
    ///
    /// # Errors
    /// A record sealed under another key returns `Error::IntegrityFailed`.
    pub fn open_sealed(&self, keys: &Keys, key: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
        self.store
            .sealed(key)?
            .map(|sealed| self.open_record(keys, key, &sealed))
            .transpose()
    }

    /// Seal a value under the LDK as canonical CBOR.
    ///
    /// # Errors
    /// Returns `Error::QuotaExceeded` for a value [`Self::private`] would
    /// refuse to read, `Error::Unavailable` when storage fails.
    pub fn put_private<T: Serialize>(&self, keys: &Keys, key: &str, value: &T) -> Result<()> {
        self.put_private_bounded(keys, key, value, MAX_PRIVATE)
    }

    /// As [`Self::put_private`], for a record [`Self::private_bounded`] reads
    /// with the same limit.
    pub(crate) fn put_private_bounded<T: Serialize>(
        &self,
        keys: &Keys,
        key: &str,
        value: &T,
        max_bytes: usize,
    ) -> Result<()> {
        let plain = Zeroizing::new(canonical(value));
        ensure(plain.len() <= max_bytes, Error::QuotaExceeded)?;
        self.put_sealed(keys, key, &plain)
    }

    /// Open a value sealed by [`Self::put_private`].
    ///
    /// # Errors
    /// Returns `Error::IntegrityFailed` for a corrupt or foreign record.
    pub fn private<T: DeserializeOwned + Serialize>(
        &self,
        keys: &Keys,
        key: &str,
    ) -> Result<Option<T>> {
        self.open_sealed(keys, key)?
            .map(|bytes| decode_local(&bytes, MAX_PRIVATE))
            .transpose()
    }

    /// Read an LDK record whose format permits a larger COSE frame than ordinary metadata.
    pub(crate) fn private_bounded<T: DeserializeOwned + Serialize>(
        &self,
        keys: &Keys,
        key: &str,
        max_bytes: usize,
    ) -> Result<Option<T>> {
        self.store
            .sealed(key)?
            .map(|sealed| {
                ensure(
                    sealed.len() <= max_bytes.div_ceil(3) * 4,
                    Error::QuotaExceeded,
                )?;
                let mut buf = [0u8; 64];
                let plain = open_bounded_with_cipher(
                    &keys.ldk_cipher,
                    &crate::codec::unb64(&sealed)?,
                    &self.sealed_context(&mut buf, key),
                    max_bytes,
                    Error::IntegrityFailed,
                )?;
                decode_local(&plain, max_bytes)
            })
            .transpose()
    }

    /// At most `limit` values sealed by [`Self::put_private`] under names
    /// starting with `prefix` that sort after `after`, in name order.
    ///
    /// # Errors
    /// Returns `Error::IntegrityFailed` for a corrupt or foreign record.
    pub fn private_after<T: DeserializeOwned + Serialize>(
        &self,
        keys: &Keys,
        prefix: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<T>> {
        self.store
            .sealed_after(prefix, after, limit)?
            .into_iter()
            .map(|(key, sealed)| decode_local(&self.open_record(keys, &key, &sealed)?, MAX_PRIVATE))
            .collect()
    }

    /// At most `limit` records as [`Self::private_after`], with their names and
    /// the name to continue after. A record that does not open is left out, so
    /// one damaged row never hides the others or stops a queue.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when storage fails.
    pub(crate) fn readable_after<T: DeserializeOwned + Serialize>(
        &self,
        keys: &Keys,
        prefix: &str,
        after: &str,
        limit: usize,
    ) -> Result<Page<T>> {
        let page = self.store.sealed_after(prefix, after, limit)?;
        let next = (page.len() == limit)
            .then(|| page.last().map(|(key, _)| key.clone()))
            .flatten();
        let mut rows = Vec::with_capacity(page.len());
        for (key, sealed) in page {
            match self
                .open_record(keys, &key, &sealed)
                .and_then(|bytes| decode_local(&bytes, MAX_PRIVATE))
            {
                Ok(value) => rows.push((key, value)),
                Err(error) if unreadable(&error) => {
                    crate::diagnostic::Diagnostic::new("client", "corrupt").emit();
                }
                Err(error) => return Err(error),
            }
        }
        Ok((rows, next))
    }

    /// Every readable record under `prefix`, for the small local queues.
    pub(crate) fn readable<T: DeserializeOwned + Serialize>(
        &self,
        keys: &Keys,
        prefix: &str,
    ) -> Result<Vec<(String, T)>> {
        let mut rows = Vec::new();
        let mut cursor = Some(String::new());
        while let Some(after) = cursor {
            let (page, next) = self.readable_after(keys, prefix, &after, 64)?;
            rows.extend(page);
            cursor = next;
        }
        Ok(rows)
    }

    /// At most `limit` values as [`Self::private_after`], the last ones whose
    /// names sort before `before`, in name order.
    ///
    /// # Errors
    /// Returns `Error::IntegrityFailed` for a corrupt or foreign record.
    pub fn private_before<T: DeserializeOwned + Serialize>(
        &self,
        keys: &Keys,
        prefix: &str,
        before: &str,
        limit: usize,
    ) -> Result<Vec<T>> {
        self.store
            .sealed_before(prefix, before, limit)?
            .into_iter()
            .rev()
            .map(|(key, sealed)| decode_local(&self.open_record(keys, &key, &sealed)?, MAX_PRIVATE))
            .collect()
    }

    /// Delete a sealed record.
    ///
    /// # Errors
    /// Returns `Error::Unavailable` when storage fails.
    pub fn delete_private(&self, key: &str) -> Result<()> {
        self.store.delete_sealed(key)
    }

    /// This device's public enrollment record. Administrators also manage the
    /// root; neither role gets `FormalApprove` by default.
    pub fn device_input(&self, role: ControllerRole) -> DeviceInput {
        let mut capabilities = vec![Capability::ContentSign, Capability::VaultUnlock];
        if role == ControllerRole::Administrator {
            capabilities.push(Capability::RootManage);
        }
        DeviceInput {
            device_id: self.meta.device_id,
            signing_pub: self.meta.signing_pub,
            hpke_pub: self.meta.hpke_pub,
            role,
            capabilities,
        }
    }
}

/// A record that will not open here now or later: damaged, foreign or newer
/// than this client. Storage failures and a locked workspace are not.
pub(crate) fn unreadable(error: &Error) -> bool {
    matches!(
        error,
        Error::IntegrityFailed
            | Error::QuotaExceeded
            | Error::UnsupportedProtocol
            | Error::InvalidInput(_)
    )
}

fn name_of(meta: &Meta) -> Result<String> {
    let account = meta.account.as_ref().ok_or(Error::RecoveryIncomplete)?;
    Ok(format!(
        "dmsg:{}:{}:{}",
        meta.environment,
        account.id,
        hex::encode(*meta.device_id)
    ))
}

#[cfg(test)]
#[path = "workspace_tests.rs"]
mod tests;
