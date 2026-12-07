#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.3.0"
shasum -a 256 -c <<< "0a15f9c3d5d8e2932247b119f9d3fa90a10fd391206d6a009f674594e5c8495e  $CANISTERS_PATH/dmsg_commerce.wasm.gz"

SUMMARY="Upgrade dmsg_commerce (uwist-sqaaa-aaaaj-qsjyq-cai) to canisters-v3.3.0 for compact stable storage, online CertMap migration, security and settlement hardening, entitlement lease tuning, batch IAP, and read-only quote previews.

Stable state upgrades in place from schema 8 to schema 9 with lazy backward-compatible decoding, externalized immutable product and settlement-asset snapshots, preserved billing history and exact monthly entitlement intervals, and zero-downtime CompactCertMap migration (up to 1,024 leaves inline during post_upgrade, with larger trees drained in bounded timer steps and root-hash verified before legacy cleanup). Decoupled capacity limits expand to MAX_SUBJECTS = 50M and MAX_ORDERS = 100M.

Hardening and settlement improvements add inspect_message ingress filtering, authenticated funding checks and cursor ownership enforcement, prioritized concurrent transfer drains with exponential backoff, decoupled schema-8 order-expiry backfill cadence, synchronous release of unused local-adapter reservations on archived AwaitingFunding orders, FIFO price snapshot eviction, tighter resource pause bounds (MAX_MONTH_SEGMENTS = 1,025), a sandbox contract cap (48 of 64) preserving production slots, and eliminated inter-canister self-calls on local adapter paths.

App Store and Google Play entitlement leases extend to 24 hours (first-purchase refund windows stay 60 minutes), and promotional/compensation grant leases extend to 7 days (still recertified immediately on revocation). Additive backward-compatible Candid methods include apply_app_store_transactions_batch, apply_google_play_transactions_batch (up to 64 items per update), prepare_account_subscription_query, quote_checkout_query, clear_settlement_price_authority, and validate_clear_settlement_price_authority. Default plan definitions also align with catalog v3 without altering live scheduled catalogs.

Module SHA-256 (dmsg_commerce.wasm.gz): 0a15f9c3d5d8e2932247b119f9d3fa90a10fd391206d6a009f674594e5c8495e."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "uwist-sqaaa-aaaaj-qsjyq-cai" --wasm-path "$CANISTERS_PATH/dmsg_commerce.wasm.gz" --mode upgrade --title "Upgrade dmsg_commerce canister to canisters-v3.3.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.3.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
