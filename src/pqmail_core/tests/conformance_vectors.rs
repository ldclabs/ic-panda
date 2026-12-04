//! Full conformance test suite executing all three PQMail/1 v0.5 vector packs:
//! - `tests/vectors/pqmail-v1/pqmail-v1.vectors.json` (TV-01 .. TV-13)
//! - `tests/vectors/pqmail-v1/profile-b.vectors.json` (20 cases)
//! - `tests/vectors/pqmail-v1/profile-c.vectors.json` (19 cases)
//!
//! Also runs full Rust-native end-to-end round-trip tests.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pqmail_core::{
    AAD_KEY_BUNDLE, AAD_SIGNED_MANIFEST, ALG_COMPOSITE_MLDSA65_ED25519, Error,
    HEADER_TRUST_PROOFS,
    ai::{OriginClass, StructuredPart, SubjectKind},
    akp::{
        AeadAlg, AkpPublicKey, EncryptionAlg, SigningAlg, validate_encryption_public_key,
        validate_signing_public_key,
    },
    bundle::{
        BundlePin, BundleVerifyOptions, DirectoryProofStatus, KeyBundlePayload, RolloverLink,
        SigningKeyEntry, check_bundle_update, sign_key_bundle, verify_key_bundle,
    },
    cbor::{CborValue, decode_deterministic, encode_deterministic},
    crypto::{EncryptionPrivateKey, pad_iso7816_bucket, unpad_iso7816},
    discovery::{DkimSummary, DnsPqmailPolicy, Profile0Context, allow_profile0_header},
    envelope::{
        BlobSource, ContentDisposition, EncryptedBlobRef, MailPart, MailboxAddr,
        ManifestVerifyOptions, PQMailManifest, PartData, RecipientTarget, SignManifestOptions,
        open_envelope, seal_envelope, verify_signed_manifest,
    },
    identity::normalize_smtp,
    proofs::{
        DirectoryCheckpoint, ProfileBTrustRoot, ProfileCTrustRoot, verify_profile_b_attached,
        verify_profile_c_attached,
    },
    sign::{SigningPrivateKey, verify_raw_signature},
    smtp::{
        BuildPqmailMime, MimeBlobPart, build_pqmail_mime, fold_base64_crlf,
        format_pqmail_key_header, open_pqmail_mime, parse_pqmail_key_header,
    },
    stream::{chunk_merkle_proof, open_blob, open_blob_chunk, seal_blob},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;

const NOW: i64 = 1_796_401_800;

fn vector_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/vectors/pqmail-v1")
        .join(name)
}

fn load_json(name: &str) -> Value {
    let raw = std::fs::read_to_string(vector_path(name)).expect("read vector json");
    serde_json::from_str(&raw).expect("parse vector json")
}

fn b64(s: &str) -> Vec<u8> {
    BASE64.decode(s).expect("valid base64")
}

fn unhex(s: &str) -> Vec<u8> {
    hex::decode(s).expect("valid hex")
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn mutate_wrong_typ(cose_bytes: &[u8]) -> Vec<u8> {
    let CborValue::Tag(18, inner) = decode_deterministic(cose_bytes).unwrap() else {
        panic!("expected tag 18");
    };
    let CborValue::Array(mut items) = *inner else {
        panic!("expected array");
    };
    let CborValue::Map(mut prot) = decode_deterministic(items[0].as_bytes().unwrap()).unwrap()
    else {
        panic!("expected prot map");
    };
    for (k, v) in &mut prot {
        if k.as_i64() == Some(16) {
            let s = v.as_text().unwrap().replace(";v=1", ";v=2");
            *v = CborValue::Text(s);
        }
    }
    items[0] = CborValue::Bytes(encode_deterministic(&CborValue::Map(prot)).unwrap());
    encode_deterministic(&CborValue::Tag(18, Box::new(CborValue::Array(items)))).unwrap()
}

fn recip_priv_from_vec(keys: &Value, name: &str, alg: EncryptionAlg) -> EncryptionPrivateKey {
    match alg {
        EncryptionAlg::XWing => {
            let seed: [u8; 32] = unhex(keys[name]["xwing_seed_hex"].as_str().unwrap())
                .try_into()
                .unwrap();
            EncryptionPrivateKey::XWing(seed)
        }
        EncryptionAlg::MlKem1024 => {
            let seed: [u8; 64] = unhex(keys[name]["mlkem1024_seed_hex"].as_str().unwrap())
                .try_into()
                .unwrap();
            EncryptionPrivateKey::MlKem1024(seed)
        }
    }
}

#[test]
fn tv01_through_tv13_core_conformance() {
    let vec = load_json("pqmail-v1.vectors.json");
    assert_eq!(vec["schema"], "pqmail-v1-test-vectors");
    assert_eq!(vec["spec_version"], "0.5");
    let nv = &vec["negative_vectors"];

    // TV-01: Identity normalization & strict RFC 3986 percent-encoding
    let discovery = &vec["discovery_local_hash"];
    let lookup = normalize_smtp(discovery["input_address"].as_str().unwrap()).unwrap();
    assert_eq!(
        lookup.local_hash_hex,
        discovery["local_hash_hex"].as_str().unwrap()
    );
    assert_eq!(
        lookup.well_known_path(),
        discovery["well_known_path"].as_str().unwrap()
    );
    for sample in discovery["address_cases"].as_array().unwrap() {
        let id = normalize_smtp(sample["smtp"].as_str().unwrap()).unwrap();
        assert_eq!(id.address, sample["address"].as_str().unwrap());
        assert_eq!(id.local_hash_hex, sample["local_hash_hex"].as_str().unwrap());
    }

    // TV-02: Strict deterministic CBOR & closed AKP rejection
    assert!(decode_deterministic(&unhex(nv["tv02_unsorted_map_cbor_hex"].as_str().unwrap())).is_err());
    assert!(decode_deterministic(&unhex(nv["tv02_overlong_uint_cbor_hex"].as_str().unwrap())).is_err());
    assert!(decode_deterministic(&unhex(nv["tv02_trailing_bytes_cbor_hex"].as_str().unwrap())).is_err());
    assert_eq!(
        decode_deterministic(&unhex("63efbbbf")).unwrap(),
        CborValue::Text("\u{FEFF}".into())
    );
    let akp_priv =
        decode_deterministic(&unhex(nv["tv02_akp_with_private_key_cbor_hex"].as_str().unwrap()))
            .unwrap();
    assert!(AkpPublicKey::from_cbor_value(&akp_priv).is_err());
    let akp_kid =
        decode_deterministic(&unhex(nv["tv02_akp_with_kid_cbor_hex"].as_str().unwrap())).unwrap();
    assert!(AkpPublicKey::from_cbor_value(&akp_kid).is_err());

    // TV-05: Public-key checks (FIPS 203 modulus, X25519 low-order/zero, Ed25519 small-order)
    let keys = &vec["keys"];
    for name in ["alice_xwing", "bob_xwing", "charlie_xwing"] {
        let pub_bytes = b64(keys[name]["public_key_b64"].as_str().unwrap());
        validate_encryption_public_key(EncryptionAlg::XWing, &pub_bytes).unwrap();
    }
    let carol_pub = b64(keys["carol_mlkem1024"]["public_key_b64"].as_str().unwrap());
    validate_encryption_public_key(EncryptionAlg::MlKem1024, &carol_pub).unwrap();

    assert!(
        validate_encryption_public_key(
            EncryptionAlg::XWing,
            &b64(nv["tv05_xwing_coeff_3329_b64"].as_str().unwrap())
        )
        .is_err()
    );
    assert!(
        validate_encryption_public_key(
            EncryptionAlg::XWing,
            &b64(nv["tv05_xwing_low_order_x25519_b64"].as_str().unwrap())
        )
        .is_err()
    );
    let mut zero_xwing = b64(keys["bob_xwing"]["public_key_b64"].as_str().unwrap());
    zero_xwing[1184..].fill(0);
    assert!(validate_encryption_public_key(EncryptionAlg::XWing, &zero_xwing).is_err());

    let mut small_order_ed = b64(keys["alice_signing"]["public_key_b64"].as_str().unwrap());
    small_order_ed[1952..].fill(0);
    assert!(
        validate_signing_public_key(SigningAlg::CompositeMlDsa65Ed25519, &small_order_ed).is_err()
    );

    // TV-06 & TV-07: KeyBundle verification, overlapping headers, wrong typ, signature tamper
    let bundle_wire = b64(vec["key_bundle"]["cose_sign1_b64"].as_str().unwrap());
    let bundle = verify_key_bundle(&bundle_wire, BundleVerifyOptions::live(NOW)).unwrap();
    assert_eq!(
        BASE64.encode(&bundle.payload_bytes),
        vec["key_bundle"]["payload_cbor_b64"].as_str().unwrap()
    );
    assert_eq!(
        hex::encode(bundle.payload_sha256),
        vec["key_bundle"]["payload_sha256_hex"].as_str().unwrap()
    );
    assert_eq!(
        bundle.payload.address,
        discovery["canonical_address"].as_str().unwrap()
    );
    assert_eq!(
        hex::encode(bundle.owner.kid),
        keys["alice_signing"]["kid_hex"].as_str().unwrap()
    );

    // Overlapping COSE header rejected
    let CborValue::Tag(18, inner) = decode_deterministic(&bundle_wire).unwrap() else {
        panic!("expected tag 18");
    };
    let CborValue::Array(mut arr) = *inner else {
        panic!("expected array");
    };
    let CborValue::Map(mut unprot) = arr[1].clone() else {
        panic!("expected map");
    };
    unprot.push((
        CborValue::from_i64(1),
        CborValue::from_i64(ALG_COMPOSITE_MLDSA65_ED25519),
    ));
    arr[1] = CborValue::Map(unprot);
    let overlapped =
        encode_deterministic(&CborValue::Tag(18, Box::new(CborValue::Array(arr)))).unwrap();
    assert!(verify_key_bundle(&overlapped, BundleVerifyOptions::live(NOW)).is_err());

    assert!(
        verify_key_bundle(&mutate_wrong_typ(&bundle_wire), BundleVerifyOptions::live(NOW)).is_err()
    );
    assert!(
        verify_key_bundle(
            &b64(nv["tv04_bundle_signed_by_restricted_key_b64"].as_str().unwrap()),
            BundleVerifyOptions::live(NOW)
        )
        .is_err()
    );

    // Tamper ML-DSA component, Ed25519 component, and cross-AAD reuse
    let CborValue::Tag(18, inner2) = decode_deterministic(&bundle_wire).unwrap() else {
        panic!();
    };
    let CborValue::Array(raw_arr) = *inner2 else {
        panic!();
    };
    let prot_bytes = raw_arr[0].as_bytes().unwrap();
    let payload_bytes = raw_arr[2].as_bytes().unwrap();
    let orig_sig = raw_arr[3].as_bytes().unwrap();
    let sig_struct = pqmail_core::sign::encode_sig_structure(prot_bytes, AAD_KEY_BUNDLE, payload_bytes).unwrap();
    let mut tamper_ed = orig_sig.to_vec();
    *tamper_ed.last_mut().unwrap() ^= 0x01;
    assert!(
        verify_raw_signature(
            bundle.owner.alg,
            &bundle.owner.public_key.pub_bytes,
            &sig_struct,
            &tamper_ed
        )
        .is_err()
    );
    let mut tamper_pq = orig_sig.to_vec();
    tamper_pq[0] ^= 0x01;
    assert!(
        verify_raw_signature(
            bundle.owner.alg,
            &bundle.owner.public_key.pub_bytes,
            &sig_struct,
            &tamper_pq
        )
        .is_err()
    );
    let wrong_aad =
        pqmail_core::sign::encode_sig_structure(prot_bytes, AAD_SIGNED_MANIFEST, payload_bytes)
            .unwrap();
    assert!(
        verify_raw_signature(
            bundle.owner.alg,
            &bundle.owner.public_key.pub_bytes,
            &wrong_aad,
            orig_sig
        )
        .is_err()
    );

    // TV-03 & TV-04: Core-only vs PQMail-AI/1 extension verification
    let main_signed_raw = b64(vec["main_message"]["signed_manifest_cose_b64"].as_str().unwrap());
    let main_verified =
        verify_signed_manifest(&main_signed_raw, &bundle, ManifestVerifyOptions::live(NOW))
            .unwrap();
    assert_eq!(
        BASE64.encode(&main_verified.manifest_bytes),
        vec["main_message"]["manifest_cbor_b64"].as_str().unwrap()
    );
    assert!(
        verify_signed_manifest(
            &mutate_wrong_typ(&main_signed_raw),
            &bundle,
            ManifestVerifyOptions::live(NOW)
        )
        .is_err()
    );

    let main_ai_verified = verify_signed_manifest(
        &main_signed_raw,
        &bundle,
        ManifestVerifyOptions::live_with_ai(NOW),
    )
    .unwrap();
    assert!(!main_ai_verified.manifest.structured_parts.is_empty());

    let unknown_crit_raw = b64(nv["tv04_unknown_crit_cose_b64"].as_str().unwrap());
    assert!(
        verify_signed_manifest(&unknown_crit_raw, &bundle, ManifestVerifyOptions::live(NOW))
            .is_err()
    );
    assert!(
        verify_signed_manifest(
            &unknown_crit_raw,
            &bundle,
            ManifestVerifyOptions::live_with_ai(NOW)
        )
        .is_err()
    );

    let agent_valid_raw = b64(vec["ai_extension"]["valid_agent_signed_cose_b64"].as_str().unwrap());
    let agent_omit_raw =
        b64(vec["ai_extension"]["invalid_agent_omitted_header_cose_b64"].as_str().unwrap());
    assert!(
        verify_signed_manifest(&agent_valid_raw, &bundle, ManifestVerifyOptions::live(NOW)).is_err()
    );
    assert!(
        verify_signed_manifest(&agent_omit_raw, &bundle, ManifestVerifyOptions::live(NOW)).is_err()
    );
    let agent_ok = verify_signed_manifest(
        &agent_valid_raw,
        &bundle,
        ManifestVerifyOptions::live_with_ai(NOW),
    )
    .unwrap();
    assert_eq!(agent_ok.ai_attribution.subject_kind, SubjectKind::DelegatedAgent);
    assert_eq!(
        hex::encode(agent_ok.ai_attribution.delegation_ref.unwrap()),
        vec["ai_extension"]["delegation_ref_hex"].as_str().unwrap()
    );
    assert!(
        verify_signed_manifest(
            &agent_omit_raw,
            &bundle,
            ManifestVerifyOptions::live_with_ai(NOW)
        )
        .is_err()
    );

    // TV-08 & TV-09: Multi-recipient HPKE (X-Wing + ML-KEM-1024), alias, commitment, padding
    let bob_sk = recip_priv_from_vec(keys, "bob_xwing", EncryptionAlg::XWing);
    let carol_sk = recip_priv_from_vec(keys, "carol_mlkem1024", EncryptionAlg::MlKem1024);
    let charlie_sk = recip_priv_from_vec(keys, "charlie_xwing", EncryptionAlg::XWing);

    let bob_addr = "mailto:bob@provider-b.example";
    let bob_alias_addr = "mailto:bob%2Bwork@provider-b.example";
    let carol_addr = "mailto:carol@gov.example";
    let charlie_addr = "mailto:charlie@audit.example";

    let main_env_raw = b64(vec["main_message"]["envelope_cbor_b64"].as_str().unwrap());
    let bob_open = open_envelope(
        &main_env_raw,
        bob_addr,
        &bob_sk,
        &bundle,
        ManifestVerifyOptions::live(NOW),
    )
    .unwrap();
    let carol_open = open_envelope(
        &main_env_raw,
        carol_addr,
        &carol_sk,
        &bundle,
        ManifestVerifyOptions::live(NOW),
    )
    .unwrap();
    let bob_alias_open = open_envelope(
        &main_env_raw,
        bob_alias_addr,
        &bob_sk,
        &bundle,
        ManifestVerifyOptions::live(NOW),
    )
    .unwrap();

    assert_eq!(*bob_open.mek, *carol_open.mek);
    assert_eq!(*bob_open.mek, *bob_alias_open.mek);
    assert_eq!(
        hex::encode(*bob_open.mek),
        vec["main_message"]["mek_hex"].as_str().unwrap()
    );
    assert_eq!(
        hex::encode(bob_open.commitment),
        vec["main_message"]["commitment_hex"].as_str().unwrap()
    );
    assert_eq!(
        hex::encode(*bob_open.manifest_key),
        vec["main_message"]["manifest_key_hex"].as_str().unwrap()
    );
    assert_eq!(
        hex::encode(bob_open.manifest_nonce),
        vec["main_message"]["manifest_nonce_hex"].as_str().unwrap()
    );
    assert_eq!(
        hex::encode(&bob_open.manifest_aad),
        vec["main_message"]["manifest_aad_hex"].as_str().unwrap()
    );
    assert_eq!(
        BASE64.encode(&bob_open.signed_manifest_bytes),
        vec["main_message"]["signed_manifest_cose_b64"].as_str().unwrap()
    );
    assert_eq!(
        bob_open.padded_len as u64,
        vec["main_message"]["padded_bucket_bytes"].as_u64().unwrap()
    );

    // TV-09 negative checks
    assert!(
        open_envelope(
            &main_env_raw,
            "mailto:mallory@evil.example",
            &bob_sk,
            &bundle,
            ManifestVerifyOptions::live(NOW)
        )
        .is_err()
    );
    let CborValue::Map(mut transplanted) = decode_deterministic(&main_env_raw).unwrap() else {
        panic!();
    };
    for (k, v) in &mut transplanted {
        if k.as_i64() == Some(2) {
            *v = CborValue::Bytes(unhex(vec["bcc_message"]["msg_id_hex"].as_str().unwrap()));
        }
    }
    let transplanted_raw = encode_deterministic(&CborValue::Map(transplanted)).unwrap();
    assert!(
        open_envelope(
            &transplanted_raw,
            bob_addr,
            &bob_sk,
            &bundle,
            ManifestVerifyOptions::live(NOW)
        )
        .is_err()
    );
    assert!(
        open_envelope(
            &b64(nv["tv09_bad_commitment_envelope_b64"].as_str().unwrap()),
            bob_addr,
            &bob_sk,
            &bundle,
            ManifestVerifyOptions::live(NOW)
        )
        .is_err()
    );
    assert!(
        open_envelope(
            &b64(nv["tv09_resealed_manifest_envelope_b64"].as_str().unwrap()),
            carol_addr,
            &carol_sk,
            &bundle,
            ManifestVerifyOptions::live(NOW)
        )
        .is_err()
    );
    assert!(unpad_iso7816(&vec![0u8; 1024]).is_err());

    let edge_in = vec![0xabu8; 999];
    let edge_padded = pad_iso7816_bucket(&edge_in).unwrap();
    assert_eq!(
        edge_padded.len() as u64,
        vec["padding_edge_case"]["bucket_len"].as_u64().unwrap()
    );
    assert_eq!(
        sha256_hex(&edge_padded),
        vec["padding_edge_case"]["padded_sha256_hex"].as_str().unwrap()
    );
    assert_eq!(unpad_iso7816(&edge_padded).unwrap().len(), 999);

    // TV-10: Isolated Bcc & anti-surreptitious-forwarding
    let bcc_env_raw = b64(vec["bcc_message"]["envelope_cbor_b64"].as_str().unwrap());
    let bcc_open = open_envelope(
        &bcc_env_raw,
        charlie_addr,
        &charlie_sk,
        &bundle,
        ManifestVerifyOptions::live(NOW),
    )
    .unwrap();
    assert_eq!(
        BASE64.encode(&bcc_open.signed_manifest_bytes),
        vec["bcc_message"]["signed_manifest_cose_b64"].as_str().unwrap()
    );
    assert_eq!(
        bcc_open.verified.manifest.rfc5322_message_id,
        main_verified.manifest.rfc5322_message_id
    );
    assert!(
        open_envelope(
            &b64(nv["tv10_surreptitious_forward_envelope_b64"].as_str().unwrap()),
            charlie_addr,
            &charlie_sk,
            &bundle,
            ManifestVerifyOptions::live(NOW)
        )
        .is_err()
    );
    assert!(
        open_envelope(
            &b64(nv["tv10_bcc_forward_envelope_b64"].as_str().unwrap()),
            bob_addr,
            &bob_sk,
            &bundle,
            ManifestVerifyOptions::live(NOW)
        )
        .is_err()
    );

    // TV-11: Chunked AEAD stream + RFC 9162 binary Merkle root + chunk inclusion proof
    let cs = &vec["chunk_stream"];
    let pdf_ref = main_verified
        .manifest
        .parts
        .iter()
        .find_map(|p| match &p.data {
            PartData::Blob(b) => Some(b.as_ref()),
            _ => None,
        })
        .expect("pdf blob ref");
    assert_eq!(hex::encode(pdf_ref.stream_id), cs["stream_id_hex"].as_str().unwrap());
    assert_eq!(hex::encode(pdf_ref.blob_key), cs["blob_key_hex"].as_str().unwrap());
    assert_eq!(pdf_ref.chunk_size as u64, cs["chunk_size"].as_u64().unwrap());
    assert_eq!(pdf_ref.plaintext_size, cs["plaintext_size"].as_u64().unwrap());
    assert_eq!(
        hex::encode(pdf_ref.ciphertext_merkle_root),
        cs["ciphertext_merkle_root_hex"].as_str().unwrap()
    );
    let cs_ct = b64(cs["ciphertext_b64"].as_str().unwrap());
    let pdf_pt = open_blob(&cs_ct, pdf_ref).unwrap();
    assert_eq!(sha256_hex(&pdf_pt), cs["plaintext_sha256_hex"].as_str().unwrap());

    // Single-chunk random-access Merkle proof verification
    let step = (pdf_ref.chunk_size as usize) + 16;
    let chunks: Vec<&[u8]> = cs_ct.chunks(step).collect();
    for (idx, chunk) in chunks.iter().enumerate() {
        let proof = chunk_merkle_proof(&chunks, idx).unwrap();
        let dec = open_blob_chunk(chunk, idx as u32, pdf_ref, Some(&proof)).unwrap();
        let expected_start = idx * (pdf_ref.chunk_size as usize);
        let expected_end = ((idx + 1) * (pdf_ref.chunk_size as usize)).min(pdf_pt.len());
        assert_eq!(dec, &pdf_pt[expected_start..expected_end]);
    }

    // Negative chunk stream tests
    let mut bad_cs = pdf_ref.clone();
    bad_cs.chunk_size = 65_537;
    assert!(open_blob(&cs_ct, &bad_cs).is_err());

    let mut overflow_ref = pdf_ref.clone();
    overflow_ref.plaintext_size = (1u64 << 32) * u64::from(pdf_ref.chunk_size) + 1;
    assert!(open_blob(&cs_ct, &overflow_ref).is_err());

    let mut swapped = Vec::with_capacity(cs_ct.len());
    swapped.extend_from_slice(&cs_ct[step..2 * step]);
    swapped.extend_from_slice(&cs_ct[..step]);
    swapped.extend_from_slice(&cs_ct[2 * step..]);
    assert!(open_blob(&swapped, pdf_ref).is_err());
    assert!(open_blob(&cs_ct[..2 * step], pdf_ref).is_err());

    let empty = &cs["empty_chacha"];
    let empty_ref =
        EncryptedBlobRef::from_cbor_value(&decode_deterministic(&b64(empty["ref_cbor_b64"].as_str().unwrap())).unwrap())
            .unwrap();
    assert!(open_blob(&b64(empty["ciphertext_b64"].as_str().unwrap()), &empty_ref).unwrap().is_empty());

    let extra = &nv["tv11_extra_empty_chunk"];
    let extra_ref =
        EncryptedBlobRef::from_cbor_value(&decode_deterministic(&b64(extra["ref_cbor_b64"].as_str().unwrap())).unwrap())
            .unwrap();
    assert!(open_blob(&b64(extra["ciphertext_b64"].as_str().unwrap()), &extra_ref).is_err());

    // TV-12: RFC 1847 & RFC 2387 MIME parsing, CID attachment match, outer From anti-spoofing
    let raw_eml = vec["smtp_mime"]["raw_eml"].as_str().unwrap();
    let opened_main_mime = open_pqmail_mime(
        raw_eml,
        bob_addr,
        &bob_sk,
        &bundle,
        ManifestVerifyOptions::live(NOW),
    )
    .unwrap();
    let spoofed_eml = raw_eml.replace("alice@provider-a.example", "ceo@spoofed.example");
    assert!(
        open_pqmail_mime(
            &spoofed_eml,
            bob_addr,
            &bob_sk,
            &bundle,
            ManifestVerifyOptions::live(NOW)
        )
        .is_err()
    );

    let related_bcc = vec["smtp_mime"]["related_bcc_template"]
        .as_str()
        .unwrap()
        .replace("{{envelope}}", &fold_base64_crlf(&bcc_env_raw))
        .replace("{{blob}}", &fold_base64_crlf(&cs_ct));
    let opened_bcc_mime = open_pqmail_mime(
        &related_bcc,
        charlie_addr,
        &charlie_sk,
        &bundle,
        ManifestVerifyOptions::live(NOW),
    )
    .unwrap();
    assert_ne!(
        opened_bcc_mime.outer_message_id,
        opened_main_mime.outer_message_id
    );
    assert_eq!(opened_bcc_mime.decrypted_blobs.len(), 1);
    assert!(
        open_pqmail_mime(
            &related_bcc.replace("Content-ID:", "X-CID:"),
            charlie_addr,
            &charlie_sk,
            &bundle,
            ManifestVerifyOptions::live(NOW)
        )
        .is_err()
    );

    // TV-13: DNS _pqmail Profile 0, rollover_chain, clock skew & RFC 9921 LTV
    let input_addr = discovery["input_address"].as_str().unwrap();
    let valid_dkim = DkimSummary {
        valid: true,
        domain: lookup.domain.clone(),
        signed_headers: vec!["from".into(), "pqmail-key".into()],
    };
    let base_ctx = Profile0Context {
        dns_policy: DnsPqmailPolicy::Absent,
        http_status: Some(301),
        already_pinned: false,
        outer_from: &[input_addr],
        pqmail_key_header_count: 1,
        dmarc_pass: true,
        dkim: Some(&valid_dkim),
    };
    assert!(allow_profile0_header(&bundle.payload.address, &base_ctx));
    assert!(allow_profile0_header(
        &bundle.payload.address,
        &Profile0Context {
            dns_policy: DnsPqmailPolicy::Optional,
            http_status: Some(404),
            ..base_ctx.clone()
        }
    ));
    assert!(!allow_profile0_header(
        &bundle.payload.address,
        &Profile0Context {
            dns_policy: DnsPqmailPolicy::Directory,
            http_status: Some(404),
            ..base_ctx.clone()
        }
    ));
    assert!(!allow_profile0_header(
        &bundle.payload.address,
        &Profile0Context {
            dns_policy: DnsPqmailPolicy::Error,
            http_status: Some(404),
            ..base_ctx.clone()
        }
    ));
    assert!(!allow_profile0_header(
        &bundle.payload.address,
        &Profile0Context {
            dns_policy: DnsPqmailPolicy::Optional,
            http_status: Some(503),
            ..base_ctx.clone()
        }
    ));
    assert!(!allow_profile0_header(
        &bundle.payload.address,
        &Profile0Context {
            already_pinned: true,
            ..base_ctx.clone()
        }
    ));
    assert!(!allow_profile0_header(
        &bundle.payload.address,
        &Profile0Context {
            dmarc_pass: false,
            ..base_ctx.clone()
        }
    ));
    assert!(!allow_profile0_header(
        &bundle.payload.address,
        &Profile0Context {
            pqmail_key_header_count: 2,
            ..base_ctx.clone()
        }
    ));
    assert!(!allow_profile0_header(
        &bundle.payload.address,
        &Profile0Context {
            outer_from: &[],
            ..base_ctx.clone()
        }
    ));
    assert!(!allow_profile0_header(
        &bundle.payload.address,
        &Profile0Context {
            outer_from: &["other@provider-a.example"],
            ..base_ctx.clone()
        }
    ));
    assert!(!allow_profile0_header(
        &bundle.payload.address,
        &Profile0Context {
            dkim: None,
            ..base_ctx.clone()
        }
    ));
    let missing_hdr_dkim = DkimSummary {
        signed_headers: vec!["from".into()],
        ..valid_dkim.clone()
    };
    assert!(!allow_profile0_header(
        &bundle.payload.address,
        &Profile0Context {
            dkim: Some(&missing_hdr_dkim),
            ..base_ctx.clone()
        }
    ));
    let wrong_domain_dkim = DkimSummary {
        domain: "other.example".into(),
        ..valid_dkim.clone()
    };
    assert!(!allow_profile0_header(
        &bundle.payload.address,
        &Profile0Context {
            dkim: Some(&wrong_domain_dkim),
            ..base_ctx
        }
    ));

    // Rollover chain & update checks
    let pin = bundle.to_pin(false);
    let rotated_at = vec["key_bundle"]["successor_issued_at"].as_i64().unwrap();
    let v3_at = vec["key_bundle"]["rollover_v3_issued_at"].as_i64().unwrap();
    let successor = verify_key_bundle(
        &b64(vec["key_bundle"]["successor_cose_sign1_b64"].as_str().unwrap()),
        BundleVerifyOptions::live(rotated_at),
    )
    .unwrap();
    let v3_wire = b64(vec["key_bundle"]["rollover_v3_cose_sign1_b64"].as_str().unwrap());
    let v3_bundle = verify_key_bundle(&v3_wire, BundleVerifyOptions::live(v3_at)).unwrap();

    check_bundle_update(&pin, &bundle, NOW, DirectoryProofStatus::None).unwrap();
    check_bundle_update(&pin, &successor, rotated_at, DirectoryProofStatus::None).unwrap();
    check_bundle_update(&pin, &v3_bundle, v3_at, DirectoryProofStatus::None).unwrap();
    let pin_v2 = successor.to_pin(false);
    check_bundle_update(&pin_v2, &v3_bundle, v3_at, DirectoryProofStatus::None).unwrap();

    let bad_rollover = verify_key_bundle(
        &b64(nv["tv13_rollover_by_restricted_key_b64"].as_str().unwrap()),
        BundleVerifyOptions::live(v3_at),
    )
    .unwrap();
    assert!(check_bundle_update(&pin, &bad_rollover, v3_at, DirectoryProofStatus::None).is_err());

    let verified_pin = bundle.to_pin(true);
    check_bundle_update(&verified_pin, &v3_bundle, v3_at, DirectoryProofStatus::Verified).unwrap();
    let mut ver2_pin = pin.clone();
    ver2_pin.version = 2;
    assert!(check_bundle_update(&ver2_pin, &bundle, NOW, DirectoryProofStatus::Verified).is_err());
    assert!(
        check_bundle_update(&ver2_pin, &successor, rotated_at, DirectoryProofStatus::Verified)
            .is_err()
    );
    assert!(
        check_bundle_update(&verified_pin, &successor, rotated_at, DirectoryProofStatus::None)
            .is_err()
    );
    let mut subject_pin = pin.clone();
    subject_pin.stable_subject_uri = Some("urn:example:owner".into());
    assert!(
        check_bundle_update(&subject_pin, &successor, rotated_at, DirectoryProofStatus::Verified)
            .is_err()
    );
    let mut bad_hash_pin = pin.clone();
    bad_hash_pin.payload_sha256 = [0u8; 32];
    assert!(
        check_bundle_update(&bad_hash_pin, &successor, rotated_at, DirectoryProofStatus::None)
            .is_err()
    );
    assert!(check_bundle_update(&pin, &bundle, NOW, DirectoryProofStatus::Invalid).is_err());

    // Clock skew & RFC 9921 LTV historical verification
    verify_key_bundle(
        &bundle_wire,
        BundleVerifyOptions::live(bundle.payload.issued_at - 120),
    )
    .unwrap();
    assert!(
        verify_key_bundle(
            &bundle_wire,
            BundleVerifyOptions::live(bundle.payload.issued_at - 301)
        )
        .is_err()
    );
    assert!(
        verify_key_bundle(
            &bundle_wire,
            BundleVerifyOptions::live(bundle.payload.expires_at)
        )
        .is_err()
    );

    // 2s fast sender clock vs TSA evidence_time -> accepted
    verify_signed_manifest(
        &main_signed_raw,
        &v3_bundle,
        ManifestVerifyOptions {
            now: v3_at,
            evidence_time: Some(NOW - 2),
            support_ai_ext: false,
        },
    )
    .unwrap();

    // 10 years after bundle expiry -> historical LTV still succeeds!
    let hist_v3 = verify_key_bundle(&v3_wire, BundleVerifyOptions::historical(v3_at)).unwrap();
    let ten_years_later = hist_v3.payload.expires_at + 315_360_000;
    verify_signed_manifest(
        &main_signed_raw,
        &hist_v3,
        ManifestVerifyOptions {
            now: ten_years_later,
            evidence_time: Some(NOW),
            support_ai_ext: false,
        },
    )
    .unwrap();

    // Without evidence_time, expired bundle or revoked key fails
    assert!(
        verify_signed_manifest(
            &main_signed_raw,
            &hist_v3,
            ManifestVerifyOptions::live(ten_years_later)
        )
        .is_err()
    );
    assert!(
        verify_signed_manifest(
            &main_signed_raw,
            &v3_bundle,
            ManifestVerifyOptions::live(v3_at)
        )
        .is_err()
    );
    assert!(
        verify_signed_manifest(
            &main_signed_raw,
            &v3_bundle,
            ManifestVerifyOptions {
                now: v3_at,
                evidence_time: Some(rotated_at),
                support_ai_ext: false,
            }
        )
        .is_err()
    );
}

fn mutate_attached_proof(
    wire: &[u8],
    v: &Value,
    test: &Value,
) -> Vec<u8> {
    if test.get("proof_from").is_none()
        && test.get("invalid_proof").is_none()
        && test.get("copies").is_none()
    {
        return wire.to_vec();
    }
    let CborValue::Tag(18, inner) = decode_deterministic(wire).unwrap() else {
        panic!("expected tag 18");
    };
    let CborValue::Array(mut arr) = *inner else {
        panic!("expected array");
    };
    let CborValue::Map(mut unprot) = arr[1].clone() else {
        panic!("expected map");
    };
    let proof_pos = unprot
        .iter()
        .position(|(k, _)| k.as_i64() == Some(HEADER_TRUST_PROOFS))
        .expect("trust proof header");
    let CborValue::Array(mut proofs) = unprot[proof_pos].1.clone() else {
        panic!("expected proof array");
    };
    let CborValue::Map(mut record) = proofs[0].clone() else {
        panic!("expected proof record map");
    };
    if let Some(inv_name) = test.get("invalid_proof").and_then(Value::as_str) {
        let bad_bytes = b64(v["invalid_proofs_b64"][inv_name].as_str().unwrap());
        for (k, val) in &mut record {
            if k.as_i64() == Some(2) {
                *val = CborValue::Bytes(bad_bytes.clone());
            }
        }
    }
    if let Some(src_name) = test.get("proof_from").and_then(Value::as_str) {
        let src_wire = b64(v["samples"][src_name]["bundle_cose_b64"].as_str().unwrap());
        let CborValue::Tag(18, src_inner) = decode_deterministic(&src_wire).unwrap() else {
            panic!();
        };
        let src_proof = src_inner.as_array().unwrap()[1]
            .map_get_int(HEADER_TRUST_PROOFS)
            .unwrap()
            .as_array()
            .unwrap()[0]
            .map_get_int(2)
            .unwrap()
            .clone();
        for (k, val) in &mut record {
            if k.as_i64() == Some(2) {
                *val = src_proof.clone();
            }
        }
    }
    let rec_val = CborValue::Map(record);
    match test.get("copies").and_then(Value::as_u64) {
        Some(0) => {
            unprot.remove(proof_pos);
        }
        Some(2) => {
            unprot[proof_pos].1 = CborValue::Array(vec![rec_val.clone(), rec_val]);
        }
        _ => {
            proofs[0] = rec_val;
            unprot[proof_pos].1 = CborValue::Array(proofs);
        }
    }
    arr[1] = CborValue::Map(unprot);
    encode_deterministic(&CborValue::Tag(18, Box::new(CborValue::Array(arr)))).unwrap()
}

#[derive(Clone)]
struct AcceptedState {
    checkpoint: DirectoryCheckpoint,
    bindings: HashMap<(String, String), BundlePin>,
}

#[test]
fn profile_b_conformance_20_cases() {
    let v = load_json("profile-b.vectors.json");
    assert_eq!(v["schema"], "pqmail-kt/1-vectors");
    assert_eq!(v["spec_version"], "0.5");

    let domain = v["domain"].as_str().unwrap();
    let root_keys: Vec<Vec<u8>> = v["trust_roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| b64(r["public_key_b64"].as_str().unwrap()))
        .collect();
    let cfg = ProfileBTrustRoot::new(domain, root_keys[0].clone(), root_keys[1].clone()).unwrap();
    assert_eq!(hex::encode(cfg.anchor), v["anchor_hex"].as_str().unwrap());
    assert_eq!(
        normalize_smtp(v["target"].as_str().unwrap())
            .unwrap()
            .lookup_local,
        v["lookup_local"].as_str().unwrap()
    );

    let mut accepted: HashMap<String, AcceptedState> = HashMap::new();
    let cases = v["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 20);

    for test in cases {
        let name = test["name"].as_str().unwrap();
        let sample_name = test["sample"].as_str().unwrap();
        let sample = &v["samples"][sample_name];
        let prior = test
            .get("prior")
            .and_then(Value::as_str)
            .map(|p| accepted.get(p).expect("missing prior").clone());
        let mut checkpoint = prior.as_ref().map(|p| p.checkpoint.clone());
        if let Some(root_hex) = test.get("prior_root_hex").and_then(Value::as_str) {
            let mut cp = checkpoint.unwrap();
            cp.root = unhex(root_hex).try_into().unwrap();
            checkpoint = Some(cp);
        }
        let sample_issued = sample["issued_at"].as_i64().unwrap();
        let now = test
            .get("now")
            .and_then(Value::as_i64)
            .unwrap_or_else(|| sample_issued.max(checkpoint.as_ref().map_or(0, |c| c.issued_at)));

        let base_wire = b64(sample["bundle_cose_b64"].as_str().unwrap());
        let wire = mutate_attached_proof(&base_wire, &v, test);

        let trust = if let Some(rep) = test.get("replace_root").and_then(Value::as_array) {
            let mut ks = root_keys.clone();
            ks[rep[0].as_u64().unwrap() as usize] = b64(rep[1].as_str().unwrap());
            ProfileBTrustRoot::new(domain, ks[0].clone(), ks[1].clone()).unwrap()
        } else {
            cfg.clone()
        };

        let target = test
            .get("target")
            .and_then(Value::as_str)
            .or_else(|| sample.get("target").and_then(Value::as_str))
            .unwrap_or_else(|| v["target"].as_str().unwrap());
        let tid = normalize_smtp(target).unwrap();
        let mailbox_key = (tid.domain.clone(), tid.lookup_local.clone());
        let prior_pin = prior.as_ref().and_then(|p| p.bindings.get(&mailbox_key));

        let res = verify_profile_b_attached(&wire, &trust, target, now, checkpoint.as_ref(), prior_pin);
        let expect = test["expect"].as_str().unwrap();
        if expect != "accept" {
            match res {
                Err(Error::Proof { reason, .. }) => assert_eq!(reason, expect, "case {name}"),
                other => panic!("case {name}: expected proof error '{expect}', got {other:?}"),
            }
            continue;
        }
        let ok = res.unwrap_or_else(|e| panic!("case {name} failed: {e}"));
        assert_eq!(
            hex::encode(ok.checkpoint.root),
            sample["log_root_hex"].as_str().unwrap(),
            "case {name}"
        );
        assert_eq!(
            hex::encode(ok.checkpoint.state_root.unwrap()),
            sample["state_root_hex"].as_str().unwrap(),
            "case {name}"
        );
        assert_eq!(
            hex::encode(&ok.checkpoint.head_cbor),
            sample["head_cbor_hex"].as_str().unwrap(),
            "case {name}"
        );
        assert_eq!(ok.checkpoint.issued_at, sample_issued, "case {name}");
        assert_eq!(
            hex::encode(ok.checkpoint.slot),
            sample["slot_hex"].as_str().unwrap(),
            "case {name}"
        );
        let mut bindings = prior.map(|p| p.bindings).unwrap_or_default();
        bindings.insert(mailbox_key, ok.bundle_pin);
        accepted.insert(
            sample_name.to_owned(),
            AcceptedState {
                checkpoint: ok.checkpoint,
                bindings,
            },
        );
    }
    assert_eq!(accepted.len(), v["samples"].as_object().unwrap().len());
}

#[test]
fn profile_c_conformance_19_cases() {
    let v = load_json("profile-c.vectors.json");
    assert_eq!(v["schema"], "pqmail-state/1-vectors");
    assert_eq!(v["spec_version"], "0.5");

    let domain = v["domain"].as_str().unwrap();
    let threshold = v["threshold"].as_u64().unwrap() as usize;
    let root_keys: Vec<Vec<u8>> = v["trust_roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| b64(r["public_key_b64"].as_str().unwrap()))
        .collect();
    let cfg = ProfileCTrustRoot::new(domain, threshold, root_keys.clone()).unwrap();
    assert_eq!(hex::encode(cfg.anchor), v["anchor_hex"].as_str().unwrap());
    assert_eq!(
        normalize_smtp(v["target"].as_str().unwrap())
            .unwrap()
            .lookup_local,
        v["lookup_local"].as_str().unwrap()
    );

    let mut accepted: HashMap<String, AcceptedState> = HashMap::new();
    let cases = v["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 19);

    for test in cases {
        let name = test["name"].as_str().unwrap();
        let sample_name = test["sample"].as_str().unwrap();
        let sample = &v["samples"][sample_name];
        let prior = test
            .get("prior")
            .and_then(Value::as_str)
            .map(|p| accepted.get(p).expect("missing prior").clone());
        let mut checkpoint = prior.as_ref().map(|p| p.checkpoint.clone());
        if let Some(root_hex) = test.get("prior_root_hex").and_then(Value::as_str) {
            let mut cp = checkpoint.unwrap();
            cp.root = unhex(root_hex).try_into().unwrap();
            checkpoint = Some(cp);
        }
        let sample_issued = sample["issued_at"].as_i64().unwrap();
        let now = test
            .get("now")
            .and_then(Value::as_i64)
            .unwrap_or_else(|| sample_issued.max(checkpoint.as_ref().map_or(0, |c| c.issued_at)));

        let base_wire = b64(sample["bundle_cose_b64"].as_str().unwrap());
        let wire = mutate_attached_proof(&base_wire, &v, test);

        let trust = if let Some(rep) = test.get("replace_root").and_then(Value::as_array) {
            let mut ks = cfg.validator_keys.clone();
            ks[rep[0].as_u64().unwrap() as usize] = b64(rep[1].as_str().unwrap());
            ProfileCTrustRoot::new(domain, threshold, ks).unwrap()
        } else {
            cfg.clone()
        };

        let target = test
            .get("target")
            .and_then(Value::as_str)
            .or_else(|| sample.get("target").and_then(Value::as_str))
            .unwrap_or_else(|| v["target"].as_str().unwrap());
        let tid = normalize_smtp(target).unwrap();
        let mailbox_key = (tid.domain.clone(), tid.lookup_local.clone());
        let prior_pin = prior.as_ref().and_then(|p| p.bindings.get(&mailbox_key));

        let res = verify_profile_c_attached(&wire, &trust, target, now, checkpoint.as_ref(), prior_pin);
        let expect = test["expect"].as_str().unwrap();
        if expect != "accept" {
            match res {
                Err(Error::Proof { reason, .. }) => assert_eq!(reason, expect, "case {name}"),
                other => panic!("case {name}: expected proof error '{expect}', got {other:?}"),
            }
            continue;
        }
        let ok = res.unwrap_or_else(|e| panic!("case {name} failed: {e}"));
        assert_eq!(
            hex::encode(ok.checkpoint.root),
            sample["root_hex"].as_str().unwrap(),
            "case {name}"
        );
        assert_eq!(
            hex::encode(&ok.checkpoint.head_cbor),
            sample["head_cbor_hex"].as_str().unwrap(),
            "case {name}"
        );
        assert_eq!(ok.checkpoint.issued_at, sample_issued, "case {name}");
        assert_eq!(
            hex::encode(ok.checkpoint.slot),
            sample["slot_hex"].as_str().unwrap(),
            "case {name}"
        );
        let mut bindings = prior.map(|p| p.bindings).unwrap_or_default();
        bindings.insert(mailbox_key, ok.bundle_pin);
        accepted.insert(
            sample_name.to_owned(),
            AcceptedState {
                checkpoint: ok.checkpoint,
                bindings,
            },
        );
    }
    assert_eq!(accepted.len(), v["samples"].as_object().unwrap().len());
}

#[test]
fn end_to_end_rust_native_roundtrip_all_algorithms() {
    let now = 1_800_000_000i64;
    let alice_id = normalize_smtp("Alice+Tag@Example.COM").unwrap();
    let bob_id = normalize_smtp("bob@domain-b.example").unwrap();
    let carol_id = normalize_smtp("carol@domain-c.example").unwrap();

    // Generate all 3 signing algorithms and both HPKE encryption algorithms
    let alice_sig_v1 = SigningPrivateKey::generate(SigningAlg::CompositeMlDsa65Ed25519).unwrap();
    let alice_sig_v2 = SigningPrivateKey::generate(SigningAlg::MlDsa87).unwrap();
    let alice_agent_sig = SigningPrivateKey::generate(SigningAlg::MlDsa65).unwrap();
    let alice_enc = EncryptionPrivateKey::generate(EncryptionAlg::XWing).unwrap();
    let bob_enc = EncryptionPrivateKey::generate(EncryptionAlg::XWing).unwrap();
    let carol_enc = EncryptionPrivateKey::generate(EncryptionAlg::MlKem1024).unwrap();

    let payload_v1 = KeyBundlePayload {
        address: alice_id.address.clone(),
        bundle_version: 1,
        issued_at: now,
        expires_at: now + 86_400 * 30,
        encryption_keys: vec![alice_enc.public_key()],
        signing_keys: vec![
            SigningKeyEntry::unrestricted(alice_sig_v1.public_key(), now - 60, None).unwrap(),
            SigningKeyEntry::ai_restricted(
                alice_agent_sig.public_key(),
                now - 60,
                None,
                SubjectKind::DelegatedAgent,
            )
            .unwrap(),
        ],
        prev_bundle_hash: None,
        stable_subject_uri: Some("urn:pqmail:test:alice".into()),
    };
    let wire_v1 = sign_key_bundle(&payload_v1, &alice_sig_v1, &[], &[], None, false).unwrap();
    let verified_v1 = verify_key_bundle(&wire_v1, BundleVerifyOptions::live(now)).unwrap();

    // Test PQMail-Key header roundtrip
    let hdr = format_pqmail_key_header(&wire_v1);
    assert_eq!(parse_pqmail_key_header(&hdr).unwrap(), wire_v1);

    // Single-device 1-step rollover v1 -> v2 retiring alice_sig_v1 completely
    let payload_v2 = KeyBundlePayload {
        address: alice_id.address.clone(),
        bundle_version: 2,
        issued_at: now + 3600,
        expires_at: now + 86_400 * 60,
        encryption_keys: vec![alice_enc.public_key()],
        signing_keys: vec![
            SigningKeyEntry::unrestricted(alice_sig_v2.public_key(), now + 3500, None).unwrap(),
            SigningKeyEntry::unrestricted(
                alice_sig_v1.public_key(),
                now - 60,
                Some(now + 3600),
            )
            .unwrap(),
            SigningKeyEntry::ai_restricted(
                alice_agent_sig.public_key(),
                now - 60,
                None,
                SubjectKind::DelegatedAgent,
            )
            .unwrap(),
        ],
        prev_bundle_hash: Some(verified_v1.payload_sha256),
        stable_subject_uri: Some("urn:pqmail:test:alice".into()),
    };
    let link = RolloverLink::sign(
        &alice_id.address,
        1,
        verified_v1.payload_sha256,
        2,
        payload_v2.payload_sha256().unwrap(),
        alice_sig_v2.public_key().kid(),
        now + 3550,
        &alice_sig_v1,
        false,
    )
    .unwrap();
    let wire_v2 = sign_key_bundle(&payload_v2, &alice_sig_v2, &[], &[link], None, false).unwrap();
    let verified_v2 = verify_key_bundle(&wire_v2, BundleVerifyOptions::live(now + 3600)).unwrap();
    check_bundle_update(
        &verified_v1.to_pin(false),
        &verified_v2,
        now + 3600,
        DirectoryProofStatus::None,
    )
    .unwrap();

    // Seal a ChaCha20-Poly1305 chunked blob + multi-recipient RFC 2387 MIME message
    let blob_plain = vec![0x42u8; 150_000];
    let cid = "blob-1@example.com".to_owned();
    let (blob_ct, blob_ref) = seal_blob(
        &blob_plain,
        AeadAlg::ChaCha20Poly1305,
        65_536,
        BlobSource {
            mime_cid: Some(cid.clone()),
            https_locators: vec![],
        },
    )
    .unwrap();

    let manifest = PQMailManifest {
        msg_id: [0x11; 16],
        rfc5322_message_id: "<msg-001@example.com>".into(),
        from: MailboxAddr::new(alice_id.address.clone(), Some("Alice".into())).unwrap(),
        to: vec![MailboxAddr::new(bob_id.address.clone(), None).unwrap()],
        cc: vec![MailboxAddr::new(carol_id.address.clone(), None).unwrap()],
        bcc: None,
        sender: None,
        reply_to: vec![],
        subject: "Post-quantum E2EE hello".into(),
        date_ms: (now + 3600) * 1000,
        tz_offset_min: Some(480),
        in_reply_to: None,
        references: vec![],
        text_plain: Some("Hello Bob & Carol!".into()),
        text_html: None,
        parts: vec![MailPart {
            disposition: ContentDisposition::Attachment,
            content_type: "application/octet-stream".into(),
            filename: Some("report.bin".into()),
            content_id: None,
            data: PartData::Blob(Box::new(blob_ref)),
        }],
        extra_headers: Default::default(),
        structured_parts: vec![StructuredPart {
            schema_uri: "https://schema.example/invoice/v1".into(),
            content_type: "application/json".into(),
            origin_class: OriginClass::DelegatedAgent,
            data: PartData::Inline(br#"{"total":42}"#.to_vec()),
            intent_hint: Some("invoice.review".into()),
        }],
    };

    // Sign with delegated AI agent key (`ML-DSA-65`) and seal to X-Wing + ML-KEM-1024
    let (env_bytes, _mek) = seal_envelope(
        &manifest,
        &alice_agent_sig,
        &SignManifestOptions {
            iat: now + 3600,
            subject_kind: Some(SubjectKind::DelegatedAgent),
            delegation_ref: Some([0x99; 32]),
            timestamp_3161: None,
            deterministic: false,
        },
        &[
            RecipientTarget {
                address: bob_id.address.clone(),
                encryption_key: bob_enc.public_key(),
            },
            RecipientTarget {
                address: carol_id.address.clone(),
                encryption_key: carol_enc.public_key(),
            },
        ],
        AeadAlg::ChaCha20Poly1305,
    )
    .unwrap();

    let eml = build_pqmail_mime(&BuildPqmailMime {
        outer_from: "Alice <Alice+Tag@Example.COM>",
        outer_to: "bob@domain-b.example",
        outer_cc: Some("carol@domain-c.example"),
        outer_date: "Fri, 04 Dec 2026 15:00:00 +0000",
        outer_message_id: "<outer-001@example.com>",
        pqmail_key_header: Some(&hdr),
        envelope_bytes: &env_bytes,
        sibling_blobs: &[MimeBlobPart {
            content_id: cid.clone(),
            ciphertext: blob_ct,
        }],
    })
    .unwrap();

    // Core-only recipient rejects delegated agent key; AI-aware recipient opens cleanly
    assert!(
        open_pqmail_mime(
            &eml,
            &bob_id.address,
            &bob_enc,
            &verified_v2,
            ManifestVerifyOptions::live(now + 3600),
        )
        .is_err()
    );
    let opened_carol = open_pqmail_mime(
        &eml,
        &carol_id.address,
        &carol_enc,
        &verified_v2,
        ManifestVerifyOptions::live_with_ai(now + 3600),
    )
    .unwrap();
    assert_eq!(
        opened_carol.opened.verified.ai_attribution.subject_kind,
        SubjectKind::DelegatedAgent
    );
    assert_eq!(opened_carol.decrypted_blobs.get(&cid).unwrap(), &blob_plain);
    assert_eq!(opened_carol.opened.verified.manifest.structured_parts.len(), 1);
}
