//! Durable, bounded, event-driven settlement work. Only fixed order destinations are paid.
//!
//! Priority invariant: allocated transfers (`TRANSFER_DUE`) always drain FIRST before
//! new `Job::Order` rows are allocated into transfers, preventing concentrated expiry
//! spikes from accumulating pending transfers past the ledger's 24-hour `TooOld` window.
use crate::{
    api::now,
    checkout,
    checkout_model::{Order, Transfer},
    checkout_store, store,
};
use dmsg_runtime::storage::{MapExt, Stored};
use dmsg_types::{integration_billing::*, *};
use ic_stable_structures::{
    DefaultMemoryImpl, StableBTreeMap, StableCell, memory_manager::VirtualMemory,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    time::Duration,
};

type Memory = VirtualMemory<DefaultMemoryImpl>;
const BATCH: usize = 32;
const PARALLEL_TRANSFERS: usize = 16;
const MAX_BACKOFF_MS: u64 = 60 * MINUTE;
const FEE_BLOCKED_RETRY_MS: u64 = DAY;
/// Grace window beyond `HISTORY_MS` (30d) before background auto-sweep runs, so manual
/// `sweep_checkout_history` callers remain deterministic at day 30–36 while unattended
/// canisters still archive settled, abandoned, and rejected orders automatically.
const AUTO_SWEEP_GRACE_MS: u64 = 7 * DAY;
const BACKLOG_REARM_MS: u64 = 5_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Backfill {
    // Schema 8 completed the settlement pass without indexing unfunded orders for expiry.
    // Use a new order cursor so existing installations also visit those rows.
    // Older cursors restart safely: scheduling is idempotent.
    order_expiry_after: Option<Hash>,
    transfer_after: Option<Hash>,
    order_expiry_done: bool,
    transfers_done: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    Order(Hash),
    Transfer(Hash),
}

impl Job {
    fn key(self) -> Vec<u8> {
        let (kind, id) = match self {
            Self::Order(id) => (0, id),
            Self::Transfer(id) => (1, id),
        };
        [vec![kind], id.to_vec()].concat()
    }

    fn from_key(key: &[u8]) -> Self {
        let id = Hash::new(key[1..].try_into().expect("settlement job id"));
        match key[0] {
            0 => Self::Order(id),
            1 => Self::Transfer(id),
            _ => panic!("settlement job kind"),
        }
    }
}

thread_local! {
    static RUNNING: Cell<bool> = const { Cell::new(false) };
    static ARMED: Cell<Option<(ic_cdk_timers::TimerId, u64)>> = const { Cell::new(None) };
    static NEXT_BACKFILL_AT: Cell<u64> = const { Cell::new(0) };
    // Exponential backoff counters for failing jobs and paused FeeBlocked orders (heap-only).
    static FAILURES: RefCell<BTreeMap<Vec<u8>, u8>> = const { RefCell::new(BTreeMap::new()) };
    static FEE_BLOCKED: RefCell<Vec<Hash>> = const { RefCell::new(Vec::new()) };
    // Deadline -> job, and job -> deadline, so rescheduling never duplicates work.
    static DUE: RefCell<StableBTreeMap<Vec<u8>, Stored<()>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(31)));
    static JOBS: RefCell<StableBTreeMap<Vec<u8>, Stored<u64>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(32)));
    static BACKFILL: RefCell<StableCell<Stored<Backfill>, Memory>> =
        RefCell::new(StableCell::init(store::memory(33), Stored(Backfill::default())));
    // A subset of DUE, drained ahead of `Job::Order` allocation.
    static TRANSFER_DUE: RefCell<StableBTreeMap<Vec<u8>, Stored<()>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(34)));
}

fn due_key(key: &[u8], at: u64) -> Vec<u8> {
    [at.to_be_bytes().as_slice(), key].concat()
}

fn backfill_transfers_done() -> bool {
    BACKFILL.with_borrow(|t| t.get().0.transfers_done)
}

fn backfill_done() -> bool {
    BACKFILL.with_borrow(|t| {
        let b = &t.get().0;
        b.order_expiry_done && b.transfers_done
    })
}

fn earliest_due() -> Option<u64> {
    DUE.with_borrow(|t| {
        t.first_key_value()
            .map(|(key, _)| u64::from_be_bytes(key[..8].try_into().expect("settlement deadline")))
    })
}

fn arm_at(now_ms: u64, target_ms: u64) {
    if !cfg!(target_arch = "wasm32") {
        // Avoid calling `ic0.global_timer_set` inside host unit tests while keeping `run()` checked.
        let _ = run;
        return;
    }
    let existing = ARMED.with(Cell::get);
    if let Some((id, armed_at)) = existing {
        if armed_at <= target_ms {
            return;
        }
        ic_cdk_timers::clear_timer(id);
    }
    let delay = Duration::from_millis(target_ms.saturating_sub(now_ms));
    let id = ic_cdk_timers::set_timer(delay, run());
    ARMED.with(|cell| cell.set(Some((id, target_ms))));
}

fn next_backfill_at(now_ms: u64) -> Option<u64> {
    (!backfill_done()).then(|| {
        let due_at = NEXT_BACKFILL_AT.with(Cell::get);
        if due_at == 0 {
            now_ms.saturating_add(MINUTE)
        } else {
            due_at
        }
    })
}

fn next_wake_at(now_ms: u64) -> Option<u64> {
    if crate::store::cert_migration_pending() {
        return Some(now_ms.saturating_add(BACKLOG_REARM_MS));
    }
    let next_job = earliest_due();
    let next_sweep = checkout_store::earliest_expiry()
        .map(|deadline| deadline.saturating_add(AUTO_SWEEP_GRACE_MS));
    let next = [next_job, next_sweep, next_backfill_at(now_ms)]
        .into_iter()
        .flatten()
        .min()?;
    Some(if next <= now_ms {
        now_ms.saturating_add(BACKLOG_REARM_MS)
    } else {
        next
    })
}

fn arm_next(now_ms: u64) {
    if let Some(wake) = next_wake_at(now_ms) {
        arm_at(now_ms, wake);
    }
}

/// Notify the event-driven timer that an archival deadline was recorded.
pub(crate) fn note_expiry(deadline: u64, at: u64) {
    arm_at(at, deadline.saturating_add(AUTO_SWEEP_GRACE_MS).max(at.saturating_add(MINUTE)));
}

fn schedule(job: Job, at: Option<u64>, now_ms: u64, force_transfer_index: bool) {
    let key = job.key();
    let old = JOBS.with_borrow(|t| t.load(&key));
    if old == at {
        if force_transfer_index
            && matches!(job, Job::Transfer(_))
            && let Some(deadline) = at
        {
            let dk = due_key(&key, deadline);
            TRANSFER_DUE.with_borrow_mut(|t| {
                if !t.contains(&dk) {
                    t.put(&dk, &());
                }
            });
        }
        return;
    }
    if let Some(old) = old {
        let old_dk = due_key(&key, old);
        if matches!(job, Job::Transfer(_)) {
            TRANSFER_DUE.with_borrow_mut(|t| t.delete(&old_dk));
        }
        DUE.with_borrow_mut(|t| t.delete(&old_dk));
        JOBS.with_borrow_mut(|t| t.delete(&key));
    }
    if let Some(deadline) = at {
        let dk = due_key(&key, deadline);
        if matches!(job, Job::Transfer(_)) {
            TRANSFER_DUE.with_borrow_mut(|t| t.put(&dk, &()));
        }
        DUE.with_borrow_mut(|t| t.put(&dk, &()));
        JOBS.with_borrow_mut(|t| t.put(&key, &deadline));
        // Keep at least a 60s window for caller-initiated immediate `process_checkout_transfer`
        // when scheduling outside an active backlog drain.
        if !RUNNING.with(Cell::get) {
            arm_at(now_ms, deadline.max(now_ms.saturating_add(MINUTE)));
        }
    } else {
        FAILURES.with_borrow_mut(|m| m.remove(&key));
    }
}

pub(crate) fn schedule_order(o: &Order, at: u64) {
    let unsettled = o.status == CheckoutStatus::Applied
        && !o.cancellation_pending
        && o.balances
            .get(&o.quote.cash.ledger)
            .is_some_and(|b| b.service > 0 || b.fees > 0);
    schedule(
        Job::Order(o.id),
        unsettled.then(|| o.service_end().max(at)),
        at,
        false,
    );
}

pub(crate) fn schedule_transfer(t: &Transfer, at: u64) {
    schedule_transfer_inner(t, at, !backfill_transfers_done(), false);
}

fn schedule_transfer_inner(t: &Transfer, at: u64, force_index: bool, backoff: bool) {
    let v = &t.view;
    let retryable = match v.status {
        CashTransferStatus::Pending => true,
        CashTransferStatus::InFlight | CashTransferStatus::Unknown => {
            at.saturating_sub(v.created_at_time_ns / 1_000_000) < DAY
                && v.error_code.as_deref() != Some("TooOld")
        }
        CashTransferStatus::Rejected => {
            at.saturating_sub(v.created_at_time_ns / 1_000_000) < DAY
                && matches!(
                    v.error_code.as_deref(),
                    Some("TemporarilyUnavailable" | "NotExecuted")
                )
        }
        CashTransferStatus::Succeeded | CashTransferStatus::Superseded => false,
    };
    let job = Job::Transfer(v.transfer_id);
    let next = if !retryable {
        None
    } else if backoff {
        Some(at.saturating_add(retry_delay(job)))
    } else if v.status == CashTransferStatus::Pending {
        Some(at)
    } else {
        Some(at.saturating_add(MINUTE))
    };
    schedule(job, next, at, force_index);
}

fn backoff_delay(job: Job, error: &Error) -> u64 {
    if matches!(error, Error::FeeBlocked) {
        if let Job::Order(id) = job {
            FEE_BLOCKED.with_borrow_mut(|list| {
                if list.len() < 1024 && !list.contains(&id) {
                    list.push(id);
                }
            });
        }
        return FEE_BLOCKED_RETRY_MS;
    }
    retry_delay(job)
}

fn retry_delay(job: Job) -> u64 {
    let key = job.key();
    let attempt = FAILURES.with_borrow_mut(|m| {
        if m.len() >= 4096 && !m.contains_key(&key) {
            return 6;
        }
        let n = m.entry(key).or_insert(0);
        *n = n.saturating_add(1);
        *n
    });
    let shift = u32::from(attempt.saturating_sub(1).min(6));
    MINUTE.saturating_mul(1u64 << shift).min(MAX_BACKOFF_MS)
}

/// Re-arm any `FeeBlocked` order jobs after governance verifies a new ledger fee.
pub(crate) fn wake_fee_blocked(at: u64) {
    let ids = FEE_BLOCKED.with_borrow_mut(std::mem::take);
    for id in ids {
        let job = Job::Order(id);
        if JOBS.with_borrow(|t| t.load(&job.key())).is_some() {
            FAILURES.with_borrow_mut(|m| m.remove(&job.key()));
            schedule(job, Some(at), at, false);
        }
    }
}

/// Only hot records can retain money or pending transfers. New writes are
/// indexed immediately, including writes behind a backfill cursor.
fn backfill(at: u64) {
    let mut cursor = BACKFILL.with_borrow(|t| t.get().0.clone());
    if cursor.order_expiry_done && cursor.transfers_done {
        return;
    }
    if !cursor.transfers_done {
        let rows = checkout_store::settlement_transfers(cursor.transfer_after, BATCH / 2);
        for t in &rows {
            schedule_transfer_inner(t, at, true, false);
        }
        cursor.transfer_after = rows.last().map(|t| t.view.transfer_id);
        cursor.transfers_done = rows.len() < BATCH / 2;
    }
    if !cursor.order_expiry_done {
        let rows = checkout_store::settlement_orders(cursor.order_expiry_after, BATCH / 2);
        for o in &rows {
            schedule_order(o, at);
            checkout_store::index_order_expiry(o);
        }
        cursor.order_expiry_after = rows.last().map(|o| o.id);
        cursor.order_expiry_done = rows.len() < BATCH / 2;
    }
    BACKFILL.with_borrow_mut(|t| t.set(Stored(cursor)));
}

fn maybe_backfill(at: u64) {
    if !backfill_done() && at >= NEXT_BACKFILL_AT.with(Cell::get) {
        backfill(at);
        NEXT_BACKFILL_AT.with(|cell| {
            cell.set(if backfill_done() {
                0
            } else {
                at.saturating_add(MINUTE)
            });
        });
    }
}

fn due_in(
    t: &StableBTreeMap<Vec<u8>, Stored<()>, Memory>,
    at: u64,
    take: usize,
) -> Vec<(Job, u64)> {
    t.range(..=due_key(&[255; 33], at))
        .take(take)
        .map(|row| {
            let key = row.key();
            (
                Job::from_key(&key[8..]),
                u64::from_be_bytes(key[..8].try_into().expect("settlement deadline")),
            )
        })
        .collect()
}

/// Drain `TRANSFER_DUE` FIRST up to `BATCH`. Only when all due transfers fit in the
/// current batch do we allocate new `Job::Order` items — at most `(BATCH - transfers) / 2`
/// per batch so even orders generating 2 transfers (revenue + fee reserve) can never
/// outrun transfer dispatch and trigger `TooOld` expiry avalanches.
fn due(at: u64) -> Vec<(Job, u64)> {
    let mut jobs = TRANSFER_DUE.with_borrow(|t| due_in(t, at, BATCH));
    let spare = BATCH.saturating_sub(jobs.len());
    let max_orders = spare / 2;
    if max_orders == 0 {
        return jobs;
    }
    let mut added = 0;
    for entry in DUE.with_borrow(|t| due_in(t, at, BATCH)) {
        if added == max_orders {
            break;
        }
        if matches!(entry.0, Job::Order(_)) {
            jobs.push(entry);
            added += 1;
        }
    }
    jobs
}

/// Re-arm the event-driven timer after init or upgrade; idle canisters arm nothing.
pub(crate) fn start(at: u64) {
    ARMED.with(|cell| cell.set(None));
    NEXT_BACKFILL_AT.with(|cell| {
        cell.set(if backfill_done() {
            0
        } else {
            at.saturating_add(MINUTE)
        });
    });
    if crate::store::cert_migration_pending() {
        arm_at(at, at.saturating_add(BACKLOG_REARM_MS));
        return;
    }
    let next_job = earliest_due();
    let next_sweep = checkout_store::earliest_expiry()
        .map(|deadline| deadline.saturating_add(AUTO_SWEEP_GRACE_MS));
    if let Some(target) = [next_job, next_sweep, next_backfill_at(at)]
        .into_iter()
        .flatten()
        .min()
    {
        arm_at(at, target.max(at.saturating_add(MINUTE)));
    }
}

struct Running;

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.with(|running| running.set(false));
    }
}

async fn run() {
    ARMED.with(|cell| cell.set(None));
    if RUNNING.with(|running| running.replace(true)) {
        return;
    }
    let _running = Running;
    let caller = ic_cdk::api::canister_self();
    let mut at = now();
    crate::store::step_cert_migration(512);
    maybe_backfill(at);
    let batch = due(at);
    let mut orders = Vec::new();
    let mut transfers = Vec::new();
    for (job, deadline) in batch {
        match job {
            Job::Order(id) => orders.push((id, deadline)),
            Job::Transfer(id) => transfers.push((id, deadline)),
        }
    }
    for (id, deadline) in orders {
        let job = Job::Order(id);
        if JOBS.with_borrow(|t| t.load(&job.key())) != Some(deadline) {
            continue;
        }
        match checkout::settle_revenue(id, at) {
            Ok(()) => {
                FAILURES.with_borrow_mut(|m| m.remove(&job.key()));
            }
            Err(error) => {
                let delay = backoff_delay(job, &error);
                if JOBS.with_borrow(|t| t.load(&job.key())).is_some() {
                    schedule(job, Some(at.saturating_add(delay)), at, false);
                }
                ic_cdk::println!("commerce settlement {job:?}: {error:?}");
            }
        }
    }
    for chunk in transfers.chunks(PARALLEL_TRANSFERS) {
        futures::future::join_all(chunk.iter().map(|&(id, deadline)| async move {
            let job = Job::Transfer(id);
            if JOBS.with_borrow(|t| t.load(&job.key())) != Some(deadline) {
                return;
            }
            let Ok(t) = checkout_store::transfer(id) else {
                schedule(job, None, at, false);
                return;
            };
            if t.view.status != CashTransferStatus::Pending {
                schedule_transfer_inner(&t, at, false, false);
                if !JOBS.with_borrow(|t| t.contains(&job.key())) {
                    return;
                }
            }
            let mut local_at = at;
            let result = checkout::dispatch_transfer(id, caller, true, &mut local_at).await;
            // Settlement attempts persist their outcome without scheduling `at + MINUTE`,
            // so retryable replies record exponential backoff in a single index write.
            match checkout_store::transfer(id) {
                Ok(current) => {
                    schedule_transfer_inner(&current, local_at, !backfill_transfers_done(), true);
                }
                Err(_) => schedule(job, None, local_at, false),
            }
            if let Err(error) = result {
                ic_cdk::println!("commerce settlement {job:?}: {error:?}");
            }
        }))
        .await;
        at = now();
    }
    if earliest_due().is_none_or(|next| next > at) {
        let _ = checkout_store::sweep(caller, at.saturating_sub(AUTO_SWEEP_GRACE_MS));
    }
    arm_next(at);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overdue_orders_do_not_displace_due_transfers_from_every_batch() {
        for i in 0..BATCH + 1 {
            schedule(Job::Order(Hash::new([i as u8; 32])), Some(100), 100, false);
        }
        let transfer = Job::Transfer(Hash::new([99; 32]));
        schedule(transfer, Some(101), 101, false);
        let batch = due(101);
        assert!(batch.contains(&(transfer, 101)));
        assert!(batch.iter().any(|(job, _)| matches!(job, Job::Order(_))));
        // Order allocation is capped to half of the spare slots after draining due transfers.
        assert_eq!(batch.len(), 1 + (BATCH - 1) / 2);
    }

    #[test]
    fn transfer_backlog_drains_first_without_allocating_more_orders() {
        for i in 0..BATCH {
            schedule(Job::Order(Hash::new([i as u8; 32])), Some(100), 100, false);
            schedule(
                Job::Transfer(Hash::new([i as u8; 32])),
                Some(101),
                101,
                false,
            );
        }
        // Full transfer backlog takes all BATCH slots so new 2-leg orders cannot trigger TooOld.
        let batch = due(101);
        assert_eq!(batch.len(), BATCH);
        assert!(
            batch
                .iter()
                .all(|(job, _)| matches!(job, Job::Transfer(_)))
        );
        for (job, _) in batch {
            schedule(job, Some(200), 101, false);
        }
        // Once due transfers are cleared, orders proceed at BATCH / 2 per tick.
        let next = due(101);
        assert_eq!(next.len(), BATCH / 2);
        assert!(next.iter().all(|(job, _)| matches!(job, Job::Order(_))));
        let transfer = Job::Transfer(Hash::new([0; 32]));
        schedule(transfer, None, 200, false);
        assert!(!TRANSFER_DUE.with_borrow(|t| t.contains(&due_key(&transfer.key(), 200))));
    }

    #[test]
    fn fee_blocked_backs_off_for_a_day_and_wakes_on_fee_verification() {
        let id = Hash::new([42; 32]);
        let job = Job::Order(id);
        schedule(job, Some(100), 100, false);
        let delay = backoff_delay(job, &Error::FeeBlocked);
        assert_eq!(delay, DAY);
        schedule(job, Some(100 + delay), 100, false);
        assert!(due(100 + MINUTE).is_empty());
        wake_fee_blocked(100 + MINUTE);
        assert_eq!(due(100 + MINUTE), vec![(job, 100 + MINUTE)]);
    }

    #[test]
    fn transient_failures_use_exponential_backoff_capped_at_one_hour() {
        let job = Job::Order(Hash::new([77; 32]));
        let err = Error::Pending;
        assert_eq!(backoff_delay(job, &err), MINUTE);
        assert_eq!(backoff_delay(job, &err), 2 * MINUTE);
        assert_eq!(backoff_delay(job, &err), 4 * MINUTE);
        assert_eq!(backoff_delay(job, &err), 8 * MINUTE);
        assert_eq!(backoff_delay(job, &err), 16 * MINUTE);
        assert_eq!(backoff_delay(job, &err), 32 * MINUTE);
        assert_eq!(backoff_delay(job, &err), 60 * MINUTE);
        assert_eq!(backoff_delay(job, &err), 60 * MINUTE);
    }

    #[test]
    fn backfill_indexes_transfers_without_waiting_for_all_orders() {
        use crate::checkout_model::{self, Balance, fixture};
        store::set_config(store::Config::new(fixture::init()));
        let at = fixture::base::NOW;
        for i in 0..BATCH + 1 {
            let mut o = Order::new(fixture::base::principal(8), fixture::open());
            o.id = Hash::new([i as u8; 32]);
            checkout_store::save_state(&o);
        }
        let mut o = checkout_store::order(Hash::new([0; 32])).unwrap();
        let ledger = o.quote.cash.ledger;
        o.balances.insert(
            ledger,
            Balance {
                incoming: 100,
                ..Balance::default()
            },
        );
        let mut t = checkout_model::transfer(
            &mut o,
            ledger,
            fixture::base::principal(9).into(),
            100,
            10,
            20,
            at,
        )
        .unwrap();
        checkout_store::save_state(&o);
        checkout_store::save_transfer(&mut t, at);
        let job = Job::Transfer(t.view.transfer_id);
        // A legacy transfer has no scheduling indexes yet.
        schedule(job, None, at, false);
        backfill(at);
        assert!(due(at).contains(&(job, at)));
        assert!(!BACKFILL.with_borrow(|t| t.get().0.order_expiry_done));
        backfill(at);
        backfill(at);
        assert!(BACKFILL.with_borrow(|t| t.get().0.order_expiry_done && t.get().0.transfers_done));
        assert_eq!(due(at), vec![(job, at)]);
    }

    #[test]
    fn completed_schema_8_backfill_still_indexes_abandoned_orders() {
        use crate::checkout_model::fixture;

        #[derive(Serialize)]
        struct Schema8Backfill {
            orders_done: bool,
            transfers_done: bool,
        }

        let legacy = dmsg_protocol::canonical(&Schema8Backfill {
            orders_done: true,
            transfers_done: true,
        });
        let cursor: Backfill = cbor2::from_slice(&legacy).unwrap();
        assert!(cursor.transfers_done && !cursor.order_expiry_done);
        BACKFILL.with_borrow_mut(|t| t.set(Stored(cursor)));
        store::set_config(store::Config::new(fixture::init()));
        let mut o = Order::new(fixture::base::principal(8), fixture::open());
        o.status = CheckoutStatus::AwaitingFunding;
        checkout_store::save_state(&o);
        let deadline = o.archive_after().unwrap();
        assert_eq!(checkout_store::earliest_expiry(), None);
        backfill(deadline);
        assert_eq!(checkout_store::earliest_expiry(), Some(deadline));
        assert_eq!(checkout_store::sweep(fixture::base::principal(8), deadline).orders, 1);
        assert_eq!(
            checkout_store::order(o.id).unwrap().authorization,
            o.authorization
        );
    }

    #[test]
    fn old_backfill_cursors_restart_to_populate_the_transfer_index() {
        #[derive(Serialize)]
        struct OldBackfill {
            phase: u8,
            after: Option<Hash>,
        }
        for phase in 0..=2 {
            let bytes = dmsg_protocol::canonical(&OldBackfill {
                phase,
                after: Some(Hash::new([7; 32])),
            });
            let cursor: Backfill = cbor2::from_slice(&bytes).unwrap();
            assert!(!cursor.order_expiry_done && !cursor.transfers_done);
            assert_eq!(
                (cursor.order_expiry_after, cursor.transfer_after),
                (None, None)
            );
        }
    }

    #[test]
    fn retries_move_behind_other_due_jobs_without_duplication() {
        let first = Job::Order(Hash::new([1; 32]));
        let second = Job::Order(Hash::new([2; 32]));
        schedule(first, Some(100), 100, false);
        schedule(second, Some(101), 101, false);
        assert_eq!(due(101), vec![(first, 100), (second, 101)]);
        schedule(first, Some(200), 101, false);
        assert_eq!(due(101), vec![(second, 101)]);
        schedule(first, Some(200), 101, false);
        assert_eq!(DUE.with_borrow(|t| t.len()), 2);
        schedule(second, None, 200, false);
        assert_eq!(due(200), vec![(first, 200)]);
    }

    #[test]
    fn retries_preserve_unknowns_and_stop_at_definite_rejections_or_the_window() {
        use crate::checkout_model::{self, Balance, fixture};
        let at = fixture::base::NOW;
        let mut o = Order::new(fixture::base::principal(8), fixture::open());
        let ledger = o.quote.cash.ledger;
        o.balances.insert(ledger, Balance::default());
        let mut t = checkout_model::transfer(
            &mut o,
            ledger,
            fixture::base::principal(9).into(),
            100,
            10,
            20,
            at,
        )
        .unwrap();
        let job = Job::Transfer(t.view.transfer_id);
        t.view.status = CashTransferStatus::Unknown;
        t.view.error_code = Some("ExecutionUnknown".into());
        schedule_transfer(&t, at);
        assert_eq!(due(at + MINUTE), vec![(job, at + MINUTE)]);
        schedule_transfer(&t, at + DAY);
        assert!(due(at + 2 * DAY).is_empty());
        t.view.status = CashTransferStatus::Rejected;
        t.view.error_code = Some("BadFee".into());
        schedule_transfer(&t, at);
        assert!(due(at + MINUTE).is_empty());
        t.view.error_code = Some("TemporarilyUnavailable".into());
        schedule_transfer(&t, at);
        assert_eq!(due(at + MINUTE), vec![(job, at + MINUTE)]);
        t.view.status = CashTransferStatus::Succeeded;
        schedule_transfer(&t, at);
        assert!(due(at + MINUTE).is_empty());
    }

    #[test]
    fn a_settled_order_drops_the_slot_reserved_before_settlement() {
        use crate::checkout_model::fixture;
        store::set_config(store::Config::new(fixture::init()));
        let at = fixture::base::NOW;
        let mut o = Order::new(fixture::base::principal(8), fixture::open());
        o.status = CheckoutStatus::Applied;
        o.earned_allocated = o.quote.cash.amount_atomic;
        let deadline = o.quote.offer.expires_at_ms;
        checkout_store::save(&mut o, at);
        let job = Job::Order(o.id);
        schedule(job, Some(deadline), at, false);
        assert_eq!(due(deadline), vec![(job, deadline)]);
        crate::checkout::settle_revenue(o.id, deadline).unwrap();
        assert!(JOBS.with_borrow(|t| t.load(&job.key())).is_none());
        assert!(due(deadline).is_empty());
    }

    #[test]
    fn pending_backfill_does_not_throttle_due_settlement_backlog() {
        use crate::checkout_model::fixture;
        store::set_config(store::Config::new(fixture::init()));
        let at = fixture::base::NOW;
        for i in 0..(BATCH / 2 + 2) as u8 {
            let mut open = fixture::open();
            open.quote.offer.operation_id = Hash::new([i + 1; 32]);
            let mut o = Order::new(fixture::base::principal(8), open);
            o.status = CheckoutStatus::AwaitingFunding;
            checkout_store::save_state(&o);
        }
        start(at);
        assert_eq!(NEXT_BACKFILL_AT.with(Cell::get), at + MINUTE);
        // Backfill does not run early during 5s backlog drain ticks.
        maybe_backfill(at + BACKLOG_REARM_MS);
        assert_eq!(
            BACKFILL.with_borrow(|t| t.get().0.order_expiry_after),
            None
        );
        // Due settlement work still wakes after BACKLOG_REARM_MS even while backfill is incomplete.
        let job = Job::Transfer(Hash::new([9; 32]));
        schedule(job, Some(at), at, false);
        assert_eq!(next_wake_at(at), Some(at + BACKLOG_REARM_MS));
        // Once the backlog drains, wake targets the scheduled backfill slot without starving it.
        schedule(job, None, at + BACKLOG_REARM_MS, false);
        assert_eq!(next_wake_at(at + BACKLOG_REARM_MS), Some(at + MINUTE));
        // When the backfill slot arrives, one page advances and sets the next minute boundary.
        maybe_backfill(at + MINUTE);
        assert!(!backfill_done());
        assert_eq!(NEXT_BACKFILL_AT.with(Cell::get), at + 2 * MINUTE);
        assert_eq!(next_wake_at(at + MINUTE), Some(at + 2 * MINUTE));
    }

    #[test]
    fn settlement_backoff_doubles_retry_delay_and_resets_on_terminal_status() {
        use crate::checkout_model::{self, Balance, fixture};
        let at = fixture::base::NOW;
        let mut o = Order::new(fixture::base::principal(8), fixture::open());
        let ledger = o.quote.cash.ledger;
        o.balances.insert(ledger, Balance::default());
        let mut t = checkout_model::transfer(
            &mut o,
            ledger,
            fixture::base::principal(9).into(),
            100,
            10,
            20,
            at,
        )
        .unwrap();
        let job = Job::Transfer(t.view.transfer_id);
        t.view.status = CashTransferStatus::Rejected;
        t.view.error_code = Some("TemporarilyUnavailable".into());
        schedule_transfer_inner(&t, at, false, true);
        assert_eq!(JOBS.with_borrow(|m| m.load(&job.key())), Some(at + MINUTE));
        schedule_transfer_inner(&t, at, false, true);
        assert_eq!(
            JOBS.with_borrow(|m| m.load(&job.key())),
            Some(at + 2 * MINUTE)
        );
        schedule_transfer_inner(&t, at, false, true);
        assert_eq!(
            JOBS.with_borrow(|m| m.load(&job.key())),
            Some(at + 4 * MINUTE)
        );
        // Terminal rejections clear the job and reset the failure counter.
        t.view.error_code = Some("BadFee".into());
        schedule_transfer_inner(&t, at, false, true);
        assert_eq!(JOBS.with_borrow(|m| m.load(&job.key())), None);
        t.view.error_code = Some("TemporarilyUnavailable".into());
        schedule_transfer_inner(&t, at, false, true);
        assert_eq!(JOBS.with_borrow(|m| m.load(&job.key())), Some(at + MINUTE));
    }
}
