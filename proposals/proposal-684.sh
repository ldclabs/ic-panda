#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables. Run from the repository root.
source "$(pwd)"/proposals/env.sh

# Configure Google Play annual subscriptions on dmsg_commerce (uwist-sqaaa-aaaaj-qsjyq-cai)
# via generic function 3046 (registered in proposal-643.sh).
# Reuses the existing production commerce verifier principal already authorized for App Store.
GOOGLE_PLAY_CONFIG='(record {
    verifiers = vec {
        principal "xpv5w-qhjai-ybbkt-b47a3-xvigr-l3nz6-e2wtu-zrudz-4jofa-bqtta-rqe";
    };
    package_name = "net.dmsg.android";
    environment = variant { Production };
    accept_test = true;
    products = vec {
        record {
            product_id = "net.dmsg.android.plus.annual";
            kind = variant { Plan = record { plan = variant { Plus }; base_plan_id = "annual" } };
            offer_id = null;
            enabled = true;
        };
        record {
            product_id = "net.dmsg.android.pro.annual";
            kind = variant { Plan = record { plan = variant { Pro }; base_plan_id = "annual" } };
            offer_id = null;
            enabled = true;
        };
        record {
            product_id = "net.dmsg.android.max.annual";
            kind = variant { Plan = record { plan = variant { Max }; base_plan_id = "annual" } };
            offer_id = null;
            enabled = true;
        };
    };
})'

# Preflight with the exact same payload before submitting:
# dfx --identity anonymous canister --network ic call uwist-sqaaa-aaaaj-qsjyq-cai \
#     validate_set_google_play_config "$GOOGLE_PLAY_CONFIG" --query --candid src/dmsg_commerce/dmsg_commerce.did
BLOB="$(didc encode --format blob \
    --defs src/dmsg_commerce/dmsg_commerce.did \
    --method set_google_play_config \
    "$GOOGLE_PLAY_CONFIG")"

quill sns make-proposal --canister-ids-file ./sns_canister_ids.json \
    --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal "(
    record {
        title = \"Configure Google Play subscriptions on dmsg_commerce\";
        url = \"https://github.com/ldclabs/ic-panda/blob/main/docs/protocol/google_play_zh.md\";
        summary = \"Execute set_google_play_config on dmsg_commerce (uwist-sqaaa-aaaaj-qsjyq-cai) through generic function 3046.\n\nConfigure package net.dmsg.android in Production mode with accept_test enabled, authorize the existing production commerce verifier principal xpv5w-qhjai-ybbkt-b47a3-xvigr-l3nz6-e2wtu-zrudz-4jofa-bqtta-rqe, and map the three annual auto-renewing Google Play base plans (net.dmsg.android.plus.annual:annual, net.dmsg.android.pro.annual:annual and net.dmsg.android.max.annual:annual, offer_id = null) to the Plus, Pro and Max membership plans. No storage add-on products are configured in this proposal.\n\nEnabling accept_test admits verified Google Play license-tester subscriptions on production accounts for internal testing while keeping formal cash, PANDA, App Store and production Google Play contracts strictly prioritized. Test subscriptions follow Google Play's test expiry, remain isolated by environment, and do not admit test storage consumables. Disabling accept_test later stops new test subscriptions while preserving reconciliation for already registered records.\";
        action = opt variant {
            ExecuteGenericNervousSystemFunction = record {
                function_id = 3046 : nat64;
                payload = ${BLOB};
            }
        };
    }
)" > proposal-message.json

# quill send proposal-message.json
