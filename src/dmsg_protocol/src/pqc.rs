//! Post-quantum public-key validation, certified-leaf paths, and commitment
//! digests shared by `dmsg_user` (wasm32) and `dmsg_client`.

use crate::{digest, nonzero};
use candid::Principal;
use dmsg_types::{user::*, *};
use serde_bytes::Bytes;
use std::collections::BTreeMap;

const MLKEM768_Q: u16 = 3329;
const MLKEM768_POLY_VEC_BYTES: usize = 1152;

/// Return the single certified-tree path segment for an account's [`PqSnapshot`].
///
/// The 15 bytes are `b"pq/" || account[12]`, using raw account bytes alongside
/// `<account[12]>` ([`SecuritySnapshot`]) and `execution/<account><request>`.
pub fn pq_leaf_key(account: &AccountId) -> Vec<u8> {
    [b"pq/".as_slice(), account.as_slice()].concat()
}

/// Validate that `public_key` is a syntactically valid 1,216-byte X-Wing
/// encapsulation key without requiring ML-KEM crypto crates in canisters.
///
/// Checks exact length, FIPS 203 §7.2 12-bit coefficient modulus `< 3329` over
/// the ML-KEM-768 polynomial vector (`[0..1152]`), and a nonzero X25519 key
/// (`[1184..1216]`).
///
/// # Errors
/// Returns `Error::IntegrityFailed` for wrong length, out-of-range coefficients,
/// or an all-zero X25519 component.
pub fn validate_xwing_public_key(public_key: &[u8]) -> Result<()> {
    ensure(public_key.len() == XWING_PUBLIC_LEN, Error::IntegrityFailed)?;
    for &[b0, b1, b2] in public_key[..MLKEM768_POLY_VEC_BYTES].as_chunks::<3>().0 {
        let c0 = u16::from(b0) | (u16::from(b1 & 0x0f) << 8);
        let c1 = u16::from(b1 >> 4) | (u16::from(b2) << 4);
        ensure(c0 < MLKEM768_Q && c1 < MLKEM768_Q, Error::IntegrityFailed)?;
    }
    nonzero(&public_key[1184..1216]).map_err(|_| Error::IntegrityFailed)
}

/// Validate a PQ KEM suite and public key pair.
///
/// # Errors
/// Returns `Error::UnsupportedProtocol` for unknown suites and
/// `Error::IntegrityFailed` for malformed public keys.
pub fn validate_pq_kem_public(suite: &str, public_key: &[u8]) -> Result<()> {
    ensure(suite == XWING_SUITE, Error::UnsupportedProtocol)?;
    validate_xwing_public_key(public_key)
}

/// Commitment digest for a device PQ KEM public key (`dmsg/pq-kem-key/1`).
pub fn pq_kem_key_digest(suite: &str, public_key: &[u8]) -> Hash {
    digest("dmsg/pq-kem-key/1", &(suite, Bytes::new(public_key)))
}

/// Validate a PQ signing suite and public key pair (`ML-DSA-65`, FIPS 204).
///
/// # Errors
/// Returns `Error::UnsupportedProtocol` for unknown suites and
/// `Error::IntegrityFailed` for malformed public keys.
pub fn validate_pq_sig_public(suite: &str, public_key: &[u8]) -> Result<()> {
    ensure(suite == MLDSA65_SUITE, Error::UnsupportedProtocol)?;
    ensure(
        public_key.len() == MLDSA65_PUBLIC_LEN,
        Error::IntegrityFailed,
    )?;
    cose2::ml_dsa::MlDsaVerifier::from_public_key(
        cose2::iana::AlgorithmML_DSA_65,
        public_key,
        None,
    )
    .map_err(|_| Error::IntegrityFailed)?;
    Ok(())
}

/// Verify a FIPS 204 / RFC 9964 ML-DSA-65 signature (empty context) over `message`.
///
/// # Errors
/// Returns `Error::IntegrityFailed` for a malformed public key, wrong signature
/// length, or an invalid signature.
pub fn verify_mldsa65(public_key: &[u8], message: &[u8], signature: &[u8]) -> Result<()> {
    ensure(
        public_key.len() == MLDSA65_PUBLIC_LEN && signature.len() == MLDSA65_SIGNATURE_LEN,
        Error::IntegrityFailed,
    )?;
    let verifier = cose2::ml_dsa::MlDsaVerifier::from_public_key(
        cose2::iana::AlgorithmML_DSA_65,
        public_key,
        None,
    )
    .map_err(|_| Error::IntegrityFailed)?;
    cose2::Verifier::verify(&verifier, message, signature).map_err(|_| Error::IntegrityFailed)
}

/// Commitment digest for a device PQ signing public key (`dmsg/pq-sig-key/1`).
pub fn pq_sig_key_digest(suite: &str, public_key: &[u8]) -> Hash {
    digest("dmsg/pq-sig-key/1", &(suite, Bytes::new(public_key)))
}

/// Proof-of-possession digest a device signs with its PQ signing private key
/// when registering `public_key` via `SetDevicePqSigningKey`.
pub fn pq_signing_key_message(
    home: Principal,
    account_id: &AccountId,
    device_id: Hash,
    suite: &str,
    public_key: &[u8],
) -> Hash {
    digest(
        "dmsg/pq-sig-key-pop/1",
        &(home, account_id, device_id, suite, Bytes::new(public_key)),
    )
}

/// Commitment digest for a `PQ Recovery Kit` public key (`dmsg/pq-recovery-kit-pub/1`).
pub fn pq_recovery_kit_digest(
    kit_id: &[u8; PQ_RECOVERY_KIT_ID_LEN],
    suite: &str,
    public_key: &[u8],
) -> Hash {
    digest(
        "dmsg/pq-recovery-kit-pub/1",
        &(Bytes::new(kit_id), suite, Bytes::new(public_key)),
    )
}

/// Root commitment over an account's active device PQ key map (`dmsg/pq-keys/v1`).
pub fn pq_keys_root(commitments: &BTreeMap<Hash, DevicePqCommitment>) -> Hash {
    digest("dmsg/pq-keys/v1", commitments)
}

/// Commitment to a `RootBundle v4` recipient set (`dmsg/root-recipients/3`).
///
/// Each entry binds `(device_id, suite, recipient_pub_digest)`, sorted in
/// ascending order by `device_id`. `recipient_pub_digest` is
/// [`pq_kem_key_digest`] for X-Wing recipients or `sha256(hpke_pub)` for
/// classical X25519 recipients. Also binds `generation`, `has_vetkd_recovery`,
/// and `offline_recovery_digest`.
pub fn root_recipients_digest_v3(
    recipients: &[(Hash, &str, Hash)],
    generation: u64,
    has_vetkd_recovery: bool,
    offline_recovery_digest: Option<Hash>,
) -> Hash {
    let mut entries: Vec<(Hash, &str, Hash)> = recipients.to_vec();
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    digest(
        "dmsg/root-recipients/3",
        &(
            entries,
            generation,
            has_vetkd_recovery,
            offline_recovery_digest,
        ),
    )
}

/// Validate a [`ContentRecoveryMode`] payload and return its optional offline
/// recovery commitment digest.
///
/// # Errors
/// Returns `Error::InvalidInput`, `Error::UnsupportedProtocol`, or
/// `Error::IntegrityFailed` on malformed offline kit inputs.
pub fn validate_content_recovery_mode(mode: &ContentRecoveryMode) -> Result<Option<Hash>> {
    match mode {
        ContentRecoveryMode::None | ContentRecoveryMode::VetKdClassic => Ok(None),
        ContentRecoveryMode::OfflinePqKit {
            kit_id,
            suite,
            rk_pub,
        } => {
            nonzero(kit_id.as_slice())?;
            validate_pq_kem_public(suite, rk_pub.as_slice())?;
            Ok(Some(pq_recovery_kit_digest(
                kit_id.as_ref(),
                suite,
                rk_pub.as_slice(),
            )))
        }
    }
}

/// Verify that a [`PqSnapshot`] matches its companion [`SecuritySnapshot`]
/// under the same certificate.
///
/// # Errors
/// Returns `Error::UnsupportedProtocol` for unknown schemas and
/// `Error::IntegrityFailed` on any account, home, epoch, or root-generation mismatch.
pub fn match_pq_snapshot(security: &SecuritySnapshot, pq: &PqSnapshot) -> Result<()> {
    ensure(pq.schema == PQ_SNAPSHOT_SCHEMA, Error::UnsupportedProtocol)?;
    ensure(
        pq.account_id == security.account_id
            && pq.home_user == security.home_user
            && pq.security_epoch == security.security_epoch
            && pq.content_root_generation == security.content_root_generation,
        Error::IntegrityFailed,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_xwing_modulus_and_zero_x25519() {
        let mut valid = [0u8; XWING_PUBLIC_LEN];
        valid[1184] = 1;
        assert!(validate_xwing_public_key(&valid).is_ok());

        // Zero X25519 key must be rejected.
        let zero_x = [0u8; XWING_PUBLIC_LEN];
        assert_eq!(
            validate_xwing_public_key(&zero_x),
            Err(Error::IntegrityFailed)
        );

        // Coefficient 0x0fff (4095 >= 3329) must be rejected.
        let mut bad_coeff = valid;
        bad_coeff[0] = 0xff;
        bad_coeff[1] = 0x0f;
        assert_eq!(
            validate_xwing_public_key(&bad_coeff),
            Err(Error::IntegrityFailed)
        );

        // Wrong length must be rejected.
        assert_eq!(
            validate_xwing_public_key(&valid[..1215]),
            Err(Error::IntegrityFailed)
        );
    }

    #[test]
    fn root_recipients_v3_is_order_independent_and_binds_suite_and_key() {
        let d1 = Hash::new([1; 32]);
        let d2 = Hash::new([2; 32]);
        let k1 = Hash::new([11; 32]);
        let k2 = Hash::new([22; 32]);

        let a = root_recipients_digest_v3(
            &[(d1, XWING_SUITE, k1), (d2, XWING_SUITE, k2)],
            5,
            false,
            None,
        );
        let b = root_recipients_digest_v3(
            &[(d2, XWING_SUITE, k2), (d1, XWING_SUITE, k1)],
            5,
            false,
            None,
        );
        assert_eq!(a, b);

        // Changing suite or key digest must change commitment.
        let c = root_recipients_digest_v3(
            &[(d1, CLASSIC_HPKE_SUITE, k1), (d2, XWING_SUITE, k2)],
            5,
            false,
            None,
        );
        let d = root_recipients_digest_v3(
            &[
                (d1, XWING_SUITE, Hash::new([99; 32])),
                (d2, XWING_SUITE, k2),
            ],
            5,
            false,
            None,
        );
        assert_ne!(a, c);
        assert_ne!(a, d);
    }
}
