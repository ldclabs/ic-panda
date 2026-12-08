use pqmail_core::{
    ALG_COMPOSITE_MLDSA65_ED25519, MAX_ENVELOPE_RECIPIENTS, MAX_KEY_BUNDLE_HEADER_LEN,
    MAX_KID_MATCH_ATTEMPTS, MAX_MANIFEST_PARTS, MAX_MIME_HEADERS, MAX_MIME_PARTS,
    MEDIA_TYPE_ENCRYPTED_CONTROL,
    akp::{AeadAlg, EncryptionAlg, SigningAlg},
    bundle::{
        BundleVerifyOptions, KeyBundlePayload, SigningKeyEntry, sign_key_bundle, verify_key_bundle,
    },
    cbor::{CborValue, decode_deterministic, encode_deterministic},
    crypto::EncryptionPrivateKey,
    envelope::{
        BlobSource, ContentDisposition, HttpsBlobLocator, MailPart, MailboxAddr,
        ManifestVerifyOptions, PQMailEnvelope, PQMailManifest, PQMailRecipient, PartData,
        RecipientTarget, SignManifestOptions, open_envelope, seal_envelope,
    },
    sign::{SigningPrivateKey, encode_sign1, parse_sign1},
    smtp::{
        BuildPqmailMime, MimeBlobPart, build_pqmail_mime, declares_pqmail, open_pqmail_mime,
        parse_pqmail_key_header, parse_pqmail_mime,
    },
    stream::{
        MIN_CHUNK_SIZE, chunk_merkle_proof, open_blob_chunk, open_blob_chunk_unverified_merkle,
        seal_blob,
    },
};
use std::collections::BTreeMap;

const NOW: i64 = 1_780_000_000;

fn make_sender(address: &str) -> (SigningPrivateKey, pqmail_core::bundle::VerifiedKeyBundle) {
    let sk = SigningPrivateKey::generate(SigningAlg::CompositeMlDsa65Ed25519).unwrap();
    let enc = EncryptionPrivateKey::generate(EncryptionAlg::XWing).unwrap();
    let payload = KeyBundlePayload {
        address: address.to_owned(),
        stable_subject_uri: None,
        bundle_version: 1,
        issued_at: NOW - 60,
        expires_at: NOW + 86_400,
        encryption_keys: vec![enc.public_key()],
        signing_keys: vec![SigningKeyEntry::unrestricted(sk.public_key(), NOW - 60, None).unwrap()],
        prev_bundle_hash: None,
    };
    let wire = sign_key_bundle(&payload, &sk, &[], &[], None, false).unwrap();
    let verified = verify_key_bundle(&wire, BundleVerifyOptions::live(NOW)).unwrap();
    (sk, verified)
}

fn sample_manifest(from: &str, to: &str, parts: Vec<MailPart>) -> PQMailManifest {
    PQMailManifest {
        msg_id: [0x42; 16],
        rfc5322_message_id: "<msg@example.org>".into(),
        from: MailboxAddr::new(from, None).unwrap(),
        to: vec![MailboxAddr::new(to, None).unwrap()],
        cc: vec![],
        bcc: None,
        sender: None,
        reply_to: vec![],
        subject: "Hardening test".into(),
        date_ms: NOW * 1000,
        tz_offset_min: None,
        in_reply_to: None,
        references: vec![],
        text_plain: Some("hello".into()),
        text_html: None,
        parts,
        extra_headers: BTreeMap::new(),
        structured_parts: vec![],
    }
}

#[test]
fn envelope_rejects_excessive_recipients_and_kid_matches() {
    let (sender_sk, sender_bundle) = make_sender("mailto:alice@example.org");
    let bob_enc = EncryptionPrivateKey::generate(EncryptionAlg::XWing).unwrap();
    let bob_kid = bob_enc.public_key().kid();

    let dummy_rec = PQMailRecipient {
        kid: bob_kid,
        enc: vec![0u8; EncryptionAlg::XWing.enc_len()],
        ciphertext: [0u8; 48],
    };

    // Encoding rejects > MAX_ENVELOPE_RECIPIENTS.
    let too_many = PQMailEnvelope {
        msg_id: [1u8; 16],
        aead_alg: AeadAlg::Aes256Gcm,
        recipients: vec![dummy_rec.clone(); MAX_ENVELOPE_RECIPIENTS + 1],
        commitment: [2u8; 32],
        encrypted_manifest: vec![3u8; 64],
    };
    assert!(too_many.to_cbor_bytes().is_err());

    // Decoding also rejects raw CBOR with > MAX_ENVELOPE_RECIPIENTS.
    let raw_over_limit = encode_deterministic(&CborValue::Map(vec![
        (CborValue::from_i64(1), CborValue::from_u64(1)),
        (CborValue::from_i64(2), CborValue::Bytes(vec![1u8; 16])),
        (
            CborValue::from_i64(3),
            CborValue::from_i64(AeadAlg::Aes256Gcm.as_cose()),
        ),
        (
            CborValue::from_i64(4),
            CborValue::Array(
                (0..=MAX_ENVELOPE_RECIPIENTS)
                    .map(|_| dummy_rec.to_cbor_value())
                    .collect(),
            ),
        ),
        (CborValue::from_i64(5), CborValue::Bytes(vec![2u8; 32])),
        (CborValue::from_i64(6), CborValue::Bytes(vec![3u8; 64])),
    ]))
    .unwrap();
    assert!(PQMailEnvelope::from_cbor_bytes(&raw_over_limit).is_err());

    // open_envelope stops once > MAX_KID_MATCH_ATTEMPTS entries share the recipient's kid.
    let manifest = sample_manifest("mailto:alice@example.org", "mailto:bob@example.net", vec![]);
    let (valid_bytes, _) = seal_envelope(
        &manifest,
        &sender_sk,
        &SignManifestOptions {
            iat: NOW,
            ..Default::default()
        },
        &[RecipientTarget {
            address: "mailto:bob@example.net".into(),
            encryption_key: bob_enc.public_key(),
        }],
        AeadAlg::Aes256Gcm,
    )
    .unwrap();
    let mut env = PQMailEnvelope::from_cbor_bytes(&valid_bytes).unwrap();
    let real_rec = env.recipients.pop().unwrap();
    let mut padded_recs = vec![dummy_rec; MAX_KID_MATCH_ATTEMPTS];
    padded_recs.push(real_rec);
    env.recipients = padded_recs;
    let bloated = env.to_cbor_bytes().unwrap();

    let err = open_envelope(
        &bloated,
        "mailto:bob@example.net",
        &bob_enc,
        &sender_bundle,
        ManifestVerifyOptions::live(NOW),
    )
    .unwrap_err();
    assert!(err.to_string().contains("too many recipient entries"));
}

#[test]
fn seal_limits_aliases_sharing_a_recipient_key() {
    let (sender, bundle) = make_sender("mailto:alice@example.org");
    let recipient = EncryptionPrivateKey::generate(EncryptionAlg::XWing).unwrap();
    let mut manifest =
        sample_manifest("mailto:alice@example.org", "mailto:bob@example.net", vec![]);
    let targets: Vec<_> = (0..=MAX_KID_MATCH_ATTEMPTS)
        .map(|i| RecipientTarget {
            address: format!("mailto:bob-{i}@example.net"),
            encryption_key: recipient.public_key(),
        })
        .collect();
    manifest.to = targets
        .iter()
        .map(|target| MailboxAddr::new(&target.address, None).unwrap())
        .collect();
    let options = SignManifestOptions {
        iat: NOW,
        ..Default::default()
    };
    let allowed = &targets[..MAX_KID_MATCH_ATTEMPTS];
    let (envelope, _) =
        seal_envelope(&manifest, &sender, &options, allowed, AeadAlg::Aes256Gcm).unwrap();
    open_envelope(
        &envelope,
        &allowed.last().unwrap().address,
        &recipient,
        &bundle,
        ManifestVerifyOptions::live(NOW),
    )
    .unwrap();
    assert!(seal_envelope(&manifest, &sender, &options, &targets, AeadAlg::Aes256Gcm).is_err());
}

#[test]
fn surreptitious_forwarding_uses_typed_error() {
    let (sender_sk, sender_bundle) = make_sender("mailto:alice@example.org");
    let bob_enc = EncryptionPrivateKey::generate(EncryptionAlg::XWing).unwrap();
    let carol_enc = EncryptionPrivateKey::generate(EncryptionAlg::XWing).unwrap();
    let manifest = sample_manifest("mailto:alice@example.org", "mailto:bob@example.net", vec![]);
    let (orig, _) = seal_envelope(
        &manifest,
        &sender_sk,
        &SignManifestOptions {
            iat: NOW,
            ..Default::default()
        },
        &[RecipientTarget {
            address: "mailto:bob@example.net".into(),
            encryption_key: bob_enc.public_key(),
        }],
        AeadAlg::Aes256Gcm,
    )
    .unwrap();
    let opened = open_envelope(
        &orig,
        "mailto:bob@example.net",
        &bob_enc,
        &sender_bundle,
        ManifestVerifyOptions::live(NOW),
    )
    .unwrap();
    let resealed = pqmail_core::envelope::seal_signed_manifest_with_mek(
        manifest.msg_id,
        &opened.signed_manifest_bytes,
        &[7u8; 32],
        &[RecipientTarget {
            address: "mailto:carol@example.net".into(),
            encryption_key: carol_enc.public_key(),
        }],
        AeadAlg::Aes256Gcm,
    )
    .unwrap();

    let err = open_envelope(
        &resealed,
        "mailto:carol@example.net",
        &carol_enc,
        &sender_bundle,
        ManifestVerifyOptions::live(NOW),
    )
    .unwrap_err();
    assert!(err.is_surreptitious_forwarding());
}

#[test]
fn manifest_rejects_excessive_parts_and_open_mime_dedups_cids() {
    let (sender_sk, sender_bundle) = make_sender("mailto:alice@example.org");
    let bob_enc = EncryptionPrivateKey::generate(EncryptionAlg::XWing).unwrap();

    let tiny_part = MailPart {
        disposition: ContentDisposition::Attachment,
        content_type: "text/plain".into(),
        filename: Some("a.txt".into()),
        content_id: None,
        data: PartData::Inline(b"x".to_vec()),
    };
    let too_many_parts = sample_manifest(
        "mailto:alice@example.org",
        "mailto:bob@example.net",
        vec![tiny_part; MAX_MANIFEST_PARTS + 1],
    );
    assert!(too_many_parts.to_cbor_bytes().is_err());

    // Repeated identical blob references succeed and share one decrypted entry.
    let cid = "blob-0-shared@example.org".to_owned();
    let (ct, blob_ref) = seal_blob(
        b"payload-bytes",
        AeadAlg::Aes256Gcm,
        MIN_CHUNK_SIZE,
        BlobSource {
            mime_cid: Some(cid.clone()),
            https_locators: vec![],
        },
    )
    .unwrap();
    let repeated_part = MailPart {
        disposition: ContentDisposition::Attachment,
        content_type: "application/octet-stream".into(),
        filename: Some("dup.bin".into()),
        content_id: None,
        data: PartData::Blob(Box::new(blob_ref.clone())),
    };
    let manifest_dup = sample_manifest(
        "mailto:alice@example.org",
        "mailto:bob@example.net",
        vec![repeated_part.clone(), repeated_part],
    );
    let (env_bytes, _) = seal_envelope(
        &manifest_dup,
        &sender_sk,
        &SignManifestOptions {
            iat: NOW,
            ..Default::default()
        },
        &[RecipientTarget {
            address: "mailto:bob@example.net".into(),
            encryption_key: bob_enc.public_key(),
        }],
        AeadAlg::Aes256Gcm,
    )
    .unwrap();
    let eml = build_pqmail_mime(&BuildPqmailMime {
        outer_from: "<alice@example.org>",
        outer_to: "bob@example.net",
        outer_cc: None,
        outer_date: "Tue, 08 Dec 2026 00:00:00 +0000",
        outer_message_id: "<outer1@example.org>",
        pqmail_key_header: None,
        envelope_bytes: &env_bytes,
        sibling_blobs: &[MimeBlobPart {
            content_id: cid.clone(),
            ciphertext: ct.clone(),
        }],
    })
    .unwrap();
    let opened = open_pqmail_mime(
        &eml,
        "mailto:bob@example.net",
        &bob_enc,
        &sender_bundle,
        ManifestVerifyOptions::live(NOW),
    )
    .unwrap();
    assert_eq!(opened.decrypted_blobs.get(&cid).unwrap(), b"payload-bytes");

    // Conflicting metadata under the same mime_cid is rejected.
    let mut bad_ref = blob_ref.clone();
    bad_ref.blob_key[0] ^= 0xff;
    let manifest_conflict = sample_manifest(
        "mailto:alice@example.org",
        "mailto:bob@example.net",
        vec![
            MailPart {
                disposition: ContentDisposition::Attachment,
                content_type: "application/octet-stream".into(),
                filename: Some("one.bin".into()),
                content_id: None,
                data: PartData::Blob(Box::new(blob_ref)),
            },
            MailPart {
                disposition: ContentDisposition::Attachment,
                content_type: "application/octet-stream".into(),
                filename: Some("two.bin".into()),
                content_id: None,
                data: PartData::Blob(Box::new(bad_ref)),
            },
        ],
    );
    let (env_bad, _) = seal_envelope(
        &manifest_conflict,
        &sender_sk,
        &SignManifestOptions {
            iat: NOW,
            ..Default::default()
        },
        &[RecipientTarget {
            address: "mailto:bob@example.net".into(),
            encryption_key: bob_enc.public_key(),
        }],
        AeadAlg::Aes256Gcm,
    )
    .unwrap();
    let eml_bad = build_pqmail_mime(&BuildPqmailMime {
        outer_from: "<alice@example.org>",
        outer_to: "bob@example.net",
        outer_cc: None,
        outer_date: "Tue, 08 Dec 2026 00:00:00 +0000",
        outer_message_id: "<outer2@example.org>",
        pqmail_key_header: None,
        envelope_bytes: &env_bad,
        sibling_blobs: &[MimeBlobPart {
            content_id: cid,
            ciphertext: ct,
        }],
    })
    .unwrap();
    assert!(
        open_pqmail_mime(
            &eml_bad,
            "mailto:bob@example.net",
            &bob_enc,
            &sender_bundle,
            ManifestVerifyOptions::live(NOW),
        )
        .is_err()
    );
}

#[test]
fn smtp_parser_bounds_parts_headers_and_key_header() {
    let mut many_headers = String::new();
    for i in 0..=MAX_MIME_HEADERS {
        many_headers.push_str(&format!("X-H-{i}: v\r\n"));
    }
    let oversized_headers = format!(
        "{many_headers}Content-Type: multipart/encrypted;\r\n protocol=\"{MEDIA_TYPE_ENCRYPTED_CONTROL}\"; boundary=\"b\"\r\n\r\n--b--\r\n"
    );
    assert!(declares_pqmail(&oversized_headers));
    assert!(matches!(
        parse_pqmail_mime(&oversized_headers),
        Err(pqmail_core::Error::Mime(msg)) if msg == "too many MIME headers"
    ));

    let mut rel = String::from(
        "From: <a@example.org>\r\n\
Content-Type: multipart/related; type=\"multipart/encrypted\"; boundary=\"rel\"\r\n\r\n\
--rel\r\n\
Content-Type: multipart/encrypted; protocol=\"application/pqmail-encrypted\"; boundary=\"enc\"\r\n\r\n\
--enc\r\n\
Content-Type: application/pqmail-encrypted\r\n\r\n\
Version: 1\r\n\
--enc\r\n\
Content-Type: application/octet-stream\r\n\
Content-Transfer-Encoding: base64\r\n\r\n\
QQ==\r\n\
--enc--\r\n",
    );
    for i in 0..=MAX_MIME_PARTS {
        rel.push_str(&format!(
            "--rel\r\n\
Content-Type: application/octet-stream\r\n\
Content-ID: <b-{i}@example.org>\r\n\
Content-Transfer-Encoding: base64\r\n\r\n\
\r\n"
        ));
    }
    rel.push_str("--rel--\r\n");

    // declares_pqmail inspects only the first part, while parse_pqmail_mime enforces MAX_MIME_PARTS.
    assert!(declares_pqmail(&rel));
    assert!(parse_pqmail_mime(&rel).is_err());
    let oversized_root = rel.replacen("--rel\r\n", &format!("--rel\r\n{many_headers}"), 1);
    assert!(declares_pqmail(&oversized_root));
    assert!(matches!(
        parse_pqmail_mime(&oversized_root),
        Err(pqmail_core::Error::Mime(msg)) if msg == "too many MIME headers"
    ));

    let oversized = format!("v=1; bundle={}", "A".repeat(MAX_KEY_BUNDLE_HEADER_LEN * 2));
    assert!(parse_pqmail_key_header(&oversized).is_err());
}

#[test]
fn cose_rejects_self_referential_crit_header() {
    let sk = SigningPrivateKey::generate(SigningAlg::CompositeMlDsa65Ed25519).unwrap();
    let payload = encode_deterministic(&CborValue::Map(vec![(
        CborValue::from_i64(1),
        CborValue::from_u64(1),
    )]))
    .unwrap();
    let protected = CborValue::Map(vec![
        (
            CborValue::from_i64(1),
            CborValue::from_i64(ALG_COMPOSITE_MLDSA65_ED25519),
        ),
        (
            CborValue::from_i64(2),
            CborValue::Array(vec![
                CborValue::from_i64(2),
                CborValue::from_i64(15),
                CborValue::from_i64(16),
            ]),
        ),
        (
            CborValue::from_i64(3),
            CborValue::Text("application/pqmail-manifest+cbor".into()),
        ),
        (
            CborValue::from_i64(4),
            CborValue::Bytes(sk.public_key().kid().to_vec()),
        ),
        (
            CborValue::from_i64(15),
            CborValue::Map(vec![
                (
                    CborValue::from_i64(1),
                    CborValue::Text("mailto:alice@example.org".into()),
                ),
                (CborValue::from_i64(6), CborValue::from_i64(NOW)),
            ]),
        ),
        (
            CborValue::from_i64(16),
            CborValue::Text("application/pqmail-signed+cose;v=1".into()),
        ),
    ]);
    let cose = encode_sign1(
        &sk,
        &protected,
        &CborValue::Map(vec![]),
        &payload,
        b"pqmail/v1/signed-manifest",
        false,
    )
    .unwrap();
    let CborValue::Tag(18, _) = decode_deterministic(&cose).unwrap() else {
        panic!("expected COSE_Sign1 tag");
    };
    let err = parse_sign1(
        &cose,
        "application/pqmail-manifest+cbor",
        "application/pqmail-signed+cose;v=1",
        &[2],
    )
    .unwrap_err();
    assert!(err.to_string().contains("crit MUST NOT include itself (2)"));
}

#[test]
fn https_blob_locator_validates_scheme_authority_and_bearer() {
    for good in [
        "https://cdn.example.org/blobs/abc",
        "https://cdn.example.org:8443/blobs/abc?sig=1#frag",
        "https://[2001:db8::1]/blobs/abc",
        "https://[2001:db8::1]:443/blobs/abc",
    ] {
        let loc = HttpsBlobLocator {
            url: good.into(),
            auth_bearer: Some("tok_abc-123.XYZ+/_=".into()),
            expires_at: Some(NOW + 300),
        };
        let cbor = loc.to_cbor_value().unwrap();
        assert_eq!(HttpsBlobLocator::from_cbor_value(&cbor).unwrap(), loc);
    }

    for bad_url in [
        "",
        "http://cdn.example.org/blob",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "https://",
        "https:///path",
        "https://user:pass@cdn.example.org/blob",
        "https://cdn.example.org\\evil.org/blob",
        "https://cdn..example.org/blob",
        "https://.example.org/blob",
        "https://cdn.example.org:0/blob",
        "https://cdn.example.org:99999/blob",
        "https://[::1/blob",
        "https://[not-ipv6]/blob",
        "https://cdn.example.org/blob\r\nX-Test: 1",
        "https://cdn.example.org/blob with space",
        "https://cdn.example.org/blob\u{a0}",
    ] {
        let loc = HttpsBlobLocator {
            url: bad_url.into(),
            auth_bearer: None,
            expires_at: None,
        };
        assert!(
            loc.to_cbor_value().is_err(),
            "expected error for {bad_url:?}"
        );
        let raw = CborValue::Map(vec![(
            CborValue::from_i64(1),
            CborValue::Text(bad_url.into()),
        )]);
        assert!(
            HttpsBlobLocator::from_cbor_value(&raw).is_err(),
            "expected decode error for {bad_url:?}"
        );
    }

    for bad_token in [
        "",
        "tok\r\nInjected: 1",
        "tok with space",
        "tok\0null",
        "tok\u{a0}",
    ] {
        let loc = HttpsBlobLocator {
            url: "https://cdn.example.org/blob".into(),
            auth_bearer: Some(bad_token.into()),
            expires_at: None,
        };
        assert!(
            loc.to_cbor_value().is_err(),
            "expected error for token {bad_token:?}"
        );
    }
}

#[test]
fn open_blob_chunk_enforces_merkle_proof_by_default() {
    let data = vec![0x5a; MIN_CHUNK_SIZE as usize + 128];
    let (ct, blob_ref) = seal_blob(
        &data,
        AeadAlg::Aes256Gcm,
        MIN_CHUNK_SIZE,
        BlobSource {
            mime_cid: Some("b@example.org".into()),
            https_locators: vec![],
        },
    )
    .unwrap();
    let step = MIN_CHUNK_SIZE as usize + 16;
    let chunks = [&ct[..step], &ct[step..]];
    let proof = chunk_merkle_proof(&chunks, 0).unwrap();

    assert_eq!(
        open_blob_chunk(chunks[0], 0, &blob_ref, &proof).unwrap(),
        &data[..MIN_CHUNK_SIZE as usize]
    );
    assert!(open_blob_chunk(chunks[0], 0, &blob_ref, &[]).is_err());

    assert_eq!(
        open_blob_chunk_unverified_merkle(chunks[0], 0, &blob_ref).unwrap(),
        &data[..MIN_CHUNK_SIZE as usize]
    );
    let mut tampered = chunks[0].to_vec();
    tampered[0] ^= 1;
    assert!(open_blob_chunk_unverified_merkle(&tampered, 0, &blob_ref).is_err());
}
