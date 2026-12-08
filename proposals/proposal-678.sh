#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.4.0"
shasum -a 256 -c <<< "9dfd63402433830bc33f73d7a63549f656ff9e5a374644e24a0342ab88581251  $CANISTERS_PATH/dmsg_commerce.wasm.gz"

SUMMARY="Upgrade dmsg_commerce (uwist-sqaaa-aaaaj-qsjyq-cai) to canisters-v3.4.0 to support 3-day PANDA membership leases, compact claim lease refreshes with rolling-upgrade fallback, and expanded user-home capacity.

Execute this upgrade before upgrading membership (proposal 679). Stable state remains on schema 9 and the Candid interface is unchanged; all existing billing orders, contracts, entitlements, and scheduled catalogs are preserved in place.

Extends the PANDA-backed entitlement lease ceiling from 1 day to 3 days (PANDA_LEASE_MS) while preserving catalog-boundary truncation and immediate invalidation on negative qualification observations. Switches refresh_entitlement to call membership's compact refresh_panda_claim_lease method (~100 B reply), automatically falling back to legacy refresh_panda_claim on IC0536 while membership is still running schema 4.

Aligns shared protocol bounds with membership and dmsg-sdk by raising MAX_USER_HOMES and product beneficiary_authorities capacity to 256, enforcing strict non-empty time intervals under CLOCK_SKEW_MS, and deduplicating CertMap witness keys.

Module SHA-256 (dmsg_commerce.wasm.gz): 9dfd63402433830bc33f73d7a63549f656ff9e5a374644e24a0342ab88581251."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "uwist-sqaaa-aaaaj-qsjyq-cai" --wasm-path "$CANISTERS_PATH/dmsg_commerce.wasm.gz" --mode upgrade --title "Upgrade dmsg_commerce canister to canisters-v3.4.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.4.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
