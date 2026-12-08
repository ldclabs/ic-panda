use dmsg_types::{AccountId, DAY, Error, Hash, MINUTE, Result, ensure};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};

const MAX_RATE_TRACKED: usize = 65_536;
const MAX_RETRY_TRACKED: usize = 16_384;

pub(crate) const RETRY_COMMIT: u8 = 1;
pub(crate) const RETRY_RECONCILE: u8 = 2;

// Counts evict the least frequent account, timestamps the oldest entry. The
// secondary ordering keeps insertion logarithmic even when the table is full.
#[derive(Default)]
struct RateTable<K, V> {
    values: BTreeMap<K, V>,
    by_value: BTreeSet<(V, K)>,
}

impl<K: Copy + Ord, V: Copy + Ord> RateTable<K, V> {
    fn get(&self, key: &K) -> Option<V> {
        self.values.get(key).copied()
    }

    fn set(&mut self, key: K, value: V, capacity: usize) {
        if capacity == 0 {
            self.values.clear();
            self.by_value.clear();
            return;
        }
        if let Some(old) = self.values.insert(key, value) {
            self.by_value.remove(&(old, key));
        } else if self.values.len() > capacity
            && let Some((_, victim)) = self.by_value.pop_first()
        {
            self.values.remove(&victim);
        }
        self.by_value.insert((value, key));
    }

    fn remove(&mut self, key: &K) {
        if let Some(old) = self.values.remove(key) {
            self.by_value.remove(&(old, *key));
        }
    }
}

#[derive(Default)]
struct RateState {
    auth_minute: u64,
    auth_failures: u32,
    account_day: u64,
    reg_failures: RateTable<[u8; 12], u32>,
    transfers: RateTable<[u8; 12], u32>,
    handle_last_transfer: RateTable<[u8; 20], u64>,
    op_last_retry: RateTable<([u8; 32], u8), u64>,
}

impl RateState {
    fn sync_minute(&mut self, now: u64) {
        let minute = now / MINUTE;
        if minute != self.auth_minute {
            self.auth_minute = minute;
            self.auth_failures = 0;
        }
    }

    fn sync_day(&mut self, now: u64) {
        let day = now / DAY;
        if day != self.account_day {
            self.account_day = day;
            self.reg_failures = RateTable::default();
            self.transfers = RateTable::default();
        }
    }
}

fn pack_handle(name: &str) -> [u8; 20] {
    let mut key = [0u8; 20];
    let bytes = name.as_bytes();
    debug_assert!(bytes.len() <= 19);
    key[0] = bytes.len() as u8;
    key[1..1 + bytes.len()].copy_from_slice(bytes);
    key
}

thread_local! {
    static CHARGES: RefCell<BTreeSet<[u8; 32]>> = const { RefCell::new(BTreeSet::new()) };
    static INFLIGHT_AUTH: RefCell<BTreeSet<[u8; 32]>> = const { RefCell::new(BTreeSet::new()) };
    static RATES: RefCell<RateState> = RefCell::new(RateState::default());
}

// A durable Charging phase may outlive its callback. This guard tracks only
// live calls, drops on CDK cancellation, and disappears on upgrade. The number
// of guards is bounded by the registry's durable pending-operation limit.
pub(crate) struct ChargeGuard([u8; 32]);

impl ChargeGuard {
    pub(crate) fn acquire(key: Hash) -> Result<Self> {
        let raw = key.into_array();
        CHARGES.with_borrow_mut(|calls| {
            ensure(calls.insert(raw), Error::Pending)?;
            Ok(Self(raw))
        })
    }

    pub(crate) fn is_live(key: &Hash) -> bool {
        CHARGES.with_borrow(|calls| calls.contains(key.as_slice()))
    }

    pub(crate) fn live_count() -> u32 {
        CHARGES.with_borrow(|calls| calls.len() as u32)
    }
}

impl Drop for ChargeGuard {
    fn drop(&mut self) {
        CHARGES.with_borrow_mut(|calls| calls.remove(&self.0));
    }
}

// Bounds concurrent outbound `consume_*` calls to user homes and rejects
// duplicate in-flight checks for the same operation key.
pub(crate) struct AuthGuard([u8; 32]);

impl AuthGuard {
    pub(crate) fn acquire(key: Hash, max_inflight: u32) -> Result<Self> {
        let raw = key.into_array();
        INFLIGHT_AUTH.with_borrow_mut(|calls| {
            ensure(!calls.contains(&raw), Error::Pending)?;
            ensure(calls.len() < max_inflight as usize, Error::QuotaExceeded)?;
            calls.insert(raw);
            Ok(Self(raw))
        })
    }

    pub(crate) fn check_available(key: &Hash, max_inflight: u32) -> Result<()> {
        INFLIGHT_AUTH.with_borrow(|calls| {
            ensure(!calls.contains(key.as_slice()), Error::Pending)?;
            ensure(calls.len() < max_inflight as usize, Error::QuotaExceeded)
        })
    }

    pub(crate) fn inflight_count() -> u32 {
        INFLIGHT_AUTH.with_borrow(|calls| calls.len() as u32)
    }
}

impl Drop for AuthGuard {
    fn drop(&mut self) {
        INFLIGHT_AUTH.with_borrow_mut(|calls| calls.remove(&self.0));
    }
}

pub(crate) fn auth_failures_in_minute(now: u64) -> u32 {
    RATES.with_borrow(|r| {
        if now / MINUTE == r.auth_minute {
            r.auth_failures
        } else {
            0
        }
    })
}

pub(crate) fn check_auth_failure_budget(now: u64, limit: u32) -> Result<()> {
    ensure(
        limit > 0 && auth_failures_in_minute(now) < limit,
        Error::QuotaExceeded,
    )
}

pub(crate) fn is_caller_auth_failure(err: &Error) -> bool {
    matches!(
        err,
        Error::NotFound
            | Error::Expired
            | Error::IdempotencyConflict
            | Error::Forbidden
            | Error::InvalidInput(_)
            | Error::IntegrityFailed
            | Error::AuthRequired
    )
}

pub(crate) fn record_auth_failure(now: u64) {
    RATES.with_borrow_mut(|r| {
        r.sync_minute(now);
        r.auth_failures = r.auth_failures.saturating_add(1);
    });
}

pub(crate) fn check_reg_failure_quota(now: u64, account: &AccountId, limit: u32) -> Result<()> {
    ensure(limit > 0, Error::QuotaExceeded)?;
    let count = RATES.with_borrow(|r| {
        if now / DAY == r.account_day {
            r.reg_failures.get(&account.0).unwrap_or(0)
        } else {
            0
        }
    });
    ensure(count < limit, Error::QuotaExceeded)
}

pub(crate) fn record_reg_failure(now: u64, account: &AccountId) {
    RATES.with_borrow_mut(|r| {
        r.sync_day(now);
        let count = r.reg_failures.get(&account.0).unwrap_or(0);
        r.reg_failures
            .set(account.0, count.saturating_add(1), MAX_RATE_TRACKED);
    });
}

pub(crate) fn check_transfer_quota(now: u64, account: &AccountId, limit: u32) -> Result<()> {
    ensure(limit > 0, Error::QuotaExceeded)?;
    let count = RATES.with_borrow(|r| {
        if now / DAY == r.account_day {
            r.transfers.get(&account.0).unwrap_or(0)
        } else {
            0
        }
    });
    ensure(count < limit, Error::QuotaExceeded)
}

pub(crate) fn record_transfer(now: u64, account: &AccountId) {
    RATES.with_borrow_mut(|r| {
        r.sync_day(now);
        let count = r.transfers.get(&account.0).unwrap_or(0);
        r.transfers
            .set(account.0, count.saturating_add(1), MAX_RATE_TRACKED);
    });
}

pub(crate) fn check_handle_transfer_cooldown(now: u64, name: &str, cooldown_ms: u64) -> Result<()> {
    if cooldown_ms == 0 {
        return Ok(());
    }
    let key = pack_handle(name);
    let ready = RATES.with_borrow(|r| {
        r.handle_last_transfer
            .get(&key)
            .is_none_or(|last| now.saturating_sub(last) >= cooldown_ms)
    });
    ensure(ready, Error::QuotaExceeded)
}

pub(crate) fn record_handle_transfer(now: u64, name: &str, cooldown_ms: u64) {
    if cooldown_ms == 0 {
        return;
    }
    let key = pack_handle(name);
    RATES.with_borrow_mut(|r| {
        r.handle_last_transfer.set(key, now, MAX_RATE_TRACKED);
    });
}

pub(crate) fn check_op_retry_cooldown(
    now: u64,
    key: &Hash,
    kind: u8,
    cooldown_ms: u64,
) -> Result<()> {
    if cooldown_ms == 0 {
        return Ok(());
    }
    let ready = RATES.with_borrow(|r| {
        r.op_last_retry
            .get(&(key.into_array(), kind))
            .is_none_or(|last| now.saturating_sub(last) >= cooldown_ms)
    });
    ensure(ready, Error::QuotaExceeded)
}

pub(crate) fn record_op_retry(now: u64, key: &Hash, kind: u8, cooldown_ms: u64) {
    if cooldown_ms == 0 {
        return;
    }
    let map_key = (key.into_array(), kind);
    RATES.with_borrow_mut(|r| {
        r.op_last_retry.set(map_key, now, MAX_RETRY_TRACKED);
    });
}

pub(crate) fn clear_op_retry(key: &Hash) {
    let raw = key.into_array();
    RATES.with_borrow_mut(|r| {
        r.op_last_retry.remove(&(raw, RETRY_COMMIT));
        r.op_last_retry.remove(&(raw, RETRY_RECONCILE));
    });
}

#[cfg(test)]
pub(crate) fn reset_rates_for_test() {
    RATES.with_borrow_mut(|r| *r = RateState::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_rate_table_evicts_the_current_minimum() {
        let mut table = RateTable::default();
        table.set(1, 1, 2);
        table.set(2, 2, 2);
        table.set(1, 3, 2);
        table.set(3, 4, 2);
        assert_eq!(table.get(&1), Some(3));
        assert_eq!(table.get(&2), None);
        table.remove(&1);
        table.set(4, 5, 2);
        assert_eq!(table.get(&3), Some(4));
        assert_eq!(table.by_value.len(), 2);
        table.set(5, 6, 0);
        assert!(table.values.is_empty());
        assert!(table.by_value.is_empty());
    }

    #[test]
    fn rejected_duplicate_does_not_release_the_live_call() {
        let key = Hash::new([1; 32]);
        let call = ChargeGuard::acquire(key).unwrap();
        assert!(ChargeGuard::is_live(&key));
        for _ in 0..2 {
            assert!(matches!(ChargeGuard::acquire(key), Err(Error::Pending)));
        }
        drop(call);
        assert!(!ChargeGuard::is_live(&key));
        assert!(ChargeGuard::acquire(key).is_ok());
    }

    #[test]
    fn auth_guard_enforces_dedup_and_global_limit() {
        let k1 = Hash::new([2; 32]);
        let k2 = Hash::new([3; 32]);
        let g1 = AuthGuard::acquire(k1, 1).unwrap();
        assert_eq!(AuthGuard::check_available(&k1, 2), Err(Error::Pending));
        assert_eq!(
            AuthGuard::check_available(&k2, 1),
            Err(Error::QuotaExceeded)
        );
        assert_eq!(AuthGuard::acquire(k1, 2).err(), Some(Error::Pending));
        assert_eq!(AuthGuard::acquire(k2, 1).err(), Some(Error::QuotaExceeded));
        drop(g1);
        assert_eq!(AuthGuard::check_available(&k2, 1), Ok(()));
        let _g2 = AuthGuard::acquire(k2, 1).unwrap();
    }

    #[test]
    fn rate_windows_roll_over_by_minute_and_day() {
        reset_rates_for_test();
        let account = AccountId([9; 12]);
        let key = Hash::new([7; 32]);
        let t0 = 10 * DAY;

        record_auth_failure(t0);
        assert_eq!(check_auth_failure_budget(t0, 1), Err(Error::QuotaExceeded));
        assert_eq!(check_auth_failure_budget(t0 + MINUTE, 1), Ok(()));

        record_reg_failure(t0, &account);
        assert_eq!(
            check_reg_failure_quota(t0, &account, 1),
            Err(Error::QuotaExceeded)
        );
        assert_eq!(check_reg_failure_quota(t0 + DAY, &account, 1), Ok(()));

        record_transfer(t0, &account);
        assert_eq!(
            check_transfer_quota(t0, &account, 1),
            Err(Error::QuotaExceeded)
        );
        assert_eq!(check_transfer_quota(t0 + DAY, &account, 1), Ok(()));

        record_handle_transfer(t0, "alice", 5_000);
        assert_eq!(
            check_handle_transfer_cooldown(t0 + 4_999, "alice", 5_000),
            Err(Error::QuotaExceeded)
        );
        assert_eq!(
            check_handle_transfer_cooldown(t0 + 5_000, "alice", 5_000),
            Ok(())
        );

        record_op_retry(t0, &key, RETRY_RECONCILE, 5_000);
        assert_eq!(
            check_op_retry_cooldown(t0 + 1_000, &key, RETRY_RECONCILE, 5_000),
            Err(Error::QuotaExceeded)
        );
        assert_eq!(
            check_op_retry_cooldown(t0 + 1_000, &key, RETRY_COMMIT, 5_000),
            Ok(())
        );
        clear_op_retry(&key);
        assert_eq!(
            check_op_retry_cooldown(t0 + 1_000, &key, RETRY_RECONCILE, 5_000),
            Ok(())
        );
    }
}
