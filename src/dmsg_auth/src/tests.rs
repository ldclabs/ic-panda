use super::*;
use crate::sig_map::{
    SIGNATURE_TTL_MS, SIGNATURE_TTL_NS, SignatureMap, canister_sig_public_key_der,
    delegation_message_hash, hash_seed,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use candid::Encode;
use cbor2::Value;
use ed25519_dalek::{Signer as EdSigner, SigningKey as EdSigningKey};
use ic_canister_sig_creation::{
    CanisterSigPublicKey, DELEGATION_SIG_DOMAIN, delegation_signature_msg,
    signature_map::CanisterSigInputs,
};
use p256::ecdsa::{Signature, SigningKey};

fn setup() {
    save_android_signers(vec![]);
    IDENTITIES.with_borrow_mut(|m| m.clear_new());
    SESSIONS.with_borrow_mut(|m| m.clear_new());
    REGISTRATIONS.with_borrow_mut(|m| m.clear_new());
    clear_used_challenges_for_test();
    TRANSIENT.with_borrow_mut(|t| *t = Transient::default());
    save_config(Config {
        schema: 1,
        governance: Principal::from_slice(&[1]),
        salt: Some(Hash::new([8; 32])),
        nonce: 0,
        admission_key: None,
        limits: AuthLimits {
            max_identities: 100,
            daily_registrations: 100,
            requests_per_minute: 1000,
            renewals_per_minute: 1000,
            max_challenges: 32,
        }
        .into(),
        day: 0,
        registered: 0,
        delegation_ttl_ms: None,
    });
}

fn cache_grant(grant: &IssuedGrant, now: u64) -> LiveGrant {
    let seed = with_config(|cfg| seed(cfg, &grant.identity)).unwrap();
    let live = LiveGrant {
        renewed_at: grant.renewed_at,
        expiration: grant.expiration,
        seed_hash: hash_seed(&seed),
        msg_hash: delegation_message_hash(&grant.public, grant.expiration),
        sig_expires_at_ms: now.saturating_add(SIGNATURE_TTL_MS),
    };
    record_grant(grant.caller, live, now);
    live
}

fn device(n: u8) -> (Principal, Vec<u8>) {
    let key = SigningKey::from_slice(&[n; 32]).unwrap();
    let public = hardware_der(key.verifying_key().to_sec1_point(false).as_bytes()).unwrap();
    (Principal::self_authenticating(&public), public)
}

fn challenge(n: u8, action: AuthAction, now: u64) -> AuthChallenge {
    let (caller, public) = device(n);
    prepare(
        caller,
        Principal::from_slice(&[9]),
        ChallengeRequest {
            public_key: public.into(),
            action,
        },
        now,
    )
    .unwrap()
}

fn stateless(
    n: u8,
    action: AuthAction,
    nonce_byte: u8,
    now: u64,
) -> (AuthChallenge, Hash, Vec<u8>) {
    let (caller, public) = device(n);
    let client_nonce = Hash::new([nonce_byte; 32]);
    let c = issue_challenge(
        caller,
        Principal::from_slice(&[9]),
        StatelessChallengeRequest {
            public_key: public.clone().into(),
            action,
            client_nonce,
        },
        now,
    )
    .unwrap();
    (c, client_nonce, public)
}

fn response(challenge: &Hash, register: bool) -> PasskeyResponse {
    let key = SigningKey::from_slice(&[42; 32]).unwrap();
    let client_data = serde_json::to_vec(
        &serde_json::json!({"type": if register {"webauthn.create"} else {"webauthn.get"},
        "challenge": URL_SAFE_NO_PAD.encode(challenge.as_slice()), "origin": PASSKEY_ORIGIN}),
    )
    .unwrap();
    let mut data = [
        dmsg_protocol::sha256(PASSKEY_RP.as_bytes()).as_slice(),
        &[if register { 0x45 } else { 5 }],
        &[0; 4],
    ]
    .concat();
    let signature = if register {
        let public = key.verifying_key().to_sec1_point(false);
        let int = |n: i64| Value::Integer(n.into());
        let cose = Value::Map(vec![
            (int(1), int(2)),
            (int(3), int(-7)),
            (int(-1), int(1)),
            (int(-2), Value::Bytes(public.as_bytes()[1..33].to_vec())),
            (int(-3), Value::Bytes(public.as_bytes()[33..].to_vec())),
        ]);
        data.extend([0; 16]);
        data.extend([0, 3, 1, 2, 3]);
        data.extend(cbor2::to_vec(&cose).unwrap());
        data = cbor2::to_vec(&Value::Map(vec![
            (Value::Text("fmt".into()), Value::Text("none".into())),
            (Value::Text("authData".into()), Value::Bytes(data)),
            (Value::Text("attStmt".into()), Value::Map(vec![])),
        ]))
        .unwrap();
        vec![]
    } else {
        let signature: Signature = key.sign(
            &[
                data.as_slice(),
                dmsg_protocol::sha256(&client_data).as_slice(),
            ]
            .concat(),
        );
        signature.to_der().as_bytes().to_vec()
    };
    PasskeyResponse {
        credential_id: vec![1, 2, 3].into(),
        client_data_json: client_data.into(),
        authenticator_data: data.into(),
        signature: signature.into(),
    }
}

fn enroll() -> IssuedGrant {
    let c = challenge(1, AuthAction::Register, 1000);
    let grant = register(
        device(1).0,
        Principal::from_slice(&[9]),
        RegisterPasskey {
            challenge: c.challenge,
            response: response(&c.challenge, true),
            admission: None,
        },
        1001,
    )
    .unwrap();
    cache_grant(&grant, 1001);
    grant
}

#[test]
fn redelivering_the_same_registration_never_creates_another_identity_or_session() {
    setup();
    let c = challenge(1, AuthAction::Register, 1000);
    let input = RegisterPasskey {
        challenge: c.challenge,
        response: response(&c.challenge, true),
        admission: None,
    };
    let caller = device(1).0;
    let canister = Principal::from_slice(&[9]);
    let grant = register(caller, canister, input.clone(), 1001).unwrap();
    cache_grant(&grant, 1001);
    assert!(register(caller, canister, input.clone(), 1002).is_err());
    assert_eq!(IDENTITIES.with_borrow(|m| m.len()), 1);
    assert_eq!(SESSIONS.with_borrow(|m| m.len()), 1);
    assert_eq!(config().registered, 1);
    assert!(logout(caller).unwrap().is_some());
    assert!(register(caller, canister, input, 1003).is_err());
    assert_eq!(
        SESSIONS.with_borrow(|m| m.len()),
        0,
        "a replay cannot undo logout"
    );
}

#[test]
fn logout_and_logout_all_cannot_be_undone_by_replaying_authentication() {
    setup();
    let first = enroll();
    let stable_seed = seed(&config(), &first.identity).unwrap();
    let c = challenge(2, AuthAction::Login, 2000);
    let proof = AuthenticatePasskey {
        challenge: c.challenge,
        response: response(&c.challenge, false),
    };
    let second = login(device(2).0, proof.clone(), 2001).unwrap();
    cache_grant(&second, 2001);
    logout(device(2).0).unwrap();
    assert!(matches!(
        login(device(2).0, proof, 2002),
        Err(Error::AuthRequired)
    ));
    let stale = challenge(20, AuthAction::Login, 2500);
    let c = challenge(3, AuthAction::LogoutAll, 3000);
    let proof = AuthenticatePasskey {
        challenge: c.challenge,
        response: response(&c.challenge, false),
    };
    let removed = logout_all(device(3).0, proof.clone(), 3001).unwrap();
    assert_eq!(removed.len(), 1);
    assert!(matches!(
        renew(device(1).0, DAY, |_| true),
        Err(Error::AuthRequired)
    ));
    assert!(matches!(
        logout_all(device(3).0, proof, 3002),
        Err(Error::AuthRequired)
    ));
    assert!(matches!(
        login(
            device(20).0,
            AuthenticatePasskey {
                challenge: stale.challenge,
                response: response(&stale.challenge, false)
            },
            3003
        ),
        Err(Error::AuthRequired)
    ));
    assert_eq!(seed(&config(), &first.identity).unwrap(), stable_seed);
    let c = challenge(1, AuthAction::Login, DAY);
    let session = login(
        device(1).0,
        AuthenticatePasskey {
            challenge: c.challenge,
            response: response(&c.challenge, false),
        },
        DAY + 1,
    )
    .unwrap();
    assert_eq!(session.identity, first.identity);
    assert!(renew(device(1).0, 180 * DAY, |_| true).is_ok());
}

#[test]
fn operation_key_expiry_and_session_limits_are_enforced() {
    setup();
    enroll();
    let c = challenge(2, AuthAction::Login, 2000);
    let proof = AuthenticatePasskey {
        challenge: c.challenge,
        response: response(&c.challenge, false),
    };
    assert!(logout_all(device(2).0, proof.clone(), 2001).is_err());
    assert!(login(device(3).0, proof.clone(), 2001).is_err());
    assert!(matches!(
        login(device(2).0, proof, c.expires_at),
        Err(Error::Expired)
    ));
    for n in 2..=16 {
        let c = challenge(n, AuthAction::Login, 3000);
        login(
            device(n).0,
            AuthenticatePasskey {
                challenge: c.challenge,
                response: response(&c.challenge, false),
            },
            3001,
        )
        .unwrap();
    }
    let c = challenge(17, AuthAction::Login, 4000);
    assert!(matches!(
        login(
            device(17).0,
            AuthenticatePasskey {
                challenge: c.challenge,
                response: response(&c.challenge, false)
            },
            4001
        ),
        Err(Error::SessionLimitExceeded)
    ));
    assert!(session(device(1).0).is_some());
    assert_eq!(SESSIONS.with_borrow(|m| m.len()), 16);
}

#[test]
fn stable_records_survive_transient_reset_and_renew_is_stable_read_only() {
    setup();
    let first = enroll();
    let stable_before = cbor2::to_vec(&session(device(1).0).unwrap()).unwrap();
    let cfg = config();
    let bytes = cbor2::to_vec(&cfg).unwrap();
    let restored: Config = cbor2::from_slice(&bytes).unwrap();
    assert_eq!(
        seed(&cfg, &first.identity),
        seed(&restored, &first.identity)
    );
    // Within 1 minute while witness is present, renew is refused.
    assert!(matches!(
        renew(device(1).0, 1002, |_| true),
        Err(Error::QuotaExceeded)
    ));
    // After 1 minute, renew issues a fresh expiration without mutating SESSIONS.
    let renewed = renew(device(1).0, MINUTE + 1001, |_| true).unwrap();
    cache_grant(&renewed, MINUTE + 1001);
    assert_eq!(
        renewed.expiration,
        (MINUTE + 1001 + AUTH_TTL_MS) * NANOS_PER_MILLISECOND
    );
    assert_eq!(
        cbor2::to_vec(&session(device(1).0).unwrap()).unwrap(),
        stable_before,
        "renew must not rewrite the stable session record"
    );
    // Transient reset (simulated upgrade) allows one immediate renewal without writing SESSIONS.
    TRANSIENT.with_borrow_mut(|t| *t = Transient::default());
    assert_eq!(session(device(1).0).unwrap().identity, first.identity);
    let post_upgrade = renew(device(1).0, MINUTE + 1002, |_| true).unwrap();
    cache_grant(&post_upgrade, MINUTE + 1002);
    assert_eq!(
        post_upgrade.expiration,
        (MINUTE + 1002 + AUTH_TTL_MS) * NANOS_PER_MILLISECOND
    );
    assert!(matches!(
        renew(device(1).0, MINUTE + 1003, |_| true),
        Err(Error::QuotaExceeded)
    ));
    // Configurable delegation TTL up to 30 days.
    let mut cfg = config();
    cfg.delegation_ttl_ms = Some(MAX_AUTH_TTL_MS);
    save_config(cfg);
    let long_lived = renew(device(1).0, 3 * MINUTE, |_| true).unwrap();
    assert_eq!(
        long_lived.expiration,
        (3 * MINUTE + MAX_AUTH_TTL_MS) * NANOS_PER_MILLISECOND
    );
    assert_eq!(
        cbor2::to_vec(&session(device(1).0).unwrap()).unwrap(),
        stable_before
    );
    // Tight interactive budget: 1 request allows prepare now and refuses completion this minute.
    let mut cfg = config();
    let mut limits: AuthLimits = cfg.limits.into();
    limits.requests_per_minute = 1;
    cfg.limits = limits.into();
    save_config(cfg);
    let c = challenge(3, AuthAction::Login, 4 * MINUTE);
    assert!(matches!(
        login(
            device(3).0,
            AuthenticatePasskey {
                challenge: c.challenge,
                response: response(&c.challenge, false)
            },
            4 * MINUTE + 1
        ),
        Err(Error::QuotaExceeded)
    ));
    assert!(session(device(3).0).is_none());
    assert_eq!(SESSIONS.with_borrow(|m| m.len()), 1);
    let (caller, public) = device(4);
    assert!(matches!(
        prepare(
            caller,
            Principal::from_slice(&[9]),
            ChallengeRequest {
                public_key: public.into(),
                action: AuthAction::Login
            },
            4 * MINUTE
        ),
        Err(Error::QuotaExceeded)
    ));
}

#[test]
fn logout_does_not_allow_reusing_a_registration_caller() {
    setup();
    enroll();
    logout(device(1).0).unwrap();
    let c = challenge(1, AuthAction::Register, 2000);
    let mut response = response(&c.challenge, true);
    response.credential_id[0] = 4;
    let Value::Map(mut fields) = cbor2::from_slice(&response.authenticator_data).unwrap() else {
        panic!()
    };
    let (_, Value::Bytes(data)) = fields
        .iter_mut()
        .find(|(k, _)| *k == Value::Text("authData".into()))
        .unwrap()
    else {
        panic!()
    };
    data[55] = 4;
    response.authenticator_data = cbor2::to_vec(&Value::Map(fields)).unwrap().into();
    verify_registration(&response, &c.challenge).unwrap();
    assert_eq!(
        register(
            device(1).0,
            Principal::from_slice(&[9]),
            RegisterPasskey {
                challenge: c.challenge,
                response,
                admission: None,
            },
            2001
        )
        .err(),
        Some(Error::IdempotencyConflict)
    );
    assert_eq!(IDENTITIES.with_borrow(|m| m.len()), 1);
}

#[test]
fn invalid_challenges_and_preparation_floods_leave_room_for_completions() {
    setup();
    enroll();
    let mut cfg = config();
    let mut limits: AuthLimits = cfg.limits.into();
    limits.requests_per_minute = 4;
    cfg.limits = limits.into();
    save_config(cfg);
    let now = 2 * MINUTE;
    let end = challenge(1, AuthAction::LogoutAll, now);
    let c = challenge(2, AuthAction::Login, now);
    let proof = AuthenticatePasskey {
        challenge: c.challenge,
        response: response(&c.challenge, false),
    };
    let (outsider, public) = device(3);
    let mut wrong = proof.clone();
    wrong.challenge[0] ^= 1;
    for _ in 0..10 {
        assert_eq!(
            login(outsider, proof.clone(), now + 1).err(),
            Some(Error::AuthRequired)
        );
        assert_eq!(
            login(device(2).0, wrong.clone(), now + 1).err(),
            Some(Error::IntegrityFailed)
        );
        assert_eq!(
            logout_all(device(2).0, proof.clone(), now + 1),
            Err(Error::IntegrityFailed)
        );
        assert_eq!(
            prepare(
                outsider,
                Principal::from_slice(&[9]),
                ChallengeRequest {
                    public_key: public.clone().into(),
                    action: AuthAction::Login,
                },
                now + 1,
            ),
            Err(Error::QuotaExceeded)
        );
    }
    assert_eq!(TRANSIENT.with_borrow(|t| t.requests), 2);
    login(device(2).0, proof, now + 2).unwrap();
    logout_all(
        device(1).0,
        AuthenticatePasskey {
            challenge: end.challenge,
            response: response(&end.challenge, false),
        },
        now + 3,
    )
    .unwrap();
    assert_eq!(TRANSIENT.with_borrow(|t| t.requests), 4);
    assert_eq!(SESSIONS.with_borrow(|m| m.len()), 0);

    let c = challenge(3, AuthAction::Login, now + MINUTE);
    let used = TRANSIENT.with_borrow(|t| (t.minute, t.requests));
    assert_eq!(
        login(
            outsider,
            AuthenticatePasskey {
                challenge: c.challenge,
                response: response(&c.challenge, false),
            },
            c.expires_at,
        )
        .err(),
        Some(Error::Expired)
    );
    assert_eq!(TRANSIENT.with_borrow(|t| (t.minute, t.requests)), used);
}

#[test]
fn caller_budget_survives_challenge_replacement_and_logout() {
    setup();
    enroll();
    let now = 2 * MINUTE;
    let (caller, public) = device(2);
    let c = challenge(2, AuthAction::Login, now);
    let mut bad = AuthenticatePasskey {
        challenge: c.challenge,
        response: response(&c.challenge, false),
    };
    bad.response.signature[5] ^= 1;
    for _ in 1..REQUESTS_PER_CALLER {
        assert_eq!(
            login(caller, bad.clone(), now + 1).err(),
            Some(Error::IntegrityFailed)
        );
    }
    assert_eq!(
        login(caller, bad, now + 1).err(),
        Some(Error::QuotaExceeded)
    );
    logout(caller).unwrap();
    assert_eq!(
        prepare(
            caller,
            Principal::from_slice(&[9]),
            ChallengeRequest {
                public_key: public.into(),
                action: AuthAction::Login,
            },
            now + 2,
        ),
        Err(Error::QuotaExceeded)
    );
    assert_eq!(
        TRANSIENT.with_borrow(|t| t.requests),
        u32::from(REQUESTS_PER_CALLER)
    );

    let end = challenge(3, AuthAction::LogoutAll, now + 3);
    logout_all(
        device(3).0,
        AuthenticatePasskey {
            challenge: end.challenge,
            response: response(&end.challenge, false),
        },
        now + 4,
    )
    .unwrap();

    for _ in 0..REQUESTS_PER_CALLER {
        challenge(2, AuthAction::Login, now + MINUTE);
    }
    assert_eq!(
        TRANSIENT.with_borrow(|t| t.requests),
        u32::from(REQUESTS_PER_CALLER)
    );
    let (caller, public) = device(2);
    assert_eq!(
        prepare(
            caller,
            Principal::from_slice(&[9]),
            ChallengeRequest {
                public_key: public.into(),
                action: AuthAction::Login,
            },
            now + MINUTE,
        ),
        Err(Error::QuotaExceeded)
    );
}

#[test]
fn caller_tracking_clears_on_rollover_and_still_admits_prior_v1_completion() {
    setup();
    let c = challenge(1, AuthAction::Register, 1000);
    // Minute rollover clears `callers` in O(1) without pinning prior `pending` slots.
    challenge(2, AuthAction::Login, MINUTE);
    assert_eq!(TRANSIENT.with_borrow(|t| t.callers.len()), 1);
    let (v2_c, v2_nonce, v2_pub) = stateless(4, AuthAction::Login, 4, MINUTE + 1);
    // Fill `callers` to MAX_RATE_CALLERS; new preparations are refused, while the
    // already-prepared v1 challenge from the previous minute can still complete.
    TRANSIENT.with_borrow_mut(|t| {
        for n in 0..MAX_RATE_CALLERS - 1 {
            t.callers
                .insert(Principal::from_slice(&(n as u64).to_be_bytes()), 1);
        }
        assert_eq!(t.callers.len(), MAX_RATE_CALLERS);
    });
    let (caller, public) = device(3);
    assert_eq!(
        prepare(
            caller,
            Principal::from_slice(&[9]),
            ChallengeRequest {
                public_key: public.into(),
                action: AuthAction::Login,
            },
            MINUTE + 1,
        ),
        Err(Error::QuotaExceeded)
    );
    // Stateless v2 challenge queries and completions both obey MAX_RATE_CALLERS.
    assert_eq!(
        issue_challenge(
            device(4).0,
            Principal::from_slice(&[9]),
            StatelessChallengeRequest {
                public_key: v2_pub.clone().into(),
                action: AuthAction::Login,
                client_nonce: Hash::new([5; 32]),
            },
            MINUTE + 1,
        ),
        Err(Error::QuotaExceeded)
    );
    assert_eq!(
        login_v2(
            device(4).0,
            Principal::from_slice(&[9]),
            AuthenticatePasskeyV2 {
                public_key: v2_pub.into(),
                client_nonce: v2_nonce,
                expires_at: v2_c.expires_at,
                challenge: v2_c.challenge,
                response: response(&v2_c.challenge, false),
            },
            MINUTE + 1,
        )
        .err(),
        Some(Error::QuotaExceeded)
    );
    // Previously prepared v1 challenge completes even when `callers` is full.
    let reg = register(
        device(1).0,
        Principal::from_slice(&[9]),
        RegisterPasskey {
            challenge: c.challenge,
            response: response(&c.challenge, true),
            admission: None,
        },
        MINUTE + 2,
    )
    .unwrap();
    cache_grant(&reg, MINUTE + 2);
    // Renew rollover is independent and must not clear interactive `callers`.
    renew(device(1).0, 2 * MINUTE + 3, |_| true).unwrap();
    assert_eq!(
        TRANSIENT.with_borrow(|t| t.callers.len()),
        MAX_RATE_CALLERS + 1
    );
    // Next interactive request in the new minute clears `callers` cleanly.
    challenge(3, AuthAction::Login, 2 * MINUTE + 4);
    assert_eq!(TRANSIENT.with_borrow(|t| t.callers.len()), 1);
}

#[test]
fn signature_restoration_preserves_the_grant_and_uses_the_renewal_budget() {
    setup();
    let first = enroll();
    let c = challenge(2, AuthAction::Login, 2000);
    let second = login(
        device(2).0,
        AuthenticatePasskey {
            challenge: c.challenge,
            response: response(&c.challenge, false),
        },
        2001,
    )
    .unwrap();
    cache_grant(&second, 2001);
    let mut cfg = config();
    let mut limits: AuthLimits = cfg.limits.into();
    limits.renewals_per_minute = 1;
    cfg.limits = limits.into();
    save_config(cfg);
    assert_eq!(
        renew(device(1).0, 3000, |_| true).err(),
        Some(Error::QuotaExceeded)
    );
    assert_eq!(TRANSIENT.with_borrow(|t| t.renewals), 0);
    let restored = renew(device(1).0, 3000, |_| false).unwrap();
    assert_eq!(restored, first);
    assert_eq!(
        renew(device(2).0, 3001, |_| false).err(),
        Some(Error::QuotaExceeded)
    );
    let renewed = renew(device(1).0, MINUTE + 1001, |_| {
        panic!("a normal renewal past cooldown does not need a witness lookup")
    })
    .unwrap();
    assert_eq!(renewed.renewed_at, MINUTE + 1001);
    assert!(renewed.expiration > first.expiration);
    logout(device(1).0).unwrap();
    assert_eq!(
        renew(device(1).0, MINUTE + 1002, |_| {
            panic!("a logged-out device cannot restore a signature")
        })
        .err(),
        Some(Error::AuthRequired)
    );
}

#[test]
fn seed_and_sig_map_match_reference_encodings_and_refresh_safely() {
    let salt = Hash::new([0x11; 32]);
    let id = Hash::new([0x22; 32]);
    assert_eq!(
        seed_from_salt(&salt, &id),
        digest("dmsg/auth-seed/v1", &(salt, id))
    );

    let canister = Principal::from_text("mpld4-maaaa-aaaas-qhepa-cai").unwrap();
    let (_, pubkey) = device(7);
    let expiration = 1_799_000_000_123_000_000u64;
    let ref_msg = delegation_signature_msg(&pubkey, expiration, None);
    let ref_inputs = CanisterSigInputs {
        domain: DELEGATION_SIG_DOMAIN,
        seed: salt.as_slice(),
        message: &ref_msg,
    };
    assert_eq!(
        delegation_message_hash(&pubkey, expiration),
        ref_inputs.message_hash()
    );
    assert_eq!(
        canister_sig_public_key_der(canister, &salt),
        CanisterSigPublicKey::new(canister, salt.to_vec()).to_der()
    );

    let mut map = SignatureMap::default();
    let s_hash = hash_seed(&salt);
    let m_hash = delegation_message_hash(&pubkey, expiration);
    let t0 = 1_000_000_000u64;
    map.add_signature(s_hash, m_hash, t0);
    assert_eq!(map.len(), 1);
    assert!(map.contains(&s_hash, &m_hash, t0));
    // Re-adding the same signature later extends expiration without double-counting.
    let t1 = t0 + 30_000_000_000;
    map.add_signature(s_hash, m_hash, t1);
    assert_eq!(map.len(), 1);
    assert!(map.contains(&s_hash, &m_hash, t1 + SIGNATURE_TTL_NS - 1));
    assert!(!map.contains(&s_hash, &m_hash, t1 + SIGNATURE_TTL_NS));
    assert!(
        map.cbor_signature(&s_hash, &m_hash, b"certificate", t1 + SIGNATURE_TTL_NS - 1)
            .is_some()
    );
    assert!(
        map.cbor_signature(&s_hash, &m_hash, b"certificate", t1 + SIGNATURE_TTL_NS)
            .is_none()
    );
    // Pruning right after the first deadline must NOT remove the refreshed leaf.
    assert_eq!(map.prune_expired(t0 + SIGNATURE_TTL_NS, 8), 0);
    assert!(map.contains(&s_hash, &m_hash, t0 + SIGNATURE_TTL_NS));
    assert_eq!(map.len(), 1);
    // Pruning at the refreshed deadline removes it cleanly.
    assert_eq!(map.prune_expired(t1 + SIGNATURE_TTL_NS, 8), 1);
    assert!(!map.contains(&s_hash, &m_hash, t1 + SIGNATURE_TTL_NS - 1));
    assert_eq!(map.len(), 0);
}

#[test]
fn prepare_keeps_nonce_in_heap_until_logout_all_or_persist() {
    setup();
    enroll();
    assert_eq!(config().nonce, 0, "prepare must not write Config to stable");
    assert_eq!(current_nonce(), 1);
    let end = challenge(2, AuthAction::LogoutAll, 2000);
    assert_eq!(config().nonce, 0);
    assert_eq!(current_nonce(), 2);
    logout_all(
        device(2).0,
        AuthenticatePasskey {
            challenge: end.challenge,
            response: response(&end.challenge, false),
        },
        2001,
    )
    .unwrap();
    assert_eq!(
        config().nonce,
        2,
        "logout_all flushes nonce high-water mark"
    );
    challenge(3, AuthAction::Login, 3000);
    assert_eq!(config().nonce, 2);
    persist_nonce();
    assert_eq!(config().nonce, 3);
}

#[test]
fn replay_cleanup_resumes_in_batches_without_a_gap_in_protection() {
    setup();
    for n in 1..=5 {
        record_used_challenge(Hash::new([n; 32]), 100, 0);
    }
    TRANSIENT.with_borrow_mut(|t| *t = Transient::default());
    start_used_challenge_restore();
    restore_used_challenges(2);
    assert_eq!(TRANSIENT.with_borrow(|t| t.used_expirations.len()), 2);
    assert!(has_used_challenge(&Hash::new([5; 32])));
    assert_eq!(prune_used_challenges(100, 2), 2);
    // A completion inserted behind the scan cursor already has its own cleanup entry.
    record_used_challenge(Hash::new([0; 32]), 200, 100);
    restore_used_challenges(2);
    restore_used_challenges(2);
    assert!(TRANSIENT.with_borrow(|t| t.used_scan_from.is_none()));
    assert_eq!(prune_used_challenges(100, 8), 3);
    assert_eq!(used_challenges_len(), 1);
    assert_eq!(prune_used_challenges(200, 8), 1);
}

#[test]
fn registration_query_checks_capacity_before_creating_a_credential() {
    setup();
    enroll();
    let (caller, public) = device(2);
    let issue = |action, now| {
        issue_challenge(
            caller,
            Principal::from_slice(&[9]),
            StatelessChallengeRequest {
                public_key: public.clone().into(),
                action,
                client_nonce: Hash::new([1; 32]),
            },
            now,
        )
    };
    let mut cfg = config();
    let mut limits = AuthLimits::from(cfg.limits.clone());
    limits.daily_registrations = 1;
    cfg.limits = limits.clone().into();
    save_config(cfg.clone());
    assert_eq!(issue(AuthAction::Register, 2000), Err(Error::QuotaExceeded));
    assert!(issue(AuthAction::Login, 2000).is_ok());
    assert!(issue(AuthAction::LogoutAll, 2000).is_ok());
    assert!(issue(AuthAction::Register, DAY).is_ok());
    assert_eq!(runtime_stats(DAY, 0).minute_requests, 0);
    limits.requests_per_minute = 0;
    cfg.limits = limits.clone().into();
    save_config(cfg.clone());
    assert_eq!(issue(AuthAction::Register, DAY), Err(Error::QuotaExceeded));
    assert_eq!(issue(AuthAction::Login, DAY), Err(Error::QuotaExceeded));
    assert_eq!(issue(AuthAction::LogoutAll, DAY), Err(Error::QuotaExceeded));
    // Per-caller saturation rejects all v2 challenge queries without charging the bucket.
    limits.requests_per_minute = 20;
    cfg.limits = limits.into();
    save_config(cfg);
    for step in 0..8 {
        let _ = challenge(2, AuthAction::Login, DAY + step);
    }
    assert_eq!(runtime_stats(DAY + 8, 0).minute_requests, 8);
    assert_eq!(issue(AuthAction::Login, DAY + 8), Err(Error::QuotaExceeded));
    assert_eq!(
        issue(AuthAction::LogoutAll, DAY + 8),
        Err(Error::QuotaExceeded)
    );
    assert_eq!(runtime_stats(DAY + 8, 0).minute_requests, 8);
}

#[test]
fn caller_rate_map_uses_secret_per_minute_hash_key() {
    setup();
    let _ = challenge(1, AuthAction::Login, 1_000);
    let key_m0 = TRANSIENT.with_borrow(|t| t.callers.hasher().0);
    assert_ne!(key_m0, [0; 16], "initial minute must be keyed from salt");
    let _ = challenge(1, AuthAction::Login, MINUTE + 1_000);
    let key_m1 = TRANSIENT.with_borrow(|t| t.callers.hasher().0);
    assert_ne!(key_m1, [0; 16]);
    assert_ne!(key_m0, key_m1, "minute rollover must rotate the hash key");
}

#[test]
fn stateless_v2_prevents_replay_across_upgrade_and_invalidates_cross_version() {
    setup();
    let canister = Principal::from_slice(&[9]);
    let issuer = EdSigningKey::from_bytes(&[99; 32]);
    let mut cfg = config();
    cfg.admission_key = Some(Hash::new(issuer.verifying_key().to_bytes()));
    save_config(cfg);

    let (caller1, _) = device(1);
    let (c1, n1, pk1) = stateless(1, AuthAction::Register, 10, 10_000);
    // Missing admission ticket fails BEFORE WebAuthn decoding even on garbage response.
    let bad_reg = RegisterPasskeyV2 {
        public_key: pk1.clone().into(),
        client_nonce: n1,
        expires_at: c1.expires_at,
        challenge: c1.challenge,
        response: PasskeyResponse {
            credential_id: vec![1, 2, 3].into(),
            client_data_json: b"not-json".to_vec().into(),
            authenticator_data: b"not-cbor".to_vec().into(),
            signature: vec![].into(),
        },
        admission: None,
    };
    assert_eq!(
        register_v2(caller1, canister, bad_reg, 10_001).err(),
        Some(Error::Forbidden)
    );
    let expires_at = 10_000 + 5 * MINUTE;
    let sig = issuer.sign(account_admission_message(canister, caller1, expires_at).as_slice());
    let ticket = AdmissionTicket {
        expires_at,
        signature: sig.to_bytes().into(),
    };
    let good_reg = RegisterPasskeyV2 {
        public_key: pk1.into(),
        client_nonce: n1,
        expires_at: c1.expires_at,
        challenge: c1.challenge,
        response: response(&c1.challenge, true),
        admission: Some(ticket),
    };
    // inspect_register_v2 accepts valid ticket and rejects missing ticket.
    assert!(inspect_register_v2(
        caller1,
        canister,
        10_002,
        &Encode!(&good_reg).unwrap()
    ));
    let mut no_ticket = good_reg.clone();
    no_ticket.admission = None;
    assert!(!inspect_register_v2(
        caller1,
        canister,
        10_002,
        &Encode!(&no_ticket).unwrap()
    ));
    let reg = register_v2(caller1, canister, good_reg.clone(), 10_002).unwrap();
    cache_grant(&reg, 10_002);

    // Prepare a v1 login and a v2 login before logout_all_v2.
    let stale_v1 = challenge(2, AuthAction::Login, 10_100);
    let (stale_v2, stale_n2, stale_pk2) = stateless(3, AuthAction::Login, 11, 10_100);
    let (end_c, end_n, end_pk) = stateless(4, AuthAction::LogoutAll, 12, 10_200);
    let end_proof = AuthenticatePasskeyV2 {
        public_key: end_pk.into(),
        client_nonce: end_n,
        expires_at: end_c.expires_at,
        challenge: end_c.challenge,
        response: response(&end_c.challenge, false),
    };
    assert!(inspect_auth_v2(
        device(4).0,
        canister,
        AuthAction::LogoutAll,
        10_201,
        &Encode!(&end_proof).unwrap()
    ));
    let mut bad_sig = end_proof.clone();
    bad_sig.response.signature[5] ^= 1;
    assert!(!inspect_auth_v2(
        device(4).0,
        canister,
        AuthAction::LogoutAll,
        10_201,
        &Encode!(&bad_sig).unwrap()
    ));
    let removed = logout_all_v2(device(4).0, canister, end_proof.clone(), 10_201).unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(
        login(
            device(2).0,
            AuthenticatePasskey {
                challenge: stale_v1.challenge,
                response: response(&stale_v1.challenge, false),
            },
            10_202,
        )
        .unwrap_err(),
        Error::AuthRequired
    );

    // Simulate upgrade wiping TRANSIENT: completed v2 proof MUST remain rejected.
    TRANSIENT.with_borrow_mut(|t| *t = Transient::default());
    start_used_challenge_restore();
    assert_eq!(
        logout_all_v2(device(4).0, canister, end_proof, 10_202).err(),
        Some(Error::AuthRequired)
    );
    // The v2 cutoff still applies while the cleanup index is being rebuilt.
    assert_eq!(
        login_v2(
            device(3).0,
            canister,
            AuthenticatePasskeyV2 {
                public_key: stale_pk2.into(),
                client_nonce: stale_n2,
                expires_at: stale_v2.expires_at,
                challenge: stale_v2.challenge,
                response: response(&stale_v2.challenge, false),
            },
            10_202,
        )
        .err(),
        Some(Error::AuthRequired)
    );
    restore_used_challenges(32);

    // A fresh v2 challenge issued strictly after logout_at_ms succeeds; v1 logout_all retires another v2 challenge.
    let (fresh_v2, fresh_n, fresh_pk) = stateless(5, AuthAction::Login, 13, 10_202);
    login_v2(
        device(5).0,
        canister,
        AuthenticatePasskeyV2 {
            public_key: fresh_pk.into(),
            client_nonce: fresh_n,
            expires_at: fresh_v2.expires_at,
            challenge: fresh_v2.challenge,
            response: response(&fresh_v2.challenge, false),
        },
        10_203,
    )
    .unwrap();
    let (stale_after_v1, sn, spk) = stateless(6, AuthAction::Login, 14, 10_300);
    let end_v1 = challenge(7, AuthAction::LogoutAll, 10_300);
    logout_all(
        device(7).0,
        AuthenticatePasskey {
            challenge: end_v1.challenge,
            response: response(&end_v1.challenge, false),
        },
        10_301,
    )
    .unwrap();
    assert_eq!(
        login_v2(
            device(6).0,
            canister,
            AuthenticatePasskeyV2 {
                public_key: spk.into(),
                client_nonce: sn,
                expires_at: stale_after_v1.expires_at,
                challenge: stale_after_v1.challenge,
                response: response(&stale_after_v1.challenge, false),
            },
            10_302,
        )
        .err(),
        Some(Error::AuthRequired)
    );
    // Expired used challenges are pruned cleanly.
    assert!(prune_used_challenges(10_300 + CHALLENGE_TTL_MS, 32) >= 3);
    assert_eq!(used_challenges_len(), 0);
}

#[test]
fn a_v3_signature_serves_only_the_device_key_it_was_made_for() {
    setup();
    let enrolled = enroll();
    let canister = Principal::from_slice(&[9]);
    let nonce = Hash::new([21; 32]);
    let issue = |n: u8| {
        let (caller, public) = device(n);
        let input = StatelessChallengeRequest {
            public_key: public.into(),
            action: AuthAction::Login,
            client_nonce: nonce,
        };
        issue_challenge_v3(caller, canister, input, 10_000).unwrap()
    };
    // What the person at device `n` signs when a replica answers `issued`.
    let signed = |n: u8, issued: &AuthChallenge| {
        let public = device(n).1;
        dmsg_protocol::passkey::passkey_challenge(
            canister,
            &public,
            AuthAction::Login,
            &nonce,
            issued.expires_at,
            &issued.challenge,
        )
    };
    let proof = |n: u8, issued: &AuthChallenge, over: Hash| AuthenticatePasskeyV2 {
        public_key: device(n).1.into(),
        client_nonce: nonce,
        expires_at: issued.expires_at,
        challenge: issued.challenge,
        response: response(&over, false),
    };
    let complete = |n: u8, proof: AuthenticatePasskeyV2| {
        let caller = device(n).0;
        let admitted = inspect_auth_v2(
            caller,
            canister,
            AuthAction::Login,
            10_001,
            &Encode!(&proof).unwrap(),
        );
        (admitted, login_v2(caller, canister, proof, 10_001))
    };

    // Device 30 has its own challenge handed to the person at device 2. The
    // signature it gets back opens a session for neither key.
    let attacker = issue(30);
    let stolen = signed(2, &attacker);
    for (n, proof) in [
        (30, proof(30, &attacker, stolen)),
        (2, proof(2, &attacker, stolen)),
        // Nor does the issuer's value on its own.
        (30, proof(30, &attacker, attacker.challenge)),
    ] {
        let (admitted, result) = complete(n, proof);
        assert!(!admitted && result.is_err());
        assert!(session(device(n).0).is_none());
    }

    let own = issue(2);
    let good = proof(2, &own, signed(2, &own));
    let (admitted, result) = complete(2, good.clone());
    assert!(admitted);
    assert_eq!(result.unwrap().identity, enrolled.identity);
    assert_eq!(complete(2, good).1.err(), Some(Error::AuthRequired));

    // A released client's challenge is still signed as it is, and only so.
    let (old, old_nonce, public) = stateless(3, AuthAction::Login, 21, 10_000);
    assert_eq!(old_nonce, nonce);
    assert!(complete(3, proof(3, &old, signed(3, &old))).1.is_err());
    assert_eq!(public, device(3).1);
    let (admitted, result) = complete(3, proof(3, &old, old.challenge));
    assert!(admitted && result.is_ok());
}

#[test]
fn made_up_credentials_leave_half_the_login_budget_to_known_ones() {
    setup();
    enroll();
    let mut cfg = config();
    let mut limits: AuthLimits = cfg.limits.into();
    limits.requests_per_minute = 6;
    cfg.limits = limits.into();
    save_config(cfg);
    let canister = Principal::from_slice(&[9]);
    let now = 2 * MINUTE;
    let attempt = |n: u8, credential: &[u8]| {
        let (c, client_nonce, public) = stateless(n, AuthAction::Login, n, now);
        let mut response = response(&c.challenge, false);
        response.credential_id = credential.to_vec().into();
        let proof = AuthenticatePasskeyV2 {
            public_key: public.into(),
            client_nonce,
            expires_at: c.expires_at,
            challenge: c.challenge,
            response,
        };
        let admitted = inspect_auth_v2(
            device(n).0,
            canister,
            AuthAction::Login,
            now + 1,
            &Encode!(&proof).unwrap(),
        );
        (admitted, login_v2(device(n).0, canister, proof, now + 1))
    };
    for n in 40..43 {
        let (admitted, result) = attempt(n, &[9, 9, n]);
        assert!(admitted);
        assert_eq!(result.err(), Some(Error::NotFound));
    }
    let (admitted, result) = attempt(43, &[9, 9, 43]);
    assert!(!admitted);
    assert_eq!(result.err(), Some(Error::QuotaExceeded));
    // Everyone with a Passkey still gets in.
    for n in 2..5 {
        let (admitted, result) = attempt(n, &[1, 2, 3]);
        assert!(admitted && result.is_ok());
    }
    assert_eq!(TRANSIENT.with_borrow(|t| (t.unproven, t.requests)), (3, 6));
}

#[test]
fn legacy_cbor_and_limits_and_canister_caller_rejection() {
    setup();
    let int = |n: i64| Value::Integer(n.into());
    // Decode legacy Config without key 9 (delegation_ttl_ms).
    let legacy_limits = Value::Map(vec![
        (int(1), int(100)),
        (int(2), int(10)),
        (int(3), int(20)),
        (int(4), int(30)),
        (int(5), int(40)),
    ]);
    let legacy_cfg = cbor2::to_vec(&Value::Map(vec![
        (int(1), int(1)),
        (int(2), Value::Bytes(vec![1])),
        (int(3), Value::Bytes(vec![8; 32])),
        (int(4), int(7)),
        (int(5), Value::Null),
        (int(6), legacy_limits),
        (int(7), int(1)),
        (int(8), int(2)),
    ]))
    .unwrap();
    let decoded_cfg: Config = cbor2::from_slice(&legacy_cfg).unwrap();
    assert_eq!(decoded_cfg.delegation_ttl_ms, None);
    assert_eq!(delegation_ttl_ms(&decoded_cfg), AUTH_TTL_MS);

    // Decode legacy Identity without key 4 (logout_at_ms).
    let legacy_id = cbor2::to_vec(&Value::Map(vec![
        (int(1), Value::Bytes(vec![4; 65])),
        (int(2), Value::Array(vec![])),
        (int(3), int(5)),
    ]))
    .unwrap();
    let decoded_id: Identity = cbor2::from_slice(&legacy_id).unwrap();
    assert_eq!(decoded_id.logout_at_ms, 0);

    // Emergency zero pause is allowed; excessive upper bounds are rejected.
    let paused = AuthLimits {
        max_identities: 1,
        daily_registrations: 0,
        requests_per_minute: 0,
        renewals_per_minute: 0,
        max_challenges: 0,
    };
    validate_limits(&paused).unwrap();
    let mut bad = paused.clone();
    bad.renewals_per_minute = MAX_RENEWALS_PER_MINUTE_LIMIT + 1;
    assert!(validate_limits(&bad).is_err());
    validate_delegation_ttl(MIN_AUTH_TTL_MS).unwrap();
    validate_delegation_ttl(MAX_AUTH_TTL_MS).unwrap();
    assert!(validate_delegation_ttl(MIN_AUTH_TTL_MS - 1).is_err());
    assert!(validate_delegation_ttl(MAX_AUTH_TTL_MS + 1).is_err());

    // Canister principal (opaque, not self-authenticating) is rejected everywhere.
    let canister_caller = Principal::from_text("mpld4-maaaa-aaaas-qhepa-cai").unwrap();
    assert_eq!(logout(canister_caller), Err(Error::Forbidden));
    assert_eq!(
        renew(canister_caller, 1000, |_| true),
        Err(Error::Forbidden)
    );
    assert!(!inspect_logout(canister_caller));
    assert!(!inspect_logout(device(99).0));
}
