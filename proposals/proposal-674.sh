#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.4.0"
shasum -a 256 -c <<< "04591d39bb89801e3e482fe385f3438e8b50c8576070b47a752b223e2570d67c  $CANISTERS_PATH/dmsg_auth.wasm.gz"

SUMMARY="Upgrade dmsg_auth (mpld4-maaaa-aaaas-qhepa-cai) to canisters-v3.4.0 for admission hardening, stateless v2 challenges, read-only session renewal, and governance-configurable delegation TTL.

Stable state remains on schema 1 and upgrades in place while preserving the existing persistent salt, identities, sessions, and Android signing-certificate allowlist. Adds lazy persistent Memory ID 5 (USED_CHALLENGES, 5-minute TTL) for stateless v2 challenge replay protection (restored into the cleanup expiry index in bounded 256-entry timer batches after upgrade) and optional backward-compatible CBOR fields for delegation_ttl_ms and cross-version logout_at_ms invalidation.

Admission and DoS hardening adds strict inspect_message method allowlisting, payload byte limits, and pre-decode entry guards; caller-authenticated get_delegation; a per-minute 128-bit secret-keyed SHA-256 caller rate map; a domain-separated challenge HMAC subkey; interactive rate and registration-capacity preflight across all v2 challenges (Register, Login, LogoutAll); strict WebAuthn/COSE validation; and emergency-pause 0 bounds in AuthLimits.

Stateless v2 challenges (0-cycle issue_challenge query plus register_v2, login_v2, and logout_all_v2) operate alongside legacy v1 methods for released clients. Replaces ic-canister-sig-creation with a compact ic-certification 4 witness map enforcing strict 2-minute witness expiry, immediate replacement of superseded witnesses on renewal, and on-demand idle cleanup timers, while keeping renew stable read-only. Adds governance-configurable delegation TTL (12 hours to 30 days via admin_set_delegation_ttl and validate_admin_set_delegation_ttl, plus delegation_ttl_ms and auth_runtime_stats), defaulting to 12 hours on upgrade until clients support longer TTLs. Built as a feature-isolated slim Wasm (439 KiB gzipped).

Module SHA-256 (dmsg_auth.wasm.gz): 04591d39bb89801e3e482fe385f3438e8b50c8576070b47a752b223e2570d67c."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "mpld4-maaaa-aaaas-qhepa-cai" --wasm-path "$CANISTERS_PATH/dmsg_auth.wasm.gz" --mode upgrade --title "Upgrade dmsg_auth canister to canisters-v3.4.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.4.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
