mod api;
#[cfg(test)]
mod capacity;
mod claim;
mod claims;
#[cfg(test)]
#[path = "../../dmsg_types/tests/support/integration.rs"]
mod fixture_base;
#[cfg(test)]
mod fixture {
    #![allow(dead_code)]
    pub(crate) use crate::fixture_base as base;
    use base::*;
    use dmsg_protocol::{commerce_v2::panda_application_hash, integration::quote_panda};
    use dmsg_types::{
        AccountId, Hash,
        integration::ApprovalPurpose,
        integration_billing::ProductAuthorizationRequest,
        integration_membership::{PandaApplicationTerms, PandaClaimRequest},
    };

    pub fn terms() -> PandaApplicationTerms {
        PandaApplicationTerms {
            home_membership: principal(10),
            user_home: principal(1),
            approving_account: AccountId([1; 12]),
            actor: principal(9),
            sns_governance: principal(11),
            neuron_id: Hash::new([30; 32]),
            offer: offer(),
            quote: quote_panda(&offer(), &app(), &product(), &rate(), NOW).unwrap(),
        }
    }

    pub fn claim() -> PandaClaimRequest {
        let t = terms();
        let mut a = approval();
        a.purpose = ApprovalPurpose::PandaSubscription;
        a.service = principal(10);
        a.action_digest = panda_application_hash(&t);
        PandaClaimRequest {
            terms: t,
            authorization: ProductAuthorizationRequest {
                offer: offer(),
                account_approval: a,
                user_home: principal(1),
                approval_id: Hash::new([31; 32]),
                product_approval: None,
            },
        }
    }
}
mod migration;
mod rate;
mod sns;
mod stable_codec;
mod store;
use candid::Principal;
use claims::PreEncoded;
use dmsg_runtime::admin::Validation;
use dmsg_types::{
    Result as DmsgResult, integration::*, integration_billing::*, integration_membership::*,
    membership::*, *,
};
ic_cdk::export_candid!();
