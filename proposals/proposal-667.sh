#!/usr/bin/env bash
set -euo pipefail

# Load the environment variables. Run from the repository root.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.2.0"
shasum -a 256 -c <<< "62cdf148633750501cd5fadac177eb461cbc019df63fd22c20d72171e6d1ef0b  $CANISTERS_PATH/dmsg_handle.wasm.gz"

SUMMARY="Upgrade dmsg_handle (wfxrt-2iaaa-aaaaj-qsjwa-cai) to canisters-v3.2.0 to reserve system and dmsg-prefixed handles from new registration.

Stable state remains on schema 11 with backward-compatible Candid interfaces. check_registration now rejects reserved system handles and dmsg-prefixed handles case-insensitively before charging or taking locks, and the canister adds a read-only is_handle_reserved query for client preflight checks.

Existing active handles, legacy snapshot claims, handle transfers, and idempotent charge replays remain unaffected.

Module SHA-256 (dmsg_handle.wasm.gz): 62cdf148633750501cd5fadac177eb461cbc019df63fd22c20d72171e6d1ef0b."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "wfxrt-2iaaa-aaaaj-qsjwa-cai" --wasm-path "$CANISTERS_PATH/dmsg_handle.wasm.gz" --mode upgrade --title "Upgrade dmsg_handle canister to canisters-v3.2.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.2.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
