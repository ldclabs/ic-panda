#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.5.0"
shasum -a 256 -c <<< "ecb945cb497a8e289832b1b0226f330df099e374a5649d22cf17666c68200672  $CANISTERS_PATH/dmsg_auth.wasm.gz"

SUMMARY="Upgrade dmsg_auth (mpld4-maaaa-aaaas-qhepa-cai) to canisters-v3.5.0 to add key-bound stateless v3 Passkey challenges and harden login admission and rate budgeting.

Stable state remains on schema 1 (Memory IDs 0–5) and upgrades in place while preserving the existing persistent salt, identities, active sessions, Android signing-certificate allowlist, and replay records. The Candid interface is additive and backward-compatible with canisters-v3.4.0.

Adds stateless query issue_challenge_v3 (dmsg/passkey-challenge/v3): Passkeys now sign a domain-separated digest binding the issuer canister, caller P-256 public key, action, client_nonce, expires_at, and server HMAC challenge so a single answering replica cannot substitute a challenge issued for another key. Existing register_v2, login_v2, and logout_all_v2 endpoints verify both v3 and v2 stateless challenges (recording the signed challenge digest in USED_CHALLENGES), while v2 issue_challenge and legacy v1 endpoints remain intact for released clients.

Hardens rate budgeting and ingress pre-checks: logins carrying unknown credentials now share the unproven half of requests_per_minute alongside v1 preparations (preserving at least half the budget for registered Passkey holders), and canister_inspect_message validates WebAuthn assertions before consensus across v1/v2/v3 completions. Also adopts cbor2 1.3.2 zero-copy APIs and updated dmsg_types/dmsg_protocol 0.5.0 dependencies. Built as a feature-isolated slim Wasm (433 KiB gzipped).

Module SHA-256 (dmsg_auth.wasm.gz): ecb945cb497a8e289832b1b0226f330df099e374a5649d22cf17666c68200672."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "mpld4-maaaa-aaaas-qhepa-cai" --wasm-path "$CANISTERS_PATH/dmsg_auth.wasm.gz" --mode upgrade --title "Upgrade dmsg_auth canister to canisters-v3.5.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.5.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
