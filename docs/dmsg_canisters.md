# dMsg Canisters: Implementation and Verification

English | [简体中文](dmsg_canisters_zh.md)

This reference covers the responsibilities, public interfaces, upgrade boundaries, and local verification entry points of dMsg's on-chain ICP canisters. See [Architecture](dmsg_architecture.md) for system topology and capacity ceilings.

## Components

The table separates shared libraries, core control-plane services, and wallet services. Clients and cloud relays operate outside the canister control plane.

| Package | Responsibilities | Documentation |
| --- | --- | --- |
| `dmsg_types` | Public data contracts, including base signatures, PQ structures, ICP interfaces, and application protocols | [README](../src/dmsg_types/README.md) |
| `dmsg_protocol` | Deterministic CBOR encoding, approval construction, classical & hybrid COSE verification, X-Wing/ML-DSA helpers, and CTT digests | [README](../src/dmsg_protocol/README.md) |
| `dmsg_runtime` | Shared stable records, certified trees, ledger helpers, and call utilities | [README](../src/dmsg_runtime/README.md) |
| `dmsg_auth` | Passkey identities, stateless `issue_challenge_v3`, WebAuthn origin checks including Android signing certificates, hardware login renewal, and session logout | [README](../src/dmsg_auth/README.md) / [Candid](../src/dmsg_auth/dmsg_auth.did) |
| `dmsg_user` | Accounts, login bindings, devices, hardware approval keys, certified PQ commitments (`pq/<account>`), root commitments, delayed login takeover, hybrid attestations, and execution accounting | [README](../src/dmsg_user/README.md) / [Candid](../src/dmsg_user/dmsg_user.did) |
| `dmsg_cose` | Content-root vetKD public key and legacy `VetKdClassic` recovery derivations | [README](../src/dmsg_cose/README.md) / [Candid](../src/dmsg_cose/dmsg_cose.did) |
| `dmsg_handle` | Canonical names, reserved system/brand handles, legacy claims, fees, transfers, and home discovery | [README](../src/dmsg_handle/README.md) / [Candid](../src/dmsg_handle/dmsg_handle.did) |
| `membership` | PANDA SNS qualification, cross-product neuron occupancy, and durable entitlement decisions | [README](../src/membership/README.md) / [Candid](../src/membership/membership.did) |
| `dmsg_commerce` | Plans, checkout, Apple / Google Play / Stripe subscriptions, ICRC-1 / PANDA / promo grants, and certified resource entitlements | [README](../src/dmsg_commerce/README.md) / [Candid](../src/dmsg_commerce/dmsg_commerce.did) |
| `dmsg_directory` | Certified HTTP publication and batch queries (`principal_documents`, 1–64 principals) for Agent Delegation `PrincipalDocument`s | [README](../src/dmsg_directory/README.md) / [Candid](../src/dmsg_directory/dmsg_directory.did) |
| `dmsg_wallet_hub` | Multisig wallet activation, creation, version registry, upgrades, locks, and member index | [README](../src/dmsg_wallet_hub/README.md) / [Candid](../src/dmsg_wallet_hub/dmsg_wallet_hub.did) |
| `dmsg_wallet` | Independent multisig wallet instance: members, policy, proposals, ICP/ICRC transfers, chain-key signing, and audit | [README](../src/dmsg_wallet/README.md) / [Candid](../src/dmsg_wallet/dmsg_wallet.did) |

## Current contracts

- `dmsg_user` issues 12-byte Xids for **accounts** and manages login bindings, device capabilities, approval keys, content-root commitments and delayed takeover. `EnrollDevice` can include a pending login binding, P-256 approval key, X-Wing key and replacement target. `SetDevicePqSigningKey` separately verifies ML-DSA-65 proof of possession. `AddSuccessor` or replacing the approving device via `EnrollDevice` starts a handover. `AccountInfo.successions` contains only ongoing handovers. Login takeover clears them, retires hardware approval keys and disables their enforcement. Clients discover homes through `dmsg_handle` and query them in parallel. Login Principals need not be unique across homes.
- The **post-quantum leaf** `pq/<account>` (`PqSnapshot`) certifies the active device key commitments via `pq_keys_root`, root status, `pq_lock` and an optional offline kit digest. Raw keys supplied separately must match the commitments. The authenticated `get_account_pq` query returns the recovery mode. `create_account` can reserve the first root slot for 15 minutes via `root_op_id`. Missing or expired slots require `ReserveRoot`. Takeover is off by default for new accounts. After takeover, the replacement device can explicitly start a new root without access to old history via `ResetContentRoot`. Only `VetKdClassic` uses `dmsg_cose` derivation, and only with `pq_lock` off. See [Accounts and roots](protocol/account_root.md).
- **Signatures and hybrid receipts:** Devices sign COSE statements and application actions locally. `attest` and `attest_app_action` verify device approval, classical Ed25519 signature (`dmsg-attestation/1`, Tag 18 `COSE_Sign1`, `ExecutionReceipt` schema 2) or hybrid `Ed25519 + ML-DSA-65` signatures (`dmsg-attestation/2`, Tag 98 `COSE_Sign`, `ExecutionReceipt` schema 3), charge the monthly execution allowance, and publish a certified receipt. Once a device registers an ML-DSA-65 signing key, single-signature Ed25519 attestations from that device are rejected. See [Statements and receipts](protocol/README.md).
- **Public identity and directory:** User homes store `PrincipalDocument` display fields and controller records; `dmsg_directory` publishes certified JSON and serves `principal_documents` batch queries (1–64 principals) with compact certified trees. Display edits write on chain while public avatars remain in cloud storage. Agent controllers are self-held Ed25519 keys in the client vault. See [Agent Delegation](protocol/agent.md).
- **Names:** `dmsg_handle` owns canonical names, enforces reserved system and `dmsg`-prefixed brand handles, preserves optional display casing, and handles registration, legacy claims, and account-approved transfers. External email routing checks `HandleRecord.version == 1` to prevent hijacking reassigned names. Registration fees go directly to the configured revenue account.
- **Commerce and subscriptions:** `dmsg_commerce` handles cash checkout (`open_checkout`) and read-only previews (`prepare_account_subscription_query`, `quote_checkout_query`), certified resource entitlements, automatic settlement, authorized Apple / [Google Play](protocol/google_play_zh.md) / [Stripe](../src/dmsg_commerce/README.md#stripe-订阅) subscription facts, and authorized fixed-duration grants; shared `membership` handles PANDA SNS qualification and cross-product neuron commitments. See [Commerce](protocol/commerce.md).
- For **Passkeys**, `dmsg_auth` issues stateless `issue_challenge_v3` challenges and verifies WebAuthn proofs, including the origin derived from an admitted Android app signing certificate. [Apple App Attest](protocol/mobile_zh.md) is a separate check for mobile service requests.
- **Multisig wallets:** `dmsg_wallet_hub` activates instances and manages registered code versions; each `dmsg_wallet` canister governs its own proposals, approvals, funds, chain-key signatures, and audit. Account members bind per-device wallet identities and can take over or unbind lost devices; cosigner keys can rotate in place using the old key or be replaced via an Admin proposal. Desktop creation is paused while existing wallets remain fully accessible. See [Wallet protocol](protocol/wallet.md) and [Wallet scope](dMsg_wallet.md).

Ordinary vault edits, files, encrypted email, Nearby Share, and channel operations do not add per-item ICP updates. Desktop, CLI, and MCP share a local Rust daemon; [iOS](../src/dmsg_ios/README.md) and [Android](../src/dmsg_android/README.md) reuse the Rust core via UniFFI ([mobile](protocol/mobile_zh.md), [Android](protocol/android_zh.md)); web apps integrate via [dmsg-connect/1](protocol/connect-v1.md). Cloud wire interoperability is defined in [cloud.md](protocol/cloud.md).

## Persistence and upgrades

Public Candid/CBOR wire types and compact internal stable-memory encodings are kept separate without changing signed bytes or certified values. All stateful canisters persist state in `ic-stable-structures` virtual memories and reject unrecognized storage layouts on upgrade.

**Existing production state must survive upgrades in place.** Current stable schema baselines are:

- `dmsg_user`: schema **23** (in-place data-preserving upgrades from schemas 14–22; preserves legacy recovery leaves and offloads raw PQ public keys to cold blob storage)
- `dmsg_cose`: schema **11** (in-place upgrades from schema 10)
- `dmsg_directory`: schema **8** (incremental migration from schemas 6–7 to compact certification trees and chunked compressed blobs)
- `dmsg_handle`: schema **12** (incremental migration from schemas 10–11 to fixed-size name/owner tables and expiry indexes)
- `dmsg_commerce`: schema **9** (in-place upgrades from schema 8)
- `membership`: schema **5** (in-place upgrades from schema 4)
- `dmsg_wallet`: schema **2** (in-place upgrades from schema 1) · `dmsg_wallet_hub`: schema **1**

Upgrade regression scripts live under `scripts/` (including [principal](../scripts/test-dmsg-principal-upgrade.sh), [hardware approval](../scripts/test-dmsg-hardware-upgrade.sh), [device succession](../scripts/test-dmsg-succession-upgrade.sh), and [wallet](../scripts/test-dmsg-wallet-upgrade.sh)). Never reinstall a canister that holds accounts, escrow, accounting, or irreplaceable records. For unknown cross-canister outcomes, retain original request and ledger parameters for reconciliation.

## Build and verification

Use the repository's pinned dependencies and the PocketIC setup described in the [integration guide](../tests/dmsg_integration/README.md):

```sh
rustup target add wasm32-unknown-unknown
make build-dmsg
POCKET_IC_BIN=/path/to/pocket-ic make test-dmsg
python3 scripts/generate-integration-sdk.py --check
```

The test suite covers Rust unit/integration tests, Clippy, Wasm builds, Candid consistency, independent protocol vectors, and PocketIC canister tests. Each component `README.md` documents its specific cycle benchmarks, memory layouts, and platform verification boundaries.
