//! Immutable announced conversion rates with permanent policy archival and heap caching.
use crate::{stable_codec::ArchivedPolicy, store};
use dmsg_protocol::integration::*;
use dmsg_runtime::{
    admin::{self, Validation, validation},
    storage::CompactStored,
};
use dmsg_types::{
    DAY, Environment, Error, MINUTE, Result as DmsgResult, ensure, ensure_valid, integration::*,
    nanos_to_millis,
};
use std::{cell::RefCell, collections::BTreeMap};

const MAX_ACTIVE_POLICIES: usize = 128;
const MAX_ARCHIVE_CACHE: usize = 256;
const VOTING_NOTICE_WARN_MS: u64 = 5 * DAY;

thread_local! {
    /// Heap cache of active (non-pruned) rate policies, sorted by `(effective_at_ms, policy_version)`.
    static ACTIVE_CACHE: RefCell<Option<Vec<PandaRatePolicy>>> = const { RefCell::new(None) };
    /// Bounded heap cache of archived policies for zero-stable-read claim view reconstruction.
    static ARCHIVE_CACHE: RefCell<BTreeMap<u64, PandaRatePolicy>> = const { RefCell::new(BTreeMap::new()) };
}

pub(crate) fn clear_cache() {
    ACTIVE_CACHE.with_borrow_mut(|c| *c = None);
    ARCHIVE_CACHE.with_borrow_mut(BTreeMap::clear);
}

fn ensure_active_cache() {
    ACTIVE_CACHE.with_borrow_mut(|slot| {
        if slot.is_some() {
            return;
        }
        let mut active: Vec<_> = match store::with_config(|cfg| cfg.active_policy_versions.clone())
        {
            Some(versions) => versions
                .into_iter()
                .map(|version| lookup_archived(version).expect("scheduled rate policy"))
                .collect(),
            // Earlier schema 5 installs bootstrap on the first rate read, keeping
            // the upgrade itself bounded. The next schedule persists the index.
            None => store::POLICY_ARCHIVE.with_borrow(|t| {
                t.iter()
                    .map(|e| e.value().into_inner())
                    .filter(|a| a.active)
                    .map(|a| a.policy)
                    .collect()
            }),
        };
        active.sort_by_key(|p| (p.effective_at_ms, p.policy_version));
        *slot = Some(active);
    });
}

fn with_active<R>(f: impl FnOnce(&[PandaRatePolicy]) -> R) -> R {
    ensure_active_cache();
    ACTIVE_CACHE.with_borrow(|slot| f(slot.as_deref().unwrap_or(&[])))
}

/// Look up any policy (active or archived/superseded) by version, using the heap cache first.
pub(crate) fn lookup_archived(version: u64) -> Option<PandaRatePolicy> {
    if let Some(hit) = ARCHIVE_CACHE.with_borrow(|c| c.get(&version).cloned()) {
        return Some(hit);
    }
    let found = store::POLICY_ARCHIVE
        .with_borrow(|t| t.get(&version))
        .map(|entry| entry.into_inner().policy)?;
    ARCHIVE_CACHE.with_borrow_mut(|c| {
        if c.len() >= MAX_ARCHIVE_CACHE
            && let Some(&oldest) = c.keys().next()
        {
            c.remove(&oldest);
        }
        c.insert(version, found.clone());
    });
    Some(found)
}

/// Ensure `policy` exists in `POLICY_ARCHIVE`. Returns `true` when the archived entry
/// matches `policy` verbatim (so `ClaimCold` stores only the `u64` version).
pub(crate) fn ensure_archived(policy: &PandaRatePolicy) -> bool {
    if let Some(existing) = lookup_archived(policy.policy_version) {
        return existing == *policy;
    }
    let entry = ArchivedPolicy::new(policy.clone(), false);
    store::POLICY_ARCHIVE
        .with_borrow_mut(|t| t.insert(policy.policy_version, CompactStored::new(&entry)));
    ARCHIVE_CACHE.with_borrow_mut(|c| {
        if c.len() < MAX_ARCHIVE_CACHE {
            c.insert(policy.policy_version, policy.clone());
        }
    });
    true
}

pub(crate) fn archive_count() -> u64 {
    store::POLICY_ARCHIVE.with_borrow(|t| t.len())
}

/// Announce an immutable PANDA conversion rate for its products.
#[ic_cdk::update(guard = "crate::api::guard_rate")]
fn schedule_panda_rate(policy: PandaRatePolicy) -> DmsgResult<PandaRatePolicy> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    let environment = store::with_config(|c| c.init.environment.clone());
    let at = nanos_to_millis(ic_cdk::api::time());
    schedule(policy, environment, at)
}

#[ic_cdk::query(guard = "crate::api::guard_rate")]
fn validate_schedule_panda_rate(policy: PandaRatePolicy) -> Validation {
    let environment = store::with_config(|c| c.init.environment.clone());
    let at = nanos_to_millis(ic_cdk::api::time());
    validation(check(policy, environment, at).map(|scheduled| {
        let (p, fresh) = match scheduled {
            Scheduled::Existing(p) => (p, false),
            Scheduled::New(p, _) => (p, true),
        };
        let warning = if fresh && p.policy_version > 1 {
            let margin = p
                .effective_at_ms
                .saturating_sub(at)
                .saturating_sub(POLICY_NOTICE_MS);
            if margin < VOTING_NOTICE_WARN_MS {
                format!(
                    " Warning: only {} h margin above the 15-day notice (account for SNS voting time).",
                    margin / (60 * MINUTE)
                )
            } else {
                format!(
                    " ({} d total lead time from validation).",
                    p.effective_at_ms.saturating_sub(at) / DAY
                )
            }
        } else {
            String::new()
        };
        format!(
            "Schedule PANDA rate policy {} for products [{}]: {}/{} effective at {} ms.{}{}",
            p.policy_version,
            p.product_ids.join(", "),
            p.r_num,
            p.r_den,
            p.effective_at_ms,
            warning,
            admin::unchanged(fresh, "Already announced"),
        )
    }))
}

enum Scheduled {
    /// The same active policy version is already announced.
    Existing(PandaRatePolicy),
    /// A new policy, and the active versions it lets the schedule mark superseded.
    New(PandaRatePolicy, Vec<u64>),
}

fn check(policy: PandaRatePolicy, environment: Environment, at: u64) -> DmsgResult<Scheduled> {
    let mut policy = policy;
    if let Some(old) = with_active(|all| {
        all.iter()
            .find(|p| p.policy_version == policy.policy_version)
            .cloned()
    }) {
        if environment != Environment::Local {
            policy.published_at_ms = old.published_at_ms;
        }
        ensure(
            old == policy && policy.environment == environment,
            Error::IdempotencyConflict,
        )?;
        return Ok(Scheduled::Existing(old));
    }
    let last_version = store::hot_state().last_policy_version;
    ensure_valid(policy.policy_version < u64::MAX, "policy version bound")?;
    ensure(policy.policy_version > last_version, Error::VersionConflict)?;
    // Local fixtures may seed a previously announced policy; production publication is consensus time.
    if environment != Environment::Local {
        policy.published_at_ms = at;
    }
    // The first policy may take effect at publication; later ones need fifteen days' notice.
    validate_rate_policy(&policy)?;
    ensure(
        policy.environment == environment && policy.published_at_ms <= at,
        Error::Forbidden,
    )?;
    with_active(|current| {
        let (pruned, live): (Vec<_>, Vec<_>) =
            current.iter().partition(|p| superseded(p, current, at));
        ensure(live.len() < MAX_ACTIVE_POLICIES, Error::QuotaExceeded)?;
        ensure(
            live.iter().all(|p| {
                p.effective_at_ms != policy.effective_at_ms
                    || !p
                        .product_ids
                        .iter()
                        .any(|id| policy.product_ids.contains(id))
            }),
            Error::VersionConflict,
        )?;
        let pruned = pruned.iter().map(|p| p.policy_version).collect();
        Ok(Scheduled::New(policy, pruned))
    })
}

fn schedule(
    policy: PandaRatePolicy,
    environment: Environment,
    at: u64,
) -> DmsgResult<PandaRatePolicy> {
    let (policy, pruned) = match check(policy, environment, at)? {
        Scheduled::Existing(old) => return Ok(old),
        Scheduled::New(policy, pruned) => (policy, pruned),
    };
    store::POLICY_ARCHIVE.with_borrow_mut(|t| {
        // Keep pruned policies archived (`active = false`) so existing claims stay decodable.
        for version in &pruned {
            if let Some(existing) = t.get(version) {
                let mut archived = existing.into_inner();
                archived.active = false;
                t.insert(*version, CompactStored::new(&archived));
            }
        }
        let fresh = ArchivedPolicy::new(policy.clone(), true);
        t.insert(policy.policy_version, CompactStored::new(&fresh));
    });
    store::mutate_hot_state(|h| h.last_policy_version = policy.policy_version);
    let versions = ACTIVE_CACHE.with_borrow_mut(|slot| {
        let list = slot.as_mut().expect("rate schedule checked");
        list.retain(|p| !pruned.contains(&p.policy_version));
        list.push(policy.clone());
        list.sort_by_key(|p| (p.effective_at_ms, p.policy_version));
        list.iter().map(|p| p.policy_version).collect()
    });
    let mut cfg = store::config();
    cfg.active_policy_versions = Some(versions);
    store::save_config(&cfg);
    ARCHIVE_CACHE.with_borrow_mut(|c| {
        if c.len() >= MAX_ARCHIVE_CACHE
            && let Some(&oldest) = c.keys().next()
        {
            c.remove(&oldest);
        }
        c.insert(policy.policy_version, policy.clone());
    });
    Ok(policy)
}

/// A policy is never selected again once each of its products has a later effective one.
fn superseded(p: &PandaRatePolicy, all: &[PandaRatePolicy], at: u64) -> bool {
    p.product_ids.iter().all(|product| {
        all.iter().any(|q| {
            q.effective_at_ms > p.effective_at_ms
                && q.effective_at_ms <= at
                && q.product_ids.contains(product)
        })
    })
}

/// Every non-superseded announced policy, current and scheduled, oldest effective first.
pub fn announced(at: u64) -> Vec<PandaRatePolicy> {
    with_active(|all| {
        all.iter()
            .filter(|p| !superseded(p, all, at))
            .cloned()
            .collect()
    })
}

pub fn current(product: &str, at: u64) -> DmsgResult<PandaRatePolicy> {
    with_active(|all| {
        all.iter()
            .filter(|p| p.effective_at_ms <= at && p.product_ids.iter().any(|id| id == product))
            .max_by_key(|p| p.effective_at_ms)
            .cloned()
    })
    .ok_or(Error::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_test_store() {
        store::init_fresh(dmsg_types::membership::MembershipInit {
            environment: Environment::Local,
            governance: crate::fixture::base::principal(90),
            sns_root: crate::fixture::base::principal(90),
            panda_ledger: crate::fixture::base::principal(90),
        });
    }

    #[test]
    fn nonlocal_retries_keep_the_original_publication_even_after_notice_elapsed() {
        init_test_store();
        let at = crate::fixture::base::NOW;
        let mut p = crate::fixture::base::rate();
        p.environment = Environment::Staging;
        p.published_at_ms = at - MINUTE;
        p.effective_at_ms = at + POLICY_NOTICE_MS;
        let stored = schedule(p.clone(), Environment::Staging, at).unwrap();
        assert_eq!(stored.published_at_ms, at);
        assert_eq!(
            schedule(p.clone(), Environment::Staging, at + DAY).unwrap(),
            stored
        );
        assert_eq!(
            schedule(stored.clone(), Environment::Staging, at + POLICY_NOTICE_MS).unwrap(),
            stored
        );
        p.r_num += 1;
        assert_eq!(
            schedule(p, Environment::Staging, at + DAY),
            Err(Error::IdempotencyConflict)
        );
    }

    #[test]
    fn first_policy_may_take_effect_at_publication_and_rejects_overflow_or_max_version() {
        init_test_store();
        let at = crate::fixture::base::NOW;
        let mut overflow = crate::fixture::base::rate();
        overflow.r_num = u128::MAX / 100 + 1;
        assert_eq!(
            schedule(overflow, Environment::Local, at),
            Err(Error::InvalidInput("PANDA rate".into()))
        );

        let mut max_ver = crate::fixture::base::rate();
        max_ver.policy_version = u64::MAX;
        assert_eq!(
            schedule(max_ver, Environment::Local, at),
            Err(Error::InvalidInput("policy version bound".into()))
        );

        let mut p = crate::fixture::base::rate();
        p.environment = Environment::Staging;
        p.published_at_ms = 0;
        p.effective_at_ms = at;
        let stored = schedule(p.clone(), Environment::Staging, at).unwrap();
        assert_eq!(stored.published_at_ms, at);
        assert_eq!(stored.effective_at_ms, at);
        let mut next = p;
        next.policy_version = 2;
        next.effective_at_ms = at + MINUTE;
        assert_eq!(
            schedule(next, Environment::Staging, at),
            Err(Error::InvalidInput("policy notice".into()))
        );
    }

    #[test]
    fn pruned_policy_versions_stay_archived_and_cannot_be_reassigned() {
        init_test_store();
        let at = crate::fixture::base::NOW;
        let p = crate::fixture::base::rate();
        schedule(p.clone(), Environment::Local, at).unwrap();
        let mut next = p.clone();
        next.policy_version = 2;
        next.effective_at_ms = at + MINUTE;
        schedule(next.clone(), Environment::Local, at).unwrap();
        next.policy_version = 3;
        next.effective_at_ms = at + DAY;
        schedule(next, Environment::Local, at + MINUTE).unwrap();
        // Pruned policy 1 is excluded from `announced` yet stays readable in `POLICY_ARCHIVE`.
        assert!(announced(at + MINUTE).iter().all(|x| x.policy_version != 1));
        assert_eq!(lookup_archived(1), Some(p.clone()));
        assert_eq!(store::config().active_policy_versions, Some(vec![2, 3]));
        let expected = announced(at + MINUTE);
        clear_cache();
        assert_eq!(announced(at + MINUTE), expected);
        let mut cfg = store::config();
        cfg.active_policy_versions = None;
        store::save_config(&cfg);
        clear_cache();
        assert_eq!(announced(at + MINUTE), expected);
        let mut reused = p;
        reused.r_num += 1;
        reused.effective_at_ms = at + 2 * DAY;
        assert_eq!(
            schedule(reused, Environment::Local, at + MINUTE),
            Err(Error::VersionConflict)
        );
        assert_eq!(store::hot_state().last_policy_version, 3);
    }

    #[test]
    fn only_policies_replaced_for_every_product_are_superseded() {
        let policy = |version, effective_at_ms, products: &[&str]| PandaRatePolicy {
            version: COMMERCE_VERSION,
            policy_version: version,
            environment: Environment::Local,
            product_ids: products.iter().map(|p| p.to_string()).collect(),
            r_num: 1,
            r_den: 1,
            published_at_ms: 0,
            effective_at_ms,
        };
        let old = policy(1, 10, &["a", "b"]);
        let a = policy(2, 20, &["a"]);
        let b = policy(3, 30, &["b"]);
        let all = [old.clone(), a.clone(), b.clone()];
        assert!(!superseded(&old, &all, 29));
        assert!(superseded(&old, &all, 30));
        assert!(!superseded(&a, &all, u64::MAX));
        assert!(!superseded(&b, &all, u64::MAX));
    }
}
