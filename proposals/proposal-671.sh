#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Load the environment variables.
source "$(pwd)"/proposals/env.sh

CANISTERS_PATH="$(pwd)/misc/canisters/canisters-v3.3.0"
shasum -a 256 -c <<< "27cd4bdfe110c133033f6182e080b461cb75a9e559753339b07e8c0beba9e0b5  $CANISTERS_PATH/dmsg_user.wasm.gz"

SUMMARY="Upgrade dmsg_user (wqqa6-3aaaa-aaaaj-qsjvq-cai) to canisters-v3.3.0 for security hardening, compact stable storage, online CertMap migration, and optional off-chain device post-quantum key blob offload.

Stable state upgrades in place from schema 20 to schema 23 (supporting schemas 14..=23) with lazy compact row encoding and zero-downtime CompactCertMap migration (up to 1,024 leaves inline during post_upgrade, with larger trees drained in bounded timer steps and root-hash verified before legacy cleanup).

Ingress and authorization hardening adds AdmissionTicket replay prevention after RemoveAuth, explicit inspect_message update allowlisting and caller/quota guards, local validation before calling dmsg_commerce, HardwarePurpose::DeviceControl / PrincipalControl checks for PQ key rotation and implicit first principal creation, hourly budget accounting, and cached pq_keys_root / offline_recovery_digest digests.

To enable smooth off-chain device PQ public-key distribution while retaining all certified commitments and anti-stripping invariants, AttestRequest and AppActionAttestRequest add an optional pq_signing_pub field verified against certified sig_digest, alongside additive backward-compatible methods: get_device_pq_commitments, pq_blob_storage_enabled, admin_set_pq_blob_storage, validate_admin_set_pq_blob_storage, preview_device_pq_blobs, and prune_device_pq_blobs. On-chain PQ blob storage (store_pq_blobs) remains enabled by default; disabling it or pruning existing rows requires separate governance action after off-chain mirrors are verified.

Module SHA-256 (dmsg_user.wasm.gz): 27cd4bdfe110c133033f6182e080b461cb75a9e559753339b07e8c0beba9e0b5."

quill sns make-upgrade-canister-proposal --canister-ids-file ./sns_canister_ids.json --pem-file "$PROPOSAL_PEM_FILE" --target-canister-id "wqqa6-3aaaa-aaaaj-qsjvq-cai" --wasm-path "$CANISTERS_PATH/dmsg_user.wasm.gz" --mode upgrade --title "Upgrade dmsg_user canister to canisters-v3.3.0" --summary "$SUMMARY" --url "https://github.com/ldclabs/ic-panda/releases/tag/canisters-v3.3.0" "$PROPOSAL_NEURON_ID" > proposal-message.json

# quill send proposal-message.json
