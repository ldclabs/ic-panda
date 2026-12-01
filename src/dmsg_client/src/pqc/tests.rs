use super::*;
use crate::crypto::tests::Replay;
use crate::vectors::{bytes, key, load, text};
use serde_json::{Value as Json, json};
use std::path::PathBuf;

fn vector_path(name: &str) -> PathBuf {
    PathBuf::from(format!(
        "{}/../../tests/vectors/client/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
}

fn should_write_vectors() -> bool {
    std::env::var_os("DMSG_WRITE_CLIENT_VECTORS").is_some()
}

fn write_or_compare_vector(name: &str, generated: &Json) {
    let path = vector_path(name);
    let formatted = format!("{}\n", serde_json::to_string_pretty(generated).unwrap());
    if should_write_vectors() {
        std::fs::write(&path, &formatted).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    } else {
        let actual = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "{}: {e} (run with DMSG_WRITE_CLIENT_VECTORS=1)",
                path.display()
            )
        });
        assert_eq!(actual, formatted, "{name} drifted from generator");
    }
}

fn build_xwing_vectors() -> Json {
    let seed_a: Key = [0x11; 32];
    let seed_b: Key = std::array::from_fn(|i| (i as u8).wrapping_mul(7).wrapping_add(3));
    let pk_a = xwing_public(&seed_a);
    let pk_b = xwing_public(&seed_b);
    let digest_a = pq_kem_key_digest(XWING_SUITE, &pk_a);
    let digest_b = pq_kem_key_digest(XWING_SUITE, &pk_b);

    let root_context = canonical(&(
        "dmsg/device-root/2",
        XWING_SUITE,
        "prod",
        Bytes::new(&[0x01; 12]),
        4u64,
        Bytes::new(&[0x22; 32]),
    ));
    let rand_1: [u8; 64] = std::array::from_fn(|i| 0xa0u8.wrapping_add(i as u8));
    let plain_1 = [0x42u8; 32];
    let env_1 = xwing_seal_with(
        &pk_a,
        &plain_1,
        &root_context,
        &root_context,
        &mut Replay(rand_1.to_vec()),
    )
    .unwrap();

    let rand_2: [u8; 64] = std::array::from_fn(|i| 0x55u8 ^ (i as u8));
    let info_2 = b"dmsg/pqc-phase0/separate-info".to_vec();
    let aad_2 = b"dmsg/pqc-phase0/separate-aad".to_vec();
    let plain_2 = b"hello post-quantum dMsg".to_vec();
    let env_2 = xwing_seal_with(
        &pk_b,
        &plain_2,
        &info_2,
        &aad_2,
        &mut Replay(rand_2.to_vec()),
    )
    .unwrap();

    let rand_3: [u8; 64] = [0x7fu8; 64];
    let info_3 = canonical(&("dmsg/pqc-phase0/empty", 1u8));
    let plain_3: Vec<u8> = Vec::new();
    let env_3 = xwing_seal_with(
        &pk_a,
        &plain_3,
        &info_3,
        &info_3,
        &mut Replay(rand_3.to_vec()),
    )
    .unwrap();

    // Non-canonical ML-KEM-768 public key: coefficient 0x0fff (4095 >= q=3329).
    let mut malformed_pk = pk_a;
    malformed_pk[0] = 0xff;
    malformed_pk[1] = 0xff;
    malformed_pk[2] = 0xff;
    assert!(xwing_validate_public(&malformed_pk).is_err());

    let mut bad_tag_ct = env_1.ciphertext.clone();
    *bad_tag_ct.last_mut().unwrap() ^= 0x01;
    let mut bad_enc = env_1.enc.clone();
    bad_enc[0] ^= 0x80;

    json!({
        "schema": 1,
        "test_only": true,
        "generator": "DMSG_WRITE_CLIENT_VECTORS=1 cargo test -p dmsg_client pqc::tests",
        "description": "Phase 0 X-Wing HPKE (KEM 0x647a, HKDF-SHA256, AES-256-GCM, Base mode) with raw 32-byte X-Wing seeds. Rust and TypeScript must reproduce every byte.",
        "suite": XWING_SUITE,
        "kem_id": XWING_KEM_ID,
        "kdf_id": 1,
        "aead_id": 2,
        "seed_derivation": "raw-xwing-seed",
        "keypairs": [
            {
                "name": "seed-a",
                "seed_hex": hex::encode(seed_a),
                "public_hex": hex::encode(pk_a),
                "public_digest_hex": hex::encode(*digest_a),
            },
            {
                "name": "seed-b",
                "seed_hex": hex::encode(seed_b),
                "public_hex": hex::encode(pk_b),
                "public_digest_hex": hex::encode(*digest_b),
            }
        ],
        "seal": [
            {
                "name": "device-root-v4-vrk",
                "seed_hex": hex::encode(seed_a),
                "public_hex": hex::encode(pk_a),
                "randomness_hex": hex::encode(rand_1),
                "info_hex": hex::encode(&root_context),
                "aad_hex": hex::encode(&root_context),
                "plaintext_hex": hex::encode(plain_1),
                "enc_hex": hex::encode(&env_1.enc),
                "ciphertext_hex": hex::encode(&env_1.ciphertext),
                "envelope_cbor_hex": hex::encode(canonical(&env_1)),
            },
            {
                "name": "separate-info-and-aad",
                "seed_hex": hex::encode(seed_b),
                "public_hex": hex::encode(pk_b),
                "randomness_hex": hex::encode(rand_2),
                "info_hex": hex::encode(&info_2),
                "aad_hex": hex::encode(&aad_2),
                "plaintext_hex": hex::encode(&plain_2),
                "enc_hex": hex::encode(&env_2.enc),
                "ciphertext_hex": hex::encode(&env_2.ciphertext),
                "envelope_cbor_hex": hex::encode(canonical(&env_2)),
            },
            {
                "name": "empty-plaintext",
                "seed_hex": hex::encode(seed_a),
                "public_hex": hex::encode(pk_a),
                "randomness_hex": hex::encode(rand_3),
                "info_hex": hex::encode(&info_3),
                "aad_hex": hex::encode(&info_3),
                "plaintext_hex": "",
                "enc_hex": hex::encode(&env_3.enc),
                "ciphertext_hex": hex::encode(&env_3.ciphertext),
                "envelope_cbor_hex": hex::encode(canonical(&env_3)),
            }
        ],
        "reject_open": [
            {
                "name": "wrong-seed",
                "seed_hex": hex::encode(seed_b),
                "info_hex": hex::encode(&root_context),
                "aad_hex": hex::encode(&root_context),
                "enc_hex": hex::encode(&env_1.enc),
                "ciphertext_hex": hex::encode(&env_1.ciphertext),
            },
            {
                "name": "wrong-info",
                "seed_hex": hex::encode(seed_a),
                "info_hex": hex::encode(b"other-info"),
                "aad_hex": hex::encode(&root_context),
                "enc_hex": hex::encode(&env_1.enc),
                "ciphertext_hex": hex::encode(&env_1.ciphertext),
            },
            {
                "name": "wrong-aad",
                "seed_hex": hex::encode(seed_a),
                "info_hex": hex::encode(&root_context),
                "aad_hex": hex::encode(b"other-aad"),
                "enc_hex": hex::encode(&env_1.enc),
                "ciphertext_hex": hex::encode(&env_1.ciphertext),
            },
            {
                "name": "tampered-tag",
                "seed_hex": hex::encode(seed_a),
                "info_hex": hex::encode(&root_context),
                "aad_hex": hex::encode(&root_context),
                "enc_hex": hex::encode(&env_1.enc),
                "ciphertext_hex": hex::encode(&bad_tag_ct),
            },
            {
                "name": "tampered-enc",
                "seed_hex": hex::encode(seed_a),
                "info_hex": hex::encode(&root_context),
                "aad_hex": hex::encode(&root_context),
                "enc_hex": hex::encode(&bad_enc),
                "ciphertext_hex": hex::encode(&env_1.ciphertext),
            },
            {
                "name": "truncated-enc",
                "seed_hex": hex::encode(seed_a),
                "info_hex": hex::encode(&root_context),
                "aad_hex": hex::encode(&root_context),
                "enc_hex": hex::encode(&env_1.enc[..1119]),
                "ciphertext_hex": hex::encode(&env_1.ciphertext),
            }
        ],
        "reject_public": [
            {
                "name": "short-public-key",
                "public_hex": hex::encode(&pk_a[..1215]),
            },
            {
                "name": "non-canonical-mlkem-coefficients",
                "public_hex": hex::encode(malformed_pk),
            }
        ]
    })
}

fn build_recovery_kit_vectors() -> Json {
    let kit_id: [u8; PQ_RECOVERY_KIT_ID_LEN] =
        std::array::from_fn(|i| 0x10u8.wrapping_add(i as u8));
    let seed: Key = std::array::from_fn(|i| 0xe0u8.wrapping_sub(i as u8));
    let kit = PqRecoveryKit::from_parts(kit_id, seed);
    let card_text = kit.to_card_text();
    let public_key = kit.public_key();
    let public_digest = kit.public_digest();

    // Human-entry variants that must normalize to the same kit.
    let lowercase_spaced = card_text
        .to_ascii_lowercase()
        .replace('-', " ")
        .replacen(' ', "-", 2);
    let body = card_text.strip_prefix(PQ_RECOVERY_KIT_PREFIX).unwrap();
    let ambiguous = format!(
        "  dmsg-pqk1-{} \n",
        body.replace('0', "o")
            .replace('1', "l")
            .replacen('l', "I", 1)
    );

    let recovery_info = canonical(&(
        "dmsg/offline-recovery/1",
        XWING_SUITE,
        "prod",
        Bytes::new(&[0x02; 12]),
        7u64,
        Bytes::new(&kit_id),
    ));
    let rand: [u8; 64] = std::array::from_fn(|i| 0x30u8.wrapping_add(i as u8));
    let vrk = [0x9au8; 32];
    let env = xwing_seal_with(
        &public_key,
        &vrk,
        &recovery_info,
        &recovery_info,
        &mut Replay(rand.to_vec()),
    )
    .unwrap();

    // Build a syntactically well-formed card with version byte 2 to test version rejection.
    let mut v2_raw = [0u8; PQ_RECOVERY_KIT_RAW_LEN];
    v2_raw[0] = 2;
    v2_raw[1..1 + PQ_RECOVERY_KIT_ID_LEN].copy_from_slice(&kit_id);
    v2_raw[1 + PQ_RECOVERY_KIT_ID_LEN..1 + PQ_RECOVERY_KIT_ID_LEN + XWING_SEED_LEN]
        .copy_from_slice(&seed);
    let v2_encoded = encode_crockford_55(&v2_raw);
    let v2_card = format!(
        "{PQ_RECOVERY_KIT_PREFIX}{}",
        std::str::from_utf8(v2_encoded.as_ref()).unwrap()
    );

    // Flip the last character to simulate a transcription error.
    let mut typo_card = card_text.to_string();
    let last = typo_card.pop().unwrap();
    typo_card.push(if last == '0' { '2' } else { '0' });

    // Replace one character with Crockford-forbidden 'U'.
    let mut bad_char_card = card_text.to_string();
    bad_char_card.pop();
    bad_char_card.push('U');

    json!({
        "schema": 1,
        "test_only": true,
        "generator": "DMSG_WRITE_CLIENT_VECTORS=1 cargo test -p dmsg_client pqc::tests",
        "description": "Phase 0 PQ Recovery Kit v1 (DMSG-PQK1-...) Crockford Base32 card format, commitment digest, and X-Wing root recovery envelope.",
        "version": PQ_RECOVERY_KIT_VERSION,
        "prefix": PQ_RECOVERY_KIT_PREFIX,
        "suite": XWING_SUITE,
        "kits": [
            {
                "name": "primary-kit",
                "kit_id_hex": hex::encode(kit_id),
                "seed_hex": hex::encode(seed),
                "card_text": card_text.as_str(),
                "accepted_variants": [
                    lowercase_spaced,
                    ambiguous,
                ],
                "public_hex": hex::encode(public_key),
                "public_digest_hex": hex::encode(*public_digest),
                "recovery_envelope": {
                    "randomness_hex": hex::encode(rand),
                    "info_hex": hex::encode(&recovery_info),
                    "plaintext_hex": hex::encode(vrk),
                    "enc_hex": hex::encode(&env.enc),
                    "ciphertext_hex": hex::encode(&env.ciphertext),
                }
            }
        ],
        "reject_cards": [
            {
                "name": "wrong-prefix",
                "card_text": card_text.replacen("DMSG-PQK1-", "OTHER-PQK1-", 1),
                "error": "INVALID_INPUT",
            },
            {
                "name": "unsupported-prefix-version",
                "card_text": card_text.replacen("DMSG-PQK1-", "DMSG-PQK2-", 1),
                "error": "UNSUPPORTED_PROTOCOL",
            },
            {
                "name": "unsupported-payload-version",
                "card_text": v2_card,
                "error": "UNSUPPORTED_PROTOCOL",
            },
            {
                "name": "forbidden-char-u",
                "card_text": bad_char_card,
                "error": "INVALID_INPUT",
            },
            {
                "name": "truncated-card",
                "card_text": &card_text[..card_text.len() - 1],
                "error": "INVALID_INPUT",
            },
            {
                "name": "checksum-mismatch",
                "card_text": typo_card,
                "error": "INTEGRITY_FAILED",
            }
        ]
    })
}

#[test]
fn xwing_vectors_match_byte_for_byte() {
    let generated = build_xwing_vectors();
    write_or_compare_vector("pqc-xwing-v1.json", &generated);

    let vectors = load("pqc-xwing-v1.json");
    assert_eq!(text(&vectors["suite"]), XWING_SUITE);

    for case in vectors["keypairs"].as_array().unwrap() {
        let seed = key(&case["seed_hex"]);
        let pk = xwing_public(&seed);
        assert_eq!(
            pk.as_slice(),
            bytes(&case["public_hex"]),
            "{}",
            case["name"]
        );
        assert!(xwing_validate_public(&pk).is_ok());
        assert_eq!(
            pq_kem_key_digest(XWING_SUITE, &pk).as_slice(),
            bytes(&case["public_digest_hex"]),
            "{}",
            case["name"]
        );
    }

    for case in vectors["seal"].as_array().unwrap() {
        let seed = key(&case["seed_hex"]);
        let pk = bytes(&case["public_hex"]);
        let rand = bytes(&case["randomness_hex"]);
        let info = bytes(&case["info_hex"]);
        let aad = bytes(&case["aad_hex"]);
        let plaintext = bytes(&case["plaintext_hex"]);

        let envelope = xwing_seal_with(&pk, &plaintext, &info, &aad, &mut Replay(rand)).unwrap();
        assert_eq!(envelope.enc, bytes(&case["enc_hex"]), "{}", case["name"]);
        assert_eq!(
            envelope.ciphertext,
            bytes(&case["ciphertext_hex"]),
            "{}",
            case["name"]
        );
        assert_eq!(
            canonical(&envelope),
            bytes(&case["envelope_cbor_hex"]),
            "{}",
            case["name"]
        );
        assert_eq!(
            *xwing_open_aad(&seed, &envelope, &info, &aad).unwrap(),
            plaintext,
            "{}",
            case["name"]
        );

        let fresh = xwing_seal_aad(&pk, &plaintext, &info, &aad).unwrap();
        assert_ne!(fresh.enc, envelope.enc);
        assert_eq!(
            *xwing_open_aad(&seed, &fresh, &info, &aad).unwrap(),
            plaintext
        );
    }

    for case in vectors["reject_open"].as_array().unwrap() {
        let envelope = XWingEnvelope {
            enc: bytes(&case["enc_hex"]),
            ciphertext: bytes(&case["ciphertext_hex"]),
        };
        let result = xwing_open_aad(
            &key(&case["seed_hex"]),
            &envelope,
            &bytes(&case["info_hex"]),
            &bytes(&case["aad_hex"]),
        );
        assert!(
            matches!(result, Err(Error::IntegrityFailed)),
            "{}: got {result:?}",
            case["name"]
        );
    }

    for case in vectors["reject_public"].as_array().unwrap() {
        let pk = bytes(&case["public_hex"]);
        assert!(
            matches!(xwing_validate_public(&pk), Err(Error::IntegrityFailed)),
            "{}",
            case["name"]
        );
        assert!(
            matches!(
                xwing_seal_info(&pk, b"test", b"info"),
                Err(Error::IntegrityFailed)
            ),
            "{}",
            case["name"]
        );
    }
}

#[test]
fn recovery_kit_vectors_match_byte_for_byte() {
    let generated = build_recovery_kit_vectors();
    write_or_compare_vector("pqc-recovery-kit-v1.json", &generated);

    let vectors = load("pqc-recovery-kit-v1.json");
    for case in vectors["kits"].as_array().unwrap() {
        let kit_id: [u8; PQ_RECOVERY_KIT_ID_LEN] = bytes(&case["kit_id_hex"]).try_into().unwrap();
        let seed = key(&case["seed_hex"]);
        let kit = PqRecoveryKit::from_parts(kit_id, seed);
        let card = kit.to_card_text();
        assert_eq!(card.as_str(), text(&case["card_text"]), "{}", case["name"]);
        assert_eq!(kit.public_key().as_slice(), bytes(&case["public_hex"]));
        assert_eq!(
            kit.public_digest().as_slice(),
            bytes(&case["public_digest_hex"])
        );

        let parsed = PqRecoveryKit::parse_card_text(&card).unwrap();
        assert_eq!(parsed, kit);

        for variant in case["accepted_variants"].as_array().unwrap() {
            let parsed_variant = PqRecoveryKit::parse_card_text(text(variant)).unwrap();
            assert_eq!(parsed_variant, kit);
        }

        let env_case = &case["recovery_envelope"];
        let env = xwing_seal_with(
            &kit.public_key(),
            &bytes(&env_case["plaintext_hex"]),
            &bytes(&env_case["info_hex"]),
            &bytes(&env_case["info_hex"]),
            &mut Replay(bytes(&env_case["randomness_hex"])),
        )
        .unwrap();
        assert_eq!(env.enc, bytes(&env_case["enc_hex"]));
        assert_eq!(env.ciphertext, bytes(&env_case["ciphertext_hex"]));
        assert_eq!(
            *xwing_open_info(&parsed.seed, &env, &bytes(&env_case["info_hex"])).unwrap(),
            bytes(&env_case["plaintext_hex"])
        );
    }

    for case in vectors["reject_cards"].as_array().unwrap() {
        let err = PqRecoveryKit::parse_card_text(text(&case["card_text"])).unwrap_err();
        let expected = text(&case["error"]);
        let actual = match err {
            Error::InvalidInput(_) => "INVALID_INPUT",
            Error::UnsupportedProtocol => "UNSUPPORTED_PROTOCOL",
            Error::IntegrityFailed => "INTEGRITY_FAILED",
            other => panic!("{}: unexpected error {other:?}", case["name"]),
        };
        assert_eq!(actual, expected, "{}", case["name"]);
    }
}

#[test]
fn random_kit_and_debug_redaction() {
    let kit = PqRecoveryKit::generate();
    let card = kit.to_card_text();
    let parsed = PqRecoveryKit::parse_card_text(&card).unwrap();
    assert_eq!(parsed, kit);
    assert_eq!(parsed.public_digest(), kit.public_digest());

    let debug_str = format!("{kit:?}");
    assert!(debug_str.contains("[REDACTED]"));
    assert!(!debug_str.contains(&hex::encode(kit.seed.as_ref())));

    let secret_msg = b"root vrk payload";
    let env = xwing_seal(&kit.public_key(), secret_msg, &("dmsg/test/1", 1u8)).unwrap();
    assert_eq!(
        *xwing_open(&parsed.seed, &env, &("dmsg/test/1", 1u8)).unwrap(),
        secret_msg
    );
}

#[test]
fn generate_and_verify_pq_recovery_kit_card_roundtrip() {
    let generated = generate_pq_recovery_kit_card().unwrap();
    let card_text = generated["card_text"].as_str().unwrap();
    let kit_id = generated["kit_id"].as_str().unwrap();
    let rk_pub = generated["rk_pub"].as_str().unwrap();
    assert_eq!(generated["suite"], XWING_SUITE);
    assert!(card_text.starts_with("DMSG-PQK1-"));
    assert!(
        generated["qr"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );

    // Readback verification accepts exact and case-insensitive card text.
    verify_pq_recovery_kit_readback(card_text, kit_id, rk_pub).unwrap();
    verify_pq_recovery_kit_readback(&card_text.to_ascii_lowercase(), kit_id, rk_pub).unwrap();

    // Another generated card fails readback against the first kit's public commitment.
    let other = generate_pq_recovery_kit_card().unwrap();
    assert_eq!(
        verify_pq_recovery_kit_readback(other["card_text"].as_str().unwrap(), kit_id, rk_pub),
        Err(Error::IntegrityFailed)
    );

    // ContentRecoveryMode parser covers all three states and rejects bad kit params.
    assert_eq!(
        parse_content_recovery_mode("none", None, None).unwrap(),
        dmsg_types::user::ContentRecoveryMode::None
    );
    assert_eq!(
        parse_content_recovery_mode("vetkd_classic", None, None).unwrap(),
        dmsg_types::user::ContentRecoveryMode::VetKdClassic
    );
    let parsed_mode =
        parse_content_recovery_mode("offline_pq_kit", Some(kit_id), Some(rk_pub)).unwrap();
    assert!(matches!(
        parsed_mode,
        dmsg_types::user::ContentRecoveryMode::OfflinePqKit { .. }
    ));
    assert!(parse_content_recovery_mode("offline_pq_kit", None, Some(rk_pub)).is_err());
    assert!(parse_content_recovery_mode("unknown", None, None).is_err());
}

#[test]
#[ignore = "manual Phase 0 latency benchmark: run with --profile mobile -- --ignored --nocapture"]
fn bench_600_recipient_xwing_seal() {
    let recipients: Vec<[u8; XWING_PUBLIC_LEN]> = (0..600u32)
        .map(|i| {
            let mut seed = [0u8; 32];
            seed[..4].copy_from_slice(&i.to_le_bytes());
            xwing_public(&seed)
        })
        .collect();
    let epoch_key = [0x33u8; 32];
    let info = canonical(&("dmsg/channel-epoch/3", 1u64));

    let start = std::time::Instant::now();
    let mut total_bytes = 0usize;
    for pk in &recipients {
        let env = xwing_seal_info(pk, &epoch_key, &info).unwrap();
        total_bytes += env.enc.len() + env.ciphertext.len();
    }
    let seal_elapsed = start.elapsed();

    let dec_start = std::time::Instant::now();
    let sample_seed = [0u8; 32];
    let sample_env = xwing_seal_info(&recipients[0], &epoch_key, &info).unwrap();
    for _ in 0..100 {
        let plain = xwing_open_info(&sample_seed, &sample_env, &info).unwrap();
        assert_eq!(plain.as_slice(), &epoch_key);
    }
    let open_100 = dec_start.elapsed();

    println!(
        "600x X-Wing seal: {:?} ({:.3} ms/recipient), total envelope bytes: {} B; 100x open: {:?} ({:.3} ms/open)",
        seal_elapsed,
        seal_elapsed.as_secs_f64() * 1000.0 / 600.0,
        total_bytes,
        open_100,
        open_100.as_secs_f64() * 1000.0 / 100.0,
    );
}
