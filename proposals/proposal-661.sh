#!/usr/bin/env bash
set -euo pipefail

# Load the environment variables. Run from the repository root.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.1.13"
shasum -a 256 -c <<< "5c4feacc6c6dc697d5d1a71f25431abc8afaeb6c39b76bb58bf7a2b27f593579  $CANISTERS_PATH/dmsg_user.wasm.gz"

SUMMARY="Upgrade dmsg_user (wqqa6-3aaaa-aaaaj-qsjvq-cai) to canisters-v3.1.13 to save one canister update when creating a dMsg account.

Clients can include an optional root_op_id in create_account to reserve the first content root for 15 minutes. After uploading the encrypted root, the client can call CommitRoot directly. If the reservation expires, the client can request a new one with ReserveRoot.

The registration proof format stays the same. Existing clients can omit root_op_id and continue to call ReserveRoot separately.

Module SHA-256 (dmsg_user.wasm.gz): 5c4feacc6c6dc697d5d1a71f25431abc8afaeb6c39b76bb58bf7a2b27f593579."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "wqqa6-3aaaa-aaaaj-qsjvq-cai" --wasm-path "$CANISTERS_PATH/dmsg_user.wasm.gz" --mode upgrade --title "Upgrade dmsg_user canister to canisters-v3.1.13" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.1.13" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
