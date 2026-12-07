use crate::{model, store::*};
use candid::Principal;
use dmsg_protocol::{agent::*, *};
use dmsg_runtime::admin::{self, Validation, hex, validation};
use dmsg_types::{
    AccountId, Error, Hash, Result as CoseResult, cose::*, ensure, ensure_valid, nanos_to_millis,
};
use ic_cdk::call::{Call, CallErrorExt, CallFailed, CandidDecodeFailed, RejectCode};
use ic_cdk_management_canister as mgmt;

// Half the 40B update limit: stop between accounts with room to spare.
const CLEANUP_INSTRUCTIONS: u64 = 20_000_000_000;
const UPGRADE_MIGRATION_INSTRUCTIONS: u64 = 20_000_000_000;
const UPGRADE_MIGRATION_BATCH: usize = 1024;
// Headroom kept above the management-call reservation so the reply callback can
// persist the Completed key without trapping on tight cycle balances.
const CALLBACK_CYCLE_MARGIN: u128 = 2_000_000_000;

const MAX_EMPTY_ARG: usize = 16;
const MAX_PRUNE_ARG: usize = 64;
const MAX_SMALL_ARG: usize = 256;
const MAX_LIMITS_ARG: usize = 512;
const MAX_EXECUTE_ARG: usize = 1024;
const VETKD_PUBLIC_KEY_LEN: usize = 96;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CallCost {
    request_cycles: u128,
    call_cycles: u128,
}

impl CallCost {
    fn total(self) -> CoseResult<u128> {
        self.request_cycles
            .checked_add(self.call_cycles)
            .ok_or_else(|| Error::Unavailable("chain-key call cost overflowed".into()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FailureKind {
    NotSent,
    Rejected,
    Unknown,
}

#[derive(Debug)]
enum VetKdError {
    Call(CallFailed),
    Decode(#[allow(dead_code)] CandidDecodeFailed),
}

fn classify_failure(error: &VetKdError) -> FailureKind {
    match error {
        VetKdError::Call(
            CallFailed::InsufficientLiquidCycleBalance(_) | CallFailed::CallPerformFailed(_),
        ) => FailureKind::NotSent,
        VetKdError::Call(failure)
            if failure.is_clean_reject()
                || matches!(
                    failure,
                    CallFailed::CallRejected(r)
                        if r.raw_reject_code() == RejectCode::CanisterReject as u32
                ) =>
        {
            FailureKind::Rejected
        }
        VetKdError::Call(_) | VetKdError::Decode(_) => FailureKind::Unknown,
    }
}

fn cost_upper_bound(cost: CallCost, unsent: bool, refunded: u128) -> u128 {
    if unsent {
        return 0;
    }
    cost.request_cycles
        .saturating_sub(refunded)
        .saturating_add(cost.call_cycles)
}

fn now() -> u64 {
    nanos_to_millis(ic_cdk::api::time())
}

fn format_truncated(error: &impl std::fmt::Debug) -> String {
    model::truncate_utf8(format!("{error:?}"), model::MAX_ERROR_BYTES)
}

fn guard_arg_size(max: usize) -> std::result::Result<(), String> {
    if ic0::msg_arg_data_size() <= max {
        Ok(())
    } else {
        Err("argument too large".into())
    }
}

fn guard_empty_arg() -> std::result::Result<(), String> {
    guard_arg_size(MAX_EMPTY_ARG)
}

fn guard_small_arg() -> std::result::Result<(), String> {
    guard_arg_size(MAX_SMALL_ARG)
}

fn guard_limits_arg() -> std::result::Result<(), String> {
    guard_arg_size(MAX_LIMITS_ARG)
}

fn guard_execute_arg() -> std::result::Result<(), String> {
    guard_arg_size(MAX_EXECUTE_ARG)
}

fn guard_admin_prune() -> std::result::Result<(), String> {
    guard_arg_size(MAX_PRUNE_ARG)?;
    check_admin(ic_cdk::api::msg_caller()).map_err(|_| "forbidden".to_string())
}

fn check_admin(caller: Principal) -> CoseResult<()> {
    with_config(|cached| admin::check_admin(caller, cached.config.state.config.governance))
}

/// Only the registered user home that allocated an account may read or execute for it.
fn check_home(cached: &CachedConfig, caller: Principal, account_id: &AccountId) -> CoseResult<()> {
    ensure(cached.is_account_home(caller, account_id), Error::Forbidden)
}

/// A zero pin is accepted only where validation allows it, outside Production.
fn pinned(master: &MasterKey, fingerprint: &Hash) -> bool {
    master.expected_fingerprint == Hash::new([0; 32]) || master.expected_fingerprint == *fingerprint
}

#[ic_cdk::init]
fn init(args: CoseInit) {
    args.validate(ic_cdk::api::canister_self())
        .expect("invalid chain-key configuration");
    save_cfg(&Config {
        schema: STABLE_SCHEMA,
        state: KeyState {
            config: args,
            initialization: Initialization::Uninitialized,
            fingerprint: None,
            error: None,
        },
        public_key: None,
        account_limits: CoseAccountLimits::default(),
        paused_homes: vec![],
        legacy_migration_cursor: None,
    });
}

/// Configuration changes go through administrative methods, never upgrades.
/// Supports in-place upgrades from schema 10 (migrating active rows into the
/// Option C expiry index and dropping idle tombstones) as well as schema 11.
#[ic_cdk::post_upgrade]
fn post_upgrade() {
    let start = ic_cdk::api::performance_counter(0);
    let at = now();
    let mut c = load_stable_cfg();
    let from_schema = c.schema;
    assert!(
        from_schema == LEGACY_SCHEMA || from_schema == STABLE_SCHEMA,
        "incompatible COSE stable schema {from_schema}"
    );
    c.state
        .config
        .validate(ic_cdk::api::canister_self())
        .expect("invalid chain-key configuration");
    model::validate_account_limits(&c.account_limits).expect("invalid account limits");
    let mut dirty = false;
    if c.state.initialization == Initialization::Initializing {
        c.state.initialization = Initialization::Uninitialized;
        dirty = true;
    }
    if c.state.initialization == Initialization::Ready {
        let key = c.public_key.as_ref().expect("cached key");
        assert_eq!(key.len(), VETKD_PUBLIC_KEY_LEN, "cached key length");
        let fp = sha256(key);
        assert_eq!(
            c.state.fingerprint,
            Some(fp),
            "cached key fingerprint mismatch"
        );
        assert!(
            pinned(&c.state.config.master, &fp),
            "configured key fingerprint mismatch"
        );
    }
    if from_schema == LEGACY_SCHEMA {
        let (_, _, next) =
            migrate_legacy_homes(None, at, &c.account_limits, UPGRADE_MIGRATION_BATCH, || {
                ic_cdk::api::instruction_counter() < UPGRADE_MIGRATION_INSTRUCTIONS
            });
        c.schema = STABLE_SCHEMA;
        c.legacy_migration_cursor = next;
        dirty = true;
    }
    if dirty {
        save_cfg(&c);
    } else {
        refresh_cache(c);
    }
    start_abandoned_scan();
    sync_cleanup_timer(at, 0);
    let instructions = ic_cdk::api::performance_counter(0).saturating_sub(start);
    let st = runtime_stats(at);
    ic_cdk::println!(
        "dmsg_cose upgrade: schema={from_schema}->{STABLE_SCHEMA} instructions={instructions} active_accounts={} results={} active_unknown={} migration_pending={} stable_pages={} wasm_memory_bytes={}",
        st.active_accounts,
        st.results,
        st.active_unknown,
        st.legacy_migration_pending,
        st.stable_pages,
        st.wasm_memory_bytes,
    );
}

async fn fetch_master(master: &MasterKey, context: Vec<u8>) -> CoseResult<(Vec<u8>, Hash)> {
    let reply = mgmt::vetkd_public_key(&mgmt::VetKDPublicKeyArgs {
        canister_id: None,
        context,
        key_id: mgmt::VetKDKeyId {
            curve: mgmt::VetKDCurve::Bls12_381_G2,
            name: master.key_name.clone(),
        },
    })
    .await
    .map_err(|e| Error::Unavailable(format_truncated(&e)))?;
    let key = reply.public_key;
    ensure(key.len() == VETKD_PUBLIC_KEY_LEN, Error::IntegrityFailed)?;
    let fp = sha256(&key);
    ensure(pinned(master, &fp), Error::IntegrityFailed)?;
    Ok((key, fp))
}

// Returns false when the key is already ready.
fn check_initialize(c: &Config) -> CoseResult<bool> {
    ensure(
        !is_initializing() && c.state.initialization != Initialization::Initializing,
        Error::Pending,
    )?;
    Ok(c.state.initialization != Initialization::Ready)
}

/// Fetch the content-root vetKD public key and check it against its pin.
#[ic_cdk::update(guard = "guard_empty_arg")]
async fn initialize_keys() -> CoseResult<KeyState> {
    check_admin(ic_cdk::api::msg_caller())?;
    let (fresh, state_if_ready, master, context) = with_config(|cached| {
        let fresh = check_initialize(&cached.config)?;
        Ok::<_, Error>((
            fresh,
            (!fresh).then(|| cached.config.state.clone()),
            cached.config.state.config.master.clone(),
            cached.context.clone(),
        ))
    })?;
    if !fresh {
        return Ok(state_if_ready.expect("ready state"));
    }
    // Heap RAII guard ensures a callback trap never wedges the canister in `Initializing`.
    let _guard = InitializingGuard::try_begin()?;
    let fetched = fetch_master(&master, context).await;
    // Commit onto the current record, not the snapshot taken before the call.
    let mut c = cfg();
    let result = match fetched {
        Ok((key, fp)) => {
            c.state.fingerprint = Some(fp);
            c.public_key = Some(key);
            c.state.initialization = Initialization::Ready;
            c.state.error = None;
            Ok(())
        }
        Err(e) => {
            c.state.initialization = Initialization::Uninitialized;
            c.state.error = Some(format_truncated(&e));
            Err(e)
        }
    };
    save_cfg(&c);
    result.map(|()| c.state)
}

#[ic_cdk::query(guard = "guard_empty_arg")]
fn validate_initialize_keys() -> Validation {
    with_config(|cached| {
        let c = &cached.config;
        validation(check_initialize(c).map(|fresh| {
            format!(
                "Initialize {:?} content-root vetKD key {} pinned to {}.{}",
                c.state.config.environment,
                c.state.config.master.key_name,
                hex(c.state.config.master.expected_fingerprint.as_slice()),
                admin::unchanged(fresh, "Already ready"),
            )
        }))
    })
}

/// Append a user home. Its `dmsg_user` must name this canister as
/// `home_cose` and share the environment and issuer namespace.
#[ic_cdk::update(guard = "guard_small_arg")]
fn admin_add_user_home(home: Principal) -> CoseResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let mut c = cfg();
    let config = &mut c.state.config;
    if check_user_home(
        &config.environment,
        &config.issuer_namespace,
        &config.user_homes,
        home,
    )? {
        config.user_homes.push(home);
        save_cfg(&c);
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_add_user_home(home: Principal) -> Validation {
    with_config(|cached| {
        let config = &cached.config.state.config;
        let max_active = cached.config.account_limits.max_active_accounts;
        validation(
            check_user_home(
                &config.environment,
                &config.issuer_namespace,
                &config.user_homes,
                home,
            )
            .map(|fresh| {
                format!(
                    "{} All homes share this executor's {} of {max_active} active accounts.{}",
                    admin::user_home_payload(
                        &config.environment,
                        &config.issuer_namespace,
                        home,
                        true,
                    ),
                    accounts(),
                    admin::unchanged(fresh, "Already listed"),
                )
            }),
        )
    })
}

/// Set the global daily limits. Either value may be set to `0` for an emergency
/// pause; counts already used today are retained.
#[ic_cdk::update(guard = "guard_small_arg")]
fn admin_set_daily_budget(daily_executions: u32, daily_cycles: u128) -> CoseResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let mut c = cfg();
    if (c.state.config.daily_executions, c.state.config.daily_cycles)
        != (daily_executions, daily_cycles)
    {
        c.state.config.daily_executions = daily_executions;
        c.state.config.daily_cycles = daily_cycles;
        save_cfg(&c);
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_set_daily_budget(daily_executions: u32, daily_cycles: u128) -> Validation {
    with_config(|cached| {
        let config = &cached.config.state.config;
        let pause_note = if daily_executions == 0 || daily_cycles == 0 {
            " (emergency pause)"
        } else {
            ""
        };
        Ok(format!(
            "Set the COSE daily budget to {daily_executions} derivations and {daily_cycles} cycles{pause_note} (from {} and {}).{}",
            config.daily_executions,
            config.daily_cycles,
            admin::unchanged(
                (config.daily_executions, config.daily_cycles) != (daily_executions, daily_cycles),
                "Same budget",
            ),
        ))
    })
}

/// Configure per-account daily limits, active-account cap, retention windows,
/// and cross-subnet clock skew tolerance.
#[ic_cdk::update(guard = "guard_limits_arg")]
fn admin_set_account_limits(limits: CoseAccountLimits) -> CoseResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    model::validate_account_limits(&limits)?;
    let mut c = cfg();
    if c.account_limits != limits {
        c.account_limits = limits;
        save_cfg(&c);
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_limits_arg")]
fn validate_admin_set_account_limits(limits: CoseAccountLimits) -> Validation {
    with_config(|cached| {
        let current = &cached.config.account_limits;
        validation(model::validate_account_limits(&limits).map(|()| {
            format!(
                "Set COSE account limits to daily_executions={}, daily_cycles={}, daily_failures={}, max_active_accounts={}, result_retention_ms={}, unknown_retention_ms={}, clock_skew_ms={}.{}",
                limits.daily_executions,
                limits.daily_cycles,
                limits.daily_failures,
                limits.max_active_accounts,
                limits.result_retention_ms,
                limits.unknown_retention_ms,
                limits.clock_skew_ms,
                admin::unchanged(*current != limits, "Same limits"),
            )
        }))
    })
}

fn check_home_pause(cached: &CachedConfig, home: Principal, paused: bool) -> CoseResult<bool> {
    ensure(cached.is_registered_home(home), Error::NotFound)?;
    Ok(cached.is_home_paused(home) != paused)
}

/// Temporarily pause or resume `execute` calls from one registered user home
/// without removing it from routing.
#[ic_cdk::update(guard = "guard_small_arg")]
fn admin_set_home_paused(home: Principal, paused: bool) -> CoseResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let changed = with_config(|cached| check_home_pause(cached, home, paused))?;
    if changed {
        let mut c = cfg();
        if paused {
            c.paused_homes.push(home);
            c.paused_homes.sort();
            c.paused_homes.dedup();
        } else {
            c.paused_homes.retain(|p| *p != home);
        }
        save_cfg(&c);
    }
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_set_home_paused(home: Principal, paused: bool) -> Validation {
    with_config(|cached| {
        validation(check_home_pause(cached, home, paused).map(|changed| {
            let verb = if paused { "Pause" } else { "Resume" };
            let same = if paused {
                "Already paused"
            } else {
                "Already active"
            };
            format!(
                "{verb} execution grants from user home {home}.{}",
                admin::unchanged(changed, same),
            )
        }))
    })
}

/// Immediately retire a retained `Unknown` execution before its retention TTL,
/// unblocking `dmsg_user.reconcile_execution` to converge to `ResultExpired`.
#[ic_cdk::update(guard = "guard_small_arg")]
fn admin_retire_unknown(account_id: AccountId, request_id: Hash) -> CoseResult<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let at = now();
    let unknown_retention = with_config(|c| c.config.account_limits.unknown_retention_ms);
    let (mut h, existed) = load_or_default_home(&account_id, at, unknown_retention);
    ensure(existed, Error::NotFound)?;
    let sequence = h.retirable_unknown(&request_id, at)?;
    retire_unknown(&account_id, &mut h, sequence, at);
    sync_cleanup_timer(at, 0);
    Ok(())
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn validate_admin_retire_unknown(account_id: AccountId, request_id: Hash) -> Validation {
    let at = now();
    let check = (|| {
        let h = home(&account_id).ok_or(Error::NotFound)?;
        let seq = h.sequence(&request_id).ok_or(Error::NotFound)?;
        let entry = &h.executions[&seq];
        let is_unknown = entry.state == model::ExecutionState::Unknown
            || (entry.state == model::ExecutionState::InFlight && !awaiting(account_id.0, seq));
        ensure_valid(is_unknown, "execution is not unknown")?;
        ensure(at >= entry.expires_at, Error::Pending)?;
        Ok::<_, Error>(seq)
    })();
    validation(check.map(|seq| {
        format!(
            "Retire Unknown execution sequence {seq} (request {}) for account {account_id}.",
            hex(request_id.as_slice()),
        )
    }))
}

#[ic_cdk::query(guard = "guard_empty_arg")]
fn key_state() -> KeyState {
    with_config(|cached| {
        let mut state = cached.config.state.clone();
        if is_initializing() {
            state.initialization = Initialization::Initializing;
        }
        state
    })
}

/// Active account count and cap, retained results, Unknown executions, today's
/// global budget usage, stable pages and the cycle balance.
#[ic_cdk::query(guard = "guard_empty_arg")]
fn cose_stats() -> CoseStats {
    stats(now())
}

/// Extended operational counters, liquid cycles, active Unknown gauge, paused
/// homes, and active per-account limits.
#[ic_cdk::query(guard = "guard_empty_arg")]
fn cose_runtime_stats() -> CoseRuntimeStats {
    runtime_stats(now())
}

/// Strict allowlist rejecting unauthorized ingress, oversized payloads, unknown
/// methods, and replicated update calls to query methods before consensus.
#[ic_cdk::inspect_message]
fn inspect_message() {
    let caller = ic_cdk::api::msg_caller();
    let arg_len = ic0::msg_arg_data_size();
    let method = ic_cdk::api::msg_method_name();
    let allowed = with_config(|cached| {
        let is_admin = || admin::check_admin(caller, cached.config.state.config.governance).is_ok();
        match method.as_str() {
            "execute" => arg_len <= MAX_EXECUTE_ARG && cached.is_registered_home(caller),
            "initialize_keys" => arg_len <= MAX_EMPTY_ARG && is_admin(),
            "admin_add_user_home"
            | "admin_set_daily_budget"
            | "admin_set_home_paused"
            | "admin_retire_unknown" => arg_len <= MAX_SMALL_ARG && is_admin(),
            "admin_set_account_limits" => arg_len <= MAX_LIMITS_ARG && is_admin(),
            "prune_executions" => arg_len <= MAX_PRUNE_ARG && is_admin(),
            _ => false,
        }
    });
    if allowed {
        ic_cdk::api::accept_message();
    }
}

/// The content-root vetKD public key, described for one account and root
/// generation. Prefer offline mainnet derivation or [`certified_root_public_key`]
/// before encrypting a recovery envelope.
#[ic_cdk::query(guard = "guard_small_arg")]
fn root_public_key(account_id: AccountId, generation: u64) -> CoseResult<KeyDescriptor> {
    let canister_id = ic_cdk::api::canister_self();
    with_config(|cached| describe_ready(cached, &account_id, generation, canister_id))
}

/// Certified content-root vetKD public key carrying the IC subnet certificate
/// over `certified_data == key.public_key_fingerprint`.
#[ic_cdk::query(guard = "guard_small_arg")]
fn certified_root_public_key(
    account_id: AccountId,
    generation: u64,
) -> CoseResult<CertifiedKeyDescriptor> {
    let canister_id = ic_cdk::api::canister_self();
    let key = with_config(|cached| describe_ready(cached, &account_id, generation, canister_id))?;
    let certificate = ic_cdk::api::data_certificate()
        .ok_or_else(|| Error::Unavailable("missing query certificate".into()))?;
    Ok(CertifiedKeyDescriptor {
        key,
        certificate: certificate.into(),
    })
}

fn describe_ready(
    cached: &CachedConfig,
    account_id: &AccountId,
    generation: u64,
    canister_id: Principal,
) -> CoseResult<KeyDescriptor> {
    if cached.config.state.initialization != Initialization::Ready {
        return Err(Error::Unavailable("chain keys are not ready".into()));
    }
    nonzero(account_id.as_slice())?;
    ensure_valid(generation > 0, "generation")?;
    let config = &cached.config.state.config;
    let public_key = cached
        .config
        .public_key
        .clone()
        .ok_or_else(|| Error::Unavailable("missing initialized key".into()))?;
    let public_key_fingerprint = cached
        .fingerprint
        .ok_or_else(|| Error::Unavailable("missing initialized key fingerprint".into()))?;
    Ok(KeyDescriptor {
        account_id: *account_id,
        home_cose: canister_id,
        master_key_name: config.master.key_name.clone(),
        environment: config.environment.clone(),
        derivation_version: config.derivation_version,
        key_generation: generation,
        public_key: public_key.into(),
        public_key_fingerprint,
    })
}

struct PreparedExecution {
    encoded_args: Vec<u8>,
    cost: CallCost,
    /// Complete cost bound reserved from the per-account and global budgets.
    reserved: u128,
    key: KeyDescriptor,
}

/// Validate a grant, encode `VetKDDeriveKeyArgs` once, and estimate its call cost.
fn prepare_vetkd(
    cached: &CachedConfig,
    g: &ExecutionGrant,
    canister_id: Principal,
) -> CoseResult<PreparedExecution> {
    validate_transport_key(&g.transport_key)?;
    let key = describe_ready(cached, &g.account_id, g.generation, canister_id)?;
    let args = mgmt::VetKDDeriveKeyArgs {
        context: cached.context.clone(),
        input: model::root_input(&g.account_id, g.generation),
        transport_public_key: g.transport_key.to_vec(),
        key_id: mgmt::VetKDKeyId {
            curve: mgmt::VetKDCurve::Bls12_381_G2,
            name: key.master_key_name.clone(),
        },
    };
    let request_cycles =
        mgmt::cost_vetkd_derive_key(&args).map_err(|e| Error::Unavailable(format_truncated(&e)))?;
    let encoded_args =
        candid::encode_one(&args).map_err(|e| Error::Unavailable(format_truncated(&e)))?;
    let call_cycles =
        ic_cdk::api::cost_call("vetkd_derive_key".len() as u64, encoded_args.len() as u64);
    let cost = CallCost {
        request_cycles,
        call_cycles,
    };
    let reserved = cost.total()?;
    ensure(reserved <= g.max_cycles, Error::QuotaExceeded)?;
    Ok(PreparedExecution {
        encoded_args,
        cost,
        reserved,
        key,
    })
}

async fn call_vetkd_derive(
    encoded_args: &[u8],
    request_cycles: u128,
) -> std::result::Result<Vec<u8>, VetKdError> {
    let response = Call::unbounded_wait(Principal::management_canister(), "vetkd_derive_key")
        .with_raw_args(encoded_args)
        .with_cycles(request_cycles)
        .await
        .map_err(VetKdError::Call)?;
    response
        .candid::<mgmt::VetKDDeriveKeyResult>()
        .map(|r| r.encrypted_key)
        .map_err(VetKdError::Decode)
}

#[ic_cdk::update(guard = "guard_execute_arg")]
async fn execute(grant: ExecutionGrant) -> CoseResult<ExecutionResult> {
    let canister_id = ic_cdk::api::canister_self();
    let caller = ic_cdk::api::msg_caller();
    // Cheapest checks first before any table read or hash.
    ensure(
        grant.home_cose == canister_id && caller == grant.home_user,
        Error::Forbidden,
    )?;
    nonzero(grant.account_id.as_slice())?;
    let (limits, home_paused, global_paused) = with_config(|cached| {
        if cached.config.state.initialization != Initialization::Ready {
            return Err(Error::Unavailable("chain keys are not ready".into()));
        }
        check_home(cached, caller, &grant.account_id)?;
        let cfg_init = &cached.config.state.config;
        Ok::<_, Error>((
            cached.config.account_limits.clone(),
            cached.is_home_paused(caller),
            cfg_init.daily_executions == 0 || cfg_init.daily_cycles == 0,
        ))
    })?;

    let at = now();
    let (mut h, existed) = load_or_default_home(&grant.account_id, at, limits.unknown_retention_ms);
    match h.check(&grant, at, &limits) {
        Ok(Some(sequence)) => return execution(&grant.account_id, sequence, grant.request_id),
        Ok(None) => {}
        Err(Error::QuotaExceeded) if home_paused => {
            return Err(Error::Unavailable("user home is paused".into()));
        }
        Err(err) => return Err(err),
    }
    // Pauses stop new work. A user home must still be able to settle an old
    // grant, including when its result expired during the pause.
    if home_paused {
        return Err(Error::Unavailable("user home is paused".into()));
    }
    if global_paused {
        return Err(Error::QuotaExceeded);
    }
    if !existed {
        // Reclaim due expired entries before checking the active-account cap.
        piggyback_prune(at);
        ensure(
            accounts() < limits.max_active_accounts,
            Error::QuotaExceeded,
        )?;
    }

    // An unseen grant less than an hour past expiry can still record Failed(Expired)
    // against `daily_failures`, without calling the management canister.
    let prepared = if at >= grant.expires_at {
        Err(Error::Expired)
    } else {
        with_config(|cached| prepare_vetkd(cached, &grant, canister_id))
    };

    if let Ok(p) = &prepared {
        // Pre-check liquid cycle headroom before consuming a sequence or writing
        // stable state, so low-cycle calls remain retryable after top-up.
        let required = p.reserved.saturating_add(CALLBACK_CYCLE_MARGIN);
        if liquid_cycle_balance() < required {
            return Err(Error::Unavailable("insufficient liquid cycles".into()));
        }
    }

    let cycles = prepared.as_ref().ok().map(|p| p.reserved);
    let removed = h.prepare(&grant, at, cycles, &limits)?;
    if let Some(cycles) = cycles {
        // Last fallible check before committing. An Err leaves stable state untouched.
        with_config(|cached| reserve_budget(at, cycles, &cached.config.state.config))?;
    }

    let mut result = ExecutionResult {
        request_id: grant.request_id,
        cycles_cost_upper_bound: 0,
        cycles_charged: 0,
        outcome: ExecutionOutcome::Executing,
    };
    let PreparedExecution {
        encoded_args,
        cost,
        reserved,
        key,
    } = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            result.outcome = ExecutionOutcome::Failed(error);
            let retire_at = h.finish(grant.execution_sequence, &result, &limits);
            record_failure(at);
            save_execution(
                &grant.account_id,
                &mut h,
                grant.execution_sequence,
                &result,
                retire_at,
                &removed,
                at,
            );
            sync_cleanup_timer(at, 0);
            return Ok(result);
        }
    };

    result.cycles_cost_upper_bound = reserved;
    save_execution(
        &grant.account_id,
        &mut h,
        grant.execution_sequence,
        &result,
        0,
        &removed,
        at,
    );
    let account_id = grant.account_id;
    let sequence = grant.execution_sequence;
    drop(h);

    let call = AwaitingCall::begin(&account_id, sequence);
    let response = call_vetkd_derive(&encoded_args, cost.request_cycles).await;
    drop(call);

    // Re-read current time and mutable limits/account state after `.await`.
    let finished_at = now();
    let current_limits = with_config(|cached| cached.config.account_limits.clone());
    let failure = response.as_ref().err().map(classify_failure);
    let unsent = failure == Some(FailureKind::NotSent);
    // An unsent call returns synchronously in update mode, where the refund API
    // traps. Only an actual reply/reject callback may inspect refunded cycles.
    let refunded = if unsent {
        0
    } else {
        ic_cdk::api::msg_cycles_refunded()
    };
    result.cycles_cost_upper_bound = cost_upper_bound(cost, unsent, refunded);
    result.outcome = match response {
        Ok(bytes) => ExecutionOutcome::Completed(EncryptedRootKey {
            encrypted_key: bytes.into(),
            key,
        }),
        Err(e) => {
            let detail = Error::Unavailable(format_truncated(&e));
            if failure == Some(FailureKind::Unknown) {
                ExecutionOutcome::Unknown(detail)
            } else {
                ExecutionOutcome::Failed(detail)
            }
        }
    };

    let mut current = home(&account_id).expect("prepared home");
    if matches!(result.outcome, ExecutionOutcome::Unknown(_)) {
        // The call may have run: keep the whole reservation.
        count_unknown(1, 1);
    } else {
        // Settle the reservation made at `at` to the fee actually consumed.
        // Keep the execution count whenever cycles were charged (matching dmsg_user).
        result.cycles_charged = if unsent {
            0
        } else {
            cost.request_cycles.saturating_sub(refunded)
        };
        let executed = failure.is_none() || result.cycles_charged > 0;
        current
            .budget
            .settle(at, reserved, result.cycles_charged, executed);
        settle_budget(at, reserved, result.cycles_charged, executed);
    }
    let retire_at = current.finish(sequence, &result, &current_limits);
    save_execution(
        &account_id,
        &mut current,
        sequence,
        &result,
        retire_at,
        &[],
        finished_at,
    );
    sync_cleanup_timer(finished_at, 0);
    Ok(result)
}

#[ic_cdk::query(guard = "guard_small_arg")]
fn get_execution(account_id: AccountId, request_id: Hash) -> CoseResult<ExecutionResult> {
    let caller = ic_cdk::api::msg_caller();
    with_config(|cached| check_home(cached, caller, &account_id))?;
    let h = home(&account_id).ok_or(Error::NotFound)?;
    let sequence = h.sequence(&request_id).ok_or(Error::NotFound)?;
    let mut result = execution(&account_id, sequence, request_id)?;
    // An upgrade dropped the callback; the timer or next update persists Unknown.
    if result.outcome == ExecutionOutcome::Executing && !awaiting(account_id.0, sequence) {
        result.outcome = ExecutionOutcome::Unknown(Error::ExecutionUnknown);
    }
    Ok(result)
}

/// Prune one bounded batch of due expired results and idle accounts in `O(expired)`.
/// Restricted to controller or governance; background maintenance also runs
/// automatically via an on-demand timer and bounded piggyback pruning.
#[ic_cdk::update(guard = "guard_admin_prune")]
fn prune_executions(_after: Option<AccountId>) -> ExecutionCleanup {
    let at = now();
    let page = crate::store::prune_executions(at, CLEANUP_BATCH, || {
        ic_cdk::api::instruction_counter() < CLEANUP_INSTRUCTIONS
    });
    sync_cleanup_timer(at, 0);
    page
}
