use crate::{calls::ChargeGuard, store::*};
use candid::{Nat, Principal};
use dmsg_protocol::{agent::*, *};
use dmsg_runtime::admin::{self, Validation, hex, validation};
use dmsg_runtime::storage::{CompactStored, MapExt};
use dmsg_runtime::{self as stable};
use dmsg_types::{handle::*, *};
use icrc_ledger_types::{
    icrc1::account::Account,
    icrc2::transfer_from::{TransferFromArgs, TransferFromError},
};
use std::ops::Bound;

fn now() -> u64 {
    nanos_to_millis(ic_cdk::api::time())
}

fn check_admin(caller: Principal) -> Result<()> {
    admin::check_admin(caller, with_cfg(|c| c.init.governance))
}

fn check_intent(i: &HandleIntent, action: HandleAction, canister_id: Principal) -> Result<()> {
    ensure(
        i.handle_canister == canister_id
            && i.action == action
            && normalize_handle(&i.handle)? == i.handle,
        Error::IntegrityFailed,
    )?;
    nonzero(i.op_id.as_slice())?;
    nonzero(i.account_id.as_slice())
}

// The user home that allocated the account, named by the ID's fingerprint.
fn user_home(c: &Config, account: &AccountId) -> Result<Principal> {
    account_home(
        &c.init.environment,
        &c.init.issuer_namespace,
        &c.init.user_homes,
        account,
    )
    .ok_or(Error::NotFound)
}

// Returns false when the home is already listed.
fn check_home(init: &HandleInit, home: Principal) -> Result<bool> {
    check_user_home(
        &init.environment,
        &init.issuer_namespace,
        &init.user_homes,
        home,
    )
}

async fn consume(home: Principal, i: &HandleIntent) -> Result<()> {
    let r: Result<()> = stable::call(home, "consume_handle_authorization", (i,)).await?;
    r
}

fn check_registration_homes(init: &HandleInit, homes: &[Principal]) -> Result<()> {
    ensure_valid(
        homes
            .iter()
            .enumerate()
            .all(|(i, h)| init.user_homes.contains(h) && !homes[..i].contains(h)),
        "registration homes must be distinct listed user homes",
    )
}

// Charges pay the revenue account directly; the registry holds no funds.
fn check_revenue(account: &Account, canister_id: Principal) -> Result<()> {
    ensure_valid(
        authenticated(account.owner).is_ok() && account.owner != canister_id,
        "revenue account",
    )
}

#[ic_cdk::init]
fn init(args: HandleInit) {
    validate_namespace(&args.issuer_namespace).expect("issuer namespace");
    validate_user_homes(&args.environment, &args.issuer_namespace, &args.user_homes)
        .expect("user homes");
    check_registration_homes(&args, &args.registration_homes).expect("registration homes");
    check_revenue(&args.revenue, ic_cdk::api::canister_self()).expect("revenue account");
    authenticated(args.ledger).expect("ledger");
    authenticated(args.governance).expect("governance");
    assert!(
        args.ledger_fee < MIN_HANDLE_PRICE && args.max_pending > 0 && args.max_pending <= 10_000
    );
    let c = Config {
        schema: STABLE_SCHEMA,
        init: args,
        progress: SnapshotProgress {
            snapshot: None,
            imported: 0,
            rolling_digest: Hash::new([0; 32]),
            last_handle: None,
            sealed: false,
        },
        event_tip: Hash::new([0; 32]),
        pending: 0,
    };
    // The empty tree is certified too, so absence proofs verify before any name.
    ic_cdk::api::certified_data_set(TREE.with_borrow(|t| t.root_hash()));
    save_cfg(c);
}

#[ic_cdk::post_upgrade]
fn post_upgrade() {
    let started = ic_cdk::api::performance_counter(0);
    // Schema 11 adds the owner index, built once from the active names.
    if with_cfg(|c| c.schema) == 10 {
        index_owners();
        let mut c = cfg();
        c.schema = STABLE_SCHEMA;
        save_cfg(c);
    }
    assert_eq!(
        with_cfg(|c| c.schema),
        STABLE_SCHEMA,
        "explicit stable-state migration required"
    );
    // Node hashes persist in stable memory; only the root is republished.
    ic_cdk::api::certified_data_set(TREE.with_borrow(|t| t.root_hash()));
    ic_cdk::println!(
        "handle_upgrade names={} instructions={}",
        NAMES.with_borrow(|t| t.len()),
        ic_cdk::api::performance_counter(0) - started,
    );
}

#[ic_cdk::query]
fn get_handle_config() -> HandleInit {
    with_cfg(|c| c.init.clone())
}

/// Append a user home. Its `dmsg_user` must name this canister as
/// `handle_canister` and share the environment and issuer namespace.
#[ic_cdk::update]
fn admin_add_user_home(home: Principal) -> Result<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    if with_cfg(|c| check_home(&c.init, home))? {
        let mut c = cfg();
        c.init.user_homes.push(home);
        save_cfg(c);
    }
    Ok(())
}

#[ic_cdk::query]
fn validate_admin_add_user_home(home: Principal) -> Validation {
    validation(with_cfg(|c| {
        Ok(admin::user_home_payload(
            &c.init.environment,
            &c.init.issuer_namespace,
            home,
            check_home(&c.init, home)?,
        ))
    }))
}

/// Replace the homes accepting new accounts. An empty list closes registration.
#[ic_cdk::update]
fn admin_set_registration_homes(homes: Vec<Principal>) -> Result<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    let mut c = cfg();
    check_registration_homes(&c.init, &homes)?;
    if c.init.registration_homes != homes {
        c.init.registration_homes = homes;
        save_cfg(c);
    }
    Ok(())
}

#[ic_cdk::query]
fn validate_admin_set_registration_homes(homes: Vec<Principal>) -> Validation {
    validation(with_cfg(|c| {
        check_registration_homes(&c.init, &homes).map(|()| {
            let list = |homes: &[Principal]| {
                homes
                    .iter()
                    .map(Principal::to_text)
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            format!(
                "Accept new accounts at [{}] (currently [{}]).{}",
                list(&homes),
                list(&c.init.registration_homes),
                admin::unchanged(c.init.registration_homes != homes, "Same homes"),
            )
        })
    }))
}

fn check_fee(fee: u128) -> Result<()> {
    ensure(fee < MIN_HANDLE_PRICE, Error::FeeBlocked)
}

#[ic_cdk::update]
fn update_ledger_fee(fee: u128) -> Result<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    check_fee(fee)?;
    let mut c = cfg();
    if c.init.ledger_fee != fee {
        c.init.ledger_fee = fee;
        save_cfg(c);
    }
    Ok(())
}

#[ic_cdk::query]
fn validate_update_ledger_fee(fee: u128) -> Validation {
    validation(check_fee(fee).map(|()| {
        format!("Set the handle registry ledger fee to {fee} base units for new registrations.")
    }))
}

/// Send the charges of new registrations to `account`. Operations already
/// started keep their payee.
#[ic_cdk::update]
fn admin_set_revenue(account: Account) -> Result<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    check_revenue(&account, ic_cdk::api::canister_self())?;
    let mut c = cfg();
    if c.init.revenue != account {
        c.init.revenue = account;
        save_cfg(c);
    }
    Ok(())
}

#[ic_cdk::query]
fn validate_admin_set_revenue(account: Account) -> Validation {
    validation(with_cfg(|c| {
        check_revenue(&account, ic_cdk::api::canister_self()).map(|()| {
            format!(
                "Send new handle registration charges to {account} (currently {}).{}",
                c.init.revenue,
                admin::unchanged(c.init.revenue != account, "Same account"),
            )
        })
    }))
}

// Returns false when the same snapshot is already recorded.
fn check_begin(c: &Config, snapshot: &LegacySnapshot) -> Result<bool> {
    if let Some(existing) = &c.progress.snapshot {
        ensure(existing == snapshot, Error::IdempotencyConflict)?;
        return Ok(false);
    }
    ensure(
        !c.progress.sealed && snapshot.count <= 1_000_000,
        Error::QuotaExceeded,
    )?;
    authenticated(snapshot.source_canister)?;
    nonzero(snapshot.snapshot_id.as_slice())?;
    Ok(true)
}

#[ic_cdk::update]
fn begin_legacy_snapshot(snapshot: LegacySnapshot) -> Result<()> {
    check_admin(ic_cdk::api::msg_caller())?;
    if with_cfg(|c| check_begin(c, &snapshot))? {
        let mut c = cfg();
        c.progress.snapshot = Some(snapshot);
        save_cfg(c);
    }
    Ok(())
}

#[ic_cdk::query]
fn validate_begin_legacy_snapshot(snapshot: LegacySnapshot) -> Validation {
    validation(with_cfg(|c| check_begin(c, &snapshot)).map(|fresh| {
        format!(
            "Begin legacy snapshot {} from {}: {} entries, entries digest {}, freeze version {}.{}",
            hex(snapshot.snapshot_id.as_slice()),
            snapshot.source_canister,
            snapshot.count,
            hex(snapshot.entries_digest.as_slice()),
            snapshot.freeze_version,
            admin::unchanged(fresh, "Already recorded"),
        )
    }))
}

// A batch may repeat imported entries, but its new entries must start at the
// current position, so a batch executed out of order cannot leave a gap.
fn check_import<'a>(
    c: &Config,
    snapshot_id: Hash,
    offset: u64,
    entries: &'a [LegacyReservation],
) -> Result<(SnapshotProgress, Vec<&'a LegacyReservation>)> {
    let snapshot = c.progress.snapshot.as_ref().ok_or(Error::NotFound)?;
    ensure(
        snapshot.snapshot_id == snapshot_id && !c.progress.sealed && offset <= c.progress.imported,
        Error::VersionConflict,
    )?;
    ensure(
        !entries.is_empty() && entries.len() <= 256,
        Error::QuotaExceeded,
    )?;
    let mut progress = c.progress.clone();
    let mut inserts = Vec::with_capacity(entries.len());
    for (position, e) in (offset..).zip(entries) {
        ensure_valid(
            normalize_handle(&e.handle)? == e.handle && e.frozen_admins.len() <= 16,
            "legacy record",
        )?;
        authenticated(e.legacy_owner)?;
        // Frozen administrators claim as callers, so each must be a real identity.
        e.frozen_admins
            .iter()
            .try_for_each(|admin| authenticated(*admin))?;
        if position < c.progress.imported {
            ensure(
                LEGACY.with_borrow(|t| t.load(e.handle.as_bytes())).as_ref() == Some(e),
                Error::IdempotencyConflict,
            )?;
            continue;
        }
        ensure_valid(
            progress
                .last_handle
                .as_ref()
                .is_none_or(|last| last < &e.handle),
            "snapshot entries must be sorted and unique",
        )?;
        progress.rolling_digest = digest("dmsg/legacy-entry/v1", &(progress.rolling_digest, e));
        progress.imported += 1;
        progress.last_handle = Some(e.handle.clone());
        inserts.push(e);
    }
    ensure(progress.imported <= snapshot.count, Error::IntegrityFailed)?;
    Ok((progress, inserts))
}

#[ic_cdk::update]
fn import_legacy_handles(
    snapshot_id: Hash,
    offset: u64,
    entries: Vec<LegacyReservation>,
) -> Result<SnapshotProgress> {
    check_admin(ic_cdk::api::msg_caller())?;
    let (progress, inserts) = with_cfg(|c| check_import(c, snapshot_id, offset, &entries))?;
    if !inserts.is_empty() {
        LEGACY.with_borrow_mut(|t| {
            for e in inserts {
                t.put(e.handle.as_bytes(), e);
            }
        });
        let mut c = cfg();
        c.progress = progress.clone();
        save_cfg(c);
    }
    Ok(progress)
}

#[ic_cdk::query]
fn validate_import_legacy_handles(
    snapshot_id: Hash,
    offset: u64,
    entries: Vec<LegacyReservation>,
) -> Validation {
    validation(
        with_cfg(|c| check_import(c, snapshot_id, offset, &entries)).map(|(progress, inserts)| {
            format!(
                "Import legacy handles {}..={} at offset {offset} into snapshot {}: {} entries, {} new; {} of {} imported afterwards.",
                entries[0].handle,
                entries[entries.len() - 1].handle,
                hex(snapshot_id.as_slice()),
                entries.len(),
                inserts.len(),
                progress.imported,
                progress.snapshot.as_ref().map_or(0, |s| s.count),
            )
        }),
    )
}

// Returns false when the snapshot is already sealed.
fn check_seal(c: &Config) -> Result<bool> {
    if c.progress.sealed {
        return Ok(false);
    }
    let s = c.progress.snapshot.as_ref().ok_or(Error::NotFound)?;
    ensure(
        c.progress.imported == s.count && c.progress.rolling_digest == s.entries_digest,
        Error::IntegrityFailed,
    )?;
    Ok(true)
}

#[ic_cdk::update]
fn seal_legacy_snapshot() -> Result<SnapshotProgress> {
    check_admin(ic_cdk::api::msg_caller())?;
    let mut c = cfg();
    if !check_seal(&c)? {
        return Ok(c.progress);
    }
    c.progress.sealed = true;
    let progress = c.progress.clone();
    save_cfg(c);
    Ok(progress)
}

#[ic_cdk::query]
fn validate_seal_legacy_snapshot() -> Validation {
    validation(with_cfg(|c| {
        let fresh = check_seal(c)?;
        let s = c.progress.snapshot.as_ref().ok_or(Error::NotFound)?;
        Ok(format!(
            "Seal legacy snapshot {} with {} imported entries and open new registrations.{}",
            hex(s.snapshot_id.as_slice()),
            c.progress.imported,
            admin::unchanged(fresh, "Already sealed"),
        ))
    }))
}

// The caller persists the updated config together with its other local changes.
// No await or fallible business validation may follow the first write.
fn commit_name(
    c: &mut Config,
    name: &str,
    display_handle: Option<String>,
    from: Option<AccountId>,
    to: AccountId,
    version: u64,
    at: u64,
) -> HandleRecord {
    let event = HandleEvent {
        sequence: EVENTS.with(|t| t.len()),
        previous: c.event_tip,
        handle: name.into(),
        from,
        to,
        version,
        at,
        legacy_snapshot: c
            .progress
            .snapshot
            .as_ref()
            .expect("sealed snapshot")
            .snapshot_id,
    };
    let tip = digest("dmsg/handle-event/v1", &event);
    EVENTS.with(|t| {
        t.append(&CompactStored::new(&event))
            .expect("append handle event")
    });
    c.event_tip = tip;
    let r = HandleRecord {
        handle: name.into(),
        display_handle,
        owner_account: to,
        version,
        event_tip: tip,
    };
    NAMES.with_borrow_mut(|t| t.put(&name_key(name), &r));
    OWNERS.with_borrow_mut(|t| {
        if let Some(from) = &from {
            t.remove(&owner_key(from, name));
        }
        t.insert(owner_key(&to, name));
    });
    certify(name);
    r
}

#[ic_cdk::update]
async fn claim_legacy_handle(intent: HandleIntent, snapshot_id: Hash) -> Result<HandleRecord> {
    let caller = ic_cdk::api::msg_caller();
    check_intent(
        &intent,
        HandleAction::ClaimLegacy,
        ic_cdk::api::canister_self(),
    )?;
    let key = op_key(&intent.account_id, intent.op_id);
    let fingerprint = digest("dmsg/handle-claim/v1", &(&intent, snapshot_id));
    with_cfg(|c| {
        ensure(
            c.progress.sealed
                && c.progress
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.snapshot_id == snapshot_id),
            Error::VersionConflict,
        )
    })?;
    let legacy = LEGACY
        .with_borrow(|t| t.load(intent.handle.as_bytes()))
        .ok_or(Error::NotFound)?;
    ensure(!legacy.quarantined, Error::Locked)?;
    let owner_is_name = legacy.legacy_name_principal == Some(legacy.legacy_owner);
    ensure(
        if owner_is_name {
            legacy.frozen_admins.contains(&caller) && caller != legacy.legacy_owner
        } else {
            caller == legacy.legacy_owner
        },
        Error::Forbidden,
    )?;
    ensure(
        intent.target_account.is_none()
            && intent.expected_version == 0
            && intent.terms_digest
                == digest(
                    "dmsg/legacy-claim/v1",
                    &(snapshot_id, &legacy, &intent.account_id),
                ),
        Error::IntegrityFailed,
    )?;
    if let Some(r) = ownership_replay(&key, &fingerprint)? {
        return Ok(r);
    }
    ensure(record(&intent.handle).is_none(), Error::IdempotencyConflict)?;
    with_cfg(check_name_capacity)?;
    let home = with_cfg(|c| user_home(c, &intent.account_id))?;
    consume(home, &intent).await?;
    if let Some(r) = ownership_replay(&key, &fingerprint)? {
        return Ok(r);
    }
    ensure(record(&intent.handle).is_none(), Error::IdempotencyConflict)?;
    let mut c = cfg();
    check_name_capacity(&c)?;
    let at = now();
    let result = commit_name(&mut c, &intent.handle, None, None, intent.account_id, 1, at);
    save_ownership(&key, fingerprint, result.clone());
    save_cfg(c);
    Ok(result)
}

// Lock the name and account when dispatching the fixed ledger charge.
// Authorization-only requests do not reserve a name between messages.
#[ic_cdk::update]
async fn register_handle(registration: Registration) -> Result<HandleOperation> {
    let canister_id = ic_cdk::api::canister_self();
    let i = &registration.intent;
    check_intent(i, HandleAction::Register, canister_id)?;
    ensure(
        ic_cdk::api::msg_caller() == registration.payer.owner,
        Error::AuthRequired,
    )?;
    let key = op_key(&i.account_id, i.op_id);
    let fp = digest("dmsg/handle-registration/v1", &registration);
    if let Some(o) = registration_replay(&key, &fp)? {
        return Ok(o);
    }
    with_cfg(|c| check_registration(c, &registration))?;
    check_available(&i.handle)?;
    with_cfg(|c| check_pending(c, &i.account_id))?;
    let home = with_cfg(|c| user_home(c, &i.account_id))?;
    consume(home, i).await?;
    // Configuration, locks and capacity can all change during authorization.
    if let Some(o) = registration_replay(&key, &fp)? {
        return Ok(o);
    }
    let mut c = cfg();
    let amount = check_registration(&c, &registration)?;
    check_pending(&c, &i.account_id)?;
    check_available(&i.handle)?;
    let o = HandleOperation {
        registration,
        digest: fp,
        phase: HandlePhase::Charging,
        amount,
        payee: c.init.revenue,
        created_at: now(),
        memo: digest("dmsg/handle-memo/v1", &(canister_id, key)),
        ledger_block: None,
    };
    let args = transfer_args(&o)?;
    let _call = ChargeGuard::acquire(key)?;
    let i = &o.registration.intent;
    LOCKS.with_borrow_mut(|t| t.insert(i.handle.as_bytes().to_vec(), key.into_array()));
    ACTIVE_ACCOUNTS.with_borrow_mut(|t| t.insert(i.account_id.0));
    save_op(&key, &o);
    c.pending += 1;
    save_cfg(c);
    charge(&key, args, false).await
}

// Replays stay cheap and independent of current quote configuration.
fn registration_replay(key: &Hash, fingerprint: &Hash) -> Result<Option<HandleOperation>> {
    let Ok(o) = op(key) else { return Ok(None) };
    ensure(o.digest == *fingerprint, Error::IdempotencyConflict)?;
    Ok(Some(o))
}

fn check_registration(c: &Config, registration: &Registration) -> Result<u128> {
    ensure(c.progress.sealed, Error::LegacyWriteDisabled)?;
    let i = &registration.intent;
    ensure(!is_reserved_handle(&i.handle), Error::Forbidden)?;
    if let Some(display) = &registration.display_handle {
        ensure_valid(
            normalize_handle(display)? == i.handle,
            "handle display spelling",
        )?;
    }
    let amount = price(&i.handle)
        .checked_sub(c.init.ledger_fee)
        .ok_or(Error::FeeBlocked)?;
    ensure(registration.fee == c.init.ledger_fee, Error::FeeBlocked)?;
    ensure(
        i.target_account.is_none()
            && i.expected_version == 0
            && i.terms_digest
                == registration_terms_digest(
                    c.init.ledger,
                    &registration.payer,
                    amount,
                    registration.fee,
                    registration.display_handle.as_deref(),
                ),
        Error::IntegrityFailed,
    )?;
    Ok(amount)
}

fn check_available(name: &str) -> Result<()> {
    ensure(
        !NAMES.with_borrow(|t| t.contains(&name_key(name)))
            && !LEGACY.with_borrow(|t| t.contains(name.as_bytes()))
            && !LOCKS.with_borrow(|t| t.contains_key(&name.as_bytes().to_vec())),
        Error::VersionConflict,
    )
}

fn check_pending(c: &Config, account_id: &AccountId) -> Result<()> {
    check_name_capacity(c)?;
    ensure(
        c.pending < c.init.max_pending
            && !ACTIVE_ACCOUNTS.with_borrow(|t| t.contains(&account_id.0)),
        Error::QuotaExceeded,
    )
}

fn check_name_capacity(c: &Config) -> Result<()> {
    // Pending charges already own a slot, so a concurrent claim cannot consume
    // the capacity needed to commit a debit that has left this canister.
    ensure(
        NAMES.with_borrow(|t| t.len()) + u64::from(c.pending) < MAX_ACTIVE_NAMES,
        Error::QuotaExceeded,
    )
}

fn release(c: &mut Config, o: &HandleOperation) {
    LOCKS.with_borrow_mut(|t| t.remove(&o.registration.intent.handle.as_bytes().to_vec()));
    ACTIVE_ACCOUNTS.with_borrow_mut(|t| t.remove(&o.registration.intent.account_id.0));
    c.pending = c.pending.checked_sub(1).expect("pending accounting");
}

fn transfer_args(o: &HandleOperation) -> Result<TransferFromArgs> {
    Ok(TransferFromArgs {
        spender_subaccount: None,
        from: o.registration.payer,
        to: o.payee,
        amount: Nat::from(o.amount),
        fee: Some(Nat::from(o.registration.fee)),
        memo: Some(o.memo.to_vec().into()),
        created_at_time: Some(millis_to_nanos(o.created_at)?),
    })
}

// The caller persists `Charging` before this call. A retry of an unknown
// charge stays unknown unless the ledger proves payment.
async fn charge(key: &Hash, args: TransferFromArgs, was_unknown: bool) -> Result<HandleOperation> {
    let response: std::result::Result<
        std::result::Result<Nat, TransferFromError>,
        stable::CallFailure,
    > = stable::call_classified(with_cfg(|c| c.init.ledger), "icrc2_transfer_from", (args,)).await;
    let at = now();
    // Reload after await; the guard excludes another charge or reconciliation.
    let o = op(key)?;
    match response {
        Ok(Ok(block))
        | Ok(Err(TransferFromError::Duplicate {
            duplicate_of: block,
        })) => match dmsg_runtime::ledger::block_index(block) {
            Ok(block) => finish_paid(key, o, block, at),
            Err(_) => charge_unknown(key, o),
        },
        // This rejection cannot resolve the previous ambiguous attempt.
        Ok(Err(_)) if was_unknown => charge_unknown(key, o),
        Ok(Err(error)) => reject(key, o, error.to_string()),
        Err(failure) if failure.preserves_unknown(was_unknown) => charge_unknown(key, o),
        Err(_) => reject(key, o, "ledger call not executed".into()),
    }
}

fn charge_unknown(key: &Hash, mut o: HandleOperation) -> Result<HandleOperation> {
    o.phase = HandlePhase::ChargeUnknown;
    save_op(key, &o);
    Err(Error::ExecutionUnknown)
}

// A definitive nonexecution releases both locks; the operation ID stays spent.
fn reject(key: &Hash, mut o: HandleOperation, reason: String) -> Result<HandleOperation> {
    o.phase = HandlePhase::Rejected {
        reason: reason.clone(),
    };
    save_op(key, &o);
    let mut c = cfg();
    release(&mut c, &o);
    save_cfg(c);
    Err(Error::Unavailable(reason))
}

fn finish_paid(key: &Hash, mut o: HandleOperation, block: u64, at: u64) -> Result<HandleOperation> {
    ensure(
        matches!(o.phase, HandlePhase::Charging | HandlePhase::ChargeUnknown),
        Error::VersionConflict,
    )?;
    let i = &o.registration.intent;
    ensure(
        LOCKS.with_borrow(|t| t.get(&i.handle.as_bytes().to_vec())) == Some(key.into_array())
            && !NAMES.with_borrow(|t| t.contains(&name_key(&i.handle))),
        Error::VersionConflict,
    )?;
    o.ledger_block = Some(block);
    let mut c = cfg();
    // Ownership, receipt and lock release commit in the same callback.
    commit_name(
        &mut c,
        &i.handle,
        o.registration.display_handle.clone(),
        None,
        i.account_id,
        1,
        at,
    );
    o.phase = HandlePhase::Committed;
    save_op(key, &o);
    release(&mut c, &o);
    save_cfg(c);
    Ok(o)
}

// Retry an uncertain charge, including Charging left behind by a lost callback.
#[ic_cdk::update]
async fn commit_handle(account_id: AccountId, op_id: Hash) -> Result<HandleOperation> {
    let key = op_key(&account_id, op_id);
    let mut o = op(&key)?;
    ensure(
        ic_cdk::api::msg_caller() == o.registration.payer.owner,
        Error::AuthRequired,
    )?;
    match o.phase {
        HandlePhase::ChargeUnknown | HandlePhase::Charging => {}
        HandlePhase::Committed => return Ok(o),
        HandlePhase::Rejected { .. } => return Err(Error::VersionConflict),
    }
    let _call = ChargeGuard::acquire(key)?;
    let args = transfer_args(&o)?;
    o.phase = HandlePhase::Charging;
    save_op(&key, &o);
    charge(&key, args, true).await
}

#[ic_cdk::update]
async fn reconcile_handle_charge(
    account_id: AccountId,
    op_id: Hash,
    block: u64,
) -> Result<HandleOperation> {
    let key = op_key(&account_id, op_id);
    let o = op(&key)?;
    if o.phase == HandlePhase::Committed {
        return Ok(o);
    }
    ensure(
        matches!(o.phase, HandlePhase::Charging | HandlePhase::ChargeUnknown),
        Error::VersionConflict,
    )?;
    let _call = ChargeGuard::acquire(key)?;
    let tx = dmsg_runtime::ledger::read_transfer(with_cfg(|c| c.init.ledger), block).await?;
    let canister_id = ic_cdk::api::canister_self();
    ensure(
        tx.from == o.registration.payer
            && tx.to == o.payee
            && tx.amount == o.amount
            && tx.memo == Some(o.memo.to_vec())
            && tx.created_at_time == Some(millis_to_nanos(o.created_at)?)
            && tx.spender
                == Some(Account {
                    owner: canister_id,
                    subaccount: None,
                }),
        Error::IntegrityFailed,
    )?;
    let at = now();
    finish_paid(&key, op(&key)?, block, at)
}

#[ic_cdk::update]
async fn transfer_handle(from: HandleIntent, accept: HandleIntent) -> Result<HandleRecord> {
    let canister_id = ic_cdk::api::canister_self();
    check_intent(&from, HandleAction::Transfer, canister_id)?;
    check_intent(&accept, HandleAction::AcceptTransfer, canister_id)?;
    ensure(
        from.account_id != accept.account_id
            && from.target_account.as_ref() == Some(&accept.account_id)
            && accept.target_account.as_ref() == Some(&from.account_id)
            && from.handle == accept.handle
            && from.expected_version == accept.expected_version
            && from.op_id == accept.op_id,
        Error::IntegrityFailed,
    )?;
    let terms = digest(
        "dmsg/handle-transfer/v1",
        &(
            canister_id,
            &from.handle,
            &from.account_id,
            &accept.account_id,
            from.expected_version,
            from.op_id,
        ),
    );
    ensure(
        from.terms_digest == terms && accept.terms_digest == terms,
        Error::IntegrityFailed,
    )?;
    let key = op_key(&from.account_id, from.op_id);
    let fingerprint = digest("dmsg/transfer/v1", &(&from, &accept));
    if let Some(record) = ownership_replay(&key, &fingerprint)? {
        return Ok(record);
    }
    let r = record(&from.handle).ok_or(Error::NotFound)?;
    ensure(
        r.owner_account == from.account_id
            && r.version == from.expected_version
            && r.version < u64::MAX,
        Error::VersionConflict,
    )?;
    let (from_home, accept_home) = with_cfg(|c| -> Result<_> {
        Ok((
            user_home(c, &from.account_id)?,
            user_home(c, &accept.account_id)?,
        ))
    })?;
    // One call checks both authorizations when a single home holds both accounts.
    if from_home == accept_home {
        let authorized: Result<()> = stable::call(
            from_home,
            "consume_handle_transfer_authorizations",
            (&from, &accept),
        )
        .await?;
        authorized?;
    } else {
        consume(from_home, &from).await?;
        consume(accept_home, &accept).await?;
    }
    let at = now();
    if let Some(record) = ownership_replay(&key, &fingerprint)? {
        return Ok(record);
    }
    let current = record(&from.handle).ok_or(Error::NotFound)?;
    ensure(current == r, Error::VersionConflict)?;
    let mut c = cfg();
    let result = commit_name(
        &mut c,
        &from.handle,
        r.display_handle.clone(),
        Some(from.account_id),
        accept.account_id,
        r.version + 1,
        at,
    );
    save_ownership(&key, fingerprint, result.clone());
    save_cfg(c);
    Ok(result)
}

#[ic_cdk::query]
fn resolve_handle_certified(handles: Vec<String>) -> Result<CertifiedBatch> {
    ensure(
        !handles.is_empty() && handles.len() <= MAX_BATCH,
        Error::QuotaExceeded,
    )?;
    let keys: Result<Vec<_>> = handles
        .iter()
        .map(|h| normalize_handle(h).map(String::into_bytes))
        .collect();
    let keys = keys?;
    let certificate = stable::query_certificate()?;
    // Names that share a bucket read it once.
    let mut buckets = std::collections::BTreeMap::new();
    TREE.with_borrow(|t| {
        stable::certified_batch(ic_cdk::api::canister_self(), keys, certificate, |key| {
            let bucket = handle_bucket(std::str::from_utf8(key).expect("canonical handle"));
            let names = buckets
                .entry(bucket)
                .or_insert_with(|| bucket_names(bucket));
            let value = names
                .binary_search_by(|(name, _)| name.as_slice().cmp(key))
                .ok()
                .map(|i| names[i].1.clone());
            (value, t.witness(bucket, names, key))
        })
    })
}

/// The account's names in byte order after `after`, at most `take` (1–64).
/// Uncertified: a client proves each with `resolve_handle_certified`.
#[ic_cdk::query]
fn account_handles(
    account_id: AccountId,
    after: Option<String>,
    take: u16,
) -> Result<Vec<HandleRecord>> {
    ensure(
        take > 0 && usize::from(take) <= MAX_BATCH,
        Error::QuotaExceeded,
    )?;
    let prefix = account_id.as_slice().to_vec();
    let start = match &after {
        Some(name) => Bound::Excluded(owner_key(&account_id, &normalize_handle(name)?)),
        None => Bound::Included(prefix.clone()),
    };
    OWNERS.with_borrow(|t| {
        t.range((start, Bound::Unbounded))
            .take_while(|key| key.starts_with(&prefix))
            .take(usize::from(take))
            .map(|key| {
                let name = std::str::from_utf8(&key[prefix.len()..])
                    .map_err(|_| Error::IntegrityFailed)?;
                record(name).ok_or(Error::IntegrityFailed)
            })
            .collect()
    })
}

#[ic_cdk::query]
fn get_handle_operation(account_id: AccountId, op_id: Hash) -> Result<HandleOperation> {
    op(&op_key(&account_id, op_id))
}

// Uncertified by design: a claim rechecks the exact frozen record on chain, so
// a forged reply can only make the claim fail.
#[ic_cdk::query]
fn get_legacy_reservation(handle: String) -> Result<Option<LegacyReservation>> {
    let name = normalize_handle(&handle)?;
    Ok(LEGACY.with_borrow(|t| t.load(name.as_bytes())))
}

/// Whether `handle` is reserved by system or brand policy and cannot be newly
/// registered. Existing active names and frozen legacy reservations are
/// unaffected.
#[ic_cdk::query]
fn is_handle_reserved(handle: String) -> Result<bool> {
    let name = normalize_handle(&handle)?;
    Ok(is_reserved_handle(&name))
}

#[ic_cdk::query]
fn snapshot_progress() -> SnapshotProgress {
    with_cfg(|c| c.progress.clone())
}

#[ic_cdk::query]
fn get_handle_event(sequence: u64) -> Option<HandleEvent> {
    EVENTS.with(|t| t.get(sequence).map(CompactStored::into_inner))
}
