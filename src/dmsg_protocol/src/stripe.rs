//! Domain-separated Stripe subscription and transaction identities.
use dmsg_types::{Hash, stripe::*};

/// Hash a raw Stripe subscription ID off-chain so raw provider IDs never appear
/// in certified on-chain records.
pub fn subscription_hash(environment: &StripeEnvironment, stripe_subscription_id: &str) -> Hash {
    crate::digest(
        "dmsg/stripe/subscription/v1",
        &(environment, stripe_subscription_id),
    )
}

/// Stable ownership key for a Stripe subscription within one environment.
pub fn subscription_key(environment: &StripeEnvironment, subscription_hash: &Hash) -> Hash {
    crate::digest("dmsg/stripe/sub-key/v1", &(environment, subscription_hash))
}

/// Stable contract identity for one Stripe subscription segment.
/// Mid-period plan changes carry a new `price_id` and `starts_at_ms`, producing
/// a distinct contract segment without colliding with the prior tier.
pub fn transaction_id(transaction: &StripeTransaction) -> Hash {
    crate::digest(
        "dmsg/stripe/transaction/v1",
        &(
            &transaction.environment,
            &transaction.subscription_hash,
            &transaction.price_id,
            transaction.starts_at_ms,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use candid::Principal;
    use dmsg_types::AccountId;

    #[test]
    fn stripe_ids_separate_environment_subscription_price_and_segment_start() {
        let live_hash = subscription_hash(&StripeEnvironment::Live, "sub_123456");
        let test_hash = subscription_hash(&StripeEnvironment::Test, "sub_123456");
        assert_ne!(live_hash, test_hash);
        assert_ne!(
            subscription_key(&StripeEnvironment::Live, &live_hash),
            subscription_key(&StripeEnvironment::Test, &live_hash)
        );
        let beneficiary =
            crate::billing::beneficiary(Principal::from_slice(&[7]), &AccountId([2; 12]));
        let base = StripeTransaction {
            beneficiary,
            subscription_hash: live_hash,
            price_id: "price_plus_yr".into(),
            environment: StripeEnvironment::Live,
            state: StripeState::Active,
            term_starts_at_ms: 1_700_000_000_000,
            starts_at_ms: 1_700_000_000_000,
            expires_at_ms: 1_731_536_000_000,
            revoked_at_ms: None,
            past_due_since_ms: None,
            base_contract_id: None,
            revision: 1,
            checked_at_ms: 1_700_000_000_000,
        };
        let id = transaction_id(&base);

        let mut upgraded = base.clone();
        upgraded.price_id = "price_pro_yr".into();
        upgraded.starts_at_ms += 86_400_000;
        assert_ne!(id, transaction_id(&upgraded));

        let mut renewed = base.clone();
        renewed.term_starts_at_ms = base.expires_at_ms;
        renewed.starts_at_ms = base.expires_at_ms;
        assert_ne!(id, transaction_id(&renewed));

        let mut test_tx = base.clone();
        test_tx.environment = StripeEnvironment::Test;
        assert_ne!(id, transaction_id(&test_tx));

        let mut sample = base;
        sample.subscription_hash = subscription_hash(&StripeEnvironment::Live, "sub_123");
        sample.price_id = "price_plus".into();
        assert_eq!(
            hex::encode(*sample.subscription_hash),
            "3a6d13badcbd7cbbbafef298ebefe49e204b183eabbe23ec11b3184ad933e27b"
        );
        assert_eq!(
            hex::encode(*transaction_id(&sample)),
            "82ca226204f3c710fb66e878bca5b2fe88ed2b6dfeb1b14472e2461275aef1a0"
        );
    }
}
