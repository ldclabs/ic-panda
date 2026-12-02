#!/usr/bin/env bash
set -euo pipefail

# Load the environment variables. Run from the repository root.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.2.0"
shasum -a 256 -c <<< "d827bcc08ac38145f99e7005203522dc1294c4442db2e7c74789633391005f2b  $CANISTERS_PATH/dmsg_user.wasm.gz"

SUMMARY="Upgrade dmsg_user (wqqa6-3aaaa-aaaaj-qsjvq-cai) to canisters-v3.2.0 to add post-quantum cryptography support and remove unused paid-contact plumbing.

Stable state upgrades in place from schema 18 to schema 20. The canister adds a certified pq/<account> tree leaf, per-device X-Wing KEM and ML-DSA-65 signing key registration (with proof-of-possession checks and anti-stripping enforcement), unified post-quantum recovery policies (separating delayed login takeover from content recovery, offline PQ Recovery Kit commitments, one-way pq_lock, and ResetContentRoot), and schema 3 execution receipts for hybrid formal attestations.

Existing classical snapshots, schema 2 receipts, and legacy devices_root commitments remain backward compatible for pre-upgrade clients during rollout. Deprecated PaymentOffer capability decoding and UserInit.payment_canister compatibility are retained for existing mainnet state while disallowing new PaymentOffer grants.

Module SHA-256 (dmsg_user.wasm.gz): d827bcc08ac38145f99e7005203522dc1294c4442db2e7c74789633391005f2b."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "wqqa6-3aaaa-aaaaj-qsjvq-cai" --wasm-path "$CANISTERS_PATH/dmsg_user.wasm.gz" --mode upgrade --title "Upgrade dmsg_user canister to canisters-v3.2.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.2.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
