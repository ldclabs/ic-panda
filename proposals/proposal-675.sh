#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.4.0"
shasum -a 256 -c <<< "9cb170ad41c18e4c069a114b7ee40015df7b98fb3cec826da7c714297beec1b7  $CANISTERS_PATH/dmsg_cose.wasm.gz"

SUMMARY="Upgrade dmsg_cose (wcwxh-xqaaa-aaaaj-qsjwq-cai) to canisters-v3.4.0 for admission hardening, certified root public key verification, Option C time-windowed deduplication, O(expired) cleanup, and slim Wasm.

Stable state upgrades in place from schema 10 to schema 11 with bounded incremental migration during post_upgrade and background timers, dropping expired idle legacy tombstones and converting abandoned in-flight calls to Unknown. Adopts Option C (active-only accounts evicted once results and daily counters expire, allowing unbounded lifetime users with max_active_accounts defaulting to 10M), compact CBOR result encoding (over 50 percent smaller while reading legacy schema 10 rows), and a lazy fixed-size EXPIRY index (Memory ID 3) driving O(expired) cleanup via on-demand single-shot timers and bounded piggyback pruning.

Security and availability hardening switches inspect_message to strict default-deny with per-method payload bounds and pre-decode entry guards; publishes the verified 32-byte vetKD root public-key fingerprint via certified_data_set (exposed through certified_root_public_key while preserving root_public_key); tightens default per-account daily limits to 5 derivations, 250B cycles, and 16 zero-budget failures; allows 0 daily budget for persistent emergency pauses; adds pre-write liquid-cycle checks, 30-second clock_skew_ms tolerance, and bounded 7-day Unknown retention so an uncertain call no longer permanently blocks recovery policy changes.

Additive backward-compatible methods include certified_root_public_key, cose_runtime_stats, admin_set_account_limits, admin_set_home_paused, and admin_retire_unknown (with matching validate_* queries). Restricts manual prune_executions calls to controllers and SNS governance now that cleanup is automatic. Built as a feature-isolated slim Wasm (535 KiB gzipped) with direct management canister calls.

Module SHA-256 (dmsg_cose.wasm.gz): 9cb170ad41c18e4c069a114b7ee40015df7b98fb3cec826da7c714297beec1b7."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "wcwxh-xqaaa-aaaaj-qsjwq-cai" --wasm-path "$CANISTERS_PATH/dmsg_cose.wasm.gz" --mode upgrade --title "Upgrade dmsg_cose canister to canisters-v3.4.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.4.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
