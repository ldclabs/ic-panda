//! One immutable PANDA application and its irreversible post-Apply commitment.
use dmsg_protocol::{integration::*, *};
use dmsg_types::{
    integration::*, integration_billing::ProductAuthorizationRequest, integration_membership::*,
    membership::Eligibility, *,
};

/// Base cooldown before reusing an earlier qualification observation.
pub const OBSERVATION_REUSE_MS: u64 = MINUTE;
/// Maximum exponential backoff between repeated `Unverifiable` neuron reads.
pub const MAX_UNVERIFIABLE_BACKOFF_MS: u64 = 15 * MINUTE;

/// Exponential backoff interval for consecutive `Unverifiable` observations (`1m -> 2m -> 4m -> 8m -> 15m`).
pub fn unverifiable_backoff_ms(streak: u16) -> u64 {
    if streak == 0 {
        return OBSERVATION_REUSE_MS;
    }
    let shift = u32::from(streak.saturating_sub(1).min(4));
    OBSERVATION_REUSE_MS
        .saturating_mul(1u64 << shift)
        .min(MAX_UNVERIFIABLE_BACKOFF_MS)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub view: PandaClaimView,
    /// Retained only while reservation/release may still need to be dispatched.
    pub authorization: Option<ProductAuthorizationRequest>,
    /// Retained only while `status == Applying` and no terminal receipt is stored.
    pub decision: Option<ProductDecision>,
    /// True once a `ProductDecision` was prepared (governs permanent vs expirable tombstone).
    pub had_decision: bool,
    pub product_reserved: bool,
    pub reservation_released: bool,
    pub generation: u64,
    pub retain_until_ms: Option<u64>,
    /// Highest `Eligible` lease deadline ever issued for this claim (clamped to `E`).
    pub max_issued_lease_ms: u64,
    /// Consecutive `Unverifiable` observations since the last `Eligible` observation.
    pub unverifiable_streak: u16,
    /// Last observation/lease triple committed into the certified Merkle leaf.
    pub cert_observed_at_ms: u64,
    pub cert_valid_until_ms: u64,
    pub cert_lease_revision: u64,
}

impl Claim {
    pub fn new(id: Hash, request: PandaClaimRequest) -> Self {
        Self {
            view: PandaClaimView {
                version: COMMERCE_VERSION,
                claim_id: id,
                terms: request.terms,
                status: PandaClaimStatus::Checking,
                eligibility: Eligibility::Unverifiable,
                observed_at_ms: 0,
                valid_until_ms: 0,
                lease_revision: 1,
                cooling_until_ms: None,
                committed_until_ms: 0,
                repair_elapsed_ms: 0,
                receipt: None,
            },
            authorization: Some(request.authorization),
            decision: None,
            had_decision: false,
            product_reserved: false,
            reservation_released: false,
            generation: 0,
            retain_until_ms: None,
            max_issued_lease_ms: 0,
            unverifiable_streak: 0,
            cert_observed_at_ms: 0,
            cert_valid_until_ms: 0,
            cert_lease_revision: 1,
        }
    }

    pub fn holds(&self) -> bool {
        status_holds(&self.view.status)
    }

    pub fn release_at(&self) -> Option<u64> {
        release_deadline(
            &self.view.status,
            self.view.terms.quote.application_deadline_ms,
            self.view.committed_until_ms,
            self.max_issued_lease_ms,
            self.view.observed_at_ms,
        )
    }

    pub fn lease_view(&self) -> PandaClaimLease {
        PandaClaimLease {
            version: self.view.version,
            claim_id: self.view.claim_id,
            home_membership: self.view.terms.home_membership,
            beneficiary: self.view.terms.offer.beneficiary.clone(),
            status: self.view.status.clone(),
            eligibility: self.view.eligibility.clone(),
            observed_at_ms: self.view.observed_at_ms,
            valid_until_ms: self.view.valid_until_ms,
            lease_revision: self.view.lease_revision,
            committed_until_ms: self.view.committed_until_ms,
        }
    }

    /// Reconstruct the exact `PandaClaimView` snapshot currently certified in the Merkle tree.
    pub fn certified_view(&self) -> PandaClaimView {
        let mut view = self.view.clone();
        view.observed_at_ms = self.cert_observed_at_ms;
        view.valid_until_ms = self.cert_valid_until_ms;
        view.lease_revision = self.cert_lease_revision;
        view
    }

    pub fn sync_cert_snapshot(&mut self) {
        self.cert_observed_at_ms = self.view.observed_at_ms;
        self.cert_valid_until_ms = self.view.valid_until_ms;
        self.cert_lease_revision = self.view.lease_revision;
    }

    /// True when the only differences between `old` and `self` are routine
    /// `Active`/`Eligible` lease-renewal timestamps and revision.
    pub fn is_pure_lease_renewal(&self, old: &Self) -> bool {
        old.view.status == PandaClaimStatus::Active
            && self.view.status == PandaClaimStatus::Active
            && old.view.eligibility == Eligibility::Eligible
            && self.view.eligibility == Eligibility::Eligible
            && old.view.committed_until_ms == self.view.committed_until_ms
            && old.view.receipt == self.view.receipt
    }

    #[cfg(test)]
    pub fn observe(&mut self, eligibility: Eligibility, observed: u64, at: u64) -> Result<()> {
        ensure(
            observed <= at && observed >= self.view.observed_at_ms,
            Error::PolicyStale,
        )?;
        if !self.holds()
            || matches!(
                self.view.status,
                PandaClaimStatus::Applying | PandaClaimStatus::Terminated
            )
        {
            return Ok(());
        }
        let end = self.view.terms.offer.expires_at_ms;
        let lease = if eligibility == Eligibility::Eligible {
            observed.saturating_add(PANDA_LEASE_MS).min(end)
        } else {
            at
        };
        if eligibility == Eligibility::Eligible {
            ensure(at < lease, Error::MembershipStale)?;
            self.max_issued_lease_ms = self.max_issued_lease_ms.max(lease);
            self.unverifiable_streak = 0;
        } else if eligibility == Eligibility::Unverifiable {
            self.unverifiable_streak = self.unverifiable_streak.saturating_add(1);
        } else {
            self.unverifiable_streak = 0;
        }
        let pending = self.view.status == PandaClaimStatus::Checking;
        self.view.eligibility = eligibility.clone();
        self.view.observed_at_ms = observed;
        self.view.valid_until_ms = lease;
        if pending {
            match eligibility {
                Eligibility::Eligible => self.view.status = PandaClaimStatus::Checking,
                Eligibility::Ineligible => self.view.status = PandaClaimStatus::Rejected,
                Eligibility::Unverifiable => self.view.status = PandaClaimStatus::Checking,
            }
        } else {
            match eligibility {
                Eligibility::Eligible => self.view.status = PandaClaimStatus::Active,
                Eligibility::Ineligible => {
                    self.view.status = PandaClaimStatus::Terminated;
                    self.view.valid_until_ms = at;
                }
                Eligibility::Unverifiable => self.view.status = PandaClaimStatus::Active,
            }
        }
        Ok(())
    }

    pub fn preparing_apply(&mut self, at: u64) -> Result<()> {
        ensure(
            self.view.status == PandaClaimStatus::Checking
                && self.view.eligibility == Eligibility::Eligible
                && at < self.view.valid_until_ms
                && at < self.view.terms.quote.application_deadline_ms
                && self.product_reserved,
            Error::MembershipIneligible,
        )?;
        self.generation = self.generation.checked_add(1).ok_or(Error::QuotaExceeded)?;
        let terms = &self.view.terms;
        let decision = ProductDecision {
            version: COMMERCE_VERSION,
            offer: terms.offer.clone(),
            decision_id: decision_id_for(self.view.claim_id),
            source: SettlementSource::Panda {
                claim_id: self.view.claim_id,
                quote_hash: panda_quote_hash(&terms.quote),
                committed_until_ms: terms.quote.committed_until_ms,
                lease_until_ms: self.view.valid_until_ms,
            },
            decided_at_ms: at,
            apply_by_ms: terms
                .quote
                .application_deadline_ms
                .min(at.saturating_add(5 * MINUTE)),
        };
        self.decision = Some(decision);
        self.had_decision = true;
        // Authorization is never dispatched again once Apply is prepared.
        self.authorization = None;
        self.view.status = PandaClaimStatus::Applying;
        Ok(())
    }

    pub fn accept(&mut self, receipt: ProductReceipt) -> Result<()> {
        if let Some(old) = &self.view.receipt {
            return ensure(*old == receipt, Error::IdempotencyConflict);
        }
        ensure(
            self.view.status == PandaClaimStatus::Applying,
            Error::VersionConflict,
        )?;
        let decision = self.decision.as_ref().ok_or(Error::IntegrityFailed)?;
        match_product_receipt(&receipt, decision)?;
        if matches!(receipt.outcome, ProductOutcome::Applied { .. }) {
            self.view.status = PandaClaimStatus::Active;
            self.view.committed_until_ms = self.view.terms.offer.expires_at_ms;
            self.max_issued_lease_ms = self
                .max_issued_lease_ms
                .max(self.view.valid_until_ms.min(self.view.committed_until_ms));
        } else {
            self.reject();
        }
        // Decision bytes are no longer needed once the terminal receipt is persisted.
        self.decision = None;
        self.view.receipt = Some(receipt);
        Ok(())
    }

    /// Governance retirement of an unresolved `Applying` claim whose full contract
    /// interval `[starts_at_ms, E)` has already elapsed (`at >= E`).
    pub fn retire_applying(&mut self, at: u64) -> Result<()> {
        ensure(
            self.view.status == PandaClaimStatus::Applying,
            Error::VersionConflict,
        )?;
        ensure(at >= self.view.terms.offer.expires_at_ms, Error::Forbidden)?;
        self.generation = self.generation.checked_add(1).ok_or(Error::QuotaExceeded)?;
        self.decision = None;
        self.authorization = None;
        self.view.status = PandaClaimStatus::Released;
        self.view.valid_until_ms = 0;
        Ok(())
    }

    /// A definite product refusal proves that no rights were delivered.
    pub fn reject(&mut self) {
        self.view.status = PandaClaimStatus::Rejected;
        self.view.valid_until_ms = 0;
    }

    pub fn mark_reservation_released(&mut self) {
        self.reservation_released = true;
        if !self.holds() {
            self.authorization = None;
        }
    }

    pub fn cancel(&mut self) -> Result<()> {
        if self.view.status == PandaClaimStatus::Cancelled {
            return Ok(());
        }
        // A decision exists from Applying onwards, so pending status alone proves none was prepared.
        ensure(
            self.view.status == PandaClaimStatus::Checking,
            Error::Forbidden,
        )?;
        self.generation = self.generation.checked_add(1).ok_or(Error::QuotaExceeded)?;
        self.view.status = PandaClaimStatus::Cancelled;
        self.view.valid_until_ms = 0;
        Ok(())
    }

    #[cfg(test)]
    pub fn expire(&mut self, at: u64) -> Result<()> {
        if !self.holds() {
            return Ok(());
        }
        let deadline = self.release_at().ok_or(Error::ExecutionUnknown)?;
        ensure(at >= deadline, Error::Forbidden)?;
        self.generation = self.generation.checked_add(1).ok_or(Error::QuotaExceeded)?;
        self.view.status = if self.view.committed_until_ms > 0 {
            PandaClaimStatus::Released
        } else {
            PandaClaimStatus::Cancelled
        };
        self.view.valid_until_ms = 0;
        if at >= self.view.terms.quote.application_deadline_ms {
            self.authorization = None;
        }
        Ok(())
    }
}

pub fn decision_id_for(claim_id: Hash) -> Hash {
    digest("dmsg/panda/apply/v2", &claim_id)
}

pub fn status_holds(status: &PandaClaimStatus) -> bool {
    !matches!(
        status,
        PandaClaimStatus::Cancelled | PandaClaimStatus::Rejected | PandaClaimStatus::Released
    )
}

pub fn release_deadline(
    status: &PandaClaimStatus,
    application_deadline_ms: u64,
    committed_until_ms: u64,
    max_issued_lease_ms: u64,
    observed_at_ms: u64,
) -> Option<u64> {
    match status {
        PandaClaimStatus::Checking => Some(application_deadline_ms),
        PandaClaimStatus::Active => Some(committed_until_ms),
        // Hold the neuron strictly until the last Eligible lease issued before termination
        // expires, never past the original commitment end E.
        PandaClaimStatus::Terminated => {
            let bound = if max_issued_lease_ms > 0 {
                max_issued_lease_ms
            } else {
                observed_at_ms
            };
            Some(bound.min(committed_until_ms))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{self, base::*};

    #[test]
    fn an_eligible_observation_can_apply_immediately_and_clears_authorization() {
        let mut c = Claim::new(Hash::new([7; 32]), fixture::claim());
        c.product_reserved = true;
        c.observe(Eligibility::Eligible, NOW, NOW).unwrap();
        let prev_gen = c.generation;
        c.preparing_apply(NOW).unwrap();
        assert_eq!(c.view.status, PandaClaimStatus::Applying);
        assert_eq!(c.generation, prev_gen + 1);
        assert!(c.had_decision);
        assert!(c.authorization.is_none());
        assert!(c.decision.is_some());
    }

    #[test]
    fn observe_on_applying_is_a_noop() {
        let mut c = Claim::new(Hash::new([7; 32]), fixture::claim());
        c.product_reserved = true;
        c.observe(Eligibility::Eligible, NOW, NOW).unwrap();
        c.preparing_apply(NOW).unwrap();
        let snapshot = c.clone();
        c.observe(Eligibility::Eligible, NOW + MINUTE, NOW + MINUTE)
            .unwrap();
        c.observe(Eligibility::Ineligible, NOW + 2 * MINUTE, NOW + 2 * MINUTE)
            .unwrap();
        c.observe(
            Eligibility::Unverifiable,
            NOW + 3 * MINUTE,
            NOW + 3 * MINUTE,
        )
        .unwrap();
        assert_eq!(c, snapshot);
    }

    #[test]
    fn ineligible_after_activation_releases_at_exact_prior_lease_and_never_past_e() {
        let mut c = Claim::new(Hash::new([7; 32]), fixture::claim());
        let end = c.view.terms.offer.expires_at_ms;
        c.view.status = PandaClaimStatus::Active;
        c.view.committed_until_ms = end;
        c.observe(Eligibility::Eligible, NOW, NOW).unwrap();
        let issued = NOW + PANDA_LEASE_MS;
        assert_eq!(c.view.valid_until_ms, issued);
        // Renewing 5 minutes before lease expiry finds the neuron ineligible.
        let check_at = issued - 5 * MINUTE;
        c.observe(Eligibility::Ineligible, check_at, check_at)
            .unwrap();
        assert_eq!(c.view.status, PandaClaimStatus::Terminated);
        assert!(c.holds());
        assert_eq!(c.release_at(), Some(issued));
        assert!(c.expire(issued - 1).is_err());
        c.expire(issued).unwrap();
        assert_eq!(c.view.status, PandaClaimStatus::Released);
        assert!(!c.holds());

        // Near E, an Eligible lease is clamped to E so Terminated never outlives E.
        let mut near_end = Claim::new(Hash::new([8; 32]), fixture::claim());
        near_end.view.status = PandaClaimStatus::Active;
        near_end.view.committed_until_ms = end;
        let t0 = end - 2 * HOUR;
        near_end.observe(Eligibility::Eligible, t0, t0).unwrap();
        near_end
            .observe(Eligibility::Ineligible, end - MINUTE, end - MINUTE)
            .unwrap();
        assert_eq!(near_end.release_at(), Some(end));
    }

    const HOUR: u64 = 60 * MINUTE;

    #[test]
    fn unverifiable_preserves_prior_max_issued_lease_and_backs_off() {
        let mut c = Claim::new(Hash::new([7; 32]), fixture::claim());
        c.view.status = PandaClaimStatus::Active;
        c.view.committed_until_ms = c.view.terms.offer.expires_at_ms;
        c.observe(Eligibility::Eligible, NOW, NOW).unwrap();
        let issued = NOW + PANDA_LEASE_MS;
        c.observe(Eligibility::Unverifiable, NOW + MINUTE, NOW + MINUTE)
            .unwrap();
        assert_eq!(c.view.status, PandaClaimStatus::Active);
        assert_eq!(c.view.eligibility, Eligibility::Unverifiable);
        assert_eq!(c.view.valid_until_ms, NOW + MINUTE);
        assert_eq!(c.max_issued_lease_ms, issued);
        assert_eq!(unverifiable_backoff_ms(c.unverifiable_streak), MINUTE);
        c.observe(
            Eligibility::Unverifiable,
            NOW + 2 * MINUTE,
            NOW + 2 * MINUTE,
        )
        .unwrap();
        assert_eq!(unverifiable_backoff_ms(c.unverifiable_streak), 2 * MINUTE);
        assert_eq!(unverifiable_backoff_ms(5), 15 * MINUTE);
        assert_eq!(unverifiable_backoff_ms(99), 15 * MINUTE);
        // Terminating after Unverifiable still holds until the prior Eligible lease.
        c.observe(Eligibility::Ineligible, NOW + 3 * MINUTE, NOW + 3 * MINUTE)
            .unwrap();
        assert_eq!(c.release_at(), Some(issued));
    }

    #[test]
    fn a_prepared_apply_cannot_be_cancelled_or_expired_and_clears_decision_on_accept() {
        let mut c = Claim::new(Hash::new([7; 32]), fixture::claim());
        c.product_reserved = true;
        c.observe(Eligibility::Eligible, NOW, NOW).unwrap();
        c.preparing_apply(NOW).unwrap();
        assert!(c.cancel().is_err());
        assert_eq!(c.expire(NOW + 2 * DAY), Err(Error::ExecutionUnknown));
        let end = c.view.terms.offer.expires_at_ms;
        assert_eq!(c.retire_applying(end - 1), Err(Error::Forbidden));
        let mut retired = c.clone();
        retired.retire_applying(end).unwrap();
        assert_eq!(retired.view.status, PandaClaimStatus::Released);
        assert!(retired.had_decision);
        assert!(retired.decision.is_none());

        let d = c.decision.as_ref().unwrap();
        let receipt = ProductReceipt {
            version: 2,
            decision_id: d.decision_id,
            decision_hash: product_decision_hash(d),
            adapter: d.offer.adapter,
            outcome: ProductOutcome::Applied {
                business_revision: 10,
                contract_id: Hash::new([90; 32]),
                committed_until_ms: d.offer.expires_at_ms,
            },
            applied_at_ms: NOW,
        };
        c.accept(receipt.clone()).unwrap();
        assert!(c.decision.is_none());
        c.accept(receipt).unwrap();
        assert_eq!(c.view.status, PandaClaimStatus::Active);
    }
}
