//! `PQMail-AI/1` (`urn:pqmail:ext:ai-v1`) agent isolation, delegated signing
//! (`crit: [15, 16, -65538]`), and single-attachment least-privilege disclosure.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use dmsg_types::{Error, Result, ensure};
use pqmail_core::{
    ai::{OriginClass, StructuredPart, SubjectKind},
    bundle::VerifiedKeyBundle,
    envelope::{
        ManifestVerifyOptions, PQMailManifest, PartData, SignManifestOptions,
        VerifiedSignedManifest, sign_manifest, verify_signed_manifest,
    },
    sign::SigningPrivateKey,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Explicit single-attachment least-privilege grant issued for one specific
/// `(email_id, part_index, sha256)` tuple — never a wildcard over all attachments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentDisclosureGrant {
    /// Authenticated email identifier this grant applies to.
    pub email_id: String,
    /// Exact zero-based index into `manifest.parts` (or attachment list).
    pub part_index: usize,
    /// Exact SHA-256 hex digest of the approved attachment plaintext.
    pub sha256_hex: String,
}

/// Disclosed single attachment payload returned to an Agent under least privilege.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisclosedAttachment {
    /// Email identifier.
    pub email_id: String,
    /// Approved part index.
    pub part_index: usize,
    /// Filename (sanitized basename).
    pub filename: String,
    /// MIME content type.
    pub content_type: String,
    /// SHA-256 hex digest matching the grant.
    pub sha256_hex: String,
    /// Standard base64-encoded attachment bytes.
    pub data_b64: String,
    /// Byte length.
    pub size: usize,
}

/// Extract `PQMail-AI/1` `structured_parts` strictly isolated from human display
/// bodies (`text_plain` / `text_html`), explicitly tagging them as untrusted data.
pub fn extract_isolated_structured_parts(
    email_id: &str,
    verified: &VerifiedSignedManifest,
) -> Value {
    let parts: Vec<Value> = verified
        .manifest
        .structured_parts
        .iter()
        .enumerate()
        .map(|(idx, part)| {
            let (inline_b64, size) = match &part.data {
                PartData::Inline(raw) => (Some(BASE64.encode(raw)), raw.len() as u64),
                PartData::Blob(b) => (None, b.plaintext_size),
            };
            json!({
                "index": idx,
                "schema_uri": part.schema_uri,
                "content_type": part.content_type,
                "origin_class": match part.origin_class {
                    OriginClass::AuthorSigned => "author_signed",
                    OriginClass::DelegatedAgent => "delegated_agent",
                    OriginClass::ToolOutput => "tool_output",
                },
                "intent_hint": part.intent_hint,
                "data_b64": inline_b64,
                "size": size,
                "untrusted_data": true,
            })
        })
        .collect();

    json!({
        "email_id": email_id,
        "from": verified.manifest.from.uri,
        "subject_kind": match verified.ai_attribution.subject_kind {
            SubjectKind::Human => "human",
            SubjectKind::DelegatedAgent => "delegated_agent",
            SubjectKind::Automated => "automated",
        },
        "delegation_ref_hex": verified.ai_attribution.delegation_ref.map(hex::encode),
        "human_body_omitted": true,
        "attachments_omitted": true,
        "structured_parts": parts,
    })
}

/// Enforce single-attachment least-privilege disclosure: an Agent holding
/// `grant` may read ONLY the single `(email_id, part_index, sha256_hex)` part
/// explicitly authorized by the owner — never other parts or other emails.
///
/// # Errors
/// Returns `Error::Forbidden` if `email_id`, `part_index`, or `sha256_hex` does
/// not exactly match `grant`, or `Error::NotFound` if the part does not exist
/// or has no inline bytes available.
pub fn disclose_single_attachment(
    email_id: &str,
    requested_part_index: usize,
    grant: &AttachmentDisclosureGrant,
    part: Option<(&str, &str, &[u8])>,
) -> Result<DisclosedAttachment> {
    ensure(
        grant.email_id == email_id && grant.part_index == requested_part_index,
        Error::Forbidden,
    )?;
    let (filename, content_type, bytes) = part.ok_or(Error::NotFound)?;
    let actual_sha256 = hex::encode(Sha256::digest(bytes));
    ensure(
        actual_sha256.eq_ignore_ascii_case(&grant.sha256_hex),
        Error::Forbidden,
    )?;
    Ok(DisclosedAttachment {
        email_id: email_id.to_owned(),
        part_index: requested_part_index,
        filename: filename.to_owned(),
        content_type: content_type.to_owned(),
        sha256_hex: actual_sha256,
        data_b64: BASE64.encode(bytes),
        size: bytes.len(),
    })
}

/// Sign a `PQMail/1` manifest on behalf of a delegated AI Agent, automatically
/// setting `subject_kind = DelegatedAgent (2)` in `crit: [15, 16, -65538]` and
/// binding `delegation_ref (-65539)` to the external delegation credential hash.
///
/// # Errors
/// Returns `Error::IntegrityFailed` if signing or canonical encoding fails.
pub fn sign_delegated_agent_manifest(
    manifest: &PQMailManifest,
    agent_signing_key: &SigningPrivateKey,
    delegation_ref: [u8; 32],
    iat_secs: i64,
) -> Result<Vec<u8>> {
    sign_manifest(
        manifest,
        agent_signing_key,
        &SignManifestOptions {
            iat: iat_secs,
            subject_kind: Some(SubjectKind::DelegatedAgent),
            delegation_ref: Some(delegation_ref),
            timestamp_3161: None,
            deterministic: false,
        },
    )
    .map_err(|_| Error::IntegrityFailed)
}

/// Verify a delegated-agent `PQMailSignedManifest` against `sender_bundle`,
/// enforcing `PQMail-AI/1` `subject_kind == DelegatedAgent` (`crit: [-65538]`)
/// and exact `delegation_ref` match when expected.
///
/// # Errors
/// Returns `Error::AuthRequired` or `Error::IntegrityFailed` on attribution,
/// restriction, or signature mismatch.
pub fn verify_delegated_agent_manifest(
    signed_cose: &[u8],
    sender_bundle: &VerifiedKeyBundle,
    now_secs: i64,
    expected_delegation_ref: Option<[u8; 32]>,
) -> Result<VerifiedSignedManifest> {
    let verified = verify_signed_manifest(
        signed_cose,
        sender_bundle,
        ManifestVerifyOptions::live_with_ai(now_secs),
    )
    .map_err(|_| Error::IntegrityFailed)?;
    ensure(
        verified.ai_attribution.subject_kind == SubjectKind::DelegatedAgent,
        Error::AuthRequired,
    )?;
    if let Some(expected) = expected_delegation_ref {
        ensure(
            verified.ai_attribution.delegation_ref == Some(expected),
            Error::AuthRequired,
        )?;
    }
    Ok(verified)
}

/// Convert a JSON structured-part payload into a validated [`StructuredPart`]
/// tagged with `OriginClass::DelegatedAgent`.
///
/// # Errors
/// Returns `Error::InvalidInput` on malformed schema URI, media type, or base64 bytes.
pub fn build_delegated_structured_part(
    schema_uri: &str,
    content_type: &str,
    data_b64: &str,
    intent_hint: Option<String>,
) -> Result<StructuredPart> {
    let raw = BASE64
        .decode(data_b64.as_bytes())
        .map_err(|_| Error::InvalidInput("structured_part data_b64".into()))?;
    ensure(
        !schema_uri.is_empty() && schema_uri.len() <= 2048,
        Error::InvalidInput("schema_uri".into()),
    )?;
    ensure(
        !content_type.is_empty() && content_type.len() <= 256,
        Error::InvalidInput("content_type".into()),
    )?;
    Ok(StructuredPart {
        schema_uri: schema_uri.to_owned(),
        content_type: content_type.to_owned(),
        origin_class: OriginClass::DelegatedAgent,
        data: PartData::Inline(raw),
        intent_hint,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pqmail_core::{
        akp::{EncryptionAlg, SigningAlg},
        bundle::{
            BundleVerifyOptions, KeyBundlePayload, SigningKeyEntry, sign_key_bundle,
            verify_key_bundle,
        },
        crypto::EncryptionPrivateKey,
        envelope::MailboxAddr,
    };

    #[test]
    fn delegated_agent_signing_enforces_crit_and_isolates_structured_parts() {
        let now = 1_800_000_000i64;
        let owner_sig = SigningPrivateKey::generate(SigningAlg::CompositeMlDsa65Ed25519).unwrap();
        let agent_sig = SigningPrivateKey::generate(SigningAlg::MlDsa65).unwrap();
        let enc_key = EncryptionPrivateKey::generate(EncryptionAlg::XWing).unwrap();

        let bundle_payload = KeyBundlePayload {
            address: "mailto:alice@dmsg.net".into(),
            bundle_version: 1,
            issued_at: now - 60,
            expires_at: now + 86_400,
            encryption_keys: vec![enc_key.public_key()],
            signing_keys: vec![
                SigningKeyEntry::unrestricted(owner_sig.public_key(), now - 60, None).unwrap(),
                SigningKeyEntry::ai_restricted(
                    agent_sig.public_key(),
                    now - 60,
                    None,
                    SubjectKind::DelegatedAgent,
                )
                .unwrap(),
            ],
            prev_bundle_hash: None,
            stable_subject_uri: None,
        };
        let bundle_wire =
            sign_key_bundle(&bundle_payload, &owner_sig, &[], &[], None, false).unwrap();
        let verified_bundle =
            verify_key_bundle(&bundle_wire, BundleVerifyOptions::live(now)).unwrap();

        let sp = build_delegated_structured_part(
            "https://schema.example/ticket/v1",
            "application/json",
            &BASE64.encode(br#"{"ticket_id":"T-123"}"#),
            Some("ticket.triage".into()),
        )
        .unwrap();

        let manifest = PQMailManifest {
            msg_id: [0xaa; 16],
            rfc5322_message_id: "<agent-1@dmsg.net>".into(),
            from: MailboxAddr::new("mailto:alice@dmsg.net", None).unwrap(),
            to: vec![MailboxAddr::new("mailto:bob@example.com", None).unwrap()],
            cc: vec![],
            bcc: None,
            sender: None,
            reply_to: vec![],
            subject: "Automated ticket summary".into(),
            date_ms: now * 1000,
            tz_offset_min: None,
            in_reply_to: None,
            references: vec![],
            text_plain: Some("Secret human note that must not leak into structured view".into()),
            text_html: None,
            parts: vec![],
            extra_headers: Default::default(),
            structured_parts: vec![sp],
        };

        let delegation_ref = [0x77u8; 32];
        let signed =
            sign_delegated_agent_manifest(&manifest, &agent_sig, delegation_ref, now).unwrap();

        // Core-only verifier without PQMail-AI/1 MUST reject crit [-65538].
        assert!(
            verify_signed_manifest(&signed, &verified_bundle, ManifestVerifyOptions::live(now))
                .is_err()
        );

        // Wrong delegation_ref MUST be rejected.
        assert_eq!(
            verify_delegated_agent_manifest(&signed, &verified_bundle, now, Some([0x88; 32]))
                .unwrap_err(),
            Error::AuthRequired
        );

        // Correct AI-aware verifier succeeds and isolates structured_parts from human body.
        let verified =
            verify_delegated_agent_manifest(&signed, &verified_bundle, now, Some(delegation_ref))
                .unwrap();
        let isolated = extract_isolated_structured_parts("email-1", &verified);
        assert_eq!(isolated["subject_kind"], "delegated_agent");
        assert_eq!(isolated["human_body_omitted"], true);
        assert_eq!(isolated["attachments_omitted"], true);
        assert_eq!(isolated["structured_parts"].as_array().unwrap().len(), 1);
        assert!(!isolated.to_string().contains("Secret human note"));
    }

    #[test]
    fn single_attachment_least_privilege_disclosure_blocks_other_parts_and_emails() {
        let invoice = Some((
            "invoice.pdf",
            "application/pdf",
            b"invoice-bytes".as_slice(),
        ));
        let invoice_sha = hex::encode(Sha256::digest(b"invoice-bytes"));
        let grant = AttachmentDisclosureGrant {
            email_id: "email-42".into(),
            part_index: 0,
            sha256_hex: invoice_sha.clone(),
        };

        // Granted single attachment succeeds.
        let ok = disclose_single_attachment("email-42", 0, &grant, invoice).unwrap();
        assert_eq!(ok.filename, "invoice.pdf");
        assert_eq!(ok.sha256_hex, invoice_sha);

        // Requesting sibling attachment #1 in the SAME email -> FORBIDDEN!
        assert_eq!(
            disclose_single_attachment("email-42", 1, &grant, invoice).unwrap_err(),
            Error::Forbidden
        );

        // Requesting a different email -> FORBIDDEN!
        assert_eq!(
            disclose_single_attachment("email-99", 0, &grant, invoice).unwrap_err(),
            Error::Forbidden
        );

        // Tampered attachment bytes -> FORBIDDEN!
        let tampered = Some(("invoice.pdf", "application/pdf", b"mutated".as_slice()));
        assert_eq!(
            disclose_single_attachment("email-42", 0, &grant, None).unwrap_err(),
            Error::NotFound
        );
        assert_eq!(
            disclose_single_attachment("email-42", 0, &grant, tampered).unwrap_err(),
            Error::Forbidden
        );
    }
}
