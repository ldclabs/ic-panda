//! Directory-only Wasm regressions; no payment, COSE or user fixture is needed.
use candid::{CandidType, Principal, utils::ArgumentEncoder};
use dmsg_protocol::{agent, sha256};
use dmsg_types::{agent::*, *};
use ed25519_dalek::SigningKey;
use ic_http_certification::{HttpRequest, HttpResponse};
use pocket_ic::{PocketIc, PocketIcBuilder};
use serde::de::DeserializeOwned;
use std::path::PathBuf;

const NOW: u64 = 1_790_000_000_000;

fn governance() -> Principal {
    Principal::self_authenticating([9; 32])
}

fn visitor() -> Principal {
    Principal::self_authenticating([8; 32])
}

fn wasm() -> Vec<u8> {
    let directory = std::env::var_os("DMSG_WASM_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/wasm32-unknown-unknown/release")
        });
    std::fs::read(directory.join("dmsg_directory.wasm")).expect("build dmsg_directory Wasm first")
}

fn state(count: u32) -> PrincipalState {
    PrincipalState {
        metadata: b"{}".to_vec().into(),
        principal_type: PrincipalType::Person,
        version: 1,
        updated_at: NOW + u64::from(count) * 2,
        controllers: (1..=count)
            .map(|g| HostedController {
                generation: g,
                public_key: Hash::new(
                    SigningKey::from_bytes(&[g as u8; 32])
                        .verifying_key()
                        .to_bytes(),
                ),
                name: None,
                valid_from: NOW + u64::from(g) * 2 - 1,
                delegation: DelegationAuthority::Restricted {
                    scopes: (0..8).map(|i| format!("{i}{}", "s".repeat(63))).collect(),
                    audiences: (0..4)
                        .map(|i| format!("https://{i}{}", "a".repeat(247)))
                        .collect(),
                },
                retired_at: (g < count).then_some(NOW + u64::from(g) * 2),
                invalid_from: None,
            })
            .collect(),
    }
}

struct Fixture {
    ic: PocketIc,
    directory: Principal,
    homes: [Principal; 2],
    config: DirectoryInit,
}

impl Fixture {
    fn new() -> Self {
        let ic = PocketIcBuilder::new()
            .with_nns_subnet()
            .with_application_subnet()
            .build();
        let homes = [ic.create_canister(), ic.create_canister()];
        let directory = ic.create_canister();
        ic.add_cycles(directory, 100_000_000_000_000);
        let config = DirectoryInit {
            environment: Environment::Local,
            issuer_namespace: "https://dmsg.test/u/".into(),
            user_homes: vec![homes[0]],
            principal_origin: "https://id.dmsg.test".into(),
            controller_source: "https://dmsg.test".into(),
            delegation_service: "https://api.dmsg.test".into(),
            profile_url_prefix: "https://dmsg.test/".into(),
            custom_domains: vec!["id.dmsg.test".into()],
            governance: governance(),
        };
        ic.install_canister(
            directory,
            wasm(),
            candid::encode_args((&config,)).unwrap(),
            None,
        );
        Self {
            ic,
            directory,
            homes,
            config,
        }
    }

    fn id(&self, home: usize, index: u32) -> AccountId {
        let mut id = [0; 12];
        id[4..9].copy_from_slice(
            &agent::account_allocator_digest(
                &self.config.environment,
                &self.config.issuer_namespace,
                self.homes[home],
            )[..5],
        );
        id[9..].copy_from_slice(&index.to_be_bytes()[1..]);
        AccountId(id)
    }

    fn query<A: ArgumentEncoder, R: CandidType + DeserializeOwned>(
        &self,
        method: &str,
        args: A,
    ) -> R {
        candid::decode_one(
            &self
                .ic
                .query_call(
                    self.directory,
                    Principal::anonymous(),
                    method,
                    candid::encode_args(args).unwrap(),
                )
                .unwrap(),
        )
        .unwrap()
    }

    fn update<A: ArgumentEncoder, R: CandidType + DeserializeOwned>(
        &self,
        caller: Principal,
        method: &str,
        args: A,
    ) -> R {
        candid::decode_one(
            &self
                .ic
                .update_call(
                    self.directory,
                    caller,
                    method,
                    candid::encode_args(args).unwrap(),
                )
                .unwrap(),
        )
        .unwrap()
    }

    /// The canister's inspect_message refuses the ingress before the method runs.
    fn refused<A: ArgumentEncoder>(&self, caller: Principal, method: &str, args: A) {
        let reject = self
            .ic
            .update_call(
                self.directory,
                caller,
                method,
                candid::encode_args(args).unwrap(),
            )
            .expect_err(method);
        assert_eq!(
            reject.error_code,
            pocket_ic::ErrorCode::CanisterRejectedMessage,
            "{method}: {reject:?}"
        );
    }

    fn publish(&self, home: usize, id: AccountId, state: &PrincipalState) -> Result<Publication> {
        self.update(self.homes[home], "publish", (id, state))
    }

    fn publication(&self, id: AccountId) -> Result<Publication> {
        self.query("get_publication", (id,))
    }

    fn verify(&self, request: HttpRequest<'static>, response: HttpResponse<'static>) -> bool {
        ic_response_verification::verify_request_response_pair(
            request,
            response,
            self.directory.as_slice(),
            u128::from(self.ic.get_time().as_nanos_since_unix_epoch()),
            300_000_000_000,
            &self.ic.root_key().unwrap(),
            2,
        )
        .is_ok()
    }

    fn get(&self, path: &str) -> HttpResponse<'static> {
        let request = HttpRequest::get(path).build();
        let response: HttpResponse<'static> = self.query("http_request", (&request,));
        assert!(
            self.verify(request, response.clone()),
            "uncertified path: {path}"
        );
        response
    }

    fn upgrade(&self) {
        self.ic
            .upgrade_canister(self.directory, wasm(), vec![], None)
            .expect("upgrade directory");
    }
}

#[test]
fn publication_authentication_versions_and_rejected_updates_are_atomic() {
    let f = Fixture::new();
    let id = f.id(0, 1);
    let initial = state(1);
    assert_eq!(f.publication(id), Err(Error::NotFound));
    // Ingress is accepted only for publish from listed homes and from administrators.
    f.refused(Principal::anonymous(), "publish", (id, &initial));
    f.refused(f.homes[1], "publish", (id, &initial));
    f.refused(visitor(), "get_publication", (id,));
    f.refused(visitor(), "http_request", (HttpRequest::get("/").build(),));
    assert_eq!(f.publish(0, f.id(1, 1), &initial), Err(Error::Forbidden));
    let publication = f.publish(0, id, &initial).unwrap();
    let before = f.get(&format!("/{id}"));
    assert_eq!(publication.document_digest, sha256(before.body()));
    assert_eq!(f.publication(id).unwrap(), publication);
    assert_eq!(f.publish(0, id, &initial).unwrap(), publication);

    let mut old = state(28); // An obsolete invalid state must still return the current publication.
    old.version = 0;
    assert_eq!(f.publish(0, id, &old).unwrap(), publication);
    let mut changed = initial.clone();
    changed.principal_type = PrincipalType::Other;
    assert_eq!(f.publish(0, id, &changed), Err(Error::IdempotencyConflict));
    changed.version += 1;
    assert_eq!(f.publish(0, id, &changed), Err(Error::IntegrityFailed));
    changed.updated_at += 1;
    changed.controllers[0].generation = 0;
    assert!(matches!(
        f.publish(0, id, &changed),
        Err(Error::InvalidInput(_))
    ));
    assert_eq!(f.publication(id).unwrap(), publication);
    assert_eq!(f.get(&format!("/{id}")).body(), before.body());
    changed.controllers[0].generation = 1;
    let next = f.publish(0, id, &changed).unwrap();
    assert_eq!(next.version, 2);
    assert_ne!(next.document_digest, publication.document_digest);
    assert_eq!(
        next.document_digest,
        sha256(f.get(&format!("/{id}")).body())
    );
}

#[test]
fn http_routes_and_changed_documents_are_certified() {
    let f = Fixture::new();
    let id = f.id(0, 1);
    let path = format!("/{id}");
    assert_eq!(f.get(&path).status_code().as_u16(), 404);
    f.publish(0, id, &state(1)).unwrap();
    let original = f.get(&path);
    assert_eq!(original.status_code().as_u16(), 200);
    for alias in [
        format!("//{id}"),
        format!("///{id}"),
        format!("/{id}?cache=1"),
        format!("/%{:02x}{}", path.as_bytes()[1], &path[2..]),
    ] {
        assert_eq!(f.get(&alias).body(), original.body(), "{alias}");
    }
    for missing in [
        "/".into(),
        "/unknown".into(),
        "/favicon.ico/".into(),
        "/favicon.ico/child".into(),
        format!("/{id}/"),
        format!("//{id}//"),
        format!("/{id}/child"),
    ] {
        assert_eq!(f.get(&missing).status_code().as_u16(), 404, "{missing}");
    }
    for domains in [
        "/.well-known/ic-domains",
        "/.well-known//ic-domains",
        "/.well-known/%2fic-domains",
    ] {
        assert_eq!(f.get(domains).body(), b"id.dmsg.test");
    }
    let icon = f.get("/favicon.ico");
    assert_eq!(icon.status_code().as_u16(), 200);
    assert_eq!(
        icon.body(),
        include_bytes!("../../../src/dmsg_directory/assets/favicon.ico")
    );
    assert!(
        icon.headers()
            .iter()
            .any(|(name, value)| name == "content-type" && value == "image/x-icon")
    );
    assert_eq!(f.get("/favicon.ico?version=1").body(), icon.body());
    let tampered_icon = HttpResponse::builder()
        .with_status_code(icon.status_code())
        .with_headers(icon.headers().to_vec())
        .with_body(b"wrong icon".to_vec())
        .build();
    assert!(!f.verify(HttpRequest::get("/favicon.ico").build(), tampered_icon));
    let mut changed = state(1);
    changed.version = 2;
    changed.updated_at += 1;
    changed.controllers[0].name = Some("renamed".into());
    f.publish(0, id, &changed).unwrap();
    let updated = f.get(&path);
    assert_ne!(updated.body(), original.body());
    // An old body cannot be substituted under the newly published certificate.
    let tampered = HttpResponse::builder()
        .with_status_code(updated.status_code())
        .with_headers(updated.headers().to_vec())
        .with_body(original.body().to_vec())
        .build();
    assert!(!f.verify(HttpRequest::get(&path).build(), tampered));
    f.upgrade();
    assert_eq!(f.get(&path).body(), updated.body());
    assert_eq!(f.get("/favicon.ico").body(), icon.body());
    assert_eq!(f.get("/unknown").status_code().as_u16(), 404);
}

#[test]
fn document_budget_rejection_keeps_publication_and_allows_safety_changes() {
    let f = Fixture::new();
    let id = f.id(0, 1);
    assert_eq!(
        agent::validate_principal_state(&state(28)),
        Err(Error::QuotaExceeded)
    );
    assert_eq!(f.publish(0, id, &state(28)), Err(Error::QuotaExceeded));
    assert_eq!(f.publication(id), Err(Error::NotFound));
    let initial = state(16);
    let publication = f.publish(0, id, &initial).unwrap();
    let mut oversized = state(28);
    oversized.version = 2;
    assert_eq!(f.publish(0, id, &oversized), Err(Error::QuotaExceeded));
    assert_eq!(f.publication(id).unwrap(), publication);
    assert_eq!(
        sha256(f.get(&format!("/{id}")).body()),
        publication.document_digest
    );
    let mut retired = initial;
    retired.version = 2;
    retired.updated_at += 1;
    for c in &mut retired.controllers {
        c.retired_at = Some(retired.updated_at);
        c.invalid_from = Some(c.valid_from);
        c.name = Some("\"".repeat(64));
    }
    f.publish(0, id, &retired).unwrap();
    let document = f.get(&format!("/{id}"));
    assert!(document.body().len() <= agent::MAX_PRINCIPAL_DOCUMENT_BYTES);
    assert_eq!(
        f.publication(id).unwrap().document_digest,
        sha256(document.body())
    );
}

#[test]
fn governance_appends_homes_replaces_domains_and_upgrades_keep_configuration() {
    let f = Fixture::new();
    let first = f.id(0, 1);
    let initial = f.publish(0, first, &state(1)).unwrap();
    let second = f.id(1, 1);
    f.refused(f.homes[1], "publish", (second, &state(1)));

    let home = f.homes[1];
    let rendered: std::result::Result<String, String> =
        f.query("validate_admin_add_user_home", (home,));
    assert!(
        rendered
            .unwrap()
            .starts_with(&format!("Add user home {home}"))
    );
    let rejected: std::result::Result<String, String> =
        f.query("validate_admin_add_user_home", (Principal::anonymous(),));
    assert_eq!(rejected, Err("AuthRequired".into()));
    f.refused(f.homes[0], "admin_add_user_home", (home,));
    for _ in 0..2 {
        let added: Result<()> = f.update(governance(), "admin_add_user_home", (home,));
        added.unwrap();
    }
    let rendered: std::result::Result<String, String> =
        f.query("validate_admin_add_user_home", (home,));
    assert!(rendered.unwrap().ends_with("Already listed; no change."));
    let other = f.publish(1, second, &state(1)).unwrap();
    assert_eq!(f.publish(1, first, &state(1)), Err(Error::Forbidden));
    assert_eq!(f.publish(0, second, &state(1)), Err(Error::Forbidden));

    let domains = vec!["id.dmsg.test".to_string(), "new.dmsg.test".to_string()];
    // Malformed lists, duplicates, and lists without the principal origin's host are refused.
    for invalid in [
        vec!["id.dmsg.test".to_string(), "New.dmsg.test".to_string()],
        vec!["id.dmsg.test".to_string(), "id.dmsg.test".to_string()],
        vec!["id.dmsg.test".to_string(), "localhost".to_string()],
        vec!["id.dmsg.test".to_string(), "a..b.test".to_string()],
        vec!["id.dmsg.test".to_string(), "-bad.dmsg.test".to_string()],
        vec!["id.dmsg.test".to_string(), "bad-.dmsg.test".to_string()],
        vec!["new.dmsg.test".to_string()],
        vec![],
    ] {
        let rejected: std::result::Result<String, String> =
            f.query("validate_admin_set_custom_domains", (&invalid,));
        assert!(rejected.is_err(), "{invalid:?}");
        let rejected: Result<()> = f.update(governance(), "admin_set_custom_domains", (&invalid,));
        assert!(
            matches!(rejected, Err(Error::InvalidInput(_))),
            "{invalid:?}"
        );
    }
    let rendered: std::result::Result<String, String> =
        f.query("validate_admin_set_custom_domains", (&domains,));
    assert!(rendered.unwrap().contains("new.dmsg.test"));
    let set: Result<()> = f.update(governance(), "admin_set_custom_domains", (&domains,));
    set.unwrap();
    assert_eq!(
        f.get("/.well-known/ic-domains").body(),
        b"id.dmsg.test\nnew.dmsg.test"
    );

    let mut expected = f.config.clone();
    expected.user_homes.push(home);
    expected.custom_domains = domains;
    f.upgrade();
    let actual: DirectoryInit = f.query("directory_config", ());
    assert_eq!(actual, expected);
    for (id, publication) in [(first, initial), (second, other)] {
        assert_eq!(f.publication(id).unwrap(), publication);
        assert_eq!(
            sha256(f.get(&format!("/{id}")).body()),
            publication.document_digest
        );
    }
    assert_eq!(
        f.get("/.well-known/ic-domains").body(),
        b"id.dmsg.test\nnew.dmsg.test"
    );
    let stats: DirectoryStats = f.query("directory_stats", ());
    assert_eq!(stats.publications, 2);
    assert_eq!(stats.max_publications, DEFAULT_DIRECTORY_MAX_PUBLICATIONS);
    assert_eq!(stats.paused_homes, 0);
    assert_eq!(stats.legacy_records, 0);
    assert!(!stats.migration_pending);
    assert!(!stats.recertification_pending);
    assert!(stats.compressed_documents == 2);
    assert!(stats.stored_document_bytes < stats.raw_document_bytes);
    assert!(
        stats.stable_pages > 0
            && stats.wasm_pages > 0
            && stats.cycles > 0
            && stats.liquid_cycles > 0
    );
}

#[test]
fn hardening_admission_guards_deep_404_and_certificate_freshness() {
    let f = Fixture::new();
    let id = f.id(0, 1);

    // inspect_message enforces explicit method allowlist even for administrators.
    f.refused(governance(), "get_publication", (id,));
    f.refused(governance(), "unknown_method", ());

    // Entry guards reject oversized arguments before Candid decoding.
    let reject =
        f.ic.query_call(
            f.directory,
            Principal::anonymous(),
            "get_publication",
            vec![0u8; 256],
        )
        .expect_err("oversized get_publication");
    assert!(
        reject.reject_message.contains("argument too large"),
        "{reject:?}"
    );
    let reject =
        f.ic.query_call(
            f.directory,
            Principal::anonymous(),
            "principal_document",
            vec![0u8; 256],
        )
        .expect_err("oversized principal_document");
    assert!(
        reject.reject_message.contains("argument too large"),
        "{reject:?}"
    );
    let reject =
        f.ic.query_call(
            f.directory,
            Principal::anonymous(),
            "principal_documents",
            vec![0u8; 4_096],
        )
        .expect_err("oversized principal_documents");
    assert!(
        reject.reject_message.contains("argument too large"),
        "{reject:?}"
    );
    let reject =
        f.ic.query_call(
            f.directory,
            Principal::anonymous(),
            "http_request",
            vec![0u8; 70_000],
        )
        .expect_err("oversized http_request");
    assert!(
        reject.reject_message.contains("argument too large"),
        "{reject:?}"
    );
    let reject =
        f.ic.query_call(
            f.directory,
            Principal::anonymous(),
            "validate_admin_set_custom_domains",
            vec![0u8; 5_000],
        )
        .expect_err("oversized validate_admin_set_custom_domains");
    assert!(
        reject.reject_message.contains("argument too large"),
        "{reject:?}"
    );
    let reject =
        f.ic.update_call(f.directory, f.homes[0], "publish", vec![0u8; 140_000])
            .expect_err("oversized publish");
    assert_eq!(
        reject.error_code,
        pocket_ic::ErrorCode::CanisterRejectedMessage
    );

    // First publication rejects version == 0, updated_at == 0, and duplicate JSON keys.
    let mut zero_ver = state(1);
    zero_ver.version = 0;
    assert!(matches!(
        f.publish(0, id, &zero_ver),
        Err(Error::InvalidInput(_))
    ));
    let mut zero_ts = state(0);
    zero_ts.updated_at = 0;
    assert!(matches!(
        f.publish(0, id, &zero_ts),
        Err(Error::InvalidInput(_))
    ));
    let mut dup_meta = state(1);
    dup_meta.metadata = br#"{"name":"Alice","name":"Bob"}"#.to_vec().into();
    assert!(matches!(
        f.publish(0, id, &dup_meta),
        Err(Error::InvalidInput(_))
    ));

    // Deep multi-segment 404 paths must stay O(1) without trapping or load amplification.
    f.publish(0, id, &state(16)).unwrap();
    for deep in [
        format!("/{id}{}", "/a".repeat(2_000)),
        format!("/.well-known{}", "/a".repeat(500)),
        format!("/favicon.ico{}", "/a".repeat(500)),
        format!("/unknown{}", "/a".repeat(500)),
        "/%3c$%3e".into(),
        "/%3c*%3e".into(),
        format!("/{id}/%3c$%3e"),
        format!("/{id}/%3c*%3e"),
    ] {
        let resp = f.get(&deep);
        assert_eq!(resp.status_code().as_u16(), 404, "len={}", deep.len());
    }

    // Advance replica time well past the 300s gateway freshness window without any writes;
    // identical http_request queries must still return a freshly certified response.
    let path = format!("/{id}");
    let first = f.get(&path);
    assert_eq!(first.status_code().as_u16(), 200);
    f.ic.advance_time(std::time::Duration::from_secs(600));
    f.ic.tick();
    let refreshed = f.get(&path);
    assert_eq!(refreshed.status_code().as_u16(), 200);
    assert_eq!(refreshed.body(), first.body());
}

#[test]
fn governance_limits_home_pause_recertification_and_batch_query() {
    let f = Fixture::new();
    let add: Result<()> = f.update(governance(), "admin_add_user_home", (f.homes[1],));
    add.unwrap();

    let policy: DirectoryPolicy = f.query("directory_policy", ());
    assert_eq!(policy.schema, 8);
    assert_eq!(policy.limits, DirectoryLimits::default());
    assert!(policy.paused_homes.is_empty());
    assert!(!policy.migration_pending);
    assert!(!policy.recertification_pending);

    // Invalid limits are rejected.
    let bad = DirectoryLimits {
        max_publications: MAX_DIRECTORY_PUBLICATIONS + 1,
        min_liquid_cycles: 0,
    };
    let v: std::result::Result<String, String> = f.query("validate_admin_set_limits", (&bad,));
    assert!(v.is_err());
    let r: Result<()> = f.update(governance(), "admin_set_limits", (&bad,));
    assert!(matches!(r, Err(Error::InvalidInput(_))));

    // Cap at 1 publication: existing account updates still succeed when cap is reached.
    let cap1 = DirectoryLimits {
        max_publications: 1,
        min_liquid_cycles: DEFAULT_DIRECTORY_MIN_LIQUID_CYCLES,
    };
    let preview: std::result::Result<String, String> =
        f.query("validate_admin_set_limits", (&cap1,));
    assert!(preview.unwrap().contains("max_publications=1"));
    f.update::<_, Result<()>>(governance(), "admin_set_limits", (&cap1,))
        .unwrap();

    let id1 = f.id(0, 1);
    let id2 = f.id(0, 2);
    let id3 = f.id(1, 1);
    let s1 = state(1);
    f.publish(0, id1, &s1).unwrap();
    assert_eq!(f.publish(0, id2, &s1), Err(Error::QuotaExceeded));

    let mut retired = s1.clone();
    retired.version = 2;
    retired.updated_at += 1;
    retired.controllers[0].retired_at = Some(retired.updated_at);
    let p1_v2 = f.publish(0, id1, &retired).unwrap();
    assert_eq!(p1_v2.version, 2);

    // Low liquid-cycle reserve blocks new writes (via freezing_threshold) while
    // still allowing idempotent and older-version replays.
    f.update::<_, Result<()>>(
        governance(),
        "admin_set_limits",
        (&DirectoryLimits {
            max_publications: 100,
            min_liquid_cycles: 500_000_000_000,
        },),
    )
    .unwrap();
    let status = f.ic.canister_status(f.directory, None).unwrap();
    let idle: u128 = status.idle_cycles_burned_per_day.0.try_into().unwrap();
    let threshold = (f.ic.cycle_balance(f.directory) - 100_000_000_000) * 86_400 / idle;
    f.ic.update_canister_settings(
        f.directory,
        None,
        pocket_ic::CanisterSettings {
            freezing_threshold: Some(candid::Nat::from(threshold)),
            ..Default::default()
        },
    )
    .unwrap();
    let low_res = f.publish(0, id2, &s1);
    assert!(
        matches!(low_res, Err(Error::Unavailable(_))),
        "expected Unavailable, got {low_res:?}"
    );
    assert_eq!(f.publish(0, id1, &retired).unwrap(), p1_v2);
    assert_eq!(f.publish(0, id1, &s1).unwrap(), p1_v2);
    f.ic.update_canister_settings(
        f.directory,
        None,
        pocket_ic::CanisterSettings {
            freezing_threshold: Some(candid::Nat::from(2_592_000u64)),
            ..Default::default()
        },
    )
    .unwrap();
    // Restore normal limits and test per-home pause/resume.
    f.update::<_, Result<()>>(
        governance(),
        "admin_set_limits",
        (&DirectoryLimits::default(),),
    )
    .unwrap();
    let unknown_home = Principal::self_authenticating([77; 32]);
    assert_eq!(
        f.update::<_, Result<()>>(governance(), "admin_set_home_paused", (unknown_home, true)),
        Err(Error::NotFound)
    );
    let preview: std::result::Result<String, String> =
        f.query("validate_admin_set_home_paused", (f.homes[0], true));
    assert!(preview.unwrap().starts_with("Pause publishing"));
    f.update::<_, Result<()>>(governance(), "admin_set_home_paused", (f.homes[0], true))
        .unwrap();
    assert!(matches!(f.publish(0, id2, &s1), Err(Error::Unavailable(_))));
    // Idempotent replay on paused home remains harmless; other home stays writable.
    assert_eq!(f.publish(0, id1, &retired).unwrap(), p1_v2);
    f.publish(1, id3, &s1).unwrap();
    f.update::<_, Result<()>>(governance(), "admin_set_home_paused", (f.homes[0], false))
        .unwrap();
    f.publish(0, id2, &s1).unwrap();

    // Batch certified document query returns present docs matching HTTP and certified absence.
    let missing = f.id(0, 999);
    let batch: Result<CertifiedBatch> = f.query("principal_documents", (vec![id1, id3, missing],));
    let batch = batch.unwrap();
    assert_eq!(batch.entries.len(), 3);
    assert_eq!(
        batch.entries[0].value.as_deref().unwrap(),
        f.get(&format!("/{id1}")).body()
    );
    assert_eq!(
        batch.entries[1].value.as_deref().unwrap(),
        f.get(&format!("/{id3}")).body()
    );
    assert!(batch.entries[2].value.is_none());
    let root_key = f.ic.root_key().unwrap();
    let now_ms = f.ic.get_time().as_nanos_since_unix_epoch() / 1_000_000;
    for (account, expected_present) in [(id1, true), (id3, true), (missing, false)] {
        let verified = dmsg_client::certified::certified_path(
            &batch,
            account.as_slice(),
            &[b"documents", account.as_slice()],
            f.directory,
            &root_key,
            now_ms,
        )
        .unwrap();
        if expected_present {
            assert_eq!(
                verified.as_deref(),
                Some(f.get(&format!("/{account}")).body())
            );
        } else {
            assert!(verified.is_none());
        }
    }
    assert_eq!(
        f.query::<_, Result<CertifiedBatch>>("principal_documents", (Vec::<AccountId>::new(),)),
        Err(Error::QuotaExceeded)
    );
    let too_many = (0..65u32).map(|i| f.id(0, i)).collect::<Vec<_>>();
    assert_eq!(
        f.query::<_, Result<CertifiedBatch>>("principal_documents", (too_many,)),
        Err(Error::QuotaExceeded)
    );

    // Online HTTP recertification preserves certified responses across all routes.
    let preview: std::result::Result<String, String> = f.query("validate_admin_recertify_http", ());
    assert!(preview.unwrap().contains("3 published accounts"));
    f.update::<_, Result<()>>(governance(), "admin_recertify_http", ())
        .unwrap();
    let stats: DirectoryStats = f.query("directory_stats", ());
    assert!(!stats.recertification_pending);
    for id in [id1, id2, id3] {
        assert_eq!(f.get(&format!("/{id}")).status_code().as_u16(), 200);
    }
    assert_eq!(f.get("/.well-known/ic-domains").body(), b"id.dmsg.test");
    assert_eq!(f.get("/favicon.ico").status_code().as_u16(), 200);
    assert_eq!(f.get("/not-found").status_code().as_u16(), 404);
}

#[test]
#[ignore = "requires DMSG_SCHEMA6_DIRECTORY_WASM pointing to a schema-6 release Wasm"]
fn in_place_upgrade_from_schema6_backfills_document_proofs() {
    check_legacy_upgrade("DMSG_SCHEMA6_DIRECTORY_WASM");
}

#[test]
#[ignore = "requires DMSG_SCHEMA7_DIRECTORY_WASM pointing to a schema-7 release Wasm"]
fn in_place_upgrade_from_schema7_migrates_incrementally() {
    check_legacy_upgrade("DMSG_SCHEMA7_DIRECTORY_WASM");
}

fn check_legacy_upgrade(wasm_variable: &str) {
    let old_wasm = std::fs::read(std::env::var_os(wasm_variable).expect(wasm_variable))
        .expect("read legacy directory Wasm");
    let ic = PocketIcBuilder::new()
        .with_nns_subnet()
        .with_application_subnet()
        .build();
    let homes = [ic.create_canister(), ic.create_canister()];
    let directory = ic.create_canister();
    ic.add_cycles(directory, 100_000_000_000_000);
    let config = DirectoryInit {
        environment: Environment::Local,
        issuer_namespace: "https://dmsg.test/u/".into(),
        user_homes: vec![homes[0]],
        principal_origin: "https://localhost".into(),
        controller_source: "https://dmsg.test".into(),
        delegation_service: "https://api.dmsg.test".into(),
        profile_url_prefix: "https://dmsg.test/".into(),
        custom_domains: vec![
            "localhost".into(),
            "id.dmsg.test".into(),
            "id.dmsg.test".into(),
        ],
        governance: governance(),
    };
    ic.install_canister(
        directory,
        old_wasm,
        candid::encode_args((&config,)).unwrap(),
        None,
    );
    let f = Fixture {
        ic,
        directory,
        homes,
        config,
    };

    // Cross both the record (256) and certification (1,024) migration batches.
    const ACCOUNTS: u32 = 1_100;
    let base = state(2);
    let mut expected_digests = Vec::new();
    for i in 1..=ACCOUNTS {
        let id = f.id(0, i);
        let pub_info = f.publish(0, id, &base).unwrap();
        expected_digests.push((id, pub_info.document_digest));
    }

    let old_domains = f.get("/.well-known/ic-domains").body().to_vec();
    f.upgrade();
    assert_eq!(f.get("/.well-known/ic-domains").body(), old_domains);

    // Immediately after upgrade (mid-migration), reads and concurrent updates must stay exact.
    let mid: DirectoryStats = f.query("directory_stats", ());
    assert_eq!(mid.publications, u64::from(ACCOUNTS));
    assert!(mid.legacy_records > 0 && mid.migration_pending);
    let (tail_id, original_digest) = *expected_digests.last().unwrap();
    assert_eq!(
        sha256(f.get(&format!("/{tail_id}")).body()),
        original_digest
    );
    let mut updated = base.clone();
    updated.version = 2;
    updated.updated_at += 1;
    updated.controllers[0].name = Some("mid-migration".into());
    let updated_pub = f.publish(0, tail_id, &updated).unwrap();
    expected_digests.last_mut().unwrap().1 = updated_pub.document_digest;

    // Total publications must never double-count across INDEX and LEGACY_RECORDS.
    let after_write: DirectoryStats = f.query("directory_stats", ());
    assert_eq!(after_write.publications, u64::from(ACCOUNTS));

    // Drain background timer ticks until migration finishes.
    for _ in 0..30 {
        let st: DirectoryStats = f.query("directory_stats", ());
        if !st.migration_pending {
            break;
        }
        f.ic.advance_time(std::time::Duration::from_secs(1));
        f.ic.tick();
    }
    let done: DirectoryStats = f.query("directory_stats", ());
    assert!(!done.migration_pending, "{done:?}");
    assert_eq!(done.legacy_records, 0);
    assert_eq!(done.publications, u64::from(ACCOUNTS));
    assert_eq!(done.compressed_documents, u64::from(ACCOUNTS));
    assert!(done.stored_document_bytes * 2 < done.raw_document_bytes);

    for (id, digest) in [
        expected_digests[0],
        expected_digests[127],
        expected_digests[255],
        *expected_digests.last().unwrap(),
    ] {
        let resp = f.get(&format!("/{id}"));
        assert_eq!(resp.status_code().as_u16(), 200);
        assert_eq!(sha256(resp.body()), digest);
        let pub_info = f.publication(id).unwrap();
        assert_eq!(pub_info.document_digest, digest);
        let batch: CertifiedBatch = f
            .query::<_, Result<CertifiedBatch>>("principal_document", (id,))
            .unwrap();
        assert_eq!(batch.entries[0].value.as_deref().unwrap(), resp.body());
    }
    // Subsequent schema 8 -> 8 upgrade stays Ready and preserves all records.
    f.upgrade();
    let reupgraded: DirectoryStats = f.query("directory_stats", ());
    assert!(!reupgraded.migration_pending);
    assert_eq!(reupgraded.publications, u64::from(ACCOUNTS));
    assert_eq!(
        sha256(f.get(&format!("/{tail_id}")).body()),
        updated_pub.document_digest
    );
    assert_eq!(f.get("/.well-known/ic-domains").body(), old_domains);
    let domains = vec!["localhost".to_string(), "new.dmsg.test".into()];
    f.update::<_, Result<()>>(governance(), "admin_set_custom_domains", (&domains,))
        .unwrap();
    assert_eq!(
        f.get("/.well-known/ic-domains").body(),
        b"localhost\nnew.dmsg.test"
    );
}

/// Run explicitly with --ignored --exact --nocapture. DMSG_WASM_DIR can point
/// to a baseline build; the input states and sample size stay identical.
#[test]
#[ignore = "explicit directory cost and upgrade-memory profile"]
fn directory_cost_and_rebuild_profile() {
    let f = Fixture::new();
    for count in [0, 16] {
        let id = f.id(0, count);
        let principal = state(count);
        let before = f.ic.cycle_balance(f.directory);
        let publication = f.publish(0, id, &principal).unwrap();
        let publish_cycles = before - f.ic.cycle_balance(f.directory);
        let request = HttpRequest::get(format!("/{id}")).build();
        let certified: HttpResponse<'static> = f.query("http_request", (&request,));
        assert!(f.verify(request.clone(), certified.clone()));
        assert_eq!(publication.document_digest, sha256(certified.body()));
        println!(
            "directory_publish controllers={count} bytes={} cycles={publish_cycles}",
            certified.body().len(),
        );
        let fetched = f.publication(id).unwrap();
        assert_eq!(fetched.document_digest, sha256(certified.body()));
        let before = f.ic.cycle_balance(f.directory);
        let mut older = principal;
        older.version = 0;
        f.publish(0, id, &older).unwrap();
        println!(
            "directory_old_publish controllers={count} cycles={}",
            before - f.ic.cycle_balance(f.directory)
        );
    }
    let principal = state(16);
    for i in 1..=128 {
        f.publish(0, f.id(0, 1_000 + i), &principal).unwrap();
    }
    let before_heap =
        f.ic.canister_status(f.directory, None)
            .unwrap()
            .memory_metrics
            .wasm_memory_size;
    let before = f.ic.cycle_balance(f.directory);
    f.upgrade();
    let cycles = before - f.ic.cycle_balance(f.directory);
    let after_heap =
        f.ic.canister_status(f.directory, None)
            .unwrap()
            .memory_metrics
            .wasm_memory_size;
    #[derive(CandidType, serde::Deserialize)]
    struct ProfileStats {
        stable_pages: u64,
        raw_document_bytes: Option<u64>,
        stored_document_bytes: Option<u64>,
        compressed_documents: Option<u64>,
    }
    let stats: ProfileStats = f.query("directory_stats", ());
    println!(
        "directory_rebuild records=130 heap_before={before_heap} heap_after={after_heap} cycles={cycles} stable_pages={}",
        stats.stable_pages,
    );
    if let (Some(raw), Some(stored), Some(compressed)) = (
        stats.raw_document_bytes,
        stats.stored_document_bytes,
        stats.compressed_documents,
    ) {
        println!("directory_storage raw_bytes={raw} stored_bytes={stored} compressed={compressed}");
    }
    for i in [1, 64, 128] {
        let id = f.id(0, 1_000 + i);
        assert_eq!(
            sha256(f.get(&format!("/{id}")).body()),
            f.publication(id).unwrap().document_digest
        );
    }
}
