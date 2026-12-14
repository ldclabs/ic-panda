//! Verifier-authorized fixed grants. An application and its receipt are one IC message.
use crate::{
    api, model, product,
    stable_codec::{
        CompactBeneficiary, Versioned, is_false, is_zero_u8, is_zero_u64, plan_id_from_u8,
        plan_id_to_u8,
    },
    store,
};
use candid::Principal;
use cbor2::Cbor;
use dmsg_protocol::{authenticated, digest};
use dmsg_runtime::{
    admin::{self, Validation, validation},
    storage::{CompactStored, MapExt, StableCodec, Stored},
};
use dmsg_types::{
    billing::*,
    membership::{Beneficiary, Eligibility},
    promo::*,
    *,
};
use ic_stable_structures::{
    DefaultMemoryImpl, StableBTreeMap, StableCell, memory_manager::VirtualMemory,
};
use std::{cell::RefCell, collections::BTreeSet};

type Memory = VirtualMemory<DefaultMemoryImpl>;

#[derive(Clone)]
struct ReceiptRow(PromoReceipt);

#[derive(Clone, Cbor)]
struct CompactPromoReceipt {
    #[cbor(key = 1)]
    grant_id: Hash,
    #[cbor(key = 2)]
    beneficiary: CompactBeneficiary,
    #[cbor(key = 3)]
    plan: u8,
    #[cbor(key = 4)]
    #[serde(default, skip_serializing_if = "is_false")]
    compensation: bool,
    #[cbor(key = 5)]
    starts_at_ms: u64,
    #[cbor(key = 6)]
    expires_at_ms: u64,
    /// `0` = Applied, `1` = Rejected, `2` = Revoked.
    #[cbor(key = 7)]
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    outcome_tag: u8,
    #[cbor(key = 8)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rejected_reason: Option<String>,
    #[cbor(key = 9)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revoked_at_ms: Option<u64>,
    #[cbor(key = 10)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conversion: Option<(String, u64)>,
    #[cbor(key = 11)]
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    business_revision: u64,
}

impl StableCodec for ReceiptRow {
    type Repr = Versioned<PromoReceipt, CompactPromoReceipt>;

    fn to_repr(&self) -> Self::Repr {
        let r = &self.0;
        let (outcome_tag, rejected_reason, revoked_at_ms) = match &r.outcome {
            PromoOutcome::Applied => (0, None, None),
            PromoOutcome::Rejected(reason) => (1, Some(reason.clone()), None),
            PromoOutcome::Revoked(at) => (2, None, Some(*at)),
        };
        Versioned::compact(CompactPromoReceipt {
            grant_id: r.grant.grant_id,
            beneficiary: CompactBeneficiary::encode(&r.grant.beneficiary),
            plan: plan_id_to_u8(&r.grant.plan),
            compensation: r.grant.compensation,
            starts_at_ms: r.grant.starts_at_ms,
            expires_at_ms: r.grant.expires_at_ms,
            outcome_tag,
            rejected_reason,
            revoked_at_ms,
            conversion: r.conversion.clone(),
            business_revision: r.business_revision,
        })
    }

    fn from_repr(repr: Self::Repr) -> Self {
        match repr {
            Versioned::Legacy(r) => Self(*r),
            Versioned::Compact(c) => {
                let outcome = match c.outcome_tag {
                    0 => PromoOutcome::Applied,
                    1 => PromoOutcome::Rejected(c.rejected_reason.unwrap_or_default()),
                    2 => PromoOutcome::Revoked(c.revoked_at_ms.expect("promo revoked_at_ms")),
                    tag => panic!("incompatible commerce stable schema: promo outcome {tag}"),
                };
                Self(PromoReceipt {
                    grant: PromoGrant {
                        grant_id: c.grant_id,
                        beneficiary: c.beneficiary.decode(),
                        plan: plan_id_from_u8(c.plan),
                        compensation: c.compensation,
                        starts_at_ms: c.starts_at_ms,
                        expires_at_ms: c.expires_at_ms,
                    },
                    outcome,
                    conversion: c.conversion,
                    business_revision: c.business_revision,
                })
            }
        }
    }
}

thread_local! {
    static CONFIG: RefCell<StableCell<Stored<PromoConfig>, Memory>> = RefCell::new(StableCell::init(store::memory(41), Stored(PromoConfig::default())));
    static RECEIPTS: RefCell<StableBTreeMap<Vec<u8>, CompactStored<ReceiptRow>, Memory>> = RefCell::new(StableBTreeMap::init(store::memory(42)));
    static COUNTS: RefCell<StableCell<Stored<Vec<PromoCount>>, Memory>> = RefCell::new(StableCell::init(store::memory(43), Stored(vec![])));
}

fn validate(config: &PromoConfig) -> Result<()> {
    ensure_valid(
        config.verifiers.len() <= 8 && (!config.enabled || !config.verifiers.is_empty()),
        "promo verifiers",
    )?;
    let mut unique = BTreeSet::new();
    for p in &config.verifiers {
        authenticated(*p)?;
        ensure_valid(unique.insert(*p), "duplicate verifier")?;
    }
    Ok(())
}

#[ic_cdk::update]
fn set_promo_config(config: PromoConfig) -> Result<()> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    validate(&config)?;
    CONFIG.with_borrow_mut(|c| c.set(Stored(config)));
    Ok(())
}

#[ic_cdk::query]
fn validate_set_promo_config(config: PromoConfig) -> Validation {
    validation(validate(&config).map(|()| {
        let verifiers: Vec<String> = config.verifiers.iter().map(Principal::to_text).collect();
        format!(
            "Set promotional grants enabled={} with verifiers [{}].{}",
            config.enabled,
            verifiers.join(", "),
            admin::unchanged(CONFIG.with_borrow(|c| c.get().0 != config), "Already set"),
        )
    }))
}

#[ic_cdk::query]
fn get_promo_config() -> PromoConfig {
    CONFIG.with_borrow(|c| c.get().0.clone())
}

fn grants_enabled() -> bool {
    CONFIG.with_borrow(|c| c.get().0.enabled) && !store::config(|c| c.paused)
}

#[ic_cdk::query]
fn promo_stats() -> Vec<PromoCount> {
    COUNTS.with_borrow(|c| c.get().0.clone())
}

pub(crate) fn is_authorized(caller: Principal, allow_admin: bool) -> bool {
    CONFIG.with_borrow(|c| c.get().0.verifiers.contains(&caller))
        || (allow_admin && store::check_admin(caller).is_ok())
}

fn authorized(caller: Principal, allow_admin: bool) -> Result<()> {
    ensure(is_authorized(caller, allow_admin), Error::Forbidden)
}

fn count(grant: &PromoGrant, revoked: bool) {
    COUNTS.with_borrow_mut(|c| {
        let mut rows = c.get().0.clone();
        let days = ((grant.expires_at_ms - grant.starts_at_ms) / DAY) as u16;
        let index = rows.iter().position(|r| {
            r.plan == grant.plan && r.days == days && r.compensation == grant.compensation
        });
        let row = match index {
            Some(i) => &mut rows[i],
            None => {
                rows.push(PromoCount {
                    plan: grant.plan.clone(),
                    days,
                    compensation: grant.compensation,
                    issued: 0,
                    revoked: 0,
                });
                rows.last_mut().unwrap()
            }
        };
        if revoked {
            row.revoked += 1;
        } else {
            row.issued += 1;
        }
        c.set(Stored(rows));
    });
}

fn receipt(id: &Hash) -> Option<PromoReceipt> {
    RECEIPTS.with_borrow(|t| t.load(id.as_slice()).map(|row| row.0))
}

fn record(r: PromoReceipt) -> PromoReceipt {
    RECEIPTS.with_borrow_mut(|t| t.put(r.grant.grant_id.as_slice(), &ReceiptRow(r.clone())));
    r
}

fn validate_grant(g: &PromoGrant) -> Result<()> {
    api::valid_subject(&g.beneficiary)?;
    ensure_valid(
        g.grant_id.iter().any(|b| *b != 0)
            && g.plan != PlanId::Free
            && g.expires_at_ms
                .checked_sub(g.starts_at_ms)
                .is_some_and(|d| d == 30 * DAY || d == 365 * DAY),
        "grant terms",
    )
}

/// Attribute a real purchase to the latest marketing grant. The receipt survives pruning.
/// Clears `attribution_grant_id` once converted or past its attribution window so later
/// daily store refreshes never perform lifelong dead reads against `RECEIPTS`.
pub(crate) fn observe_purchase(s: &mut model::Subject, at: u64) {
    let Some(id) = s.attribution_grant_id else {
        return;
    };
    let Some(mut r) = receipt(&id) else {
        s.attribution_grant_id = None;
        return;
    };
    if r.outcome != PromoOutcome::Applied {
        s.attribution_grant_id = None;
        return;
    }
    let limit = r.grant.expires_at_ms.saturating_add(30 * DAY);
    let first = s
        .contracts
        .iter()
        .filter(|c| {
            c.source.priority() == 2
                && c.starts_at_ms >= r.grant.starts_at_ms
                && c.starts_at_ms <= at.min(limit)
                && model::end(c) > c.starts_at_ms
        })
        .min_by_key(|c| c.starts_at_ms);
    if let Some(c) = first
        && r.conversion
            .as_ref()
            .is_none_or(|(_, old)| c.starts_at_ms < *old)
    {
        r.conversion = Some((display(c).source_kind, c.starts_at_ms));
        record(r);
        s.attribution_grant_id = None;
    } else if r.conversion.is_some() || at > limit {
        s.attribution_grant_id = None;
    }
}

fn contract_id(g: &PromoGrant) -> Hash {
    digest("dmsg/promo/contract/v1", &g.grant_id)
}

fn admission(s: &model::Subject, grant: &PromoGrant, at: u64) -> Result<Option<&'static str>> {
    if at >= grant.expires_at_ms || grant.starts_at_ms > at.saturating_add(MINUTE) {
        return Ok(Some("PROMO_EXPIRED"));
    }
    for c in &s.contracts {
        if c.source.is_sandbox() || model::end(c) <= grant.starts_at_ms {
            continue;
        }
        if !c.source.is_grant()
            && c.starts_at_ms <= at
            && model::end(c) > at
            && (c.eligibility == Eligibility::Unverifiable
                || (c.eligibility == Eligibility::Eligible && c.qualified_until_ms <= at))
        {
            return Err(Error::MembershipStale);
        }
        return Ok(Some(if c.source.is_grant() {
            "PROMO_ACTIVE_GRANT"
        } else {
            "PROMO_ACTIVE_PAID_PLAN"
        }));
    }
    Ok(None)
}

fn save_projection(home: Principal, s: &mut model::Subject, at: u64) -> Result<()> {
    s.business_revision = s
        .business_revision
        .checked_add(1)
        .ok_or(Error::QuotaExceeded)?;
    model::project(home, s, &store::catalog(at), at, store::next_catalog_at(at))?;
    store::save(s);
    Ok(())
}

#[ic_cdk::update]
fn apply_promo_grant(grant: PromoGrant) -> Result<PromoReceipt> {
    authorized(ic_cdk::api::msg_caller(), false)?;
    if let Some(r) = receipt(&grant.grant_id) {
        ensure(r.grant == grant, Error::IdempotencyConflict)?;
        return Ok(r);
    }
    validate_grant(&grant)?;
    let at = api::now();
    let mut s = match api::get_subject(&grant.beneficiary) {
        Ok(s) => s,
        Err(Error::QuotaExceeded) => {
            return Ok(record(PromoReceipt {
                grant,
                outcome: PromoOutcome::Rejected("PROMO_CAPACITY".into()),
                business_revision: 0,
                conversion: None,
            }));
        }
        Err(error) => return Err(error),
    };
    let rejection = if !grants_enabled() {
        Some("PROMO_PAUSED")
    } else if product::base_reserved(&grant.beneficiary, at) {
        Some("PROMO_PURCHASE_PENDING")
    } else {
        admission(&s, &grant, at)?
    };
    let outcome = if let Some(reason) = rejection {
        PromoOutcome::Rejected(reason.to_owned())
    } else {
        let plan = model::plan(&store::catalog(at), &grant.plan)?;
        model::push_contract(
            &mut s,
            MembershipContract {
                term_starts_at_ms: grant.starts_at_ms,
                resource_pauses: vec![],
                contract_id: contract_id(&grant),
                plan,
                source: if grant.compensation {
                    ContractSource::Compensation
                } else {
                    ContractSource::Promo {
                        grant_id: grant.grant_id,
                    }
                },
                starts_at_ms: grant.starts_at_ms,
                expires_at_ms: grant.expires_at_ms,
                terminated_at_ms: None,
                eligibility: Eligibility::Eligible,
                observed_at_ms: at,
                qualified_until_ms: grant.expires_at_ms,
            },
            at,
        )?;
        s.contracts.sort_by_key(|c| c.starts_at_ms);
        if !grant.compensation {
            s.attribution_grant_id = Some(grant.grant_id);
        }
        save_projection(ic_cdk::api::canister_self(), &mut s, at)?;
        count(&grant, false);
        PromoOutcome::Applied
    };
    Ok(record(PromoReceipt {
        grant,
        conversion: None,
        business_revision: s.business_revision,
        outcome,
    }))
}

#[ic_cdk::update]
fn get_promo_receipt(id: Hash) -> Result<Option<PromoReceipt>> {
    authorized(ic_cdk::api::msg_caller(), true)?;
    Ok(receipt(&id))
}

#[ic_cdk::update]
fn revoke_promo_grant(id: Hash) -> Result<PromoReceipt> {
    authorized(ic_cdk::api::msg_caller(), true)?;
    let mut r = receipt(&id).ok_or(Error::NotFound)?;
    if r.outcome != PromoOutcome::Applied {
        return Ok(r);
    }
    let at = api::now();
    // Changing the business revision cannot invalidate a purchase already reserved for delivery.
    ensure(
        !product::base_reserved(&r.grant.beneficiary, at),
        Error::Pending,
    )?;
    let mut s = store::load(&r.grant.beneficiary)?;
    if let Some(c) = s
        .contracts
        .iter_mut()
        .find(|c| c.contract_id == contract_id(&r.grant))
    {
        c.terminated_at_ms = Some(at.max(c.starts_at_ms).min(c.expires_at_ms));
    }
    save_projection(ic_cdk::api::canister_self(), &mut s, at)?;
    count(&r.grant, true);
    r.business_revision = s.business_revision;
    r.outcome = PromoOutcome::Revoked(at);
    Ok(record(r))
}

/// Authority observation for issuing one guest pass. The caller also enforces its annual limit.
#[ic_cdk::update]
fn check_guest_pass_issuer(b: Beneficiary) -> Result<u64> {
    authorized(ic_cdk::api::msg_caller(), false)?;
    ensure(grants_enabled(), Error::Forbidden)?;
    api::valid_subject(&b)?;
    let at = api::now();
    let s = store::load(&b)?;
    let c = s
        .active(at)
        .filter(|c| {
            c.source.priority() == 2
                && c.terminated_at_ms.is_none()
                && c.eligibility == Eligibility::Eligible
        })
        .ok_or(Error::MembershipIneligible)?;
    let until = model::end(c)
        .min(c.qualified_until_ms)
        .min(at.saturating_add(MINUTE));
    ensure(until > at, Error::MembershipStale)?;
    Ok(until)
}

fn display(c: &MembershipContract) -> TermDisplayV3 {
    let (kind, reference, environment, token) = match &c.source {
        ContractSource::Cash { order_id } => ("cash", Some(*order_id), None, None),
        ContractSource::Sns { claim_id } => ("sns", Some(*claim_id), None, None),
        ContractSource::AppStore {
            transaction_id,
            environment,
        } => (
            "app_store",
            Some(*transaction_id),
            environment.as_ref().map(|v| format!("{v:?}")),
            None,
        ),
        ContractSource::GooglePlay {
            transaction_id,
            token_hash,
            environment,
        } => (
            "google_play",
            Some(*transaction_id),
            Some(format!("{environment:?}")),
            Some(*token_hash),
        ),
        ContractSource::Stripe {
            transaction_id,
            subscription_hash,
            environment,
        } => (
            "stripe",
            Some(*transaction_id),
            Some(format!("{environment:?}")),
            Some(*subscription_hash),
        ),
        ContractSource::Promo { grant_id } => ("promo", Some(*grant_id), None, None),
        ContractSource::Compensation => ("compensation", None, None, None),
    };
    TermDisplayV3 {
        contract_id: c.contract_id,
        plan_id: format!("{:?}", c.plan.plan_id),
        source_kind: kind.into(),
        source_ref: reference,
        is_sandbox: c.source.is_sandbox(),
        store_environment: environment,
        store_token_hash: token,
        term_starts_at_ms: c.term_starts_at_ms,
        starts_at_ms: c.starts_at_ms,
        expires_at_ms: c.expires_at_ms,
        terminated_at_ms: c.terminated_at_ms,
    }
}

fn display_terms(b: Beneficiary, at: u64) -> Result<TermsDisplayV3> {
    api::valid_subject(&b)?;
    let s = match store::load(&b) {
        Ok(s) => s,
        Err(Error::NotFound) => model::Subject::new(b),
        Err(e) => return Err(e),
    };
    let formal = s.active(at).filter(|c| c.source.priority() == 2);
    let mut allowed_actions = vec![];
    if formal.is_none_or(|c| c.eligibility == Eligibility::Eligible && c.qualified_until_ms > at) {
        match formal.map(|c| &c.source) {
            Some(ContractSource::AppStore { .. }) => allowed_actions.push("app_store"),
            Some(ContractSource::GooglePlay { .. }) => allowed_actions.push("google_play"),
            Some(ContractSource::Stripe { .. }) => allowed_actions.push("stripe"),
            _ => {
                if crate::stripe::checkout_enabled() && !product::base_reserved(&s.beneficiary, at)
                {
                    allowed_actions.push("stripe");
                }
                allowed_actions.extend(["cash", "sns"]);
                if formal.is_none() {
                    allowed_actions.extend(["app_store", "google_play"]);
                }
            }
        }
        if formal.is_some_and(|c| c.terminated_at_ms.is_none()) {
            allowed_actions.push("storage");
        }
    }
    let refund = model::refund_window(&s, at);
    if refund.is_some() {
        allowed_actions.push("refund");
    }
    Ok(TermsDisplayV3 {
        business_revision: s.business_revision,
        contracts: s.contracts.iter().map(display).collect(),
        addons: s
            .addons
            .into_iter()
            .filter(|a| a.expires_at_ms > at)
            .collect(),
        refund,
        allowed_actions: allowed_actions.into_iter().map(str::to_owned).collect(),
    })
}

#[ic_cdk::query]
fn get_membership_terms_v3(b: Beneficiary) -> std::result::Result<TermsDisplayV3, TermsErrorV3> {
    display_terms(b, api::now()).map_err(|e| TermsErrorV3 {
        code: format!("{e:?}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmsg_protocol::billing::beneficiary;
    use dmsg_runtime::storage::{compact_bytes, compact_from_bytes};

    #[test]
    fn compact_promo_receipt_decodes_legacy_and_shrinks() {
        let receipt = PromoReceipt {
            grant: PromoGrant {
                grant_id: Hash::new([3; 32]),
                beneficiary: beneficiary(Principal::from_slice(&[7]), &AccountId([4; 12])),
                plan: PlanId::Pro,
                compensation: false,
                starts_at_ms: 1_700_000_000_000,
                expires_at_ms: 1_700_000_000_000 + 30 * DAY,
            },
            outcome: PromoOutcome::Applied,
            conversion: Some(("cash".into(), 1_700_000_500_000)),
            business_revision: 2,
        };
        let legacy = cbor2::to_vec(&receipt).unwrap();
        let compact = compact_bytes(&ReceiptRow(receipt.clone()));
        assert_eq!(compact_from_bytes::<ReceiptRow>(&legacy).0, receipt);
        assert_eq!(compact_from_bytes::<ReceiptRow>(&compact).0, receipt);
        assert!(
            compact.len() * 2 <= legacy.len(),
            "promo compact={} B was not <= 50% of legacy={} B",
            compact.len(),
            legacy.len()
        );
    }
}
