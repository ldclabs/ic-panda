#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables. Run from the repository root.
source "$(pwd)"/proposals/env.sh

# Submit after proposal-688.sh (dmsg_commerce upgrade to canisters-v3.4.1) and
# proposal-689.sh (registration of generic function 3048) have executed.
# Configure Stripe annual subscriptions on dmsg_commerce (uwist-sqaaa-aaaaj-qsjyq-cai)
# via generic function 3048.
STRIPE_CONFIG='(record {
    verifiers = vec {
        principal "xpv5w-qhjai-ybbkt-b47a3-xvigr-l3nz6-e2wtu-zrudz-4jofa-bqtta-rqe";
    };
    environment = variant { Live };
    accept_test = false;
    products = vec {
        record {
            price_id = "price_1Ump4rCRYqHo1HDkt8OVwaEe";
            kind = variant { Plan = record { plan = variant { Plus }; interval = variant { Year } } };
            enabled = true;
        };
        record {
            price_id = "price_1Ump8CCRYqHo1HDkLyv6Z2wE";
            kind = variant { Plan = record { plan = variant { Pro }; interval = variant { Year } } };
            enabled = true;
        };
        record {
            price_id = "price_1UmpACCRYqHo1HDkxVS1oi7u";
            kind = variant { Plan = record { plan = variant { Max }; interval = variant { Year } } };
            enabled = true;
        };
    };
})'

# Preflight with the exact same payload before submitting:
# dfx --identity anonymous canister --network ic call uwist-sqaaa-aaaaj-qsjyq-cai \
#     validate_set_stripe_config "$STRIPE_CONFIG" --query --candid misc/canisters/canisters-v3.4.1/dmsg_commerce.did
BLOB="$(didc encode --format blob \
    --defs misc/canisters/canisters-v3.4.1/dmsg_commerce.did \
    --method set_stripe_config \
    "$STRIPE_CONFIG")"

quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
    --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
        title = \"Configure Stripe annual subscriptions on dmsg_commerce\";
        url = \"https://github.com/ldclabs/ic-panda/blob/canisters-v3.4.1/src/dmsg_commerce/README.md\";
        summary = \"Execute set_stripe_config on dmsg_commerce (uwist-sqaaa-aaaaj-qsjyq-cai) through generic function 3048 after the upgrade in proposal 688 and function registration in proposal 689.\n\nConfigure Stripe in Live mode with accept_test disabled, authorize the production commerce verifier principal xpv5w-qhjai-ybbkt-b47a3-xvigr-l3nz6-e2wtu-zrudz-4jofa-bqtta-rqe, and map the three annual auto-renewing USD Stripe Prices to the Plus, Pro and Max membership plans:\n- Plus (Year): price_1Ump4rCRYqHo1HDkt8OVwaEe (enabled)\n- Pro (Year): price_1Ump8CCRYqHo1HDkLyv6Z2wE (enabled)\n- Max (Year): price_1UmpACCRYqHo1HDkxVS1oi7u (enabled)\n\nNo Stripe storage add-on products are configured in this proposal. Verified Live Stripe subscriptions receive 24-hour fallback leases (capped at the 14-day past-due grace deadline), remain mutually exclusive with formal App Store/Google Play subscriptions and queued renewals starting at or after the Stripe segment, and can supersede active Cash or PANDA contracts on explicit switch.\";
        action = opt variant {
            ExecuteGenericNervousSystemFunction = record {
                function_id = 3_048 : nat64;
                payload = ${BLOB};
            }
        };
    }
)" > proposal-message.json

# quill send proposal-message.json
