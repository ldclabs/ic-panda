use candid::Principal;
use dmsg_protocol::billing::*;
use dmsg_types::{
    billing::*,
    integration::{CASH_REFUND_WINDOW_MS, PANDA_LEASE_MS},
    membership::*,
    *,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Subject {
    pub beneficiary: Beneficiary,
    pub created_at_ms: Option<u64>,
    pub business_revision: u64,
    pub lease_revision: u64,
    pub contracts: Vec<MembershipContract>,
    pub addons: Vec<StorageAddon>,
    pub view: Option<EntitlementView>,
    pub last_service_end_ms: Option<u64>,
    #[serde(default)]
    pub last_sandbox_service_end_ms: Option<u64>,
    #[serde(default)]
    pub last_grant_end_ms: Option<u64>,
    #[serde(default)]
    pub attribution_grant_id: Option<Hash>,
    pub retry_after_ms: u64,
    /// Refundable independent addons require their own fresh store observation,
    /// including when their original base subscription has ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_qualifications: Option<std::collections::BTreeMap<Hash, (u64, u64)>>,
}

impl Subject {
    pub fn new(b: Beneficiary) -> Self {
        Self {
            beneficiary: b,
            created_at_ms: None,
            business_revision: 0,
            lease_revision: 0,
            contracts: vec![],
            addons: vec![],
            view: None,
            last_service_end_ms: None,
            last_sandbox_service_end_ms: None,
            last_grant_end_ms: None,
            attribution_grant_id: None,
            retry_after_ms: 0,
            store_qualifications: None,
        }
    }

    pub fn active(&self, at: u64) -> Option<&MembershipContract> {
        // On a tie `max_by_key` keeps the last, so the later delivery stays in force.
        self.contracts
            .iter()
            .filter(|c| c.starts_at_ms <= at && at < end(c))
            .max_by_key(|c| (c.source.priority(), c.starts_at_ms))
    }
}

pub fn end(c: &MembershipContract) -> u64 {
    c.expires_at_ms.min(c.terminated_at_ms.unwrap_or(u64::MAX))
}

/// Longest resource lease for rights that are never withdrawn once issued.
pub const CASH_LEASE_MS: u64 = 30 * DAY;

/// Longest resource lease for a first cash purchase in its refund window.
pub const REFUNDABLE_LEASE_MS: u64 = 60 * MINUTE;

/// Longest resource lease for App Store subscriptions. Server Notifications V2
/// deliver refunds directly; periodic status checks refresh this fallback lease.
pub const APP_STORE_LEASE_MS: u64 = DAY;

/// Longest resource lease for Google Play subscriptions and independent storage
/// qualifications. RTDN delivers changes directly; periodic status checks refresh
/// this fallback lease.
pub const GOOGLE_PLAY_LEASE_MS: u64 = DAY;

/// Longest resource lease for Stripe subscriptions. Webhooks deliver renewals,
/// upgrades, refunds and disputes directly; periodic checks refresh this fallback lease.
pub const STRIPE_LEASE_MS: u64 = DAY;

/// Longest resource lease for promotional and compensation grants. Revocation happens
/// directly on this canister and recertifies the subject immediately, so a 7-day lease
/// avoids daily refresh updates while bounding stale offline caches.
pub const PROMO_LEASE_MS: u64 = 7 * DAY;

/// The subject's first cash base contract while its unused time can still be
/// refunded: its only formal base contract ever, started, not ended, within
/// [`CASH_REFUND_WINDOW_MS`] of its start. An upgrade or a renewal adds a
/// second contract and closes the window.
pub fn refund_window(s: &Subject, at: u64) -> Option<RefundWindow> {
    let mut formal = s.contracts.iter().filter(|c| c.source.priority() == 2);
    let c = formal.next()?;
    if formal.next().is_some() {
        return None;
    }
    let ContractSource::Cash { order_id } = c.source else {
        return None;
    };
    let until = c
        .starts_at_ms
        .saturating_add(CASH_REFUND_WINDOW_MS)
        .min(end(c));
    (s.last_service_end_ms.is_none()
        && c.terminated_at_ms.is_none()
        && c.starts_at_ms <= at
        && at < until)
        .then_some(RefundWindow {
            contract_id: c.contract_id,
            order_id,
            until_ms: until,
        })
}

/// Retained storage add-ons per subject; expired add-ons do not count.
pub const MAX_ADDONS: usize = 64;
/// Maximum retained base contracts per subject, including current-month history.
pub const MAX_CONTRACTS: usize = 64;
/// Maximum retained sandbox base contracts per subject, reserving capacity for
/// formal subscriptions and grants within [`MAX_CONTRACTS`].
pub const MAX_SANDBOX_CONTRACTS: usize = 48;
const MAX_PAUSES: usize = 128;
const MAX_SUBJECT_EXTRA_PAUSES: usize = 256;

const _: () = assert!(
    1 + 2 * MAX_CONTRACTS + 2 * (MAX_CONTRACTS + MAX_SUBJECT_EXTRA_PAUSES) + 256
        == MAX_MONTH_SEGMENTS
);

fn extra_pauses(s: &Subject) -> usize {
    s.contracts
        .iter()
        .map(|c| c.resource_pauses.len().saturating_sub(1))
        .sum()
}

fn prune_old_pauses(s: &mut Subject, at: u64) -> Result<()> {
    let month_start = month_bounds(month_utc(at)?)?.0;
    for c in &mut s.contracts {
        c.resource_pauses
            .retain(|(_, end)| end.is_none_or(|end| end > month_start));
    }
    Ok(())
}

/// Push a base contract while keeping `s.contracts` bounded by [`MAX_CONTRACTS`].
/// Keep the intervals needed for this month and any replayable store receipt,
/// while reserving slots so sandbox churn never blocks formal purchases or grants.
pub fn push_contract(s: &mut Subject, contract: MembershipContract, at: u64) -> Result<()> {
    let added_extra = contract.resource_pauses.len().saturating_sub(1);
    let sandbox_full = contract.source.is_sandbox()
        && s.contracts.iter().filter(|c| c.source.is_sandbox()).count() >= MAX_SANDBOX_CONTRACTS;
    if s.contracts.len() >= MAX_CONTRACTS
        || sandbox_full
        || extra_pauses(s).saturating_add(added_extra) > MAX_SUBJECT_EXTRA_PAUSES
    {
        prune(s, at)?;
    }
    if contract.source.is_sandbox() {
        ensure(
            s.contracts.iter().filter(|c| c.source.is_sandbox()).count() < MAX_SANDBOX_CONTRACTS,
            Error::QuotaExceeded,
        )?;
    }
    ensure(
        s.contracts.len() < MAX_CONTRACTS
            && contract.resource_pauses.len() <= MAX_PAUSES
            && extra_pauses(s).saturating_add(added_extra) <= MAX_SUBJECT_EXTRA_PAUSES,
        Error::QuotaExceeded,
    )?;
    s.contracts.push(contract);
    Ok(())
}

/// Record a qualification result. A loss pauses paid execution time immediately.
/// Each contract keeps one guaranteed pause slot so revocations on one contract
/// are never blocked by repeated pauses on another.
pub fn set_eligibility(
    s: &mut Subject,
    index: usize,
    eligibility: Eligibility,
    at: u64,
) -> Result<()> {
    let open = s.contracts[index]
        .resource_pauses
        .last()
        .is_some_and(|(_, end)| end.is_none());
    if eligibility == Eligibility::Eligible {
        if open {
            let last = s.contracts[index]
                .resource_pauses
                .last_mut()
                .expect("open pause");
            // Clock skew on provider timestamps must never create an inverted `(start > end)` pause.
            last.1 = Some(at.max(last.0));
        }
    } else if !open {
        let needs_extra = !s.contracts[index].resource_pauses.is_empty();
        if s.contracts[index].resource_pauses.len() >= MAX_PAUSES
            || (needs_extra && extra_pauses(s) >= MAX_SUBJECT_EXTRA_PAUSES)
        {
            prune_old_pauses(s, at)?;
        }
        let extra = extra_pauses(s);
        let c = &mut s.contracts[index];
        ensure(c.resource_pauses.len() < MAX_PAUSES, Error::QuotaExceeded)?;
        if !c.resource_pauses.is_empty() {
            ensure(extra < MAX_SUBJECT_EXTRA_PAUSES, Error::QuotaExceeded)?;
        }
        c.resource_pauses.push((at, None));
    }
    s.contracts[index].eligibility = eligibility;
    Ok(())
}

pub fn add_storage(s: &mut Subject, addon: StorageAddon, at: u64) -> Result<()> {
    s.addons.retain(|a| a.expires_at_ms > at);
    if let Some(qualifications) = &mut s.store_qualifications {
        qualifications.retain(|id, _| s.addons.iter().any(|a| a.contract_id == *id));
    }
    ensure(s.addons.len() < MAX_ADDONS, Error::QuotaExceeded)?;
    s.addons.push(addon);
    Ok(())
}

/// User owns historical consumed/held units. Commerce only serves the current
/// execution month, so old resource intervals need not grow every subject read.
pub fn prune(s: &mut Subject, at: u64) -> Result<()> {
    let month_start = month_bounds(month_utc(at)?)?.0;
    s.contracts.retain(|c| {
        let end = end(c);
        // Keep store replacement/refund boundaries while the original receipt
        // could still be replayed or legitimately restored after a refund reversal.
        let retain_store = matches!(
            c.source,
            ContractSource::AppStore { .. }
                | ContractSource::GooglePlay { .. }
                | ContractSource::Stripe { .. }
        ) && c.expires_at_ms > month_start;
        if end <= month_start && !retain_store {
            let last = if c.source.is_sandbox() {
                &mut s.last_sandbox_service_end_ms
            } else if c.source.is_grant() {
                &mut s.last_grant_end_ms
            } else {
                &mut s.last_service_end_ms
            };
            *last = Some(last.unwrap_or(0).max(end));
            false
        } else {
            true
        }
    });
    for c in &mut s.contracts {
        c.resource_pauses
            .retain(|(_, end)| end.is_none_or(|end| end > month_start));
    }
    s.addons.retain(|a| a.expires_at_ms > at);
    if let Some(qualifications) = &mut s.store_qualifications {
        qualifications.retain(|id, _| s.addons.iter().any(|a| a.contract_id == *id));
    }
    Ok(())
}

pub fn plan(catalog: &Catalog, id: &PlanId) -> Result<PlanVersion> {
    catalog
        .plans
        .iter()
        .find(|p| p.plan_id == *id)
        .cloned()
        .ok_or(Error::NotFound)
}

pub fn validate_catalog(c: &Catalog) -> Result<()> {
    ensure_valid(
        c.schema == 1 && c.version > 0 && c.plans.len() == 4 && c.storage_products.len() <= 16,
        "resource catalog",
    )?;
    for id in [PlanId::Free, PlanId::Plus, PlanId::Pro, PlanId::Max] {
        let p = plan(c, &id)?;
        ensure_valid(
            p.catalog_version == c.version
                && p.weights.ed25519 > 0
                && p.weights.version > 0
                && p.limits.storage_bytes <= 1_099_511_627_776
                && p.limits.active_channels <= 10_000
                && p.limits.monthly_execution_units <= 100_000,
            "plan",
        )?;
    }
    ensure_valid(
        c.plans.iter().all(|p| p.weights == c.plans[0].weights),
        "uniform execution weights",
    )?;
    ensure_valid(plan(c, &PlanId::Free)?.price_cents == 0, "Free price")?;
    for p in &c.storage_products {
        ensure_valid(
            p.price_cents > 0 && p.storage_bytes > 0 && p.storage_bytes <= 1_099_511_627_776,
            "storage product",
        )?;
    }
    Ok(())
}

/// Existing contracts keep their price and terms, while higher current limits
/// are available to the same tier. Never lower the contract's promised limits.
fn plan_limits(snapshot: &PlanVersion, catalog: &Catalog) -> Result<ResourceLimits> {
    let current = plan(catalog, &snapshot.plan_id)?;
    let mut limits = snapshot.limits.clone();
    limits.storage_bytes = limits.storage_bytes.max(current.limits.storage_bytes);
    limits.active_channels = limits.active_channels.max(current.limits.active_channels);
    // Only compare allowances expressed in the same execution-cost units.
    if snapshot.weights == current.weights {
        limits.monthly_execution_units = limits
            .monthly_execution_units
            .max(current.limits.monthly_execution_units);
    }
    Ok(limits)
}

pub fn project(
    home: Principal,
    s: &mut Subject,
    catalog: &Catalog,
    at: u64,
    next_catalog_at: Option<u64>,
) -> Result<EntitlementView> {
    prune(s, at)?;
    let free = plan(catalog, &PlanId::Free)?;
    let active = s.active(at).cloned();
    let mut p = free;
    let mut status = if s.contracts.is_empty()
        && s.last_service_end_ms.is_none()
        && s.last_sandbox_service_end_ms.is_none()
        && s.last_grant_end_ms.is_none()
    {
        SourceStatus::Free
    } else {
        SourceStatus::Expired
    };
    let mut eligibility = Eligibility::Eligible;
    let mut sources = vec![];
    // Issued Free and cash rights are withdrawn only by the early refund of a
    // first cash purchase, whose leases stay short until its window closes; an
    // unstarted term lies beyond the next boundary. Store providers can refund
    // purchases at any time, so App Store and Google Play use 24-hour fallback
    // leases refreshed alongside provider notifications. A PANDA qualification
    // can be lost at any time, so its lease is bounded by `PANDA_LEASE_MS` (three days).
    let source = active.as_ref().map(|c| &c.source);
    let lease = if refund_window(s, at).is_some() {
        REFUNDABLE_LEASE_MS
    } else if matches!(source, Some(ContractSource::AppStore { .. })) {
        APP_STORE_LEASE_MS
    } else if matches!(source, Some(ContractSource::GooglePlay { .. })) {
        GOOGLE_PLAY_LEASE_MS
    } else if matches!(source, Some(ContractSource::Stripe { .. })) {
        STRIPE_LEASE_MS
    } else if matches!(source, Some(ContractSource::Sns { .. })) {
        PANDA_LEASE_MS
    } else if source.is_some_and(ContractSource::is_grant) {
        PROMO_LEASE_MS
    } else {
        CASH_LEASE_MS
    };
    let mut until = at.saturating_add(lease);
    let mut observed = at;
    let mut terminated = s
        .contracts
        .iter()
        .filter_map(|c| {
            c.terminated_at_ms
                .or(Some(c.expires_at_ms))
                .filter(|t| *t <= at)
        })
        .chain(s.last_service_end_ms)
        .chain(s.last_sandbox_service_end_ms)
        .chain(s.last_grant_end_ms)
        .max();
    if let Some(c) = &active {
        eligibility = c.eligibility.clone();
        observed = c.observed_at_ms;
        if c.eligibility == Eligibility::Unverifiable
            || (c.eligibility == Eligibility::Eligible
                && matches!(
                    c.source,
                    ContractSource::Sns { .. }
                        | ContractSource::AppStore { .. }
                        | ContractSource::GooglePlay { .. }
                        | ContractSource::Stripe { .. }
                )
                && at >= c.qualified_until_ms)
        {
            status = SourceStatus::Unverifiable;
            eligibility = Eligibility::Unverifiable;
        } else if c.eligibility == Eligibility::Ineligible {
            status = SourceStatus::Suspended;
            terminated = Some(c.observed_at_ms);
            until = at;
        } else {
            p = c.plan.clone();
            sources.push(c.contract_id);
            status = SourceStatus::Active;
            until = until.min(end(c)).min(c.qualified_until_ms);
        }
    }
    let mut limits = plan_limits(&p, catalog)?;
    let mut addons = vec![];
    for a in &s.addons {
        if a.starts_at_ms <= at && at < a.expires_at_ms {
            limits.storage_bytes = limits
                .storage_bytes
                .checked_add(a.storage_bytes)
                .ok_or(Error::QuotaExceeded)?;
            sources.push(a.contract_id);
            until = until.min(a.expires_at_ms);
            addons.push(a.clone());
            if let Some((checked, expires)) = s
                .store_qualifications
                .as_ref()
                .and_then(|m| m.get(&a.contract_id))
            {
                observed = observed.min(*checked);
                until = until.min(*expires);
                if *expires <= at {
                    // Preserve last known limits for display, but issue no usable stale lease.
                    status = SourceStatus::Unverifiable;
                    eligibility = Eligibility::Unverifiable;
                    until = at;
                }
            }
        }
    }
    let next = s
        .contracts
        .iter()
        .flat_map(|c| [c.starts_at_ms, end(c)])
        .chain(
            s.addons
                .iter()
                .flat_map(|a| [a.starts_at_ms, a.expires_at_ms]),
        )
        .chain(next_catalog_at)
        .filter(|t| *t > at)
        .min();
    if let Some(t) = next {
        until = until.min(t);
    }
    // An unknown paid qualification never silently becomes a reusable Free lease.
    if status == SourceStatus::Unverifiable {
        until = at;
    }
    if status == SourceStatus::Active {
        terminated = None;
    }
    s.lease_revision = s
        .lease_revision
        .checked_add(1)
        .ok_or(Error::QuotaExceeded)?;
    // The published resource contract includes this ceiling. Update both the
    // durable source and the emitted add-on so the view never lags one lease.
    for a in s.addons.iter_mut().chain(addons.iter_mut()) {
        if a.starts_at_ms <= at && at < a.expires_at_ms {
            a.last_issued_until_ms = a.last_issued_until_ms.max(until);
        }
    }
    let v = EntitlementView {
        schema: 1,
        home_commerce: home,
        beneficiary: s.beneficiary.clone(),
        business_revision: s.business_revision,
        lease_revision: s.lease_revision,
        active_contract_id: active.as_ref().map(|c| c.contract_id),
        plan_snapshot: p,
        addons,
        effective_limits: limits,
        next_limit_change_at_ms: next,
        lease_source_contract_ids: sources,
        source_status: status,
        eligibility_status: eligibility,
        observed_at_ms: observed,
        issued_at_ms: at,
        valid_until_ms: until,
        effective_stop_at_ms: None,
        repair_deadline_ms: None,
        service_terminated_at_ms: terminated,
    };
    s.view = Some(v.clone());
    Ok(v)
}

/// Entitlement of an account with no commerce record, from the catalogs effective
/// in the month of `at` and the home's account creation time. Revision 0 marks
/// it: a stored subject's first projection is revision 1.
pub fn free(
    home: Principal,
    b: Beneficiary,
    created_at_ms: u64,
    catalogs: &[Catalog],
    at: u64,
    next_catalog_at: Option<u64>,
) -> Result<ExecutionEntitlement> {
    let catalog = catalogs.last().ok_or(Error::NotFound)?;
    let mut s = Subject::new(b);
    s.created_at_ms = Some(created_at_ms);
    let mut view = project(home, &mut s, catalog, at, next_catalog_at)?;
    view.lease_revision = 0;
    s.lease_revision = 0;
    Ok(ExecutionEntitlement {
        view,
        month: month(&s, catalogs, month_utc(at)?)?,
    })
}

pub fn month(s: &Subject, catalogs: &[Catalog], month: u32) -> Result<MonthEntitlement> {
    let created = s.created_at_ms.ok_or(Error::NotFound)?;
    let (start, end_at) = month_bounds(month)?;
    let start = start.max(created).min(end_at);
    let current = catalogs.last().ok_or(Error::NotFound)?;
    let free = plan(current, &PlanId::Free)?;
    let mut points = vec![start, end_at];
    for c in &s.contracts {
        let c_end = end(c);
        for p in [c.starts_at_ms, c_end].into_iter().chain(
            c.resource_pauses
                .iter()
                .flat_map(|(a, b)| [*a, b.unwrap_or(c_end)])
                .filter(|p| *p > c.starts_at_ms && *p < c_end),
        ) {
            if p > start && p < end_at {
                points.push(p);
            }
        }
    }
    points.extend(
        catalogs
            .iter()
            .map(|c| c.effective_at_ms)
            .filter(|t| *t > start && *t < end_at),
    );
    points.sort_unstable();
    points.dedup();
    let mut segments: Vec<MonthSegment> = vec![];
    for w in points.windows(2) {
        let c = s.active(w[0]).filter(|c| {
            !c.resource_pauses
                .iter()
                .any(|(a, b)| *a <= w[0] && w[0] < b.unwrap_or(u64::MAX))
        });
        let index = catalogs.partition_point(|c| c.effective_at_ms <= w[0]);
        let catalog = &catalogs[index.saturating_sub(1)];
        let units = if let Some(c) = c {
            plan_limits(&c.plan, catalog)?.monthly_execution_units
        } else {
            plan(catalog, &PlanId::Free)?.limits.monthly_execution_units
        };
        let source = c.map(|c| c.contract_id);
        if let Some(last) = segments
            .last_mut()
            .filter(|s| s.monthly_units == units && s.source_contract_id == source)
        {
            last.end_ms = w[1];
        } else {
            segments.push(MonthSegment {
                start_ms: w[0],
                end_ms: w[1],
                monthly_units: units,
                source_contract_id: source,
            });
        }
    }
    let allowed = monthly_allowance(month, created, &segments)?;
    Ok(MonthEntitlement {
        beneficiary: s.beneficiary.clone(),
        month_utc: month,
        month_revision: s.lease_revision,
        business_revision: s.business_revision,
        weights: free.weights,
        segments,
        allowed_units: allowed,
        calculation_version: 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: Principal = Principal::from_slice(&[1]);

    fn catalog() -> Catalog {
        Catalog {
            schema: 1,
            version: 1,
            effective_at_ms: 0,
            plans: dmsg_test_support::v1_plans(),
            storage_products: vec![],
            terms_digest: Hash::new([9; 32]),
        }
    }

    fn subject(start: u64, end: u64) -> Subject {
        let mut s = Subject::new(beneficiary(HOME, &AccountId([2; 12])));
        s.created_at_ms = Some(0);
        s.contracts.push(MembershipContract {
            term_starts_at_ms: start,
            resource_pauses: vec![],
            contract_id: Hash::new([3; 32]),
            plan: plan(&catalog(), &PlanId::Max).unwrap(),
            source: ContractSource::Sns {
                claim_id: Hash::new([4; 32]),
            },
            starts_at_ms: start,
            expires_at_ms: end,
            terminated_at_ms: None,
            eligibility: Eligibility::Eligible,
            observed_at_ms: start,
            qualified_until_ms: end,
        });
        s
    }

    #[test]
    fn contracts_with_the_same_start_keep_the_later_delivery_in_force() {
        let (start, end) = month_bounds(202609).unwrap();
        let mut s = subject(start, end);
        let mut later = s.contracts[0].clone();
        later.contract_id = Hash::new([5; 32]);
        s.contracts.push(later);
        assert_eq!(s.active(start + 1).unwrap().contract_id, Hash::new([5; 32]));
    }

    #[test]
    fn sandbox_history_does_not_consume_the_first_cash_refund_window() {
        let (start, end) = month_bounds(202609).unwrap();
        let mut s = subject(start - DAY, start - 1);
        s.contracts[0].source = ContractSource::AppStore {
            transaction_id: Hash::new([3; 32]),
            environment: Some(dmsg_types::app_store::StoreEnvironment::Sandbox),
        };
        let mut cash = subject(start, end).contracts.remove(0);
        cash.contract_id = Hash::new([5; 32]);
        cash.source = ContractSource::Cash {
            order_id: Hash::new([6; 32]),
        };
        s.contracts.push(cash);
        assert!(refund_window(&s, start + 1).is_some());
        prune(&mut s, start + 1).unwrap();
        assert_eq!(s.last_service_end_ms, None);
        assert_eq!(s.last_sandbox_service_end_ms, Some(start - 1));
        assert!(refund_window(&s, start + 1).is_some());
    }

    #[test]
    fn unverifiable_time_is_paused_like_known_ineligibility() {
        let (start, end) = month_bounds(202609).unwrap();
        let mid = start + (end - start) / 2;
        let mut s = subject(start, end + DAY);
        set_eligibility(&mut s, 0, Eligibility::Unverifiable, mid).unwrap();
        set_eligibility(&mut s, 0, Eligibility::Ineligible, mid + 1).unwrap();
        assert_eq!(s.contracts[0].resource_pauses, vec![(mid, None)]);
        set_eligibility(&mut s, 0, Eligibility::Eligible, end - 1).unwrap();
        assert_eq!(s.contracts[0].resource_pauses, vec![(mid, Some(end - 1))]);
        let m = month(&s, &[catalog()], 202609).unwrap();
        assert_eq!(m.segments.len(), 3);
        assert_eq!(m.segments[1].source_contract_id, None);
        assert_eq!(m.segments[1].monthly_units, 3);
        assert!(m.allowed_units < 200);
    }

    #[test]
    fn current_limits_benefit_existing_contracts_without_rewriting_their_terms_or_history() {
        let (start, end) = month_bounds(202609).unwrap();
        let mid = start + (end - start) / 2;
        let old = catalog();
        let mut next = old.clone();
        next.version = 3;
        next.effective_at_ms = mid;
        next.plans = default_plans(next.version);
        for tier in [PlanId::Plus, PlanId::Pro, PlanId::Max] {
            for cash in [false, true] {
                let mut s = subject(start, end + DAY);
                s.contracts[0].plan = plan(&old, &tier).unwrap();
                if cash {
                    s.contracts[0].source = ContractSource::Cash {
                        order_id: Hash::new([5; 32]),
                    };
                }
                let contract = s.contracts[0].clone();
                let view = project(HOME, &mut s, &next, mid, None).unwrap();
                let increased = plan(&next, &tier).unwrap().limits;
                assert_eq!(view.effective_limits, increased);
                assert_eq!(view.plan_snapshot, contract.plan);
                assert_eq!(s.contracts[0], contract);
                let m = month(&s, &[old.clone(), next.clone()], 202609).unwrap();
                assert_eq!(m.segments.len(), 2);
                assert_eq!(
                    m.segments[0].monthly_units,
                    contract.plan.limits.monthly_execution_units
                );
                assert_eq!(
                    m.segments[1].monthly_units,
                    increased.monthly_execution_units
                );
                assert_eq!(
                    m.allowed_units,
                    (contract.plan.limits.monthly_execution_units
                        + increased.monthly_execution_units)
                        / 2
                );
            }
        }
        let free = free(
            HOME,
            beneficiary(HOME, &AccountId([7; 12])),
            start,
            &[old.clone(), next.clone()],
            mid,
            None,
        )
        .unwrap();
        assert_eq!(free.view.effective_limits.active_channels, 10);
        assert_eq!(free.month.allowed_units, 6); // half a month at 3 units, half at 10
        // A later lower offer cannot take away the limits frozen in a contract.
        assert_eq!(
            plan_limits(&plan(&next, &PlanId::Max).unwrap(), &old).unwrap(),
            plan(&next, &PlanId::Max).unwrap().limits
        );
    }

    #[test]
    fn known_ineligibility_suspends_the_view_immediately() {
        let mut s = subject(1_000, 1_000 + 365 * DAY);
        let at = 2_000;
        set_eligibility(&mut s, 0, Eligibility::Ineligible, at).unwrap();
        s.contracts[0].observed_at_ms = at;
        let v = project(HOME, &mut s, &catalog(), at, None).unwrap();
        assert_eq!(v.source_status, SourceStatus::Suspended);
        assert_eq!(v.valid_until_ms, at);
        assert_eq!(v.service_terminated_at_ms, Some(at));
    }

    #[test]
    fn cash_leases_last_thirty_days_panda_three_days_and_refundable_an_hour() {
        let (start, end) = month_bounds(202609).unwrap();
        let at = start + DAY;
        let mut s = subject(start, end + 365 * DAY);
        let v = project(HOME, &mut s, &catalog(), at, None).unwrap();
        assert_eq!(v.valid_until_ms, at + PANDA_LEASE_MS);
        assert_eq!(refund_window(&s, at), None);
        s.contracts[0].source = ContractSource::Cash {
            order_id: Hash::new([5; 32]),
        };
        // A first cash purchase stays refundable for a week, on short leases.
        let window = refund_window(&s, at).unwrap();
        assert_eq!(window.until_ms, start + CASH_REFUND_WINDOW_MS);
        assert_eq!(window.order_id, Hash::new([5; 32]));
        let v = project(HOME, &mut s, &catalog(), at, None).unwrap();
        assert_eq!(v.valid_until_ms, at + 60 * MINUTE);
        let later = start + CASH_REFUND_WINDOW_MS;
        assert_eq!(refund_window(&s, later), None);
        let v = project(HOME, &mut s, &catalog(), later, None).unwrap();
        assert_eq!(v.valid_until_ms, later + CASH_LEASE_MS);
        // A known boundary, such as the next catalog, ends the lease earlier.
        let v = project(HOME, &mut s, &catalog(), later, Some(later + DAY)).unwrap();
        assert_eq!(v.valid_until_ms, later + DAY);
        // A second contract, such as an upgrade, is not a first purchase.
        let mut upgraded = s.clone();
        upgraded.contracts[0].terminated_at_ms = Some(at);
        upgraded.contracts.push(s.contracts[0].clone());
        assert_eq!(refund_window(&upgraded, at), None);
        let mut renewed = s.clone();
        renewed.last_service_end_ms = Some(start);
        assert_eq!(refund_window(&renewed, at), None);
    }

    #[test]
    fn an_account_without_a_record_is_free_at_revision_zero() {
        let (start, _) = month_bounds(202609).unwrap();
        let at = start + DAY;
        let b = beneficiary(HOME, &AccountId([2; 12]));
        let e = free(HOME, b.clone(), start, &[catalog()], at, None).unwrap();
        assert_eq!(e.view.lease_revision, 0);
        assert_eq!(e.month.month_revision, 0);
        assert_eq!(e.view.source_status, SourceStatus::Free);
        assert_eq!(e.view.valid_until_ms, at + CASH_LEASE_MS);
        assert_eq!(e.month.allowed_units, 3);
        // A stored subject's first projection is revision 1.
        let mut s = Subject::new(b);
        assert_eq!(
            project(HOME, &mut s, &catalog(), at, None)
                .unwrap()
                .lease_revision,
            1
        );
    }

    #[test]
    fn expired_storage_does_not_hold_add_on_capacity() {
        let mut s = subject(0, 365 * DAY);
        let addon = |i: u8, expires_at_ms| StorageAddon {
            contract_id: Hash::new([i; 32]),
            order_id: Hash::new([i; 32]),
            storage_bytes: 1,
            starts_at_ms: 0,
            expires_at_ms,
            last_issued_until_ms: 0,
        };
        for i in 0..MAX_ADDONS as u8 {
            add_storage(&mut s, addon(i, 10), 0).unwrap();
        }
        assert_eq!(
            add_storage(&mut s, addon(100, 20), 5),
            Err(Error::QuotaExceeded)
        );
        add_storage(&mut s, addon(100, 20), 10).unwrap();
        assert_eq!(s.addons.len(), 1);
    }

    #[test]
    fn pruning_keeps_the_current_month_and_last_service_end() {
        let (start, end) = month_bounds(202609).unwrap();
        let mut s = subject(start - 10 * DAY, start - DAY);
        let mut current = s.contracts[0].clone();
        current.starts_at_ms = start;
        current.expires_at_ms = end;
        current.qualified_until_ms = end;
        current.resource_pauses = vec![
            (start - 3 * DAY, Some(start - 2 * DAY)),
            (start + DAY, Some(start + 2 * DAY)),
        ];
        s.contracts.push(current);
        let before = month(&s, &[catalog()], 202609).unwrap();
        prune(&mut s, start + 3 * DAY).unwrap();
        assert_eq!(s.contracts.len(), 1);
        assert_eq!(s.contracts[0].resource_pauses.len(), 1);
        assert_eq!(s.last_service_end_ms, Some(start - DAY));
        assert_eq!(month(&s, &[catalog()], 202609).unwrap(), before);
        let v = project(HOME, &mut s, &catalog(), end + DAY, None).unwrap();
        assert!(s.contracts.is_empty());
        assert_eq!(v.source_status, SourceStatus::Expired);
        assert_eq!(v.service_terminated_at_ms, Some(end));
    }

    #[test]
    fn frequent_pauses_preserve_the_exact_monthly_allowance() {
        let (start, end) = month_bounds(202609).unwrap();
        let mut s = subject(start, end + DAY);
        // Inverted provider clock on resume clamps pause end to start.
        set_eligibility(&mut s, 0, Eligibility::Ineligible, start + 1_000).unwrap();
        set_eligibility(&mut s, 0, Eligibility::Eligible, start + 500).unwrap();
        assert_eq!(
            s.contracts[0].resource_pauses,
            vec![(start + 1_000, Some(start + 1_000))]
        );
        // These alternating intervals have different rates and must retain their provenance.
        s.contracts[0].resource_pauses.clear();
        for i in 0..50u64 {
            let p_start = start + (i * 2 + 1) * MINUTE;
            let p_end = p_start + MINUTE;
            set_eligibility(&mut s, 0, Eligibility::Unverifiable, p_start).unwrap();
            set_eligibility(&mut s, 0, Eligibility::Eligible, p_end).unwrap();
        }
        let m = month(&s, &[catalog()], 202609).unwrap();
        assert_eq!(m.segments.len(), 101);
        let paid = m.segments[0].monthly_units;
        let free = m.segments[1].monthly_units;
        let paused = 50 * MINUTE;
        assert_eq!(
            m.allowed_units,
            (paid * (end - start - paused) + free * paused) / (end - start)
        );
        for segment in &m.segments {
            assert_eq!(
                segment.source_contract_id.is_some(),
                segment.monthly_units == paid
            );
        }
    }

    #[test]
    fn sandbox_cap_retains_current_month_history_without_blocking_formal_contracts() {
        let mut s = Subject::new(beneficiary(HOME, &AccountId([2; 12])));
        let cat = catalog();
        let make_sandbox = |i: u64| {
            let mut c = subject(1_000 + i * 10, 1_005 + i * 10).contracts.remove(0);
            c.contract_id = Hash::new([i as u8; 32]);
            c.source = ContractSource::AppStore {
                transaction_id: c.contract_id,
                environment: Some(dmsg_types::app_store::StoreEnvironment::Sandbox),
            };
            c
        };
        for i in 0..MAX_SANDBOX_CONTRACTS as u64 {
            push_contract(&mut s, make_sandbox(i), 10_000).unwrap();
        }
        assert_eq!(s.contracts.len(), MAX_SANDBOX_CONTRACTS);
        assert_eq!(
            push_contract(&mut s, make_sandbox(200), 10_000),
            Err(Error::QuotaExceeded)
        );
        assert_eq!(s.contracts[0].starts_at_ms, 1_000);
        // Formal contracts still fit in the reserved slots without evicting current-month sandbox history.
        let mut formal = subject(9_000, 20_000).contracts.remove(0);
        formal.contract_id = Hash::new([255; 32]);
        formal.plan = plan(&cat, &PlanId::Plus).unwrap();
        push_contract(&mut s, formal.clone(), 10_000).unwrap();
        assert_eq!(s.contracts.len(), MAX_SANDBOX_CONTRACTS + 1);
        let next_month = month_bounds(197002).unwrap().0;
        formal.contract_id = Hash::new([254; 32]);
        formal.starts_at_ms = next_month;
        formal.expires_at_ms = next_month + DAY;
        push_contract(&mut s, formal, next_month).unwrap();
        assert_eq!(s.contracts.len(), 50);
        prune(&mut s, next_month).unwrap();
        assert_eq!(s.contracts.len(), 1);
    }

    #[test]
    fn subject_pause_cap_preserves_first_pause_slot_per_contract() {
        let (start, end) = month_bounds(202609).unwrap();
        let mut s = subject(start, end + DAY);
        for i in 1..4u8 {
            let mut next = subject(start, end + DAY).contracts.remove(0);
            next.contract_id = Hash::new([10 + i; 32]);
            s.contracts.push(next);
        }
        // Fill 256 extra pauses across contracts 0 (127), 1 (127), and 2 (2).
        for (idx, count) in [(0usize, 128u64), (1, 128), (2, 3)] {
            for i in 0..count {
                let p_start = start + (i * 2 + 1) * MINUTE;
                set_eligibility(&mut s, idx, Eligibility::Unverifiable, p_start).unwrap();
                set_eligibility(&mut s, idx, Eligibility::Eligible, p_start + MINUTE).unwrap();
            }
        }
        assert_eq!(extra_pauses(&s), MAX_SUBJECT_EXTRA_PAUSES);
        assert_eq!(
            set_eligibility(&mut s, 2, Eligibility::Unverifiable, start + 500 * MINUTE),
            Err(Error::QuotaExceeded)
        );
        // Contract 3 has no pauses yet, so its first revocation pause still succeeds.
        set_eligibility(&mut s, 3, Eligibility::Ineligible, start + 500 * MINUTE).unwrap();
        assert_eq!(s.contracts[3].resource_pauses.len(), 1);
        let m = month(&s, &[catalog()], 202609).unwrap();
        assert!(m.segments.len() <= MAX_MONTH_SEGMENTS);
    }
}
