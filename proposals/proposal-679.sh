#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.4.0"
shasum -a 256 -c <<< "b54e267c719acda67aacaae47b214c26c1adc0ddd72c3d80c1bac17a5c5d86f3  $CANISTERS_PATH/membership.wasm.gz"

SUMMARY="Upgrade membership (wmu2p-maaaa-aaaaj-qsjxq-cai) to canisters-v3.4.0 for admission hardening, schema 5 compact storage, 3-day PANDA leases, compact lease refreshes, and on-demand timers.

Execute this upgrade after dmsg_commerce (proposal 678) so commerce already accepts 3-day leases and refresh_panda_claim_lease. Stable state upgrades in place from schema 4 to schema 5 with bounded incremental background migration, dual-read/on-the-fly promotion, preserved lease upper bounds, and continuously verifiable certificates. Splits cold config and 64-byte hot state in Memory ID 0, separates claims into fixed 211-byte CLAIM_HOT and compact CLAIM_COLD referencing immutable POLICY_ARCHIVE, moves indexes and certificates to fixed storables and CompactCertMap::new_32, adds on-demand single-shot timers, and expires pre-Applying tombstones after 90 days (governable 30d to 10y) while keeping post-Applying tombstones permanent.

Security and reliability hardening switches inspect_message to strict default-deny with pre-decode entry guards; runs local offer/deadline and SNS freshness checks before cross-canister RPCs or quota charges; qualifies neurons before reserving products; adds per-actor qualification caps, a reserved Active renewal pool, exponential Unverifiable backoff, SNS failure cooldown with automatic recovery, RAII AuthGuard and QualificationGuard, 10-second CLOCK_SKEW_MS tolerance, and exact Terminated release at min(max_issued_lease_ms, E).

Extends PANDA_LEASE_MS to 3 days and MAX_USER_HOMES to 256, and adds backward-compatible Candid methods: refresh_panda_claim_lease, one-step apply_panda_claim, owner-triggered refresh_neuron_claim (5m cooldown, zero account disclosure), deferred certify_panda_claim (skipping routine CERT rewrites on lease renewals by default), membership_policy, admin_set_limits, admin_set_home_paused, and admin_retire_applying (only after contract end E, with validate_* queries). Built as a feature-isolated slim Wasm (794 KiB gzipped).

Module SHA-256 (membership.wasm.gz): b54e267c719acda67aacaae47b214c26c1adc0ddd72c3d80c1bac17a5c5d86f3."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "wmu2p-maaaa-aaaaj-qsjxq-cai" --wasm-path "$CANISTERS_PATH/membership.wasm.gz" --mode upgrade --title "Upgrade membership canister to canisters-v3.4.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.4.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
