//! ICP certified-state `trust-proof` adapter (`pqmail-icp-state/1`) for `PQMail/1`.
//!
//! Bridges vendor-neutral [`pqmail_core`] key bundles onto dMsg's existing
//! on-chain certified state with **zero canister changes**:
//! - `dmsg_handle` certified [`HandleRecord`] (proving handle ownership and
//!   enforcing `version == 1` anti-hijack policy when configured).
//! - `dmsg_user` single-certificate [`SecuritySnapshot`] (`<account_id>`) and
//!   [`PqSnapshot`] (`pq/<account_id>`), binding both the Ed25519 `[1952..1984]`
//!   and ML-DSA-65 `[..1952]` halves of a `1,984 B` composite `MLDSA65-Ed25519-SHA512`
//!   signing key against certified `devices_root` and `pq_keys_root`.

use crate::{
    HANDLE_BUCKET_BITS,
    authentication::{verify_certified_path, verify_certified_root, verify_witness_path},
    canonical, decode_canonical, digest, handle_bucket, match_pq_snapshot, normalize_handle,
    pq_keys_root, pq_leaf_key, pq_sig_key_digest,
};
use candid::Principal;
use dmsg_types::{handle::HandleRecord, user::*, *};
use pqmail_core::{
    akp::{COMPOSITE_PUBLIC_LEN, MLDSA65_PUBLIC_LEN, SigningAlg},
    bundle::{
        BundlePin, BundleVerifyOptions, DirectoryProofStatus, TrustProof, VerifiedKeyBundle,
        check_bundle_update, verify_key_bundle,
    },
    envelope::{ManifestVerifyOptions, VerifiedSignedManifest, verify_signed_manifest},
    identity::normalize_smtp,
};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;
use std::collections::BTreeMap;

/// `trust-proof[1]` identifier for dMsg's ICP certified-state proof profile.
pub const PQMAIL_ICP_STATE_PROOF_TYPE: &str = "pqmail-icp-state/1";

/// Schema version of [`IcpStateProof`].
pub const ICP_STATE_PROOF_VERSION: u8 = 1;

/// Certified ICP state proof carried inside `PQMailKeyBundle.unprotected[-65540]`
/// under `proof_type = "pqmail-icp-state/1"`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IcpStateProof {
    /// Proof schema version (must be `1`).
    pub v: u8,
    /// Certified `dmsg_handle` batch proving `HandleRecord` ownership for
    /// handle-based addresses (omitted only for raw `<account_id>@<domain>`
    /// or externally bound BYOD addresses).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle_batch: Option<CertifiedBatch>,
    /// Authoritative `dmsg_user` home canister for this account.
    pub user_canister: Principal,
    /// ICP threshold-BLS `Certificate` certifying `user_canister`'s `certified_data`.
    pub user_certificate: ByteBuf,
    /// Canonical CBOR bytes of [`SecuritySnapshot`] at leaf `<account_id>`.
    pub security_leaf: ByteBuf,
    /// Merkle witness proving `security_leaf` under `user_certificate`.
    pub security_witness: ByteBuf,
    /// Canonical CBOR bytes of [`PqSnapshot`] at leaf `b"pq/" || <account_id>`.
    pub pq_leaf: ByteBuf,
    /// Merkle witness proving `pq_leaf` under `user_certificate`.
    pub pq_witness: ByteBuf,
    /// Complete device table whose `dmsg/devices/v1` digest equals `SecuritySnapshot.devices_root`.
    pub devices: BTreeMap<Hash, Device>,
    /// Active device PQ commitment table whose `dmsg/pq-keys/v1` digest equals `PqSnapshot.pq_keys_root`.
    pub pq_commitments: BTreeMap<Hash, DevicePqCommitment>,
    /// Device ID of the active `root_administrator` device whose key signed the key bundle.
    pub signer_device_id: Hash,
}

/// Locally pinned ICP trust root and verification policy for `pqmail-icp-state/1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcpTrustRoot {
    /// DER-encoded ICP threshold BLS root public key.
    pub trusted_ic_root_der: Vec<u8>,
    /// Authoritative `dmsg_handle` registry canister.
    pub trusted_handle_canister: Principal,
    /// Allow-listed `dmsg_user` home canisters.
    pub trusted_user_homes: Vec<Principal>,
    /// Enforce `HandleRecord.version == 1` to block silent handle ownership transfer / hijacking.
    pub require_handle_version_one: bool,
    /// Optional explicit `(expected_domain, expected_account_id)` override for BYOD domains
    /// whose local-parts are not registered in `dmsg_handle`.
    pub byod_expected_account: Option<(String, AccountId)>,
}

/// Verified `PQMailKeyBundle` authenticated by ICP threshold-BLS certified state,
/// granting the highest security level (`pqmail_e2ee_verified`).
#[derive(Clone, Debug)]
pub struct VerifiedIcpBundle {
    /// Verified vendor-neutral `PQMailKeyBundle`.
    pub bundle: VerifiedKeyBundle,
    /// Verified stable dMsg account identity.
    pub account_id: AccountId,
    /// Authoritative `dmsg_user` canister.
    pub home_user: Principal,
    /// Account issuer URI from certified `SecuritySnapshot`.
    pub issuer: String,
    /// Certified `HandleRecord`, if resolved via `dmsg_handle`.
    pub handle_record: Option<HandleRecord>,
    /// Certified account security snapshot.
    pub security: SecuritySnapshot,
    /// Certified account PQ snapshot.
    pub pq: PqSnapshot,
    /// Verified complete device table.
    pub devices: BTreeMap<Hash, Device>,
    /// Verified complete PQ commitment table.
    pub pq_commitments: BTreeMap<Hash, DevicePqCommitment>,
    /// Device ID that signed the key bundle.
    pub signer_device_id: Hash,
    /// ICP certificate timestamp in Unix milliseconds.
    pub certified_at_ms: u64,
    /// Verified [`BundlePin`] (`verified = true`) for rollback & downgrade protection.
    pub bundle_pin: BundlePin,
}

/// Encode [`IcpStateProof`] into a `PQMail/1` [`TrustProof`] entry.
///
/// # Errors
/// Returns `Error::InvalidInput` if `v != 1` or `Error::QuotaExceeded` if the
/// encoded proof exceeds `pqmail_core::MAX_TRUST_PROOF_LEN`.
pub fn encode_icp_state_proof(
    proof: &IcpStateProof,
    verifier_hint: Option<String>,
) -> Result<TrustProof> {
    ensure(proof.v == ICP_STATE_PROOF_VERSION, Error::IntegrityFailed)?;
    let proof_bytes = canonical(proof);
    ensure(
        proof_bytes.len() <= pqmail_core::MAX_TRUST_PROOF_LEN,
        Error::QuotaExceeded,
    )?;
    Ok(TrustProof {
        proof_type: PQMAIL_ICP_STATE_PROOF_TYPE.to_owned(),
        proof_bytes,
        verifier_hint,
    })
}

/// Decode and structurally validate an [`IcpStateProof`] from a [`TrustProof`].
///
/// # Errors
/// Returns `Error::UnsupportedProtocol` for non-ICP proof types or wrong version,
/// `Error::QuotaExceeded` if oversized, and `Error::IntegrityFailed` on malformed CBOR.
pub fn decode_icp_state_proof(proof: &TrustProof) -> Result<IcpStateProof> {
    ensure(
        proof.proof_type == PQMAIL_ICP_STATE_PROOF_TYPE,
        Error::UnsupportedProtocol,
    )?;
    ensure(
        !proof.proof_bytes.is_empty()
            && proof.proof_bytes.len() <= pqmail_core::MAX_TRUST_PROOF_LEN,
        Error::QuotaExceeded,
    )?;
    let decoded: IcpStateProof = decode_canonical(&proof.proof_bytes)?;
    ensure(
        decoded.v == ICP_STATE_PROOF_VERSION,
        Error::UnsupportedProtocol,
    )?;
    Ok(decoded)
}

/// Build the 20-bit certification bucket path for `dmsg_handle`.
pub fn handle_bucket_path(canonical_handle: &str) -> Vec<[u8; 1]> {
    let bucket = handle_bucket(canonical_handle);
    (0..HANDLE_BUCKET_BITS)
        .rev()
        .map(|bit| [((bucket >> bit) & 1) as u8])
        .collect()
}

/// Verify a `PQMailKeyBundle` carrying an attached `pqmail-icp-state/1` proof
/// against the pinned ICP trust root, achieving `pqmail_e2ee_verified`.
///
/// # Errors
/// Returns `Error::AuthRequired`, `Error::Forbidden`, `Error::RekeyRequired`,
/// `Error::UnsupportedProtocol`, or `Error::IntegrityFailed` on any cryptographic,
/// ownership, impersonation, or rollback failure.
pub fn verify_icp_key_bundle(
    bundle_cose: &[u8],
    target_smtp: &str,
    trust: &IcpTrustRoot,
    now_ms: u64,
    prior_pin: Option<&BundlePin>,
) -> Result<VerifiedIcpBundle> {
    let now_secs = i64::try_from(now_ms / 1000).map_err(|_| Error::IntegrityFailed)?;
    let bundle = verify_key_bundle(bundle_cose, BundleVerifyOptions::live(now_secs))
        .map_err(|_| Error::IntegrityFailed)?;

    let goal = normalize_smtp(target_smtp).map_err(|_| Error::IntegrityFailed)?;
    ensure(bundle.identity.same_mailbox(&goal), Error::AuthRequired)?;

    let matching: Vec<&TrustProof> = bundle
        .trust_proofs
        .iter()
        .filter(|p| p.proof_type == PQMAIL_ICP_STATE_PROOF_TYPE)
        .collect();
    ensure(matching.len() == 1, Error::AuthRequired)?;
    let icp_proof = decode_icp_state_proof(matching[0])?;

    ensure(
        trust.trusted_user_homes.contains(&icp_proof.user_canister),
        Error::AuthRequired,
    )?;

    let (user_root, certified_at_ms) = verify_certified_root(
        &icp_proof.user_certificate,
        icp_proof.user_canister,
        &trust.trusted_ic_root_der,
        now_ms,
    )?;

    let security: SecuritySnapshot = decode_canonical(&icp_proof.security_leaf)?;
    let pq: PqSnapshot = decode_canonical(&icp_proof.pq_leaf)?;
    ensure(
        security.home_user == icp_proof.user_canister
            && security.vault_write_state == VaultWriteState::Ready,
        Error::RekeyRequired,
    )?;
    match_pq_snapshot(&security, &pq)?;

    // Verify both leaves under the exact same ICP-certified user root.
    let account_key = security.account_id.as_slice();
    verify_witness_path(
        &user_root,
        &icp_proof.security_witness,
        &[account_key],
        Some(icp_proof.security_leaf.as_slice()),
    )?;
    let pq_key = pq_leaf_key(&security.account_id);
    verify_witness_path(
        &user_root,
        &icp_proof.pq_witness,
        &[pq_key.as_slice()],
        Some(icp_proof.pq_leaf.as_slice()),
    )?;

    // Bind immutable stable_subject_uri (when present) to the account's certified issuer.
    if let Some(subject) = &bundle.payload.stable_subject_uri {
        ensure(subject == &security.issuer, Error::AuthRequired)?;
    }

    // Verify mailbox -> account_id binding via certified HandleRecord, raw AccountId, or pinned BYOD.
    let handle_record = verify_mailbox_binding(&bundle, &icp_proof, &security, trust, now_ms)?;

    // Verify full devices and PQ commitments against certified roots.
    ensure(
        digest("dmsg/devices/v1", &icp_proof.devices) == security.devices_root,
        Error::IntegrityFailed,
    )?;
    ensure(
        pq_keys_root(&icp_proof.pq_commitments) == pq.pq_keys_root,
        Error::IntegrityFailed,
    )?;

    // Verify the bundle owner signing key belongs to an active root_administrator device.
    let signer_device = icp_proof
        .devices
        .get(&icp_proof.signer_device_id)
        .filter(|d| d.revoked_at.is_none())
        .ok_or(Error::AuthRequired)?;
    ensure(
        signer_device.input.role == ControllerRole::Administrator
            && signer_device
                .input
                .capabilities
                .contains(&Capability::RootManage)
            && signer_device
                .input
                .capabilities
                .contains(&Capability::VaultUnlock),
        Error::Forbidden,
    )?;

    verify_signing_key_matches_device(
        bundle.owner.alg,
        &bundle.owner.public_key.pub_bytes,
        signer_device,
        icp_proof.pq_commitments.get(&icp_proof.signer_device_id),
    )?;

    if let Some(pin) = prior_pin {
        check_bundle_update(pin, &bundle, now_secs, DirectoryProofStatus::Verified)
            .map_err(|_| Error::IntegrityFailed)?;
    }

    let bundle_pin = bundle.to_pin(true);
    let account_id = security.account_id;
    let home_user = security.home_user;
    let issuer = security.issuer.clone();

    Ok(VerifiedIcpBundle {
        bundle,
        account_id,
        home_user,
        issuer,
        handle_record,
        security,
        pq,
        devices: icp_proof.devices,
        pq_commitments: icp_proof.pq_commitments,
        signer_device_id: icp_proof.signer_device_id,
        certified_at_ms,
        bundle_pin,
    })
}

fn verify_mailbox_binding(
    bundle: &VerifiedKeyBundle,
    proof: &IcpStateProof,
    security: &SecuritySnapshot,
    trust: &IcpTrustRoot,
    now_ms: u64,
) -> Result<Option<HandleRecord>> {
    if bundle.identity.domain != "dmsg.net" {
        ensure(
            trust
                .byod_expected_account
                .as_ref()
                .is_some_and(|(domain, owner)| {
                    domain == &bundle.identity.domain && owner == &security.account_id
                }),
            Error::AuthRequired,
        )?;
        return Ok(None);
    }

    let lookup_local = &bundle.identity.lookup_local;
    if let Some(ref handle_batch) = proof.handle_batch {
        let canonical_handle = normalize_handle(lookup_local).map_err(|_| Error::AuthRequired)?;
        let bits = handle_bucket_path(&canonical_handle);
        let mut path: Vec<&[u8]> = bits.iter().map(|b| b.as_slice()).collect();
        path.push(canonical_handle.as_bytes());
        let (value, _) = verify_certified_path(
            handle_batch,
            canonical_handle.as_bytes(),
            &path,
            trust.trusted_handle_canister,
            &trust.trusted_ic_root_der,
            now_ms,
        )?;
        let raw = value.ok_or(Error::AuthRequired)?;
        let record: HandleRecord = decode_canonical(&raw)?;
        ensure(
            record.handle == canonical_handle
                && record.owner_account == security.account_id
                && record.version >= 1,
            Error::AuthRequired,
        )?;
        if trust.require_handle_version_one {
            ensure(record.version == 1, Error::AuthRequired)?;
        }
        return Ok(Some(record));
    }

    // Without a HandleRecord proof, only raw 20-char AccountId local-parts matching security.account_id are allowed.
    let parsed_account: AccountId = lookup_local.parse().map_err(|_| Error::AuthRequired)?;
    ensure(parsed_account == security.account_id, Error::AuthRequired)?;
    Ok(None)
}

/// Verify that a `PQMail/1` signing public key matches an on-chain certified
/// `Device` (`signing_pub` Ed25519) and `DevicePqCommitment` (`ML-DSA-65` digest).
pub fn verify_signing_key_matches_device(
    alg: SigningAlg,
    pub_bytes: &[u8],
    device: &Device,
    pq_commitment: Option<&DevicePqCommitment>,
) -> Result<()> {
    match alg {
        SigningAlg::CompositeMlDsa65Ed25519 => {
            ensure(
                pub_bytes.len() == COMPOSITE_PUBLIC_LEN,
                Error::IntegrityFailed,
            )?;
            let pq_pub = &pub_bytes[..MLDSA65_PUBLIC_LEN];
            let ed_pub = &pub_bytes[MLDSA65_PUBLIC_LEN..COMPOSITE_PUBLIC_LEN];
            ensure(
                ed_pub == device.input.signing_pub.as_slice(),
                Error::AuthRequired,
            )?;
            let commitment = pq_commitment.ok_or(Error::AuthRequired)?;
            let suite = commitment.sig_suite.as_deref().ok_or(Error::AuthRequired)?;
            let expected_digest = commitment.sig_digest.ok_or(Error::AuthRequired)?;
            ensure(suite == MLDSA65_SUITE, Error::UnsupportedProtocol)?;
            ensure(
                pq_sig_key_digest(suite, pq_pub) == expected_digest,
                Error::AuthRequired,
            )?;
            Ok(())
        }
        SigningAlg::MlDsa65 => {
            ensure(
                pub_bytes.len() == MLDSA65_PUBLIC_LEN,
                Error::IntegrityFailed,
            )?;
            let commitment = pq_commitment.ok_or(Error::AuthRequired)?;
            let suite = commitment.sig_suite.as_deref().ok_or(Error::AuthRequired)?;
            let expected_digest = commitment.sig_digest.ok_or(Error::AuthRequired)?;
            ensure(suite == MLDSA65_SUITE, Error::UnsupportedProtocol)?;
            ensure(
                pq_sig_key_digest(suite, pub_bytes) == expected_digest,
                Error::AuthRequired,
            )?;
            Ok(())
        }
        SigningAlg::MlDsa87 => Err(Error::UnsupportedProtocol),
    }
}

/// Verify a `PQMailSignedManifest` against an ICP-verified sender bundle,
/// cross-checking the signing key against certified on-chain device state and
/// rejecting revoked devices unless valid RFC 9921 LTV `evidence_time` predates
/// revocation.
///
/// # Errors
/// Returns `Error::AuthRequired`, `Error::Forbidden`, or `Error::IntegrityFailed`.
pub fn verify_icp_signed_manifest(
    signed_manifest_cose: &[u8],
    verified_bundle: &VerifiedIcpBundle,
    now_secs: i64,
    evidence_time_secs: Option<i64>,
    support_ai_ext: bool,
) -> Result<VerifiedSignedManifest> {
    let verified = verify_signed_manifest(
        signed_manifest_cose,
        &verified_bundle.bundle,
        ManifestVerifyOptions {
            now: now_secs,
            evidence_time: evidence_time_secs,
            support_ai_ext,
        },
    )
    .map_err(|_| Error::IntegrityFailed)?;

    verify_icp_manifest_signer(&verified, verified_bundle, evidence_time_secs)?;
    Ok(verified)
}

/// Bind an already verified manifest signature to the device state in this certified bundle.
pub fn verify_icp_manifest_signer(
    verified: &VerifiedSignedManifest,
    verified_bundle: &VerifiedIcpBundle,
    evidence_time_secs: Option<i64>,
) -> Result<()> {
    let signer_entry = verified_bundle
        .bundle
        .find_signing_key(&verified.signer_kid)
        .ok_or(Error::AuthRequired)?;

    // Restricted AI keys are authorized by the bundle owner (already ICP-verified).
    if signer_entry.restricted_to_extension.is_some() {
        return Ok(());
    }

    // Locate the certified device matching this signing key.
    let matched_device = verified_bundle
        .devices
        .iter()
        .find(|&(dev_id, dev)| {
            verify_signing_key_matches_device(
                signer_entry.alg,
                &signer_entry.public_key.pub_bytes,
                dev,
                verified_bundle.pq_commitments.get(dev_id),
            )
            .is_ok()
        })
        .map(|(_, dev)| dev)
        .ok_or(Error::AuthRequired)?;

    ensure(
        matched_device
            .input
            .capabilities
            .contains(&Capability::ContentSign),
        Error::Forbidden,
    )?;

    if let Some(revoked_at_ms) = matched_device.revoked_at {
        let revoked_at_secs =
            i64::try_from(revoked_at_ms / 1000).map_err(|_| Error::IntegrityFailed)?;
        match evidence_time_secs {
            Some(ev) if ev < revoked_at_secs => {}
            _ => return Err(Error::AuthRequired),
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use ic_certification_v3::{Certificate, HashTree, fork, labeled, leaf};
    use pqmail_core::{
        bundle::{KeyBundlePayload, SigningKeyEntry, sign_key_bundle},
        crypto::EncryptionPrivateKey,
        envelope::{MailboxAddr, PQMailManifest, SignManifestOptions, sign_manifest},
        sign::SigningPrivateKey,
    };

    fn leb128(mut n: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut b = (n & 0x7f) as u8;
            n >>= 7;
            if n > 0 {
                b |= 0x80;
            }
            out.push(b);
            if n == 0 {
                break;
            }
        }
        out
    }

    fn sign_ic_certificate(
        canister: Principal,
        certified_data: [u8; 32],
        at_ms: u64,
        bls_seed: [u8; 32],
    ) -> (Vec<u8>, Vec<u8>) {
        let tree = fork(
            labeled(
                b"canister".to_vec(),
                labeled(
                    canister.as_slice().to_vec(),
                    labeled(b"certified_data".to_vec(), leaf(certified_data.to_vec())),
                ),
            ),
            labeled(b"time".to_vec(), leaf(leb128(at_ms * 1_000_000))),
        );
        let keypair = ic_verify_bls_signature::PrivateKey::deserialize(&bls_seed).unwrap();
        let mut msg = b"\x0Dic-state-root".to_vec();
        msg.extend(tree.digest());
        let cert = Certificate {
            tree,
            signature: keypair.sign(&msg).serialize().to_vec(),
            delegation: None,
        };
        let mut bytes = vec![0xd9, 0xd9, 0xf7];
        bytes.extend(canonical(&cert));
        let mut root_der = ic_canister_sig_creation::IC_ROOT_PK_DER_PREFIX.to_vec();
        root_der.extend(keypair.public_key().serialize());
        (bytes, root_der)
    }

    fn build_handle_batch(
        handle_canister: Principal,
        record: &HandleRecord,
        at_ms: u64,
        bls_seed: [u8; 32],
    ) -> CertifiedBatch {
        let value = canonical(record);
        let mut tree: HashTree = labeled(record.handle.as_bytes().to_vec(), leaf(value.clone()));
        for bit in handle_bucket_path(&record.handle).into_iter().rev() {
            tree = labeled(bit.to_vec(), tree);
        }
        let (cert, _) = sign_ic_certificate(handle_canister, tree.digest(), at_ms, bls_seed);
        CertifiedBatch {
            schema: 1,
            canister: handle_canister,
            certificate: cert.into(),
            entries: vec![CertifiedEntry {
                key: record.handle.as_bytes().to_vec().into(),
                value: Some(value.into()),
                witness: canonical(&tree).into(),
            }],
        }
    }

    struct Fixture {
        now_ms: u64,
        now_secs: i64,
        account_id: AccountId,
        home_user: Principal,
        handle_canister: Principal,
        bls_seed: [u8; 32],
        root_der: Vec<u8>,
        admin_dev_id: Hash,
        admin_sig: SigningPrivateKey,
        daily_sig: SigningPrivateKey,
        enc_key: EncryptionPrivateKey,
        devices: BTreeMap<Hash, Device>,
        pq_commitments: BTreeMap<Hash, DevicePqCommitment>,
        security: SecuritySnapshot,
        pq: PqSnapshot,
    }

    fn make_fixture(daily_revoked_at: Option<u64>) -> Fixture {
        let now_secs = 1_800_000_000i64;
        let now_ms = (now_secs as u64) * 1000;
        let account_id = AccountId([0x42; 12]);
        let home_user = Principal::from_slice(&[1, 2, 3, 4]);
        let handle_canister = Principal::from_slice(&[9, 8, 7, 6]);
        let bls_seed = [0x11; 32];

        let admin_ed_seed = [0x21; 32];
        let admin_pq_seed = [0x22; 32];
        let admin_sig = SigningPrivateKey::Composite {
            mldsa65_seed: admin_pq_seed,
            ed25519_seed: admin_ed_seed,
        };
        let admin_pub = admin_sig.public_key();
        let admin_dev_id = Hash::new([0xa1; 32]);

        let daily_ed_seed = [0x31; 32];
        let daily_pq_seed = [0x32; 32];
        let daily_sig = SigningPrivateKey::Composite {
            mldsa65_seed: daily_pq_seed,
            ed25519_seed: daily_ed_seed,
        };
        let daily_pub = daily_sig.public_key();
        let daily_dev_id = Hash::new([0xb2; 32]);

        let enc_key = EncryptionPrivateKey::XWing([0x55; 32]);

        let mut devices = BTreeMap::new();
        devices.insert(
            admin_dev_id,
            Device {
                input: DeviceInput {
                    device_id: admin_dev_id,
                    role: ControllerRole::Administrator,
                    capabilities: vec![
                        Capability::RootManage,
                        Capability::VaultUnlock,
                        Capability::ContentSign,
                    ],
                    signing_pub: Hash::new(
                        SigningKey::from_bytes(&admin_ed_seed)
                            .verifying_key()
                            .to_bytes(),
                    ),
                    hpke_pub: Hash::new([0xaa; 32]),
                },
                added_at: now_ms - 86_400_000,
                added_by: None,
                revoked_at: None,
                next_sequence: 1,
            },
        );
        devices.insert(
            daily_dev_id,
            Device {
                input: DeviceInput {
                    device_id: daily_dev_id,
                    role: ControllerRole::Member,
                    capabilities: vec![Capability::ContentSign, Capability::VaultUnlock],
                    signing_pub: Hash::new(
                        SigningKey::from_bytes(&daily_ed_seed)
                            .verifying_key()
                            .to_bytes(),
                    ),
                    hpke_pub: Hash::new([0xbb; 32]),
                },
                added_at: now_ms - 86_400_000,
                added_by: Some(admin_dev_id),
                revoked_at: daily_revoked_at,
                next_sequence: 1,
            },
        );

        let mut pq_commitments = BTreeMap::new();
        pq_commitments.insert(
            admin_dev_id,
            DevicePqCommitment {
                kem_suite: XWING_SUITE.into(),
                kem_digest: Hash::new([0x01; 32]),
                sig_suite: Some(MLDSA65_SUITE.into()),
                sig_digest: Some(pq_sig_key_digest(
                    MLDSA65_SUITE,
                    &admin_pub.pub_bytes[..MLDSA65_PUBLIC_LEN],
                )),
            },
        );
        pq_commitments.insert(
            daily_dev_id,
            DevicePqCommitment {
                kem_suite: XWING_SUITE.into(),
                kem_digest: Hash::new([0x02; 32]),
                sig_suite: Some(MLDSA65_SUITE.into()),
                sig_digest: Some(pq_sig_key_digest(
                    MLDSA65_SUITE,
                    &daily_pub.pub_bytes[..MLDSA65_PUBLIC_LEN],
                )),
            },
        );

        let security = SecuritySnapshot {
            issuer: format!("https://dmsg.net/u/{account_id}"),
            home_cose: Principal::from_slice(&[5, 5]),
            schema: 5,
            account_id,
            home_user,
            account_version: 3,
            security_epoch: 2,
            devices_root: digest("dmsg/devices/v1", &devices),
            recovery_delay_ms: 86_400_000,
            recovery_enabled: Some(true),
            pending_recovery_digest: None,
            content_root_generation: 4,
            content_root_digest: Some(Hash::new([0x77; 32])),
            vault_write_state: VaultWriteState::Ready,
            principal_updated_at: None,
        };
        let pq = PqSnapshot {
            schema: PQ_SNAPSHOT_SCHEMA,
            account_id,
            home_user,
            security_epoch: 2,
            content_root_generation: 4,
            pq_keys_root: pq_keys_root(&pq_commitments),
            pq_lock: true,
            pq_root_strict: true,
            pq_since_generation: Some(1),
            offline_recovery_digest: None,
            content_root_reset_generation: None,
        };
        let (_, root_der) = sign_ic_certificate(home_user, [0u8; 32], now_ms, bls_seed);

        Fixture {
            now_ms,
            now_secs,
            account_id,
            home_user,
            handle_canister,
            bls_seed,
            root_der,
            admin_dev_id,
            admin_sig,
            daily_sig,
            enc_key,
            devices,
            pq_commitments,
            security,
            pq,
        }
    }

    fn build_bundle_with_proof(
        f: &Fixture,
        address: &str,
        handle_record: Option<&HandleRecord>,
        daily_revoked_secs: Option<i64>,
    ) -> Vec<u8> {
        let sec_leaf = canonical(&f.security);
        let pq_leaf_bytes = canonical(&f.pq);
        let sec_node = labeled(f.account_id.as_slice().to_vec(), leaf(sec_leaf.clone()));
        let pq_node = labeled(pq_leaf_key(&f.account_id), leaf(pq_leaf_bytes.clone()));
        let user_tree = fork(sec_node, pq_node);
        let (user_cert, _) =
            sign_ic_certificate(f.home_user, user_tree.digest(), f.now_ms, f.bls_seed);
        let witness = canonical(&user_tree);

        let handle_batch = handle_record
            .map(|rec| build_handle_batch(f.handle_canister, rec, f.now_ms, f.bls_seed));
        let icp_proof = IcpStateProof {
            v: 1,
            handle_batch,
            user_canister: f.home_user,
            user_certificate: user_cert.into(),
            security_leaf: sec_leaf.into(),
            security_witness: witness.clone().into(),
            pq_leaf: pq_leaf_bytes.into(),
            pq_witness: witness.into(),
            devices: f.devices.clone(),
            pq_commitments: f.pq_commitments.clone(),
            signer_device_id: f.admin_dev_id,
        };
        let tp = encode_icp_state_proof(&icp_proof, Some("https://icp-api.io".into())).unwrap();

        let payload = KeyBundlePayload {
            address: address.to_owned(),
            bundle_version: 1,
            issued_at: f.now_secs - 10,
            expires_at: f.now_secs + 86_400,
            encryption_keys: vec![f.enc_key.public_key()],
            signing_keys: vec![
                SigningKeyEntry::unrestricted(f.admin_sig.public_key(), f.now_secs - 3600, None)
                    .unwrap(),
                SigningKeyEntry::unrestricted(
                    f.daily_sig.public_key(),
                    f.now_secs - 3600,
                    daily_revoked_secs,
                )
                .unwrap(),
            ],
            prev_bundle_hash: None,
            stable_subject_uri: Some(f.security.issuer.clone()),
        };
        sign_key_bundle(&payload, &f.admin_sig, &[tp], &[], None, true).unwrap()
    }

    #[test]
    fn verifies_icp_certified_handle_and_rejects_cross_account_impersonation() {
        let f = make_fixture(None);
        let trust = IcpTrustRoot {
            trusted_ic_root_der: f.root_der.clone(),
            trusted_handle_canister: f.handle_canister,
            trusted_user_homes: vec![f.home_user],
            require_handle_version_one: true,
            byod_expected_account: None,
        };

        let alice_rec = HandleRecord {
            handle: "alice".into(),
            display_handle: Some("Alice".into()),
            owner_account: f.account_id,
            version: 1,
            event_tip: Hash::new([0x33; 32]),
        };
        let wire = build_bundle_with_proof(&f, "mailto:alice@dmsg.net", Some(&alice_rec), None);
        let verified =
            verify_icp_key_bundle(&wire, "Alice@dmsg.net", &trust, f.now_ms, None).unwrap();
        assert_eq!(verified.account_id, f.account_id);
        assert!(verified.bundle_pin.verified);

        // Cross-account impersonation: HandleRecord belongs to another account -> rejected.
        let other_rec = HandleRecord {
            owner_account: AccountId([0x99; 12]),
            ..alice_rec.clone()
        };
        let spoof_wire =
            build_bundle_with_proof(&f, "mailto:alice@dmsg.net", Some(&other_rec), None);
        assert_eq!(
            verify_icp_key_bundle(&spoof_wire, "alice@dmsg.net", &trust, f.now_ms, None)
                .unwrap_err(),
            Error::AuthRequired
        );

        // Handle hijacking / transfer (version == 2) rejected under require_handle_version_one.
        let transferred_rec = HandleRecord {
            version: 2,
            ..alice_rec.clone()
        };
        let transferred_wire =
            build_bundle_with_proof(&f, "mailto:alice@dmsg.net", Some(&transferred_rec), None);
        assert_eq!(
            verify_icp_key_bundle(&transferred_wire, "alice@dmsg.net", &trust, f.now_ms, None)
                .unwrap_err(),
            Error::AuthRequired
        );

        // Raw AccountId local-part works without handle_batch, rejects mismatched account.
        let external =
            build_bundle_with_proof(&f, "mailto:alice@example.org", Some(&alice_rec), None);
        assert!(
            verify_icp_key_bundle(&external, "alice@example.org", &trust, f.now_ms, None).is_err()
        );
        let external_trust = IcpTrustRoot {
            byod_expected_account: Some(("example.org".into(), f.account_id)),
            ..trust.clone()
        };
        assert!(
            verify_icp_key_bundle(
                &external,
                "alice@example.org",
                &external_trust,
                f.now_ms,
                None
            )
            .is_ok()
        );

        let raw_addr = format!("mailto:{}@dmsg.net", f.account_id);
        let raw_wire = build_bundle_with_proof(&f, &raw_addr, None, None);
        verify_icp_key_bundle(
            &raw_wire,
            &format!("{}@dmsg.net", f.account_id),
            &trust,
            f.now_ms,
            None,
        )
        .unwrap();
        assert!(
            verify_icp_key_bundle(&raw_wire, "alice@dmsg.net", &trust, f.now_ms, None).is_err()
        );
    }

    #[test]
    fn rejects_revoked_device_without_ltv_and_accepts_with_prior_evidence_time() {
        let now_secs = 1_800_000_000i64;
        let revoked_at_secs = now_secs - 600;
        let f = make_fixture(Some((revoked_at_secs as u64) * 1000));
        let trust = IcpTrustRoot {
            trusted_ic_root_der: f.root_der.clone(),
            trusted_handle_canister: f.handle_canister,
            trusted_user_homes: vec![f.home_user],
            require_handle_version_one: true,
            byod_expected_account: None,
        };
        let alice_rec = HandleRecord {
            handle: "alice".into(),
            display_handle: None,
            owner_account: f.account_id,
            version: 1,
            event_tip: Hash::new([0x33; 32]),
        };
        // Bundle omits revoked_at on daily key (e.g., stale bundle) OR records it;
        // ICP certified state reveals the device was revoked at `revoked_at_secs`!
        let wire = build_bundle_with_proof(&f, "mailto:alice@dmsg.net", Some(&alice_rec), None);
        let verified_bundle =
            verify_icp_key_bundle(&wire, "alice@dmsg.net", &trust, f.now_ms, None).unwrap();

        let manifest = PQMailManifest {
            msg_id: [0x77; 16],
            rfc5322_message_id: "<m1@dmsg.net>".into(),
            from: MailboxAddr::new("mailto:alice@dmsg.net", None).unwrap(),
            to: vec![MailboxAddr::new("mailto:bob@dmsg.net", None).unwrap()],
            cc: vec![],
            bcc: None,
            sender: None,
            reply_to: vec![],
            subject: "Historical check".into(),
            date_ms: (revoked_at_secs - 120) * 1000,
            tz_offset_min: None,
            in_reply_to: None,
            references: vec![],
            text_plain: Some("Signed before revocation".into()),
            text_html: None,
            parts: vec![],
            extra_headers: Default::default(),
            structured_parts: vec![],
        };
        let signed = sign_manifest(
            &manifest,
            &f.daily_sig,
            &SignManifestOptions {
                iat: revoked_at_secs - 120,
                deterministic: true,
                ..Default::default()
            },
        )
        .unwrap();

        // Without LTV evidence_time -> REJECTED because device is revoked on ICP!
        assert_eq!(
            verify_icp_signed_manifest(&signed, &verified_bundle, f.now_secs, None, false)
                .unwrap_err(),
            Error::AuthRequired
        );
        // With LTV evidence_time AT OR AFTER revocation -> REJECTED!
        assert_eq!(
            verify_icp_signed_manifest(
                &signed,
                &verified_bundle,
                f.now_secs,
                Some(revoked_at_secs),
                false
            )
            .unwrap_err(),
            Error::AuthRequired
        );
        // With LTV evidence_time BEFORE revocation -> ACCEPTED!
        let ok = verify_icp_signed_manifest(
            &signed,
            &verified_bundle,
            f.now_secs,
            Some(revoked_at_secs - 60),
            false,
        )
        .unwrap();
        assert_eq!(ok.manifest.subject, "Historical check");
    }
}
