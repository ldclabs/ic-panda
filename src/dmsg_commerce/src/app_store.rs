//! Apple payment adapter. Only governed verifier principals submit facts after
//! validating Apple JWS/certificates. Rights remain certified by this canister.
use crate::{
    api, model,
    stable_codec::{CompactBeneficiary, Versioned, store_env_from_u8, store_env_to_u8},
    store,
};
use cbor2::Cbor;
use dmsg_protocol::{app_store::account_token, billing::beneficiary_account, digest};
use dmsg_runtime::{
    admin::{self, Validation, hex, validation},
    storage::{CompactStored, MapExt, StableCodec, Stored},
};
use dmsg_types::{
    app_store::*,
    billing::*,
    membership::{Beneficiary, Eligibility},
    *,
};
use ic_stable_structures::{
    DefaultMemoryImpl, StableBTreeMap, StableCell, memory_manager::VirtualMemory,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;

type Memory = VirtualMemory<DefaultMemoryImpl>;
#[derive(Clone, Serialize, Deserialize)]
struct Observation {
    transaction: StoreTransaction,
    fingerprint: Hash,
}

#[derive(Clone, Cbor)]
struct CompactObservation {
    #[cbor(key = 1)]
    beneficiary: CompactBeneficiary,
    #[cbor(key = 2)]
    transaction_id: String,
    /// Omitted when equal to `transaction_id`.
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_transaction_id: Option<String>,
    #[cbor(key = 4)]
    product_id: String,
    /// Omitted when equal to `account_token(authority, account)`.
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app_account_token: Option<String>,
    #[cbor(key = 6)]
    bundle_id: String,
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "crate::stable_codec::is_zero_u8")]
    environment: u8,
    #[cbor(key = 8)]
    purchased_at_ms: u64,
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at_ms: Option<u64>,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revoked_at_ms: Option<u64>,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    is_upgraded: Option<bool>,
    /// Omitted when equal to `purchased_at_ms`.
    #[cbor(key = 12)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signed_at_ms: Option<u64>,
    /// Omitted when equal to `signed_at_ms`.
    #[cbor(key = 13)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checked_at_ms: Option<u64>,
    #[cbor(key = 14)]
    fingerprint: Hash,
}

impl StableCodec for Observation {
    type Repr = Versioned<Self, CompactObservation>;

    fn to_repr(&self) -> Self::Repr {
        let t = &self.transaction;
        let derived_token = beneficiary_account(&t.beneficiary)
            .ok()
            .map(|acct| account_token(t.beneficiary.authority_canister, &acct));
        Versioned::compact(CompactObservation {
            beneficiary: CompactBeneficiary::encode(&t.beneficiary),
            transaction_id: t.transaction_id.clone(),
            original_transaction_id: (t.original_transaction_id != t.transaction_id)
                .then(|| t.original_transaction_id.clone()),
            product_id: t.product_id.clone(),
            app_account_token: (derived_token.as_deref() != Some(t.app_account_token.as_str()))
                .then(|| t.app_account_token.clone()),
            bundle_id: t.bundle_id.clone(),
            environment: store_env_to_u8(&t.environment),
            purchased_at_ms: t.purchased_at_ms,
            expires_at_ms: t.expires_at_ms,
            revoked_at_ms: t.revoked_at_ms,
            is_upgraded: t.is_upgraded,
            signed_at_ms: (t.signed_at_ms != t.purchased_at_ms).then_some(t.signed_at_ms),
            checked_at_ms: (t.checked_at_ms != t.signed_at_ms).then_some(t.checked_at_ms),
            fingerprint: self.fingerprint,
        })
    }

    fn from_repr(repr: Self::Repr) -> Self {
        match repr {
            Versioned::Legacy(obs) => *obs,
            Versioned::Compact(c) => {
                let beneficiary = c.beneficiary.decode();
                let app_account_token = c.app_account_token.unwrap_or_else(|| {
                    let acct = beneficiary_account(&beneficiary).expect("apple beneficiary");
                    account_token(beneficiary.authority_canister, &acct)
                });
                let signed_at_ms = c.signed_at_ms.unwrap_or(c.purchased_at_ms);
                let checked_at_ms = c.checked_at_ms.unwrap_or(signed_at_ms);
                let original_transaction_id = c
                    .original_transaction_id
                    .unwrap_or_else(|| c.transaction_id.clone());
                Self {
                    transaction: StoreTransaction {
                        beneficiary,
                        transaction_id: c.transaction_id,
                        original_transaction_id,
                        product_id: c.product_id,
                        app_account_token,
                        bundle_id: c.bundle_id,
                        environment: store_env_from_u8(c.environment),
                        purchased_at_ms: c.purchased_at_ms,
                        expires_at_ms: c.expires_at_ms,
                        revoked_at_ms: c.revoked_at_ms,
                        is_upgraded: c.is_upgraded,
                        signed_at_ms,
                        checked_at_ms,
                    },
                    fingerprint: c.fingerprint,
                }
            }
        }
    }
}

#[derive(Clone)]
struct Owner(Beneficiary);

impl StableCodec for Owner {
    type Repr = Versioned<Beneficiary, CompactBeneficiary>;

    fn to_repr(&self) -> Self::Repr {
        Versioned::compact(CompactBeneficiary::encode(&self.0))
    }

    fn from_repr(repr: Self::Repr) -> Self {
        match repr {
            Versioned::Legacy(b) => Self(*b),
            Versioned::Compact(c) => Self(c.decode()),
        }
    }
}

thread_local! {
    static CONFIG: RefCell<StableCell<Stored<Option<AppStoreConfig>>, Memory>> = RefCell::new(StableCell::init(store::memory(35), Stored(None)));
    static TRANSACTIONS: RefCell<StableBTreeMap<Vec<u8>, CompactStored<Observation>, Memory>> = RefCell::new(StableBTreeMap::init(store::memory(36)));
    static OWNERS: RefCell<StableBTreeMap<Vec<u8>, CompactStored<Owner>, Memory>> = RefCell::new(StableBTreeMap::init(store::memory(37)));
}

fn validate_config(config: &AppStoreConfig, environment: &Environment) -> Result<()> {
    ensure_valid(
        !config.verifiers.is_empty() && config.verifiers.len() <= 8,
        "verifiers",
    )?;
    let mut verifiers = std::collections::BTreeSet::new();
    for verifier in &config.verifiers {
        dmsg_protocol::authenticated(*verifier)?;
        ensure_valid(verifiers.insert(*verifier), "duplicate verifier")?;
    }
    ensure_valid(
        !config.bundle_id.is_empty() && config.bundle_id.len() <= 200 && config.app_apple_id > 0,
        "application",
    )?;
    ensure(
        *environment != Environment::Production
            || config.environment == StoreEnvironment::Production,
        Error::Forbidden,
    )?;
    ensure_valid(config.products.len() <= 128, "products")?;
    let mut seen = std::collections::BTreeSet::new();
    for product in &config.products {
        ensure_valid(
            !product.product_id.is_empty()
                && product.product_id.len() <= 200
                && seen.insert(&product.product_id),
            "product ID",
        )?;
        ensure_valid(
            !matches!(product.kind, StoreProductKind::Plan(PlanId::Free)),
            "paid plan",
        )?;
    }
    Ok(())
}

#[ic_cdk::update]
fn set_app_store_config(config: AppStoreConfig) -> Result<()> {
    let caller = ic_cdk::api::msg_caller();
    store::check_admin(caller)?;
    validate_config(&config, &store::config(|c| c.environment.clone()))?;
    CONFIG.with_borrow_mut(|c| c.set(Stored(Some(config))));
    Ok(())
}

#[ic_cdk::query]
fn validate_set_app_store_config(config: AppStoreConfig) -> Validation {
    validation(
        validate_config(&config, &store::config(|c| c.environment.clone())).map(|()| {
            let verifiers: Vec<String> = config.verifiers.iter().map(|v| v.to_text()).collect();
            let products: Vec<String> = config
                .products
                .iter()
                .map(|p| match &p.kind {
                    StoreProductKind::Plan(plan) => format!("{} => {plan:?} plan", p.product_id),
                    StoreProductKind::Storage(id) => {
                        format!("{} => storage {}", p.product_id, hex(id.as_slice()))
                    }
                })
                .collect();
            format!(
                "Set App Store config for {} (Apple ID {}, {:?}, accept sandbox: {}): verifiers [{}], products [{}].{}",
                config.bundle_id,
                config.app_apple_id,
                config.environment,
                config.accept_sandbox.unwrap_or(false),
                verifiers.join(", "),
                products.join(", "),
                admin::unchanged(
                    CONFIG.with_borrow(|c| c.get().0.as_ref() != Some(&config)),
                    "Already set"
                ),
            )
        }),
    )
}

#[ic_cdk::query]
fn get_app_store_config() -> Option<AppStoreConfig> {
    CONFIG.with_borrow(|c| c.get().0.clone())
}

pub(crate) fn is_verifier(caller: candid::Principal) -> bool {
    CONFIG.with_borrow(|c| {
        c.get()
            .0
            .as_ref()
            .is_some_and(|cfg| cfg.verifiers.contains(&caller))
    })
}

fn with_config<R>(f: impl FnOnce(&AppStoreConfig) -> Result<R>) -> Result<R> {
    CONFIG.with_borrow(|c| f(c.get().0.as_ref().ok_or(Error::Forbidden)?))
}

pub(crate) fn transaction_environment(id: &Hash) -> Option<StoreEnvironment> {
    TRANSACTIONS.with_borrow(|m| m.load(id.as_slice()).map(|o| o.transaction.environment))
}

fn validate_transaction_with(
    t: &StoreTransaction,
    config: &AppStoreConfig,
    owner: Option<&Beneficiary>,
    previous: Option<&Observation>,
    at: u64,
) -> Result<StoreProductKind> {
    ensure(
        t.bundle_id == config.bundle_id
            && (config.accepts(&t.environment)
                || (config.environment == StoreEnvironment::Production
                    && t.environment == StoreEnvironment::Sandbox
                    && (owner.is_some_and(|o| *o == t.beneficiary)
                        || previous.is_some_and(|o| o.transaction.beneficiary == t.beneficiary)))),
        Error::Forbidden,
    )?;
    for id in [&t.transaction_id, &t.original_transaction_id] {
        ensure_valid(
            !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_digit()),
            "transaction ID",
        )?;
    }
    ensure_valid(
        t.checked_at_ms <= at.saturating_add(60_000)
            && at.saturating_sub(t.checked_at_ms) <= 60_000,
        "status observation",
    )?;
    let account = beneficiary_account(&t.beneficiary)?;
    ensure(
        t.app_account_token.to_ascii_lowercase()
            == account_token(t.beneficiary.authority_canister, &account),
        Error::Forbidden,
    )?;
    ensure_valid(
        t.purchased_at_ms <= t.signed_at_ms && t.signed_at_ms <= at.saturating_add(60_000),
        "transaction time",
    )?;
    ensure_valid(
        t.expires_at_ms.is_none_or(|e| e > t.purchased_at_ms)
            && t.revoked_at_ms
                .is_none_or(|r| r >= t.purchased_at_ms && r <= t.signed_at_ms),
        "transaction interval",
    )?;
    let kind = config
        .products
        .iter()
        .find(|p| p.product_id == t.product_id)
        .map(|p| p.kind.clone())
        .ok_or(Error::UnsupportedProtocol)?;
    // This production opt-in is for annual memberships, not consumable credit.
    ensure(
        !(config.environment == StoreEnvironment::Production
            && t.environment == StoreEnvironment::Sandbox
            && matches!(kind, StoreProductKind::Storage(_))),
        Error::UnsupportedProtocol,
    )?;
    Ok(kind)
}

#[cfg(test)]
fn validate_transaction(
    t: &StoreTransaction,
    config: &AppStoreConfig,
    at: u64,
) -> Result<StoreProductKind> {
    let owner = OWNERS.with_borrow(|m| {
        m.load(
            digest(
                "dmsg/app-store/original/v1",
                &(&t.environment, &t.original_transaction_id),
            )
            .as_slice(),
        )
        .map(|o| o.0)
    });
    let previous = TRANSACTIONS.with_borrow(|m| {
        m.load(
            digest(
                "dmsg/app-store/transaction/v1",
                &(&t.environment, &t.transaction_id),
            )
            .as_slice(),
        )
    });
    validate_transaction_with(t, config, owner.as_ref(), previous.as_ref(), at)
}

fn overlaps_other_formal(s: &model::Subject, start: u64, expiry: u64) -> bool {
    s.contracts.iter().any(|c| {
        let end = model::end(c);
        c.source.priority() == 2
            && !matches!(c.source, ContractSource::AppStore { .. })
            && start.max(c.starts_at_ms) < end.min(expiry)
    })
}

fn apply(
    s: &mut model::Subject,
    t: &StoreTransaction,
    kind: &StoreProductKind,
    catalog: &Catalog,
    at: u64,
) -> Result<()> {
    let id = digest(
        "dmsg/app-store/transaction/v1",
        &(&t.environment, &t.transaction_id),
    );
    let replaced_at = s
        .contracts
        .iter()
        .filter(|c| {
            c.starts_at_ms > t.purchased_at_ms
                && !c.source.is_grant()
                && c.source.is_sandbox() == (t.environment == StoreEnvironment::Sandbox)
                && (matches!(c.source, ContractSource::AppStore { .. })
                    || c.starts_at_ms < model::end(c))
        })
        .map(|c| c.starts_at_ms)
        .min();
    if let Some(idx) = s.contracts.iter().position(|c| c.contract_id == id) {
        ensure(
            s.contracts[idx].starts_at_ms == t.purchased_at_ms,
            Error::IdempotencyConflict,
        )?;
        // A refund never reopens a term an upgrade already ended.
        if let Some(revoked) = t.revoked_at_ms {
            let existing = &mut s.contracts[idx];
            existing.terminated_at_ms = Some(
                existing
                    .terminated_at_ms
                    .map_or(revoked, |end| end.min(revoked)),
            );
            model::set_eligibility(s, idx, Eligibility::Ineligible, revoked)?;
        }
        let existing = &mut s.contracts[idx];
        if t.is_upgraded == Some(true) {
            existing.terminated_at_ms = Some(
                existing
                    .terminated_at_ms
                    .unwrap_or(u64::MAX)
                    .min(t.signed_at_ms)
                    .min(at),
            );
        }
        if let Some(replaced) = replaced_at {
            existing.terminated_at_ms =
                Some(existing.terminated_at_ms.unwrap_or(replaced).min(replaced));
        }
        let expiry = t
            .expires_at_ms
            .ok_or_else(|| dmsg_types::invalid("subscription expiry"))?;
        ensure_valid(
            expiry <= existing.expires_at_ms || expiry - t.purchased_at_ms <= 400 * DAY,
            "subscription interval",
        )?;
        existing.expires_at_ms = expiry;
        existing.observed_at_ms = t.checked_at_ms;
        existing.qualified_until_ms = existing
            .expires_at_ms
            .min(t.checked_at_ms.saturating_add(model::APP_STORE_LEASE_MS));
        return Ok(());
    }
    if let Some(existing) = s.addons.iter_mut().find(|a| a.contract_id == id) {
        if let Some(revoked) = t.revoked_at_ms {
            existing.expires_at_ms = existing.expires_at_ms.min(revoked);
        }
        return Ok(());
    }
    if t.revoked_at_ms.is_none()
        && t.is_upgraded != Some(true)
        && t.expires_at_ms.is_some_and(|e| e <= at)
    {
        return Ok(());
    }
    match kind {
        StoreProductKind::Plan(plan) => {
            let expiry = t
                .expires_at_ms
                .ok_or_else(|| dmsg_types::invalid("subscription expiry"))?;
            ensure_valid(
                expiry - t.purchased_at_ms <= 400 * DAY,
                "subscription interval",
            )?;
            ensure(
                t.revoked_at_ms.is_some()
                    || t.is_upgraded == Some(true)
                    || t.environment == StoreEnvironment::Sandbox
                    || !overlaps_other_formal(s, t.purchased_at_ms, expiry),
                Error::Forbidden,
            )?;
            // StoreKit upgrades replace only overlapping Apple subscriptions.
            for old in &mut s.contracts {
                if matches!(old.source, ContractSource::AppStore { ref environment, .. } if environment.as_ref() == Some(&t.environment))
                    && old.starts_at_ms < t.purchased_at_ms
                    && model::end(old) > t.purchased_at_ms
                {
                    old.terminated_at_ms = Some(t.purchased_at_ms);
                }
            }
            // Even a refunded upgrade that was never granted must end its
            // predecessor. Keep a zero-service tombstone, not retroactive credit.
            let stopped = t.revoked_at_ms.is_some() || t.is_upgraded == Some(true);
            model::push_contract(
                s,
                MembershipContract {
                    term_starts_at_ms: t.purchased_at_ms,
                    resource_pauses: if stopped {
                        vec![(t.purchased_at_ms, None)]
                    } else {
                        vec![]
                    },
                    contract_id: id,
                    plan: model::plan(catalog, plan)?,
                    source: ContractSource::AppStore {
                        transaction_id: id,
                        environment: Some(t.environment.clone()),
                    },
                    starts_at_ms: t.purchased_at_ms,
                    expires_at_ms: expiry,
                    terminated_at_ms: if stopped {
                        Some(t.purchased_at_ms)
                    } else {
                        replaced_at
                    },
                    eligibility: Eligibility::Eligible,
                    observed_at_ms: t.checked_at_ms,
                    qualified_until_ms: expiry
                        .min(t.checked_at_ms.saturating_add(model::APP_STORE_LEASE_MS)),
                },
                at,
            )?;
            s.contracts.sort_by_key(|c| c.starts_at_ms);
        }
        StoreProductKind::Storage(product) => {
            if t.revoked_at_ms.is_some() || t.expires_at_ms.is_some_and(|e| e <= at) {
                return Ok(());
            }
            let current = s.active(at).ok_or(Error::Forbidden)?;
            ensure(
                matches!(current.source, ContractSource::AppStore { ref environment, .. } if environment.as_ref() == Some(&t.environment)),
                Error::Forbidden,
            )?;
            ensure(
                current.eligibility == Eligibility::Eligible && at < current.qualified_until_ms,
                Error::MembershipStale,
            )?;
            let expiry = model::end(current).min(t.expires_at_ms.unwrap_or(u64::MAX));
            let product = catalog
                .storage_products
                .iter()
                .find(|p| p.product_id == *product)
                .ok_or(Error::NotFound)?;
            // One-time Apple storage add-ons are not polled independently on a 24h lease;
            // ongoing entitlement relies on the base subscription lease and refund notices.
            model::add_storage(
                s,
                StorageAddon {
                    contract_id: id,
                    order_id: id,
                    storage_bytes: product.storage_bytes,
                    starts_at_ms: t.purchased_at_ms,
                    expires_at_ms: expiry,
                    last_issued_until_ms: 0,
                },
                at,
            )?;
        }
    }
    Ok(())
}

/// Only a newer, currently verified Apple observation can reverse a refund.
/// Preserve upgrade/successor boundaries and exclude the refunded interval from
/// monthly execution credit. Consumed units remain in the user's monthly ledger.
fn restore_refund(
    s: &mut model::Subject,
    old: &StoreTransaction,
    t: &StoreTransaction,
    kind: &StoreProductKind,
    catalog: &Catalog,
    at: u64,
) -> Result<()> {
    if old.revoked_at_ms.is_none() || t.revoked_at_ms.is_some() || t.is_upgraded == Some(true) {
        return Ok(());
    }
    ensure(t.signed_at_ms > old.signed_at_ms, Error::VersionConflict)?;
    // A refund may be recorded even when its original purchase was ineligible.
    // Reversing it must satisfy the same admission rule as a new subscription.
    let expiry = t.expires_at_ms.unwrap_or(t.purchased_at_ms);
    ensure(
        t.environment == StoreEnvironment::Sandbox
            || !overlaps_other_formal(s, t.purchased_at_ms, expiry),
        Error::Forbidden,
    )?;
    let id = digest(
        "dmsg/app-store/transaction/v1",
        &(&t.environment, &t.transaction_id),
    );
    if !s.contracts.iter().any(|c| c.contract_id == id) {
        // Older versions omitted undelivered refunds and pruned ended terms.
        // Rebuild their zero-service boundary before restoring the paid term.
        apply(s, old, kind, catalog, at)?;
    }
    if let Some(idx) = s.contracts.iter().position(|c| c.contract_id == id) {
        let refund_stop = s.contracts[idx]
            .resource_pauses
            .last()
            .filter(|(_, end)| end.is_none())
            .map(|(start, _)| *start)
            .or(old.revoked_at_ms);
        if s.contracts[idx].terminated_at_ms == refund_stop {
            s.contracts[idx].terminated_at_ms = None;
        }
        // Legacy refunded contracts may not yet have a pause recorded.
        model::set_eligibility(s, idx, Eligibility::Ineligible, old.revoked_at_ms.unwrap())?;
        model::set_eligibility(s, idx, Eligibility::Eligible, t.checked_at_ms)?;
    }
    Ok(())
}

/// A new paid term may belong to another account only after the old term's
/// full expiry. Cancelling renewal, refunding or losing a resource lease does
/// not transfer the remaining paid interval.
fn check_reassignment(
    previous_expiry: u64,
    t: &StoreTransaction,
    kind: &StoreProductKind,
    at: u64,
) -> Result<()> {
    ensure(
        matches!(kind, StoreProductKind::Plan(_))
            && t.revoked_at_ms.is_none()
            && t.is_upgraded != Some(true)
            && t.expires_at_ms.is_some_and(|end| end > at)
            && t.purchased_at_ms <= at
            && t.purchased_at_ms >= previous_expiry,
        Error::Forbidden,
    )
}

fn previous_subscription_expiry(owner: &Beneficiary, t: &StoreTransaction) -> Result<u64> {
    let subject = store::load(owner)?;
    // Pruning retains the end of older terms. This also covers original bindings
    // written before this policy, without a stable-layout migration or full scan.
    let mut expiry = match t.environment {
        StoreEnvironment::Production => subject.last_service_end_ms,
        StoreEnvironment::Sandbox => subject.last_sandbox_service_end_ms,
    }
    .unwrap_or(0);
    for contract in &subject.contracts {
        if let ContractSource::AppStore { transaction_id, .. } = &contract.source
            && TRANSACTIONS
                .with_borrow(|m| m.load(transaction_id.as_slice()))
                .is_some_and(|o| {
                    o.transaction.environment == t.environment
                        && o.transaction.original_transaction_id == t.original_transaction_id
                })
        {
            expiry = expiry.max(contract.expires_at_ms);
        }
    }
    Ok(expiry)
}

const MAX_BATCH: usize = 64;

fn apply_one(
    home: candid::Principal,
    mut transaction: StoreTransaction,
    at: u64,
    publish: bool,
) -> Result<(EntitlementView, bool)> {
    // Absence and false have the same meaning; preserve legacy fingerprints.
    if transaction.is_upgraded == Some(false) {
        transaction.is_upgraded = None;
    }
    let key = digest(
        "dmsg/app-store/transaction/v1",
        &(&transaction.environment, &transaction.transaction_id),
    );
    let original = digest(
        "dmsg/app-store/original/v1",
        &(
            &transaction.environment,
            &transaction.original_transaction_id,
        ),
    );
    let owner = OWNERS.with_borrow(|m| m.load(original.as_slice()).map(|o| o.0));
    let previous = TRANSACTIONS.with_borrow(|m| m.load(key.as_slice()));
    let new_transaction = previous.is_none();
    // Pausing new admissions must still allow revocations and status refreshes of
    // already-recorded transactions so existing paid users do not lapse after 24 hours.
    ensure(
        !store::config(|c| c.paused)
            || !new_transaction
            || transaction.revoked_at_ms.is_some()
            || transaction.is_upgraded == Some(true),
        Error::Forbidden,
    )?;
    let kind = with_config(|cfg| {
        validate_transaction_with(&transaction, cfg, owner.as_ref(), previous.as_ref(), at)
    })?;
    let mut subject = api::get_subject(&transaction.beneficiary)?;
    let mut apple_facts = transaction.clone();
    apple_facts.checked_at_ms = 0;
    let fingerprint = digest("dmsg/app-store/observation/v1", &apple_facts);
    let mut business_changed = true;
    let catalog = store::catalog(at);
    if let Some(previous) = previous {
        let old = previous.transaction;
        ensure(old.beneficiary == transaction.beneficiary, Error::Forbidden)?;
        ensure(
            old.original_transaction_id == transaction.original_transaction_id
                && old.product_id == transaction.product_id
                && old.purchased_at_ms == transaction.purchased_at_ms,
            Error::IdempotencyConflict,
        )?;
        if owner
            .as_ref()
            .is_some_and(|owner| owner != &transaction.beneficiary)
        {
            // Restoring/refunding an old account's receipt remains possible, but
            // cannot extend it into the successor account's term or rebind it.
            ensure(
                transaction.expires_at_ms <= old.expires_at_ms,
                Error::Forbidden,
            )?;
        }
        ensure(
            transaction.signed_at_ms >= old.signed_at_ms
                && transaction.checked_at_ms >= old.checked_at_ms,
            Error::VersionConflict,
        )?;
        if transaction.signed_at_ms == old.signed_at_ms {
            ensure(
                previous.fingerprint == fingerprint,
                Error::IdempotencyConflict,
            )?;
            if transaction.checked_at_ms == old.checked_at_ms {
                return subject.view.ok_or(Error::NotFound).map(|v| (v, false));
            }
            business_changed = false;
        }
        ensure(
            old.is_upgraded != Some(true) || transaction.is_upgraded == Some(true),
            Error::VersionConflict,
        )?;
        ensure(
            matches!(kind, StoreProductKind::Plan(_))
                || old.revoked_at_ms.is_none()
                || old.revoked_at_ms == transaction.revoked_at_ms,
            Error::VersionConflict,
        )?;
        restore_refund(&mut subject, &old, &transaction, &kind, &catalog, at)?;
    } else if let Some(owner) = &owner
        && owner != &transaction.beneficiary
    {
        check_reassignment(
            previous_subscription_expiry(owner, &transaction)?,
            &transaction,
            &kind,
            at,
        )?;
    }
    apply(&mut subject, &transaction, &kind, &catalog, at)?;
    if business_changed {
        subject.business_revision = subject
            .business_revision
            .checked_add(1)
            .ok_or(Error::QuotaExceeded)?;
    }
    let view = model::project(home, &mut subject, &catalog, at, store::next_catalog_at(at))?;
    // No await splits these durable changes.
    if new_transaction {
        OWNERS.with_borrow_mut(|m| m.put(original.as_slice(), &Owner(transaction.beneficiary.clone())));
    }
    TRANSACTIONS.with_borrow_mut(|m| {
        m.put(
            key.as_slice(),
            &Observation {
                transaction,
                fingerprint,
            },
        )
    });
    if business_changed {
        crate::promo::observe_purchase(&mut subject, at);
    }
    let root_changed = if publish {
        store::save(&subject);
        false
    } else {
        store::save_unpub(&subject)
    };
    Ok((view, root_changed))
}

#[ic_cdk::update]
fn apply_app_store_transaction(transaction: StoreTransaction) -> Result<EntitlementView> {
    let caller = ic_cdk::api::msg_caller();
    with_config(|cfg| ensure(cfg.verifiers.contains(&caller), Error::Forbidden))?;
    apply_one(ic_cdk::api::canister_self(), transaction, api::now(), true).map(|(view, _)| view)
}

/// Apply up to 64 verified App Store transactions in one update message, publishing
/// the certified root once at the end when at least one leaf changes. Each item returns
/// its own outcome without rolling back independent sibling items.
#[ic_cdk::update]
fn apply_app_store_transactions_batch(
    transactions: Vec<StoreTransaction>,
) -> Result<Vec<Result<EntitlementView>>> {
    let caller = ic_cdk::api::msg_caller();
    with_config(|cfg| ensure(cfg.verifiers.contains(&caller), Error::Forbidden))?;
    ensure_valid(
        !transactions.is_empty() && transactions.len() <= MAX_BATCH,
        "batch size",
    )?;
    let home = ic_cdk::api::canister_self();
    let at = api::now();
    let mut dirty = false;
    let mut results = Vec::with_capacity(transactions.len());
    for tx in transactions {
        match apply_one(home, tx, at, false) {
            Ok((view, changed)) => {
                dirty |= changed;
                results.push(Ok(view));
            }
            Err(err) => results.push(Err(err)),
        }
    }
    if dirty {
        store::CERT.with_borrow(|c| c.publish());
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use candid::Principal;
    use dmsg_protocol::billing::{beneficiary, default_plans};
    const NOW: u64 = 1_800_000_000_000;

    #[test]
    fn another_account_requires_a_new_live_term_after_full_expiry() {
        let kind = StoreProductKind::Plan(PlanId::Max);
        let mut t = transaction("102", NOW);
        assert!(check_reassignment(NOW, &t, &kind, NOW).is_ok());
        assert_eq!(
            check_reassignment(NOW + 1, &t, &kind, NOW),
            Err(Error::Forbidden)
        );
        t.purchased_at_ms = NOW - 1;
        assert_eq!(
            check_reassignment(NOW, &t, &kind, NOW),
            Err(Error::Forbidden)
        );
        t.purchased_at_ms = NOW + 1;
        assert_eq!(
            check_reassignment(NOW, &t, &kind, NOW),
            Err(Error::Forbidden)
        );
        t.purchased_at_ms = NOW;
        t.revoked_at_ms = Some(NOW);
        assert_eq!(
            check_reassignment(NOW, &t, &kind, NOW),
            Err(Error::Forbidden)
        );
        t.revoked_at_ms = None;
        t.expires_at_ms = Some(NOW);
        assert_eq!(
            check_reassignment(NOW, &t, &kind, NOW),
            Err(Error::Forbidden)
        );
        t.expires_at_ms = Some(NOW + DAY);
        assert_eq!(
            check_reassignment(NOW, &t, &StoreProductKind::Storage(Hash::new([1; 32])), NOW),
            Err(Error::Forbidden)
        );
    }

    #[test]
    fn paid_pro_blocks_production_apple_max_but_remains_above_sandbox_max() {
        let catalog = catalog();
        let mut paid = transaction("201", NOW - DAY);
        paid.environment = StoreEnvironment::Production;
        let mut subject = model::Subject::new(paid.beneficiary.clone());
        apply(
            &mut subject,
            &paid,
            &StoreProductKind::Plan(PlanId::Pro),
            &catalog,
            NOW,
        )
        .unwrap();
        subject.contracts[0].source = ContractSource::Cash {
            order_id: Hash::new([9; 32]),
        };
        let mut apple = transaction("202", NOW);
        apple.environment = StoreEnvironment::Production;
        assert_eq!(
            apply(
                &mut subject,
                &apple,
                &StoreProductKind::Plan(PlanId::Max),
                &catalog,
                NOW
            ),
            Err(Error::Forbidden)
        );
        assert_eq!(subject.contracts.len(), 1);
        apple.environment = StoreEnvironment::Sandbox;
        apply(
            &mut subject,
            &apple,
            &StoreProductKind::Plan(PlanId::Max),
            &catalog,
            NOW,
        )
        .unwrap();
        let view = model::project(
            Principal::from_slice(&[1]),
            &mut subject,
            &catalog,
            NOW,
            None,
        )
        .unwrap();
        assert_eq!(view.plan_snapshot.plan_id, PlanId::Pro);
    }

    fn catalog() -> Catalog {
        Catalog {
            schema: 1,
            version: 1,
            effective_at_ms: 0,
            plans: default_plans(1),
            storage_products: vec![],
            terms_digest: Hash::new([9; 32]),
        }
    }

    fn transaction(id: &str, start: u64) -> StoreTransaction {
        let home = Principal::from_slice(&[1]);
        let account = AccountId([2; 12]);
        StoreTransaction {
            beneficiary: beneficiary(home, &account),
            transaction_id: id.into(),
            original_transaction_id: "100".into(),
            product_id: "test.plus.annual".into(),
            app_account_token: account_token(home, &account),
            bundle_id: "net.dmsg.ios".into(),
            environment: StoreEnvironment::Sandbox,
            purchased_at_ms: start,
            expires_at_ms: Some(start + 365 * DAY),
            revoked_at_ms: None,
            is_upgraded: None,
            signed_at_ms: NOW,
            checked_at_ms: NOW,
        }
    }

    #[test]
    fn receipts_bind_beneficiary_environment_product_and_fresh_status() {
        let t = transaction("101", NOW - DAY);
        let config = AppStoreConfig {
            verifiers: vec![Principal::from_slice(&[4])],
            bundle_id: t.bundle_id.clone(),
            app_apple_id: 6827050680,
            environment: StoreEnvironment::Sandbox,
            accept_sandbox: None,
            products: vec![StoreProduct {
                product_id: t.product_id.clone(),
                kind: StoreProductKind::Plan(PlanId::Plus),
            }],
        };
        assert!(validate_transaction(&t, &config, NOW).is_ok());
        let mut wrong = t.clone();
        wrong.beneficiary = beneficiary(Principal::from_slice(&[5]), &AccountId([2; 12]));
        assert!(validate_transaction(&wrong, &config, NOW).is_err());
        wrong = t.clone();
        wrong.environment = StoreEnvironment::Production;
        assert!(validate_transaction(&wrong, &config, NOW).is_err());
        wrong = t.clone();
        wrong.product_id = "unconfigured".into();
        assert!(validate_transaction(&wrong, &config, NOW).is_err());
        wrong = t.clone();
        wrong.checked_at_ms -= 61_000;
        assert!(validate_transaction(&wrong, &config, NOW).is_err());
        assert!(validate_config(&config, &Environment::Production).is_err());
    }

    #[test]
    fn legacy_contract_environment_is_recovered_from_the_recorded_transaction() {
        let t = transaction("101", NOW - DAY);
        let mut s = model::Subject::new(t.beneficiary.clone());
        apply(
            &mut s,
            &t,
            &StoreProductKind::Plan(PlanId::Plus),
            &catalog(),
            NOW,
        )
        .unwrap();
        let id = s.contracts[0].contract_id;
        if let ContractSource::AppStore { environment, .. } = &mut s.contracts[0].source {
            *environment = None;
        }
        TRANSACTIONS.with_borrow_mut(|m| {
            m.put(
                id.as_slice(),
                &Observation {
                    transaction: t.clone(),
                    fingerprint: Hash::new([0; 32]),
                },
            )
        });
        store::save_subject(&s);
        assert!(
            store::load(&t.beneficiary).unwrap().contracts[0]
                .source
                .is_sandbox()
        );
        // A missing fact must not look like an absent subject, which would be replaced.
        TRANSACTIONS.with_borrow_mut(|m| m.delete(id.as_slice()));
        assert_eq!(store::load(&t.beneficiary), Err(Error::IntegrityFailed));
    }

    #[test]
    fn production_priority_and_same_environment_upgrades_preserve_both_histories() {
        let mut sandbox = transaction("101", NOW - DAY);
        let mut paid = transaction("101", NOW - DAY / 2);
        paid.environment = StoreEnvironment::Production;
        let mut s = model::Subject::new(paid.beneficiary.clone());
        let c = catalog();
        apply(
            &mut s,
            &sandbox,
            &StoreProductKind::Plan(PlanId::Max),
            &c,
            NOW,
        )
        .unwrap();
        apply(
            &mut s,
            &paid,
            &StoreProductKind::Plan(PlanId::Plus),
            &c,
            NOW,
        )
        .unwrap();
        assert_eq!(s.contracts.len(), 2); // The same Apple ID in two environments is not a duplicate.
        assert_eq!(s.active(NOW).unwrap().plan.plan_id, PlanId::Plus);
        let production_id = s.active(NOW).unwrap().contract_id;
        s.created_at_ms = Some(NOW - DAY);
        let paid_end = model::end(s.active(NOW).unwrap());
        sandbox.transaction_id = "102".into();
        sandbox.purchased_at_ms = NOW - MINUTE;
        apply(
            &mut s,
            &sandbox,
            &StoreProductKind::Plan(PlanId::Pro),
            &c,
            NOW,
        )
        .unwrap();
        assert_eq!(s.active(NOW).unwrap().contract_id, production_id);
        assert_eq!(model::end(s.active(NOW).unwrap()), paid_end);
        // Both resource projection and month accounting must use the formal source.
        let view = model::project(Principal::from_slice(&[1]), &mut s, &c, NOW, None).unwrap();
        assert_eq!(view.plan_snapshot.plan_id, PlanId::Plus);
        let month = model::month(
            &s,
            std::slice::from_ref(&c),
            dmsg_protocol::billing::month_utc(NOW).unwrap(),
        )
        .unwrap();
        assert_eq!(
            month
                .segments
                .iter()
                .find(|segment| segment.start_ms <= NOW && NOW < segment.end_ms)
                .unwrap()
                .source_contract_id,
            Some(production_id)
        );
        sandbox.revoked_at_ms = Some(NOW);
        apply(
            &mut s,
            &sandbox,
            &StoreProductKind::Plan(PlanId::Pro),
            &c,
            NOW,
        )
        .unwrap();
        assert_eq!(s.active(NOW).unwrap().contract_id, production_id);
        paid.revoked_at_ms = Some(NOW);
        apply(
            &mut s,
            &paid,
            &StoreProductKind::Plan(PlanId::Plus),
            &c,
            NOW,
        )
        .unwrap();
        assert!(s.active(NOW).is_none());
    }

    #[test]
    fn sandbox_renewals_use_apple_expiry_and_never_mint_an_annual_term() {
        let mut first = transaction("101", NOW);
        first.expires_at_ms = Some(NOW + MINUTE);
        let mut s = model::Subject::new(first.beneficiary.clone());
        apply(
            &mut s,
            &first,
            &StoreProductKind::Plan(PlanId::Plus),
            &catalog(),
            NOW,
        )
        .unwrap();
        assert!(s.active(NOW + MINUTE).is_none());
        let mut renewal = transaction("102", NOW + MINUTE);
        renewal.expires_at_ms = Some(NOW + 2 * MINUTE);
        apply(
            &mut s,
            &renewal,
            &StoreProductKind::Plan(PlanId::Plus),
            &catalog(),
            NOW + MINUTE,
        )
        .unwrap();
        assert_eq!(
            s.active(NOW + MINUTE).unwrap().expires_at_ms,
            NOW + 2 * MINUTE
        );
        assert!(s.active(NOW + 2 * MINUTE).is_none());
    }

    #[test]
    fn repeat_does_not_double_grant_and_new_status_extends_or_revokes() {
        let mut t = transaction("101", NOW - DAY);
        let mut subject = model::Subject::new(t.beneficiary.clone());
        let kind = StoreProductKind::Plan(PlanId::Plus);
        apply(&mut subject, &t, &kind, &catalog(), NOW).unwrap();
        apply(&mut subject, &t, &kind, &catalog(), NOW).unwrap();
        assert_eq!(subject.contracts.len(), 1);
        t.expires_at_ms = t.expires_at_ms.map(|at| at + DAY);
        t.checked_at_ms += MINUTE;
        apply(&mut subject, &t, &kind, &catalog(), NOW + MINUTE).unwrap();
        assert_eq!(subject.contracts[0].expires_at_ms, t.expires_at_ms.unwrap());
        t.revoked_at_ms = Some(NOW);
        apply(&mut subject, &t, &kind, &catalog(), NOW + MINUTE).unwrap();
        assert!(subject.active(NOW + MINUTE).is_none());
    }

    #[test]
    fn late_delivery_cannot_reactivate_a_replaced_subscription_after_refund() {
        let new = transaction("102", NOW - MINUTE);
        let old = transaction("101", NOW - DAY);
        let mut subject = model::Subject::new(new.beneficiary.clone());
        apply(
            &mut subject,
            &new,
            &StoreProductKind::Plan(PlanId::Pro),
            &catalog(),
            NOW,
        )
        .unwrap();
        apply(
            &mut subject,
            &old,
            &StoreProductKind::Plan(PlanId::Plus),
            &catalog(),
            NOW,
        )
        .unwrap();
        assert_eq!(model::end(&subject.contracts[0]), new.purchased_at_ms);
        let mut revoked = new;
        revoked.revoked_at_ms = Some(NOW);
        apply(
            &mut subject,
            &revoked,
            &StoreProductKind::Plan(PlanId::Pro),
            &catalog(),
            NOW,
        )
        .unwrap();
        assert!(subject.active(NOW).is_none());
    }

    #[test]
    fn refund_after_upgrade_does_not_reopen_the_replaced_term() {
        let old = transaction("101", NOW - DAY);
        let new = transaction("102", NOW - MINUTE);
        let mut subject = model::Subject::new(old.beneficiary.clone());
        let plus = StoreProductKind::Plan(PlanId::Plus);
        apply(&mut subject, &old, &plus, &catalog(), NOW).unwrap();
        apply(
            &mut subject,
            &new,
            &StoreProductKind::Plan(PlanId::Pro),
            &catalog(),
            NOW,
        )
        .unwrap();
        let mut refunded = old;
        refunded.revoked_at_ms = Some(NOW);
        apply(&mut subject, &refunded, &plus, &catalog(), NOW).unwrap();
        assert_eq!(model::end(&subject.contracts[0]), new.purchased_at_ms);
    }

    #[test]
    fn apple_rights_have_short_leases_and_expire_without_status_refresh() {
        let mut t = transaction("101", NOW - DAY);
        let expiry = NOW + DAY + MINUTE;
        t.expires_at_ms = Some(expiry);
        let mut subject = model::Subject::new(t.beneficiary.clone());
        apply(
            &mut subject,
            &t,
            &StoreProductKind::Plan(PlanId::Plus),
            &catalog(),
            NOW,
        )
        .unwrap();
        let view = model::project(
            Principal::from_slice(&[6]),
            &mut subject,
            &catalog(),
            NOW,
            None,
        )
        .unwrap();
        assert_eq!(view.source_status, SourceStatus::Active);
        assert_eq!(view.valid_until_ms, NOW + DAY);
        let mid = model::project(
            Principal::from_slice(&[6]),
            &mut subject,
            &catalog(),
            NOW + DAY - 1,
            None,
        )
        .unwrap();
        assert_eq!(mid.source_status, SourceStatus::Active);
        assert_eq!(mid.valid_until_ms, NOW + DAY);
        let view = model::project(
            Principal::from_slice(&[6]),
            &mut subject,
            &catalog(),
            NOW + DAY,
            None,
        )
        .unwrap();
        assert_eq!(view.source_status, SourceStatus::Unverifiable);

        // A subsequent current-state check can renew only the rest of this term.
        t.checked_at_ms = NOW + DAY;
        apply(
            &mut subject,
            &t,
            &StoreProductKind::Plan(PlanId::Plus),
            &catalog(),
            t.checked_at_ms,
        )
        .unwrap();
        let renewed = model::project(
            Principal::from_slice(&[6]),
            &mut subject,
            &catalog(),
            t.checked_at_ms,
            None,
        )
        .unwrap();
        assert_eq!(renewed.source_status, SourceStatus::Active);
        assert_eq!(renewed.valid_until_ms, expiry);
    }

    #[test]
    fn refund_before_upgrade_delivery_ends_predecessor_in_either_order() {
        for refund_first in [false, true] {
            let old = transaction("101", NOW - DAY);
            let mut refunded = transaction("102", NOW - MINUTE);
            refunded.revoked_at_ms = Some(NOW);
            let mut subject = model::Subject::new(old.beneficiary.clone());
            let plus = StoreProductKind::Plan(PlanId::Plus);
            let pro = StoreProductKind::Plan(PlanId::Pro);
            if !refund_first {
                apply(&mut subject, &old, &plus, &catalog(), NOW).unwrap();
            }
            apply(&mut subject, &refunded, &pro, &catalog(), NOW).unwrap();
            apply(&mut subject, &old, &plus, &catalog(), NOW).unwrap();
            assert!(subject.active(NOW).is_none());
            assert_eq!(model::end(&subject.contracts[0]), refunded.purchased_at_ms);
            assert_eq!(model::end(&subject.contracts[1]), refunded.purchased_at_ms);
            assert_eq!(
                subject.contracts[1].resource_pauses,
                vec![(refunded.purchased_at_ms, None)]
            );
        }
    }

    #[test]
    fn month_rollover_retains_apple_replacement_and_refund_boundaries() {
        let old = transaction("101", NOW - DAY);
        let mut new = transaction("102", NOW - MINUTE);
        let mut subject = model::Subject::new(old.beneficiary.clone());
        let plus = StoreProductKind::Plan(PlanId::Plus);
        let pro = StoreProductKind::Plan(PlanId::Pro);
        apply(&mut subject, &old, &plus, &catalog(), NOW).unwrap();
        apply(&mut subject, &new, &pro, &catalog(), NOW).unwrap();
        new.revoked_at_ms = Some(NOW);
        apply(&mut subject, &new, &pro, &catalog(), NOW).unwrap();
        let later = NOW + 40 * DAY;
        model::prune(&mut subject, later).unwrap();
        assert_eq!(subject.contracts.len(), 2);
        let mut replay = old;
        replay.signed_at_ms = later;
        replay.checked_at_ms = later;
        apply(&mut subject, &replay, &plus, &catalog(), later).unwrap();
        assert!(subject.active(later).is_none());
        model::prune(&mut subject, NOW + 400 * DAY).unwrap();
        assert!(subject.contracts.is_empty());
    }

    #[test]
    fn upgraded_receipt_cannot_grant_rights_even_without_local_history() {
        let mut receipt = transaction("101", NOW - 40 * DAY);
        receipt.is_upgraded = Some(true);
        let mut subject = model::Subject::new(receipt.beneficiary.clone());
        apply(
            &mut subject,
            &receipt,
            &StoreProductKind::Plan(PlanId::Plus),
            &catalog(),
            NOW,
        )
        .unwrap();
        assert!(subject.active(NOW).is_none());
        assert_eq!(model::end(&subject.contracts[0]), receipt.purchased_at_ms);
        let view = model::project(
            Principal::from_slice(&[6]),
            &mut subject,
            &catalog(),
            NOW,
            None,
        )
        .unwrap();
        assert_eq!(view.plan_snapshot.plan_id, PlanId::Free);
        assert_eq!(view.source_status, SourceStatus::Expired);
    }

    #[test]
    fn refund_reversal_restores_only_unreplaced_service_and_excludes_refunded_time() {
        for upgraded in [false, true] {
            let mut original = transaction("101", NOW - DAY);
            let mut subject = model::Subject::new(original.beneficiary.clone());
            let plus = StoreProductKind::Plan(PlanId::Plus);
            apply(&mut subject, &original, &plus, &catalog(), NOW).unwrap();
            original.revoked_at_ms = Some(NOW);
            apply(&mut subject, &original, &plus, &catalog(), NOW).unwrap();
            if upgraded {
                let new = transaction("102", NOW + MINUTE);
                apply(
                    &mut subject,
                    &new,
                    &StoreProductKind::Plan(PlanId::Pro),
                    &catalog(),
                    NOW + MINUTE,
                )
                .unwrap();
            }
            let restored = StoreTransaction {
                revoked_at_ms: None,
                signed_at_ms: NOW + 2 * MINUTE,
                checked_at_ms: NOW + 2 * MINUTE,
                ..original.clone()
            };
            restore_refund(
                &mut subject,
                &original,
                &restored,
                &plus,
                &catalog(),
                restored.checked_at_ms,
            )
            .unwrap();
            apply(
                &mut subject,
                &restored,
                &plus,
                &catalog(),
                restored.checked_at_ms,
            )
            .unwrap();
            assert_eq!(
                subject.active(restored.checked_at_ms).unwrap().plan.plan_id,
                if upgraded { PlanId::Pro } else { PlanId::Plus }
            );
            assert_eq!(
                subject.contracts[0].resource_pauses,
                vec![(NOW, Some(restored.checked_at_ms))]
            );
            if upgraded {
                assert_eq!(model::end(&subject.contracts[0]), NOW + MINUTE);
            }
        }
    }

    #[test]
    fn reversal_of_never_granted_refund_does_not_invent_past_execution_credit() {
        let mut original = transaction("101", NOW - DAY);
        original.revoked_at_ms = Some(NOW - MINUTE);
        let mut subject = model::Subject::new(original.beneficiary.clone());
        let plus = StoreProductKind::Plan(PlanId::Plus);
        apply(&mut subject, &original, &plus, &catalog(), NOW).unwrap();
        let restored = StoreTransaction {
            revoked_at_ms: None,
            signed_at_ms: NOW + 1,
            ..original.clone()
        };
        restore_refund(&mut subject, &original, &restored, &plus, &catalog(), NOW).unwrap();
        apply(&mut subject, &restored, &plus, &catalog(), NOW).unwrap();
        assert_eq!(subject.active(NOW).unwrap().plan.plan_id, PlanId::Plus);
        assert_eq!(
            subject.contracts[0].resource_pauses,
            vec![(original.purchased_at_ms, Some(NOW))]
        );
    }

    #[test]
    fn reversal_after_legacy_pruning_does_not_restore_refunded_monthly_credit() {
        let month = dmsg_protocol::billing::month_utc(NOW).unwrap();
        let month_start = dmsg_protocol::billing::month_bounds(month).unwrap().0;
        let mut original = transaction("101", month_start - 2 * DAY);
        original.revoked_at_ms = Some(month_start - DAY);
        // Before refund tombstones were retained, a month rollover removed the
        // contract while its verified refunded observation stayed in storage.
        let mut subject = model::Subject::new(original.beneficiary.clone());
        subject.created_at_ms = Some(original.purchased_at_ms);
        subject.last_sandbox_service_end_ms = original.revoked_at_ms;
        let restored = StoreTransaction {
            revoked_at_ms: None,
            signed_at_ms: NOW + 1,
            checked_at_ms: NOW + 1,
            ..original.clone()
        };
        restore_refund(
            &mut subject,
            &original,
            &restored,
            &StoreProductKind::Plan(PlanId::Plus),
            &catalog(),
            restored.checked_at_ms,
        )
        .unwrap();
        apply(
            &mut subject,
            &restored,
            &StoreProductKind::Plan(PlanId::Plus),
            &catalog(),
            restored.checked_at_ms,
        )
        .unwrap();
        assert_eq!(subject.active(NOW + 1).unwrap().plan.plan_id, PlanId::Plus);
        let allowance = model::month(&subject, &[catalog()], month).unwrap();
        assert!(
            allowance
                .segments
                .iter()
                .filter(|segment| segment.start_ms < restored.checked_at_ms)
                .all(|segment| segment.source_contract_id.is_none()),
            "a refund reversal must not grant paid execution credit for the refunded interval"
        );
    }

    #[test]
    fn refund_reversal_cannot_bypass_an_existing_non_apple_subscription() {
        let mut cash = transaction("201", NOW - DAY);
        cash.environment = StoreEnvironment::Production;
        let mut subject = model::Subject::new(cash.beneficiary.clone());
        apply(
            &mut subject,
            &cash,
            &StoreProductKind::Plan(PlanId::Pro),
            &catalog(),
            NOW,
        )
        .unwrap();
        subject.contracts[0].source = ContractSource::Cash {
            order_id: Hash::new([9; 32]),
        };
        let mut refunded = transaction("202", NOW);
        refunded.environment = StoreEnvironment::Production;
        refunded.revoked_at_ms = Some(NOW);
        let kind = StoreProductKind::Plan(PlanId::Max);
        apply(&mut subject, &refunded, &kind, &catalog(), NOW).unwrap();
        let restored = StoreTransaction {
            revoked_at_ms: None,
            signed_at_ms: NOW + 1,
            checked_at_ms: NOW + 1,
            ..refunded.clone()
        };
        let before = subject.clone();
        assert_eq!(
            restore_refund(
                &mut subject,
                &refunded,
                &restored,
                &kind,
                &catalog(),
                restored.checked_at_ms,
            ),
            Err(Error::Forbidden),
            "recording a refund must not let its reversal bypass plan admission"
        );
        assert_eq!(subject, before);
    }

    #[test]
    fn production_app_store_replaces_promo_and_play_test_terms() {
        for source in [
            ContractSource::Promo {
                grant_id: Hash::new([7; 32]),
            },
            ContractSource::GooglePlay {
                transaction_id: Hash::new([6; 32]),
                token_hash: Hash::new([8; 32]),
                environment: dmsg_types::google_play::PlayEnvironment::Test,
            },
        ] {
            let mut prev = transaction("301", NOW - DAY);
            prev.environment = StoreEnvironment::Production;
            let mut subject = model::Subject::new(prev.beneficiary.clone());
            apply(
                &mut subject,
                &prev,
                &StoreProductKind::Plan(PlanId::Plus),
                &catalog(),
                NOW,
            )
            .unwrap();
            subject.contracts[0].source = source;

            let mut paid = transaction("302", NOW);
            paid.environment = StoreEnvironment::Production;
            apply(
                &mut subject,
                &paid,
                &StoreProductKind::Plan(PlanId::Pro),
                &catalog(),
                NOW,
            )
            .unwrap();
            assert_eq!(subject.active(NOW).unwrap().plan.plan_id, PlanId::Pro);
        }
    }

    #[test]
    fn delayed_apple_receipt_cannot_overlap_later_cash_term_and_storage_requires_fresh_base() {
        let mut cat = catalog();
        let storage_id = Hash::new([77; 32]);
        cat.storage_products.push(StorageProduct {
            product_id: storage_id,
            storage_bytes: 1_000_000,
            price_cents: 100,
        });
        let mut cash = transaction("401", NOW);
        cash.environment = StoreEnvironment::Production;
        let mut s = model::Subject::new(cash.beneficiary.clone());
        apply(&mut s, &cash, &StoreProductKind::Plan(PlanId::Plus), &cat, NOW).unwrap();
        s.contracts[0].source = ContractSource::Cash {
            order_id: Hash::new([9; 32]),
        };
        // Delayed Apple purchase started earlier than Cash but overlaps `[NOW, NOW + 365d)`.
        let mut delayed = transaction("402", NOW - DAY);
        delayed.environment = StoreEnvironment::Production;
        assert_eq!(
            apply(&mut s, &delayed, &StoreProductKind::Plan(PlanId::Pro), &cat, NOW),
            Err(Error::Forbidden)
        );
        // A cancelled, unstarted cash renewal occupies no part of the Apple interval.
        s.contracts[0].terminated_at_ms = Some(NOW);
        apply(
            &mut s,
            &delayed,
            &StoreProductKind::Plan(PlanId::Pro),
            &cat,
            NOW,
        )
        .unwrap();
        assert_eq!(s.active(NOW).unwrap().plan.plan_id, PlanId::Pro);
        // Apple storage add-on rejects a stale base subscription lease, and accepts once fresh.
        let mut apple_sub = transaction("403", NOW - DAY);
        apple_sub.environment = StoreEnvironment::Production;
        let mut s2 = model::Subject::new(apple_sub.beneficiary.clone());
        apply(&mut s2, &apple_sub, &StoreProductKind::Plan(PlanId::Plus), &cat, NOW).unwrap();
        let mut addon = transaction("404", NOW);
        addon.environment = StoreEnvironment::Production;
        addon.expires_at_ms = None;
        s2.contracts[0].qualified_until_ms = NOW;
        assert_eq!(
            apply(&mut s2, &addon, &StoreProductKind::Storage(storage_id), &cat, NOW),
            Err(Error::MembershipStale)
        );
        s2.contracts[0].qualified_until_ms = NOW + model::APP_STORE_LEASE_MS;
        apply(&mut s2, &addon, &StoreProductKind::Storage(storage_id), &cat, NOW).unwrap();
        assert_eq!(s2.addons.len(), 1);
        // Reject updating an existing contract beyond 400 days.
        let mut s3 = model::Subject::new(apple_sub.beneficiary.clone());
        apply(&mut s3, &apple_sub, &StoreProductKind::Plan(PlanId::Plus), &cat, NOW).unwrap();
        apple_sub.expires_at_ms = Some(apple_sub.purchased_at_ms + 401 * DAY);
        assert!(matches!(
            apply(&mut s3, &apple_sub, &StoreProductKind::Plan(PlanId::Plus), &cat, NOW),
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    fn compact_apple_observation_and_owner_decode_legacy_and_shrink() {
        use dmsg_runtime::storage::{compact_bytes, compact_from_bytes};

        let tx = transaction("501", NOW);
        let obs = Observation {
            fingerprint: Hash::new([7; 32]),
            transaction: tx.clone(),
        };
        let legacy_obs = cbor2::to_vec(&obs).unwrap();
        let compact_obs = compact_bytes(&obs);
        assert_eq!(compact_from_bytes::<Observation>(&legacy_obs).transaction, tx);
        assert_eq!(compact_from_bytes::<Observation>(&compact_obs).transaction, tx);
        assert!(
            compact_obs.len() * 2 <= legacy_obs.len(),
            "apple obs compact={} B was not <= 50% of legacy={} B",
            compact_obs.len(),
            legacy_obs.len()
        );
        let legacy_owner = cbor2::to_vec(&tx.beneficiary).unwrap();
        let compact_owner = compact_bytes(&Owner(tx.beneficiary.clone()));
        assert_eq!(compact_from_bytes::<Owner>(&legacy_owner).0, tx.beneficiary);
        assert_eq!(compact_from_bytes::<Owner>(&compact_owner).0, tx.beneficiary);
        assert!(compact_owner.len() < legacy_owner.len());
    }
}
