//! A live callback owns its operation. An upgrade leaves only the durable state,
//! so an interrupted transfer can still be retried with its original parameters.
//! Per-category caps isolate external funding/refresh traffic from settlement transfers.
use dmsg_types::*;
use std::{cell::RefCell, collections::BTreeSet};

const MAX_FUNDING: usize = 64;
const MAX_PRODUCT: usize = 64;
const MAX_ENTITLEMENT: usize = 64;
const MAX_MANUAL_TRANSFERS: usize = 64;
const MAX_SETTLEMENT_TRANSFERS: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Funding(Hash),
    Transfer(Hash),
    Product(Hash),
    Entitlement(Hash),
}

#[derive(Clone, Copy)]
enum Pool {
    Funding,
    ManualTransfer,
    SettlementTransfer,
    Product,
    Entitlement,
}

#[derive(Default)]
struct State {
    keys: BTreeSet<Key>,
    funding: usize,
    manual_transfers: usize,
    settlement_transfers: usize,
    product: usize,
    entitlement: usize,
}

impl State {
    fn counter(&mut self, pool: Pool) -> (&mut usize, usize) {
        match pool {
            Pool::Funding => (&mut self.funding, MAX_FUNDING),
            Pool::ManualTransfer => (&mut self.manual_transfers, MAX_MANUAL_TRANSFERS),
            Pool::SettlementTransfer => (&mut self.settlement_transfers, MAX_SETTLEMENT_TRANSFERS),
            Pool::Product => (&mut self.product, MAX_PRODUCT),
            Pool::Entitlement => (&mut self.entitlement, MAX_ENTITLEMENT),
        }
    }
}

thread_local! {
    static CALLS: RefCell<State> = RefCell::new(State::default());
}

pub(crate) struct CallGuard {
    key: Key,
    pool: Pool,
}

impl CallGuard {
    fn take(key: Key, pool: Pool) -> Result<Self> {
        CALLS.with_borrow_mut(|s| -> Result<()> {
            ensure(!s.keys.contains(&key), Error::Pending)?;
            let (used, limit) = s.counter(pool);
            ensure(*used < limit, Error::QuotaExceeded)?;
            *used += 1;
            s.keys.insert(key);
            Ok(())
        })?;
        Ok(Self { key, pool })
    }

    pub fn funding(id: Hash) -> Result<Self> {
        Self::take(Key::Funding(id), Pool::Funding)
    }

    pub fn transfer(id: Hash) -> Result<Self> {
        Self::take(Key::Transfer(id), Pool::ManualTransfer)
    }

    pub fn settlement_transfer(id: Hash) -> Result<Self> {
        Self::take(Key::Transfer(id), Pool::SettlementTransfer)
    }

    pub fn product(id: Hash) -> Result<Self> {
        Self::take(Key::Product(id), Pool::Product)
    }

    pub fn entitlement(id: Hash) -> Result<Self> {
        Self::take(Key::Entitlement(id), Pool::Entitlement)
    }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        CALLS.with_borrow_mut(|s| {
            if s.keys.remove(&self.key) {
                let (used, _) = s.counter(self.pool);
                *used = used.saturating_sub(1);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_are_exclusive_until_the_owner_returns() {
        let id = Hash::new([1; 32]);
        let guard = CallGuard::transfer(id).unwrap();
        assert!(matches!(CallGuard::transfer(id), Err(Error::Pending)));
        assert!(matches!(
            CallGuard::settlement_transfer(id),
            Err(Error::Pending)
        ));
        assert!(CallGuard::funding(id).is_ok());
        drop(guard);
        assert!(CallGuard::transfer(id).is_ok());
    }

    #[test]
    fn external_funding_and_manual_transfers_cannot_starve_settlement() {
        let _funding: Vec<_> = (0..MAX_FUNDING as u8)
            .map(|i| CallGuard::funding(Hash::new([i; 32])).unwrap())
            .collect();
        assert_eq!(
            CallGuard::funding(Hash::new([250; 32])).err(),
            Some(Error::QuotaExceeded)
        );
        let _manual: Vec<_> = (0..MAX_MANUAL_TRANSFERS as u8)
            .map(|i| CallGuard::transfer(Hash::new([i; 32])).unwrap())
            .collect();
        assert_eq!(
            CallGuard::transfer(Hash::new([250; 32])).err(),
            Some(Error::QuotaExceeded)
        );
        let settlement = CallGuard::settlement_transfer(Hash::new([251; 32]));
        assert!(settlement.is_ok());
    }
}
