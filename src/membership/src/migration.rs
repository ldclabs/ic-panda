//! Bounded incremental migration from schema 4 (claim schemas 0..=3) into schema 5.
use crate::claim::Claim;
use dmsg_types::{
    integration::*,
    integration_billing::ProductAuthorizationRequest,
    integration_membership::{PandaApplicationTerms, PandaClaimStatus, PandaClaimView},
    membership::Eligibility,
    *,
};
use ic_stable_structures::{Storable, storable::Bound};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// Legacy claim records written before immediate activation (`claim_schema == 0`).
#[derive(Serialize, Deserialize)]
struct LegacyCoolingClaim {
    view: LegacyCoolingView,
    authorization: ProductAuthorizationRequest,
    cooling_ms: u64,
    decision: Option<ProductDecision>,
    product_reserved: bool,
    reservation_released: bool,
    generation: u64,
    busy_until_ms: u64,
    retain_until_ms: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct LegacyCoolingView {
    version: u16,
    claim_id: Hash,
    terms: PandaApplicationTerms,
    status: LegacyStatus,
    eligibility: Eligibility,
    observed_at_ms: u64,
    valid_until_ms: u64,
    lease_revision: u64,
    cooling_until_ms: Option<u64>,
    committed_until_ms: u64,
    repair_elapsed_ms: u64,
    receipt: Option<ProductReceipt>,
}

#[derive(Serialize, Deserialize)]
enum LegacyStatus {
    Checking,
    CoolingDown,
    Applying,
    Active,
    Terminated,
    Cancelled,
    Rejected,
    Released,
}

/// Schema 4 claim records (`claim_schema` 2 or 3).
#[derive(Serialize, Deserialize)]
pub(crate) struct Schema4Claim {
    pub view: PandaClaimView,
    pub authorization: ProductAuthorizationRequest,
    pub decision: Option<ProductDecision>,
    pub product_reserved: bool,
    pub reservation_released: bool,
    pub generation: u64,
    pub busy_until_ms: u64,
    pub retain_until_ms: Option<u64>,
}

/// Raw stable bytes so migration decodes any legacy schema 4 record without assuming v3.
pub(crate) struct Raw(pub Vec<u8>);

impl Storable for Raw {
    const BOUND: Bound = Bound::Unbounded;

    fn to_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(&self.0)
    }

    fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    fn from_bytes(bytes: Cow<'_, [u8]>) -> Self {
        Self(bytes.into_owned())
    }
}

fn finalize_legacy_claim(
    mut view: PandaClaimView,
    authorization: ProductAuthorizationRequest,
    decision: Option<ProductDecision>,
    product_reserved: bool,
    reservation_released: bool,
    generation: u64,
    retain_until_ms: Option<u64>,
) -> Claim {
    view.cooling_until_ms = None;
    view.repair_elapsed_ms = 0;
    let had_decision = decision.is_some()
        || view.receipt.is_some()
        || view.committed_until_ms > 0
        || matches!(
            view.status,
            PandaClaimStatus::Applying
                | PandaClaimStatus::Active
                | PandaClaimStatus::Terminated
                | PandaClaimStatus::Released
        );
    // Legacy schema 4 used a 1-day lease and did not persist `max_issued_lease_ms`.
    // Preserve conservative occupancy for already-Terminated claims clamped to E.
    let max_issued_lease_ms = match (&view.status, &view.eligibility) {
        // An Unverifiable observation overwrote valid_until_ms. A lease issued
        // before it can still be live when the next observation terminates the claim.
        (PandaClaimStatus::Terminated, _)
        | (PandaClaimStatus::Active, Eligibility::Unverifiable) => view
            .observed_at_ms
            .saturating_add(DAY)
            .min(view.committed_until_ms),
        (PandaClaimStatus::Active, _) => view.valid_until_ms.min(view.committed_until_ms),
        _ => view.valid_until_ms.min(view.terms.offer.expires_at_ms),
    };
    let keep_auth =
        !had_decision && (view.status == PandaClaimStatus::Checking || !reservation_released);
    let keep_decision = view.status == PandaClaimStatus::Applying && view.receipt.is_none();
    let cert_observed_at_ms = view.observed_at_ms;
    let cert_valid_until_ms = view.valid_until_ms;
    let cert_lease_revision = view.lease_revision;
    Claim {
        view,
        authorization: keep_auth.then_some(authorization),
        decision: keep_decision.then_some(decision).flatten(),
        had_decision,
        product_reserved,
        reservation_released,
        generation,
        retain_until_ms,
        max_issued_lease_ms,
        unverifiable_streak: 0,
        cert_observed_at_ms,
        cert_valid_until_ms,
        cert_lease_revision,
    }
}

/// Decode a schema 4 claim record (claim schema 0, 1, 2, or 3) into the current `Claim`.
pub(crate) fn decode_legacy_claim(bytes: &[u8]) -> Claim {
    if let Ok(current) = cbor2::from_slice::<Schema4Claim>(bytes) {
        return finalize_legacy_claim(
            current.view,
            current.authorization,
            current.decision,
            current.product_reserved,
            current.reservation_released,
            current.generation,
            current.retain_until_ms,
        );
    }
    let old: LegacyCoolingClaim = cbor2::from_slice(bytes).expect("legacy cooling claim");
    let status = match old.view.status {
        LegacyStatus::Checking | LegacyStatus::CoolingDown => PandaClaimStatus::Checking,
        LegacyStatus::Applying => PandaClaimStatus::Applying,
        LegacyStatus::Active => PandaClaimStatus::Active,
        LegacyStatus::Terminated => PandaClaimStatus::Terminated,
        LegacyStatus::Cancelled => PandaClaimStatus::Cancelled,
        LegacyStatus::Rejected => PandaClaimStatus::Rejected,
        LegacyStatus::Released => PandaClaimStatus::Released,
    };
    let view = PandaClaimView {
        version: old.view.version,
        claim_id: old.view.claim_id,
        terms: old.view.terms,
        status,
        eligibility: old.view.eligibility,
        observed_at_ms: old.view.observed_at_ms,
        valid_until_ms: old.view.valid_until_ms,
        lease_revision: old.view.lease_revision,
        cooling_until_ms: None,
        committed_until_ms: old.view.committed_until_ms,
        repair_elapsed_ms: 0,
        receipt: old.view.receipt,
    };
    finalize_legacy_claim(
        view,
        old.authorization,
        old.decision,
        old.product_reserved,
        old.reservation_released,
        old.generation,
        old.retain_until_ms,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use dmsg_types::{integration_membership::PandaServiceConfig, membership::MembershipInit};

    fn legacy_cooling_claim() -> LegacyCoolingClaim {
        let request = fixture::claim();
        LegacyCoolingClaim {
            view: LegacyCoolingView {
                version: COMMERCE_VERSION,
                claim_id: Hash::new([7; 32]),
                terms: request.terms.clone(),
                status: LegacyStatus::CoolingDown,
                eligibility: Eligibility::Eligible,
                observed_at_ms: fixture::base::NOW,
                valid_until_ms: fixture::base::NOW + DAY,
                lease_revision: 1,
                cooling_until_ms: Some(fixture::base::NOW),
                committed_until_ms: 0,
                repair_elapsed_ms: 0,
                receipt: None,
            },
            authorization: request.authorization,
            cooling_ms: 65 * MINUTE,
            decision: None,
            product_reserved: true,
            reservation_released: false,
            generation: 0,
            busy_until_ms: 0,
            retain_until_ms: None,
        }
    }

    #[test]
    fn a_cooling_claim_decodes_as_checking_and_keeps_its_terms() {
        let old = legacy_cooling_claim();
        let terms = old.view.terms.clone();
        let bytes = cbor2::to_vec(&old).expect("legacy encoding");
        let claim = decode_legacy_claim(&bytes);
        assert_eq!(claim.view.status, PandaClaimStatus::Checking);
        assert_eq!(claim.view.terms, terms);
        assert!(claim.product_reserved);
        assert!(claim.authorization.is_some());
        assert!(!claim.had_decision);
    }

    #[test]
    fn a_schema4_active_claim_drops_dead_authorization_and_decision() {
        let request = fixture::claim();
        let end = request.terms.offer.expires_at_ms;
        let mut old = Schema4Claim {
            view: PandaClaimView {
                version: COMMERCE_VERSION,
                claim_id: Hash::new([9; 32]),
                terms: request.terms.clone(),
                status: PandaClaimStatus::Active,
                eligibility: Eligibility::Eligible,
                observed_at_ms: fixture::base::NOW,
                valid_until_ms: fixture::base::NOW + DAY,
                lease_revision: 2,
                cooling_until_ms: None,
                committed_until_ms: end,
                repair_elapsed_ms: 0,
                receipt: Some(ProductReceipt {
                    version: COMMERCE_VERSION,
                    decision_id: crate::claim::decision_id_for(Hash::new([9; 32])),
                    decision_hash: Hash::new([1; 32]),
                    adapter: request.terms.offer.adapter,
                    outcome: ProductOutcome::Applied {
                        business_revision: 1,
                        contract_id: Hash::new([2; 32]),
                        committed_until_ms: end,
                    },
                    applied_at_ms: fixture::base::NOW,
                }),
            },
            authorization: request.authorization,
            decision: Some(ProductDecision {
                version: COMMERCE_VERSION,
                offer: request.terms.offer.clone(),
                decision_id: crate::claim::decision_id_for(Hash::new([9; 32])),
                source: SettlementSource::Panda {
                    claim_id: Hash::new([9; 32]),
                    quote_hash: Hash::new([3; 32]),
                    committed_until_ms: end,
                    lease_until_ms: fixture::base::NOW + DAY,
                },
                decided_at_ms: fixture::base::NOW,
                apply_by_ms: fixture::base::NOW + 5 * MINUTE,
            }),
            product_reserved: true,
            reservation_released: false,
            generation: 3,
            busy_until_ms: 99,
            retain_until_ms: None,
        };
        let bytes = cbor2::to_vec(&old).unwrap();
        let claim = decode_legacy_claim(&bytes);
        assert!(claim.had_decision);
        assert!(claim.authorization.is_none());
        assert!(claim.decision.is_none());
        assert_eq!(claim.max_issued_lease_ms, fixture::base::NOW + DAY);

        // Schema 4 discarded the last eligible deadline on an Unverifiable read.
        old.view.eligibility = Eligibility::Unverifiable;
        old.view.observed_at_ms += DAY - 5 * MINUTE;
        old.view.valid_until_ms = old.view.observed_at_ms;
        let mut migrated = decode_legacy_claim(&cbor2::to_vec(&old).unwrap());
        let at = old.view.observed_at_ms + MINUTE;
        migrated.observe(Eligibility::Ineligible, at, at).unwrap();
        assert!(migrated.release_at().unwrap() >= fixture::base::NOW + DAY);
    }

    #[derive(Serialize)]
    struct LegacyConfig {
        schema: u16,
        init: MembershipInit,
        service: Option<PandaServiceConfig>,
        sns_verified: bool,
        sns_verified_at_ms: u64,
        paused: bool,
        application_hour: u64,
        applications: u64,
    }

    #[test]
    fn a_schema4_config_decodes_cleanly_into_schema5_config() {
        let init = MembershipInit {
            environment: Environment::Local,
            governance: fixture::base::principal(90),
            sns_root: fixture::base::principal(90),
            panda_ledger: fixture::base::principal(90),
        };
        let old = LegacyConfig {
            schema: 4,
            init,
            service: None,
            sns_verified: true,
            sns_verified_at_ms: 1234,
            paused: true,
            application_hour: 56,
            applications: 7,
        };
        let bytes = cbor2::to_vec(&old).expect("legacy config encoding");
        let config: crate::stable_codec::Config =
            cbor2::from_slice(&bytes).expect("legacy config decoding");
        assert_eq!(config.schema, 4);
        assert_eq!(config.claim_schema, 0);
        assert!(config.sns_verified);
        assert_eq!(config.sns_verified_at_ms, 1234);
        assert!(config.paused);
        assert_eq!(config.application_hour, 56);
        assert_eq!(config.applications, 7);
    }
}
