#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.4.0"
shasum -a 256 -c <<< "69414a4be3b273491d3e6a9b24970bc31b210d91a94bb0f3ef2aa77b432411b6  $CANISTERS_PATH/dmsg_handle.wasm.gz"

SUMMARY="Upgrade dmsg_handle (wfxrt-2iaaa-aaaaj-qsjwa-cai) to canisters-v3.4.0 for admission hardening, NameTree hot-path caching, Option B TTL pruning, and schema 12 compact storage.

Stable state upgrades in place from schema 10 or schema 11 to schema 12 with bounded incremental background migration (inline post_upgrade steps plus zero-delay timers) and dual-read compatibility, preserving all active handles, legacy reservations, pending charges, and certification roots. Splits cold config and fixed 88-byte hot state in Memory ID 0, migrates names, owners, and events into compact v2 tables (NAMES_V2, OWNERS_V2, EVENTS_V2 with a rolling 1,000,000-event cap), normalizes legacy bare name locks to bucket-prefixed keys, and adds a lazy EXPIRY index (Memory ID 14) that prunes terminal OPS (7d Committed, 24h Rejected) and OWNERSHIP receipts (7d) via on-demand single-shot timers and piggyback pruning.

Security, admission, and efficiency hardening switches inspect_message to strict default-deny with local request preflight and pre-decode argument-size guards; adds per-operation AuthGuard, bounded heap RateState (global auth failures, per-account daily registration failures and transfers, cooldowns), and per-bucket pending slot reservations; rejects setting revenue to SNS governance's default subaccount in Production; caches the top 2,048 NameTree nodes (64 KiB) and sorted home allocator fingerprints on heap; and uses balanced hash folding with single-pass Candid encoding for certified batch queries.

Additive backward-compatible Candid methods include get_handle_config_certified, handle_policy, handle_stats, get_handle_events, admin_set_limits, admin_set_home_paused, admin_retire_unknown (after >= 25h, default 7d, with validate_* queries), and prune_handle_history. Built as a feature-isolated slim Wasm (748 KiB gzipped).

Module SHA-256 (dmsg_handle.wasm.gz): 69414a4be3b273491d3e6a9b24970bc31b210d91a94bb0f3ef2aa77b432411b6."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "wfxrt-2iaaa-aaaaj-qsjwa-cai" --wasm-path "$CANISTERS_PATH/dmsg_handle.wasm.gz" --mode upgrade --title "Upgrade dmsg_handle canister to canisters-v3.4.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.4.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
