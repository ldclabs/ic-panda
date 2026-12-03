#!/usr/bin/env bash

# Load the environment variables
source "$(pwd)"/proposals/env.sh

# build and get batch_id, evidence:
# dfx deploy ic_panda_frontend --ic --by-proposal

export BLOB="$(didc encode --format blob '(record {batch_id=89:nat; evidence=blob "\b2\df\81\ed\cf\f6\92\c4\95\81\2b\7c\ad\05\29\2f\cb\a2\7d\c4\47\02\54\41\31\65\9b\5a\84\9f\1f\0d"})')"

quill sns make-proposal --canister-ids-file ./sns_canister_ids.json --pem-file $PROPOSAL_PEM_FILE $PROPOSAL_NEURON_ID --proposal "(
    record {
        title = \"Update the dMsg 2.0 overview on panda.fans (v3.3.0)\";
        url = \"https://panda.fans/\";
        summary = \"Publish ic_panda_frontend v3.3.0 on panda.fans by committing asset batch 89 to canister c63a7-6yaaa-aaaap-ab3gq-cai.

Across all six site languages (English, Chinese, Arabic, Spanish, French, and Russian), updates the dMsg project section and structure schematic for dMsg 2.0: hybrid post-quantum encryption (X-Wing + AES-256-GCM) and signing (Ed25519 + ML-DSA-65), post-quantum end-to-end encrypted email with ICP-certified recipient public keys, custom domains, offline PQ Recovery Kits, and ICPanda SNS-governed on-chain rules.

Updates the archived on-chain messaging source link to tag v2.15.1 following cleanup of retired legacy canisters from main.

Batch evidence (SHA-256): b2df81edcff692c495812b7cad05292fcba27dc44702544131659b5a849f1f0d.\";
        action = opt variant {
            ExecuteGenericNervousSystemFunction = record {
                function_id = 1000 : nat64;
                payload = ${BLOB};
            }
        };
    }
)" > proposal-message.json

# quill send proposal-message.json
