#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.5.0"
shasum -a 256 -c <<< "99bece8136e86605ede573f6904751d232ba0b9d0c4d61227e953a39da135d03  $CANISTERS_PATH/dmsg_user.wasm.gz"

SUMMARY="Upgrade dmsg_user (wqqa6-3aaaa-aaaaj-qsjvq-cai) to canisters-v3.5.0 to support single-approval composite device enrollment (EnrollDevice) and expose active device handovers in AccountInfo.

Stable state remains on schema 23 with no migration required; all existing accounts, devices, active successions, recovery receipts, PQ commitments, and certified trees are preserved in place. The Candid interface is additive and backward-compatible with canisters-v3.4.0, keeping legacy BindAuth, AddDevice, and AddSuccessor commands available for existing clients.

Adds AccountCommand::EnrollDevice and PendingAuthBinding (dmsg/device-enroll/v1, HardwarePurpose::DeviceControl) so an administrator can atomically enroll a new device, register its optional X-Wing KEM key (pq_public_key) and P-256 hardware approval key (approval_key), queue a pending login Principal binding (pending_auth, accepted within ten minutes via accept_auth_binding), and optionally replace an active device (replaces) in one approval without invalidating QR requests on unrelated account_version bumps.

Replacing another active device revokes it atomically without requiring an extra plan slot; self-replacement (replaces naming the approving device) starts a quota-exempt succession handover while enforcing that the successor is an Administrator holding RootManage and VaultUnlock without escalating capabilities beyond its predecessor. Exposes optional AccountInfo.successions so clients can reconcile active predecessor-to-successor handovers directly from account state. Also adopts cbor2 1.3.2, cose2 1.1, agent-protocols 0.15.0, and dmsg_types/dmsg_protocol 0.5.0.

Module SHA-256 (dmsg_user.wasm.gz): 99bece8136e86605ede573f6904751d232ba0b9d0c4d61227e953a39da135d03."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "wqqa6-3aaaa-aaaaj-qsjvq-cai" --wasm-path "$CANISTERS_PATH/dmsg_user.wasm.gz" --mode upgrade --title "Upgrade dmsg_user canister to canisters-v3.5.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.5.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
