#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.4.0"
shasum -a 256 -c <<< "752ae19f803735ad243eedea0b4cd85c4099be3db3ca927519326e5bad35a3cb  $CANISTERS_PATH/dmsg_user.wasm.gz"

SUMMARY="Upgrade dmsg_user (wqqa6-3aaaa-aaaaj-qsjvq-cai) to canisters-v3.4.0 to harden vetKD recovery derivation grants and align derivation budget accounting with dmsg_cose schema 11.

Execute this upgrade after dmsg_cose (proposal 675) and dmsg_directory (proposal 676). Stable state remains on schema 23 (adding optional backward-compatible CBOR keys 5 and 6 on RecoveryReceipt) and the Candid interface is unchanged; all existing accounts, devices, recovery receipts, and certified trees are preserved in place.

Recovery derivation hardening requires max_cycles in derive_root to be between 20B and 100B cycles and bounds post-recovery derivation rights to 30 days and at most 10 attempts per completed delayed recovery. Legacy recovery receipts fall back to the original recovered device's added_at timestamp, re-enrolled devices are rejected, and revoking the recovered device clears completed_recovery.root_generation.

Budget settlement now retains daily and recovery derivation counts on caller-induced COSE failures (QuotaExceeded, InvalidInput, IntegrityFailed), matching dmsg_cose schema 11 accounting while still refunding zero-charge transient failures and expired grants. Also incorporates shared dmsg_protocol and dmsg_runtime updates, including 256 user-home scaling bounds, strict I-JSON principal metadata checks, and CertMap witness key deduplication.

Module SHA-256 (dmsg_user.wasm.gz): 752ae19f803735ad243eedea0b4cd85c4099be3db3ca927519326e5bad35a3cb."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "wqqa6-3aaaa-aaaaj-qsjvq-cai" --wasm-path "$CANISTERS_PATH/dmsg_user.wasm.gz" --mode upgrade --title "Upgrade dmsg_user canister to canisters-v3.4.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.4.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
