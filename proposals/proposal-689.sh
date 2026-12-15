#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.4.1"
shasum -a 256 -c <<< "0d8ef9ca4f1d32419a46d75d68350aa481c5c810dd96712c9cab6147f32fb871  $CANISTERS_PATH/dmsg_commerce.wasm.gz"

SUMMARY="Upgrade dmsg_commerce (uwist-sqaaa-aaaaj-qsjyq-cai) to canisters-v3.4.1 to support verified Stripe annual subscriptions while preserving all existing Cash, PANDA, App Store, Google Play, and promotional membership flows.

Adds the Stripe subscription adapter on dedicated stable memory IDs 48-50 (StripeConfig, Stripe subscriptions, and Stripe receipts) and extends schema-9 CompactContractSource with tag 6 (ContractSource::Stripe). Existing stable state, billing orders, contracts, certified entitlements, and scheduled catalogs remain intact in place, and the Candid interface is backward-compatible with canisters-v3.4.0 (frozen terms v1/v2 return UnsupportedProtocol only on Stripe sources while get_membership_terms_v3 emits stripe).

Adds governance-controlled set_stripe_config, validate_set_stripe_config, and query get_stripe_config, plus verifier-gated apply_stripe_transaction, apply_stripe_transactions_batch (up to 64 observations), and get_stripe_receipt. Enforces 24-hour fallback leases capped at the 14-day past-due grace ceiling, mid-period upgrade segmentation, refund/dispute revocation and restoration without backfilling paused execution credit, strict mutual exclusion against formal App Store/Google Play subscriptions and Cash/PANDA renewals starting at or after a Stripe segment, and clean retirement of superseded Cash/PANDA product-book intervals on immediate switches.

This proposal upgrades only dmsg_commerce with no upgrade arguments. Stripe remains disabled until a separate governance vote registers and executes set_stripe_config.

Module SHA-256 (dmsg_commerce.wasm.gz): 0d8ef9ca4f1d32419a46d75d68350aa481c5c810dd96712c9cab6147f32fb871."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "uwist-sqaaa-aaaaj-qsjyq-cai" --wasm-path "$CANISTERS_PATH/dmsg_commerce.wasm.gz" --mode upgrade --title "Upgrade dmsg_commerce canister to canisters-v3.4.1" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.4.1" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
