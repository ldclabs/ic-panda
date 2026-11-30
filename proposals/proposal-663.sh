#!/usr/bin/env bash

# Load the environment variables
source "$(pwd)"/proposals/env.sh

# build and get batch_id, evidence:
# dfx deploy ic_panda_frontend --ic --by-proposal

export BLOB="$(didc encode --format blob '(record {batch_id=88:nat; evidence=blob "\bf\45\b4\9f\a1\81\e7\24\99\0b\2e\08\22\96\43\53\f3\87\b1\eb\4e\95\af\19\79\18\99\16\c5\aa\1d\a1"})')"

quill sns make-proposal --canister-ids-file ./sns_canister_ids.json --pem-file $PROPOSAL_PEM_FILE $PROPOSAL_NEURON_ID --proposal "(
    record {
        title = \"Update the dMsg project overview on panda.fans (v3.2.1)\";
        url = \"https://panda.fans/\";
        summary = \"Publish ic_panda_frontend v3.2.1 on panda.fans by committing asset batch 88 to canister c63a7-6yaaa-aaaap-ab3gq-cai.

Across all six site languages, the dMsg project section replaces the former Chrome extension description with the iOS, desktop and command-line workspace. It explains encrypted vault sync, portable backups, browser-based file sharing and collection, and how AI agents use MCP to request actions that need the owner's approval.

Readers can open the dMsg product guide in Chinese or English. The archive links directly to the earlier on-chain messaging source.

Batch evidence (SHA-256): bf45b49fa181e724990b2e0822964353f387b1eb4e95af1979189916c5aa1da1.\";
        action = opt variant {
            ExecuteGenericNervousSystemFunction = record {
                function_id = 1000 : nat64;
                payload = ${BLOB};
            }
        };
    }
)" > proposal-message.json

# quill send proposal-message.json