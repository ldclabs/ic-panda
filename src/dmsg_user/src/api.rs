use crate::{account, execution, pqc, principal, recovery, state::*, store::*, xid};
use candid::Principal;
use dmsg_protocol::*;
use dmsg_runtime::admin::{self, Validation, validation};
use dmsg_runtime::storage::MapExt;
use dmsg_runtime::{self as stable};
use dmsg_types::{agent::*, billing::*, cose::*, handle::*, user::*, *};
use ic_auth_types::XidGenerator;
use serde_bytes::ByteBuf;
use std::time::Duration;

fn now() -> u64 {
    nanos_to_millis(ic_cdk::api::time())
}

fn own(id: &AccountId, caller: Principal) -> Result<AccountState> {
    let s = load(id)?;
    ensure(s.auth_bindings.contains(&caller), Error::AuthRequired)?;
    Ok(s)
}

const POST_UPGRADE_CERT_MIGRATE_LEAVES: usize = 1_024;
const TIMER_CERT_MIGRATE_LEAVES: usize = 2_048;

/// Resume online migration from legacy `CertMap` (`memory(9..=10)`) to
/// `CompactCertMap` (`memory(14..=16)`) in bounded timer batches until ready.
fn ensure_cert_migration() {
    if with_config(|cfg| cfg.cert_migration == CertMigration::Ready) {
        return;
    }
    ic_cdk_timers::set_timer(Duration::ZERO, async {
        step_cert_migration_timer();
    });
}

fn step_cert_migration_timer() {
    let mut cfg = config();
    if cfg.cert_migration == CertMigration::Ready {
        return;
    }
    let next = CERT.with_borrow_mut(|c| c.step_migration(TIMER_CERT_MIGRATE_LEAVES));
    cfg.cert_migration = next;
    save_config(&cfg);
    if cfg.cert_migration == CertMigration::Ready {
        CERT.with_borrow(|c| c.publish());
    } else {
        ic_cdk_timers::set_timer(Duration::ZERO, async {
            step_cert_migration_timer();
        });
    }
}

/// Generate the master secret behind device unlock secrets once, in a timer
/// after installation. Upgrades keep it; a failed draw retries.
fn ensure_master_secret() {
    if with_config(|cfg| cfg.master_secret.is_some()) {
        return;
    }
    ic_cdk_timers::set_timer(Duration::ZERO, draw_master_secret());
}

async fn draw_master_secret() {
    let drawn = ic_cdk_management_canister::raw_rand().await;
    let mut cfg = config();
    if cfg.master_secret.is_some() {
        return;
    }
    match drawn
        .ok()
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
    {
        Some(bytes) => {
            cfg.master_secret = Some(Hash::new(bytes));
            save_config(&cfg);
        }
        None => {
            ic_cdk_timers::set_timer(Duration::from_secs(10), draw_master_secret());
        }
    }
}

#[ic_cdk::init]
fn init(args: UserInit) {
    validate_namespace(&args.issuer_namespace).expect("identity namespace");
    let allocator_namespace_digest = dmsg_protocol::agent::account_allocator_digest(
        &args.environment,
        &args.issuer_namespace,
        ic_cdk::api::canister_self(),
    );
    let allocator = XidGenerator::new(
        allocator_namespace_digest[..5]
            .try_into()
            .expect("five bytes"),
    );
    for p in [
        args.home_cose,
        args.handle_canister,
        args.commerce_canister,
        args.membership_canister,
        args.directory_canister,
        args.governance,
    ] {
        authenticated(p).expect("configured canister");
    }
    dmsg_protocol::agent::validate_principal_origin(&args.principal_origin)
        .expect("principal origin");
    check_limits(args.max_accounts, args.daily_new_accounts).expect("hard limits");
    check_admission_key(args.admission_key.as_ref()).expect("admission key");
    save_config(&Config {
        schema: STABLE_SCHEMA,
        init: args,
        allocator,
        allocator_namespace_digest,
        day: 0,
        created_today: 0,
        master_secret: None,
        execution_months: Vec::new(),
        cert_migration: CertMigration::Ready,
        store_pq_blobs: true,
    });
    CERT.with_borrow(|c| c.publish());
    ensure_master_secret();
}

#[ic_cdk::post_upgrade]
fn post_upgrade() {
    #[cfg(target_arch = "wasm32")]
    invalidate_config_cache();
    let mut cfg = config();
    assert!(
        matches!(cfg.schema, 14..=STABLE_SCHEMA),
        "unsupported user stable schema {}",
        cfg.schema,
    );
    xid::validate(
        &cfg.allocator,
        cfg.allocator_namespace_digest,
        &cfg.init.environment,
        &cfg.init.issuer_namespace,
        ic_cdk::api::canister_self(),
    )
    .expect("immutable allocator");
    CERT.with_borrow_mut(|c| c.resume(cfg.cert_migration.clone(), memory(9), memory(10)));
    let mut dirty = cfg.schema < STABLE_SCHEMA;
    if cfg.cert_migration != CertMigration::Ready {
        let next = CERT.with_borrow_mut(|c| c.step_migration(POST_UPGRADE_CERT_MIGRATE_LEAVES));
        if next != cfg.cert_migration {
            cfg.cert_migration = next;
            dirty = true;
        }
    }
    if dirty {
        // The certification bytes are unchanged. Old principal records
        // acquire empty metadata (14), old accounts no approval keys and no
        // hardware policy (15) and no successions (16), in their stable
        // decoders; the new schema keeps an older module from dropping
        // those fields. Schema 18 adds an optional recovery policy; absent
        // values retain schema-4 certification and enabled legacy recovery.
        // Schema 19 adds separate stable tables (`PQ_ACCOUNTS`, `DEVICE_PQ_KEYS`)
        // and the independent certified leaf `pq/<account>` without altering
        // existing `ACCOUNTS` records or `SecuritySnapshot` (schema 4/5).
        // Schema 20 adds optional ML-DSA-65 signing key fields on `DEVICE_PQ_KEYS`
        // and optional schema-3 hybrid attestation bindings on `EXECUTIONS`.
        // Schema 21 adds optional cached digests (`pq_keys_root`, `offline_recovery_digest`)
        // on `PQ_ACCOUNTS`, consumed admission-ticket replay protection (`memory(13)`),
        // and moves the transient hourly remote-call tracker (`memory(3)`) to heap.
        // Schema 22 migrates certification smoothly to `CompactCertMap` (`memory(14..=16)`,
        // dropping the duplicate `leaves` B-tree), lazily writes compact `AccountState`
        // and `DEVICE_PQ_KEYS` rows while decoding all schema 14..=21 rows unchanged,
        // caches inline PQ `commitments` on `PQ_ACCOUNTS`, and initializes fresh canisters
        // with 256-page (16 MiB) `MemoryManager` buckets (512 GiB cap).
        // Schema 23 adds governance-controlled `store_pq_blobs` (defaults to true for
        // smooth rollout), `prune_device_pq_blobs` (backfilling inline commitments before
        // removing `DEVICE_PQ_KEYS` rows), and optional `pq_signing_pub` on hybrid attestations.
        cfg.schema = STABLE_SCHEMA;
        save_config(&cfg);
    }
    // Certification nodes persist in stable memory; only the root is republished.
    CERT.with_borrow(|c| c.publish());
    ensure_cert_migration();
    ensure_master_secret();
    #[cfg(target_arch = "wasm32")]
    ic_cdk::println!(
        "dmsg_user upgrade: instructions={} wasm_memory_bytes={}",
        ic_cdk::api::performance_counter(0),
        core::arch::wasm32::memory_size(0) * 65_536,
    );
}

fn check_limits(max_accounts: u64, daily_new_accounts: u32) -> Result<()> {
    ensure_valid(
        (1..=MAX_HOME_ACCOUNTS).contains(&max_accounts)
            && (1..=100_000).contains(&daily_new_accounts),
        "account limits",
    )
}

fn check_admission_key(key: Option<&Hash>) -> Result<()> {
    key.map_or(Ok(()), |k| validate_ed25519_key(k.as_slice()))
}

/// Refuse, before execution, ingress that the method would reject: explicit
/// update allowlist (rejects replicated ingress calls to query methods and
/// unknown methods), bounded argument sizes, admission-ticket & replay check
/// for account creation, pending-binding check for `accept_auth_binding`,
/// `AUTH` membership for owned account updates, and admin/governance guards
/// for maintenance and administrative methods.
#[ic_cdk::inspect_message]
fn inspect_message() {
    const MAX_LARGE_ARG: usize = 96 * 1024;
    const MAX_EXTERNAL_ARG: usize = MAX_PAYLOAD + 8 * 1024;
    let caller = ic_cdk::api::msg_caller();
    let args = ic_cdk::api::msg_arg_data();
    let method = ic_cdk::api::msg_method_name();
    let allowed = with_config(|cfg| {
        let init = &cfg.init;
        let is_admin = || admin::check_admin(caller, init.governance).is_ok();
        let is_bound = || {
            authenticated(caller).is_ok() && AUTH.with_borrow(|t| t.contains(caller.as_slice()))
        };
        match method.as_str() {
            "consume_handle_authorization" | "consume_handle_transfer_authorizations" => {
                args.len() <= 4 * 1024 && caller == init.handle_canister
            }
            "verify_application_authorization" | "authorize_product_billing" => {
                args.len() <= MAX_EXTERNAL_ARG
                    && (caller == init.commerce_canister || caller == init.membership_canister)
            }
            // Only a registered product adapter, always a canister, calls it.
            "verify_product_account" => false,
            "admin_set_account_limits" | "admin_set_admission_key" | "admin_set_pq_blob_storage" => {
                args.len() <= 256 && is_admin()
            }
            "prune_executions" | "prune_external_approvals" | "prune_device_pq_blobs" => {
                args.len() <= 256 && is_admin()
            }
            "publish_principal" => {
                args.len() <= 256
                    && candid::decode_one::<AccountId>(&args).is_ok_and(|id| {
                        (is_admin()
                            || (authenticated(caller).is_ok()
                                && AUTH.with_borrow(|t| t.load(caller.as_slice())) == Some(id)))
                            && !principal::is_publishing(&id)
                    })
            }
            "create_account" => {
                if args.len() > 8 * 1024 || authenticated(caller).is_err() {
                    return false;
                }
                if AUTH.with_borrow(|t| t.contains(caller.as_slice())) {
                    return true;
                }
                let at = now();
                let created_today = if at / DAY > cfg.day {
                    0
                } else {
                    cfg.created_today
                };
                if ACCOUNTS.with_borrow(|t| t.len()) >= init.max_accounts
                    || created_today >= init.daily_new_accounts
                {
                    return false;
                }
                let Ok(input) = candid::decode_one::<CreateAccount>(&args) else {
                    return false;
                };
                if account::check_admission(
                    init.admission_key.as_ref(),
                    ic_cdk::api::canister_self(),
                    caller,
                    input.admission.as_ref(),
                    at,
                )
                .is_err()
                {
                    return false;
                }
                if let (Some(key), Some(ticket)) =
                    (init.admission_key.as_ref(), input.admission.as_ref())
                    && is_admission_consumed(key, caller, ticket.expires_at)
                {
                    return false;
                }
                true
            }
            "accept_auth_binding" => {
                if args.len() > 256 || authenticated(caller).is_err() {
                    return false;
                }
                let Ok((account_id, nonce)) = candid::decode_args::<(AccountId, Hash)>(&args)
                else {
                    return false;
                };
                let Ok(s) = load(&account_id) else {
                    return false;
                };
                if s.auth_bindings.contains(&caller) {
                    return true;
                }
                let at = now();
                AUTH.with_borrow(|t| !t.contains(caller.as_slice()))
                    && s.pending_bindings
                        .iter()
                        .any(|b| b.principal == caller && b.nonce == nonce && at < b.expires_at)
            }
            "mutate_account" | "attest" | "attest_app_action" => {
                args.len() <= MAX_LARGE_ARG && is_bound()
            }
            "inspect_app_action" => args.len() <= 64 * 1024 && is_bound(),
            "derive_root" | "request_recovery" => args.len() <= 4 * 1024 && is_bound(),
            "reconcile_execution" | "complete_recovery" | "refresh_execution_entitlement" => {
                args.len() <= 256 && is_bound()
            }
            "approve_authentication" | "approve_application" => {
                args.len() <= MAX_EXTERNAL_ARG && is_bound()
            }
            // Reject replicated ingress calls to all query methods and unknown methods.
            _ => false,
        }
    });
    if allowed {
        ic_cdk::api::accept_message();
    }
}

/// Set the account capacity and the daily new-account quota. A capacity below
/// the current count only stops new accounts.
#[ic_cdk::update]
fn admin_set_account_limits(max_accounts: u64, daily_new_accounts: u32) -> Result<()> {
    let mut cfg = config();
    admin::check_admin(ic_cdk::api::msg_caller(), cfg.init.governance)?;
    check_limits(max_accounts, daily_new_accounts)?;
    cfg.init.max_accounts = max_accounts;
    cfg.init.daily_new_accounts = daily_new_accounts;
    save_config(&cfg);
    Ok(())
}

#[ic_cdk::query]
fn validate_admin_set_account_limits(max_accounts: u64, daily_new_accounts: u32) -> Validation {
    let init = config().init;
    validation(check_limits(max_accounts, daily_new_accounts).map(|()| {
        format!(
            "Set account limits to {max_accounts} accounts and {daily_new_accounts} new accounts per day (currently {} and {}; existing accounts: {}).{}",
            init.max_accounts,
            init.daily_new_accounts,
            ACCOUNTS.with_borrow(|t| t.len()),
            admin::unchanged(
                (init.max_accounts, init.daily_new_accounts) != (max_accounts, daily_new_accounts),
                "Same limits",
            ),
        )
    }))
}

/// Set or clear the Ed25519 key whose tickets admit new accounts. Clearing it
/// admits any authenticated caller, within the account limits.
#[ic_cdk::update]
fn admin_set_admission_key(key: Option<Hash>) -> Result<()> {
    let mut cfg = config();
    admin::check_admin(ic_cdk::api::msg_caller(), cfg.init.governance)?;
    check_admission_key(key.as_ref())?;
    cfg.init.admission_key = key;
    save_config(&cfg);
    Ok(())
}

#[ic_cdk::query]
fn validate_admin_set_admission_key(key: Option<Hash>) -> Validation {
    let current = config().init.admission_key;
    let show = |k: &Option<Hash>| {
        k.as_ref().map_or("none (open admission)".to_string(), |k| {
            admin::hex(k.as_slice())
        })
    };
    validation(check_admission_key(key.as_ref()).map(|()| {
        format!(
            "Set the account admission key to {} (currently {}).{}",
            show(&key),
            show(&current),
            admin::unchanged(current != key, "Same key"),
        )
    }))
}

/// Control whether newly registered raw device PQ public keys are stored on-chain
/// in `DEVICE_PQ_KEYS`. Disable only after off-chain PQ key blob distribution and
/// dual-read clients are live; commitments and certification are always retained.
#[ic_cdk::update]
fn admin_set_pq_blob_storage(enabled: bool) -> Result<()> {
    let mut cfg = config();
    admin::check_admin(ic_cdk::api::msg_caller(), cfg.init.governance)?;
    cfg.store_pq_blobs = enabled;
    save_config(&cfg);
    Ok(())
}

#[ic_cdk::query]
fn validate_admin_set_pq_blob_storage(enabled: bool) -> Validation {
    let current = with_config(|cfg| cfg.store_pq_blobs);
    let label = |flag: bool| {
        if flag {
            "enabled (on-chain blobs)"
        } else {
            "disabled (no new raw rows)"
        }
    };
    validation(Ok(format!(
        "Set on-chain device PQ public-key blob storage to {} (currently {}).{}",
        label(enabled),
        label(current),
        admin::unchanged(current != enabled, "Same setting"),
    )))
}

/// Whether newly enrolled devices get an on-chain raw PQ key row. Existing rows remain until pruned.
#[ic_cdk::query]
fn pq_blob_storage_enabled() -> bool {
    with_config(|cfg| cfg.store_pq_blobs)
}

/// Preview up to 64 retained device PQ key rows after the exclusive cursor.
/// Governance or a controller verifies their immutable off-chain copies before pruning.
#[ic_cdk::query]
fn preview_device_pq_blobs(after: ByteBuf) -> Result<DevicePqBlobPage> {
    with_config(|cfg| admin::check_admin(ic_cdk::api::msg_caller(), cfg.init.governance))?;
    Ok(pqc::device_pq_blob_page(after.into_vec()))
}

/// Prune the previewed page only after its off-chain copies have been verified.
/// Returns `Err(Error::Forbidden)` when called by a non-admin or while on-chain
/// PQ blob storage is still enabled, and `Err(Error::VersionConflict)` when a
/// nonempty page's confirmation is missing or stale. Continue from the returned
/// cursor until `Ok(None)`.
#[ic_cdk::update]
fn prune_device_pq_blobs(after: ByteBuf, confirmation: Option<Hash>) -> Result<Option<ByteBuf>> {
    let (governance, store_pq_blobs) = with_config(|cfg| (cfg.init.governance, cfg.store_pq_blobs));
    admin::check_admin(ic_cdk::api::msg_caller(), governance)?;
    ensure(!store_pq_blobs, Error::Forbidden)?;
    Ok(pqc::prune_device_pq_blobs(after.into_vec(), confirmation)?.map(Into::into))
}

/// Installed configuration with the current account limits. Services check it
/// before they list this home with `admin_add_user_home`.
#[ic_cdk::query]
fn user_config() -> UserInit {
    config().init
}

/// Account count, capacity, today's admissions, unlock readiness, stable
/// pages, the cycle balance and monthly formal-execution totals.
#[ic_cdk::query]
fn user_stats() -> UserStats {
    let cfg = config();
    let day = now() / DAY;
    UserStats {
        accounts: ACCOUNTS.with_borrow(|t| t.len()),
        max_accounts: cfg.init.max_accounts,
        day,
        created_today: if cfg.day == day { cfg.created_today } else { 0 },
        daily_new_accounts: cfg.init.daily_new_accounts,
        unlock_ready: cfg.master_secret.is_some(),
        stable_pages: ic_cdk::api::stable_size(),
        cycles: ic_cdk::api::canister_cycle_balance(),
        execution_months: cfg.execution_months,
    }
}

#[ic_cdk::update]
fn create_account(input: CreateAccount) -> Result<AccountId> {
    let canister_id = ic_cdk::api::canister_self();
    let who = ic_cdk::api::msg_caller();
    authenticated(who)?;
    let mut cfg = config();
    // RemoveAuth and completed recovery delete their routes, so an existing
    // route is a current binding.
    if let Some(id) = AUTH.with_borrow(|t| t.load(who.as_slice())) {
        return Ok(id);
    }
    let now = now();
    account::check_admission(
        cfg.init.admission_key.as_ref(),
        canister_id,
        who,
        input.admission.as_ref(),
        now,
    )?;
    if let (Some(key), Some(ticket)) = (cfg.init.admission_key.as_ref(), input.admission.as_ref()) {
        ensure(
            !is_admission_consumed(key, who, ticket.expires_at),
            Error::IdempotencyConflict,
        )?;
    }
    ensure(
        ACCOUNTS.with_borrow(|t| t.len()) < cfg.init.max_accounts,
        Error::QuotaExceeded,
    )?;
    if now / DAY > cfg.day {
        cfg.day = now / DAY;
        cfg.created_today = 0;
    }
    ensure(
        cfg.created_today < cfg.init.daily_new_accounts,
        Error::QuotaExceeded,
    )?;
    let (id, allocator) = cfg
        .allocator
        .allocate(now / SECOND)
        .map_err(xid::allocation_error)?;
    ensure(
        !ACCOUNTS.with_borrow(|t| t.contains(id.as_slice())),
        Error::IdGeneratorStateConflict,
    )?;
    ensure(!id.is_empty(), Error::IdGeneratorStateConflict)?;
    let account = account::create(canister_id, cfg.init.home_cose, id, who, &input, now)?;
    cfg.created_today = cfg
        .created_today
        .checked_add(1)
        .ok_or(Error::QuotaExceeded)?;
    cfg.allocator = allocator;
    // All fallible validation precedes these writes; one IC message commits all writes.
    if let (Some(key), Some(ticket)) = (cfg.init.admission_key.as_ref(), input.admission.as_ref()) {
        record_admission_consumed(key, who, ticket.expires_at, now);
    }
    save_with_cert(&account, false, None);
    AUTH.with_borrow_mut(|t| t.put(who.as_slice(), &id));
    save_config(&cfg);
    Ok(id)
}

/// The secret a bound login fetches to unlock one device's local store. It is
/// refused for revoked devices, so revocation also locks the device's copy,
/// and for a device whose successor joined seven days ago.
#[ic_cdk::query]
fn unlock_secret(account_id: AccountId, device_id: Hash) -> Result<Hash> {
    let s = own(&account_id, ic_cdk::api::msg_caller())?;
    account::unlockable(&s, &device_id, now())?;
    with_config(|cfg| crate::store::unlock_secret(cfg, &account_id, &device_id))
}

/// A new login accepts the binding an administrator approved for it with the
/// nonce of its own request. Retrying after success returns Ok.
#[ic_cdk::update]
fn accept_auth_binding(account_id: AccountId, nonce: Hash) -> Result<()> {
    let caller = ic_cdk::api::msg_caller();
    authenticated(caller)?;
    let mut s = load(&account_id)?;
    if s.auth_bindings.contains(&caller) {
        return Ok(());
    }
    // A login routes to at most one account of this home.
    ensure(
        AUTH.with_borrow(|t| !t.contains(caller.as_slice())),
        Error::IdempotencyConflict,
    )?;
    account::accept_binding(&mut s, caller, nonce, now())?;
    AUTH.with_borrow_mut(|t| t.put(caller.as_slice(), &account_id));
    save(&s);
    Ok(())
}

#[ic_cdk::update]
async fn mutate_account(input: AccountMutation) -> Result<OperationReceipt> {
    let caller = ic_cdk::api::msg_caller();
    let mut at = now();
    if principal::is_command(&input.command) {
        let receipt = commit_principal(&input, caller, at)?;
        // A failed or unknown publication is retried by publish_principal.
        let _ = principal::publish(input.account_id).await;
        return Ok(receipt);
    }
    let mut s = load(&input.account_id)?;
    let mut plan = PlanId::Free;
    let mut verified_approval = None;
    if matches!(input.command, AccountCommand::AddDevice { .. })
        && s.devices
            .values()
            .filter(|d| d.revoked_at.is_none())
            .count()
            >= plan.device_limit()
    {
        // Reject unauthorized calls before spending cycles on commerce, and
        // return committed retries even after expiry, downgrade or an outage.
        match account::authorize_mutation(&s, caller, &input, at)? {
            account::Authorized::Replay(receipt) => return Ok(receipt),
            account::Authorized::Fresh(_, verified) => verified_approval = Some(verified),
        }
        admit_call(&input.account_id, at)?;
        (plan, at) = crate::commerce::device_plan(s.home_user, &input.account_id).await?;
        // The call may have raced a revocation, recovery or another enrollment.
        // apply rechecks the fresh account, approval, version and device count.
        s = load(&input.account_id)?;
    }
    let replay = s
        .operations
        .iter()
        .any(|r| r.id == input.approval.request_id);
    let uses_pq = !replay && pqc::command_uses_pq(&input.command);
    let before_epoch = s.security_epoch;
    let before_root_gen = s.current_root.as_ref().map_or(0, |r| r.generation);
    let (handle_canister, store_pq_blobs) =
        with_config(|cfg| (cfg.init.handle_canister, cfg.store_pq_blobs));
    let before_pq = if uses_pq {
        pqc::load_context_for_command(&s, &input.command)
    } else {
        pqc::PqContext::default()
    };
    let mut after_pq = before_pq.clone();
    let r = account::apply_with_pq_cached(
        &mut s,
        &mut after_pq,
        caller,
        &input,
        at,
        handle_canister,
        &plan,
        verified_approval.as_ref(),
    )?;
    if replay {
        return Ok(r);
    }
    if let AccountCommand::RemoveAuth { principal } = input.command {
        AUTH.with_borrow_mut(|t| t.delete(principal.as_slice()));
    }
    let after_root_gen = s.current_root.as_ref().map_or(0, |r| r.generation);
    let pq_header_changed = s.security_epoch != before_epoch || after_root_gen != before_root_gen;
    if uses_pq {
        let pq_changed =
            pqc::persist_context_with_blobs(&s, &before_pq, &mut after_pq, store_pq_blobs);
        let pq_snapshot = if pq_changed || pq_header_changed {
            after_pq.state.as_ref().map(|pq| {
                let root = pq
                    .pq_keys_root
                    .unwrap_or_else(|| pq_keys_root(&after_pq.active_commitments(&s)));
                pqc::build_snapshot_with_root(&s, pq, root)
            })
        } else {
            None
        };
        save_with_cert(&s, false, pq_snapshot.as_ref());
    } else if pq_header_changed {
        save(&s);
    } else {
        save_with_cert(&s, false, None);
    }
    Ok(r)
}

/// Commit one principal command and its account receipt in this message.
fn commit_principal(
    input: &AccountMutation,
    caller: Principal,
    at: u64,
) -> Result<OperationReceipt> {
    let mut s = load(&input.account_id)?;
    let mut p = principal::load(&input.account_id);
    let replay = s
        .operations
        .iter()
        .any(|r| r.id == input.approval.request_id);
    let receipt = principal::apply(&mut s, &mut p, caller, input, at)?;
    if !replay {
        principal::save(&input.account_id, p.as_ref().expect("applied principal"));
        // Principal commands do not alter security_epoch, content_root_generation, or PQ state.
        save_with_cert(&s, false, None);
    }
    Ok(receipt)
}

/// Push the account's current principal state to the directory. Idempotent and
/// never rolls the document back.
#[ic_cdk::update]
async fn publish_principal(account_id: AccountId) -> Result<u64> {
    let caller = ic_cdk::api::msg_caller();
    let governance = with_config(|cfg| cfg.init.governance);
    let is_admin = admin::check_admin(caller, governance).is_ok();
    if !is_admin {
        own(&account_id, caller)?;
        if principal::needs_publish(&account_id) {
            admit_call(&account_id, now())?;
        }
    }
    principal::publish(account_id).await
}

/// Public principal state and publication progress.
#[ic_cdk::query]
fn get_principal(account_id: AccountId) -> Result<PrincipalInfo> {
    let p = principal::load(&account_id).ok_or(Error::NotFound)?;
    Ok(principal::info(&account_id, p))
}

#[ic_cdk::update]
fn consume_handle_authorization(intent: HandleIntent) -> Result<()> {
    let caller = ic_cdk::api::msg_caller();
    ensure(
        with_config(|cfg| caller == cfg.init.handle_canister),
        Error::Forbidden,
    )?;
    check_handle_authorization(&intent, caller, now())
}

#[ic_cdk::update]
fn consume_handle_transfer_authorizations(from: HandleIntent, accept: HandleIntent) -> Result<()> {
    let caller = ic_cdk::api::msg_caller();
    ensure(
        with_config(|cfg| caller == cfg.init.handle_canister),
        Error::Forbidden,
    )?;
    let at = now();
    check_handle_authorization(&from, caller, at)?;
    check_handle_authorization(&accept, caller, at)
}

/// When the account's authorization of the name operation `op_id` expires,
/// if it is still live: either side of a transfer reads whether the other has
/// authorized its side. The handle canister checks the intent itself.
#[ic_cdk::query]
fn get_handle_authorization(account_id: AccountId, op_id: Hash) -> Result<Option<u64>> {
    let at = now();
    let s = load(&account_id)?;
    Ok(s.handle_authorizations
        .get(&op_id)
        .map(|a| a.expires_at)
        .filter(|expires_at| at < *expires_at))
}

fn check_handle_authorization(intent: &HandleIntent, caller: Principal, at: u64) -> Result<()> {
    ensure(intent.handle_canister == caller, Error::Forbidden)?;
    let s = load(&intent.account_id)?;
    let a = s
        .handle_authorizations
        .get(&intent.op_id)
        .ok_or(Error::NotFound)?;
    ensure(&a.intent == intent, Error::IdempotencyConflict)?;
    ensure(at < a.expires_at, Error::Expired)?;
    // Permission was linearized when the device authorized this exact intent.
    // The handle canister deduplicates the operation; revalidation is read-only.
    Ok(())
}

/// Record a device-signed document statement and certify its receipt.
/// Application actions use `attest_app_action`.
#[ic_cdk::update]
async fn attest(input: AttestRequest) -> Result<SignedArtifact> {
    ensure(
        !matches!(input.statement.content, StatementContent::AppAction(_)),
        Error::UnsupportedProtocol,
    )?;
    attest_statement(
        input.account_id,
        input.statement,
        input.origin,
        input.signature,
        input.pq_signature,
        input.pq_signing_pub,
        input.approval,
        None,
    )
    .await
}

#[ic_cdk::update]
async fn inspect_app_action(
    account_id: AccountId,
    action: dmsg_types::app_action::AppAction,
) -> Result<()> {
    let caller = ic_cdk::api::msg_caller();
    let account = own(&account_id, caller)?;
    ensure(!account.sensitive_policy.frozen, Error::Locked)?;
    crate::external::authorize_action(&account_id, &action, now()).await?;
    let account = own(&account_id, caller)?;
    ensure(!account.sensitive_policy.frozen, Error::Locked)
}

/// Record a device-signed application action after the registered product
/// authority confirms it, and certify its receipt.
#[ic_cdk::update]
async fn attest_app_action(input: AppActionAttestRequest) -> Result<SignedArtifact> {
    let statement = app_action_statement(&input)?;
    attest_statement(
        input.account_id,
        statement,
        input.action.origin.clone(),
        input.signature,
        input.pq_signature,
        input.pq_signing_pub,
        input.approval,
        Some(input.action),
    )
    .await
}

fn existing_artifact(e: AuthorizedExecution, fingerprint: Hash) -> Result<SignedArtifact> {
    ensure(e.command_digest == fingerprint, Error::IdempotencyConflict)?;
    match e.record {
        ExecutionRecord::Attestation(a) => Ok(a.artifact),
        ExecutionRecord::Derivation { .. } => Err(Error::IdempotencyConflict),
    }
}

#[allow(clippy::too_many_arguments)]
async fn attest_statement(
    account_id: AccountId,
    statement: Statement,
    origin: String,
    signature: Ed25519Signature,
    pq_signature: Option<ByteBuf>,
    pq_signing_pub: Option<ByteBuf>,
    approval: Approval,
    action: Option<dmsg_types::app_action::AppAction>,
) -> Result<SignedArtifact> {
    let caller = ic_cdk::api::msg_caller();
    let mut at = now();
    let mut s = own(&account_id, caller)?;
    ensure(
        pq_signature
            .as_ref()
            .is_none_or(|b| b.len() <= MAX_PAYLOAD)
            && pq_signing_pub
                .as_ref()
                .is_none_or(|b| b.len() <= MAX_PAYLOAD)
            && origin.len() <= MAX_PAYLOAD,
        Error::QuotaExceeded,
    )?;
    let fingerprint = match &pq_signature {
        Some(pq_sig) => digest(
            "dmsg/attest-request/v2",
            &(
                &account_id,
                &statement,
                &origin,
                &signature,
                serde_bytes::Bytes::new(pq_sig.as_slice()),
                &approval,
            ),
        ),
        None => digest(
            "dmsg/attest-request/v1",
            &(&account_id, &statement, &origin, &signature, &approval),
        ),
    };
    if let Some(e) = load_execution(&account_id, &approval.request_id) {
        return existing_artifact(e, fingerprint);
    }
    // Each check rereads configuration and device PQ signing key, as it does the account,
    // while reusing pure signature verification results when the signing keys did not change.
    let check = |s: &AccountState, at: u64, previous: Option<execution::CheckedAttestation>| {
        let committed_sig =
            pqc::device_pq_commitment(&account_id, &approval.device_id).and_then(|c| {
                (c.sig_suite.as_deref() == Some(MLDSA65_SUITE))
                    .then_some(c.sig_digest)
                    .flatten()
            });
        let pq_sig_pub: Option<ByteBuf> = match committed_sig {
            Some(expected_digest) => {
                // Enforce anti-stripping even when raw blobs are pruned off-chain.
                ensure(pq_signature.is_some(), Error::Forbidden)?;
                if let Some(provided) = &pq_signing_pub {
                    ensure(
                        pq_sig_key_digest(MLDSA65_SUITE, provided.as_slice()) == expected_digest,
                        Error::IntegrityFailed,
                    )?;
                    Some(provided.clone())
                } else {
                    let stored = pqc::load_device_pq_key(&account_id, &approval.device_id)
                        .and_then(|e| {
                            (e.sig_suite.as_deref() == Some(MLDSA65_SUITE))
                                .then_some(e.sig_pub)
                                .flatten()
                        })
                        .ok_or_else(|| {
                            invalid("pq_signing_pub is required when device PQ key blobs are off-chain")
                        })?;
                    Some(stored)
                }
            }
            None => {
                ensure(pq_signing_pub.is_none(), Error::Forbidden)?;
                None
            }
        };
        with_config(|cfg| {
            execution::check_attestation_with_cache(
                s,
                caller,
                &account_id,
                &statement,
                &origin,
                &signature,
                pq_signature.as_ref().map(|b| b.as_slice()),
                pq_sig_pub.as_ref().map(|b| b.as_slice()),
                &approval,
                fingerprint,
                at,
                &cfg.init,
                previous,
            )
        })
    };
    let mut checked = check(&s, at, None)?;
    if !crate::commerce::is_current(&account_id, at)? {
        admit_call(&account_id, at)?;
        at = crate::commerce::refresh(&account_id, at).await?;
        s = own(&account_id, caller)?;
        if let Some(e) = load_execution(&account_id, &approval.request_id) {
            return existing_artifact(e, fingerprint);
        }
        checked = check(&s, at, Some(checked))?;
    }
    crate::commerce::check_charge(&account_id, at)?;
    if let Some(action) = &action {
        crate::external::authorize_action(&account_id, action, at).await?;
        at = now();
        s = own(&account_id, caller)?;
        if let Some(e) = load_execution(&account_id, &approval.request_id) {
            return existing_artifact(e, fingerprint);
        }
        checked = check(&s, at, Some(checked))?;
    }
    let e = execution::commit_attestation(
        &mut s,
        &approval,
        origin,
        &signature,
        pq_signature.as_ref().map(|b| b.as_slice()),
        checked,
        fingerprint,
        at,
    )?;
    // All validation precedes writes: the month charge, the record, its
    // certified receipt and the account commit together in this message.
    crate::commerce::charge(&account_id, at)?;
    let (_, pruned_dirty) = prune_account_executions_only(&mut s, at);
    let exec_dirty = save_execution_only(&e);
    save_with_cert(&s, pruned_dirty || exec_dirty, None);
    existing_artifact(e, fingerprint)
}

/// A recovered device's vetKD derivation of the committed root; see
/// `DeriveRootRequest`. Retries with the same request return the stored result;
/// a new approval derives again until the device commits a new root.
#[ic_cdk::update]
async fn derive_root(input: DeriveRootRequest) -> Result<ExecutionResult> {
    let caller = ic_cdk::api::msg_caller();
    let at = now();
    let mut s = own(&input.account_id, caller)?;
    let pq = pqc::load_state(&s.account_id)
        .unwrap_or_else(|| pqc::AccountPqState::default_for(&s));
    ensure(
        s.recovery_enabled.unwrap_or(true)
            && matches!(pq.content_recovery, ContentRecoveryMode::VetKdClassic),
        Error::Forbidden,
    )?;
    let fingerprint = digest("dmsg/derive-request/v1", &input);
    if let Some(e) = load_execution(&input.account_id, &input.approval.request_id) {
        return execute_existing(e, fingerprint, at).await;
    }
    let budget = execution::check_derivation(&s, caller, &input, fingerprint, at)?;
    admit_call(&input.account_id, at)?;
    let e = execution::commit_derivation(&mut s, input, fingerprint, budget, at);
    // All validation precedes writes, with no await until budget, sequence,
    // execution and certification have committed together.
    let (_, pruned_dirty) = prune_account_executions_only(&mut s, at);
    let exec_dirty = save_execution_only(&e);
    save_with_cert(&s, pruned_dirty || exec_dirty, None);
    drop(s);
    let ExecutionRecord::Derivation { grant, .. } = e.record else {
        unreachable!("derivation record")
    };
    dispatch(grant).await
}

async fn execute_existing(
    e: AuthorizedExecution,
    fingerprint: Hash,
    at: u64,
) -> Result<ExecutionResult> {
    ensure(e.command_digest == fingerprint, Error::IdempotencyConflict)?;
    match e.record {
        ExecutionRecord::Derivation { grant, result } => {
            if result.is_terminal() {
                return Ok(result);
            }
            admit_call(&grant.account_id, at)?;
            dispatch(grant).await
        }
        ExecutionRecord::Attestation(_) => Err(Error::IdempotencyConflict),
    }
}

async fn dispatch(grant: ExecutionGrant) -> Result<ExecutionResult> {
    let account_id = grant.account_id;
    let request_id = grant.request_id;
    let response: Result<ExecutionResult> = match stable::call_classified::<
        _,
        Result<ExecutionResult>,
    >(grant.home_cose, "execute", (grant,))
    .await
    {
        Ok(Ok(response)) => Ok(response),
        // A pruned result is historical execution evidence, not nonexecution.
        Ok(Err(Error::ResultExpired)) => Err(Error::ResultExpired),
        // An application error need not have consumed the COSE sequence. Keep
        // the original grant and hold until that service records a terminal result.
        Ok(Err(error)) => {
            return rejected_dispatch(&account_id, &request_id, error);
        }
        Err(stable::CallFailure::NotExecuted) => {
            // Preserve the current state: another dispatch may have completed
            // while this attempt was in flight. An unsent Authorized grant keeps
            // its original sequence so retry can close the COSE slot.
            return rejected_dispatch(
                &account_id,
                &request_id,
                stable::CallFailure::NotExecuted.into(),
            );
        }
        Err(stable::CallFailure::Unknown) => Err(Error::ExecutionUnknown),
    };
    record_response(&account_id, request_id, response)
}

fn rejected_dispatch(
    account_id: &AccountId,
    request_id: &OpId,
    error: Error,
) -> Result<ExecutionResult> {
    let current = load_execution(account_id, request_id).ok_or(Error::ResultExpired)?;
    let ExecutionRecord::Derivation { result, .. } = current.record else {
        return Err(Error::IdempotencyConflict);
    };
    execution::rejected_dispatch_result(result, error)
}

fn record_response(
    account_id: &AccountId,
    request_id: OpId,
    response: Result<ExecutionResult>,
) -> Result<ExecutionResult> {
    // A callback must read the latest record: a concurrent callback may already
    // have completed it, or a later authorization may have evicted it.
    let mut e = load_execution(account_id, &request_id).ok_or(Error::ResultExpired)?;
    let ExecutionRecord::Derivation { result, .. } = &e.record else {
        return Err(Error::IdempotencyConflict);
    };
    if result.is_terminal() {
        return Ok(result.clone());
    }
    let previous = result.clone();
    let result = execution::record_execution_response(&mut e, response);
    if result != previous {
        if result.is_terminal() {
            let ExecutionRecord::Derivation { grant, .. } = &e.record else {
                unreachable!("derivation record")
            };
            let mut s = load(account_id)?;
            execution::settle_budget(&mut s, grant, &result);
            s.execution_expirations
                .insert(request_id, Some(e.retention()));
            // Only the budget and retention index changed, not the security leaf.
            save_account(&s);
        }
        save_execution(&e);
    }
    Ok(result)
}

#[ic_cdk::update]
async fn reconcile_execution(account_id: AccountId, request_id: Hash) -> Result<ExecutionResult> {
    let home_cose = own(&account_id, ic_cdk::api::msg_caller())?.home_cose;
    let e = load_execution(&account_id, &request_id).ok_or(Error::NotFound)?;
    let ExecutionRecord::Derivation { result, .. } = e.record else {
        return Err(Error::UnsupportedProtocol);
    };
    if result.is_terminal() {
        return Ok(result);
    }
    admit_call(&account_id, now())?;
    // A failed query proves nothing about the execution; only COSE's answer is recorded.
    let response: Result<ExecutionResult> =
        stable::call(home_cose, "get_execution", (&account_id, request_id)).await?;
    if response == Err(Error::NotFound) {
        let e = load_execution(&account_id, &request_id).ok_or(Error::ResultExpired)?;
        let digest = e.command_digest;
        return execute_existing(e, digest, now()).await;
    }
    record_response(&account_id, request_id, response)
}

/// Begin a delayed takeover from a bound login: after the account's recovery
/// delay, `complete_recovery` replaces every device and binding with these.
/// Any active device cancels it with `DisputeRecovery`.
#[ic_cdk::update]
fn request_recovery(
    account_id: AccountId,
    request: RecoveryRequest,
    device_proof: ByteBuf,
) -> Result<()> {
    let caller = ic_cdk::api::msg_caller();
    let mut s = load(&account_id)?;
    let pq_ctx = pqc::PqContext {
        state: pqc::load_state(&account_id),
        ..Default::default()
    };
    recovery::begin_recovery_with_pq(&mut s, &pq_ctx, caller, &request, &device_proof, now())?;
    save_with_cert(&s, false, None);
    Ok(())
}

#[ic_cdk::update]
fn complete_recovery(account_id: AccountId, request_id: OpId) -> Result<()> {
    let caller = ic_cdk::api::msg_caller();
    if let Some(id) = AUTH.with_borrow(|t| t.load(caller.as_slice())) {
        ensure(id == account_id, Error::IdempotencyConflict)?;
    }
    let mut s = load(&account_id)?;
    let before_pq = pqc::load_context(&s);
    let mut after_pq = before_pq.clone();
    let Some(removed) =
        recovery::complete_recovery_with_pq(&mut s, &mut after_pq, caller, request_id, now())?
    else {
        return Ok(());
    };
    AUTH.with_borrow_mut(|t| {
        for principal in removed.iter().filter(|p| **p != caller) {
            t.delete(principal.as_slice());
        }
        t.put(caller.as_slice(), &account_id);
    });
    let store_pq_blobs = with_config(|cfg| cfg.store_pq_blobs);
    pqc::persist_context_with_blobs(&s, &before_pq, &mut after_pq, store_pq_blobs);
    let pq_snapshot = after_pq.state.as_ref().map(|pq| {
        let root = pq
            .pq_keys_root
            .unwrap_or_else(|| pq_keys_root(&after_pq.active_commitments(&s)));
        pqc::build_snapshot_with_root(&s, pq, root)
    });
    save_with_cert(&s, false, pq_snapshot.as_ref());
    Ok(())
}

#[ic_cdk::query]
fn get_account(account_id: AccountId) -> Result<AccountInfo> {
    let s = own(&account_id, ic_cdk::api::msg_caller())?;
    Ok(with_config(|cfg| s.info(&cfg.init.issuer_namespace)))
}

#[ic_cdk::query]
fn get_recovery_request(account_id: AccountId) -> Result<Option<PendingRecovery>> {
    recovery::recovery_request(&load(&account_id)?, ic_cdk::api::msg_caller())
}

#[ic_cdk::query]
fn my_account() -> Option<AccountId> {
    AUTH.with_borrow(|t| t.load(ic_cdk::api::msg_caller().as_slice()))
}

#[ic_cdk::query]
fn get_root_ref(account_id: AccountId) -> Result<Option<ContentRootRef>> {
    Ok(own(&account_id, ic_cdk::api::msg_caller())?.current_root)
}

#[ic_cdk::query]
fn get_operation(account_id: AccountId, op_id: Hash) -> Result<OperationReceipt> {
    own(&account_id, ic_cdk::api::msg_caller())?
        .operations
        .into_iter()
        .find(|r| r.id == op_id)
        .ok_or(Error::ResultExpired)
}

#[ic_cdk::query]
fn security_snapshot_batch(accounts: Vec<AccountId>) -> Result<CertifiedBatch> {
    let namespace = with_config(|cfg| cfg.init.issuer_namespace.clone());
    CERT.with_borrow(|c| {
        c.batch(
            ic_cdk::api::canister_self(),
            accounts.into_iter().map(|s| s.to_vec()).collect(),
            |key| {
                let id = AccountId::try_from(key).ok()?;
                load(&id).ok().map(|s| canonical(&s.snapshot(&namespace)))
            },
        )
    })
}

/// Certified batch proving both `<account>` (`SecuritySnapshot`) and
/// `pq/<account>` (`PqSnapshot`, or its certified absence) under a single IC
/// certificate. Accepts at most `MAX_BATCH / 2` (32) accounts per call.
#[ic_cdk::query]
fn security_snapshot_with_pq_batch(accounts: Vec<AccountId>) -> Result<CertifiedBatch> {
    ensure(accounts.len() <= MAX_BATCH / 2, Error::QuotaExceeded)?;
    let namespace = with_config(|cfg| cfg.init.issuer_namespace.clone());
    let mut keys = Vec::with_capacity(accounts.len() * 2);
    for id in accounts {
        keys.push(id.to_vec());
        keys.push(pq_leaf_key(&id));
    }
    // Adjacent keys belong to the same account, so reuse the decoded AccountState.
    let mut last: Option<(AccountId, Option<AccountState>)> = None;
    CERT.with_borrow(|c| {
        c.batch(ic_cdk::api::canister_self(), keys, |key| {
            let (id, is_pq) = if let Ok(id) = AccountId::try_from(key) {
                (id, false)
            } else {
                (AccountId::try_from(key.strip_prefix(b"pq/")?).ok()?, true)
            };
            let account = match &last {
                Some((cached_id, _)) if *cached_id == id => last.as_ref().and_then(|(_, s)| s.as_ref()),
                _ => {
                    last = Some((id, load(&id).ok()));
                    last.as_ref().and_then(|(_, s)| s.as_ref())
                }
            }?;
            if is_pq {
                pqc::snapshot_for_stored(account).map(|pq| canonical(&pq))
            } else {
                Some(canonical(&account.snapshot(&namespace)))
            }
        })
    })
}

/// The certified value of an account leaf (12 raw ID bytes) or its `pq/` leaf.
/// Dispatch on the length: an ID's leading timestamp bytes may spell `pq/`.
#[cfg(test)]
pub(crate) fn certified_leaf(namespace: &str, key: &[u8]) -> Option<Vec<u8>> {
    if let Ok(id) = AccountId::try_from(key) {
        return load(&id).ok().map(|s| canonical(&s.snapshot(namespace)));
    }
    let id = AccountId::try_from(key.strip_prefix(b"pq/")?).ok()?;
    pqc::snapshot_for_stored(&load(&id).ok()?).map(|pq| canonical(&pq))
}

/// Public query returning active device PQ snapshot and commitments without raw
/// public-key blobs (`keys` is always empty).
#[ic_cdk::query]
fn get_device_pq_commitments(account_id: AccountId) -> Result<DevicePqKeysBundle> {
    let s = load(&account_id)?;
    Ok(pqc::commitments_bundle(&s))
}

/// Public query returning active device PQ commitments and any retained raw public keys.
/// Pass an empty `device_ids` vector for all active devices. Offloaded keys are available from the relay.
#[ic_cdk::query]
fn get_device_pq_keys(account_id: AccountId, device_ids: Vec<Hash>) -> Result<DevicePqKeysBundle> {
    ensure(device_ids.len() <= MAX_DEVICES, Error::QuotaExceeded)?;
    let s = load(&account_id)?;
    Ok(pqc::keys_bundle(&s, &device_ids))
}

/// Authenticated query returning full post-quantum policy, status and device keys.
#[ic_cdk::query]
fn get_account_pq(account_id: AccountId) -> Result<AccountPqInfo> {
    let s = own(&account_id, ic_cdk::api::msg_caller())?;
    Ok(pqc::account_info(&s))
}

#[ic_cdk::query]
fn get_device_bundle(
    account_id: AccountId,
) -> Result<(SecuritySnapshot, std::collections::BTreeMap<Hash, Device>)> {
    let s = load(&account_id)?;
    let snapshot = with_config(|cfg| s.snapshot(&cfg.init.issuer_namespace));
    Ok((snapshot, s.devices))
}

/// The retained result of a derivation; attestations are read with `get_attestation`.
#[ic_cdk::query]
fn get_execution(account_id: AccountId, request_id: Hash) -> Result<ExecutionResult> {
    own(&account_id, ic_cdk::api::msg_caller())?;
    match load_execution(&account_id, &request_id)
        .ok_or(Error::ResultExpired)?
        .record
    {
        ExecutionRecord::Derivation { result, .. } => Ok(result),
        ExecutionRecord::Attestation(_) => Err(Error::UnsupportedProtocol),
    }
}

/// The retained artifact of an attestation, for a client resuming after a lost reply.
#[ic_cdk::query]
fn get_attestation(account_id: AccountId, request_id: Hash) -> Result<SignedArtifact> {
    own(&account_id, ic_cdk::api::msg_caller())?;
    match load_execution(&account_id, &request_id)
        .ok_or(Error::ResultExpired)?
        .record
    {
        ExecutionRecord::Attestation(a) => Ok(a.artifact),
        ExecutionRecord::Derivation { .. } => Err(Error::UnsupportedProtocol),
    }
}

/// Release expired terminal results across accounts, one page of execution
/// records after the cursor (controller or governance only). Start from an empty
/// cursor and continue with the returned key until it returns None.
#[ic_cdk::update]
fn prune_executions(after: ByteBuf) -> Option<ByteBuf> {
    let governance = with_config(|cfg| cfg.init.governance);
    if admin::check_admin(ic_cdk::api::msg_caller(), governance).is_err() {
        return None;
    }
    crate::store::prune_executions(after.into_vec(), now()).map(ByteBuf::from)
}

#[ic_cdk::query]
fn get_execution_receipt(account_id: AccountId, request_id: OpId) -> Result<CertifiedBatch> {
    own(&account_id, ic_cdk::api::msg_caller())?;
    let execution = load_execution(&account_id, &request_id);
    if let Some(execution) = &execution {
        ensure(
            matches!(execution.record, ExecutionRecord::Attestation(_)),
            Error::UnsupportedProtocol,
        )?;
    }
    let receipt_bytes = execution.and_then(|e| {
        with_config(|cfg| execution::receipt(&e, &cfg.init.issuer_namespace))
            .ok()
            .map(|r| canonical(&r))
    });
    CERT.with_borrow(|c| {
        c.batch(
            ic_cdk::api::canister_self(),
            vec![execution_receipt_key(&account_id, request_id)],
            |_| receipt_bytes.clone(),
        )
    })
}

#[ic_cdk::query]
fn get_execution_usage(account_id: AccountId, month_utc: u32) -> Result<ExecutionUsage> {
    own(&account_id, ic_cdk::api::msg_caller())?;
    crate::commerce::usage(&account_id, month_utc)
}

#[ic_cdk::update]
async fn refresh_execution_entitlement(account_id: AccountId) -> Result<ExecutionUsage> {
    let caller = ic_cdk::api::msg_caller();
    own(&account_id, caller)?;
    let at = now();
    admit_call(&account_id, at)?;
    let at = crate::commerce::refresh(&account_id, at).await?;
    own(&account_id, caller)?;
    crate::commerce::usage(&account_id, dmsg_protocol::billing::month_utc(at)?)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
