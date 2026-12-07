//! First-party login against real Wasm and IC ingress verification.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use candid::{CandidType, Decode, Encode, Principal};
use cbor2::Value;
use dmsg_protocol::{passkey::hardware_der, sha256};
use dmsg_types::{auth::*, *};
use ic_agent::{
    Agent, Identity,
    agent::EnvelopeContent,
    identity::{BasicIdentity, DelegatedIdentity, Delegation, Signature, SignedDelegation},
};
use p256::ecdsa::{SigningKey, signature::Signer};
use pocket_ic::{PocketIc, PocketIcBuilder};
use serde::de::DeserializeOwned;
use serde_bytes::ByteBuf;
use std::{path::PathBuf, time::Duration};

fn wasm() -> Vec<u8> {
    let dir = std::env::var_os("DMSG_WASM_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/wasm32-unknown-unknown/release")
        });
    std::fs::read(dir.join("dmsg_auth.wasm")).expect("build dmsg_auth Wasm first")
}

#[derive(Clone)]
struct Device(SigningKey);

impl Device {
    fn new(n: u8) -> Self {
        Self(SigningKey::from_slice(&[n; 32]).unwrap())
    }

    fn der(&self) -> Vec<u8> {
        hardware_der(self.0.verifying_key().to_sec1_point(false).as_bytes()).unwrap()
    }
}

impl Identity for Device {
    fn sender(&self) -> std::result::Result<Principal, String> {
        Ok(Principal::self_authenticating(self.der()))
    }

    fn public_key(&self) -> Option<Vec<u8>> {
        Some(self.der())
    }

    fn sign(&self, content: &EnvelopeContent) -> std::result::Result<Signature, String> {
        self.sign_arbitrary(&content.to_request_id().signable())
    }

    fn sign_arbitrary(&self, bytes: &[u8]) -> std::result::Result<Signature, String> {
        let sig: p256::ecdsa::Signature = self.0.sign(bytes);
        Ok(Signature {
            public_key: Some(self.der()),
            signature: Some(sig.to_bytes().to_vec()),
            delegations: None,
        })
    }
}

fn response(challenge: &Hash, register: bool) -> PasskeyResponse {
    let key = SigningKey::from_slice(&[42; 32]).unwrap();
    let client = serde_json::to_vec(
        &serde_json::json!({"type": if register {"webauthn.create"} else {"webauthn.get"},
        "challenge": URL_SAFE_NO_PAD.encode(challenge.as_slice()), "origin": PASSKEY_ORIGIN}),
    )
    .unwrap();
    let mut data = [
        sha256(PASSKEY_RP.as_bytes()).as_slice(),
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
        let sig: p256::ecdsa::Signature =
            key.sign(&[data.as_slice(), sha256(&client).as_slice()].concat());
        sig.to_der().as_bytes().to_vec()
    };
    PasskeyResponse {
        credential_id: vec![1, 2, 3].into(),
        client_data_json: client.into(),
        authenticator_data: data.into(),
        signature: signature.into(),
    }
}

fn limits() -> AuthLimits {
    AuthLimits {
        max_identities: 100,
        daily_registrations: 100,
        requests_per_minute: 1000,
        renewals_per_minute: 1000,
        max_challenges: 32,
    }
}

fn check_client_logout_all(initial_wasm: Vec<u8>, expected_pending: u64) {
    use dmsg_client::testing::{self, MemoryStorage, TempDir, TestPresence};
    use std::sync::Arc;

    let mut f = Fixture::with_wasm(initial_wasm);
    f.register(&Device::new(1));
    let mut config = testing::config(false);
    config.auth = Some(f.auth);
    config.root_key = Some(f.ic.root_key().unwrap());
    config.ic_host = f.ic.make_live(None).to_string();
    let dir = TempDir::new();
    let mut client =
        dmsg_client::Client::open(config, &dir.0, Some(Arc::new(MemoryStorage::default())))
            .unwrap();
    client.set_presence_key(Arc::new(TestPresence));
    client
        .set_hardware_anchor(Arc::new(Device::new(2)))
        .unwrap();
    let setup = client
        .passkey_start(AuthAction::LogoutAll, Some(vec![1, 2, 3]))
        .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut session = rt
        .block_on(setup.start(dmsg_protocol::login::IOS_CALLBACK.into()))
        .unwrap();
    assert_eq!(f.stats().challenges, expected_pending);
    let proof = response(&session.request().challenge.challenge, false);
    assert!(rt.block_on(session.complete(proof)).unwrap().is_none());
    assert_eq!(f.stats().sessions, 0);
}

#[test]
fn client_uses_stateless_challenges() {
    check_client_logout_all(wasm(), 0);
}

#[test]
#[ignore = "requires DMSG_V1_AUTH_WASM pointing to a v1-only auth release"]
fn client_falls_back_to_v1_challenges_on_a_released_issuer() {
    let old = std::fs::read(std::env::var_os("DMSG_V1_AUTH_WASM").expect("v1 auth Wasm")).unwrap();
    check_client_logout_all(old, 1);
}

impl dmsg_client::secure::HardwareAnchor for Device {
    fn create(&self) -> Result<(Vec<u8>, Vec<u8>)> {
        Ok((
            vec![1],
            self.0
                .verifying_key()
                .to_sec1_point(false)
                .as_bytes()
                .to_vec(),
        ))
    }

    fn sign(&self, handle: &[u8], message: &Hash) -> Result<[u8; 64]> {
        self.sign_message(handle, message.as_slice())
    }

    fn sign_message(&self, _: &[u8], message: &[u8]) -> Result<[u8; 64]> {
        let signature: p256::ecdsa::Signature = self.0.sign(message);
        Ok(signature.to_bytes().into())
    }
}

#[test]
fn client_recovers_a_pruned_registration_grant_without_another_identity() {
    let mut f = Fixture::new();
    let device = Device::new(1);
    let challenge = f.challenge(&device, AuthAction::Register);
    let proof = response(&challenge.challenge, true);
    f.update::<Result<u64>>(
        device.sender().unwrap(),
        "register",
        Encode!(&RegisterPasskey {
            challenge: challenge.challenge,
            response: proof.clone(),
            admission: None,
        })
        .unwrap(),
    )
    .unwrap();

    // The registration reached the issuer, but its response was lost. Advance
    // past the two-minute witness retention window so it is pruned.
    f.ic.advance_time(Duration::from_secs(121));
    let second = Device::new(2);
    let another = f.challenge(&second, AuthAction::Login);
    f.update::<Result<u64>>(
        second.sender().unwrap(),
        "login",
        Encode!(&AuthenticatePasskey {
            challenge: another.challenge,
            response: response(&another.challenge, false),
        })
        .unwrap(),
    )
    .unwrap();
    assert!(matches!(f.delegation(&device), Err(Error::Unavailable(_))));

    let mut config = dmsg_client::testing::config(false);
    config.auth = Some(f.auth);
    config.root_key = Some(f.ic.root_key().unwrap());
    config.ic_host = f.ic.make_live(None).to_string();
    let mut session = dmsg_client::testing::passkey_session(
        config,
        std::sync::Arc::new(device.clone()),
        PasskeyRequest {
            protocol: dmsg_client::passkey::PROTOCOL.into(),
            state: Hash::new([7; 32]),
            challenge,
            next_url: dmsg_protocol::login::IOS_CALLBACK.into(),
            credential_id: None,
        },
        vec![f.auth],
        Some(&proof),
    )
    .unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let first = session.complete(proof.clone()).await.unwrap().unwrap();
        let repeated = session.complete(proof).await.unwrap().unwrap();
        assert_eq!(first.principal, repeated.principal);
    });
    f.verify(&f.delegation(&device).unwrap());
    assert_eq!(f.stats().identities, 1);
    assert_eq!(f.stats().sessions, 2);
}

struct Fixture {
    ic: PocketIc,
    auth: Principal,
    controller: Principal,
}

impl Fixture {
    fn new() -> Self {
        Self::with_wasm(wasm())
    }

    fn with_wasm(initial_wasm: Vec<u8>) -> Self {
        let ic = PocketIcBuilder::new()
            .with_initial_time((std::time::SystemTime::now() - Duration::from_secs(120)).into())
            .with_nns_subnet()
            .with_application_subnet()
            .build();
        let controller = Principal::from_slice(&[9; 29]);
        let auth = ic.create_canister_with_settings(Some(controller), None);
        ic.add_cycles(auth, 100_000_000_000_000);
        ic.install_canister(
            auth,
            initial_wasm,
            Encode!(&AuthInit {
                governance: controller,
                admission_key: None,
                limits: limits()
            })
            .unwrap(),
            Some(controller),
        );
        let f = Self {
            ic,
            auth,
            controller,
        };
        for _ in 0..10 {
            if f.stats().ready {
                return f;
            }
            f.ic.tick();
        }
        panic!("auth salt not ready")
    }

    fn update<T: CandidType + DeserializeOwned>(
        &self,
        sender: Principal,
        method: &str,
        args: Vec<u8>,
    ) -> T {
        let res = self
            .ic
            .update_call(self.auth, sender, method, args)
            .unwrap();
        Decode!(&res, T).unwrap()
    }

    fn stats(&self) -> AuthStats {
        let res = self
            .ic
            .query_call(
                self.auth,
                Principal::anonymous(),
                "auth_stats",
                Encode!().unwrap(),
            )
            .unwrap();
        Decode!(&res, AuthStats).unwrap()
    }

    fn challenge(&self, device: &Device, action: AuthAction) -> AuthChallenge {
        self.update::<Result<AuthChallenge>>(
            device.sender().unwrap(),
            "prepare_challenge",
            Encode!(&ChallengeRequest {
                public_key: device.der().into(),
                action
            })
            .unwrap(),
        )
        .unwrap()
    }

    fn delegation(&self, device: &Device) -> Result<AuthDelegation> {
        let res = self
            .ic
            .query_call(
                self.auth,
                device.sender().unwrap(),
                "get_delegation",
                Encode!(&ByteBuf::from(device.der())).unwrap(),
            )
            .unwrap();
        Decode!(&res, Result<AuthDelegation>).unwrap()
    }

    fn runtime_stats(&self) -> AuthRuntimeStats {
        let res = self
            .ic
            .query_call(
                self.auth,
                Principal::anonymous(),
                "auth_runtime_stats",
                Encode!().unwrap(),
            )
            .unwrap();
        Decode!(&res, AuthRuntimeStats).unwrap()
    }

    fn register(&self, device: &Device) -> AuthDelegation {
        let c = self.challenge(device, AuthAction::Register);
        self.update::<Result<u64>>(
            device.sender().unwrap(),
            "register",
            Encode!(&RegisterPasskey {
                challenge: c.challenge,
                response: response(&c.challenge, true),
                admission: None
            })
            .unwrap(),
        )
        .unwrap();
        self.delegation(device).unwrap()
    }

    fn verify(&self, delegation: &AuthDelegation) {
        let msg = Delegation {
            pubkey: delegation.public_key.to_vec(),
            expiration: delegation.expiration,
            targets: None,
            permissions: None,
        };
        ic_auth_verifier::verify_canister_sig(
            &msg.signable(),
            &delegation.signature,
            &delegation.user_key,
            &self.ic.root_key().unwrap(),
            u128::from(self.ic.get_time().as_nanos_since_unix_epoch()),
            None,
        )
        .unwrap();
    }
}

fn android_response(challenge: &Hash, certificate: &Hash) -> PasskeyResponse {
    let mut proof = response(challenge, false);
    let mut client: serde_json::Value = serde_json::from_slice(&proof.client_data_json).unwrap();
    client["origin"] = serde_json::json!(dmsg_protocol::passkey::android_origin(certificate));
    proof.client_data_json = serde_json::to_vec(&client).unwrap().into();
    let key = SigningKey::from_slice(&[42; 32]).unwrap();
    let signature: p256::ecdsa::Signature = key.sign(
        &[
            proof.authenticator_data.as_ref(),
            sha256(&proof.client_data_json).as_slice(),
        ]
        .concat(),
    );
    proof.signature = signature.to_der().as_bytes().to_vec().into();
    proof
}

#[test]
#[ignore = "requires DMSG_PRE_ANDROID_AUTH_WASM pointing to a pre-policy Wasm"]
fn pre_android_upgrade_preserves_identity_sessions_and_exact_certificate_policy() {
    let old =
        std::fs::read(std::env::var_os("DMSG_PRE_ANDROID_AUTH_WASM").expect("pre-policy Wasm"))
            .unwrap();
    assert_ne!(
        sha256(&old),
        sha256(&wasm()),
        "upgrade must use different Wasm artifacts"
    );
    let f = Fixture::with_wasm(old);
    let first = Device::new(1);
    let original = f.register(&first);
    f.verify(&original);
    f.ic.upgrade_canister(f.auth, wasm(), Encode!().unwrap(), Some(f.controller))
        .unwrap();
    let signers = || {
        let bytes =
            f.ic.query_call(
                f.auth,
                Principal::anonymous(),
                "android_signers",
                Encode!().unwrap(),
            )
            .unwrap();
        Decode!(&bytes, Vec<Hash>).unwrap()
    };
    assert!(signers().is_empty());
    assert_eq!(f.stats().identities, 1);
    assert_eq!(f.stats().sessions, 1);
    f.update::<Result<u64>>(first.sender().unwrap(), "renew", Encode!().unwrap())
        .unwrap();
    let renewed = f.delegation(&first).unwrap();
    assert_eq!(original.user_key, renewed.user_key);
    f.verify(&renewed);

    let certificate = Hash::new([0x35; 32]);
    let second = Device::new(2);
    let login = |certificate: &Hash| {
        let c = f.challenge(&second, AuthAction::Login);
        f.update::<Result<u64>>(
            second.sender().unwrap(),
            "login",
            Encode!(&AuthenticatePasskey {
                challenge: c.challenge,
                response: android_response(&c.challenge, certificate)
            })
            .unwrap(),
        )
    };
    assert_eq!(login(&certificate), Err(Error::IntegrityFailed));
    assert!(
        f.ic.update_call(
            f.auth,
            second.sender().unwrap(),
            "admin_set_android_signers",
            Encode!(&vec![certificate]).unwrap()
        )
        .is_err()
    );
    f.update::<Result<()>>(
        f.controller,
        "admin_set_android_signers",
        Encode!(&vec![certificate]).unwrap(),
    )
    .unwrap();
    assert_eq!(signers(), vec![certificate]);
    assert_eq!(login(&Hash::new([0x36; 32])), Err(Error::IntegrityFailed));
    login(&certificate).unwrap();
    let second_grant = f.delegation(&second).unwrap();
    assert_eq!(original.user_key, second_grant.user_key);
    f.verify(&second_grant);
    assert_eq!(f.stats().identities, 1);
    assert_eq!(f.stats().sessions, 2);
    f.ic.upgrade_canister(f.auth, wasm(), Encode!().unwrap(), Some(f.controller))
        .unwrap();
    assert_eq!(signers(), vec![certificate]);
    f.update::<Result<()>>(
        f.controller,
        "admin_set_android_signers",
        Encode!(&Vec::<Hash>::new()).unwrap(),
    )
    .unwrap();
    assert_eq!(login(&certificate), Err(Error::IntegrityFailed));
    // Certificate removal closes new assertions; existing grants use their separate revocation path.
    f.update::<Result<u64>>(second.sender().unwrap(), "renew", Encode!().unwrap())
        .unwrap();
    assert_eq!(f.delegation(&second).unwrap().user_key, original.user_key);
}

#[test]
fn upgrade_renewal_replay_and_session_budget() {
    let f = Fixture::new();
    let first = Device::new(1);
    let original = f.register(&first);
    f.verify(&original);
    let stable = f.stats().stable_pages;
    // Pending challenges and signature witnesses disappear, stable grants do not.
    let pending = f.challenge(&Device::new(2), AuthAction::Login);
    f.ic.tick();
    f.ic.upgrade_canister(f.auth, wasm(), Encode!().unwrap(), Some(f.controller))
        .unwrap();
    assert_eq!(f.stats().stable_pages, stable);
    assert_eq!(f.stats().sessions, 1);
    assert_eq!(f.stats().challenges, 0);
    assert!(f.delegation(&first).is_err());
    // Upgrade drops transient witnesses and cooldown state, not the stable grant.
    // An ingress renewal re-issues immediately without rewriting SESSIONS.
    let reissued = f
        .update::<Result<u64>>(first.sender().unwrap(), "renew", Encode!().unwrap())
        .unwrap();
    assert!(reissued >= original.expiration);
    let restored = f.delegation(&first).unwrap();
    f.verify(&restored);
    assert_eq!(restored.user_key, original.user_key);
    assert_eq!(restored.public_key, original.public_key);
    assert_eq!(restored.expiration, reissued);
    assert!(
        f.ic.update_call(f.auth, first.sender().unwrap(), "renew", Encode!().unwrap())
            .is_err(),
        "the re-issued witness must not bypass the renewal interval again"
    );
    f.ic.advance_time(Duration::from_secs(180 * 24 * 3600));
    f.ic.tick();
    let before = f.ic.cycle_balance(f.auth);
    f.update::<Result<u64>>(first.sender().unwrap(), "renew", Encode!().unwrap())
        .unwrap();
    let renew_cycles = before - f.ic.cycle_balance(f.auth);
    let renewed = f.delegation(&first).unwrap();
    f.verify(&renewed);
    assert_eq!(original.user_key, renewed.user_key);
    assert!(renewed.expiration > original.expiration);
    assert!(
        f.ic.update_call(
            f.auth,
            Device::new(2).sender().unwrap(),
            "login",
            Encode!(&AuthenticatePasskey {
                challenge: pending.challenge,
                response: response(&pending.challenge, false)
            })
            .unwrap()
        )
        .is_err()
    );
    for n in 2..=16 {
        let device = Device::new(n);
        let c = f.challenge(&device, AuthAction::Login);
        f.update::<Result<u64>>(
            device.sender().unwrap(),
            "login",
            Encode!(&AuthenticatePasskey {
                challenge: c.challenge,
                response: response(&c.challenge, false)
            })
            .unwrap(),
        )
        .unwrap();
    }
    let outsider = Device::new(17);
    let c = f.challenge(&outsider, AuthAction::Login);
    assert_eq!(
        f.update::<Result<u64>>(
            outsider.sender().unwrap(),
            "login",
            Encode!(&AuthenticatePasskey {
                challenge: c.challenge,
                response: response(&c.challenge, false)
            })
            .unwrap()
        ),
        Err(Error::SessionLimitExceeded)
    );
    let mut throttled = limits();
    throttled.requests_per_minute = 1;
    f.update::<Result<()>>(
        f.controller,
        "admin_set_limits",
        Encode!(&throttled).unwrap(),
    )
    .unwrap();
    f.ic.advance_time(Duration::from_secs(60));
    f.ic.tick();
    let c = f.challenge(&outsider, AuthAction::Login);
    assert!(
        f.ic.update_call(
            f.auth,
            outsider.sender().unwrap(),
            "login",
            Encode!(&AuthenticatePasskey {
                challenge: c.challenge,
                response: response(&c.challenge, false)
            })
            .unwrap()
        )
        .is_err(),
        "over-quota login ingress must be rejected before consensus"
    );
    assert_eq!(f.stats().sessions, 16);
    f.update::<Result<()>>(
        f.controller,
        "admin_set_limits",
        Encode!(&limits()).unwrap(),
    )
    .unwrap();
    let c = f.challenge(&outsider, AuthAction::LogoutAll);
    let proof = AuthenticatePasskey {
        challenge: c.challenge,
        response: response(&c.challenge, false),
    };
    f.update::<Result<()>>(
        outsider.sender().unwrap(),
        "logout_all",
        Encode!(&proof).unwrap(),
    )
    .unwrap();
    assert_eq!(f.stats().sessions, 0);
    assert!(
        f.ic.update_call(
            f.auth,
            outsider.sender().unwrap(),
            "logout_all",
            Encode!(&proof).unwrap()
        )
        .is_err()
    );
    f.ic.upgrade_canister(f.auth, wasm(), Encode!().unwrap(), Some(f.controller))
        .unwrap();
    assert_eq!(f.delegation(&first), Err(Error::AuthRequired));
    assert!(
        f.ic.update_call(f.auth, first.sender().unwrap(), "renew", Encode!().unwrap())
            .is_err()
    );
    println!(
        "auth PocketIC: renewal update cycles={renew_cycles}, stable_pages_after_1_identity_16_sessions={}, canister_wasm_bytes={}",
        f.stats().stable_pages,
        wasm().len()
    );
}

#[test]
fn invalid_requests_and_preparations_cannot_spend_completion_capacity() {
    let f = Fixture::new();
    let first = Device::new(1);
    f.register(&first);
    let mut budget = limits();
    budget.requests_per_minute = 4;
    f.update::<Result<()>>(f.controller, "admin_set_limits", Encode!(&budget).unwrap())
        .unwrap();
    let minute = MINUTE * NANOS_PER_MILLISECOND;
    let now = f.ic.get_time().as_nanos_since_unix_epoch();
    f.ic.advance_time(Duration::from_nanos(minute - now % minute));
    f.ic.tick();
    let end = f.challenge(&first, AuthAction::LogoutAll);
    let second = Device::new(2);
    let c = f.challenge(&second, AuthAction::Login);
    let outsider = Device::new(3);
    let proof = AuthenticatePasskey {
        challenge: c.challenge,
        response: response(&c.challenge, false),
    };
    let balance_before = f.ic.cycle_balance(f.auth);
    for _ in 0..8 {
        assert!(
            f.ic.update_call(
                f.auth,
                outsider.sender().unwrap(),
                "login",
                Encode!(&proof).unwrap(),
            )
            .is_err(),
            "login without a pending challenge must be rejected in inspect_message"
        );
        assert!(
            f.ic.update_call(
                f.auth,
                outsider.sender().unwrap(),
                "logout",
                vec![0u8; 1024],
            )
            .is_err(),
            "oversized or idle logout must be rejected in inspect_message"
        );
        assert!(
            f.ic.update_call(
                f.auth,
                outsider.sender().unwrap(),
                "prepare_challenge",
                Encode!(&ChallengeRequest {
                    public_key: outsider.der().into(),
                    action: AuthAction::Login,
                })
                .unwrap(),
            )
            .is_err(),
            "over-budget prepare_challenge must be rejected in inspect_message"
        );
    }
    assert_eq!(
        f.ic.cycle_balance(f.auth),
        balance_before,
        "rejected ingress must not burn canister cycles"
    );
    f.update::<Result<u64>>(second.sender().unwrap(), "login", Encode!(&proof).unwrap())
        .unwrap();
    f.verify(&f.delegation(&second).unwrap());
    f.update::<Result<()>>(
        first.sender().unwrap(),
        "logout_all",
        Encode!(&AuthenticatePasskey {
            challenge: end.challenge,
            response: response(&end.challenge, false),
        })
        .unwrap(),
    )
    .unwrap();
    assert_eq!(f.stats().sessions, 0);
}

#[test]
fn p256_ingress_and_targeted_child_delegation_are_accepted_by_ic() {
    let mut f = Fixture::new();
    let device = Device::new(1);
    let root = f.register(&device);
    let identity = Principal::self_authenticating(&root.user_key);
    // A second canister authorizes only the login principal, proving the entire
    // canister -> hardware -> memory chain is checked by IC ingress validation.
    let business = f.ic.create_canister_with_settings(Some(f.controller), None);
    f.ic.add_cycles(business, 10_000_000_000_000);
    f.ic.install_canister(
        business,
        wasm(),
        Encode!(&AuthInit {
            governance: identity,
            admission_key: None,
            limits: limits()
        })
        .unwrap(),
        Some(f.controller),
    );
    f.ic.advance_time(Duration::from_secs(61));
    let url = f.ic.make_live(None).to_string();
    let root_key = f.ic.root_key().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let hardware = Agent::builder()
            .with_url(&url)
            .with_identity(device.clone())
            .build()
            .unwrap();
        hardware.set_root_key(root_key.clone());
        let res = hardware
            .update(&f.auth, "renew")
            .with_arg(Encode!().unwrap())
            .call_and_wait()
            .await
            .unwrap();
        Decode!(&res, Result<u64>).unwrap().unwrap();
        let ephemeral = BasicIdentity::from_raw_key(&[77; 32]);
        let parent = Delegation {
            pubkey: device.der(),
            expiration: root.expiration,
            targets: None,
            permissions: None,
        };
        let child = Delegation {
            pubkey: ephemeral.public_key().unwrap(),
            expiration: root.expiration,
            targets: Some(vec![business]),
            permissions: None,
        };
        let signature = device
            .sign_arbitrary(&child.signable())
            .unwrap()
            .signature
            .unwrap();
        let delegated = DelegatedIdentity::new_unchecked(
            root.user_key.to_vec(),
            Box::new(ephemeral),
            vec![
                SignedDelegation {
                    delegation: parent,
                    signature: root.signature.to_vec(),
                },
                SignedDelegation {
                    delegation: child,
                    signature,
                },
            ],
        );
        let agent = Agent::builder()
            .with_url(&url)
            .with_identity(delegated)
            .build()
            .unwrap();
        agent.set_root_key(root_key);
        assert_eq!(agent.get_principal().unwrap(), identity);
        let res = agent
            .update(&business, "admin_set_limits")
            .with_arg(Encode!(&limits()).unwrap())
            .call_and_wait()
            .await
            .unwrap();
        Decode!(&res, Result<()>).unwrap().unwrap();
        assert!(
            agent
                .update(&f.auth, "logout")
                .with_arg(Encode!().unwrap())
                .call_and_wait()
                .await
                .is_err(),
            "child targets must be enforced"
        );
    });
}

#[test]
fn stateless_v2_auth_configurable_ttl_caller_bound_delegation_and_cleanup_timer() {
    let f = Fixture::new();
    let d1 = Device::new(11);
    let d2 = Device::new(12);
    let nonce1 = Hash::new([1; 32]);
    let nonce2 = Hash::new([2; 32]);
    let nonce3 = Hash::new([3; 32]);

    // Default TTL stays 12h for upgraded/released client compatibility.
    let ttl_bytes =
        f.ic.query_call(
            f.auth,
            Principal::anonymous(),
            "delegation_ttl_ms",
            Encode!().unwrap(),
        )
        .unwrap();
    assert_eq!(Decode!(&ttl_bytes, u64).unwrap(), AUTH_TTL_MS);

    // Governance validators render lowercase hex fingerprints and unchanged notes.
    let signer_hash = Hash::new([0xab; 32]);
    let val_bytes =
        f.ic.query_call(
            f.auth,
            Principal::anonymous(),
            "validate_admin_set_android_signers",
            Encode!(&vec![signer_hash]).unwrap(),
        )
        .unwrap();
    let val = Decode!(&val_bytes, std::result::Result<String, String>)
        .unwrap()
        .unwrap();
    assert!(val.contains(&"ab".repeat(32)), "expected hex output: {val}");

    // Raise delegation TTL to 30 days via governance.
    f.update::<Result<()>>(
        f.controller,
        "admin_set_delegation_ttl",
        Encode!(&MAX_AUTH_TTL_MS).unwrap(),
    )
    .unwrap();
    let val_ttl_bytes =
        f.ic.query_call(
            f.auth,
            Principal::anonymous(),
            "validate_admin_set_delegation_ttl",
            Encode!(&MAX_AUTH_TTL_MS).unwrap(),
        )
        .unwrap();
    let val_ttl = Decode!(&val_ttl_bytes, std::result::Result<String, String>)
        .unwrap()
        .unwrap();
    assert!(val_ttl.contains("Matches current TTL"), "{val_ttl}");

    // Stateless query challenge costs 0 cycles and completes via register_v2.
    let balance = f.ic.cycle_balance(f.auth);
    let c1_bytes =
        f.ic.query_call(
            f.auth,
            d1.sender().unwrap(),
            "issue_challenge",
            Encode!(&StatelessChallengeRequest {
                public_key: d1.der().into(),
                action: AuthAction::Register,
                client_nonce: nonce1,
            })
            .unwrap(),
        )
        .unwrap();
    assert_eq!(f.ic.cycle_balance(f.auth), balance);
    let c1 = Decode!(&c1_bytes, Result<AuthChallenge>).unwrap().unwrap();
    let reg_v2 = RegisterPasskeyV2 {
        public_key: d1.der().into(),
        client_nonce: nonce1,
        expires_at: c1.expires_at,
        challenge: c1.challenge,
        response: response(&c1.challenge, true),
        admission: None,
    };
    let exp = f
        .update::<Result<u64>>(
            d1.sender().unwrap(),
            "register_v2",
            Encode!(&reg_v2).unwrap(),
        )
        .unwrap();
    let now_ns = f.ic.get_time().as_nanos_since_unix_epoch();
    assert!(exp > now_ns + (MAX_AUTH_TTL_MS - MINUTE) * NANOS_PER_MILLISECOND);

    // get_delegation rejects anonymous and mismatched callers.
    let anon =
        f.ic.query_call(
            f.auth,
            Principal::anonymous(),
            "get_delegation",
            Encode!(&ByteBuf::from(d1.der())).unwrap(),
        )
        .unwrap();
    assert_eq!(
        Decode!(&anon, Result<AuthDelegation>).unwrap(),
        Err(Error::AuthRequired)
    );
    let foreign =
        f.ic.query_call(
            f.auth,
            d2.sender().unwrap(),
            "get_delegation",
            Encode!(&ByteBuf::from(d1.der())).unwrap(),
        )
        .unwrap();
    assert_eq!(
        Decode!(&foreign, Result<AuthDelegation>).unwrap(),
        Err(Error::Forbidden)
    );
    let grant1 = f.delegation(&d1).unwrap();
    f.verify(&grant1);
    assert_eq!(f.runtime_stats().signatures, 1);
    assert_eq!(f.runtime_stats().used_challenges, 1);
    f.ic.advance_time(Duration::from_secs(61));
    f.ic.tick();
    f.update::<Result<u64>>(d1.sender().unwrap(), "renew", Encode!().unwrap())
        .unwrap();
    assert_eq!(
        f.runtime_stats().signatures,
        1,
        "renewal replaces the previous witness"
    );
    f.verify(&f.delegation(&d1).unwrap());

    // login_v2 on d2 rejects invalid signature in inspect_message (0 cycles).
    let c2_bytes =
        f.ic.query_call(
            f.auth,
            d2.sender().unwrap(),
            "issue_challenge",
            Encode!(&StatelessChallengeRequest {
                public_key: d2.der().into(),
                action: AuthAction::Login,
                client_nonce: nonce2,
            })
            .unwrap(),
        )
        .unwrap();
    let c2 = Decode!(&c2_bytes, Result<AuthChallenge>).unwrap().unwrap();
    let mut bad_login = AuthenticatePasskeyV2 {
        public_key: d2.der().into(),
        client_nonce: nonce2,
        expires_at: c2.expires_at,
        challenge: c2.challenge,
        response: response(&c2.challenge, false),
    };
    bad_login.response.signature[5] ^= 1;
    let bal = f.ic.cycle_balance(f.auth);
    assert!(
        f.ic.update_call(
            f.auth,
            d2.sender().unwrap(),
            "login_v2",
            Encode!(&bad_login).unwrap(),
        )
        .is_err()
    );
    assert_eq!(f.ic.cycle_balance(f.auth), bal);

    let good_login = AuthenticatePasskeyV2 {
        public_key: d2.der().into(),
        client_nonce: nonce2,
        expires_at: c2.expires_at,
        challenge: c2.challenge,
        response: response(&c2.challenge, false),
    };
    f.update::<Result<u64>>(
        d2.sender().unwrap(),
        "login_v2",
        Encode!(&good_login).unwrap(),
    )
    .unwrap();
    f.verify(&f.delegation(&d2).unwrap());

    // Upgrade preserves USED_CHALLENGES, so replaying login_v2 is still rejected.
    f.ic.upgrade_canister(f.auth, wasm(), Encode!().unwrap(), Some(f.controller))
        .unwrap();
    assert!(
        f.ic.update_call(
            f.auth,
            d2.sender().unwrap(),
            "login_v2",
            Encode!(&good_login).unwrap(),
        )
        .is_err()
    );
    assert_eq!(f.runtime_stats().delegation_ttl_ms, MAX_AUTH_TTL_MS);

    // Renew d1, advance past the 2-minute witness TTL, and confirm the idle timer sweeps it.
    f.update::<Result<u64>>(d1.sender().unwrap(), "renew", Encode!().unwrap())
        .unwrap();
    assert_eq!(f.runtime_stats().signatures, 1);
    f.ic.advance_time(Duration::from_secs(125));
    f.ic.tick();
    assert_eq!(f.runtime_stats().signatures, 0);
    assert_eq!(f.runtime_stats().live_grants, 0);
    let paused = AuthLimits {
        renewals_per_minute: 0,
        ..limits()
    };
    f.update::<Result<()>>(f.controller, "admin_set_limits", Encode!(&paused).unwrap())
        .unwrap();
    assert!(
        f.ic.update_call(f.auth, d1.sender().unwrap(), "renew", Encode!().unwrap())
            .is_err()
    );
    assert_eq!(f.delegation(&d1), Err(Error::QuotaExceeded));

    // logout_all_v2 clears every session immediately.
    let c3_bytes =
        f.ic.query_call(
            f.auth,
            d1.sender().unwrap(),
            "issue_challenge",
            Encode!(&StatelessChallengeRequest {
                public_key: d1.der().into(),
                action: AuthAction::LogoutAll,
                client_nonce: nonce3,
            })
            .unwrap(),
        )
        .unwrap();
    let c3 = Decode!(&c3_bytes, Result<AuthChallenge>).unwrap().unwrap();
    f.update::<Result<()>>(
        d1.sender().unwrap(),
        "logout_all_v2",
        Encode!(&AuthenticatePasskeyV2 {
            public_key: d1.der().into(),
            client_nonce: nonce3,
            expires_at: c3.expires_at,
            challenge: c3.challenge,
            response: response(&c3.challenge, false),
        })
        .unwrap(),
    )
    .unwrap();
    assert_eq!(f.stats().sessions, 0);
}
