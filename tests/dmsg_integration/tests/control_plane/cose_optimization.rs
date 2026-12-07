use super::*;

struct CoseFixture {
    ic: PocketIc,
    cose: Principal,
    home: Principal,
    config: CoseInit,
}

impl CoseFixture {
    fn new(daily_executions: u32) -> Self {
        Self::with_module(daily_executions, wasm("dmsg_cose"))
    }

    fn with_module(daily_executions: u32, module: Vec<u8>) -> Self {
        let ic = PocketIcBuilder::new()
            .with_application_subnet()
            .with_fiduciary_subnet()
            .build();
        let cose = ic.create_canister();
        let home = person(70);
        ic.add_cycles(cose, 10_000_000_000_000_000);
        let config = CoseInit {
            issuer_namespace: NAMESPACE.into(),
            environment: Environment::Local,
            executing_canister: cose,
            user_homes: vec![home],
            governance: person(71),
            derivation_version: 2,
            master: MasterKey {
                key_name: "key_1".into(),
                expected_fingerprint: Hash::new([0; 32]),
            },
            daily_executions,
            daily_cycles: 10_000_000_000_000,
        };
        ic.install_canister(cose, module, candid::encode_one(&config).unwrap(), None);
        let initialized: Result<candid::Reserved> =
            update(&ic, cose, Principal::anonymous(), "initialize_keys", ());
        initialized.unwrap();
        Self {
            ic,
            cose,
            home,
            config,
        }
    }

    fn upgrade(&self) {
        self.ic
            .upgrade_canister(self.cose, wasm("dmsg_cose"), vec![], None)
            .unwrap();
    }

    /// Upgrade within one round without stopping the canister, as a careless
    /// controller could, so a pending management reply reaches the new module.
    fn upgrade_without_stopping(&self) {
        #[derive(CandidType, Deserialize)]
        enum Mode {
            #[serde(rename = "upgrade")]
            Upgrade(Option<()>),
        }
        #[derive(CandidType, Deserialize)]
        struct InstallCode {
            mode: Mode,
            canister_id: Principal,
            wasm_module: ByteBuf,
            arg: ByteBuf,
        }
        use std::io::Write;
        // The raw module exceeds one ingress message; gzip it to install at once.
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(&wasm("dmsg_cose")).unwrap();
        let install = self
            .ic
            .submit_call_with_effective_principal(
                Principal::management_canister(),
                pocket_ic::common::rest::RawEffectivePrincipal::CanisterId(
                    self.cose.as_slice().to_vec(),
                ),
                Principal::anonymous(),
                "install_code",
                candid::encode_one(InstallCode {
                    mode: Mode::Upgrade(None),
                    canister_id: self.cose,
                    wasm_module: gzip.finish().unwrap().into(),
                    arg: candid::encode_args(()).unwrap().into(),
                })
                .unwrap(),
            )
            .unwrap();
        self.ic.await_call(install).unwrap();
    }

    fn stats(&self) -> CoseStats {
        query(
            &self.ic,
            self.cose,
            Principal::anonymous(),
            "cose_stats",
            (),
        )
    }

    fn runtime_stats(&self) -> CoseRuntimeStats {
        query(
            &self.ic,
            self.cose,
            Principal::anonymous(),
            "cose_runtime_stats",
            (),
        )
    }

    fn set_account_limits(&self, limits: CoseAccountLimits) -> Result<()> {
        update(
            &self.ic,
            self.cose,
            self.config.governance,
            "admin_set_account_limits",
            (limits,),
        )
    }

    fn prune(&self, after: Option<AccountId>) -> ExecutionCleanup {
        update(
            &self.ic,
            self.cose,
            self.config.governance,
            "prune_executions",
            (after,),
        )
    }

    fn account(&self, n: u8) -> AccountId {
        home_account(self.home, n)
    }

    fn grant(&self, account: u8, sequence: u64) -> ExecutionGrant {
        let account_id = self.account(account);
        ExecutionGrant {
            request_id: execution_request_id(&account_id, 0, Hash::new([1; 32]), sequence),
            account_id,
            home_user: self.home,
            home_cose: self.cose,
            execution_sequence: sequence,
            security_epoch: 0,
            device_id: Hash::new([1; 32]),
            device_sequence: sequence,
            approved_at: time(&self.ic),
            expires_at: time(&self.ic) + MINUTE,
            generation: 1,
            transport_key: serde_bytes::ByteArray::new(
                ic_vetkeys::TransportSecretKey::from_seed(vec![91; 32])
                    .unwrap()
                    .public_key()
                    .try_into()
                    .unwrap(),
            ),
            max_cycles: 100_000_000_000,
        }
    }

    fn expired(&self, account: u8, sequence: u64) -> ExecutionGrant {
        let mut grant = self.grant(account, sequence);
        grant.approved_at -= MINUTE;
        grant.expires_at = time(&self.ic);
        grant
    }

    fn execute(&self, grant: &ExecutionGrant) -> Result<ExecutionResult> {
        update(&self.ic, self.cose, self.home, "execute", (grant,))
    }

    fn result(&self, grant: &ExecutionGrant) -> Result<ExecutionResult> {
        query(
            &self.ic,
            self.cose,
            self.home,
            "get_execution",
            (&grant.account_id, grant.request_id),
        )
    }
}

// Compare identical release profiles using DMSG_WASM_DIR. This measures only
// COSE's balance delta. The quoted cycles_cost_upper_bound value includes a response
// reservation, so it must not be subtracted as if it were the actual bill.
#[test]
#[ignore = "cycles comparison for dmsg_cose builds"]
fn cose_cycles_profile() {
    let f = CoseFixture::new(1000);
    f.set_account_limits(CoseAccountLimits {
        daily_executions: 100,
        daily_cycles: 1_100_000_000_000,
        daily_failures: 64,
        ..Default::default()
    })
    .unwrap();
    for history in 0..9 {
        let grant = f.grant(1, history + 1);
        let before = f.ic.cycle_balance(f.cose);
        let result = f.execute(&grant).unwrap();
        assert_eq!(result.status(), ExecutionStatus::Completed);
        if [0, 4, 8].contains(&history) {
            let total = before - f.ic.cycle_balance(f.cose);
            println!(
                "cose_cycles history={history} method=execute total={total} upper_bound={} charged={}",
                result.cycles_cost_upper_bound, result.cycles_charged
            );
            let before = f.ic.cycle_balance(f.cose);
            assert_eq!(f.execute(&grant), Ok(result.clone()));
            println!(
                "cose_cycles history={history} method=retry cycles={}",
                before - f.ic.cycle_balance(f.cose)
            );
            assert_eq!(f.result(&grant), Ok(result));
        }
    }
    for history in 0..9 {
        let grant = f.expired(2, history + 1);
        let before = f.ic.cycle_balance(f.cose);
        let result = f.execute(&grant).unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Failed(Error::Expired));
        assert_eq!(result.cycles_cost_upper_bound, 0);
        if [0, 4, 8].contains(&history) {
            println!(
                "cose_cycles history={history} method=expired cycles={}",
                before - f.ic.cycle_balance(f.cose)
            );
        }
    }
    println!(
        "cose_storage stable_bytes={}",
        f.ic.get_stable_memory(f.cose).len()
    );
}

#[test]
fn cose_callbacks_preserve_other_executions_and_pending_replays() {
    let f = CoseFixture::new(1000);
    let first = f.grant(1, 1);
    let second = f.grant(1, 2);
    let submitted =
        f.ic.submit_call(
            f.cose,
            f.home,
            "execute",
            candid::encode_one(&second).unwrap(),
        )
        .unwrap();
    f.ic.tick();
    let pending = f.result(&second).unwrap();
    assert_eq!(pending.status(), ExecutionStatus::Executing);
    // Queue a replay while the original management call is in flight.
    let duplicate =
        f.ic.submit_call(
            f.cose,
            f.home,
            "execute",
            candid::encode_one(&second).unwrap(),
        )
        .unwrap();
    let other =
        f.ic.submit_call(
            f.cose,
            f.home,
            "execute",
            candid::encode_one(&first).unwrap(),
        )
        .unwrap();
    let second_result: Result<ExecutionResult> =
        candid::decode_one(&f.ic.await_call(submitted).unwrap()).unwrap();
    let first_result: Result<ExecutionResult> =
        candid::decode_one(&f.ic.await_call(other).unwrap()).unwrap();
    let replay: Result<ExecutionResult> =
        candid::decode_one(&f.ic.await_call(duplicate).unwrap()).unwrap();
    assert_eq!(
        first_result.as_ref().unwrap().status(),
        ExecutionStatus::Completed
    );
    assert_eq!(
        second_result.as_ref().unwrap().status(),
        ExecutionStatus::Completed
    );
    assert!(replay == Ok(pending) || replay == second_result);
    assert_eq!(f.result(&first), first_result);
    assert_eq!(f.execute(&second), second_result);
    let mut conflict = second;
    conflict.max_cycles -= 1;
    assert_eq!(f.execute(&conflict), Err(Error::IdempotencyConflict));
}

#[test]
#[ignore = "public-key and cleanup cycles comparison for dmsg_cose builds"]
fn cose_query_and_cleanup_cycles_profile() {
    let f = CoseFixture::new(1000);
    let args = (AccountId([1; 12]), 7u64);
    let expected: Result<KeyDescriptor> = query(&f.ic, f.cose, f.home, "root_public_key", args);
    assert!(expected.is_ok());
    // Replicated ingress calls to query methods are refused by inspect_message.
    assert_refused(&f.ic, f.cose, f.home, "root_public_key", args);
    println!(
        "cose_root_public_key key={:?}",
        expected.unwrap().public_key
    );
    for count in [0, 4, 8] {
        let f = CoseFixture::new(1000);
        f.set_account_limits(CoseAccountLimits {
            daily_executions: 20,
            daily_cycles: 700_000_000_000,
            ..Default::default()
        })
        .unwrap();
        for sequence in 1..=count {
            assert_eq!(
                f.execute(&f.grant(1, sequence)).unwrap().status(),
                ExecutionStatus::Completed
            );
        }
        let _ = f.prune(None);
        f.ic.advance_time(Duration::from_millis(2 * DAY));
        let before = f.ic.cycle_balance(f.cose);
        let cleaned = f.prune(None);
        assert_eq!(u64::from(cleaned.results_removed), count);
        println!(
            "cose_cleanup results={count} cycles={}",
            before - f.ic.cycle_balance(f.cose)
        );
    }
}

#[test]
fn cose_retention_cleanup_and_upgrade_preserve_replay_protection() {
    let f = CoseFixture::new(1000);
    f.set_account_limits(CoseAccountLimits {
        daily_failures: 64,
        ..Default::default()
    })
    .unwrap();
    let first = f.grant(1, 1);
    let result = f.execute(&first).unwrap();
    assert_eq!(result.status(), ExecutionStatus::Completed);
    let neighbor = f.grant(2, 1);
    let neighbor_result = f.execute(&neighbor);
    for sequence in 2..=64 {
        let result = f.execute(&f.expired(1, sequence)).unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Failed(Error::Expired));
        assert_eq!(result.cycles_cost_upper_bound, 0);
    }
    let refused = f.grant(1, 65);
    assert_eq!(f.execute(&refused), Err(Error::QuotaExceeded));
    f.upgrade();
    assert_eq!(f.execute(&first), Ok(result));
    assert_eq!(f.execute(&refused), Err(Error::QuotaExceeded));
    f.ic.advance_time(Duration::from_secs(2 * 24 * 60 * 60));
    let mut next = f.grant(1, 65);
    next.max_cycles = 1;
    let result = f.execute(&next).unwrap();
    assert_eq!(
        result.outcome,
        ExecutionOutcome::Failed(Error::QuotaExceeded)
    );
    assert_eq!(result.cycles_cost_upper_bound, 0);
    assert_eq!(f.result(&first), Err(Error::NotFound));
    assert_eq!(f.execute(&first), Err(Error::ResultExpired));
    // Neighbor's expired record is still readable until the cleanup timer/prune runs.
    let _ = f.prune(None);
    assert_eq!(f.result(&neighbor), Err(Error::NotFound));
    assert_eq!(f.execute(&neighbor), Err(Error::ResultExpired));
    let _ = neighbor_result;
    f.upgrade();
    assert_eq!(f.result(&next), Ok(result));
    assert_eq!(f.execute(&first), Err(Error::ResultExpired));
    // After account 1's last entry expires too, zero idle accounts remain (Option C),
    // yet a much higher sequence number works cleanly.
    f.ic.advance_time(Duration::from_secs(2 * 24 * 60 * 60));
    let _ = f.prune(None);
    assert_eq!(f.stats().accounts, 0);
    assert_eq!(f.stats().results, 0);
    f.set_account_limits(CoseAccountLimits {
        result_retention_ms: 7 * DAY,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(f.execute(&first), Err(Error::ResultExpired));
    assert_eq!(f.stats().accounts, 0);
    assert_eq!(
        f.execute(&f.grant(1, 500)).unwrap().status(),
        ExecutionStatus::Completed
    );
}

#[test]
fn cose_global_budget_survives_upgrade_without_consuming_rejected_sequences() {
    let f = CoseFixture::new(2);
    let first = f.grant(1, 1);
    let result = f.execute(&first).unwrap();
    assert_eq!(result.status(), ExecutionStatus::Completed);
    // The second derivation fills the budget; the third is refused outright.
    assert_eq!(
        f.execute(&f.grant(2, 1)).unwrap().status(),
        ExecutionStatus::Completed
    );
    let third = f.grant(3, 1);
    assert_eq!(f.execute(&third), Err(Error::QuotaExceeded));
    assert_eq!(f.result(&third), Err(Error::NotFound));
    // A request that sends no management call closes without the exhausted budget.
    let mut rejected = f.grant(4, 1);
    rejected.max_cycles = 1;
    assert_eq!(
        f.execute(&rejected).unwrap().outcome,
        ExecutionOutcome::Failed(Error::QuotaExceeded)
    );
    f.upgrade();
    assert_eq!(f.execute(&first), Ok(result));
    assert_eq!(f.execute(&third), Err(Error::QuotaExceeded));
    f.ic.advance_time(Duration::from_secs(24 * 60 * 60));
    let accepted = f.grant(3, 1);
    assert_eq!(
        f.execute(&accepted).unwrap().status(),
        ExecutionStatus::Completed
    );
}

#[test]
fn cose_unsent_calls_fail_without_trapping_or_consuming_budgets() {
    let f = CoseFixture::new(2);
    // Allocate the result/home tables before reducing liquid cycles, so this
    // probes dispatch rather than memory growth.
    let mut warmup = f.grant(1, 1);
    warmup.max_cycles = 1;
    assert_eq!(
        f.execute(&warmup).unwrap().outcome,
        ExecutionOutcome::Failed(Error::QuotaExceeded)
    );
    let status = f.ic.canister_status(f.cose, None).unwrap();
    let idle: u128 = status.idle_cycles_burned_per_day.0.try_into().unwrap();
    let threshold = (f.ic.cycle_balance(f.cose) - 50_000_000_000) * 86_400 / idle;
    f.ic.update_canister_settings(
        f.cose,
        None,
        pocket_ic::CanisterSettings {
            freezing_threshold: Some(Nat::from(threshold)),
            ..Default::default()
        },
    )
    .unwrap();
    let grant = f.grant(1, 2);
    // Pre-check rejects before committing state or consuming budgets, so the
    // exact same grant can succeed once the canister is topped up.
    assert!(matches!(
        f.execute(&grant),
        Err(Error::Unavailable(detail)) if detail.contains("insufficient liquid cycles")
    ));
    assert_eq!(f.result(&grant), Err(Error::NotFound));
    assert_eq!(f.stats().executions_today, 0);
    assert_eq!(f.stats().cycles_today, 0);
    f.ic.add_cycles(f.cose, 1_000_000_000_000_000);
    f.upgrade();
    assert_eq!(
        f.execute(&grant).unwrap().status(),
        ExecutionStatus::Completed
    );
    assert_eq!(
        f.execute(&f.grant(1, 3)).unwrap().status(),
        ExecutionStatus::Completed
    );
}

#[test]
fn cose_authenticates_the_configured_home_before_new_requests_and_replays() {
    let f = CoseFixture::new(1000);
    let grant = f.grant(1, 1);
    let check = || {
        // A Principal that is no configured home is refused before execution.
        assert_refused(&f.ic, f.cose, person(99), "execute", (&grant,));
        for wrong_cose in [false, true] {
            let mut wrong = grant.clone();
            if wrong_cose {
                wrong.home_cose = person(99);
            } else {
                wrong.home_user = person(99);
            }
            assert_eq!(f.execute(&wrong), Err(Error::Forbidden));
        }
    };
    check();
    assert_eq!(f.result(&grant), Err(Error::NotFound));
    assert_eq!(
        f.execute(&grant).unwrap().status(),
        ExecutionStatus::Completed
    );
    check();
    let denied: Result<ExecutionResult> = query(
        &f.ic,
        f.cose,
        person(99),
        "get_execution",
        (&grant.account_id, grant.request_id),
    );
    assert_eq!(denied, Err(Error::Forbidden));
    // Default-deny inspect_message refuses unknown methods, replicated queries,
    // anonymous maintenance, and oversized payloads before execution.
    assert_refused(
        &f.ic,
        f.cose,
        Principal::anonymous(),
        "nonexistent_method",
        (),
    );
    assert_refused(&f.ic, f.cose, Principal::anonymous(), "cose_stats", ());
    assert_refused(
        &f.ic,
        f.cose,
        Principal::anonymous(),
        "root_public_key",
        (&grant.account_id, 1u64),
    );
    assert_refused(
        &f.ic,
        f.cose,
        person(99),
        "prune_executions",
        (None::<AccountId>,),
    );
    assert!(
        f.ic.update_call(f.cose, f.home, "execute", vec![0u8; 2048])
            .is_err()
    );
    // Proposals to add a home show how much shared active capacity is in use.
    let rendered: std::result::Result<String, String> = query(
        &f.ic,
        f.cose,
        person(99),
        "validate_admin_add_user_home",
        (person(80),),
    );
    assert!(
        rendered
            .unwrap()
            .ends_with("All homes share this executor's 1 of 10000000 active accounts.")
    );
    let rendered: std::result::Result<String, String> = query(
        &f.ic,
        f.cose,
        person(99),
        "validate_admin_add_user_home",
        (f.home,),
    );
    assert!(
        rendered
            .unwrap()
            .ends_with("1 of 10000000 active accounts. Already listed; no change.")
    );
}

#[test]
#[ignore = "requires DMSG_PRE_COSE_WASM built from schema 10"]
fn cose_upgrades_real_schema_10_results_and_daily_usage() {
    let old = std::env::var_os("DMSG_PRE_COSE_WASM").expect("schema 10 Wasm");
    let f = CoseFixture::with_module(10, std::fs::read(old).unwrap());
    assert_eq!(f.stats().max_accounts, 1_000_000);
    let grant = f.grant(1, 1);
    let key = f.execute(&grant).unwrap();
    assert_eq!(key.status(), ExecutionStatus::Completed);
    let expired = f.expired(2, 1);
    let failed = f.execute(&expired).unwrap();
    assert_eq!(failed.outcome, ExecutionOutcome::Failed(Error::Expired));

    f.upgrade();
    assert_eq!(f.execute(&grant), Ok(key.clone()));
    assert_eq!(f.result(&expired), Ok(failed));
    let stats = f.runtime_stats();
    assert_eq!(
        (stats.active_accounts, stats.results, stats.expiry_entries),
        (2, 2, 2)
    );
    assert_eq!(
        (stats.executions_today, stats.cycles_today),
        (1, key.cycles_charged)
    );
    f.ic.advance_time(Duration::from_millis(2 * DAY));
    f.prune(None);
    assert_eq!(f.stats().accounts, 0);
    assert_eq!(f.execute(&grant), Err(Error::ResultExpired));
}

#[test]
fn cose_returned_unknown_survives_upgrade_retires_after_ttl_and_migrates_schema_10() {
    use dmsg_runtime::storage::compact_bytes;
    use ic_stable_structures::{
        RestrictedMemory, StableBTreeMap, StableCell,
        memory_manager::{MemoryId, MemoryManager},
    };
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

    let f = CoseFixture::new(1000);
    f.set_account_limits(CoseAccountLimits {
        daily_failures: 64,
        ..Default::default()
    })
    .unwrap();
    let first = f.grant(1, 1);
    let mut unknown = f.execute(&first).unwrap();
    assert_eq!(unknown.status(), ExecutionStatus::Completed);
    unknown.outcome = ExecutionOutcome::Unknown(Error::ExecutionUnknown);
    // Fault-inject a legacy schema 10 layout directly into stable memory:
    // account 1 holds a text-encoded "Unknown" entry + full schema 10 result body,
    // account 9 holds an idle legacy empty Home tombstone (must be dropped on upgrade).
    let memory = Rc::new(RefCell::new(f.ic.get_stable_memory(f.cose)));
    let manager = MemoryManager::init(memory.clone());
    let mut cfg_cell = StableCell::<Vec<u8>, _>::init(
        RestrictedMemory::new(manager.get(MemoryId::new(0)), 0..127),
        vec![],
    );
    let mut cfg_map: BTreeMap<u8, cbor2::Value> = cbor2::from_slice(cfg_cell.get()).unwrap();
    cfg_map.insert(1, 10u64.into());
    cfg_cell.set(cbor2::to_vec(&cfg_map).unwrap());

    let mut homes = StableBTreeMap::<Vec<u8>, Vec<u8>, _>::init(manager.get(MemoryId::new(1)));
    let account_key = first.account_id.to_vec();
    let mut home: BTreeMap<u8, cbor2::Value> =
        cbor2::from_slice(&homes.get(&account_key).unwrap()).unwrap();
    let mut metadata: BTreeMap<u64, BTreeMap<u8, cbor2::Value>> =
        cbor2::from_slice(&cbor2::to_vec(&home[&4]).unwrap()).unwrap();
    metadata
        .get_mut(&1)
        .unwrap()
        .insert(4, cbor2::Value::Text("Unknown".into()));
    metadata.get_mut(&1).unwrap().remove(&5);
    home.insert(2, 1u64.into()); // legacy closed_sequence
    home.insert(
        4,
        cbor2::from_slice(&cbor2::to_vec(&metadata).unwrap()).unwrap(),
    );
    homes.insert(account_key.clone(), cbor2::to_vec(&home).unwrap());

    // Idle legacy tombstone from an old UTC day.
    let tombstone = cbor2::Value::Map(vec![
        (2u8.into(), 3u64.into()),
        (4u8.into(), cbor2::Value::Map(vec![])),
        (
            5u8.into(),
            cbor2::Value::Map(vec![
                (1u8.into(), 1u64.into()),
                (2u8.into(), 1u64.into()),
                (3u8.into(), 1u64.into()),
            ]),
        ),
    ]);
    homes.insert(f.account(9).to_vec(), cbor2::to_vec(&tombstone).unwrap());

    let mut results = StableBTreeMap::<Vec<u8>, Vec<u8>, _>::init(manager.get(MemoryId::new(2)));
    results.insert(
        [account_key, 1u64.to_be_bytes().to_vec()].concat(),
        compact_bytes(&unknown),
    );
    // Clear EXPIRY index to emulate schema 10 before MemoryId(3) existed.
    let mut expiry = StableBTreeMap::<[u8; 28], (), _>::init(manager.get(MemoryId::new(3)));
    expiry.clear_new();
    drop((cfg_cell, homes, results, expiry, manager));
    f.ic.set_stable_memory(
        f.cose,
        memory.borrow().clone(),
        pocket_ic::common::rest::BlobCompression::NoCompression,
    );

    f.upgrade();
    let rt = f.runtime_stats();
    assert!(!rt.legacy_migration_pending);
    assert_eq!(rt.active_accounts, 1); // tombstone account 9 evicted on upgrade!
    assert_eq!(rt.active_unknown, 1);
    assert_eq!(f.execute(&first), Ok(unknown.clone()));
    let mut conflict = first.clone();
    conflict.max_cycles -= 1;
    assert_eq!(f.execute(&conflict), Err(Error::IdempotencyConflict));
    for sequence in 2..=64 {
        assert_eq!(
            f.execute(&f.expired(1, sequence)).unwrap().outcome,
            ExecutionOutcome::Failed(Error::Expired)
        );
    }
    // After 2 days, the 63 terminal results expire while Unknown (7d TTL) stays retained.
    f.ic.advance_time(Duration::from_millis(2 * DAY));
    let cleaned = f.prune(None);
    assert_eq!(cleaned.results_removed, 63);
    f.upgrade();
    assert_eq!(f.result(&first), Ok(unknown.clone()));
    assert_eq!(f.execute(&first), Ok(unknown));
    assert_eq!(
        f.execute(&f.grant(1, 65)).unwrap().status(),
        ExecutionStatus::Completed
    );

    // After the 7-day Unknown TTL passes, Unknown retires too (unblocking reconcile_execution).
    f.ic.advance_time(Duration::from_millis(6 * DAY));
    let cleaned = f.prune(None);
    assert!(cleaned.results_removed >= 1);
    assert_eq!(f.result(&first), Err(Error::NotFound));
    assert_eq!(f.execute(&first), Err(Error::ResultExpired));
    assert_eq!(f.runtime_stats().active_unknown, 0);
    assert_eq!(f.stats().accounts, 0);
}

#[test]
fn cose_budget_change_keeps_key_identity_and_current_usage() {
    let f = CoseFixture::new(2);
    let first = f.grant(1, 1);
    let completed = f.execute(&first).unwrap();
    // Four 128-page buckets (config+global, homes, results, lazy expiry index) plus header.
    assert!(f.ic.get_stable_memory(f.cose).len() <= (1 + 4 * 128) * 65_536);
    assert_eq!(
        f.execute(&f.grant(2, 1)).unwrap().status(),
        ExecutionStatus::Completed
    );
    let third = f.grant(3, 1);
    assert_eq!(f.execute(&third), Err(Error::QuotaExceeded));
    let governance = f.config.governance;
    let set_budget = |caller: Principal, executions: u32, cycles: u128| -> Result<()> {
        update(
            &f.ic,
            f.cose,
            caller,
            "admin_set_daily_budget",
            (executions, cycles),
        )
    };
    let cycles = f.config.daily_cycles;
    let rendered: std::result::Result<String, String> = query(
        &f.ic,
        f.cose,
        Principal::anonymous(),
        "validate_admin_set_daily_budget",
        (4u32, cycles * 2),
    );
    assert!(rendered.unwrap().contains("4 derivations"));
    // Zero budgets are accepted for emergency pauses and survive upgrades.
    let pause_preview: std::result::Result<String, String> = query(
        &f.ic,
        f.cose,
        Principal::anonymous(),
        "validate_admin_set_daily_budget",
        (0u32, cycles),
    );
    assert!(pause_preview.unwrap().contains("emergency pause"));
    assert_refused(
        &f.ic,
        f.cose,
        f.home,
        "admin_set_daily_budget",
        (4u32, cycles * 2),
    );
    set_budget(governance, 0, cycles).unwrap();
    f.upgrade();
    // Replays still work while paused; new requests (including expired/failed) are refused.
    assert_eq!(f.execute(&first), Ok(completed.clone()));
    assert_eq!(f.execute(&f.expired(6, 1)), Err(Error::QuotaExceeded));
    // Per-home pause blocks new work and lets the user home reconcile old grants.
    set_budget(governance, 4, cycles * 2).unwrap();
    let pause_home: Result<()> = update(
        &f.ic,
        f.cose,
        governance,
        "admin_set_home_paused",
        (f.home, true),
    );
    assert_eq!(pause_home, Ok(()));
    assert!(matches!(f.execute(&third), Err(Error::Unavailable(_))));
    assert_eq!(f.result(&first), Ok(completed.clone()));
    assert_eq!(f.execute(&first), Ok(completed.clone()));
    let mut missing = f.expired(6, 1);
    missing.approved_at -= 60 * MINUTE;
    missing.expires_at -= 60 * MINUTE;
    assert_eq!(f.execute(&missing), Err(Error::ResultExpired));
    let resume_home: Result<()> = update(
        &f.ic,
        f.cose,
        governance,
        "admin_set_home_paused",
        (f.home, false),
    );
    assert_eq!(resume_home, Ok(()));
    f.upgrade();
    assert_eq!(f.execute(&first), Ok(completed));
    assert_eq!(
        f.execute(&third).unwrap().status(),
        ExecutionStatus::Completed
    );
    assert_eq!(
        f.execute(&f.grant(4, 1)).unwrap().status(),
        ExecutionStatus::Completed
    );
    assert_eq!(f.execute(&f.grant(5, 1)), Err(Error::QuotaExceeded));
    // Lowering the limit must not clear already-used counts.
    set_budget(governance, 2, cycles).unwrap();
    assert_eq!(f.execute(&f.grant(5, 1)), Err(Error::QuotaExceeded));
    let state: KeyState = query(&f.ic, f.cose, Principal::anonymous(), "key_state", ());
    assert_eq!(state.config, f.config);
    // The retained successful result keeps its conservative cost upper bound.
    assert!(f.result(&first).unwrap().cycles_cost_upper_bound > 0);
    // A paused home still reports Unavailable for new work even when the account window is full.
    f.set_account_limits(CoseAccountLimits {
        daily_failures: 64,
        ..Default::default()
    })
    .unwrap();
    for seq in 1..=64 {
        assert_eq!(
            f.execute(&f.expired(7, seq)).unwrap().outcome,
            ExecutionOutcome::Failed(Error::Expired)
        );
    }
    let pause_full: Result<()> = update(
        &f.ic,
        f.cose,
        governance,
        "admin_set_home_paused",
        (f.home, true),
    );
    assert_eq!(pause_full, Ok(()));
    assert!(matches!(
        f.execute(&f.grant(7, 65)),
        Err(Error::Unavailable(_))
    ));
}

#[test]
fn cose_idle_cleanup_is_admin_gated_index_driven_and_auto_scheduled() {
    let f = CoseFixture::new(1000);
    let mut grants = vec![];
    for account in 1..=70 {
        let mut grant = f.grant(account, 1);
        grant.max_cycles = 1;
        f.execute(&grant).unwrap();
        grants.push(grant);
    }
    assert_eq!(f.stats().accounts, 70);
    assert_refused(
        &f.ic,
        f.cose,
        person(72),
        "prune_executions",
        (None::<AccountId>,),
    );
    // Nothing expired yet: index-driven prune inspects 0 accounts.
    let early = f.prune(None);
    assert_eq!((early.homes_scanned, early.results_removed), (0, 0));
    assert_eq!(early.next_after, None);
    assert!(f.runtime_stats().next_cleanup_at.is_some());

    // Advancing past retention lets the on-demand background timer evict all 70
    // expired results AND remove every idle Home row automatically.
    f.ic.advance_time(Duration::from_millis(2 * DAY));
    for _ in 0..5 {
        f.ic.tick();
    }
    assert_eq!(f.stats().results, 0);
    assert_eq!(f.stats().accounts, 0);
    assert_eq!(f.runtime_stats().expiry_entries, 0);
    assert_eq!(f.runtime_stats().next_cleanup_at, None);
    for grant in grants {
        assert_eq!(f.result(&grant), Err(Error::NotFound));
        assert_eq!(f.execute(&grant), Err(Error::ResultExpired));
    }
    assert_eq!(
        f.execute(&f.grant(1, 2)).unwrap().status(),
        ExecutionStatus::Completed
    );
}

#[test]
fn cose_settles_budgets_to_the_charged_fee() {
    let f = CoseFixture::new(1000);
    let root = f.execute(&f.grant(1, 1)).unwrap();
    assert_eq!(root.status(), ExecutionStatus::Completed);
    assert!(root.cycles_charged > 0 && root.cycles_charged < root.cycles_cost_upper_bound);
    println!(
        "cose_charged root={} root_upper_bound={}",
        root.cycles_charged, root.cycles_cost_upper_bound
    );
    let stats = f.stats();
    assert_eq!(
        (
            stats.accounts,
            stats.max_accounts,
            stats.results,
            stats.in_flight,
            stats.unknown
        ),
        (1, DEFAULT_COSE_MAX_ACTIVE_ACCOUNTS, 1, 0, 0)
    );
    assert_eq!(stats.budget_day, time(&f.ic) / DAY);
    assert_eq!(
        (stats.executions_today, stats.cycles_today),
        (1, root.cycles_charged)
    );
    assert!(stats.stable_pages > 0 && stats.cycles > 0);
    // Default tight per-account limit allows 5 derivations/day and blocks the 6th.
    for sequence in 2..=DEFAULT_COSE_ACCOUNT_DAILY_EXECUTIONS as u64 {
        assert_eq!(
            f.execute(&f.grant(1, sequence)).unwrap().status(),
            ExecutionStatus::Completed
        );
    }
    assert_eq!(f.execute(&f.grant(1, 6)), Err(Error::QuotaExceeded));
    // Raising limits via governance proves budgets settle to actual charged fee
    // (20 * 26.15B = ~523B fits under 700B, whereas 20 * 68.3B = ~1.36T would not).
    f.set_account_limits(CoseAccountLimits {
        daily_executions: 25,
        daily_cycles: 700_000_000_000,
        ..Default::default()
    })
    .unwrap();
    for sequence in 6..=20 {
        assert_eq!(
            f.execute(&f.grant(1, sequence)).unwrap().status(),
            ExecutionStatus::Completed
        );
    }
    assert_eq!(f.stats().cycles_today, 20 * root.cycles_charged);
}

#[test]
fn cose_upgrade_without_stopping_records_abandoned_calls_as_unknown() {
    let f = CoseFixture::new(1000);
    let first = f.grant(1, 1);
    let call =
        f.ic.submit_call(
            f.cose,
            f.home,
            "execute",
            candid::encode_args((&first,)).unwrap(),
        )
        .unwrap();
    f.ic.tick();
    assert_eq!(
        f.result(&first).unwrap().status(),
        ExecutionStatus::Executing
    );
    assert_eq!(f.stats().in_flight, 1);
    f.upgrade_without_stopping();
    for _ in 0..40 {
        f.ic.tick();
    }
    // The reply reached the new module, which has no callback for it.
    assert!(f.ic.await_call(call).is_err());
    let unknown = ExecutionResult {
        outcome: ExecutionOutcome::Unknown(Error::ExecutionUnknown),
        ..f.result(&first).unwrap()
    };
    // The post-upgrade 0-delay timer automatically records abandoned calls as Unknown.
    assert_eq!(f.result(&first), Ok(unknown.clone()));
    assert_eq!(f.stats().unknown, 1);
    assert_eq!(f.runtime_stats().active_unknown, 1);
    assert_eq!(
        f.execute(&f.grant(1, 2)).unwrap().status(),
        ExecutionStatus::Completed
    );
    let stats = f.stats();
    assert_eq!((stats.in_flight, stats.unknown), (0, 1));
    // The original request is not derived again.
    assert_eq!(f.execute(&first), Ok(unknown));
    assert_eq!(
        f.execute(&f.expired(1, 65)).unwrap().outcome,
        ExecutionOutcome::Failed(Error::Expired)
    );
    // Governance cannot retire Unknown before expires_at, preventing re-dispatch.
    let too_early: Result<()> = update(
        &f.ic,
        f.cose,
        f.config.governance,
        "admin_retire_unknown",
        (&first.account_id, first.request_id),
    );
    assert_eq!(too_early, Err(Error::Pending));
    // Once past expires_at, governance can retire Unknown immediately.
    f.ic.advance_time(Duration::from_millis(2 * MINUTE));
    f.ic.tick();
    let preview: std::result::Result<String, String> = query(
        &f.ic,
        f.cose,
        Principal::anonymous(),
        "validate_admin_retire_unknown",
        (&first.account_id, first.request_id),
    );
    assert!(
        preview
            .unwrap()
            .contains("Retire Unknown execution sequence 1")
    );
    let retired: Result<()> = update(
        &f.ic,
        f.cose,
        f.config.governance,
        "admin_retire_unknown",
        (&first.account_id, first.request_id),
    );
    assert_eq!(retired, Ok(()));
    assert_eq!(f.runtime_stats().active_unknown, 0);
    let closed = f.result(&first).unwrap();
    assert_eq!(closed.outcome, ExecutionOutcome::ResultExpired);
    assert_eq!(f.execute(&first), Ok(closed));
    let failures = f.runtime_stats().failed_today;
    f.ic.advance_time(Duration::from_millis(60 * MINUTE));
    f.prune(None);
    assert_eq!(f.result(&first), Err(Error::NotFound));
    assert_eq!(f.execute(&first), Err(Error::ResultExpired));
    assert_eq!(f.runtime_stats().failed_today, failures);
}

#[test]
fn cose_offline_pin_matches_the_initialized_production_key() {
    use dmsg_protocol::cose_pins::{KeySource, content_root_public_key, master_key_pin};

    let ic = PocketIcBuilder::new()
        .with_nns_subnet()
        .with_application_subnet()
        .with_fiduciary_subnet()
        .build();
    for tampered in [false, true] {
        let cose = ic.create_canister();
        ic.add_cycles(cose, 10_000_000_000_000_000);
        let mut master =
            master_key_pin(KeySource::PocketIc, cose, &Environment::Production, "key_1").unwrap();
        let pin = master.expected_fingerprint;
        if tampered {
            master.expected_fingerprint = Hash::new([1; 32]);
        }
        let config = CoseInit {
            issuer_namespace: NAMESPACE.into(),
            environment: Environment::Production,
            executing_canister: cose,
            user_homes: vec![person(70)],
            governance: person(71),
            derivation_version: 2,
            master,
            daily_executions: 10,
            daily_cycles: 10_000_000_000_000,
        };
        ic.install_canister(
            cose,
            wasm("dmsg_cose"),
            candid::encode_one(&config).unwrap(),
            None,
        );
        let initialized: Result<KeyState> =
            update(&ic, cose, Principal::anonymous(), "initialize_keys", ());
        if tampered {
            assert_eq!(initialized, Err(Error::IntegrityFailed));
        } else {
            let state = initialized.unwrap();
            assert_eq!(state.initialization, Initialization::Ready);
            assert_eq!(state.fingerprint, Some(pin));
            // Clients pin the same derived key for their recovery envelopes.
            let described: Result<KeyDescriptor> = query(
                &ic,
                cose,
                Principal::anonymous(),
                "root_public_key",
                (AccountId([1; 12]), 1u64),
            );
            let expected_pk = content_root_public_key(
                KeySource::PocketIc,
                cose,
                &Environment::Production,
                "key_1",
            )
            .unwrap();
            assert_eq!(described.unwrap().public_key.as_slice(), expected_pk);
            // certified_root_public_key authenticates the key fingerprint via IC certified_data.
            let certified: Result<CertifiedKeyDescriptor> = query(
                &ic,
                cose,
                Principal::anonymous(),
                "certified_root_public_key",
                (AccountId([1; 12]), 1u64),
            );
            let certified = certified.unwrap();
            assert_eq!(certified.key.public_key.as_slice(), expected_pk);
            let root_key = ic.root_key().unwrap();
            let (cert_fp, _) = dmsg_protocol::authentication::verify_certified_root(
                &certified.certificate,
                cose,
                &root_key,
                time(&ic),
            )
            .unwrap();
            assert_eq!(cert_fp, pin);
            // Tampering public_key breaks equality with the certified fingerprint.
            assert_ne!(cert_fp, dmsg_protocol::sha256(&[0u8; 96]));
        }
    }
}

#[test]
fn cose_tolerates_clock_skew_and_caps_zero_budget_failures() {
    let f = CoseFixture::new(1000);
    // +30s future approved_at succeeds under default cross-subnet skew tolerance.
    let mut skewed = f.grant(1, 1);
    skewed.approved_at = time(&f.ic) + 30_000;
    skewed.expires_at = skewed.approved_at + MINUTE;
    assert_eq!(
        f.execute(&skewed).unwrap().status(),
        ExecutionStatus::Completed
    );
    // +31s exceeds the default 30s tolerance.
    let mut too_far = f.grant(1, 2);
    too_far.approved_at = time(&f.ic) + 31_000;
    too_far.expires_at = too_far.approved_at + MINUTE;
    assert_eq!(f.execute(&too_far), Err(Error::Expired));

    // Default daily_failures = 16 blocks the 17th zero-budget failed write.
    for seq in 1..=DEFAULT_COSE_ACCOUNT_DAILY_FAILURES as u64 {
        let mut low = f.grant(2, seq);
        low.max_cycles = 1;
        assert_eq!(
            f.execute(&low).unwrap().outcome,
            ExecutionOutcome::Failed(Error::QuotaExceeded)
        );
    }
    let mut over = f.grant(2, 17);
    over.max_cycles = 1;
    assert_eq!(f.execute(&over), Err(Error::QuotaExceeded));
    assert_eq!(
        f.runtime_stats().failed_today,
        DEFAULT_COSE_ACCOUNT_DAILY_FAILURES
    );
}

// A full cleanup pass: 64 idle accounts, each with 64 expired results.
// Run with --ignored after building the release Wasm.
#[test]
#[ignore = "cleanup page profile for dmsg_cose builds"]
fn cose_cleanup_page_profile() {
    let f = CoseFixture::new(1000);
    f.set_account_limits(CoseAccountLimits {
        daily_failures: 64,
        ..Default::default()
    })
    .unwrap();
    for account in 1..=64u8 {
        for sequence in 1..=64 {
            assert_eq!(
                f.execute(&f.expired(account, sequence)).unwrap().outcome,
                ExecutionOutcome::Failed(Error::Expired)
            );
        }
    }
    f.ic.advance_time(Duration::from_millis(2 * DAY));
    let before = f.ic.cycle_balance(f.cose);
    let mut removed = 0u64;
    let mut pages = 0u32;
    let mut cursor = None;
    loop {
        let cleaned = f.prune(cursor);
        pages += 1;
        removed += u64::from(cleaned.results_removed);
        cursor = cleaned.next_after;
        if cursor.is_none() {
            break;
        }
    }
    // The on-demand background timer runs concurrently across update rounds,
    // so verify total reclaimed results across manual + timer cleanup.
    let rt = f.runtime_stats();
    assert_eq!(rt.pruned_total, 4096);
    assert_eq!(f.stats().results, 0);
    assert_eq!(f.stats().accounts, 0);
    println!(
        "cose_cleanup_page pages={pages} manual_removed={removed} total_pruned={} cycles={}",
        rt.pruned_total,
        before - f.ic.cycle_balance(f.cose)
    );
}
