//! Vendor-neutral core implementation of the **PQMail/1** post-quantum
//! end-to-end encrypted email open standard (Draft v0.5).
//!
//! Modules follow the layered specification:
//! - [`cbor`]: Strict RFC 8949 Section 4.2.1 Core Deterministic CBOR codec.
//! - [`identity`]: Strict RFC 3986 `unreserved` `mailto:` canonicalization and
//!   directory local-part hashing.
//! - [`akp`]: Closed RFC 9964 AKP (`kty = 7`) public keys and cryptographic
//!   key-validation checks (FIPS 203 modulus, Curve25519 small-order `u`,
//!   Ed25519 canonical non-small-order points).
//! - [`sign`]: RFC 10073 `MLDSA65-Ed25519-SHA512` composite signing, pure
//!   `ML-DSA-65`/`ML-DSA-87`, and `COSE_Sign1` (Tag 18) header verification.
//! - [`crypto`]: HPKE Base mode (`X-Wing` & `ML-KEM-1024`), HKDF-Expand-SHA256,
//!   AES-256-GCM / ChaCha20-Poly1305, and ISO/IEC 7816-4 bucket padding.
//! - [`ai`]: Optional `PQMail-AI/1` (`urn:pqmail:ext:ai-v1`) structured parts
//!   and agent attribution rules.
//! - [`bundle`]: `PQMailKeyBundle`, `rollover_chain` (`-65541`), and update
//!   pinning/verification rules.
//! - [`envelope`]: `PQMailEnvelope`, `PQMailSignedManifest`, isolated Bcc,
//!   clock-skew tolerance (`300s`), and RFC 9921 LTV historical verification.
//! - [`stream`]: Chunked AEAD blob streams with RFC 9162 Section 2.1 binary
//!   ciphertext Merkle root & chunk inclusion proofs.
//! - [`smtp`]: RFC 1847 `multipart/encrypted` and RFC 2387 `multipart/related`
//!   MIME packaging, outer `From` anti-spoofing checks, and `PQMail-Key`
//!   headers.
//! - [`discovery`]: DNS `_pqmail.<domain>` TXT policy parsing and Profile 0
//!   cold-start admission rules.
//! - [`proofs`]: Optional Profile B (`pqmail-kt/1`) and Profile C
//!   (`pqmail-state/1`) bitmap-compressed sparse-tree proof verifiers &
//!   builders.

pub mod ai;
pub mod akp;
pub mod bundle;
pub mod cbor;
pub mod crypto;
pub mod discovery;
pub mod envelope;
pub mod identity;
pub mod proofs;
pub mod sign;
pub mod smtp;
pub mod stream;

use thiserror::Error;

/// Protocol version (`v = 1`).
pub const PQMAIL_VERSION: u64 = 1;

/// Bounded clock-skew tolerance in Unix seconds (`300s` = 5 minutes).
pub const MAX_CLOCK_SKEW_SECS: i64 = 300;

/// Maximum CBOR nesting depth accepted by the strict decoder.
pub const MAX_CBOR_DEPTH: usize = 32;

/// Maximum total CBOR data items accepted in a single strict decode pass.
pub const MAX_CBOR_NODES: usize = 100_000;

/// Maximum padded manifest plaintext capacity in bytes (`2 MiB`).
pub const MAX_PADDED_MANIFEST_LEN: usize = 2_097_152;

/// Maximum encoded `PQMailSignedManifest` size in bytes (`2 MiB - 1`).
pub const MAX_SIGNED_MANIFEST_LEN: usize = 2_097_151;

/// Maximum `encrypted_manifest` length in bytes (`2 MiB + 16 B tag`).
pub const MAX_ENCRYPTED_MANIFEST_LEN: usize = MAX_PADDED_MANIFEST_LEN + 16;

/// Minimum `encrypted_manifest` length in bytes (`32 B` min padded + `16 B` tag).
pub const MIN_ENCRYPTED_MANIFEST_LEN: usize = 48;

/// Maximum `rollover_chain` links allowed in a key bundle unprotected header.
pub const MAX_ROLLOVER_CHAIN_LEN: usize = 16;

/// Maximum recipient entries allowed in a single `PQMailEnvelope`.
pub const MAX_ENVELOPE_RECIPIENTS: usize = 512;

/// Maximum HPKE decapsulation attempts for entries matching one `kid` in `open_envelope`.
pub const MAX_KID_MATCH_ATTEMPTS: usize = 16;

/// Maximum attachment/inline parts allowed in a single `PQMailManifest`.
pub const MAX_MANIFEST_PARTS: usize = 256;

/// Maximum unfolded header fields allowed per MIME entity in `smtp`.
pub const MAX_MIME_HEADERS: usize = 256;

/// Maximum sibling blob MIME parts allowed inside `multipart/related`.
pub const MAX_MIME_PARTS: usize = 256;

/// Maximum decoded `PQMail-Key` bundle size in bytes (`256 KiB`).
pub const MAX_KEY_BUNDLE_HEADER_LEN: usize = 262_144;

/// Maximum `trust-proof` payload bytes (`128 KiB`).
pub const MAX_TRUST_PROOF_LEN: usize = 131_072;

/// Maximum RFC 9921 `3161-ctt` timestamp token bytes (`128 KiB`).
pub const MAX_TIMESTAMP_LEN: usize = 131_072;

/// COSE algorithm identifier for `MLDSA65-Ed25519-SHA512` (experimental private-use).
pub const ALG_COMPOSITE_MLDSA65_ED25519: i64 = -65550;

/// COSE algorithm identifier for `ML-DSA-65` (RFC 9964).
pub const ALG_ML_DSA_65: i64 = -49;

/// COSE algorithm identifier for `ML-DSA-87` (RFC 9964).
pub const ALG_ML_DSA_87: i64 = -50;

/// COSE algorithm identifier for X-Wing HPKE (`0x647a` / HKDF-SHA256 / AES-256-GCM).
pub const ALG_HPKE_XWING: i64 = -65551;

/// COSE algorithm identifier for ML-KEM-1024 HPKE (`0x0042` / HKDF-SHA384 / AES-256-GCM).
pub const ALG_HPKE_MLKEM1024: i64 = -65552;

/// COSE algorithm identifier for `AES-256-GCM`.
pub const ALG_AES_256_GCM: i64 = 3;

/// COSE algorithm identifier for `ChaCha20/Poly1305`.
pub const ALG_CHACHA20_POLY1305: i64 = 24;

/// COSE `unprotected` header label for pluggable `trust-proof` entries.
pub const HEADER_TRUST_PROOFS: i64 = -65540;

/// COSE `unprotected` header label for `rollover_chain`.
pub const HEADER_ROLLOVER_CHAIN: i64 = -65541;

/// COSE `unprotected` header label for RFC 9921 `3161-ctt`.
pub const HEADER_TIMESTAMP_3161: i64 = 270;

/// COSE `protected` header label for `PQMail-AI/1` `subject_kind`.
pub const HEADER_AI_SUBJECT_KIND: i64 = -65538;

/// COSE `protected` header label for `PQMail-AI/1` `delegation_ref`.
pub const HEADER_AI_DELEGATION_REF: i64 = -65539;

/// COSE `content type` (`3`) for `PQMailSignedManifest`.
pub const CONTENT_TYPE_MANIFEST: &str = "application/pqmail-manifest+cbor";

/// COSE `typ` (`16`) for `PQMailSignedManifest`.
pub const TYP_SIGNED_MANIFEST: &str = "application/pqmail-signed+cose;v=1";

/// COSE `external_aad` for `PQMailSignedManifest`.
pub const AAD_SIGNED_MANIFEST: &[u8] = b"pqmail/v1/signed-manifest";

/// COSE `content type` (`3`) for `PQMailKeyBundle`.
pub const CONTENT_TYPE_KEY_BUNDLE: &str = "application/pqmail-key-bundle+cbor";

/// COSE `typ` (`16`) for `PQMailKeyBundle`.
pub const TYP_KEY_BUNDLE: &str = "application/pqmail-key-bundle+cose;v=1";

/// COSE `external_aad` for `PQMailKeyBundle`.
pub const AAD_KEY_BUNDLE: &[u8] = b"pqmail/v1/key-bundle";

/// MIME media type for a binary `PQMailEnvelope`.
pub const MEDIA_TYPE_ENVELOPE: &str = "application/pqmail+cbor; version=1";

/// MIME control-part media type for RFC 1847 `multipart/encrypted`.
pub const MEDIA_TYPE_ENCRYPTED_CONTROL: &str = "application/pqmail-encrypted";

/// Extension URI for `PQMail-AI/1`.
pub const EXT_URI_AI_V1: &str = "urn:pqmail:ext:ai-v1";

/// Trust-proof type identifier for Profile B (`pqmail-kt/1`).
pub const PROOF_TYPE_KT_V1: &str = "pqmail-kt/1";

/// Trust-proof type identifier for Profile C (`pqmail-state/1`).
pub const PROOF_TYPE_STATE_V1: &str = "pqmail-state/1";

/// Unified error type returned by `pqmail_core` operations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Error {
    /// Strict deterministic CBOR decoding or encoding violation.
    #[error("cbor error: {0}")]
    Cbor(String),

    /// Invalid mailbox address, `mailto:` URI, or domain syntax.
    #[error("identity error: {0}")]
    Identity(String),

    /// Malformed AKP key, private-key leakage, or invalid cryptographic key point/modulus.
    #[error("key error: {0}")]
    Key(String),

    /// Invalid COSE header structure, overlap, `typ`, or unsupported critical header.
    #[error("cose error: {0}")]
    Cose(String),

    /// Cryptographic encryption, decryption, HPKE, AEAD, commitment, or signature failure.
    #[error("crypto error: {0}")]
    Crypto(String),

    /// Key bundle, rollover chain, or update pinning violation.
    #[error("bundle error: {0}")]
    Bundle(String),

    /// Envelope, manifest, Bcc, padding, or time-validity check failure.
    #[error("envelope error: {0}")]
    Envelope(String),

    /// Envelope re-sealed to a recipient absent from the signed `To`/`Cc`/`Bcc` headers.
    #[error("surreptitious forwarding: {0}")]
    SurreptitiousForwarding(String),

    /// Chunked stream length, chunk size, Merkle root, or proof verification failure.
    #[error("stream error: {0}")]
    Stream(String),

    /// RFC 1847 / RFC 2387 MIME framing or outer header mismatch.
    #[error("mime error: {0}")]
    Mime(String),

    /// Directory proof verification failure with a machine-readable reason code.
    #[error("proof error ({reason}): {detail}")]
    Proof {
        /// Standard short reason code matching the profile conformance suite
        /// (`trust root`, `mailbox`, `profile`, `encoding`, `freshness`,
        /// `inclusion`, `consistency`, `quorum`, `signature`, `checkpoint`).
        reason: &'static str,
        /// Human-readable detail.
        detail: String,
    },
}

/// Convenience result alias for `pqmail_core`.
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Construct a structured directory proof error with a standard reason tag.
    pub fn proof(reason: &'static str, detail: impl Into<String>) -> Self {
        Self::Proof {
            reason,
            detail: detail.into(),
        }
    }

    /// Return `true` when this error reports suspected surreptitious forwarding.
    pub fn is_surreptitious_forwarding(&self) -> bool {
        matches!(self, Self::SurreptitiousForwarding(_))
    }
}
