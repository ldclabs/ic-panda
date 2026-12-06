use crate::{signing::malformed, *};
use candid::Principal;
use cose2::{Sign1Message, SignMessage};
use dmsg_types::{agent::DelegationAuthority, cose::*, user::*, *};
use serde_bytes::{ByteArray, Bytes};

/// Local validation of a device enrollment proposal; no device registration or authorization.
pub trait DeviceInputExt {
    /// Check nonzero device/HPKE bytes, 1..5 unique capabilities and a nonweak Ed25519 key.
    ///
    /// This does not verify proof of possession, fully validate an HPKE point or
    /// apply account-specific role rules.
    ///
    /// # Errors
    /// Invalid identifiers/capabilities return `Error::InvalidInput`; invalid signing
    /// keys return `Error::IntegrityFailed`.
    fn validate(&self) -> Result<()>;
}

impl DeviceInputExt for DeviceInput {
    fn validate(&self) -> Result<()> {
        nonzero(self.device_id.as_slice())?;
        nonzero(self.hpke_pub.as_slice())?;
        ensure_valid(
            !self.capabilities.is_empty() && self.capabilities.len() <= 5,
            "capabilities",
        )?;
        ensure_valid(
            self.capabilities.iter().all(Capability::is_grantable),
            "deprecated capability",
        )?;
        // At most five active capabilities: a slice scan avoids a tree allocation.
        ensure_valid(
            self.capabilities
                .iter()
                .enumerate()
                .all(|(i, capability)| !self.capabilities[..i].contains(capability)),
            "duplicate capability",
        )?;
        validate_ed25519_key(self.signing_pub.as_slice())
    }
}

/// Exact signing input of a statement attested by one device key.
pub struct PreparedAttestation {
    /// Canonical COSE Sig_structure bytes the device signs.
    pub to_be_signed: Vec<u8>,
    /// Public-only COSE_Key of the device signing key, kid = thumbprint.
    pub cose_key: Vec<u8>,
    /// RFC 9679 thumbprint of the device key; also the artifact kid.
    pub thumbprint: Hash,
    /// Policy domain of the statement.
    pub purpose: KeyPurpose,
    message: Sign1Message,
}

impl PreparedAttestation {
    /// Attach the device's 64-byte signature over `to_be_signed`.
    ///
    /// This checks encoding, not mathematical validity; verify before use.
    pub fn finish(mut self, signature: &[u8]) -> Result<SignedArtifact> {
        ensure(signature.len() == 64, Error::IntegrityFailed)?;
        self.message
            .set_signature(signature.to_vec())
            .map_err(malformed)?;
        Ok(SignedArtifact {
            cose_sign1: self.message.to_vec().map_err(malformed)?.into(),
            cose_key: self.cose_key.into(),
            pq_cose_key: None,
        })
    }
}

/// Exact signing inputs of a statement attested by both a device's Ed25519
/// key and its ML-DSA-65 PQ signing key (`COSE_Sign`, Tag 98).
pub struct PreparedHybridAttestation {
    /// Canonical COSE_Sign Sig_structure bytes for the Ed25519 (-19) signer.
    pub classical_to_be_signed: Vec<u8>,
    /// Canonical COSE_Sign Sig_structure bytes for the ML-DSA-65 (-49) signer.
    pub pq_to_be_signed: Vec<u8>,
    /// Public-only Ed25519 OKP COSE_Key, kid = `thumbprint`.
    pub cose_key: Vec<u8>,
    /// Public-only ML-DSA-65 AKP COSE_Key, kid = `pq_thumbprint`.
    pub pq_cose_key: Vec<u8>,
    /// RFC 9679 thumbprint of the classical Ed25519 key.
    pub thumbprint: Hash,
    /// RFC 9679 / RFC 9964 thumbprint of the ML-DSA-65 AKP key.
    pub pq_thumbprint: Hash,
    /// Policy domain of the statement.
    pub purpose: KeyPurpose,
    message: SignMessage,
    pq_verifier: cose2::ml_dsa::MlDsaVerifier,
}

impl PreparedHybridAttestation {
    /// Verify the device's 3,309-byte ML-DSA-65 signature against
    /// `pq_to_be_signed`, reusing the verifier expanded during preparation.
    ///
    /// # Errors
    /// Returns `Error::IntegrityFailed` for a wrong length or invalid signature.
    pub fn verify_pq_signature(&self, pq_signature: &[u8]) -> Result<()> {
        ensure(
            pq_signature.len() == MLDSA65_SIGNATURE_LEN,
            Error::IntegrityFailed,
        )?;
        cose2::Verifier::verify(&self.pq_verifier, &self.pq_to_be_signed, pq_signature)
            .map_err(|_| Error::IntegrityFailed)
    }

    /// Attach the device's 64-byte Ed25519 signature and 3,309-byte ML-DSA-65
    /// signature over `classical_to_be_signed` and `pq_to_be_signed`.
    ///
    /// This checks encoding, not mathematical validity; verify before use.
    pub fn finish(
        mut self,
        classical_signature: &[u8],
        pq_signature: &[u8],
    ) -> Result<SignedArtifact> {
        ensure(
            classical_signature.len() == 64 && pq_signature.len() == MLDSA65_SIGNATURE_LEN,
            Error::IntegrityFailed,
        )?;
        self.message
            .set_signatures([classical_signature.to_vec(), pq_signature.to_vec()])
            .map_err(malformed)?;
        Ok(SignedArtifact {
            cose_sign1: self.message.to_vec().map_err(malformed)?.into(),
            cose_key: self.cose_key.into(),
            pq_cose_key: Some(self.pq_cose_key.into()),
        })
    }
}

/// Prepare the exact bytes a device signs for a statement.
///
/// The kid is the device key's RFC 9679 thumbprint, so an artifact names the
/// key that signed it. Validates the statement; signs nothing.
///
/// # Errors
/// Propagates [`prepare_cose`] and key encoding errors.
pub fn prepare_attestation(
    statement: &Statement,
    signing_pub: &Hash,
) -> Result<PreparedAttestation> {
    let (thumbprint, cose_key) = crate::signing::ed25519_key_and_thumbprint(signing_pub.as_slice())?;
    let (message, to_be_signed) = prepare_cose(statement, thumbprint.as_slice())?;
    Ok(PreparedAttestation {
        to_be_signed,
        cose_key,
        thumbprint,
        purpose: statement_purpose(statement),
        message,
    })
}

/// Prepare the exact Ed25519 and ML-DSA-65 signing inputs for a hybrid
/// `COSE_Sign` (Tag 98) formal statement.
///
/// Each signer's `kid` is the RFC 9679 / RFC 9964 thumbprint of its public
/// COSE_Key. Validates the statement and both public keys; signs nothing.
///
/// # Errors
/// Propagates [`prepare_hybrid_cose`] and key encoding errors.
pub fn prepare_hybrid_attestation(
    statement: &Statement,
    signing_pub: &Hash,
    pq_signing_pub: &[u8],
) -> Result<PreparedHybridAttestation> {
    let (thumbprint, cose_key) = crate::signing::ed25519_key_and_thumbprint(signing_pub.as_slice())?;
    let (pq_thumbprint, pq_cose_key, pq_verifier) =
        crate::signing::pq_key_and_thumbprint(pq_signing_pub)?;
    let (message, classical_to_be_signed, pq_to_be_signed) =
        prepare_hybrid_cose(statement, thumbprint.as_slice(), pq_thumbprint.as_slice())?;
    Ok(PreparedHybridAttestation {
        classical_to_be_signed,
        pq_to_be_signed,
        cose_key,
        pq_cose_key,
        thumbprint,
        pq_thumbprint,
        purpose: statement_purpose(statement),
        message,
        pq_verifier,
    })
}

/// Build the statement an application-action attestation signs.
///
/// Checks that the approving account is the action's signing account and that
/// the approval does not outlive the action.
///
/// # Errors
/// A foreign signing account returns `Error::Forbidden`; a late approval `Error::Expired`.
pub fn app_action_statement(request: &AppActionAttestRequest) -> Result<Statement> {
    ensure(
        request.account_id == request.action.signing_account,
        Error::Forbidden,
    )?;
    ensure(
        request.approval.expires_at <= request.action.expires_at_ms,
        Error::Expired,
    )?;
    Ok(Statement {
        issuer: request.issuer.clone(),
        subject: None,
        issued_at: None,
        content: StatementContent::AppAction(Box::new(request.action.clone())),
    })
}

/// vetKD context of every content-root key:
/// `canonical(("dmsg/content-root/v2", environment, derivation_version))`.
///
/// Each account's IBE identity is `canonical((account_id, generation))`, and
/// the context's vetKD public key is the COSE master pin.
pub fn content_root_context(environment: &Environment, derivation_version: u16) -> Vec<u8> {
    canonical(&("dmsg/content-root/v2", environment, derivation_version))
}

/// Validate fixed COSE deployment configuration without accessing ICP master keys.
pub trait CoseInitExt {
    /// Check executing canister against id, derivation version 2, namespace, user
    /// homes, governance, key name and positive budgets. Production requires
    /// key_1 and a nonzero fingerprint; this does not fetch/check actual keys.
    ///
    /// # Errors
    /// Invalid configuration returns `Error::InvalidInput`; excluded user-home or
    /// governance Principals return `Error::AuthRequired`; homes are checked by
    /// [`crate::agent::validate_user_homes`].
    fn validate(&self, id: Principal) -> Result<()>;
}

impl CoseInitExt for CoseInit {
    fn validate(&self, id: Principal) -> Result<()> {
        ensure_valid(
            self.executing_canister == id && self.derivation_version == 2,
            "immutable key home/version",
        )?;
        validate_namespace(&self.issuer_namespace)?;
        crate::agent::validate_user_homes(
            &self.environment,
            &self.issuer_namespace,
            &self.user_homes,
        )?;
        authenticated(self.governance)?;
        if self.environment == Environment::Production {
            ensure_valid(self.master.key_name == "key_1", "production requires key_1")?;
            nonzero(self.master.expected_fingerprint.as_slice())?;
        } else {
            ensure_valid(
                matches!(
                    self.master.key_name.as_str(),
                    "key_1" | "test_key_1" | "dfx_test_key"
                ),
                "key name",
            )?;
        }
        ensure_valid(
            self.daily_executions > 0 && self.daily_cycles > 0,
            "hard budgets",
        )
    }
}

/// Device-approval domain of every classical [`AttestRequest`] and [`AppActionAttestRequest`].
pub const ATTEST_APPROVAL_DOMAIN: &str = "dmsg/attest/v1";

/// Device-approval domain of every hybrid PQ [`AttestRequest`] and [`AppActionAttestRequest`].
pub const ATTEST_APPROVAL_DOMAIN_V2: &str = "dmsg/attest/v2";

/// Command a classical attestation approval binds under [`ATTEST_APPROVAL_DOMAIN`]:
/// the statement, the checked origin and the device's Ed25519 signature.
///
/// Devices sign [`approval_message`] over this triple, and the user canister
/// verifies the same triple; the approval's account and replay context are
/// bound separately.
pub fn attest_approval_command<'a>(
    statement: &'a Statement,
    origin: &'a str,
    signature: &'a Ed25519Signature,
) -> (&'a Statement, &'a str, &'a Ed25519Signature) {
    (statement, origin, signature)
}

/// Command a hybrid attestation approval binds under [`ATTEST_APPROVAL_DOMAIN_V2`]:
/// the statement, the checked origin, the Ed25519 signature and the ML-DSA-65 signature.
pub fn attest_approval_command_v2<'a>(
    statement: &'a Statement,
    origin: &'a str,
    signature: &'a Ed25519Signature,
    pq_signature: &'a [u8],
) -> (&'a Statement, &'a str, &'a Ed25519Signature, &'a Bytes) {
    (statement, origin, signature, Bytes::new(pq_signature))
}

/// Device-approval domain of every [`DeriveRootRequest`].
pub const DERIVE_APPROVAL_DOMAIN: &str = "dmsg/derive-root/v1";

/// Command a derivation approval binds under [`DERIVE_APPROVAL_DOMAIN`]: the
/// root generation, the transport public key and the cycles ceiling.
pub fn derive_approval_command(request: &DeriveRootRequest) -> (u64, &ByteArray<48>, u128) {
    (
        request.generation,
        &request.transport_public_key,
        request.max_cycles,
    )
}

/// Build the proof-of-possession digest a new device signs for a recovery
/// request under `dmsg/recovery-device/v1`.
///
/// Binds the user home, account and the full request. This constructs bytes
/// only; it checks nothing.
pub fn recovery_device_message(
    home: Principal,
    account_id: &AccountId,
    request: &RecoveryRequest,
) -> Hash {
    digest("dmsg/recovery-device/v1", &(home, account_id, request))
}

/// Build the proof-of-possession digest a successor device signs under
/// `dmsg/add-successor/v1`.
///
/// Binds the user home, account, the new device, the expected account
/// version, the approval's request ID and the predecessor: the device that
/// approves the `AddSuccessor` and that the successor replaces. This
/// constructs bytes only; it checks nothing.
pub fn successor_device_message(
    home: Principal,
    account_id: &AccountId,
    device: &DeviceInput,
    expected_version: u64,
    request_id: OpId,
    predecessor: Hash,
) -> Hash {
    digest(
        "dmsg/add-successor/v1",
        &(
            home,
            account_id,
            device,
            expected_version,
            request_id,
            predecessor,
        ),
    )
}

/// Build the digest an admission issuer signs for one caller's account
/// creation under `dmsg/account-admission/v1`.
///
/// Binds the user home, the creating login Principal and the ticket deadline.
/// A caller holds at most one account per home, so the ticket is single-use
/// without a nonce. This constructs bytes only; it checks nothing.
pub fn account_admission_message(home: Principal, caller: Principal, expires_at: u64) -> Hash {
    digest("dmsg/account-admission/v1", &(home, caller, expires_at))
}

/// Build the proof-of-possession digest a controller key signs for its
/// registration under `dmsg/controller-pop/v1`.
///
/// Binds the user home, account, generation, delegation ceiling and the
/// approval's request ID. Sign the digest with the controller's private key,
/// not a device key. This checks nothing.
pub fn controller_pop_message(
    home: Principal,
    account_id: &AccountId,
    generation: u32,
    delegation: &DelegationAuthority,
    request_id: OpId,
) -> Hash {
    digest(
        "dmsg/controller-pop/v1",
        &(home, account_id, generation, delegation, request_id),
    )
}

/// Digest of the recipients a root bundle of `generation` is wrapped to:
/// the active device IDs in ascending order plus the generation, which names
/// the vetKD recovery identity. `devices` may be given in any order.
pub fn root_recipients_digest(devices: &[Hash], generation: u64) -> Hash {
    let mut ids: Vec<Hash> = devices.to_vec();
    ids.sort_unstable();
    digest("dmsg/root-recipients/1", &(ids, generation))
}

/// RootBundle v3 commits to the device set and the optional recovery recipient.
pub fn root_recipients_digest_v2(devices: &[Hash], generation: u64, recovery: bool) -> Hash {
    let mut ids = devices.to_vec();
    ids.sort_unstable();
    digest("dmsg/root-recipients/2", &(ids, generation, recovery))
}

/// Commitment to a root bundle: its recipients digest and the SHA-256 of its
/// body. The user home checks both parts at `CommitRoot`.
pub fn root_bundle_digest(recipients_digest: Hash, body_digest: Hash) -> Hash {
    digest(
        "dmsg/root-bundle-digest/2",
        &(recipients_digest, body_digest),
    )
}

#[cfg(test)]
mod tests;
