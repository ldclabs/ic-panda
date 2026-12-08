use crate::{http, store::*};
use candid::Principal;
use dmsg_protocol::{agent, digest, sha256};
use dmsg_runtime::admin::{self, Validation, validation};
use dmsg_types::{
    AccountId, CertifiedBatch, Error, Hash, Result as DirResult, agent::*, ensure, ensure_valid,
};
use ic_http_certification::{HttpRequest, HttpResponse};
use std::cell::Cell;
use std::time::Duration;

const MAX_EMPTY_ARG: usize = 16;
const MAX_ACCOUNT_ARG: usize = 128;
const MAX_SMALL_ARG: usize = 256;
const MAX_BATCH_ARG: usize = 2_048;
const MAX_DOMAINS_ARG: usize = 4_096;
const MAX_HTTP_ARG: usize = 65_536;
const MAX_PUBLISH_ARG: usize = 131_072;
const MAX_METADATA_BYTES: usize = 32_768;

const POST_UPGRADE_DOC_BACKFILL_BATCH: usize = 8_192;
const POST_UPGRADE_DOC_BACKFILL_INSTRUCTIONS: u64 = 100_000_000_000;
const POST_UPGRADE_CERT_MIGRATE_LEAVES: usize = 1_024;
const POST_UPGRADE_RECORD_MIGRATE_BATCH: usize = 256;
const POST_UPGRADE_MIGRATION_INSTRUCTIONS: u64 = 10_000_000_000;

const TIMER_DOC_BACKFILL_BATCH: usize = 512;
const TIMER_CERT_MIGRATE_LEAVES: usize = 1_024;
const TIMER_RECORD_MIGRATE_BATCH: usize = 256;
const TIMER_RECERTIFY_BATCH: usize = 512;
const TIMER_INSTRUCTIONS: u64 = 2_000_000_000;

thread_local! {
    static BACKGROUND_TIMER_SCHEDULED: Cell<bool> = const { Cell::new(false) };
}

fn arg_size() -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        ic0::msg_arg_data_size()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0
    }
}

fn within_instructions(limit: u64) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        ic_cdk::api::instruction_counter() < limit
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = limit;
        true
    }
}

fn wasm_memory_pages() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        core::arch::wasm32::memory_size(0) as u64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        0
    }
}

fn guard_arg_size(max: usize) -> std::result::Result<(), String> {
    if arg_size() <= max {
        Ok(())
    } else {
        Err("argument too large".into())
    }
}

fn guard_empty_arg() -> std::result::Result<(), String> {
    guard_arg_size(MAX_EMPTY_ARG)
}

fn guard_account_arg() -> std::result::Result<(), String> {
    guard_arg_size(MAX_ACCOUNT_ARG)
}

fn guard_small_arg() -> std::result::Result<(), String> {
    guard_arg_size(MAX_SMALL_ARG)
}

fn guard_batch_arg() -> std::result::Result<(), String> {
    guard_arg_size(MAX_BATCH_ARG)
}

fn guard_domains_arg() -> std::result::Result<(), String> {
    guard_arg_size(MAX_DOMAINS_ARG)
}

fn guard_http_arg() -> std::result::Result<(), String> {
    guard_arg_size(MAX_HTTP_ARG)
}

fn guard_publish_arg() -> std::result::Result<(), String> {
    guard_arg_size(MAX_PUBLISH_ARG)
}

fn check_admin(caller: Principal) -> DirResult<()> {
    with_config(|cached| admin::check_admin(caller, cached.config.init.governance))
}

/// Refuse, before execution, ingress that no legitimate caller sends: user
/// homes publish and governance executes proposals through inter-canister
/// calls, and queries need no ingress. Explicit default-deny allowlist with
/// per-method payload bounds. Runs on one replica and is not a security
/// boundary; every method still checks its caller and argument bounds.
#[ic_cdk::inspect_message]
fn inspect_message() {
    let caller = ic_cdk::api::msg_caller();
    let len = arg_size();
    let method = ic_cdk::api::msg_method_name();
    let allowed = with_config(|cached| {
        let is_admin = || admin::check_admin(caller, cached.config.init.governance).is_ok();
        match method.as_str() {
            "publish" => len <= MAX_PUBLISH_ARG && cached.is_registered_home(caller),
            "admin_add_user_home" | "admin_set_limits" | "admin_set_home_paused" => {
                len <= MAX_SMALL_ARG && is_admin()
            }
            "admin_set_custom_domains" => len <= MAX_DOMAINS_ARG && is_admin(),
            "admin_recertify_http" => len <= MAX_EMPTY_ARG && is_admin(),
            _ => false,
        }
    });
    if allowed {
        ic_cdk::api::accept_message();
    }
}

/// Check a domain list for `/.well-known/ic-domains`. The principal origin's
/// host must stay listed: every principal ID resolves at that custom domain.
fn check_domains(init: &DirectoryInit, domains: &[String]) -> DirResult<()> {
    agent::validate_custom_domains(domains)?;
    let host = agent::origin_host(&init.principal_origin);
    ensure_valid(
        host.as_deref()
            .is_some_and(|h| domains.iter().any(|d| d == h)),
        "principal origin domain",
    )
}

fn step_background_work(
    c: &mut Config,
    doc_backfill_batch: usize,
    doc_backfill_limit: u64,
    cert_leaves: usize,
    record_batch: usize,
    recertify_batch: usize,
    instruction_limit: u64,
) -> (bool, bool) {
    let mut dirty = false;
    let mut need_publish = false;

    // 1. Schema 6 -> 8 direct compact DOCUMENTS backfill MUST complete before
    // record migration removes entries from `LEGACY_RECORDS`.
    if c.doc_backfill_active {
        let (next, finished) =
            step_schema6_doc_backfill(c.doc_backfill_cursor, doc_backfill_batch, || {
                within_instructions(doc_backfill_limit)
            });
        c.doc_backfill_cursor = next;
        c.doc_backfill_active = !finished;
        dirty = true;
        need_publish = true;
        if c.doc_backfill_active {
            return (dirty, need_publish);
        }
    }

    // 2. Migrate legacy HTTP cert map (memory 2..=3) to compact (memory 8..=9).
    if c.http_cert_migration != http::CertMigration::Ready && within_instructions(instruction_limit)
    {
        let next =
            http::step_http_cert_migration(cert_leaves, || within_instructions(instruction_limit));
        if next != c.http_cert_migration {
            if next == http::CertMigration::Ready {
                need_publish = true;
            }
            c.http_cert_migration = next;
            dirty = true;
        }
    }

    // 3. Migrate legacy document cert map (memory 4..=5) to compact (memory 10..=11).
    if c.doc_cert_migration != http::CertMigration::Ready && within_instructions(instruction_limit)
    {
        let next =
            http::step_doc_cert_migration(cert_leaves, || within_instructions(instruction_limit));
        if next != c.doc_cert_migration {
            if next == http::CertMigration::Ready {
                need_publish = true;
            }
            c.doc_cert_migration = next;
            dirty = true;
        }
    }

    // 4. Move legacy inline records (memory 1) into fixed INDEX (6) + compressed BLOBS (7).
    if !c.records_migrated && within_instructions(instruction_limit) {
        let done = step_record_migration(&c.init.user_homes, record_batch, || {
            within_instructions(instruction_limit)
        });
        if done {
            c.records_migrated = true;
            dirty = true;
        }
    }

    // 5. Administrative incremental HTTP response recertification over v2 INDEX.
    if c.http_recertify_active && c.records_migrated && within_instructions(instruction_limit) {
        let (next, finished, _) =
            step_http_recertify(c.http_recertify_cursor, recertify_batch, || {
                within_instructions(instruction_limit)
            });
        c.http_recertify_cursor = next;
        c.http_recertify_active = !finished;
        dirty = true;
    }

    (dirty, need_publish)
}

fn schedule_background_timer() {
    if BACKGROUND_TIMER_SCHEDULED.replace(true) {
        return;
    }
    ic_cdk_timers::set_timer(Duration::ZERO, async {
        BACKGROUND_TIMER_SCHEDULED.set(false);
        run_background_tick();
    });
}

fn run_background_tick() {
    let mut c = config();
    if !c.background_pending() {
        return;
    }
    let (dirty, need_publish) = step_background_work(
        &mut c,
        TIMER_DOC_BACKFILL_BATCH,
        TIMER_INSTRUCTIONS,
        TIMER_CERT_MIGRATE_LEAVES,
        TIMER_RECORD_MIGRATE_BATCH,
        TIMER_RECERTIFY_BATCH,
        TIMER_INSTRUCTIONS,
    );
    if need_publish {
        http::publish();
    }
    if dirty {
        save_config(&c);
    }
    if c.background_pending() {
        schedule_background_timer();
    }
}

#[ic_cdk::init]
fn init(args: DirectoryInit) {
    agent::validate_directory_init(&args).expect("directory configuration");
    check_domains(&args, &args.custom_domains).expect("directory domains");
    let c = Config::fresh(args);
    let domains_cert = http::build_domains_cert(&c.init.custom_domains);
    http::certify_fixed(&domains_cert);
    save_config(&c);
}

/// Configuration changes go through administrative methods, never upgrades.
/// Supports lossless in-place upgrades from schema 6, schema 7, and schema 8,
/// running a bounded inline migration step and draining any remainder via timer.
#[ic_cdk::post_upgrade]
fn post_upgrade() {
    let start = ic_cdk::api::performance_counter(0);
    let mut c = load_stable_config();
    let from_schema = c.schema;
    let mut dirty = false;
    match from_schema {
        6 => {
            c.schema = STABLE_SCHEMA;
            c.records_migrated = false;
            c.http_cert_migration = http::CertMigration::Legacy;
            c.doc_cert_migration = http::CertMigration::Ready;
            c.doc_backfill_active = true;
            c.doc_backfill_cursor = None;
            dirty = true;
        }
        7 => {
            c.schema = STABLE_SCHEMA;
            c.records_migrated = false;
            c.http_cert_migration = http::CertMigration::Legacy;
            c.doc_cert_migration = http::CertMigration::Legacy;
            c.doc_backfill_active = false;
            c.doc_backfill_cursor = None;
            dirty = true;
        }
        STABLE_SCHEMA => {}
        schema => panic!("unsupported directory stable schema {schema}"),
    }
    agent::validate_directory_init(&c.init).expect("directory configuration");
    check_domains(&c.init, &c.init.custom_domains).expect("directory domains");
    agent::validate_directory_limits(&c.limits).expect("directory limits");
    assert!(
        c.paused_homes.iter().all(|h| c.init.user_homes.contains(h)),
        "paused home not registered"
    );
    if !c.paused_homes.is_sorted() {
        c.paused_homes.sort();
        c.paused_homes.dedup();
        dirty = true;
    }

    http::resume_cert_maps(c.http_cert_migration.clone(), c.doc_cert_migration.clone());
    // Document hashes persist in stable memory; only fixed responses rendered
    // by this code (fallback, domains, favicon) are certified again.
    let domains_cert = http::build_domains_cert(&c.init.custom_domains);
    http::certify_fixed(&domains_cert);

    let (step_dirty, need_publish) = step_background_work(
        &mut c,
        POST_UPGRADE_DOC_BACKFILL_BATCH,
        POST_UPGRADE_DOC_BACKFILL_INSTRUCTIONS,
        POST_UPGRADE_CERT_MIGRATE_LEAVES,
        POST_UPGRADE_RECORD_MIGRATE_BATCH,
        0,
        POST_UPGRADE_MIGRATION_INSTRUCTIONS,
    );
    dirty |= step_dirty;
    if need_publish {
        http::publish();
    }
    let pending = c.background_pending();
    let migration_pending = c.migration_pending();
    let recert_pending = c.http_recertify_active;
    let records_migrated = c.records_migrated;
    if dirty {
        save_config(&c);
    } else {
        refresh_cache(c);
    }
    if pending {
        schedule_background_timer();
    }
    let instructions = ic_cdk::api::performance_counter(0).saturating_sub(start);
    ic_cdk::println!(
        "dmsg_directory upgrade: schema={from_schema}->{STABLE_SCHEMA} instructions={instructions} publications={} legacy_records={} migration_pending={migration_pending} recert_pending={recert_pending} stable_pages={} wasm_pages={}",
        count(records_migrated),
        legacy_record_count(records_migrated),
        ic_cdk::api::stable_size(),
        wasm_memory_pages(),
    );
}

fn check_home(init: &DirectoryInit, home: Principal) -> DirResult<bool> {
    agent::check_user_home(
        &init.environment,
        &init.issuer_namespace,
        &init.user_homes,
        home,
    )
}

/// Append a user home. Its `dmsg_user` must name this canister as
/// `directory_canister` and share the environment, namespace and origin.
#[ic_cdk::update(guard = "guard_small_arg")]
fn admin_add_user_home(home: Principal) -> DirResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let mut c = config();
    if check_home(&c.init, home)? {
        c.init.user_homes.push(home);
        save_config(&c);
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_add_user_home(home: Principal) -> Validation {
    with_config(|cached| {
        let init = &cached.config.init;
        validation(check_home(init, home).map(|fresh| {
            format!(
                "{} All homes share {} of {} published accounts.{}",
                admin::user_home_payload(&init.environment, &init.issuer_namespace, home, true),
                count(cached.config.records_migrated),
                cached.config.limits.max_publications,
                admin::unchanged(fresh, "Already listed"),
            )
        }))
    })
}

/// Replace the domains served at `/.well-known/ic-domains`. Principal IDs
/// keep the permanent principal origin, whose host must stay listed.
#[ic_cdk::update(guard = "guard_domains_arg")]
fn admin_set_custom_domains(domains: Vec<String>) -> DirResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let mut c = config();
    check_domains(&c.init, &domains)?;
    if c.init.custom_domains != domains {
        let domains_cert = http::build_domains_cert(&domains);
        http::certify_domains(&domains_cert);
        c.init.custom_domains = domains;
        save_config(&c);
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_domains_arg")]
fn validate_admin_set_custom_domains(domains: Vec<String>) -> Validation {
    with_config(|cached| {
        let init = &cached.config.init;
        validation(check_domains(init, &domains).map(|()| {
            let current = &init.custom_domains;
            format!(
                "Serve custom domains [{}] at /.well-known/ic-domains (currently [{}]).{}",
                domains.join(", "),
                current.join(", "),
                admin::unchanged(&domains != current, "Same domains"),
            )
        }))
    })
}

/// Update governance-configurable capacity and liquid-cycle reserve guards.
/// Setting `max_publications` to `0` pauses new accounts while continuing to
/// accept updates to already-published accounts (such as controller retirement).
#[ic_cdk::update(guard = "guard_small_arg")]
fn admin_set_limits(limits: DirectoryLimits) -> DirResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    agent::validate_directory_limits(&limits)?;
    let mut c = config();
    if c.limits != limits {
        c.limits = limits;
        save_config(&c);
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_set_limits(limits: DirectoryLimits) -> Validation {
    with_config(|cached| {
        let current = &cached.config.limits;
        validation(agent::validate_directory_limits(&limits).map(|()| {
            format!(
                "Set directory limits to max_publications={}, min_liquid_cycles={} (currently max_publications={}, min_liquid_cycles={}, active={}).{}",
                limits.max_publications,
                limits.min_liquid_cycles,
                current.max_publications,
                current.min_liquid_cycles,
                count(cached.config.records_migrated),
                admin::unchanged(&limits != current, "Same limits"),
            )
        }))
    })
}

/// Pause or resume `publish` calls from one registered user home.
#[ic_cdk::update(guard = "guard_small_arg")]
fn admin_set_home_paused(home: Principal, paused: bool) -> DirResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let mut c = config();
    ensure(c.init.user_homes.contains(&home), Error::NotFound)?;
    let changed = match (paused, c.paused_homes.binary_search(&home)) {
        (true, Err(pos)) => {
            c.paused_homes.insert(pos, home);
            true
        }
        (false, Ok(pos)) => {
            c.paused_homes.remove(pos);
            true
        }
        _ => false,
    };
    if changed {
        save_config(&c);
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_set_home_paused(home: Principal, paused: bool) -> Validation {
    with_config(|cached| {
        validation(
            ensure(cached.is_registered_home(home), Error::NotFound).map(|()| {
                let already = cached.is_home_paused(home);
                let action = if paused { "Pause" } else { "Resume" };
                format!(
                    "{action} publishing from user home {home}.{}",
                    admin::unchanged(
                        already != paused,
                        if paused {
                            "Already paused"
                        } else {
                            "Already active"
                        }
                    ),
                )
            }),
        )
    })
}

/// Start (or report an in-progress) incremental HTTP response recertification
/// pass over all published documents without decompressing stored payloads.
#[ic_cdk::update(guard = "guard_empty_arg")]
fn admin_recertify_http() -> DirResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let mut c = config();
    let domains_cert = http::build_domains_cert(&c.init.custom_domains);
    http::certify_fixed(&domains_cert);
    if !c.http_recertify_active {
        c.http_recertify_active = true;
        c.http_recertify_cursor = None;
        if c.records_migrated {
            let (next, finished, _) = step_http_recertify(None, TIMER_RECERTIFY_BATCH, || {
                within_instructions(TIMER_INSTRUCTIONS)
            });
            c.http_recertify_cursor = next;
            c.http_recertify_active = !finished;
        }
        save_config(&c);
    }
    if c.background_pending() {
        schedule_background_timer();
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_empty_arg")]
fn validate_admin_recertify_http() -> Validation {
    with_config(|cached| {
        let active = cached.config.http_recertify_active;
        let total = count(cached.config.records_migrated);
        Ok(format!(
            "Recertify HTTP responses for fixed routes and {total} published accounts.{}",
            admin::unchanged(!active, "Recertification already in progress"),
        ))
    })
}

fn publication(id: &AccountId, principal_origin: &str, meta: &RecordMeta) -> Publication {
    Publication {
        principal_id: agent::principal_id(principal_origin, id),
        home_user: meta.home_user,
        version: meta.version,
        updated_at: meta.updated_at,
        document_digest: meta.document_digest,
    }
}

/// Publish an account's principal state. Only the account's home may publish:
/// the first time, the home whose allocator fingerprint the account ID carries;
/// afterwards, the recorded home. Versions only increase: the same version with
/// the same state is idempotent, an older version returns the current
/// publication, and the same version with other content is rejected.
#[ic_cdk::update(guard = "guard_publish_arg")]
fn publish(account_id: AccountId, state: PrincipalPublicationInput) -> DirResult<Publication> {
    let state = PrincipalState::from(state);
    let caller = ic_cdk::api::msg_caller();
    let (init_for_render, limits, home_idx, records_migrated, paused, current) =
        with_config(|cached| {
            let records_migrated = cached.config.records_migrated;
            let paused = cached.is_home_paused(caller);
            let current = load_meta(
                &account_id,
                &cached.config.init.user_homes,
                records_migrated,
            );
            let authorized = match &current {
                Some(meta) => meta.home_user == caller,
                None => cached.is_account_home(caller, &account_id),
            };
            if !authorized {
                return Err(Error::Forbidden);
            }
            if let Some(meta) = &current
                && state.version < meta.version
            {
                return Ok((
                    None,
                    cached.config.limits.clone(),
                    0u8,
                    records_migrated,
                    paused,
                    Some(*meta),
                ));
            }
            let home_idx = cached.home_index(caller).ok_or(Error::Forbidden)?;
            Ok((
                Some(cached.config.init.clone()),
                cached.config.limits.clone(),
                home_idx,
                records_migrated,
                paused,
                current,
            ))
        })?;

    if let Some(meta) = &current
        && state.version < meta.version
    {
        return with_config(|cached| {
            Ok(publication(
                &account_id,
                &cached.config.init.principal_origin,
                meta,
            ))
        });
    }

    let init = init_for_render.expect("authorized non-stale publish");
    if let Some(meta) = &current {
        if state.version == meta.version {
            // Valid stored records never exceed these bounds; reject oversized
            // conflicting replays before canonical CBOR serialization.
            ensure(
                state.controllers.len() <= MAX_CONTROLLER_RECORDS
                    && state.metadata.len() <= MAX_METADATA_BYTES,
                Error::IdempotencyConflict,
            )?;
            let state_digest = digest("dmsg/principal-state/v1", &state);
            ensure(
                state_digest == meta.state_digest
                    || matches_legacy_state(&meta.state_digest, &state),
                Error::IdempotencyConflict,
            )?;
            return Ok(publication(&account_id, &init.principal_origin, meta));
        }
        ensure(state.updated_at > meta.updated_at, Error::IntegrityFailed)?;
    } else {
        ensure_valid(state.version > 0, "principal version")?;
        ensure_valid(state.updated_at > 0, "principal updated_at")?;
    }

    ensure(!paused, Error::Unavailable("user home paused".into()))?;
    if current.is_none() {
        ensure(
            count(records_migrated) < limits.max_publications,
            Error::QuotaExceeded,
        )?;
    }
    if limits.min_liquid_cycles > 0 {
        ensure(
            ic_cdk::api::canister_liquid_cycle_balance() >= limits.min_liquid_cycles,
            Error::Unavailable("low liquid cycles".into()),
        )?;
    }
    ensure(
        state.controllers.len() <= MAX_CONTROLLER_RECORDS
            && state.metadata.len() <= MAX_METADATA_BYTES,
        Error::QuotaExceeded,
    )?;

    let document = agent::render_principal_document(&init, &account_id, &state)?;
    ensure(
        document.len() <= agent::MAX_PRINCIPAL_DOCUMENT_BYTES,
        Error::QuotaExceeded,
    )?;
    let state_digest = digest("dmsg/principal-state/v1", &state);
    let document_digest = sha256(&document);
    save(
        &account_id,
        home_idx,
        state.version,
        state.updated_at,
        state_digest,
        document_digest,
        &document,
        records_migrated,
    );
    Ok(Publication {
        principal_id: agent::principal_id(&init.principal_origin, &account_id),
        home_user: caller,
        version: state.version,
        updated_at: state.updated_at,
        document_digest,
    })
}

/// Schema 6 hashed the four original state fields. Only an exactly empty
/// metadata default may replay that digest; edited metadata needs a new version.
fn matches_legacy_state(expected: &Hash, state: &PrincipalState) -> bool {
    #[derive(serde::Serialize)]
    struct LegacyState<'a> {
        principal_type: &'a PrincipalType,
        controllers: &'a [HostedController],
        version: u64,
        updated_at: u64,
    }
    state.metadata.as_ref() == b"{}"
        && *expected
            == digest(
                "dmsg/principal-state/v1",
                &LegacyState {
                    principal_type: &state.principal_type,
                    controllers: &state.controllers,
                    version: state.version,
                    updated_at: state.updated_at,
                },
            )
}

#[ic_cdk::query(guard = "guard_account_arg")]
fn get_publication(account_id: AccountId) -> DirResult<Publication> {
    with_config(|cached| {
        let meta = load_meta(
            &account_id,
            &cached.config.init.user_homes,
            cached.config.records_migrated,
        )
        .ok_or(Error::NotFound)?;
        Ok(publication(
            &account_id,
            &cached.config.init.principal_origin,
            &meta,
        ))
    })
}

#[ic_cdk::query(guard = "guard_account_arg")]
fn principal_document(account_id: AccountId) -> DirResult<CertifiedBatch> {
    principal_documents_inner(&[account_id])
}

/// Certified batch query for up to 64 accounts within `MAX_CERTIFIED_RESPONSE_BYTES` (256 KiB).
#[ic_cdk::query(guard = "guard_batch_arg")]
fn principal_documents(account_ids: Vec<AccountId>) -> DirResult<CertifiedBatch> {
    principal_documents_inner(&account_ids)
}

fn principal_documents_inner(account_ids: &[AccountId]) -> DirResult<CertifiedBatch> {
    let (records_migrated, doc_backfill_active) = with_config(|cached| {
        (
            cached.config.records_migrated,
            cached.config.doc_backfill_active,
        )
    });
    ensure(!doc_backfill_active, Error::Pending)?;
    http::document_batches(ic_cdk::api::canister_self(), account_ids, |id| {
        load_document(id, records_migrated).map(|(doc, _)| doc)
    })
}

#[ic_cdk::query(guard = "guard_empty_arg")]
fn directory_config() -> DirectoryInit {
    with_config(|cached| cached.config.init.clone())
}

/// Active governance policy, paused user homes, and background maintenance flags.
#[ic_cdk::query(guard = "guard_empty_arg")]
fn directory_policy() -> DirectoryPolicy {
    with_config(|cached| DirectoryPolicy {
        schema: cached.config.schema,
        limits: cached.config.limits.clone(),
        paused_homes: cached.config.paused_homes.clone(),
        migration_pending: cached.config.migration_pending(),
        recertification_pending: cached.config.http_recertify_active,
    })
}

/// Published accounts, stable/Wasm pages, compression ratio counters, and cycles.
#[ic_cdk::query(guard = "guard_empty_arg")]
fn directory_stats() -> DirectoryStats {
    with_config(|cached| {
        let records_migrated = cached.config.records_migrated;
        let counters = blob_counters();
        DirectoryStats {
            publications: count(records_migrated),
            max_publications: cached.config.limits.max_publications,
            paused_homes: cached.config.paused_homes.len() as u32,
            stable_pages: ic_cdk::api::stable_size(),
            wasm_pages: wasm_memory_pages(),
            cycles: ic_cdk::api::canister_cycle_balance(),
            liquid_cycles: ic_cdk::api::canister_liquid_cycle_balance(),
            legacy_records: legacy_record_count(records_migrated),
            compressed_documents: counters.compressed_documents,
            raw_document_bytes: counters.raw_document_bytes,
            stored_document_bytes: counters.stored_document_bytes,
            http_cert_pages: http::http_cert_pages(),
            doc_cert_pages: http::doc_cert_pages(),
            blob_pages: v2_record_pages(),
            migration_pending: cached.config.migration_pending(),
            recertification_pending: cached.config.http_recertify_active,
        }
    })
}

#[ic_cdk::query(hidden = true, guard = "guard_http_arg")]
fn http_request(request: HttpRequest<'static>) -> HttpResponse<'static> {
    with_config(|cached| {
        let records_migrated = cached.config.records_migrated;
        http::serve(
            &request,
            &cached.domains_cert,
            |id| load_document(id, records_migrated),
            |id| load_document_digest(id, records_migrated),
        )
    })
}

#[cfg(test)]
mod migration_tests {
    use super::*;

    #[test]
    fn legacy_replay_requires_every_original_field_and_empty_metadata() {
        let mut state = PrincipalState {
            principal_type: PrincipalType::Person,
            metadata: b"{}".to_vec().into(),
            controllers: vec![],
            version: 4,
            updated_at: 123,
        };
        let cbor2::Value::Map(mut fields) =
            cbor2::from_slice(&dmsg_protocol::canonical(&state)).unwrap()
        else {
            panic!("state map")
        };
        fields.retain(|(key, _)| key != &cbor2::Value::Text("metadata".into()));
        let old = digest("dmsg/principal-state/v1", &cbor2::Value::Map(fields));
        assert!(matches_legacy_state(&old, &state));
        state.metadata = br#"{"name":"Changed"}"#.to_vec().into();
        assert!(!matches_legacy_state(&old, &state));
        state.metadata = b"{}".to_vec().into();
        state.updated_at += 1;
        assert!(!matches_legacy_state(&old, &state));
        state.updated_at -= 1;
        state.principal_type = PrincipalType::Team;
        assert!(!matches_legacy_state(&old, &state));
    }

    #[test]
    fn check_domains_accepts_origin_with_explicit_port() {
        let init = DirectoryInit {
            environment: dmsg_types::Environment::Local,
            issuer_namespace: "https://dmsg.test/u/".into(),
            user_homes: vec![Principal::from_slice(&[1])],
            principal_origin: "https://id.dmsg.test:8443".into(),
            controller_source: "https://dmsg.test".into(),
            delegation_service: "https://api.dmsg.test".into(),
            profile_url_prefix: "https://dmsg.test/".into(),
            custom_domains: vec!["id.dmsg.test".into()],
            governance: Principal::from_slice(&[9]),
        };
        check_domains(&init, &init.custom_domains).unwrap();
        assert!(check_domains(&init, &["other.dmsg.test".into()]).is_err());
    }
}
