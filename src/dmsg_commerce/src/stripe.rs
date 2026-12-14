//! Stripe adapter. Only governed verifier principals submit live Stripe API
//! facts; checkout redirects and webhook event types alone never grant rights.
use crate::{
    api, model,
    stable_codec::{
        CompactBeneficiary, Versioned, is_false, is_zero_u8, is_zero_u64, plan_id_from_u8,
        plan_id_to_u8, stripe_env_from_u8, stripe_env_to_u8, stripe_interval_from_u8,
        stripe_interval_to_u8, stripe_state_from_u8, stripe_state_to_u8,
    },
    store,
};
use cbor2::Cbor;
use dmsg_protocol::{digest, stripe::*};
use dmsg_runtime::{
    admin::{self, Validation, hex, validation},
    storage::{CompactStored, MapExt, StableCodec, Stored},
};
use dmsg_types::{billing::*, membership::Eligibility, stripe::*, *};
use ic_stable_structures::{
    DefaultMemoryImpl, StableBTreeMap, StableCell, memory_manager::VirtualMemory,
};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::BTreeSet};

type Memory = VirtualMemory<DefaultMemoryImpl>;

/// Hard upper bound for `PastDue` grace (Stripe Dashboard cancels after 7 days
/// of Smart Retries; 14 days caps drift even under misconfiguration).
pub const PAST_DUE_GRACE_MS: u64 = 14 * DAY;
const MAX_INTERVAL_MS: u64 = 400 * DAY;
const MAX_BATCH: usize = 64;

#[derive(Clone, Serialize, Deserialize)]
struct Observation {
    transaction: StripeTransaction,
    kind: StripeProductKind,
    fingerprint: Hash,
}

#[derive(Clone, Serialize, Deserialize)]
struct Receipt {
    transaction: StripeTransaction,
    kind: StripeProductKind,
    delivered: bool,
    replaced_at: Option<u64>,
    revoked_stop: Option<u64>,
}

#[derive(Clone, Cbor)]
struct CompactStripeKind {
    /// `0` = Plan, `1` = Storage.
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    tag: u8,
    #[cbor(key = 2)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    plan: u8,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    interval: u8,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    product: Option<Hash>,
}

impl CompactStripeKind {
    fn encode(k: &StripeProductKind) -> Self {
        match k {
            StripeProductKind::Plan { plan, interval } => Self {
                tag: 0,
                plan: plan_id_to_u8(plan),
                interval: stripe_interval_to_u8(interval),
                product: None,
            },
            StripeProductKind::Storage { product } => Self {
                tag: 1,
                plan: 0,
                interval: 0,
                product: Some(*product),
            },
        }
    }

    fn decode(self) -> StripeProductKind {
        match self.tag {
            0 => StripeProductKind::Plan {
                plan: plan_id_from_u8(self.plan),
                interval: stripe_interval_from_u8(self.interval),
            },
            1 => StripeProductKind::Storage {
                product: self.product.expect("stripe storage product"),
            },
            tag => panic!("bad stripe kind tag {tag}"),
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactStripeTransaction {
    #[cbor(key = 1)]
    beneficiary: CompactBeneficiary,
    #[cbor(key = 2)]
    subscription_hash: Hash,
    #[cbor(key = 3)]
    price_id: String,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    environment: u8,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    state: u8,
    #[cbor(key = 6)]
    term_starts_at_ms: u64,
    /// Omitted when equal to `term_starts_at_ms`.
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    starts_at_ms: Option<u64>,
    #[cbor(key = 8)]
    expires_at_ms: u64,
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revoked_at_ms: Option<u64>,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    past_due_since_ms: Option<u64>,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_contract_id: Option<Hash>,
    #[cbor(key = 12)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    revision: u64,
    /// Omitted when equal to `starts_at_ms`.
    #[cbor(key = 13)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checked_at_ms: Option<u64>,
}

impl CompactStripeTransaction {
    fn encode(t: &StripeTransaction) -> Self {
        Self {
            beneficiary: CompactBeneficiary::encode(&t.beneficiary),
            subscription_hash: t.subscription_hash,
            price_id: t.price_id.clone(),
            environment: stripe_env_to_u8(&t.environment),
            state: stripe_state_to_u8(&t.state),
            term_starts_at_ms: t.term_starts_at_ms,
            starts_at_ms: (t.starts_at_ms != t.term_starts_at_ms).then_some(t.starts_at_ms),
            expires_at_ms: t.expires_at_ms,
            revoked_at_ms: t.revoked_at_ms,
            past_due_since_ms: t.past_due_since_ms,
            base_contract_id: t.base_contract_id,
            revision: t.revision,
            checked_at_ms: (t.checked_at_ms != t.starts_at_ms).then_some(t.checked_at_ms),
        }
    }

    fn decode(self) -> StripeTransaction {
        let starts_at_ms = self.starts_at_ms.unwrap_or(self.term_starts_at_ms);
        StripeTransaction {
            beneficiary: self.beneficiary.decode(),
            subscription_hash: self.subscription_hash,
            price_id: self.price_id,
            environment: stripe_env_from_u8(self.environment),
            state: stripe_state_from_u8(self.state),
            term_starts_at_ms: self.term_starts_at_ms,
            starts_at_ms,
            expires_at_ms: self.expires_at_ms,
            revoked_at_ms: self.revoked_at_ms,
            past_due_since_ms: self.past_due_since_ms,
            base_contract_id: self.base_contract_id,
            revision: self.revision,
            checked_at_ms: self.checked_at_ms.unwrap_or(starts_at_ms),
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactObservation {
    #[cbor(key = 1)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    latest_tx_id: Option<Hash>,
    #[cbor(key = 2)]
    fingerprint: Hash,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transaction: Option<CompactStripeTransaction>,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<CompactStripeKind>,
}

impl StableCodec for Observation {
    type Repr = Versioned<Self, CompactObservation>;

    fn to_repr(&self) -> Self::Repr {
        let tx_id = transaction_id(&self.transaction);
        let matches_receipt = RECEIPTS.with_borrow(|m| {
            m.load(tx_id.as_slice())
                .is_some_and(|r| r.transaction == self.transaction && r.kind == self.kind)
        });
        if matches_receipt {
            Versioned::compact(CompactObservation {
                latest_tx_id: Some(tx_id),
                fingerprint: self.fingerprint,
                transaction: None,
                kind: None,
            })
        } else {
            Versioned::compact(CompactObservation {
                latest_tx_id: None,
                fingerprint: self.fingerprint,
                transaction: Some(CompactStripeTransaction::encode(&self.transaction)),
                kind: Some(CompactStripeKind::encode(&self.kind)),
            })
        }
    }

    fn from_repr(repr: Self::Repr) -> Self {
        match repr {
            Versioned::Legacy(obs) => *obs,
            Versioned::Compact(c) => {
                if let Some(tx_id) = c.latest_tx_id {
                    let receipt = RECEIPTS
                        .with_borrow(|m| m.load(tx_id.as_slice()))
                        .expect("stripe receipt referenced by subscription");
                    Self {
                        transaction: receipt.transaction,
                        kind: receipt.kind,
                        fingerprint: c.fingerprint,
                    }
                } else {
                    Self {
                        transaction: c.transaction.expect("inline stripe transaction").decode(),
                        kind: c.kind.expect("inline stripe kind").decode(),
                        fingerprint: c.fingerprint,
                    }
                }
            }
        }
    }
}

#[derive(Clone, Cbor)]
struct CompactReceipt {
    #[cbor(key = 1)]
    transaction: CompactStripeTransaction,
    #[cbor(key = 2)]
    kind: CompactStripeKind,
    #[cbor(key = 3)]
    #[serde(default, skip_serializing_if = "is_false")]
    delivered: bool,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced_at: Option<u64>,
    #[cbor(key = 5)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revoked_stop: Option<u64>,
}

impl StableCodec for Receipt {
    type Repr = Versioned<Self, CompactReceipt>;

    fn to_repr(&self) -> Self::Repr {
        Versioned::compact(CompactReceipt {
            transaction: CompactStripeTransaction::encode(&self.transaction),
            kind: CompactStripeKind::encode(&self.kind),
            delivered: self.delivered,
            replaced_at: self.replaced_at,
            revoked_stop: self.revoked_stop,
        })
    }

    fn from_repr(repr: Self::Repr) -> Self {
        match repr {
            Versioned::Legacy(r) => *r,
            Versioned::Compact(c) => Self {
                transaction: c.transaction.decode(),
                kind: c.kind.decode(),
                delivered: c.delivered,
                replaced_at: c.replaced_at,
                revoked_stop: c.revoked_stop,
            },
        }
    }
}

thread_local! {
    static CONFIG: RefCell<StableCell<Stored<Option<StripeConfig>>, Memory>> =
        RefCell::new(StableCell::init(store::memory(48), Stored(None)));
    static SUBSCRIPTIONS: RefCell<StableBTreeMap<Vec<u8>, CompactStored<Observation>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(49)));
    static RECEIPTS: RefCell<StableBTreeMap<Vec<u8>, CompactStored<Receipt>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(50)));
}

fn valid_price_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn validate_config(config: &StripeConfig, environment: &Environment) -> Result<()> {
    ensure_valid(
        !config.verifiers.is_empty() && config.verifiers.len() <= 8,
        "verifiers",
    )?;
    let mut verifiers = BTreeSet::new();
    for verifier in &config.verifiers {
        dmsg_protocol::authenticated(*verifier)?;
        ensure_valid(verifiers.insert(*verifier), "duplicate verifier")?;
    }
    ensure(
        *environment != Environment::Production || config.environment == StripeEnvironment::Live,
        Error::Forbidden,
    )?;
    ensure_valid(config.products.len() <= 128, "products")?;
    let mut prices = BTreeSet::new();
    for product in &config.products {
        ensure_valid(valid_price_id(&product.price_id), "price_id")?;
        ensure_valid(prices.insert(&product.price_id), "duplicate price_id")?;
        match &product.kind {
            StripeProductKind::Plan { plan, .. } => {
                ensure_valid(*plan != PlanId::Free, "paid plan")?;
            }
            StripeProductKind::Storage { .. } => {
                return Err(Error::UnsupportedProtocol);
            }
        }
    }
    Ok(())
}

#[ic_cdk::update]
fn set_stripe_config(config: StripeConfig) -> Result<()> {
    let caller = ic_cdk::api::msg_caller();
    store::check_admin(caller)?;
    validate_config(&config, &store::config(|c| c.environment.clone()))?;
    CONFIG.with_borrow_mut(|c| c.set(Stored(Some(config))));
    Ok(())
}

#[ic_cdk::query]
fn validate_set_stripe_config(config: StripeConfig) -> Validation {
    validation(
        validate_config(&config, &store::config(|c| c.environment.clone())).map(|()| {
            let verifiers: Vec<String> = config.verifiers.iter().map(|v| v.to_text()).collect();
            let products: Vec<String> = config
                .products
                .iter()
                .map(|p| {
                    let status = if p.enabled { "enabled" } else { "disabled" };
                    match &p.kind {
                        StripeProductKind::Plan { plan, interval } => {
                            format!("{} ({status}) => {plan:?}/{interval:?}", p.price_id)
                        }
                        StripeProductKind::Storage { product } => {
                            format!(
                                "{} ({status}) => storage {}",
                                p.price_id,
                                hex(product.as_slice())
                            )
                        }
                    }
                })
                .collect();
            format!(
                "Set Stripe config ({:?}, accept test: {}): verifiers [{}], products [{}].{}",
                config.environment,
                config.accept_test,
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

pub(crate) fn is_verifier(caller: candid::Principal) -> bool {
    CONFIG.with_borrow(|c| {
        c.get()
            .0
            .as_ref()
            .is_some_and(|cfg| cfg.verifiers.contains(&caller))
    })
}

fn with_config<R>(f: impl FnOnce(&StripeConfig) -> Result<R>) -> Result<R> {
    CONFIG.with_borrow(|c| f(c.get().0.as_ref().ok_or(Error::Forbidden)?))
}

#[ic_cdk::query]
fn get_stripe_config() -> Option<StripeConfig> {
    CONFIG.with_borrow(|c| c.get().0.clone())
}

pub(crate) fn checkout_enabled() -> bool {
    !store::config(|c| c.paused)
        && CONFIG.with_borrow(|c| {
            c.get()
                .0
                .as_ref()
                .is_some_and(|cfg| cfg.products.iter().any(|p| p.enabled))
        })
}

fn fingerprint(transaction: &StripeTransaction) -> Hash {
    let mut facts = transaction.clone();
    facts.revision = 0;
    facts.checked_at_ms = 0;
    digest("dmsg/stripe/observation/v1", &facts)
}

fn eligible_state(t: &StripeTransaction) -> bool {
    match t.state {
        StripeState::Active => true,
        StripeState::PastDue => t.past_due_since_ms.is_some_and(|since| {
            since <= t.checked_at_ms.saturating_add(60_000)
                && t.checked_at_ms < since.saturating_add(PAST_DUE_GRACE_MS)
        }),
        StripeState::Unpaid
        | StripeState::Paused
        | StripeState::Canceled
        | StripeState::Revoked => false,
    }
}

fn qualified_until(t: &StripeTransaction) -> u64 {
    let until = t
        .expires_at_ms
        .min(t.checked_at_ms.saturating_add(model::STRIPE_LEASE_MS));
    if t.state == StripeState::PastDue {
        return until.min(
            t.past_due_since_ms
                .unwrap_or(0)
                .saturating_add(PAST_DUE_GRACE_MS),
        );
    }
    until
}

fn validate_transaction(
    t: &StripeTransaction,
    config: &StripeConfig,
    previous: Option<&Observation>,
    at: u64,
) -> Result<StripeProductKind> {
    api::valid_subject(&t.beneficiary)?;
    ensure_valid(
        t.subscription_hash.iter().any(|b| *b != 0) && valid_price_id(&t.price_id),
        "stripe identity",
    )?;
    ensure(
        config.accepts(&t.environment)
            || previous.is_some_and(|p| {
                p.transaction.beneficiary == t.beneficiary
                    && p.transaction.environment == t.environment
            }),
        Error::Forbidden,
    )?;
    ensure_valid(
        t.revision > 0
            && t.checked_at_ms <= at.saturating_add(60_000)
            && at.saturating_sub(t.checked_at_ms) <= 60_000,
        "observation",
    )?;
    ensure_valid(
        t.term_starts_at_ms <= t.starts_at_ms
            && t.starts_at_ms < t.expires_at_ms
            && t.starts_at_ms <= t.checked_at_ms.saturating_add(60_000)
            && t.expires_at_ms - t.term_starts_at_ms <= MAX_INTERVAL_MS,
        "subscription interval",
    )?;
    if let Some(revoked) = t.revoked_at_ms {
        ensure_valid(
            revoked <= t.checked_at_ms.saturating_add(60_000),
            "revoked_at_ms",
        )?;
    }
    if let Some(prev) = previous {
        ensure(
            prev.transaction.beneficiary == t.beneficiary,
            Error::Forbidden,
        )?;
        ensure(
            prev.transaction.environment == t.environment,
            Error::Forbidden,
        )?;
        let facts = fingerprint(t);
        if t.revision < prev.transaction.revision {
            return Err(Error::IdempotencyConflict);
        }
        if t.revision == prev.transaction.revision
            && (prev.transaction.checked_at_ms != t.checked_at_ms || prev.fingerprint != facts)
        {
            return Err(Error::IdempotencyConflict);
        }
    }
    let product = config
        .products
        .iter()
        .find(|p| p.price_id == t.price_id)
        .ok_or(Error::UnsupportedProtocol)?;
    ensure(
        product.enabled
            || previous.is_some_and(|p| p.transaction.price_id == t.price_id)
            || !eligible_state(t),
        Error::Forbidden,
    )?;
    match &product.kind {
        StripeProductKind::Plan { .. } => Ok(product.kind.clone()),
        StripeProductKind::Storage { .. } => Err(Error::UnsupportedProtocol),
    }
}

fn apply(
    s: &mut model::Subject,
    t: &StripeTransaction,
    kind: &StripeProductKind,
    prior: Option<&Receipt>,
    catalog: &Catalog,
    at: u64,
) -> Result<(Receipt, Vec<Hash>)> {
    let id = transaction_id(t);
    if let Some(old) = prior {
        ensure(
            old.transaction.beneficiary == t.beneficiary,
            Error::Forbidden,
        )?;
        ensure(
            old.kind == *kind
                && old.transaction.price_id == t.price_id
                && old.transaction.subscription_hash == t.subscription_hash
                && old.transaction.starts_at_ms == t.starts_at_ms
                && old.transaction.term_starts_at_ms == t.term_starts_at_ms,
            Error::IdempotencyConflict,
        )?;
    }
    let mut receipt = prior.cloned().unwrap_or(Receipt {
        transaction: t.clone(),
        kind: kind.clone(),
        delivered: false,
        replaced_at: None,
        revoked_stop: None,
    });
    let mut replaced = vec![];
    let StripeProductKind::Plan { plan, .. } = kind else {
        return Err(Error::UnsupportedProtocol);
    };
    let active = eligible_state(t) && receipt.replaced_at.is_none() && qualified_until(t) > at;
    let hard_stopped = matches!(t.state, StripeState::Canceled | StripeState::Revoked);

    if active && t.environment == StripeEnvironment::Live {
        // Strict mutual exclusion against Apple/Google store subscriptions, other live
        // Stripe subscriptions, and unstarted future Cash/PANDA renewals. Active
        // in-progress Cash/PANDA contracts are allowed to switch and are truncated below.
        ensure(
            !s.contracts.iter().any(|c| {
                let end = model::end(c);
                let overlaps = t.starts_at_ms.max(c.starts_at_ms) < end.min(t.expires_at_ms);
                if !overlaps || c.source.priority() != 2 {
                    return false;
                }
                match &c.source {
                    ContractSource::AppStore { .. } | ContractSource::GooglePlay { .. } => true,
                    ContractSource::Stripe {
                        subscription_hash,
                        environment,
                        ..
                    } => {
                        !(*environment == t.environment
                            && *subscription_hash == t.subscription_hash)
                    }
                    ContractSource::Cash { .. } | ContractSource::Sns { .. } => {
                        // Reject overlapping renewals that start with or after this segment,
                        // including one queued from a scheduled switch; user cancels them first.
                        c.starts_at_ms >= t.starts_at_ms
                    }
                    ContractSource::Promo { .. } | ContractSource::Compensation => false,
                }
            }),
            Error::Forbidden,
        )?;
        // Truncate active in-progress Cash/PANDA contracts superseded by this Stripe switch.
        for old in &mut s.contracts {
            if matches!(
                old.source,
                ContractSource::Cash { .. } | ContractSource::Sns { .. }
            ) && old.starts_at_ms < t.starts_at_ms
                && model::end(old) > t.starts_at_ms
            {
                old.terminated_at_ms =
                    Some(old.terminated_at_ms.unwrap_or(u64::MAX).min(t.starts_at_ms));
            }
        }
    }

    // Truncate older segments of the same Stripe subscription on upgrade or renewal.
    if active || hard_stopped {
        for old in &mut s.contracts {
            if old.contract_id != id
                && old.starts_at_ms <= t.starts_at_ms
                && matches!(
                    &old.source,
                    ContractSource::Stripe {
                        subscription_hash,
                        environment,
                        ..
                    } if *environment == t.environment && *subscription_hash == t.subscription_hash
                )
            {
                old.terminated_at_ms =
                    Some(old.terminated_at_ms.unwrap_or(u64::MAX).min(t.starts_at_ms));
                replaced.push(old.contract_id);
            }
        }
    }

    if let Some(idx) = s.contracts.iter().position(|c| c.contract_id == id) {
        let stop_time = t
            .revoked_at_ms
            .unwrap_or(t.checked_at_ms)
            .min(t.expires_at_ms)
            .max(t.starts_at_ms);
        {
            let existing = &mut s.contracts[idx];
            existing.expires_at_ms = t.expires_at_ms;
            existing.observed_at_ms = t.checked_at_ms;
            existing.qualified_until_ms = qualified_until(t);
            if let Some(cut) = receipt.replaced_at {
                existing.terminated_at_ms =
                    Some(existing.terminated_at_ms.unwrap_or(u64::MAX).min(cut));
            } else if hard_stopped {
                existing.terminated_at_ms =
                    Some(existing.terminated_at_ms.unwrap_or(u64::MAX).min(stop_time));
                receipt.revoked_stop = existing.terminated_at_ms;
            } else if active
                && receipt.revoked_stop.is_some()
                && existing.terminated_at_ms == receipt.revoked_stop
            {
                // Dispute won / revocation reversed: reopen termination boundary without
                // backfilling the paused execution window recorded in `resource_pauses`.
                existing.terminated_at_ms = None;
                receipt.revoked_stop = None;
            }
        }
        model::set_eligibility(
            s,
            idx,
            if active {
                Eligibility::Eligible
            } else {
                Eligibility::Ineligible
            },
            if active {
                t.checked_at_ms.max(t.starts_at_ms)
            } else {
                stop_time
            },
        )?;
        receipt.delivered |= active && s.contracts[idx].terminated_at_ms.is_none_or(|end| end > at);
    } else if active {
        model::push_contract(
            s,
            MembershipContract {
                term_starts_at_ms: t.term_starts_at_ms,
                resource_pauses: if prior.is_some() {
                    vec![(t.starts_at_ms, Some(t.checked_at_ms.max(t.starts_at_ms)))]
                } else {
                    vec![]
                },
                contract_id: id,
                plan: model::plan(catalog, plan)?,
                source: ContractSource::Stripe {
                    transaction_id: id,
                    subscription_hash: t.subscription_hash,
                    environment: t.environment.clone(),
                },
                starts_at_ms: t.starts_at_ms,
                expires_at_ms: t.expires_at_ms,
                terminated_at_ms: None,
                eligibility: Eligibility::Eligible,
                observed_at_ms: t.checked_at_ms,
                qualified_until_ms: qualified_until(t),
            },
            at,
        )?;
        receipt.delivered = true;
        s.contracts.sort_by_key(|c| c.starts_at_ms);
    } else if hard_stopped && prior.is_none() {
        // Record a zero-service tombstone for a segment canceled/refunded before delivery.
        model::push_contract(
            s,
            MembershipContract {
                term_starts_at_ms: t.term_starts_at_ms,
                resource_pauses: vec![(t.starts_at_ms, None)],
                contract_id: id,
                plan: model::plan(catalog, plan)?,
                source: ContractSource::Stripe {
                    transaction_id: id,
                    subscription_hash: t.subscription_hash,
                    environment: t.environment.clone(),
                },
                starts_at_ms: t.starts_at_ms,
                expires_at_ms: t.expires_at_ms,
                terminated_at_ms: Some(t.starts_at_ms),
                eligibility: Eligibility::Ineligible,
                observed_at_ms: t.checked_at_ms,
                qualified_until_ms: t.starts_at_ms,
            },
            at,
        )?;
        receipt.revoked_stop = Some(t.starts_at_ms);
        s.contracts.sort_by_key(|c| c.starts_at_ms);
    }

    receipt.transaction = t.clone();
    Ok((receipt, replaced))
}

fn apply_one(
    home: candid::Principal,
    transaction: StripeTransaction,
    at: u64,
    publish: bool,
) -> Result<(EntitlementView, bool)> {
    let sub_key = subscription_key(&transaction.environment, &transaction.subscription_hash);
    let previous = SUBSCRIPTIONS.with_borrow(|m| m.load(sub_key.as_slice()));
    let kind = with_config(|cfg| validate_transaction(&transaction, cfg, previous.as_ref(), at))?;
    let id = transaction_id(&transaction);
    let prior = RECEIPTS.with_borrow(|m| m.load(id.as_slice()));
    let facts = fingerprint(&transaction);
    let mut subject = api::get_subject(&transaction.beneficiary)?;
    if previous.as_ref().is_some_and(|p| {
        p.transaction.revision == transaction.revision
            && p.transaction.checked_at_ms == transaction.checked_at_ms
            && p.fingerprint == facts
    }) {
        return subject.view.ok_or(Error::NotFound).map(|v| (v, false));
    }
    ensure(
        !store::config(|c| c.paused)
            || prior.as_ref().is_some_and(|r| r.delivered)
            || !eligible_state(&transaction),
        Error::Forbidden,
    )?;
    let catalog = store::catalog(at);
    let switched = subject
        .active(transaction.starts_at_ms)
        .filter(|c| {
            matches!(
                c.source,
                ContractSource::Cash { .. } | ContractSource::Sns { .. }
            )
        })
        .map(|c| c.contract_id);
    let (receipt, mut replaced) = apply(
        &mut subject,
        &transaction,
        &kind,
        prior.as_ref(),
        &catalog,
        at,
    )?;
    if let Some(old) = &previous {
        let old_id = transaction_id(&old.transaction);
        if old_id != id && old.transaction.starts_at_ms <= transaction.starts_at_ms {
            replaced.push(old_id);
        }
    }
    let business_changed = previous.as_ref().is_none_or(|p| p.fingerprint != facts);
    if business_changed {
        subject.business_revision = subject
            .business_revision
            .checked_add(1)
            .ok_or(Error::QuotaExceeded)?;
    }
    let view = model::project(home, &mut subject, &catalog, at, store::next_catalog_at(at))?;
    if let Some(old) = switched
        && transaction.environment == StripeEnvironment::Live
        && receipt.delivered
        && prior.as_ref().is_none_or(|r| !r.delivered)
    {
        crate::product::end_switched_term(&subject.beneficiary, old);
    }
    replaced.sort_unstable();
    replaced.dedup();
    for old_id in replaced {
        if let Some(mut old) = RECEIPTS.with_borrow(|m| m.load(old_id.as_slice())) {
            old.replaced_at = Some(
                old.replaced_at
                    .unwrap_or(u64::MAX)
                    .min(transaction.starts_at_ms),
            );
            RECEIPTS.with_borrow_mut(|m| m.put(old_id.as_slice(), &old));
        }
    }
    RECEIPTS.with_borrow_mut(|m| m.put(id.as_slice(), &receipt));
    SUBSCRIPTIONS.with_borrow_mut(|m| {
        m.put(
            sub_key.as_slice(),
            &Observation {
                transaction,
                kind,
                fingerprint: facts,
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
fn apply_stripe_transaction(transaction: StripeTransaction) -> Result<EntitlementView> {
    let caller = ic_cdk::api::msg_caller();
    with_config(|cfg| ensure(cfg.verifiers.contains(&caller), Error::Forbidden))?;
    apply_one(ic_cdk::api::canister_self(), transaction, api::now(), true).map(|(view, _)| view)
}

/// Apply up to 64 verified Stripe observations in one update message, publishing
/// the certified root once at the end when at least one leaf changes.
#[ic_cdk::update]
fn apply_stripe_transactions_batch(
    transactions: Vec<StripeTransaction>,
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

#[ic_cdk::query]
fn get_stripe_receipt(
    environment: StripeEnvironment,
    subscription_hash: Hash,
) -> Result<Option<StripeReceipt>> {
    let caller = ic_cdk::api::msg_caller();
    with_config(|cfg| ensure(cfg.verifiers.contains(&caller), Error::Forbidden))?;
    let key = subscription_key(&environment, &subscription_hash);
    let Some(current) = SUBSCRIPTIONS.with_borrow(|m| m.load(key.as_slice())) else {
        return Ok(None);
    };
    let id = transaction_id(&current.transaction);
    let receipt = RECEIPTS
        .with_borrow(|m| m.load(id.as_slice()))
        .ok_or(Error::IntegrityFailed)?;
    Ok(Some(StripeReceipt {
        transaction_id: id,
        beneficiary: receipt.transaction.beneficiary,
        revision: receipt.transaction.revision,
        checked_at_ms: receipt.transaction.checked_at_ms,
        delivered: receipt.delivered,
        state: receipt.transaction.state,
        expires_at_ms: receipt.transaction.expires_at_ms,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use candid::Principal;
    use dmsg_protocol::billing::beneficiary;
    use dmsg_types::membership::Beneficiary;

    const NOW: u64 = 1_760_000_000_000;
    const HOUR: u64 = 60 * MINUTE;

    fn home() -> Principal {
        Principal::from_slice(&[7, 7])
    }

    fn commerce() -> Principal {
        Principal::from_slice(&[9, 9])
    }

    fn verifier() -> Principal {
        Principal::from_slice(&[5, 5])
    }

    fn sub(acct: u8) -> Beneficiary {
        beneficiary(home(), &AccountId([acct; 12]))
    }

    fn setup() {
        let catalog = Catalog {
            schema: 1,
            version: 1,
            effective_at_ms: NOW - DAY,
            plans: vec![
                PlanVersion {
                    plan_id: PlanId::Free,
                    catalog_version: 1,
                    price_cents: 0,
                    limits: ResourceLimits {
                        storage_bytes: 256 * 1024 * 1024,
                        active_channels: 10,
                        monthly_execution_units: 10,
                    },
                    weights: ExecutionWeights {
                        version: 1,
                        ed25519: 1,
                    },
                    terms_version: 1,
                },
                PlanVersion {
                    plan_id: PlanId::Plus,
                    catalog_version: 1,
                    price_cents: 1_000,
                    limits: ResourceLimits {
                        storage_bytes: 1024 * 1024 * 1024,
                        active_channels: 100,
                        monthly_execution_units: 100,
                    },
                    weights: ExecutionWeights {
                        version: 1,
                        ed25519: 1,
                    },
                    terms_version: 1,
                },
                PlanVersion {
                    plan_id: PlanId::Pro,
                    catalog_version: 1,
                    price_cents: 5_000,
                    limits: ResourceLimits {
                        storage_bytes: 10 * 1024 * 1024 * 1024,
                        active_channels: 1_000,
                        monthly_execution_units: 1_000,
                    },
                    weights: ExecutionWeights {
                        version: 1,
                        ed25519: 1,
                    },
                    terms_version: 1,
                },
                PlanVersion {
                    plan_id: PlanId::Max,
                    catalog_version: 1,
                    price_cents: 20_000,
                    limits: ResourceLimits {
                        storage_bytes: 100 * 1024 * 1024 * 1024,
                        active_channels: 10_000,
                        monthly_execution_units: 10_000,
                    },
                    weights: ExecutionWeights {
                        version: 1,
                        ed25519: 1,
                    },
                    terms_version: 1,
                },
            ],
            storage_products: vec![],
            terms_digest: Hash::new([1; 32]),
        };
        store::set_config(store::Config::new(CommerceInit {
            environment: Environment::Production,
            governance: Principal::from_slice(&[1]),
            membership_canister: Principal::from_slice(&[2]),
            user_homes: vec![home()],
            catalog: catalog.clone(),
            limits: CommerceLimits {
                max_subjects: 1_000,
                max_hot_orders: 1_000,
                max_orders: 1_000,
                daily_orders: 100,
                calls_per_minute: 100,
                calls_per_caller: 50,
                authorizations_per_minute: 100,
                refreshes_per_minute: 100,
            },
        }));
        store::save_catalog(&catalog);
        store::load_catalogs();
        CONFIG.with_borrow_mut(|c| {
            c.set(Stored(Some(StripeConfig {
                verifiers: vec![verifier()],
                environment: StripeEnvironment::Live,
                accept_test: false,
                products: vec![
                    StripeProduct {
                        price_id: "price_plus_yr".into(),
                        kind: StripeProductKind::Plan {
                            plan: PlanId::Plus,
                            interval: StripeInterval::Year,
                        },
                        enabled: true,
                    },
                    StripeProduct {
                        price_id: "price_pro_yr".into(),
                        kind: StripeProductKind::Plan {
                            plan: PlanId::Pro,
                            interval: StripeInterval::Year,
                        },
                        enabled: true,
                    },
                ],
            })))
        });
    }

    fn tx(
        acct: u8,
        sub_id: &str,
        price_id: &str,
        state: StripeState,
        rev: u64,
    ) -> StripeTransaction {
        StripeTransaction {
            beneficiary: sub(acct),
            subscription_hash: subscription_hash(&StripeEnvironment::Live, sub_id),
            price_id: price_id.into(),
            environment: StripeEnvironment::Live,
            state,
            term_starts_at_ms: NOW,
            starts_at_ms: NOW,
            expires_at_ms: NOW + 365 * DAY,
            revoked_at_ms: None,
            past_due_since_ms: None,
            base_contract_id: None,
            revision: rev,
            checked_at_ms: NOW,
        }
    }

    #[test]
    fn checkout_requires_an_enabled_price() {
        setup();
        assert!(checkout_enabled());
        let mut config = get_stripe_config().unwrap();
        for price in &mut config.products {
            price.enabled = false;
        }
        CONFIG.with_borrow_mut(|c| c.set(Stored(Some(config))));
        assert!(!checkout_enabled());
        CONFIG.with_borrow_mut(|c| c.set(Stored(None)));
        assert!(!checkout_enabled());
    }

    #[test]
    fn past_due_refresh_cannot_extend_the_grace_deadline() {
        setup();
        let mut t = tx(8, "sub_grace", "price_plus_yr", StripeState::Active, 1);
        apply_one(commerce(), t.clone(), NOW, false).unwrap();
        let deadline = NOW + PAST_DUE_GRACE_MS;
        t.state = StripeState::PastDue;
        t.past_due_since_ms = Some(NOW);
        t.checked_at_ms = deadline - HOUR;
        t.revision += 1;
        let (view, _) = apply_one(commerce(), t.clone(), t.checked_at_ms, false).unwrap();
        assert_eq!(view.valid_until_ms, deadline);
        t.checked_at_ms = deadline;
        t.revision += 1;
        let (view, _) = apply_one(commerce(), t, deadline, false).unwrap();
        assert_eq!(view.source_status, SourceStatus::Suspended);
    }

    #[test]
    fn stripe_lifecycle_upgrade_past_due_revoke_and_dispute_recovery() {
        setup();
        // 1. Initial Plus activation gets 24h lease.
        let t1 = tx(1, "sub_lifecycle", "price_plus_yr", StripeState::Active, 1);
        let (view, _) = apply_one(commerce(), t1.clone(), NOW, false).unwrap();
        assert_eq!(view.plan_snapshot.plan_id, PlanId::Plus);
        assert_eq!(view.source_status, SourceStatus::Active);
        assert_eq!(view.valid_until_ms, NOW + model::STRIPE_LEASE_MS);
        assert_eq!(view.business_revision, 1);

        // 2. Heartbeat refresh extends lease without bumping business_revision.
        let mut t2 = t1.clone();
        t2.revision = 2;
        t2.checked_at_ms = NOW + 12 * HOUR;
        let (view2, _) = apply_one(commerce(), t2, NOW + 12 * HOUR, false).unwrap();
        assert_eq!(view2.business_revision, 1);
        assert_eq!(
            view2.valid_until_ms,
            NOW + 12 * HOUR + model::STRIPE_LEASE_MS
        );

        // 3. Mid-period upgrade to Pro truncates Plus and creates a Pro segment.
        let up_at = NOW + 10 * DAY;
        let mut t3 = tx(1, "sub_lifecycle", "price_pro_yr", StripeState::Active, 3);
        t3.starts_at_ms = up_at;
        t3.checked_at_ms = up_at;
        let (view3, _) = apply_one(commerce(), t3.clone(), up_at, false).unwrap();
        assert_eq!(view3.plan_snapshot.plan_id, PlanId::Pro);
        assert_eq!(view3.business_revision, 2);

        // 4. PastDue within 14d grace remains eligible; after 14d suspends.
        let mut t4 = t3.clone();
        t4.state = StripeState::PastDue;
        t4.past_due_since_ms = Some(up_at + DAY);
        t4.revision = 4;
        t4.checked_at_ms = up_at + 3 * DAY;
        let (view4, _) = apply_one(commerce(), t4.clone(), up_at + 3 * DAY, false).unwrap();
        assert_eq!(view4.source_status, SourceStatus::Active);

        let mut t5 = t4;
        t5.revision = 5;
        t5.checked_at_ms = up_at + 16 * DAY;
        let (view5, _) = apply_one(commerce(), t5, up_at + 16 * DAY, false).unwrap();
        assert_eq!(view5.source_status, SourceStatus::Suspended);

        // 5. Dispute revoke terminates immediately; won dispute restores without backfilling pause.
        let revoke_at = up_at + 20 * DAY;
        let mut t6 = t3.clone();
        t6.state = StripeState::Revoked;
        t6.revoked_at_ms = Some(revoke_at);
        t6.revision = 6;
        t6.checked_at_ms = revoke_at;
        let (view6, _) = apply_one(commerce(), t6, revoke_at, false).unwrap();
        assert_eq!(view6.source_status, SourceStatus::Expired);

        let recover_at = up_at + 25 * DAY;
        let mut t7 = t3;
        t7.state = StripeState::Active;
        t7.revoked_at_ms = None;
        t7.revision = 7;
        t7.checked_at_ms = recover_at;
        let (view7, _) = apply_one(commerce(), t7, recover_at, false).unwrap();
        assert_eq!(view7.source_status, SourceStatus::Active);
        assert_eq!(view7.plan_snapshot.plan_id, PlanId::Pro);
    }

    #[test]
    fn stripe_can_supersede_active_cash_or_panda_but_not_store_or_future_renewal() {
        setup();
        let b = sub(2);
        let mut subject = model::Subject::new(b.clone());
        let cat = store::catalog(NOW);
        // Active Cash Plus contract covering [NOW - 30d, NOW + 335d).
        subject.contracts.push(MembershipContract {
            term_starts_at_ms: NOW - 30 * DAY,
            resource_pauses: vec![],
            contract_id: Hash::new([11; 32]),
            plan: model::plan(&cat, &PlanId::Plus).unwrap(),
            source: ContractSource::Cash {
                order_id: Hash::new([12; 32]),
            },
            starts_at_ms: NOW - 30 * DAY,
            expires_at_ms: NOW + 335 * DAY,
            terminated_at_ms: None,
            eligibility: Eligibility::Eligible,
            observed_at_ms: NOW - 30 * DAY,
            qualified_until_ms: NOW + 335 * DAY,
        });
        store::save_unpub(&subject);

        // Switching immediately to Stripe Pro succeeds and truncates old Cash contract.
        let t_switch = tx(2, "sub_switch_cash", "price_pro_yr", StripeState::Active, 1);
        let (view, _) = apply_one(commerce(), t_switch, NOW, false).unwrap();
        assert_eq!(view.plan_snapshot.plan_id, PlanId::Pro);
        let saved = store::load(&b).unwrap();
        let cash = saved
            .contracts
            .iter()
            .find(|c| matches!(c.source, ContractSource::Cash { .. }))
            .unwrap();
        assert_eq!(cash.terminated_at_ms, Some(NOW));

        // Account 3 has an active App Store subscription -> Stripe must be forbidden.
        let b3 = sub(3);
        let mut s3 = model::Subject::new(b3);
        s3.contracts.push(MembershipContract {
            term_starts_at_ms: NOW - DAY,
            resource_pauses: vec![],
            contract_id: Hash::new([21; 32]),
            plan: model::plan(&cat, &PlanId::Plus).unwrap(),
            source: ContractSource::AppStore {
                transaction_id: Hash::new([22; 32]),
                environment: Some(dmsg_types::app_store::StoreEnvironment::Production),
            },
            starts_at_ms: NOW - DAY,
            expires_at_ms: NOW + 364 * DAY,
            terminated_at_ms: None,
            eligibility: Eligibility::Eligible,
            observed_at_ms: NOW,
            qualified_until_ms: NOW + DAY,
        });
        store::save_unpub(&s3);
        let t_conflict = tx(3, "sub_vs_apple", "price_pro_yr", StripeState::Active, 1);
        assert_eq!(
            apply_one(commerce(), t_conflict, NOW, false),
            Err(Error::Forbidden)
        );

        // Account 4 has an unstarted future Cash renewal -> immediate Stripe must be refused.
        let b4 = sub(4);
        let mut s4 = model::Subject::new(b4);
        s4.contracts.push(MembershipContract {
            term_starts_at_ms: NOW + 10 * DAY,
            resource_pauses: vec![],
            contract_id: Hash::new([31; 32]),
            plan: model::plan(&cat, &PlanId::Plus).unwrap(),
            source: ContractSource::Cash {
                order_id: Hash::new([32; 32]),
            },
            starts_at_ms: NOW + 10 * DAY,
            expires_at_ms: NOW + 375 * DAY,
            terminated_at_ms: None,
            eligibility: Eligibility::Eligible,
            observed_at_ms: NOW,
            qualified_until_ms: NOW + 375 * DAY,
        });
        store::save_unpub(&s4);
        let t_future = tx(
            4,
            "sub_vs_future_cash",
            "price_pro_yr",
            StripeState::Active,
            1,
        );
        assert_eq!(
            apply_one(commerce(), t_future, NOW, false),
            Err(Error::Forbidden)
        );

        // A renewal queued from where a scheduled switch starts is refused, not cut short.
        let b6 = sub(6);
        let mut s6 = model::Subject::new(b6.clone());
        s6.contracts.push(MembershipContract {
            term_starts_at_ms: NOW,
            resource_pauses: vec![],
            contract_id: Hash::new([41; 32]),
            plan: model::plan(&cat, &PlanId::Plus).unwrap(),
            source: ContractSource::Cash {
                order_id: Hash::new([42; 32]),
            },
            starts_at_ms: NOW,
            expires_at_ms: NOW + 365 * DAY,
            terminated_at_ms: None,
            eligibility: Eligibility::Eligible,
            observed_at_ms: NOW,
            qualified_until_ms: NOW + 365 * DAY,
        });
        store::save_unpub(&s6);
        let t_queued = tx(
            6,
            "sub_vs_queued_cash",
            "price_pro_yr",
            StripeState::Active,
            1,
        );
        assert_eq!(
            apply_one(commerce(), t_queued, NOW, false),
            Err(Error::Forbidden)
        );
        assert_eq!(
            store::load(&b6).unwrap().contracts[0].terminated_at_ms,
            None
        );
    }

    #[test]
    fn stripe_idempotency_ownership_and_test_isolation() {
        setup();
        let t1 = tx(5, "sub_owned", "price_plus_yr", StripeState::Active, 2);
        let (v1, _) = apply_one(commerce(), t1.clone(), NOW, false).unwrap();
        // Exact retry is idempotent.
        let (v_dup, _) = apply_one(commerce(), t1.clone(), NOW, false).unwrap();
        assert_eq!(v1, v_dup);

        // Older revision or same revision with different facts fails.
        let mut stale = t1.clone();
        stale.revision = 1;
        assert_eq!(
            apply_one(commerce(), stale, NOW, false),
            Err(Error::IdempotencyConflict)
        );
        let mut mutated = t1.clone();
        mutated.price_id = "price_pro_yr".into();
        assert_eq!(
            apply_one(commerce(), mutated, NOW, false),
            Err(Error::IdempotencyConflict)
        );

        // Another beneficiary cannot hijack an existing subscription_hash.
        let mut hijack = t1;
        hijack.beneficiary = sub(6);
        hijack.revision = 3;
        assert_eq!(
            apply_one(commerce(), hijack, NOW, false),
            Err(Error::Forbidden)
        );

        // Test environment is rejected when accept_test is false.
        let mut test_tx = tx(7, "sub_test_only", "price_plus_yr", StripeState::Active, 1);
        test_tx.environment = StripeEnvironment::Test;
        test_tx.subscription_hash = subscription_hash(&StripeEnvironment::Test, "sub_test_only");
        assert_eq!(
            apply_one(commerce(), test_tx.clone(), NOW, false),
            Err(Error::Forbidden)
        );

        // Frozen v1/v2 terms return UnsupportedProtocol for Stripe contracts.
        let saved = store::load(&sub(5)).unwrap();
        let legacy_src = saved.contracts[0].source.clone();
        assert_eq!(
            crate::terms_v1::ContractSourceV1::try_from(legacy_src.clone()).err(),
            Some(Error::UnsupportedProtocol)
        );
        assert_eq!(
            crate::terms_v1::ContractSourceV2::try_from(legacy_src).err(),
            Some(Error::UnsupportedProtocol)
        );
    }
}
