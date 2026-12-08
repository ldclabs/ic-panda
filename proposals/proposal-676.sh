#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.4.0"
shasum -a 256 -c <<< "54fb2080b050f499da480da51ec65744c732b78e985fd1623bd11ac1521f24f4  $CANISTERS_PATH/dmsg_directory.wasm.gz"

SUMMARY="Upgrade dmsg_directory (wlv43-byaaa-aaaaj-qsjxa-cai) to canisters-v3.4.0 for admission and HTTP certification hardening, hot-path optimizations, and schema 8 compact storage.

Stable state upgrades in place from schema 6 or schema 7 to schema 8 with bounded incremental background migration (inline post_upgrade batches plus zero-delay timers) and dual-read/disjoint-write compatibility. Migrates both HTTP and document certification trees to CompactCertMap (new_32 and new_15, verifying leaf counts and root hashes before O(1) legacy cleanup), separates fixed 100-byte metadata rows into INDEX (Memory ID 6), and stores document bodies in a 256-byte chunked BLOBS arena (Memory ID 7) with O(1) free-list reuse and opportunistic raw deflate compression when it saves a chunk. Existing canisters retain their 128-page bucket layout.

Security and performance improvements switch inspect_message to strict default-deny with pre-decode argument-size guards; reduce HTTP 404 wildcard fallback witnesses from O(N^2) to O(1) (at most three unique first segments plus witness key deduplication); enforce strict I-JSON metadata parsing rejecting duplicate keys; require version > 0 and updated_at > 0 on first publication; tighten custom-domain validation while preserving existing domain lists across upgrades; read time() before data_certificate() in http_request to keep replica query caches fresh; and cache fixed CEL/header hashes, config, and home allocator fingerprints on heap.

Additive backward-compatible Candid methods include principal_documents (1 to 64 accounts, <= 256 KiB batch query), directory_policy, admin_set_limits, admin_set_home_paused, and online incremental admin_recertify_http (with matching validate_* queries). Built as a feature-isolated slim Wasm (626 KiB gzipped). Upgrade dmsg_directory before upgrading dmsg_user (proposal 680).

Module SHA-256 (dmsg_directory.wasm.gz): 54fb2080b050f499da480da51ec65744c732b78e985fd1623bd11ac1521f24f4."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "wlv43-byaaa-aaaaj-qsjxa-cai" --wasm-path "$CANISTERS_PATH/dmsg_directory.wasm.gz" --mode upgrade --title "Upgrade dmsg_directory canister to canisters-v3.4.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.4.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
