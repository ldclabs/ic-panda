//! Checkout persistence, authenticated price history, reader indexes and cold history.
//! Orders, transfers and assets have no certified leaves; their reads are access-checked queries.
use crate::{
    checkout_model::{Order, Transfer},
    store,
};
use candid::Principal;
use dmsg_protocol::{authenticated, digest};
use dmsg_runtime::storage::{CompactStored, MapExt, Stored};
use dmsg_types::{billing::CommerceStats, integration_billing::*, *};
use ic_stable_structures::{
    DefaultMemoryImpl, StableBTreeMap, StableCell, memory_manager::VirtualMemory,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ops::Bound::{Excluded, Included},
};

type Memory = VirtualMemory<DefaultMemoryImpl>;
type Table<V> = StableBTreeMap<Vec<u8>, V, Memory>;
const HISTORY_MS: u64 = 30 * DAY;
const MAX_PRICE_HISTORY: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Asset {
    pub policy: SettlementAsset,
    pub verified: bool,
    pub fee: u128,
}

thread_local! {
    static PRICE_AUTHORITY: RefCell<StableCell<Stored<Option<Principal>>, Memory>> =
        RefCell::new(StableCell::init(store::memory(15), Stored(None)));
    static ASSETS: RefCell<Table<CompactStored<Asset>>> = RefCell::new(StableBTreeMap::init(store::memory(10)));
    static ORDERS: RefCell<Table<CompactStored<Order>>> = RefCell::new(StableBTreeMap::init(store::memory(11)));
    static DEPOSITS: RefCell<Table<Stored<CheckoutDeposit>>> = RefCell::new(StableBTreeMap::init(store::memory(12)));
    static TRANSFERS: RefCell<Table<CompactStored<Transfer>>> = RefCell::new(StableBTreeMap::init(store::memory(13)));
    static BLOCKS: RefCell<Table<Stored<Hash>>> = RefCell::new(StableBTreeMap::init(store::memory(14)));
    static PRICES: RefCell<Table<Stored<SettlementAsset>>> = RefCell::new(StableBTreeMap::init(store::memory(21)));
    static ORDER_READERS: RefCell<Table<Stored<()>>> = RefCell::new(StableBTreeMap::init(store::memory(22)));
    static TRANSFER_READERS: RefCell<Table<Stored<()>>> = RefCell::new(StableBTreeMap::init(store::memory(23)));
    static ARCHIVED_ORDERS: RefCell<Table<CompactStored<Order>>> = RefCell::new(StableBTreeMap::init(store::memory(24)));
    static ARCHIVED_TRANSFERS: RefCell<Table<CompactStored<Transfer>>> = RefCell::new(StableBTreeMap::init(store::memory(25)));
    static ORDER_EXPIRY: RefCell<Table<Stored<()>>> = RefCell::new(StableBTreeMap::init(store::memory(26)));
    static TRANSFER_EXPIRY: RefCell<Table<Stored<()>>> = RefCell::new(StableBTreeMap::init(store::memory(27)));
    // Applied orders with uncollected revenue by merchant owner and term end.
    static COLLECTIONS: RefCell<Table<Stored<()>>> = RefCell::new(StableBTreeMap::init(store::memory(30)));
    // Append-only snapshots referenced by committed schema-9 orders (`(digest(ledger), policy_version)`).
    // Populated only on order save so unquoted price oracle updates never grow this table.
    static PRICE_ARCHIVE: RefCell<
        StableBTreeMap<store::FixedKey<40>, Stored<SettlementAsset>, Memory>,
    > = RefCell::new(StableBTreeMap::init(store::memory(47)));
    // Heap mirror of the at-most-2 settlement assets to skip repeated stable CBOR decodes.
    static ASSET_CACHE: RefCell<Option<BTreeMap<Principal, Asset>>> = const { RefCell::new(None) };
    static PRICE_ARCHIVE_CACHE: RefCell<BTreeMap<[u8; 40], SettlementAsset>> =
        const { RefCell::new(BTreeMap::new()) };
}

fn price_archive_key(ledger: Principal, policy_version: u64) -> [u8; 40] {
    let mut key = [0u8; 40];
    key[..32].copy_from_slice(digest("dmsg/checkout/price-archive/v1", &ledger).as_slice());
    key[32..40].copy_from_slice(&policy_version.to_be_bytes());
    key
}

/// Record an asset snapshot referenced by an order; returns `false` if a distinct
/// snapshot already occupies `(ledger, policy_version)` (triggering inline fallback).
pub(crate) fn intern_asset_snapshot(asset: &SettlementAsset) -> bool {
    let key = price_archive_key(asset.ledger, asset.policy_version);
    if let Some(matched) = PRICE_ARCHIVE_CACHE.with_borrow(|c| c.get(&key).map(|old| old == asset))
    {
        return matched;
    }
    let stored = PRICE_ARCHIVE.with_borrow(|t| t.get(&store::FixedKey(key)).map(|v| v.0));
    if let Some(existing) = stored {
        let matched = existing == *asset;
        PRICE_ARCHIVE_CACHE.with_borrow_mut(|c| {
            if c.len() >= 512 {
                c.clear();
            }
            c.insert(key, existing);
        });
        return matched;
    }
    PRICE_ARCHIVE.with_borrow_mut(|t| {
        t.insert(store::FixedKey(key), Stored(asset.clone()));
    });
    PRICE_ARCHIVE_CACHE.with_borrow_mut(|c| {
        if c.len() >= 512 {
            c.clear();
        }
        c.insert(key, asset.clone());
    });
    true
}

/// Resolve an archived settlement asset snapshot referenced by a schema-9 order.
pub(crate) fn load_asset_snapshot(
    ledger: Principal,
    policy_version: u64,
) -> Option<SettlementAsset> {
    let key = price_archive_key(ledger, policy_version);
    if let Some(cached) = PRICE_ARCHIVE_CACHE.with_borrow(|c| c.get(&key).cloned()) {
        return Some(cached);
    }
    let loaded = PRICE_ARCHIVE.with_borrow(|t| t.get(&store::FixedKey(key)).map(|v| v.0))?;
    PRICE_ARCHIVE_CACHE.with_borrow_mut(|c| {
        if c.len() >= 512 {
            c.clear();
        }
        c.insert(key, loaded.clone());
    });
    Some(loaded)
}

fn ensure_asset_cache() {
    ASSET_CACHE.with_borrow_mut(|cache| {
        if cache.is_none() {
            let map = ASSETS.with_borrow(|t| {
                t.page(vec![], 2)
                    .into_iter()
                    .map(|(_, a)| (a.policy.ledger, a))
                    .collect()
            });
            *cache = Some(map);
        }
    });
}

pub(crate) fn reload_caches() {
    ASSET_CACHE.with_borrow_mut(|c| *c = None);
    PRICE_ARCHIVE_CACHE.with_borrow_mut(|c| c.clear());
    ensure_asset_cache();
}

pub(crate) fn asset_fee(ledger: &Principal) -> Option<u128> {
    ensure_asset_cache();
    ASSET_CACHE.with_borrow(|c| c.as_ref().and_then(|m| m.get(ledger).map(|a| a.fee)))
}

/// Live counts for `commerce_stats`.
pub(crate) fn stats(subjects: u64, certified_leaves: u64) -> CommerceStats {
    CommerceStats {
        subjects,
        hot_orders: ORDERS.with_borrow(|t| t.len()),
        archived_orders: ARCHIVED_ORDERS.with_borrow(|t| t.len()),
        hot_transfers: TRANSFERS.with_borrow(|t| t.len()),
        archived_transfers: ARCHIVED_TRANSFERS.with_borrow(|t| t.len()),
        collectable_orders: COLLECTIONS.with_borrow(|t| t.len()),
        certified_leaves,
        stable_pages: ic_cdk::api::stable_size(),
        cycles: ic_cdk::api::canister_cycle_balance(),
    }
}

pub(crate) fn asset(ledger: Principal) -> Result<Asset> {
    ensure_asset_cache();
    ASSET_CACHE
        .with_borrow(|c| c.as_ref().and_then(|m| m.get(&ledger).cloned()))
        .ok_or(Error::NotFound)
}

pub(crate) fn assets() -> Vec<Asset> {
    ensure_asset_cache();
    ASSET_CACHE.with_borrow(|c| {
        c.as_ref()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    })
}

fn price_prefix(ledger: Principal) -> Vec<u8> {
    digest("dmsg/checkout/price-history/v2", &ledger).to_vec()
}

fn price_key(ledger: Principal, version: u64) -> Vec<u8> {
    [price_prefix(ledger), version.to_be_bytes().to_vec()].concat()
}

/// Only governance/price-authority publications enter history. Ledger fee observations
/// change the verified fee, never the already published pricing snapshot.
/// Expired snapshots are pruned first; if `MAX_PRICE_HISTORY` live entries are reached,
/// the oldest snapshots (by monotonic `policy_version`) are evicted FIFO so a noisy or
/// compromised price authority can never block governance fee updates or asset pauses.
pub(crate) fn save_asset(a: &Asset, at: u64) -> Result<()> {
    let prefix = price_prefix(a.policy.ledger);
    let rows = PRICES.with_borrow(|t| {
        t.range(prefix.clone()..=[prefix, vec![255; 8]].concat())
            .map(|v| (v.key().clone(), v.value().0))
            .collect::<Vec<_>>()
    });
    let key = price_key(a.policy.ledger, a.policy.policy_version);
    let old = PRICES.with_borrow(|t| t.load(&key));
    if let Some(old) = &old {
        ensure(*old == a.policy, Error::IdempotencyConflict)?;
    }
    PRICES.with_borrow_mut(|t| {
        let mut live_keys = Vec::new();
        for (k, p) in rows {
            if p.price_valid_until_ms <= at {
                t.delete(&k);
            } else if k != key {
                live_keys.push(k);
            }
        }
        let max_kept = MAX_PRICE_HISTORY.saturating_sub(1);
        if live_keys.len() > max_kept {
            for k in &live_keys[..live_keys.len() - max_kept] {
                t.delete(k);
            }
        }
        t.put(&key, &a.policy);
    });
    ASSETS.with_borrow_mut(|t| t.put(a.policy.ledger.as_slice(), a));
    ASSET_CACHE.with_borrow_mut(|c| {
        if let Some(m) = c.as_mut() {
            m.insert(a.policy.ledger, a.clone());
        }
    });
    Ok(())
}

pub(crate) fn observe_fee(ledger: Principal, fee: u128) -> Result<()> {
    let mut a = asset(ledger)?;
    a.fee = fee;
    ASSETS.with_borrow_mut(|t| t.put(ledger.as_slice(), &a));
    ASSET_CACHE.with_borrow_mut(|c| {
        if let Some(m) = c.as_mut() {
            m.insert(ledger, a);
        }
    });
    Ok(())
}

pub(crate) fn check_price(quoted: &SettlementAsset, at: u64) -> Result<Asset> {
    let published =
        PRICES.with_borrow(|t| t.load(&price_key(quoted.ledger, quoted.policy_version)));
    ensure(published.as_ref() == Some(quoted), Error::PolicyStale)?;
    let current = asset(quoted.ledger)?;
    dmsg_protocol::commerce_v2::check_quoted_asset(&current.policy, quoted, at)?;
    Ok(current)
}

pub(crate) fn price_authority() -> Option<Principal> {
    PRICE_AUTHORITY.with_borrow(|t| t.get().0)
}

pub(crate) fn set_price_authority(authority: Principal) {
    PRICE_AUTHORITY.with_borrow_mut(|t| t.set(Stored(Some(authority))));
}

pub(crate) fn clear_price_authority() {
    PRICE_AUTHORITY.with_borrow_mut(|t| t.set(Stored(None)));
}

pub(crate) fn order_with_origin(id: Hash) -> Option<(Order, bool)> {
    if let Some(o) = ORDERS.with_borrow(|t| t.load(id.as_slice())) {
        return Some((o, false));
    }
    ARCHIVED_ORDERS
        .with_borrow(|t| t.load(id.as_slice()))
        .map(|o| (o, true))
}

pub(crate) fn order(id: Hash) -> Result<Order> {
    order_with_origin(id).map(|(o, _)| o).ok_or(Error::NotFound)
}

pub(crate) fn has_order(id: Hash) -> bool {
    ORDERS.with_borrow(|t| t.contains(id.as_slice()))
        || ARCHIVED_ORDERS.with_borrow(|t| t.contains(id.as_slice()))
}

pub(crate) fn check_capacity() -> Result<()> {
    let full = ORDERS.with_borrow(|t| t.len());
    let (hot, total) = store::config(|c| (c.limits.max_hot_orders, c.limits.max_orders));
    ensure(
        full < hot && full + ARCHIVED_ORDERS.with_borrow(|t| t.len()) < total,
        Error::QuotaExceeded,
    )
}

fn transfer_with_origin(id: Hash) -> Option<(Transfer, bool)> {
    if let Some(t) = TRANSFERS.with_borrow(|m| m.load(id.as_slice())) {
        return Some((t, false));
    }
    ARCHIVED_TRANSFERS
        .with_borrow(|m| m.load(id.as_slice()))
        .map(|t| (t, true))
}

pub(crate) fn transfer(id: Hash) -> Result<Transfer> {
    transfer_with_origin(id)
        .map(|(t, _)| t)
        .ok_or(Error::NotFound)
}

pub(crate) fn has_transfer(id: Hash) -> bool {
    TRANSFERS.with_borrow(|m| m.contains(id.as_slice()))
        || ARCHIVED_TRANSFERS.with_borrow(|m| m.contains(id.as_slice()))
}

fn block_key(block: &CashBlock) -> Hash {
    digest("dmsg/checkout/block/v2", block)
}

fn deposit_key(id: Hash, block: &CashBlock) -> Vec<u8> {
    [id.as_slice(), block_key(block).as_slice()].concat()
}

pub(crate) fn block_owner(block: &CashBlock) -> Option<Hash> {
    BLOCKS.with_borrow(|t| t.load(block_key(block).as_slice()))
}

pub(crate) fn save_deposit(d: &CheckoutDeposit) {
    BLOCKS.with_borrow_mut(|t| t.put(block_key(&d.block).as_slice(), &d.order_id));
    DEPOSITS.with_borrow_mut(|t| t.put(&deposit_key(d.order_id, &d.block), d));
}

pub(crate) fn deposit(id: Hash, block: &CashBlock) -> Result<CheckoutDeposit> {
    DEPOSITS
        .with_borrow(|t| t.load(&deposit_key(id, block)))
        .ok_or(Error::NotFound)
}

pub(crate) fn deposits(id: Hash, after: Option<Hash>, take: u16) -> Result<CheckoutDepositsPage> {
    ensure_valid((1..=128).contains(&take), "page size")?;
    let start = after.map_or_else(
        || Included(id.to_vec()),
        |cursor| Excluded([id.as_slice(), cursor.as_slice()].concat()),
    );
    let end = Included([id.as_slice(), &[255; 32]].concat());
    let rows = DEPOSITS.with_borrow(|t| {
        t.range((start, end))
            .take(usize::from(take) + 1)
            .map(|v| (v.key().clone(), v.value().0))
            .collect::<Vec<_>>()
    });
    let next = (rows.len() > usize::from(take)).then(|| {
        Hash::new(
            rows[usize::from(take) - 1].0[32..]
                .try_into()
                .expect("deposit key"),
        )
    });
    Ok(CheckoutDepositsPage {
        deposits: rows
            .into_iter()
            .take(usize::from(take))
            .map(|(_, d)| d)
            .collect(),
        next,
    })
}

pub(crate) fn reader(o: &Order, caller: Principal, governance: Principal) -> bool {
    caller == o.quote.cash.payer.owner
        || caller == o.quote.product.merchant.owner
        || caller == o.quote.product.adapter
        || caller == governance
}

pub(crate) fn read_access(o: &Order, caller: Principal) -> Result<()> {
    ensure(
        reader(o, caller, store::config(|c| c.governance)),
        Error::Forbidden,
    )
}

/// Per-order reader principals indexed in `ORDER_READERS` / `TRANSFER_READERS`.
/// Governance is omitted from per-record index rows and paged directly across hot + cold tables.
fn readers(o: &Order) -> BTreeSet<Principal> {
    [
        o.quote.cash.payer.owner,
        o.quote.product.merchant.owner,
        o.quote.product.adapter,
    ]
    .into_iter()
    .collect()
}

/// Merge-page 32-byte `Hash` keys in ascending byte order across paired hot and cold tables.
fn merge_table_ids<V: ic_stable_structures::Storable>(
    hot: &Table<V>,
    cold: &Table<V>,
    after: Option<Hash>,
    take: u16,
) -> (Vec<Hash>, Option<Hash>) {
    let limit = usize::from(take) + 1;
    let start = || after.map_or(Included(vec![]), |id| Excluded(id.to_vec()));
    let mut merged = BTreeSet::new();
    for row in hot.range((start(), std::ops::Bound::Unbounded)).take(limit) {
        merged.insert(Hash::new(
            row.key().as_slice().try_into().expect("table hash key"),
        ));
    }
    for row in cold
        .range((start(), std::ops::Bound::Unbounded))
        .take(limit)
    {
        merged.insert(Hash::new(
            row.key().as_slice().try_into().expect("table hash key"),
        ));
    }
    let mut ids: Vec<Hash> = merged.into_iter().take(limit).collect();
    let next = if ids.len() > usize::from(take) {
        ids.pop();
        ids.last().copied()
    } else {
        None
    };
    (ids, next)
}

fn reader_prefix(caller: Principal) -> Vec<u8> {
    digest("dmsg/checkout/reader/v2", &caller).to_vec()
}

fn reader_key(caller: Principal, id: Hash) -> Vec<u8> {
    [reader_prefix(caller), id.to_vec()].concat()
}

/// One page of the ids that end the keys under `prefix`, after the key suffix
/// `after`, so a cursor never leaves the caller's own index.
fn page_ids(
    t: &Table<Stored<()>>,
    prefix: Vec<u8>,
    after: Option<Vec<u8>>,
    take: u16,
) -> (Vec<Hash>, Option<Hash>) {
    let start = after.map_or_else(
        || Included(prefix.clone()),
        |suffix| Excluded([prefix.clone(), suffix].concat()),
    );
    // Above every suffix: an id, or a term end and an id.
    let end = Included([prefix, vec![255; 40]].concat());
    let mut ids: Vec<_> = t
        .range((start, end))
        .take(usize::from(take) + 1)
        .map(|row| {
            let key = row.key();
            Hash::new(key[key.len() - 32..].try_into().expect("index key"))
        })
        .collect();
    let next = if ids.len() > usize::from(take) {
        ids.pop();
        ids.last().copied()
    } else {
        None
    };
    (ids, next)
}

fn audit(id: Hash) -> Result<CheckoutOperationAudit> {
    let o = order(id)?;
    Ok(CheckoutOperationAudit {
        order: o.view(),
        balances: o
            .balances
            .iter()
            .map(|(ledger, b)| CheckoutLedgerBalance {
                ledger: *ledger,
                incoming_atomic: b.incoming,
                refundable_atomic: b.refundable,
                service_reserve_atomic: b.service,
                fee_reserve_atomic: b.fees,
                outgoing_atomic: b.outgoing,
            })
            .collect(),
    })
}

pub(crate) fn operations(
    caller: Principal,
    after: Option<Hash>,
    take: u16,
) -> Result<CheckoutOperationsPage> {
    authenticated(caller)?;
    ensure_valid((1..=32).contains(&take), "page size")?;
    let (ids, next) = if caller == store::config(|c| c.governance) {
        ORDERS.with_borrow(|hot| {
            ARCHIVED_ORDERS.with_borrow(|cold| merge_table_ids(hot, cold, after, take))
        })
    } else {
        let after = after.map(|id| id.to_vec());
        ORDER_READERS.with_borrow(|t| page_ids(t, reader_prefix(caller), after, take))
    };
    let orders = ids.into_iter().map(audit).collect::<Result<_>>()?;
    Ok(CheckoutOperationsPage { orders, next })
}

fn collection_prefix(merchant: Principal) -> Vec<u8> {
    digest("dmsg/checkout/collection/v2", &merchant).to_vec()
}

/// Where the order sits in its merchant's collection index: by term end, then id.
fn collection_suffix(o: &Order) -> Vec<u8> {
    [o.service_end().to_be_bytes().as_slice(), o.id.as_slice()].concat()
}

/// Indexed while the merchant still has revenue to collect.
fn collectable_key(o: &Order) -> Option<Vec<u8>> {
    (o.status == CheckoutStatus::Applied
        && o.service_total()
            .is_ok_and(|total| o.earned_allocated < total))
    .then(|| {
        [
            collection_prefix(o.quote.product.merchant.owner),
            collection_suffix(o),
        ]
        .concat()
    })
}

/// The caller's applied orders with uncollected revenue, earliest term end first.
pub(crate) fn collectable(
    caller: Principal,
    after: Option<Hash>,
    take: u16,
) -> Result<CheckoutOperationsPage> {
    authenticated(caller)?;
    ensure_valid((1..=32).contains(&take), "page size")?;
    let after = after
        .map(|id| -> Result<Vec<u8>> {
            let o = order(id)?;
            ensure(o.quote.product.merchant.owner == caller, Error::Forbidden)?;
            Ok(collection_suffix(&o))
        })
        .transpose()?;
    let (ids, next) =
        COLLECTIONS.with_borrow(|t| page_ids(t, collection_prefix(caller), after, take));
    let orders = ids.into_iter().map(audit).collect::<Result<_>>()?;
    Ok(CheckoutOperationsPage { orders, next })
}

pub(crate) fn transfers(
    caller: Principal,
    after: Option<Hash>,
    take: u16,
) -> Result<CashTransfersPage> {
    authenticated(caller)?;
    ensure_valid((1..=32).contains(&take), "page size")?;
    let (ids, next) = if caller == store::config(|c| c.governance) {
        TRANSFERS.with_borrow(|hot| {
            ARCHIVED_TRANSFERS.with_borrow(|cold| merge_table_ids(hot, cold, after, take))
        })
    } else {
        let after = after.map(|id| id.to_vec());
        TRANSFER_READERS.with_borrow(|t| page_ids(t, reader_prefix(caller), after, take))
    };
    let transfers = ids
        .into_iter()
        .map(|id| transfer(id).map(|t| t.view))
        .collect::<Result<_>>()?;
    Ok(CashTransfersPage { transfers, next })
}

fn expiry_key(at: u64, id: Hash) -> Vec<u8> {
    [at.to_be_bytes().as_slice(), id.as_slice()].concat()
}

pub(crate) fn index_order_expiry(o: &Order) -> Option<u64> {
    let deadline = o.archive_after_for(asset_fee)?;
    let key = expiry_key(deadline, o.id);
    ORDER_EXPIRY.with_borrow_mut(|t| {
        if !t.contains(&key) {
            t.put(&key, &());
        }
    });
    Some(deadline)
}

fn transfer_expiry(t: &Transfer) -> Option<u64> {
    matches!(
        t.view.status,
        CashTransferStatus::Succeeded | CashTransferStatus::Superseded
    )
    .then_some(t.updated_at_ms.saturating_add(HISTORY_MS))
}

/// Internal bookkeeping never moves a record between tables or its retention deadline.
pub(crate) fn save_state(o: &Order) {
    assert!(o.conserved(), "per-ledger money conservation");
    if ARCHIVED_ORDERS.with_borrow(|t| t.contains(o.id.as_slice())) {
        ARCHIVED_ORDERS.with_borrow_mut(|t| t.put(o.id.as_slice(), o));
    } else {
        ORDERS.with_borrow_mut(|t| t.put(o.id.as_slice(), o));
    }
}

pub(crate) fn save(o: &mut Order, at: u64) {
    assert!(o.conserved(), "per-ledger money conservation");
    let loaded = order_with_origin(o.id);
    let was_archived = loaded.as_ref().is_some_and(|(_, archived)| *archived);
    let old = loaded.map(|(o, _)| o);
    if !was_archived
        && let Some(deadline) = old
            .as_ref()
            .and_then(|prev| prev.archive_after_for(asset_fee))
    {
        ORDER_EXPIRY.with_borrow_mut(|t| t.delete(&expiry_key(deadline, o.id)));
    }
    if old.is_none() {
        ORDER_READERS.with_borrow_mut(|t| {
            for p in readers(o) {
                t.put(&reader_key(p, o.id), &());
            }
        });
    }
    o.updated_at_ms = at;
    // Keep already-archived orders cold when only unclaimable dust (refundable <= fee) arrived.
    let keep_archived = was_archived
        && !o.has_claimable_obligation(asset_fee)
        && matches!(
            o.status,
            CheckoutStatus::Applied | CheckoutStatus::RefundCommitted | CheckoutStatus::Rejected
        );
    if keep_archived {
        if o.reservation_released && o.authorization.take().is_some() {
            crate::product::prune_archived_order(o.quote.cash.deposit.owner, o, at);
        }
        ARCHIVED_ORDERS.with_borrow_mut(|t| t.put(o.id.as_slice(), o));
    } else {
        if was_archived {
            ARCHIVED_ORDERS.with_borrow_mut(|t| t.delete(o.id.as_slice()));
        }
        ORDERS.with_borrow_mut(|t| t.put(o.id.as_slice(), o));
        if let Some(deadline) = index_order_expiry(o) {
            crate::settlement::note_expiry(deadline, at);
        }
    }
    let was = old.as_ref().and_then(collectable_key);
    let now = collectable_key(o);
    if was != now {
        COLLECTIONS.with_borrow_mut(|t| {
            if let Some(key) = was {
                t.delete(&key);
            }
            if let Some(key) = now {
                t.put(&key, &());
            }
        });
    }
    crate::settlement::schedule_order(o, at);
}

pub(crate) fn save_transfer_only(t: &mut Transfer, at: u64) {
    let loaded = transfer_with_origin(t.view.transfer_id);
    let was_archived = loaded.as_ref().is_some_and(|(_, archived)| *archived);
    let old = loaded.map(|(t, _)| t);
    if !was_archived
        && let Some(deadline) = old.as_ref().and_then(transfer_expiry)
    {
        TRANSFER_EXPIRY.with_borrow_mut(|m| m.delete(&expiry_key(deadline, t.view.transfer_id)));
    }
    if old.is_none() {
        let o = order(t.view.order_id).expect("order before transfer");
        let mut readers = readers(&o);
        readers.insert(t.view.to.owner);
        TRANSFER_READERS.with_borrow_mut(|m| {
            for p in readers {
                m.put(&reader_key(p, t.view.transfer_id), &());
            }
        });
    }
    t.updated_at_ms = at;
    if was_archived {
        ARCHIVED_TRANSFERS.with_borrow_mut(|m| m.delete(t.view.transfer_id.as_slice()));
    }
    TRANSFERS.with_borrow_mut(|m| m.put(t.view.transfer_id.as_slice(), t));
    if let Some(deadline) = transfer_expiry(t) {
        TRANSFER_EXPIRY.with_borrow_mut(|m| m.put(&expiry_key(deadline, t.view.transfer_id), &()));
        crate::settlement::note_expiry(deadline, at);
    }
}

pub(crate) fn save_transfer(t: &mut Transfer, at: u64) {
    save_transfer_only(t, at);
    crate::settlement::schedule_transfer(t, at);
}

pub(crate) fn earliest_expiry() -> Option<u64> {
    let first = |t: &Table<Stored<()>>| {
        t.first_key_value().map(|(key, _)| {
            u64::from_be_bytes(key[..8].try_into().expect("expiry deadline"))
        })
    };
    let o = ORDER_EXPIRY.with_borrow(first);
    let t = TRANSFER_EXPIRY.with_borrow(first);
    match (o, t) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Bounded backfill for the automatic settlement indexes on an existing schema 8 instance.
pub(crate) fn settlement_orders(after: Option<Hash>, take: usize) -> Vec<Order> {
    let start = after.map_or(Included(vec![]), |id| Excluded(id.to_vec()));
    ORDERS.with_borrow(|t| {
        t.range((start, std::ops::Bound::Unbounded))
            .take(take)
            .map(|row| row.value().value())
            .collect()
    })
}

pub(crate) fn settlement_transfers(after: Option<Hash>, take: usize) -> Vec<Transfer> {
    let start = after.map_or(Included(vec![]), |id| Excluded(id.to_vec()));
    TRANSFERS.with_borrow(|t| {
        t.range((start, std::ops::Bound::Unbounded))
            .take(take)
            .map(|row| row.value().value())
            .collect()
    })
}

fn due(t: &Table<Stored<()>>, at: u64) -> Vec<Vec<u8>> {
    t.range(..=[at.to_be_bytes().as_slice(), &[255; 32]].concat())
        .take(32)
        .map(|row| row.key().clone())
        .collect()
}

/// Archive at most 32 orders and 32 transfers. All ledger obligations, deduplication
/// keys, exact input hashes, reader indexes and final receipts remain in stable memory.
pub(crate) fn sweep(home: Principal, at: u64) -> CheckoutHistorySweep {
    let keys = ORDER_EXPIRY.with_borrow(|t| due(t, at));
    let mut orders = 0;
    for key in keys {
        let id = Hash::new(key[8..].try_into().expect("expiry key"));
        if let Some(mut o) = ORDERS.with_borrow(|t| t.load(id.as_slice()))
            && o.archive_after_for(asset_fee)
                .is_some_and(|end| end <= at)
        {
            if o.status == CheckoutStatus::AwaitingFunding {
                o.status = CheckoutStatus::RefundCommitted;
                if crate::product::release_local_for_archive(home, &o, at) {
                    o.authorization = None;
                    o.reservation_released = true;
                }
                // External adapters (or a failed local release) retain `authorization`
                // so `reconcile_checkout` can still release this exact reservation.
            } else {
                o.authorization = None;
                o.reservation_released = true;
            }
            o.decision = None;
            crate::product::prune_archived_order(home, &o, at);
            ARCHIVED_ORDERS.with_borrow_mut(|t| t.put(id.as_slice(), &o));
            ORDERS.with_borrow_mut(|t| t.delete(id.as_slice()));
            orders += 1;
        }
        ORDER_EXPIRY.with_borrow_mut(|t| t.delete(&key));
    }
    let keys = TRANSFER_EXPIRY.with_borrow(|t| due(t, at));
    let mut transfers = 0;
    for key in keys {
        let id = Hash::new(key[8..].try_into().expect("expiry key"));
        if let Some(t) = TRANSFERS.with_borrow(|t| t.load(id.as_slice()))
            && transfer_expiry(&t).is_some_and(|end| end <= at)
        {
            ARCHIVED_TRANSFERS.with_borrow_mut(|m| m.put(id.as_slice(), &t));
            TRANSFERS.with_borrow_mut(|m| m.delete(id.as_slice()));
            transfers += 1;
        }
        TRANSFER_EXPIRY.with_borrow_mut(|t| t.delete(&key));
    }
    CheckoutHistorySweep { orders, transfers }
}

pub(crate) fn asset_views() -> Vec<SettlementAssetView> {
    assets()
        .into_iter()
        .map(|a| SettlementAssetView {
            policy: a.policy,
            ledger_verified: a.verified,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkout_model::fixture::{self, base::*};
    use dmsg_runtime::storage::compact_bytes;

    fn setup() {
        store::set_config(store::Config::new(fixture::init()));
    }

    fn hot(id: Hash) -> bool {
        ORDERS.with_borrow(|t| t.contains(id.as_slice()))
    }

    fn closed(i: u64) -> Order {
        let mut input = fixture::open();
        let op = digest("history fixture", &i);
        input.quote.offer.operation_id = op;
        input.authorization.offer = input.quote.offer.clone();
        let mut o = Order::new(principal(8), input);
        o.status = CheckoutStatus::Rejected;
        o.reservation_released = true;
        o
    }

    #[test]
    fn history_preserves_input_identity_reader_pages_and_late_refunds() {
        setup();
        let mut o = closed(1);
        let original = o.clone();
        save(&mut o, NOW);
        let due = o.archive_after().unwrap();
        assert_eq!(sweep(principal(8), due - 1).orders, 0);
        assert_eq!(sweep(principal(8), due).orders, 1);
        let archived = order(o.id).unwrap();
        assert!(archived.authorization.is_none());
        assert_eq!(archived.input_hash, original.input_hash);
        assert_eq!(archived.view(), original.view());
        assert!(compact_bytes(&archived).len() < compact_bytes(&original).len());
        assert!(!hot(o.id));
        let page = operations(o.quote.cash.payer.owner, None, 32).unwrap();
        assert_eq!(page.orders.len(), 1);
        assert!(page.next.is_none());
        // A new original-source obligation brings the same order back into the live tree.
        let mut restored = archived;
        restored.balances.insert(
            principal(6),
            crate::checkout_model::Balance {
                incoming: 100,
                refundable: 100,
                ..Default::default()
            },
        );
        save(&mut restored, due + 1);
        assert!(hot(o.id));
        assert_eq!(sweep(principal(8), due + 100 * DAY).orders, 0);
        assert_eq!(order(o.id).unwrap().input_hash, original.input_hash);
    }

    #[test]
    fn indexes_skip_other_readers_and_only_return_real_continuations() {
        setup();
        let mut target = closed(0);
        save(&mut target, NOW);
        for i in 1..600 {
            let mut other = closed(i);
            other.quote.cash.payer.owner = principal(99);
            save(&mut other, NOW);
        }
        let page = operations(target.quote.cash.payer.owner, None, 1).unwrap();
        assert_eq!(page.orders.len(), 1);
        assert_eq!(page.orders[0].order.progress.order_id, target.id);
        assert!(page.next.is_none());
        let merchant = target.quote.product.merchant.owner;
        let mut after = None;
        let mut count = 0;
        loop {
            let page = operations(merchant, after, 32).unwrap();
            assert!(!page.orders.is_empty());
            count += page.orders.len();
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        assert_eq!(count, 600);
    }

    #[test]
    fn collection_pages_follow_term_end_and_drop_collected_orders() {
        setup();
        let applied = |i: u64, expires: u64| -> Order {
            let mut o = closed(i);
            o.status = CheckoutStatus::Applied;
            o.quote.offer.expires_at_ms = expires;
            o
        };
        let merchant = closed(0).quote.product.merchant.owner;
        let mut later = applied(1, NOW + 2 * DAY);
        let mut earlier = applied(2, NOW + DAY);
        let mut other = applied(3, NOW);
        other.quote.product.merchant.owner = principal(98);
        let mut rejected = closed(4);
        for o in [&mut later, &mut earlier, &mut other, &mut rejected] {
            save(o, NOW);
        }
        let ids = |page: &CheckoutOperationsPage| -> Vec<Hash> {
            page.orders
                .iter()
                .map(|a| a.order.progress.order_id)
                .collect()
        };
        let first = collectable(merchant, None, 1).unwrap();
        assert_eq!(ids(&first), vec![earlier.id]);
        assert_eq!(first.next, Some(earlier.id));
        let second = collectable(merchant, first.next, 1).unwrap();
        assert_eq!(ids(&second), vec![later.id]);
        assert!(second.next.is_none());
        assert_eq!(
            ids(&collectable(principal(98), None, 32).unwrap()),
            vec![other.id]
        );
        // Fully collected and cancelled orders leave the index; the cursor still works.
        earlier.earned_allocated = earlier.quote.cash.amount_atomic;
        save(&mut earlier, NOW + 1);
        later.status = CheckoutStatus::RefundCommitted;
        save(&mut later, NOW + 1);
        assert!(collectable(merchant, None, 32).unwrap().orders.is_empty());
        assert!(
            collectable(merchant, Some(earlier.id), 32)
                .unwrap()
                .orders
                .is_empty()
        );
        assert_eq!(COLLECTIONS.with_borrow(|t| t.len()), 1);
    }

    #[test]
    fn a_foreign_cursor_stays_inside_the_callers_collections() {
        setup();
        let applied = |i: u64, merchant: Principal, expires: u64| -> Order {
            let mut o = closed(i);
            o.status = CheckoutStatus::Applied;
            o.quote.product.merchant.owner = merchant;
            o.quote.offer.expires_at_ms = expires;
            o
        };
        let (a, b) = (principal(97), principal(98));
        let mut orders = [
            applied(1, a, NOW + DAY),
            applied(2, a, NOW + 2 * DAY),
            applied(3, b, NOW + DAY),
            applied(4, b, NOW + 2 * DAY),
        ];
        for o in &mut orders {
            save(o, NOW);
        }
        // A foreign merchant's order ID must be rejected instead of leaking its
        // service_end() timestamp through cursor positioning.
        for (caller, cursor) in [(a, orders[2].id), (b, orders[0].id)] {
            assert_eq!(collectable(caller, Some(cursor), 32), Err(Error::Forbidden));
        }
    }

    #[test]
    fn incoming_pages_cover_every_deposit_without_losing_block_deduplication() {
        let id = Hash::new([4; 32]);
        for index in 0..131 {
            save_deposit(&CheckoutDeposit {
                order_id: id,
                block: CashBlock {
                    ledger: principal(6),
                    block_index: index,
                },
                from: principal(9).into(),
                amount_atomic: index + 1,
                refundable_atomic: index + 1,
            });
        }
        let first = deposits(id, None, 128).unwrap();
        assert_eq!(first.deposits.len(), 128);
        let second = deposits(id, first.next, 128).unwrap();
        assert_eq!(second.deposits.len(), 3);
        assert!(second.next.is_none());
        let ids: BTreeSet<_> = first
            .deposits
            .into_iter()
            .chain(second.deposits)
            .map(|d| d.block.block_index)
            .collect();
        assert_eq!(ids.len(), 131);
        assert_eq!(
            block_owner(&CashBlock {
                ledger: principal(6),
                block_index: 130
            }),
            Some(id)
        );
    }

    #[test]
    fn only_published_price_snapshots_can_be_used_and_expiry_is_bounded() {
        let a = Asset {
            policy: fixture::asset(),
            verified: true,
            fee: 10,
        };
        save_asset(&a, NOW).unwrap();
        let mut forged = a.policy.clone();
        forged.price_usd_micros = 1_010_000;
        assert_eq!(check_price(&forged, NOW), Err(Error::PolicyStale));
        let mut next = a.clone();
        next.policy.policy_version += 1;
        next.policy.price_usd_micros = 999_000;
        next.policy.price_observed_at_ms = NOW + MINUTE;
        next.policy.price_valid_until_ms = NOW + 31 * MINUTE;
        save_asset(&next, NOW + MINUTE).unwrap();
        check_price(&a.policy, NOW + MINUTE).unwrap();
        assert_eq!(
            check_price(&a.policy, a.policy.price_valid_until_ms),
            Err(Error::PolicyStale)
        );
        next.policy.policy_version += 1;
        next.policy.price_observed_at_ms = NOW + 32 * MINUTE;
        next.policy.price_valid_until_ms = NOW + 62 * MINUTE;
        save_asset(&next, NOW + 32 * MINUTE).unwrap();
        assert_eq!(PRICES.with_borrow(|t| t.len()), 1);
    }

    #[test]
    fn archival_waits_for_actual_transfer_completion_and_is_bounded() {
        setup();
        let mut o = closed(0);
        o.pending_transfers = 1;
        save(&mut o, NOW);
        for i in 1..70 {
            let mut next = closed(i);
            save(&mut next, NOW);
        }
        let at = NOW + 100 * DAY;
        assert_eq!(sweep(principal(8), at).orders, 32);
        assert_eq!(sweep(principal(8), at).orders, 32);
        assert_eq!(sweep(principal(8), at).orders, 5);
        assert!(hot(o.id));
        o.pending_transfers = 0;
        save(&mut o, at);
        assert_eq!(sweep(principal(8), at).orders, 0);
        assert_eq!(sweep(principal(8), at + HISTORY_MS).orders, 1);
    }

    #[test]
    fn price_history_evicts_oldest_fifo_without_blocking_governance() {
        let mut a = Asset {
            policy: fixture::asset(),
            verified: true,
            fee: 10,
        };
        a.policy.price_valid_until_ms = NOW + 365 * DAY;
        for v in 1..=(MAX_PRICE_HISTORY as u64 + 10) {
            a.policy.policy_version = v;
            a.policy.price_usd_micros = 1_000_000 + u128::from(v % 5);
            save_asset(&a, NOW).unwrap();
        }
        assert_eq!(PRICES.with_borrow(|t| t.len()), MAX_PRICE_HISTORY as u64);
        let mut oldest = a.policy.clone();
        oldest.policy_version = 1;
        assert_eq!(check_price(&oldest, NOW), Err(Error::PolicyStale));
        assert!(check_price(&a.policy, NOW).is_ok());
    }

    #[test]
    fn dust_deposit_keeps_archived_order_cold_and_abandoned_orders_archive() {
        setup();
        save_asset(
            &Asset {
                policy: fixture::asset(),
                verified: true,
                fee: 10_000,
            },
            NOW,
        )
        .unwrap();
        let mut o = closed(10);
        save(&mut o, NOW);
        let due = o.archive_after_for(asset_fee).unwrap();
        assert_eq!(sweep(principal(8), due).orders, 1);
        assert!(!hot(o.id));
        // 1-unit dust (<= fee 10_000) keeps the order archived while conserving balance.
        let mut dust = order(o.id).unwrap();
        dust.balances.insert(
            fixture::asset().ledger,
            crate::checkout_model::Balance {
                incoming: 1,
                refundable: 1,
                ..Default::default()
            },
        );
        save(&mut dust, due + 1);
        assert!(!hot(o.id));
        assert_eq!(order(o.id).unwrap().balances[&fixture::asset().ledger].refundable, 1);
        // A later deposit bringing refundable > fee promotes the order back to hot.
        dust.balances.get_mut(&fixture::asset().ledger).unwrap().incoming = 10_001;
        dust.balances.get_mut(&fixture::asset().ledger).unwrap().refundable = 10_001;
        save(&mut dust, due + 2);
        assert!(hot(o.id));

        // External-adapter abandoned order retains its authorization for reconciliation.
        let mut abandoned = closed(11);
        abandoned.status = CheckoutStatus::AwaitingFunding;
        abandoned.reservation_released = false;
        save(&mut abandoned, NOW);
        let deadline = abandoned.quote.cash.activation_deadline_ms + HISTORY_MS;
        assert_eq!(sweep(principal(8), deadline - 1).orders, 0);
        assert_eq!(sweep(principal(8), deadline).orders, 1);
        let cold = order(abandoned.id).unwrap();
        assert_eq!(cold.status, CheckoutStatus::RefundCommitted);
        assert!(!cold.reservation_released);
        assert_eq!(cold.authorization, abandoned.authorization);
        assert!(!hot(abandoned.id));

        // Local-adapter abandoned order releases synchronously, drops authorization,
        // and re-archives cleanly after a late deposit is refunded back to zero.
        let mut local = closed(12);
        local.quote.product.adapter = principal(8);
        local.status = CheckoutStatus::AwaitingFunding;
        local.reservation_released = false;
        save(&mut local, NOW);
        let local_deadline = local.quote.cash.activation_deadline_ms + HISTORY_MS;
        assert_eq!(sweep(principal(8), local_deadline).orders, 1);
        let mut local_cold = order(local.id).unwrap();
        assert_eq!(local_cold.status, CheckoutStatus::RefundCommitted);
        assert!(local_cold.reservation_released);
        assert!(local_cold.authorization.is_none());
        assert!(!hot(local.id));
        local_cold.balances.insert(
            fixture::asset().ledger,
            crate::checkout_model::Balance {
                incoming: 20_000,
                refundable: 20_000,
                ..Default::default()
            },
        );
        save(&mut local_cold, local_deadline + 1);
        assert!(hot(local.id));
        local_cold
            .balances
            .get_mut(&fixture::asset().ledger)
            .unwrap()
            .refundable = 0;
        local_cold
            .balances
            .get_mut(&fixture::asset().ledger)
            .unwrap()
            .outgoing = 20_000;
        save(&mut local_cold, local_deadline + 2);
        let rearchive = local_cold.archive_after_for(asset_fee).unwrap();
        assert_eq!(sweep(principal(8), rearchive).orders, 1);
        assert!(!hot(local.id));
    }

    #[test]
    #[ignore = "native history/index/encoding sample, not production Wasm capacity"]
    fn checkout_history_profile() {
        setup();
        let mut seeded = 0;
        for count in [1_000u64, 10_000] {
            let started = std::time::Instant::now();
            for i in seeded..count {
                let mut o = closed(i);
                if i != 0 {
                    o.quote.cash.payer.owner = principal(99);
                }
                save(&mut o, NOW);
            }
            seeded = count;
            let write_ms = started.elapsed().as_millis();
            let caller = fixture::open().quote.cash.payer.owner;
            let started = std::time::Instant::now();
            for _ in 0..100 {
                std::hint::black_box(operations(caller, None, 32).unwrap());
            }
            let indexed_us = started.elapsed().as_micros();
            let started = std::time::Instant::now();
            for _ in 0..100 {
                ORDERS.with_borrow(|t| {
                    std::hint::black_box(
                        t.iter()
                            .take(512)
                            .map(|r| r.value().into_inner())
                            .filter(|o| reader(o, caller, principal(90)))
                            .count(),
                    );
                });
            }
            let scan_us = started.elapsed().as_micros();
            println!(
                "orders={count} seed_ms={write_ms} indexed_100_us={indexed_us} legacy_scan_100_us={scan_us}"
            );
        }
        let before = compact_bytes(&order(closed(0).id).unwrap()).len();
        let started = std::time::Instant::now();
        while sweep(principal(8), NOW + 100 * DAY).orders > 0 {}
        let archived = order(closed(0).id).unwrap();
        let compacted = compact_bytes(&archived).len();
        let sweep_ms = started.elapsed().as_millis();
        println!(
            "archive_10000_ms={sweep_ms} active_record_bytes={before} archived_record_bytes={compacted}"
        );
    }

    #[test]
    fn governance_pages_mixed_hot_and_cold_without_reader_index_rows() {
        setup();
        let gov = store::config(|c| c.governance);
        let mut expected_orders = BTreeSet::new();
        for i in 0..6u64 {
            let mut o = closed(i);
            save(&mut o, NOW + i * 10 * DAY);
            expected_orders.insert(o.id);
        }
        // Archive only the first 3 orders so governance must merge hot + cold tables.
        let swept = sweep(principal(8), NOW + 25 * DAY + HISTORY_MS);
        assert_eq!(swept.orders, 3);
        let gov_prefix = reader_prefix(gov);
        let gov_index_rows = ORDER_READERS.with_borrow(|t| {
            t.range(gov_prefix.clone()..=[gov_prefix, vec![255; 32]].concat())
                .count()
        });
        assert_eq!(gov_index_rows, 0);
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let page = operations(gov, cursor, 2).unwrap();
            seen.extend(page.orders.into_iter().map(|a| a.order.progress.order_id));
            cursor = page.next;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(seen, expected_orders.into_iter().collect::<Vec<_>>());
    }
}
