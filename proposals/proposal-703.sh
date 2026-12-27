#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

quill sns make-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" "$PROPOSAL_NEURON_ID" --proposal '(
    record {
        title = "Update ICPanda SNS description";
        url = "https://pandadao.org/";
        summary = "Update the ICPanda DAO SNS governance description to highlight dMsg (post-quantum encrypted vault, files, and email at https://dmsg.net) alongside Anda (https://anda.ai).";
        action = opt variant {
            ManageSnsMetadata = record {
                description = opt "An on-chain Builder DAO for digital sovereignty. dMsg — Post-quantum encrypted vault, files & email: https://dmsg.net | AI Minds: https://anda.ai";
            }
        };
    }
)' > proposal-message.json

# quill send proposal-message.json
