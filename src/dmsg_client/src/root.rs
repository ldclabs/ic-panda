//! Content roots (`docs/protocol/account_root_zh.md`): the RootBundle v3
//! bytes (with v2 read compatibility), the reserve → wrap → upload → commit sequence, and opening the
//! committed root with this device's own envelope.
//!
//! A bundle wraps a random root key (VRK) to every active device holding
//! `VaultUnlock` (HPKE), optionally to its vetKD recovery identity (IBE) and,
//! from the second generation, carries the previous root sealed under the new
//! one. Readers authenticate the current bundle by the certified
//! `bundle_digest` and earlier ones by that chain.

use crate::account::{AccountState, fetch_account_pq, fetch_verified_device_pq_keys};
use crate::client::Client;
use crate::codec::{b64, base64url, canonical, decode, digest, sha256, unb64};
use crate::crypto::{
    Key, derive, hpke_open, hpke_public, hpke_seal, open, random_key, seal, sign, signing_public,
};
use crate::hold::{Hold, Unlocked};
use crate::now_ms;
use crate::pqc::{
    CLASSIC_HPKE_SUITE, PQ_RECOVERY_KIT_ID_LEN, PqRecoveryKit, ROOT_SUITE_V4, XWING_ENC_LEN,
    XWING_SUITE, XWingEnvelope, pq_kem_key_digest, pq_recovery_kit_digest, xwing_open,
    xwing_public, xwing_seal, xwing_validate_public,
};
use crate::upload::{ChunkRef, UploadPlan, hex_id, random_hex};
use dmsg_protocol::{
    nonzero, root_bundle_digest, root_recipients_digest, root_recipients_digest_v2,
    root_recipients_digest_v3, verify,
};
use dmsg_types::{
    AccountId, Environment, Error, Hash, Result, ensure,
    user::{AccountCommand, Capability, ContentRecoveryMode, ContentRootRef, RootReservation},
};
use futures_util::future::BoxFuture;
use ic_vetkeys::{DerivedPublicKey, IbeCiphertext, IbeIdentity, IbeSeed, VetKey};
use serde::{Deserialize, Serialize};
use serde_bytes::{ByteArray, ByteBuf, Bytes};
use std::collections::BTreeMap;
use std::str::FromStr;
use zeroize::Zeroizing;

/// Suite of v3 roots; v4 roots use [`ROOT_SUITE_V4`].
pub const ROOT_SUITE: &str = "dmsg-root-v3";
/// `body.format` of a v3 bundle.
pub const ROOT_FORMAT: &str = "dmsg-root-bundle/3";
/// `body.format` of a post-quantum v4 bundle.
pub const ROOT_FORMAT_V4: &str = "dmsg-root-bundle/4";
const LEGACY_FORMAT: &str = "dmsg-root-bundle/2";
const ROOT_SEALED_VRK_LEN: usize = 48;
/// Largest bundle.
pub const MAX_BUNDLE: usize = 64_000;
/// Most bundles one opening reads. Every rotation adds one for good, and a new
/// device reads them all, so this only bounds its memory.
const MAX_CHAIN: usize = 1024;
/// Most devices one bundle wraps to.
const MAX_RECIPIENTS: usize = 16;
const ROOT: &str = "root";
pub(crate) const ROOT_JOB: &str = "root-job";

/// A signed RootBundle v2.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RootBundle {
    /// The signed body.
    pub body: RootBody,
    /// Device Ed25519 signature over `digest("dmsg/root-bundle/2", body)`.
    pub signature: ByteArray<64>,
}

/// The body of a bundle.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RootBody {
    /// [`ROOT_FORMAT`].
    pub format: String,
    /// Account, environment, generation and reservation.
    pub context: RootContext,
    /// `hex(SHA-256(D(VRK, ["dmsg/root-commitment/1"])))`.
    pub commitment: String,
    /// One HPKE envelope per device, ascending by device ID.
    pub envelopes: Vec<DeviceEnvelope>,
    /// The COSE content-root key the recovery envelope is encrypted to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_key: Option<RecoveryKey>,
    /// IBE ciphertext of the VRK to `CBOR([account, generation])`, base64url.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<String>,
    /// The previous root, sealed under this one.
    pub previous: Option<PreviousRoot>,
    /// The signing device.
    pub device: String,
    /// The signing device's Ed25519 public key, base64url.
    pub signing_public: String,
}

/// The reservation a bundle belongs to.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RootContext {
    /// Account ID text.
    pub account: String,
    /// Lowercase environment name.
    pub environment: String,
    /// Root generation.
    pub generation: u64,
    /// Reservation operation ID, hex.
    pub op_id: String,
    /// Security epoch of the reservation.
    pub security_epoch: u64,
}

/// The VRK sealed to one device.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DeviceEnvelope {
    /// Device ID, hex.
    pub device: String,
    /// HPKE encapsulated key.
    #[serde(with = "base64url")]
    pub enc: Vec<u8>,
    /// HPKE ciphertext.
    #[serde(with = "base64url")]
    pub ciphertext: Vec<u8>,
}

/// A COSE executor's content-root vetKD public key.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryKey {
    /// The executor, Principal text.
    pub home_cose: String,
    /// Master key name, such as `key_1`.
    pub key_name: String,
    /// The 96-byte derived public key, base64url.
    pub public_key: String,
}

/// Link to the previous generation.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreviousRoot {
    /// SHA-256 of the previous bundle bytes, hex.
    pub digest: String,
    /// Upload holding the previous bundle.
    pub upload_id: String,
    /// The previous generation.
    pub generation: u64,
    /// The previous VRK sealed under this one.
    pub envelope: String,
}

/// What `CommitRoot` binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BundleDigests {
    /// `digest("dmsg/root-recipients/1", [sorted devices, generation])`.
    pub recipients: Hash,
    /// SHA-256 of the canonical body.
    pub body: Hash,
    /// `digest("dmsg/root-bundle-digest/2", [recipients, body])`.
    pub bundle: Hash,
}

/// A signed post-quantum RootBundle v4.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RootBundleV4 {
    /// The signed body.
    pub body: RootBodyV4,
    /// Device Ed25519 signature over `digest("dmsg/root-bundle/4", body)`.
    pub signature: ByteArray<64>,
}

/// The body of a RootBundle v4 carrying raw binary X-Wing/X25519 envelopes and
/// optional offline `PQ Recovery Kit` envelope.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RootBodyV4 {
    /// [`ROOT_FORMAT_V4`].
    pub format: String,
    /// Account, environment, generation and reservation.
    pub context: RootContext,
    /// `hex(SHA-256(D(VRK, ["dmsg/root-commitment/1"])))`.
    pub commitment: String,
    /// One device envelope per recipient, ascending by raw 32-byte `device` ID.
    pub envelopes: Vec<DeviceEnvelopeV4>,
    /// The COSE executor's vetKD public key, present only under `VetKdClassic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_key: Option<RecoveryKey>,
    /// IBE ciphertext of the VRK, present only under `VetKdClassic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<String>,
    /// Offline `PQ Recovery Kit` X-Wing envelope, present only under `OfflinePqKit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_recovery: Option<OfflineRecoveryEnvelope>,
    /// The previous root, sealed under this one (`None` for generation 1 or post-recovery reset).
    pub previous: Option<PreviousRoot>,
    /// The signing device, hex.
    pub device: String,
    /// The signing device's Ed25519 public key, base64url.
    pub signing_public: String,
}

/// The VRK sealed to one device inside a RootBundle v4.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceEnvelopeV4 {
    /// Raw 32-byte device ID.
    pub device: Hash,
    /// KEM/HPKE suite (`XWING_SUITE` or `CLASSIC_HPKE_SUITE`).
    pub suite: String,
    /// Digest committing to the recipient public key used to seal this envelope.
    pub key_digest: Hash,
    /// HPKE encapsulated key (1,120 B for X-Wing, 32 B for X25519).
    #[serde(with = "serde_bytes")]
    pub enc: Vec<u8>,
    /// AES-256-GCM ciphertext of the 32-byte VRK plus 16-byte tag (48 B).
    #[serde(with = "serde_bytes")]
    pub ciphertext: Vec<u8>,
}

/// The VRK sealed to an offline asymmetric `PQ Recovery Kit` public key.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OfflineRecoveryEnvelope {
    /// 16-byte recovery kit ID matching the paper card and on-chain commitment.
    pub kit_id: ByteArray<PQ_RECOVERY_KIT_ID_LEN>,
    /// KEM/HPKE suite (`XWING_SUITE`).
    pub suite: String,
    /// Commitment digest `pq_recovery_kit_digest(kit_id, suite, rk_pub)`.
    pub key_digest: Hash,
    /// 1,120-byte X-Wing encapsulated key.
    #[serde(with = "serde_bytes")]
    pub enc: Vec<u8>,
    /// 48-byte AES-256-GCM ciphertext of the 32-byte VRK.
    #[serde(with = "serde_bytes")]
    pub ciphertext: Vec<u8>,
}

/// A parsed RootBundle of any supported generation format (v2, v3, or v4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnyRootBundle {
    /// Legacy classical RootBundle v2 or v3.
    V2V3(RootBundle),
    /// Post-quantum / hybrid RootBundle v4.
    V4(RootBundleV4),
}

impl AnyRootBundle {
    /// The bundle's format string.
    pub fn format(&self) -> &str {
        match self {
            Self::V2V3(b) => &b.body.format,
            Self::V4(b) => &b.body.format,
        }
    }

    /// The bundle's reservation context.
    pub fn context(&self) -> &RootContext {
        match self {
            Self::V2V3(b) => &b.body.context,
            Self::V4(b) => &b.body.context,
        }
    }

    /// The bundle's VRK commitment string.
    pub fn commitment(&self) -> &str {
        match self {
            Self::V2V3(b) => &b.body.commitment,
            Self::V4(b) => &b.body.commitment,
        }
    }

    /// The bundle's optional previous-root link.
    pub fn previous(&self) -> Option<&PreviousRoot> {
        match self {
            Self::V2V3(b) => b.body.previous.as_ref(),
            Self::V4(b) => b.body.previous.as_ref(),
        }
    }

    /// Optional vetKD recovery key carried in the bundle.
    pub fn recovery_key(&self) -> Option<&RecoveryKey> {
        match self {
            Self::V2V3(b) => b.body.recovery_key.as_ref(),
            Self::V4(b) => b.body.recovery_key.as_ref(),
        }
    }
}

/// Public encryption key for one [`RecipientV4`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecipientKeyV4 {
    /// 1,216-byte X-Wing public key (`XWING_SUITE`).
    XWing(Vec<u8>),
    /// 32-byte classical X25519 public key (`CLASSIC_HPKE_SUITE`).
    Classic(Hash),
}

/// A device receiving a RootBundle v4.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipientV4 {
    /// Device ID.
    pub device: Hash,
    /// Public key and suite to seal the VRK to.
    pub key: RecipientKeyV4,
}

/// Offline `PQ Recovery Kit` target for sealing a RootBundle v4.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfflineRecoveryTarget {
    /// 16-byte kit identifier.
    pub kit_id: [u8; PQ_RECOVERY_KIT_ID_LEN],
    /// KEM/HPKE suite (`XWING_SUITE`).
    pub suite: String,
    /// 1,216-byte X-Wing public key (`rk_pub`).
    pub public_key: Vec<u8>,
}

/// A device that receives the root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recipient {
    /// Device ID.
    pub device: Hash,
    /// The device's X25519 public key.
    pub hpke_pub: Hash,
}

/// The previous generation a new bundle links to.
pub struct PreviousLink<'a> {
    /// SHA-256 of its bundle bytes, hex.
    pub digest: &'a str,
    /// Its upload.
    pub upload_id: &'a str,
    /// Its generation.
    pub generation: u64,
    /// Its VRK.
    pub root: &'a Key,
}

/// The device-root HPKE context (v2/v3).
fn device_context<'a>(
    context: &'a RootContext,
    device: &'a str,
) -> (&'static str, &'a str, &'a str, u64, &'a str) {
    (
        "dmsg/device-root/1",
        &context.environment,
        &context.account,
        context.generation,
        device,
    )
}

/// The device-root HPKE context (v4), matching `pqc-xwing-v1.json`.
fn device_context_v4<'a>(
    suite: &'a str,
    environment: &'a str,
    account: &'a AccountId,
    generation: u64,
    device: &'a Hash,
) -> (&'static str, &'a str, &'a str, &'a Bytes, u64, &'a Bytes) {
    (
        "dmsg/device-root/2",
        suite,
        environment,
        Bytes::new(account.as_slice()),
        generation,
        Bytes::new(device.as_slice()),
    )
}

/// The offline recovery kit HPKE context (v4), matching `pqc-recovery-kit-v1.json`.
fn offline_recovery_context<'a>(
    suite: &'a str,
    environment: &'a str,
    account: &'a AccountId,
    generation: u64,
    kit_id: &'a [u8; PQ_RECOVERY_KIT_ID_LEN],
) -> (&'static str, &'a str, &'a str, &'a Bytes, u64, &'a Bytes) {
    (
        "dmsg/offline-recovery/1",
        suite,
        environment,
        Bytes::new(account.as_slice()),
        generation,
        Bytes::new(kit_id),
    )
}

fn commitment(root: &Key) -> String {
    hex::encode(*sha256(
        derive(root, &("dmsg/root-commitment/1",)).as_slice(),
    ))
}

/// The vetKD IBE identity of one account generation.
pub fn recovery_identity(account: &AccountId, generation: u64) -> Vec<u8> {
    canonical(&(account, generation))
}

fn previous_context<'a>(
    account: &'a str,
    generation: u64,
    link: &'a PreviousRoot,
) -> (&'static str, &'a str, u64, u64, &'a str) {
    (
        "dmsg/previous-root/1",
        account,
        generation,
        link.generation,
        &link.digest,
    )
}

/// Build and sign a bundle. Envelopes are sorted by device ID.
///
/// # Errors
/// Returns `Error::InvalidInput` for an empty, oversized or duplicated
/// recipient set or one without the signer, and `Error::QuotaExceeded` for
/// a bundle above [`MAX_BUNDLE`].
pub fn wrap_root(
    context: &RootContext,
    root: &Key,
    recipients: &[Recipient],
    recovery_key: Option<&RecoveryKey>,
    signer: (&Hash, &Key),
    previous: Option<PreviousLink<'_>>,
) -> Result<Vec<u8>> {
    wrap_root_format(
        ROOT_FORMAT,
        context,
        root,
        recipients,
        recovery_key,
        signer,
        previous,
    )
}

fn wrap_root_format(
    format: &str,
    context: &RootContext,
    root: &Key,
    recipients: &[Recipient],
    recovery_key: Option<&RecoveryKey>,
    signer: (&Hash, &Key),
    previous: Option<PreviousLink<'_>>,
) -> Result<Vec<u8>> {
    ensure(
        format != LEGACY_FORMAT || recovery_key.is_some(),
        Error::IntegrityFailed,
    )?;
    let mut recipients = recipients.to_vec();
    recipients.sort_by_key(|r| r.device);
    recipients.dedup_by_key(|r| r.device);
    ensure(
        !recipients.is_empty()
            && recipients.len() <= MAX_RECIPIENTS
            && recipients.iter().any(|r| r.device == *signer.0),
        dmsg_types::invalid("recipients"),
    )?;
    let account =
        AccountId::from_str(&context.account).map_err(|_| dmsg_types::invalid("account"))?;
    let mut envelopes = Vec::with_capacity(recipients.len());
    for recipient in &recipients {
        let device = hex::encode(*recipient.device);
        let sealed = hpke_seal(&recipient.hpke_pub, root, &device_context(context, &device))?;
        envelopes.push(DeviceEnvelope {
            device,
            enc: sealed.enc,
            ciphertext: sealed.ciphertext,
        });
    }
    let recovery = recovery_key
        .map(|key| {
            let public = DerivedPublicKey::deserialize(&unb64(&key.public_key)?)
                .map_err(|_| Error::IntegrityFailed)?;
            let seed = IbeSeed::from_bytes(&random_key()).map_err(|_| Error::IntegrityFailed)?;
            Ok::<_, Error>(b64(&IbeCiphertext::encrypt(
                &public,
                &IbeIdentity::from_bytes(&recovery_identity(&account, context.generation)),
                root,
                &seed,
            )
            .serialize()))
        })
        .transpose()?;
    let previous = previous.map(|link| {
        let mut entry = PreviousRoot {
            digest: link.digest.into(),
            upload_id: link.upload_id.into(),
            generation: link.generation,
            envelope: String::new(),
        };
        entry.envelope = seal(
            root,
            link.root,
            &previous_context(&context.account, context.generation, &entry),
        );
        entry
    });
    let body = RootBody {
        format: format.into(),
        context: context.clone(),
        commitment: commitment(root),
        envelopes,
        recovery_key: recovery_key.cloned(),
        recovery,
        previous,
        device: hex::encode(**signer.0),
        signing_public: b64(&signing_public(signer.1)),
    };
    let signature = sign(signer.1, digest("dmsg/root-bundle/2", &body).as_slice());
    let bytes = canonical(&RootBundle {
        body,
        signature: ByteArray::new(signature),
    });
    ensure(bytes.len() <= MAX_BUNDLE, Error::QuotaExceeded)?;
    Ok(bytes)
}

fn check_body(body: &RootBody) -> Result<()> {
    let context = &body.context;
    AccountId::from_str(&context.account).map_err(|_| Error::IntegrityFailed)?;
    crate::config::parse_environment(&context.environment).map_err(|_| Error::IntegrityFailed)?;
    hex_id(&context.op_id)?;
    ensure(
        (body.format == ROOT_FORMAT || body.format == "dmsg-root-bundle/2")
            && body.commitment.len() == 64
            && body
                .commitment
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && context.generation > 0
            && !body.envelopes.is_empty()
            && body.envelopes.len() <= MAX_RECIPIENTS
            && body.envelopes.windows(2).all(|w| w[0].device < w[1].device)
            && body.envelopes.iter().any(|e| e.device == body.device),
        Error::IntegrityFailed,
    )?;
    match (&body.recovery_key, &body.recovery) {
        (Some(key), Some(envelope)) => ensure(
            key.home_cose.len() <= 63
                && (1..=64).contains(&key.key_name.len())
                && unb64(&key.public_key)?.len() == 96
                && envelope.len() <= 512
                && unb64(envelope).is_ok(),
            Error::IntegrityFailed,
        )?,
        (None, None) if body.format == ROOT_FORMAT => {}
        _ => return Err(Error::IntegrityFailed),
    }
    for envelope in &body.envelopes {
        hex_id(&envelope.device)?;
    }
    if let Some(link) = &body.previous {
        hex_id(&link.digest)?;
        hex_id(&link.upload_id)?;
        ensure(
            link.generation > 0 && link.generation < context.generation,
            Error::IntegrityFailed,
        )?;
    }
    Ok(())
}

/// Build and sign a post-quantum / hybrid RootBundle v4. Envelopes are sorted
/// by raw 32-byte device ID.
///
/// # Errors
/// Returns `Error::InvalidInput` for an empty, oversized, or duplicated
/// recipient set, a missing signer, or conflicting recovery modes;
/// `Error::IntegrityFailed` for malformed public keys; and
/// `Error::QuotaExceeded` for a bundle above [`MAX_BUNDLE`].
#[allow(clippy::too_many_arguments)]
pub fn wrap_root_v4(
    context: &RootContext,
    root: &Key,
    recipients: &[RecipientV4],
    recovery_key: Option<&RecoveryKey>,
    offline_recovery: Option<&OfflineRecoveryTarget>,
    signer: (&Hash, &Key),
    previous: Option<PreviousLink<'_>>,
) -> Result<Vec<u8>> {
    ensure(
        !(recovery_key.is_some() && offline_recovery.is_some()),
        dmsg_types::invalid("recovery"),
    )?;
    let mut recipients = recipients.to_vec();
    recipients.sort_by_key(|r| r.device);
    recipients.dedup_by_key(|r| r.device);
    ensure(
        !recipients.is_empty()
            && recipients.len() <= MAX_RECIPIENTS
            && recipients.iter().any(|r| r.device == *signer.0),
        dmsg_types::invalid("recipients"),
    )?;
    let account =
        AccountId::from_str(&context.account).map_err(|_| dmsg_types::invalid("account"))?;
    let mut envelopes = Vec::with_capacity(recipients.len());
    for recipient in &recipients {
        let envelope = match &recipient.key {
            RecipientKeyV4::XWing(public_key) => {
                xwing_validate_public(public_key)?;
                let ctx = device_context_v4(
                    XWING_SUITE,
                    &context.environment,
                    &account,
                    context.generation,
                    &recipient.device,
                );
                let sealed = xwing_seal(public_key, root, &ctx)?;
                DeviceEnvelopeV4 {
                    device: recipient.device,
                    suite: XWING_SUITE.into(),
                    key_digest: pq_kem_key_digest(XWING_SUITE, public_key),
                    enc: sealed.enc,
                    ciphertext: sealed.ciphertext,
                }
            }
            RecipientKeyV4::Classic(hpke_pub) => {
                let ctx = device_context_v4(
                    CLASSIC_HPKE_SUITE,
                    &context.environment,
                    &account,
                    context.generation,
                    &recipient.device,
                );
                let sealed = hpke_seal(hpke_pub, root, &ctx)?;
                DeviceEnvelopeV4 {
                    device: recipient.device,
                    suite: CLASSIC_HPKE_SUITE.into(),
                    key_digest: sha256(hpke_pub.as_slice()),
                    enc: sealed.enc,
                    ciphertext: sealed.ciphertext,
                }
            }
        };
        envelopes.push(envelope);
    }
    let recovery = recovery_key
        .map(|key| {
            let public = DerivedPublicKey::deserialize(&unb64(&key.public_key)?)
                .map_err(|_| Error::IntegrityFailed)?;
            let seed = IbeSeed::from_bytes(&random_key()).map_err(|_| Error::IntegrityFailed)?;
            Ok::<_, Error>(b64(&IbeCiphertext::encrypt(
                &public,
                &IbeIdentity::from_bytes(&recovery_identity(&account, context.generation)),
                root,
                &seed,
            )
            .serialize()))
        })
        .transpose()?;
    let offline_recovery = offline_recovery
        .map(|target| -> Result<OfflineRecoveryEnvelope> {
            nonzero(&target.kit_id)?;
            ensure(target.suite == XWING_SUITE, Error::UnsupportedProtocol)?;
            xwing_validate_public(&target.public_key)?;
            let ctx = offline_recovery_context(
                &target.suite,
                &context.environment,
                &account,
                context.generation,
                &target.kit_id,
            );
            let sealed = xwing_seal(&target.public_key, root, &ctx)?;
            Ok(OfflineRecoveryEnvelope {
                kit_id: ByteArray::new(target.kit_id),
                suite: target.suite.clone(),
                key_digest: pq_recovery_kit_digest(
                    &target.kit_id,
                    &target.suite,
                    &target.public_key,
                ),
                enc: sealed.enc,
                ciphertext: sealed.ciphertext,
            })
        })
        .transpose()?;
    let previous = previous.map(|link| {
        let mut entry = PreviousRoot {
            digest: link.digest.into(),
            upload_id: link.upload_id.into(),
            generation: link.generation,
            envelope: String::new(),
        };
        entry.envelope = seal(
            root,
            link.root,
            &previous_context(&context.account, context.generation, &entry),
        );
        entry
    });
    let body = RootBodyV4 {
        format: ROOT_FORMAT_V4.into(),
        context: context.clone(),
        commitment: commitment(root),
        envelopes,
        recovery_key: recovery_key.cloned(),
        recovery,
        offline_recovery,
        previous,
        device: hex::encode(**signer.0),
        signing_public: b64(&signing_public(signer.1)),
    };
    let signature = sign(signer.1, digest("dmsg/root-bundle/4", &body).as_slice());
    let bytes = canonical(&RootBundleV4 {
        body,
        signature: ByteArray::new(signature),
    });
    ensure(bytes.len() <= MAX_BUNDLE, Error::QuotaExceeded)?;
    Ok(bytes)
}

fn check_body_v4(body: &RootBodyV4) -> Result<()> {
    let context = &body.context;
    AccountId::from_str(&context.account).map_err(|_| Error::IntegrityFailed)?;
    crate::config::parse_environment(&context.environment).map_err(|_| Error::IntegrityFailed)?;
    hex_id(&context.op_id)?;
    let signer_device = hex_id(&body.device)?;
    ensure(
        body.format == ROOT_FORMAT_V4
            && body.commitment.len() == 64
            && body
                .commitment
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && context.generation > 0
            && !body.envelopes.is_empty()
            && body.envelopes.len() <= MAX_RECIPIENTS
            && body.envelopes.windows(2).all(|w| w[0].device < w[1].device)
            && body.envelopes.iter().any(|e| e.device == signer_device),
        Error::IntegrityFailed,
    )?;
    for envelope in &body.envelopes {
        match envelope.suite.as_str() {
            XWING_SUITE => ensure(
                envelope.enc.len() == XWING_ENC_LEN
                    && envelope.ciphertext.len() == ROOT_SEALED_VRK_LEN,
                Error::IntegrityFailed,
            )?,
            CLASSIC_HPKE_SUITE => ensure(
                envelope.enc.len() == 32 && envelope.ciphertext.len() == ROOT_SEALED_VRK_LEN,
                Error::IntegrityFailed,
            )?,
            _ => return Err(Error::IntegrityFailed),
        }
    }
    match (&body.recovery_key, &body.recovery, &body.offline_recovery) {
        (Some(key), Some(envelope), None) => ensure(
            key.home_cose.len() <= 63
                && (1..=64).contains(&key.key_name.len())
                && unb64(&key.public_key)?.len() == 96
                && envelope.len() <= 512
                && unb64(envelope).is_ok(),
            Error::IntegrityFailed,
        )?,
        (None, None, Some(offline)) => {
            nonzero(offline.kit_id.as_slice()).map_err(|_| Error::IntegrityFailed)?;
            ensure(
                offline.suite == XWING_SUITE
                    && offline.enc.len() == XWING_ENC_LEN
                    && offline.ciphertext.len() == ROOT_SEALED_VRK_LEN,
                Error::IntegrityFailed,
            )?;
        }
        (None, None, None) => {}
        _ => return Err(Error::IntegrityFailed),
    }
    if let Some(link) = &body.previous {
        hex_id(&link.digest)?;
        hex_id(&link.upload_id)?;
        ensure(
            link.generation > 0 && link.generation < context.generation,
            Error::IntegrityFailed,
        )?;
    }
    Ok(())
}

/// Decode a RootBundle v4 and check its structure and device signature.
///
/// # Errors
/// Returns `Error::IntegrityFailed` for anything malformed or unsigned.
pub fn parse_bundle_v4(bytes: &[u8]) -> Result<RootBundleV4> {
    let bundle: RootBundleV4 = decode(bytes, MAX_BUNDLE)?;
    check_body_v4(&bundle.body)?;
    let public: [u8; 32] = unb64(&bundle.body.signing_public)?
        .try_into()
        .map_err(|_| Error::IntegrityFailed)?;
    verify(
        &Hash::new(public),
        digest("dmsg/root-bundle/4", &bundle.body).as_slice(),
        bundle.signature.as_slice(),
    )?;
    Ok(bundle)
}

/// Decode and signature-verify any supported RootBundle format (v2, v3, or v4).
///
/// # Errors
/// Returns `Error::IntegrityFailed` for anything malformed or unsigned.
pub fn parse_any_bundle(bytes: &[u8]) -> Result<AnyRootBundle> {
    if let Ok(bundle) = parse_bundle_v4(bytes) {
        return Ok(AnyRootBundle::V4(bundle));
    }
    Ok(AnyRootBundle::V2V3(parse_bundle(bytes)?))
}

fn decode_any_bundle_checked_body(bytes: &[u8]) -> Result<AnyRootBundle> {
    if let Ok(bundle) = decode::<RootBundleV4>(bytes, MAX_BUNDLE) {
        check_body_v4(&bundle.body)?;
        return Ok(AnyRootBundle::V4(bundle));
    }
    let bundle: RootBundle = decode(bytes, MAX_BUNDLE)?;
    check_body(&bundle.body)?;
    Ok(AnyRootBundle::V2V3(bundle))
}

/// Decode a bundle and check its structure and device signature. This does
/// not prove the bundle is the committed one; compare [`bundle_digests`].
///
/// # Errors
/// Returns `Error::IntegrityFailed` for anything malformed or unsigned.
pub fn parse_bundle(bytes: &[u8]) -> Result<RootBundle> {
    let bundle: RootBundle = decode(bytes, MAX_BUNDLE)?;
    check_body(&bundle.body)?;
    let public: [u8; 32] = unb64(&bundle.body.signing_public)?
        .try_into()
        .map_err(|_| Error::IntegrityFailed)?;
    verify(
        &Hash::new(public),
        digest("dmsg/root-bundle/2", &bundle.body).as_slice(),
        bundle.signature.as_slice(),
    )?;
    Ok(bundle)
}

/// The digests `CommitRoot` binds for a v2/v3 bundle.
///
/// # Errors
/// A malformed device ID returns `Error::IntegrityFailed`.
pub fn bundle_digests(bundle: &RootBundle) -> Result<BundleDigests> {
    let devices = bundle
        .body
        .envelopes
        .iter()
        .map(|e| hex_id(&e.device))
        .collect::<Result<Vec<_>>>()?;
    let recipients = if bundle.body.format == "dmsg-root-bundle/2" {
        root_recipients_digest(&devices, bundle.body.context.generation)
    } else {
        root_recipients_digest_v2(
            &devices,
            bundle.body.context.generation,
            bundle.body.recovery.is_some(),
        )
    };
    let body = sha256(&canonical(&bundle.body));
    Ok(BundleDigests {
        recipients,
        body,
        bundle: root_bundle_digest(recipients, body),
    })
}

/// The digests `CommitRoot` binds for a RootBundle v4, recomputed from the
/// actual envelopes and suites inside the signed body.
pub fn bundle_digests_v4(bundle: &RootBundleV4) -> BundleDigests {
    let entries: Vec<(Hash, &str, Hash)> = bundle
        .body
        .envelopes
        .iter()
        .map(|e| (e.device, e.suite.as_str(), e.key_digest))
        .collect();
    let recipients = root_recipients_digest_v3(
        &entries,
        bundle.body.context.generation,
        bundle.body.recovery.is_some(),
        bundle.body.offline_recovery.as_ref().map(|r| r.key_digest),
    );
    let body = sha256(&canonical(&bundle.body));
    BundleDigests {
        recipients,
        body,
        bundle: root_bundle_digest(recipients, body),
    }
}

/// The digests `CommitRoot` binds for any supported RootBundle version.
///
/// # Errors
/// Returns `Error::IntegrityFailed` for a malformed v2/v3 device ID.
pub fn bundle_digests_any(bundle: &AnyRootBundle) -> Result<BundleDigests> {
    match bundle {
        AnyRootBundle::V2V3(b) => bundle_digests(b),
        AnyRootBundle::V4(b) => Ok(bundle_digests_v4(b)),
    }
}

#[cfg(test)]
fn root_reference(bundle: &RootBundle) -> Result<ContentRootRef> {
    root_reference_any(&AnyRootBundle::V2V3(bundle.clone()))
}

fn root_reference_any(bundle: &AnyRootBundle) -> Result<ContentRootRef> {
    match bundle {
        AnyRootBundle::V2V3(b) => {
            let digests = bundle_digests(b)?;
            let legacy = b.body.format == "dmsg-root-bundle/2";
            Ok(ContentRootRef {
                generation: b.body.context.generation,
                suite: if legacy { "dmsg-root-v2" } else { ROOT_SUITE }.into(),
                recovery_enabled: (!legacy).then_some(b.body.recovery.is_some()),
                bundle_digest: digests.bundle,
                recipients_digest: digests.recipients,
                body_digest: digests.body,
            })
        }
        AnyRootBundle::V4(b) => {
            let digests = bundle_digests_v4(b);
            Ok(ContentRootRef {
                generation: b.body.context.generation,
                suite: ROOT_SUITE_V4.into(),
                recovery_enabled: Some(b.body.recovery.is_some()),
                bundle_digest: digests.bundle,
                recipients_digest: digests.recipients,
                body_digest: digests.body,
            })
        }
    }
}

/// Earlier roots by generation.
pub type History = BTreeMap<u64, Zeroizing<Key>>;

/// An opened root and every earlier generation its chain reaches.
pub struct RootKeys {
    /// Current generation.
    pub generation: u64,
    committed: Option<Commitment>,
    root: Zeroizing<Key>,
    history: History,
}

struct Commitment {
    digest: Hash,
    sha256: String,
    upload_id: String,
}

impl RootKeys {
    /// Whether `link` names the very bundle this device opened before.
    fn opened(&self, link: &PreviousRoot) -> bool {
        link.generation == self.generation
            && self
                .committed
                .as_ref()
                .is_some_and(|c| c.sha256 == link.digest)
    }

    pub(crate) fn local(generation: u64, mut roots: History) -> Result<Self> {
        ensure(
            generation > 0
                && roots
                    .last_key_value()
                    .is_some_and(|(g, _)| *g == generation)
                && !roots.contains_key(&0),
            Error::IntegrityFailed,
        )?;
        let root = roots.remove(&generation).ok_or(Error::IntegrityFailed)?;
        Ok(Self {
            generation,
            committed: None,
            root,
            history: roots,
        })
    }

    fn commitment(&self) -> Result<&Commitment> {
        self.committed.as_ref().ok_or_else(crate::local::only)
    }

    pub(crate) fn committed_digest(&self) -> Option<Hash> {
        self.committed.as_ref().map(|c| c.digest)
    }

    /// One generation, for tests.
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn single(generation: u64, root: Key) -> Self {
        Self {
            generation,
            committed: Some(Commitment {
                digest: Hash::new([0; 32]),
                sha256: String::new(),
                upload_id: String::new(),
            }),
            root: Zeroizing::new(root),
            history: BTreeMap::new(),
        }
    }

    /// The VRK of `generation`, current or earlier.
    pub fn key(&self, generation: u64) -> Option<&Key> {
        if generation == self.generation {
            Some(&self.root)
        } else {
            self.history.get(&generation).map(|k| &**k)
        }
    }
}

#[derive(Serialize, Deserialize)]
struct RootRecord {
    generation: u64,
    digest: Hash,
    sha256: String,
    upload_id: String,
    root: ByteArray<32>,
    history: BTreeMap<u64, ByteArray<32>>,
}

/// Open the current bundle with this device's envelope and walk its
/// previous-root chain. `bundles[0]` is the current bundle, each next one
/// the bundle its predecessor links to.
///
/// # Errors
/// Returns `Error::DeviceNotApproved` when the bundle has no envelope for
/// this device and `Error::IntegrityFailed` for any broken link.
pub fn open_root(
    bundles: &[Vec<u8>],
    expected: &Hash,
    context: (&str, &str, u64),
    device: &Hash,
    hpke_seed: &Key,
) -> Result<(Zeroizing<Key>, History)> {
    open_root_with_pq(bundles, expected, context, device, hpke_seed, None)
}

/// Open any supported current bundle (v2, v3, or v4) using this device's
/// classical X25519 seed and/or X-Wing seed, and walk its mixed-format
/// previous-root chain (`v4 -> v3 -> v2`).
///
/// # Errors
/// Returns `Error::DeviceNotApproved` when no matching envelope or device PQ
/// seed exists, and `Error::IntegrityFailed` on digest, suite, or chain mismatch.
pub fn open_root_with_pq(
    bundles: &[Vec<u8>],
    expected: &Hash,
    context: (&str, &str, u64),
    device: &Hash,
    hpke_seed: &Key,
    pq_seed: Option<&Key>,
) -> Result<(Zeroizing<Key>, History)> {
    open_root_from(bundles, expected, context, device, hpke_seed, pq_seed, None)
}

/// As [`open_root_with_pq`], where the chain may also end at the root `held`
/// that this device opened before; its history carries on from there.
fn open_root_from(
    bundles: &[Vec<u8>],
    expected: &Hash,
    context: (&str, &str, u64),
    device: &Hash,
    hpke_seed: &Key,
    pq_seed: Option<&Key>,
    held: Option<&RootKeys>,
) -> Result<(Zeroizing<Key>, History)> {
    let current = current_any_bundle(bundles, expected, context)?;
    let opened = match &current {
        AnyRootBundle::V2V3(b) => {
            let c = &b.body.context;
            let device_hex = hex::encode(**device);
            let envelope = b
                .body
                .envelopes
                .iter()
                .find(|e| e.device == device_hex)
                .ok_or(Error::DeviceNotApproved)?;
            hpke_open(
                hpke_seed,
                &crate::crypto::HpkeEnvelope {
                    enc: envelope.enc.clone(),
                    ciphertext: envelope.ciphertext.clone(),
                },
                &device_context(c, &device_hex),
            )?
        }
        AnyRootBundle::V4(b) => {
            let c = &b.body.context;
            let account = AccountId::from_str(&c.account).map_err(|_| Error::IntegrityFailed)?;
            let envelope = b
                .body
                .envelopes
                .iter()
                .find(|e| e.device == *device)
                .ok_or(Error::DeviceNotApproved)?;
            match envelope.suite.as_str() {
                XWING_SUITE => {
                    let seed = pq_seed.ok_or(Error::DeviceNotApproved)?;
                    let expected_digest = pq_kem_key_digest(XWING_SUITE, &xwing_public(seed));
                    ensure(
                        envelope.key_digest == expected_digest,
                        Error::IntegrityFailed,
                    )?;
                    let ctx = device_context_v4(
                        XWING_SUITE,
                        &c.environment,
                        &account,
                        c.generation,
                        device,
                    );
                    xwing_open(
                        seed,
                        &XWingEnvelope {
                            enc: envelope.enc.clone(),
                            ciphertext: envelope.ciphertext.clone(),
                        },
                        &ctx,
                    )?
                }
                CLASSIC_HPKE_SUITE => {
                    let expected_digest = sha256(&hpke_public(hpke_seed));
                    ensure(
                        envelope.key_digest == expected_digest,
                        Error::IntegrityFailed,
                    )?;
                    let ctx = device_context_v4(
                        CLASSIC_HPKE_SUITE,
                        &c.environment,
                        &account,
                        c.generation,
                        device,
                    );
                    hpke_open(
                        hpke_seed,
                        &crate::crypto::HpkeEnvelope {
                            enc: envelope.enc.clone(),
                            ciphertext: envelope.ciphertext.clone(),
                        },
                        &ctx,
                    )?
                }
                _ => return Err(Error::IntegrityFailed),
            }
        }
    };
    walk_any_chain(bundles, current, &opened, held)
}

/// Open the current bundle's vetKD recovery envelope and walk its
/// previous-root chain (supports v2, v3, and v4 with `VetKdClassic`).
///
/// # Errors
/// Returns `Error::Forbidden` if vetKD recovery is absent and
/// `Error::IntegrityFailed` for a mismatched key or broken chain.
pub fn open_recovered(
    bundles: &[Vec<u8>],
    expected: &Hash,
    context: (&str, &str, u64),
    vetkey: &VetKey,
) -> Result<(Zeroizing<Key>, History)> {
    let current = current_any_bundle(bundles, expected, context)?;
    let recovery = match &current {
        AnyRootBundle::V2V3(b) => b.body.recovery.as_ref(),
        AnyRootBundle::V4(b) => b.body.recovery.as_ref(),
    }
    .ok_or(Error::Forbidden)?;
    let ciphertext =
        IbeCiphertext::deserialize(&unb64(recovery)?).map_err(|_| Error::IntegrityFailed)?;
    let opened = Zeroizing::new(
        ciphertext
            .decrypt(vetkey)
            .map_err(|_| Error::IntegrityFailed)?,
    );
    walk_any_chain(bundles, current, &opened, None)
}

/// Open a RootBundle v4 offline `PQ Recovery Kit` envelope using the paper
/// card's `PqRecoveryKit` and walk the entire `previous` chain (including
/// historical pre-PQ v3/v2 bundles).
///
/// # Errors
/// Returns `Error::Forbidden` if the bundle carries no offline recovery
/// envelope, and `Error::IntegrityFailed` on card mismatch, bad ciphertext, or
/// broken history links.
pub fn open_offline_recovered(
    bundles: &[Vec<u8>],
    expected: &Hash,
    context: (&str, &str, u64),
    kit: &PqRecoveryKit,
) -> Result<(Zeroizing<Key>, History)> {
    let current = current_any_bundle(bundles, expected, context)?;
    let AnyRootBundle::V4(b) = &current else {
        return Err(Error::Forbidden);
    };
    let offline = b.body.offline_recovery.as_ref().ok_or(Error::Forbidden)?;
    ensure(
        offline.kit_id.as_slice() == kit.kit_id.as_slice()
            && offline.suite == XWING_SUITE
            && offline.key_digest == kit.public_digest(),
        Error::IntegrityFailed,
    )?;
    let c = &b.body.context;
    let account = AccountId::from_str(&c.account).map_err(|_| Error::IntegrityFailed)?;
    let ctx = offline_recovery_context(
        &offline.suite,
        &c.environment,
        &account,
        c.generation,
        &kit.kit_id,
    );
    let opened = xwing_open(
        &kit.seed,
        &XWingEnvelope {
            enc: offline.enc.clone(),
            ciphertext: offline.ciphertext.clone(),
        },
        &ctx,
    )?;
    walk_any_chain(bundles, current, &opened, None)
}

/// The current bundle (v2, v3, or v4), checked against the committed digest and context.
fn current_any_bundle(
    bundles: &[Vec<u8>],
    expected: &Hash,
    context: (&str, &str, u64),
) -> Result<AnyRootBundle> {
    ensure(
        !bundles.is_empty() && bundles.len() <= MAX_CHAIN,
        Error::QuotaExceeded,
    )?;
    let current = parse_any_bundle(&bundles[0])?;
    let c = current.context();
    ensure(
        bundle_digests_any(&current)?.bundle == *expected
            && (c.account.as_str(), c.environment.as_str(), c.generation) == context,
        Error::IntegrityFailed,
    )?;
    Ok(current)
}

/// Check the opened root against the current bundle's commitment, then
/// follow its previous-root links through `bundles[1..]` across mixed v4/v3/v2,
/// to the first bundle or to the one `held` was opened from.
fn walk_any_chain(
    bundles: &[Vec<u8>],
    current: AnyRootBundle,
    opened: &[u8],
    held: Option<&RootKeys>,
) -> Result<(Zeroizing<Key>, History)> {
    let root: Key = opened.try_into().map_err(|_| Error::IntegrityFailed)?;
    let root = Zeroizing::new(root);
    ensure(
        commitment(&root) == current.commitment(),
        Error::IntegrityFailed,
    )?;
    let root_ctx = current.context().clone();
    let mut history = BTreeMap::new();
    let mut cursor_gen = root_ctx.generation;
    let mut cursor_prev = current.previous().cloned();
    let mut key = root.clone();
    for bytes in &bundles[1..] {
        let link = cursor_prev.clone().ok_or(Error::IntegrityFailed)?;
        // Earlier bundles are authenticated by the chain: the link names
        // their bytes and the sealed root must match their commitment.
        ensure(
            hex::encode(*sha256(bytes)) == link.digest,
            Error::IntegrityFailed,
        )?;
        let previous = decode_any_bundle_checked_body(bytes)?;
        let prev_ctx = previous.context();
        ensure(
            prev_ctx.generation == link.generation
                && prev_ctx.account == root_ctx.account
                && prev_ctx.environment == root_ctx.environment,
            Error::IntegrityFailed,
        )?;
        let prior = open_previous(&key, &root_ctx.account, cursor_gen, &link)?;
        ensure(
            commitment(&prior) == previous.commitment(),
            Error::IntegrityFailed,
        )?;
        history.insert(link.generation, prior.clone());
        key = prior;
        cursor_gen = prev_ctx.generation;
        cursor_prev = previous.previous().cloned();
    }
    if let Some(link) = cursor_prev {
        let held = held
            .filter(|held| held.opened(&link))
            .ok_or(Error::RecoveryIncomplete)?;
        let prior = open_previous(&key, &root_ctx.account, cursor_gen, &link)?;
        ensure(*prior == *held.root, Error::IntegrityFailed)?;
        history.extend(held.history.iter().map(|(g, k)| (*g, k.clone())));
        history.insert(held.generation, prior);
    }
    Ok((root, history))
}

/// The root a bundle of `generation` links to, sealed under its own `key`.
fn open_previous(
    key: &Key,
    account: &str,
    generation: u64,
    link: &PreviousRoot,
) -> Result<Zeroizing<Key>> {
    let prior = open(
        key,
        &link.envelope,
        &previous_context(account, generation, link),
    )?;
    let prior: Key = prior
        .as_slice()
        .try_into()
        .map_err(|_| Error::IntegrityFailed)?;
    Ok(Zeroizing::new(prior))
}

#[derive(Serialize, Deserialize)]
struct RootJob {
    op_id: Hash,
    expected_generation: u64,
    context: Option<RootContext>,
    candidate: Option<ByteArray<32>>,
    bytes: Option<ByteBuf>,
    plan: Option<UploadPlan>,
    /// True when this job abandons unreachable history via `ResetContentRoot`.
    #[serde(default)]
    reset: bool,
    /// A silent upgrade can resume without waiting for an approval runner.
    #[serde(default)]
    pq_upgrade: bool,
}

enum RootChange {
    Rotate,
    Reset,
    UpgradePq,
}

impl RootJob {
    /// Schema 4 does not prove that the home accepts v3 commitments. A
    /// previously prepared v3 draft must get new immutable upload bytes.
    /// The caller first reconciles the account journal and checks whether
    /// this exact bundle already committed; committed roots are never rebuilt.
    fn legacy_format(&mut self, recovery_enabled: Option<bool>) -> Result<bool> {
        if recovery_enabled.is_none()
            && let Some(bytes) = &self.bytes
            && parse_any_bundle(bytes)?.format() == ROOT_FORMAT
        {
            self.bytes = None;
            self.plan = None;
            return Ok(true);
        }
        Ok(false)
    }

    /// An unreserved job can continue; a prepared bundle is reusable only
    /// under the reservation and security epoch it was signed for.
    fn reservation_current(&self, slot: Option<&RootReservation>, epoch: u64, now: u64) -> bool {
        self.context.as_ref().is_none_or(|context| {
            slot.is_some_and(|slot| {
                slot.op_id == self.op_id
                    && slot.expected_generation == self.expected_generation
                    && slot.generation == context.generation
                    && slot.security_epoch == context.security_epoch
                    && slot.security_epoch == epoch
                    && slot.expires_at > now
            })
        })
    }

    /// After a definitive upload expiry, reconcile before replacing its
    /// immutable plan. Keep the candidate, bundle and IC reservation intact.
    /// An unknown read or cancellation leaves the saved job untouched.
    async fn renew_upload<H: Hold>(&mut self, h: &H) -> Result<()> {
        let plan = self.plan.as_ref().ok_or(Error::IntegrityFailed)?;
        let base = h.with(|c| c.base()).await?;
        match crate::upload::cancel_upload(h, &plan.upload_id).await {
            // A finalize may have won the race with cancellation. Read it
            // again below and reuse the committed upload in that case.
            Ok(()) | Err(Error::VersionConflict) => {}
            Err(error) => return Err(error),
        }
        if let Some(status) = h
            .find(&format!("{base}/uploads/{}", plan.upload_id))
            .await?
        {
            let stored: UploadPlan = serde_json::from_value(status["plan"].clone())
                .map_err(|_| Error::IntegrityFailed)?;
            ensure(stored == *plan, Error::IdempotencyConflict)?;
            if status["status"] == "committed" {
                return Ok(());
            }
            ensure(status["status"] == "aborted", Error::ExecutionUnknown)?;
        }
        let mut fresh = plan.clone();
        fresh.upload_id = random_hex();
        fresh.expires_at = crate::upload::expires_at(now_ms());
        self.plan = Some(fresh);
        h.with(|c| c.workspace.put_private(c.keys()?, ROOT_JOB, self))
            .await
    }
}

#[derive(Deserialize)]
struct RootPointer {
    upload_id: String,
    digest: String,
    root_generation: u64,
}

/// Read the committed bundle chain, current first, with no client lock across
/// downloads. A device that opened an earlier root needs only what came after
/// it, so with `held` the chain ends where that root's bundle would follow.
pub(crate) async fn root_bundles<H: Hold>(
    h: &H,
    generation: u64,
    held: bool,
) -> Result<(Vec<Vec<u8>>, String)> {
    let base = h.with(|c| c.base()).await?;
    let value = h.get(&format!("{base}/root")).await?;
    let pointer: RootPointer =
        serde_json::from_value(value["root"].clone()).map_err(|_| Error::IntegrityFailed)?;
    hex_id(&pointer.upload_id)?;
    // The relay may have learned of a rotation since we read the commitment.
    if pointer.root_generation > generation {
        return Err(Error::PolicyStale);
    }
    ensure(
        pointer.root_generation == generation,
        Error::IntegrityFailed,
    )?;
    let mut bundles =
        vec![crate::upload::download(h, &pointer.upload_id, "manifest", &pointer.digest).await?];
    let mut link = parse_any_bundle(&bundles[0])?.previous().cloned();
    while let Some(previous) = link {
        if held
            && h.with(|c| Ok(c.root.as_ref().is_some_and(|r| r.opened(&previous))))
                .await?
        {
            break;
        }
        ensure(bundles.len() < MAX_CHAIN, Error::RecoveryIncomplete)?;
        let bytes =
            crate::upload::download(h, &previous.upload_id, "manifest", &previous.digest).await?;
        link = decode_any_bundle_checked_body(&bytes)?.previous().cloned();
        bundles.push(bytes);
    }
    Ok((bundles, pointer.upload_id))
}

/// An unupgraded VaultUnlock device must also be able to walk every previous
/// bundle. Downgrading the current root leaves older v4 bundles in that chain.
pub(crate) async fn check_classic_pairing_root<H: Hold>(h: &H, state: &AccountState) -> Result<()> {
    let Some(current) = &state.info.current_root else {
        return Ok(());
    };
    ensure(current.suite != ROOT_SUITE_V4, Error::UnsupportedProtocol)?;
    if state.security.pq.is_some() {
        let (bundles, _) = root_bundles(h, current.generation, false).await?;
        ensure(
            bundle_digests(&parse_bundle(&bundles[0])?)?.bundle == current.bundle_digest,
            Error::PolicyStale,
        )?;
        for bytes in &bundles[1..] {
            if matches!(decode_any_bundle_checked_body(bytes)?, AnyRootBundle::V4(_)) {
                return Err(Error::UnsupportedProtocol);
            }
        }
    }
    Ok(())
}

/// Open an existing commitment for this device. Recheck the session, device grant
/// and certified commitment before storing the keys fetched across network waits.
pub(crate) fn open_committed<H: Hold>(
    h: &H,
    generation: u64,
    digest: Hash,
) -> BoxFuture<'_, Result<()>> {
    // Root downloads are infrequent. Keep their state off the daemon's unlock and approval stacks.
    Box::pin(async move {
        let h = Unlocked::new(h).await?;
        let authorize = |c: &mut Client| {
            let state = c.fresh()?;
            let device = state.active(&c.workspace.meta.device_id)?;
            ensure(
                device.input.capabilities.contains(&Capability::VaultUnlock),
                Error::Forbidden,
            )?;
            ensure(
                state.snapshot.content_root_generation == generation
                    && state.snapshot.content_root_digest == Some(digest),
                Error::PolicyStale,
            )
        };
        h.signed(authorize).await?;
        let (bundles, upload_id) = root_bundles(&h, generation, true).await?;
        h.signed(|c| {
            authorize(c)?;
            let keys = c.keys()?;
            let (root, history) = open_root_from(
                &bundles,
                &digest,
                (&h.account.to_string(), c.environment(), generation),
                &c.workspace.meta.device_id,
                &keys.hpke,
                keys.pq_hpke.as_deref(),
                c.root.as_ref(),
            )?;
            c.keep_root(
                generation,
                digest,
                &bundles[0],
                upload_id.clone(),
                root,
                history,
            )
        })
        .await?;
        Ok(())
    })
}

impl Client {
    /// Recognize the interrupted v3 draft produced for a legacy account by
    /// earlier clients. This only reopens an already-approved root operation;
    /// rotation still reconciles and verifies fresh certified state.
    pub(crate) fn legacy_root_draft(&self) -> Result<bool> {
        if self
            .security
            .as_ref()
            .is_none_or(|s| s.snapshot.schema != 4)
        {
            return Ok(false);
        }
        match self.workspace.private::<RootJob>(self.keys()?, ROOT_JOB)? {
            Some(mut job) => job.legacy_format(None),
            None => Ok(false),
        }
    }

    /// The authenticated content-root key of `generation`, derived offline from
    /// the pinned mainnet vetKD master key in `Production` and verified against
    /// `certified_root_public_key`'s IC subnet certificate in `Staging`/`Local`.
    ///
    /// # Errors
    /// Any mismatch or invalid certificate returns `Error::IntegrityFailed`.
    pub async fn recovery_key(
        &self,
        account: &AccountId,
        generation: u64,
        home_cose: candid::Principal,
    ) -> Result<RecoveryKey> {
        nonzero(account.as_slice())?;
        ensure(generation > 0, Error::InvalidInput("generation".into()))?;
        if self.config.environment == Environment::Production {
            return derive_mainnet_recovery_key(home_cose, &Environment::Production, "key_1");
        }
        let ic = self.session()?.ic.clone();
        let certified: Result<dmsg_types::cose::CertifiedKeyDescriptor> = ic
            .query(
                home_cose,
                "certified_root_public_key",
                (account, generation),
            )
            .await?;
        let certified = certified?;
        verify_certified_recovery_key(
            &certified,
            account,
            generation,
            home_cose,
            &self.config.environment,
            &ic.root_key(),
            now_ms(),
        )
    }

    /// The upload plan of a root rotation in flight.
    pub(crate) fn root_plan(&self) -> Result<Option<UploadPlan>> {
        Ok(self
            .workspace
            .private::<RootJob>(self.keys()?, ROOT_JOB)?
            .and_then(|job| job.plan))
    }

    pub(crate) fn initial_setup_pending(&self) -> Result<bool> {
        let Some(security) = &self.security else {
            return Ok(false);
        };
        let Some(digest) = security.snapshot.content_root_digest else {
            return Ok(true);
        };
        // The commit may already be visible even though this device has
        // yet to activate its saved candidate. Other devices still pair.
        let job = self.workspace.private::<RootJob>(self.keys()?, ROOT_JOB)?;
        Ok(job.is_some_and(|j| {
            j.expected_generation == 0
                && j.plan.is_some_and(|p| p.object_id == hex::encode(*digest))
        }))
    }

    /// Initial setup can pause in `"locked"` right after binding the new
    /// account, before the device's first hardware unlock finishes.
    pub(crate) fn locked_initial_setup_pending(&self) -> Result<bool> {
        let (Some(account), Some(security)) = (&self.workspace.meta.account, &self.security) else {
            return Ok(false);
        };
        if self.login.as_ref().is_none_or(|l| l.expires_at <= now_ms())
            || self.keys.is_some()
            || security.snapshot.account_id != account.id
            || security.snapshot.content_root_digest.is_some()
        {
            return Ok(false);
        }
        Ok(self.workspace.store.sealed(ROOT)?.is_none())
    }

    pub(crate) fn save_root(&self, keys: &RootKeys) -> Result<()> {
        let record = RootRecord {
            generation: keys.generation,
            digest: keys.commitment()?.digest,
            sha256: keys.commitment()?.sha256.clone(),
            upload_id: keys.commitment()?.upload_id.clone(),
            root: ByteArray::new(*keys.root),
            history: keys
                .history
                .iter()
                .map(|(g, k)| (*g, ByteArray::new(**k)))
                .collect(),
        };
        self.workspace.put_private(self.keys()?, ROOT, &record)
    }

    pub(crate) fn missing_committed_root(
        &self,
        state: &crate::account::Security,
    ) -> Option<(u64, Hash)> {
        let generation = state.snapshot.content_root_generation;
        let digest = state.snapshot.content_root_digest?;
        if self
            .root
            .as_ref()
            .is_some_and(|r| r.generation == generation && r.committed_digest() == Some(digest))
        {
            None
        } else {
            Some((generation, digest))
        }
    }

    /// Load the root this device holds, and fetch the committed one when
    /// the account has moved past it.
    ///
    /// # Errors
    /// Returns `Error::DeviceNotApproved` when the committed bundle is not
    /// wrapped to this device.
    pub(crate) async fn load_root(&mut self) -> Result<()> {
        if let Some(record) = self.workspace.private::<RootRecord>(self.keys()?, ROOT)? {
            self.root = Some(RootKeys {
                generation: record.generation,
                committed: Some(Commitment {
                    digest: record.digest,
                    sha256: record.sha256,
                    upload_id: record.upload_id,
                }),
                root: Zeroizing::new(*record.root),
                history: record
                    .history
                    .into_iter()
                    .map(|(g, k)| (g, Zeroizing::new(*k)))
                    .collect(),
            });
        }
        // Unlock already checked the user home's certified security. A
        // matching local root needs no relay request. A fresh, certified
        // empty root also has nothing to download on a new device.
        let up_to_date = match &self.security {
            Some(state) if self.root.is_some() => self.missing_committed_root(state).is_none(),
            Some(state) => {
                state.snapshot.content_root_digest.is_none() && state.expires_at() > now_ms()
            }
            None => self.root.is_some(), // Offline fast unlock with a stored root.
        };
        if up_to_date {
            return Ok(());
        }
        let state = self.cloud_state().await?;
        if let Some((generation, digest)) = self.missing_committed_root(&state) {
            open_committed(&self.hold(), generation, digest).await?;
        }
        Ok(())
    }

    /// Download the committed bundle chain and open it with this device's envelope.
    ///
    /// # Errors
    /// As [`open_root`].
    pub async fn open_current(&mut self) -> Result<()> {
        let state = self.cloud_state().await?;
        let generation = state.snapshot.content_root_generation;
        let digest = state
            .snapshot
            .content_root_digest
            .ok_or(Error::RecoveryIncomplete)?;
        open_committed(&self.hold(), generation, digest).await
    }

    /// Keep an opened committed root as this device's root.
    pub(crate) fn keep_root(
        &mut self,
        generation: u64,
        digest: Hash,
        bundle: &[u8],
        upload_id: String,
        root: Zeroizing<Key>,
        history: History,
    ) -> Result<()> {
        let keys = RootKeys {
            generation,
            committed: Some(Commitment {
                digest,
                sha256: hex::encode(*sha256(bundle)),
                upload_id,
            }),
            root,
            history,
        };
        self.save_root(&keys)?;
        self.root = Some(keys);
        Ok(())
    }

    /// Finish initial setup against fresh certified state. A committed root
    /// is opened, never replaced; an interrupted initial job keeps its bytes
    /// unless its reservation can no longer commit.
    pub(crate) async fn initialize_root(&mut self) -> Result<u64> {
        let state = self.reconciled_root_state().await?;
        self.check_revoked(&state.security)?;
        state.active(&self.workspace.meta.device_id)?;
        let job = self.workspace.private::<RootJob>(self.keys()?, ROOT_JOB)?;
        if let Some(current) = &state.info.current_root {
            // Another device's committed root also settles initial setup.
            // Never discard a later rotation that this entry point did not start.
            if let Some(job) = job.filter(|j| j.expected_generation == 0) {
                if let Some(bytes) = &job.bytes
                    && bundle_digests_any(&parse_any_bundle(bytes)?)?.bundle
                        == current.bundle_digest
                {
                    return self.activate(job, current);
                }
                self.load_root().await?;
                self.workspace.delete_private(ROOT_JOB)?;
            } else {
                self.load_root().await?;
            }
            return Ok(self.roots()?.generation);
        }
        ensure(self.root.is_none(), Error::IntegrityFailed)?;
        ensure(
            job.as_ref().is_none_or(|j| j.expected_generation == 0),
            Error::IntegrityFailed,
        )?;
        self.advance_root(state, job, RootChange::Rotate, None)
            .await
    }

    /// Commit a new root generation wrapped to every active device holding
    /// `VaultUnlock`. Interrupted runs resume with the same reservation,
    /// root key and bundle bytes.
    ///
    /// # Errors
    /// Returns `Error::VersionConflict` when another device committed first
    /// and `Error::RecoveryIncomplete` when this device has not opened the
    /// current root yet.
    pub async fn rotate_root(&mut self) -> Result<u64> {
        self.rotate_root_with_pairing_key(None).await
    }

    pub(crate) async fn rotate_root_with_pairing_key(
        &mut self,
        pairing_key: Option<(Hash, &[u8])>,
    ) -> Result<u64> {
        let state = self.reconciled_root_state().await?;
        let job = self.workspace.private(self.keys()?, ROOT_JOB)?;
        self.advance_root(state, job, RootChange::Rotate, pairing_key)
            .await
    }

    /// Commit a brand-new root generation without a `previous` link via
    /// `AccountCommand::ResetContentRoot` after delayed recovery when the old
    /// root key (or paper card) is permanently unavailable.
    ///
    /// # Errors
    /// Returns `Error::Forbidden` if the home has not authorized a post-recovery
    /// content-root reset for this device, or `Error::VersionConflict` on races.
    pub async fn reset_content_root_after_recovery(&mut self) -> Result<u64> {
        let state = self.reconciled_root_state().await?;
        let job = self.workspace.private(self.keys()?, ROOT_JOB)?;
        self.advance_root(state, job, RootChange::Reset, None).await
    }

    pub(crate) fn pq_upgrade_pending(&self) -> Result<bool> {
        let Some(keys) = &self.keys else {
            return Ok(false);
        };
        if self.session().is_err() || self.root.is_none() {
            return Ok(false);
        }
        Ok(self
            .workspace
            .private::<RootJob>(keys, ROOT_JOB)?
            .is_some_and(|job| job.pq_upgrade))
    }

    /// Silently upgrade a classical content root to `RootBundle v4` when this
    /// unlocked administrator device holds the current root and every active
    /// `VaultUnlock` device has registered a certified X-Wing key.
    ///
    /// Returns `Ok(Some(generation))` when a new v4 root was committed and
    /// `Ok(None)` when already upgraded or not eligible.
    ///
    /// # Errors
    /// Returns root rotation errors on network or conflict failures.
    pub async fn upgrade_pq_root_if_ready(&mut self) -> Result<Option<u64>> {
        if self.keys.is_none() || self.session().is_err() || self.root.is_none() {
            return Ok(None);
        }
        let job = self.workspace.private::<RootJob>(self.keys()?, ROOT_JOB)?;
        if job.as_ref().is_some_and(|job| job.pq_upgrade) {
            return self.rotate_root().await.map(Some);
        }
        if job.is_some() || self.pending()?.is_some() {
            return Ok(None);
        }
        let account = self.account()?.clone();
        let state = self.refresh(account.home, &account.id).await?;
        if !crate::account::is_pq_root_upgrade_ready(&state, &self.workspace.meta.device_id) {
            return Ok(None);
        }
        let current_matches = state
            .info
            .current_root
            .as_ref()
            .map(|c| (c.generation, c.bundle_digest))
            == self
                .root
                .as_ref()
                .and_then(|r| Some((r.generation, r.committed_digest()?)));
        if !current_matches {
            return Ok(None);
        }
        self.advance_root(state, None, RootChange::UpgradePq, None)
            .await
            .map(Some)
    }

    async fn reconciled_root_state(&mut self) -> Result<AccountState> {
        let resumed = match self.resume().await {
            Ok(journal) => journal.is_some(),
            Err(Error::Expired) => true,
            Err(error) => return Err(error),
        };
        let account = self.account()?.clone();
        if !resumed && let Some(state) = self.take_fresh_verified_account(&account.id, now_ms())? {
            return Ok(state);
        }
        self.refresh(account.home, &account.id).await
    }

    async fn resolve_pq_root_policy(
        &self,
        state: &AccountState,
    ) -> Result<(ContentRecoveryMode, bool)> {
        let Some(pq_info) = fetch_account_pq(&self.session()?.ic, &state.security).await? else {
            let mode = if state.info.recovery_enabled.unwrap_or(true) {
                ContentRecoveryMode::VetKdClassic
            } else {
                ContentRecoveryMode::None
            };
            return Ok((mode, false));
        };
        Ok((pq_info.content_recovery, pq_info.pq_lock))
    }

    async fn advance_root(
        &mut self,
        mut state: AccountState,
        job: Option<RootJob>,
        change: RootChange,
        pairing_key: Option<(Hash, &[u8])>,
    ) -> Result<u64> {
        let reset = matches!(change, RootChange::Reset);
        let account = self.account()?.clone();
        let current = state.info.current_root.clone();
        let mut job = match job {
            Some(job) => {
                ensure(job.reset == reset, Error::IdempotencyConflict)?;
                job
            }
            None => {
                if !reset {
                    ensure(
                        current.as_ref().map(|c| (c.generation, c.bundle_digest))
                            == self
                                .root
                                .as_ref()
                                .and_then(|r| Some((r.generation, r.committed_digest()?))),
                        Error::RecoveryIncomplete,
                    )?;
                }
                let op_id = if !reset && current.is_none() {
                    self.confirmed_create_root_op_id(&account.id)?
                } else {
                    None
                }
                .unwrap_or_else(|| Hash::new(crate::crypto::random_id()));
                RootJob {
                    op_id,
                    expected_generation: current.as_ref().map_or(0, |c| c.generation),
                    context: None,
                    candidate: None,
                    bytes: None,
                    plan: None,
                    reset,
                    pq_upgrade: matches!(change, RootChange::UpgradePq),
                }
            }
        };
        let save = |client: &Self, job: &RootJob| {
            client.workspace.put_private(client.keys()?, ROOT_JOB, job)
        };
        if let Some(bytes) = &job.bytes {
            let digests = bundle_digests_any(&parse_any_bundle(bytes)?)?;
            if let Some(current) = &current
                && current.bundle_digest == digests.bundle
            {
                return self.activate(job, current);
            }
        }
        if current.as_ref().map_or(0, |c| c.generation) != job.expected_generation {
            // Another device won; this reservation can never commit.
            self.workspace.delete_private(ROOT_JOB)?;
            return Err(Error::VersionConflict);
        }
        if reset {
            let info = fetch_account_pq(&self.session()?.ic, &state.security).await?;
            ensure(
                crate::recovery::can_reset_root(
                    &state.security,
                    info.as_ref(),
                    &self.workspace.meta.device_id,
                ),
                Error::Forbidden,
            )?;
        }
        save(self, &job)?;
        // A policy change invalidates an unfinished reservation. Its candidate
        // has never become a content key; rebuild it under the current policy.
        if job.context.is_some()
            && !job.reservation_current(
                state.info.root_slot.as_ref(),
                state.info.security_epoch,
                now_ms(),
            )
        {
            job.op_id = Hash::new(crate::crypto::random_id());
            job.context = None;
            job.candidate = None;
            job.bytes = None;
            job.plan = None;
            save(self, &job)?;
        }
        if job.legacy_format(state.info.recovery_enabled)? {
            save(self, &job)?;
        }
        if job.context.is_none() {
            let device = state.active(&self.workspace.meta.device_id)?;
            ensure(
                device.input.capabilities.contains(&Capability::VaultUnlock),
                Error::Forbidden,
            )?;
            let live = state
                .info
                .root_slot
                .clone()
                .filter(|s| s.expires_at > now_ms().max(state.security.certified_at));
            let slot = match live {
                Some(slot) => slot,
                None => {
                    state = self
                        .mutate_with_state(
                            &state,
                            AccountCommand::ReserveRoot {
                                expected_generation: job.expected_generation,
                                op_id: job.op_id,
                            },
                            None,
                        )
                        .await?;
                    state.info.root_slot.clone().ok_or(Error::PolicyStale)?
                }
            };
            ensure(slot.op_id == job.op_id, Error::VersionConflict)?;
            job.context = Some(RootContext {
                account: account.id.to_string(),
                environment: crate::config::environment_name(&self.config.environment).into(),
                generation: slot.generation,
                op_id: hex::encode(*job.op_id),
                security_epoch: slot.security_epoch,
            });
            save(self, &job)?;
        }
        let context = job.context.clone().ok_or(Error::IntegrityFailed)?;
        if job.bytes.is_none() {
            let slot = state
                .info
                .root_slot
                .as_ref()
                .ok_or(Error::VersionConflict)?;
            ensure(
                slot.op_id == job.op_id
                    && slot.expires_at > now_ms()
                    && slot.security_epoch == state.info.security_epoch,
                Error::VersionConflict,
            )?;
            let (content_recovery, pq_lock) = self.resolve_pq_root_policy(&state).await?;
            let vault_devices: Vec<(Hash, Hash)> = state
                .info
                .devices
                .iter()
                .filter(|(_, d)| {
                    d.revoked_at.is_none()
                        && d.input.capabilities.contains(&Capability::VaultUnlock)
                })
                .map(|(id, d)| (*id, d.input.hpke_pub))
                .collect();
            let all_vault_pq = state.security.all_vault_devices_pq();
            let use_v4 = state.security.pq.is_some()
                && (matches!(content_recovery, ContentRecoveryMode::OfflinePqKit { .. })
                    || pq_lock
                    || all_vault_pq);
            let recovery = if matches!(content_recovery, ContentRecoveryMode::VetKdClassic) {
                Some(
                    self.recovery_key(&account.id, context.generation, state.info.home_cose)
                        .await?,
                )
            } else {
                None
            };
            let offline_target = match &content_recovery {
                ContentRecoveryMode::OfflinePqKit {
                    kit_id,
                    suite,
                    rk_pub,
                } => Some(OfflineRecoveryTarget {
                    kit_id: *kit_id.as_ref(),
                    suite: suite.clone(),
                    public_key: rk_pub.to_vec(),
                }),
                _ => None,
            };
            let verified_pq_keys = if use_v4 && !state.security.pq_commitments.is_empty() {
                let ic = self.session()?.ic.clone();
                let device_ids: Vec<Hash> = vault_devices
                    .iter()
                    .filter(|(id, _)| state.security.pq_commitments.contains_key(id))
                    .map(|(id, _)| *id)
                    .collect();
                let mut local_keys: Vec<_> = pairing_key.into_iter().collect();
                if let Some(key) = &self.workspace.meta.pq_hpke_pub {
                    local_keys.push((self.workspace.meta.device_id, key.as_slice()));
                }
                for ((queued_account, _), (device_id, item)) in &self.pending_pq_mirrors {
                    if *queued_account == account.id && item.kind == "kem" {
                        local_keys.push((*device_id, item.public_key.as_slice()));
                    }
                }
                fetch_verified_device_pq_keys(
                    &ic,
                    &self.cloud,
                    &state.security,
                    device_ids,
                    &local_keys,
                )
                .await?
            } else {
                BTreeMap::new()
            };
            let candidate = *job
                .candidate
                .get_or_insert_with(|| ByteArray::new(random_key()));
            save(self, &job)?;
            let previous = if job.reset {
                None
            } else {
                self.root
                    .as_ref()
                    .map(|r| -> Result<_> {
                        let proof = r.commitment()?;
                        Ok(PreviousLink {
                            digest: &proof.sha256,
                            upload_id: &proof.upload_id,
                            generation: r.generation,
                            root: &r.root,
                        })
                    })
                    .transpose()?
            };
            let bytes = if use_v4 {
                let mut recipients = Vec::with_capacity(vault_devices.len());
                for (device, hpke_pub) in &vault_devices {
                    if let Some(key) = verified_pq_keys.get(device) {
                        recipients.push(RecipientV4 {
                            device: *device,
                            key: RecipientKeyV4::XWing(key.clone()),
                        });
                    } else {
                        ensure(!pq_lock, Error::Forbidden)?;
                        recipients.push(RecipientV4 {
                            device: *device,
                            key: RecipientKeyV4::Classic(*hpke_pub),
                        });
                    }
                }
                wrap_root_v4(
                    &context,
                    &candidate,
                    &recipients,
                    recovery.as_ref(),
                    offline_target.as_ref(),
                    (&self.workspace.meta.device_id, &self.keys()?.signing),
                    previous,
                )?
            } else {
                let recipients: Vec<Recipient> = vault_devices
                    .iter()
                    .map(|(device, hpke_pub)| Recipient {
                        device: *device,
                        hpke_pub: *hpke_pub,
                    })
                    .collect();
                // A missing certified recovery policy is the legacy contract:
                // recovery stays enabled and both the bytes and commitment use v2.
                // Only an explicit policy proves support for the v3 root contract.
                let format = if state.info.recovery_enabled.is_some() {
                    ROOT_FORMAT
                } else {
                    LEGACY_FORMAT
                };
                wrap_root_format(
                    format,
                    &context,
                    &candidate,
                    &recipients,
                    recovery.as_ref(),
                    (&self.workspace.meta.device_id, &self.keys()?.signing),
                    previous,
                )?
            };
            job.bytes = Some(ByteBuf::from(bytes));
            save(self, &job)?;
        }
        let bytes = job.bytes.clone().ok_or(Error::IntegrityFailed)?.into_vec();
        let reference = root_reference_any(&parse_any_bundle(&bytes)?)?;
        let placeholder = canonical(&Vec::<u8>::new());
        let mut fresh = job.plan.is_none();
        let plan = job
            .plan
            .get_or_insert_with(|| UploadPlan {
                management: None,
                upload_id: random_hex(),
                // The relay serves the committed root by its certified digest.
                object_id: hex::encode(*reference.bundle_digest),
                version_id: random_hex(),
                root_generation: context.generation,
                epoch: 0,
                control_head: None,
                kind: "root".into(),
                chunks: vec![ChunkRef {
                    digest: hex::encode(*sha256(&placeholder)),
                    size: placeholder.len() as u64,
                }],
                manifest_digest: hex::encode(*sha256(&bytes)),
                manifest_size: bytes.len() as u64,
                expires_at: crate::upload::expires_at(now_ms()),
            })
            .clone();
        save(self, &job)?;
        self.workspace
            .store
            .put_chunk(&plan.chunks[0].digest, &placeholder)?;
        let mut renewed = false;
        loop {
            let plan = job.plan.as_ref().ok_or(Error::IntegrityFailed)?;
            let attempt_fresh = std::mem::replace(&mut fresh, false);
            match self
                .upload(
                    &self.base()?,
                    plan,
                    &bytes,
                    crate::files::Source::Store,
                    attempt_fresh,
                )
                .await
            {
                Err(Error::ResultExpired) if !renewed => {
                    job.renew_upload(&self.hold()).await?;
                    renewed = true;
                }
                result => {
                    result?;
                    break;
                }
            }
        }
        let command = if job.reset {
            AccountCommand::ResetContentRoot {
                expected_generation: job.expected_generation,
                op_id: job.op_id,
                root: reference.clone(),
            }
        } else {
            AccountCommand::CommitRoot {
                expected_generation: job.expected_generation,
                op_id: job.op_id,
                root: reference.clone(),
            }
        };
        match self
            .dispatch_mutation_with_state(&state, command.clone(), None)
            .await
        {
            Ok(()) => {}
            Err(Error::VersionConflict) => {
                let latest = self.refresh(account.home, &account.id).await?;
                if let Some(current) = &latest.info.current_root
                    && current.bundle_digest == reference.bundle_digest
                {
                    return self.activate(job, current);
                }
                ensure(
                    latest.info.account_version != state.info.account_version
                        && job.reservation_current(
                            latest.info.root_slot.as_ref(),
                            latest.info.security_epoch,
                            now_ms(),
                        ),
                    Error::VersionConflict,
                )?;
                self.dispatch_mutation_with_state(&latest, command, None)
                    .await?;
            }
            Err(error) => return Err(error),
        }
        // The receipt advanced the stored version floor. Fetch Ready evidence
        // when the next relay operation needs it.
        self.security = None;
        self.published = None;
        self.verified_account = None;
        self.activate(job, &reference)
    }

    /// Activate only the candidate matching the freshly verified commitment.
    fn activate(&mut self, job: RootJob, current: &ContentRootRef) -> Result<u64> {
        let bytes = job.bytes.ok_or(Error::IntegrityFailed)?.into_vec();
        let digests = bundle_digests_any(&parse_any_bundle(&bytes)?)?;
        let context = job.context.ok_or(Error::IntegrityFailed)?;
        ensure(
            current.bundle_digest == digests.bundle && current.generation == context.generation,
            Error::IntegrityFailed,
        )?;
        if self.root.as_ref().map(|r| r.generation) == Some(current.generation) {
            // Already opened from the committed bundle after a restart.
            self.workspace.delete_private(ROOT_JOB)?;
            return Ok(current.generation);
        }
        let mut history = BTreeMap::new();
        if !job.reset
            && let Some(previous) = self.root.take()
        {
            history = previous.history;
            history.insert(previous.generation, previous.root);
        } else {
            self.root = None;
        }
        let keys = RootKeys {
            generation: current.generation,
            committed: Some(Commitment {
                digest: current.bundle_digest,
                sha256: hex::encode(*sha256(&bytes)),
                upload_id: job.plan.ok_or(Error::IntegrityFailed)?.upload_id,
            }),
            root: Zeroizing::new(*job.candidate.ok_or(Error::IntegrityFailed)?),
            history,
        };
        self.save_root(&keys)?;
        self.root = Some(keys);
        self.workspace.delete_private(ROOT_JOB)?;
        Ok(current.generation)
    }
}

/// Derive the pinned IC mainnet vetKD content-root public key offline.
pub(crate) fn derive_mainnet_recovery_key(
    home_cose: candid::Principal,
    environment: &Environment,
    key_name: &str,
) -> Result<RecoveryKey> {
    let public_key = dmsg_protocol::cose_pins::content_root_public_key(
        dmsg_protocol::cose_pins::KeySource::Mainnet,
        home_cose,
        environment,
        key_name,
    )?;
    ensure(
        public_key.len() == 96 && DerivedPublicKey::deserialize(&public_key).is_ok(),
        Error::IntegrityFailed,
    )?;
    Ok(RecoveryKey {
        home_cose: home_cose.to_text(),
        key_name: key_name.into(),
        public_key: b64(&public_key),
    })
}

/// Authenticate a `certified_root_public_key` reply against the IC subnet
/// certificate (`certified_data == sha256(public_key)`) and descriptor bounds.
/// In `Staging`, also cross-checks against the offline IC mainnet master key.
pub(crate) fn verify_certified_recovery_key(
    certified: &dmsg_types::cose::CertifiedKeyDescriptor,
    account: &AccountId,
    generation: u64,
    home_cose: candid::Principal,
    environment: &Environment,
    root_key: &[u8],
    at_ms: u64,
) -> Result<RecoveryKey> {
    let (certified_fp, _) = dmsg_protocol::authentication::verify_certified_root(
        &certified.certificate,
        home_cose,
        root_key,
        at_ms,
    )?;
    let key = &certified.key;
    let names: &[&str] = if *environment == Environment::Local {
        &["key_1", "test_key_1", "dfx_test_key"]
    } else {
        &["key_1"]
    };
    let fingerprint = sha256(&key.public_key);
    ensure(
        key.home_cose == home_cose
            && key.key_generation == generation
            && key.derivation_version == 2
            && key.account_id == *account
            && key.environment == *environment
            && key.public_key.len() == 96
            && key.public_key_fingerprint == fingerprint
            && certified_fp == fingerprint
            && names.contains(&key.master_key_name.as_str())
            && DerivedPublicKey::deserialize(&key.public_key).is_ok(),
        Error::IntegrityFailed,
    )?;
    if *environment != Environment::Local {
        let expected = dmsg_protocol::cose_pins::content_root_public_key(
            dmsg_protocol::cose_pins::KeySource::Mainnet,
            home_cose,
            environment,
            &key.master_key_name,
        )?;
        ensure(
            key.public_key.as_slice() == expected.as_slice(),
            Error::IntegrityFailed,
        )?;
    }
    Ok(RecoveryKey {
        home_cose: home_cose.to_text(),
        key_name: key.master_key_name.clone(),
        public_key: b64(&key.public_key),
    })
}

#[cfg(test)]
#[path = "root_tests.rs"]
mod tests;
