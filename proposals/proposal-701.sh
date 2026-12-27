#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

# Run AFTER proposal-700 is executed and https://pandadao.org is registered
# on IC boundary nodes (https://icp0.io/custom-domains/v1/pandadao.org) and verified live.

quill sns make-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal '(
    record {
        title = "Update ICPanda SNS website URL to https://pandadao.org";
        url = "https://pandadao.org/";
        summary = "Update the ICPanda DAO SNS governance metadata URL from https://panda.fans to https://pandadao.org as part of migrating the official website off panda.fans before its February 17, 2027 expiration.";
        action = opt variant {
            ManageSnsMetadata = record {
                url = opt "https://pandadao.org";
            }
        };
    }
)' > proposal-message.json

# quill send proposal-message.json
