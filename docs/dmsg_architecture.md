# dMsg Architecture

English | [简体中文](dmsg_architecture_zh.md)

This document explains dMsg's system architecture: trust domains, on-chain and off-chain components, primary cryptographic flows, storage and upgrade principles, and horizontal scaling boundaries. Candid definitions, shared test vectors, and [protocol contracts](protocol/README.md) define the exact wire interfaces.

## 1. Design principles

- **Clients encrypt; the cloud stores ciphertext.** Authorized devices generate and use content roots, hybrid post-quantum keys (`X-Wing` = `ML-KEM-768 + X25519`, `Ed25519 + ML-DSA-65`), object keys, and file keys.
- **Control and final financial decisions live on ICP.** Canisters hold accounts, devices, post-quantum key commitments, names, root commitments, attestation receipts, entitlements, and multisig wallet state.
- **Ordinary content operations do not write to ICP per operation.** Vault edits, file backups, encrypted email, Nearby Share, channel messages, and channel control do not require an ICP update or threshold signature per item. Certified security snapshots and post-quantum key commitments are queried as needed.
- **Accounts are partitioned by home.** Adding a user home does not reroute existing accounts. Shared registries enforce name uniqueness and neuron commitments.

## 2. Trust domains

| Component | Responsibility | Trust boundary |
| --- | --- | --- |
| Desktop, CLI, MCP | Share a local Rust daemon for keys, workspaces, sync, encrypted email, governed MCP access, and approvals | The unlocked process and operating system can access plaintext |
| iOS, iPadOS, Android | Call `dmsg_mobile` / `dmsg_client` directly through UniFFI; native hosts supply hardware key storage, notifications, and background ciphertext transfers | No desktop daemon; hardware protection depends on platform capabilities |
| connect.dmsg.net | Relays sealed web-application requests and holds pairing and result-decryption keys | Cannot approve requests or access account keys; relayed origin is not cryptographic proof |
| Cloud relay & mail edge | Ciphertext storage and delivery, presigned object transfers, channels, encrypted email routing, external SMTP edge sealing, quotas, content-free notifications, and connection relay | Sees operational metadata and can withhold service or updates; cannot read E2EE payloads or grant account control |
| ICP canisters | Account/device authority, certified post-quantum commitments, attestation receipts, funds, and entitlements | Depend on IC certificates, deployment configuration, and controller/governance upgrade powers |

Encryption does not hide operational metadata required for routing (accounts, devices, object sizes, timestamps, or external SMTP envelope headers). Signatures and locally tracked versions detect tampering and rollback on delivered records, though they cannot prove a relay supplied every recent update. Governance controls canister upgrades; the server-side key behind `unlock_secret` belongs to that trust domain. See [Encryption](dmsg_encryption.md).

## 3. Components

```mermaid
flowchart TB
  WEB["Web application"] --> BR["Connection bridge"]
  BR --> RELAY["Sealed-request relay"]
  RELAY <--> CLIENT["Desktop / mobile / CLI"]
  CLIENT <--> CLOUD["Ciphertext & mail relay"]
  CLOUD <--> SMTP["External SMTP / PQMail edge"]
  CLIENT --> AUTH["Passkey issuer"]
  CLIENT --> USER["Account home"]
  CLIENT --> BUSINESS["Names / commerce"]
  USER --> COSE["Legacy recovery derivation"]
  USER --> DIRECTORY["Public identity directory"]
  CLIENT --> WALLET["Wallet instance"]
  HUB["Wallet factory"] --> WALLET
  WALLET --> USER
```

| Service | Authoritative state and responsibility | Instance relationship |
| --- | --- | --- |
| [dmsg_auth](../src/dmsg_auth/README.md) | Passkey identities, stateless v3 challenges, Apple App Attest & Android hardware signers, and configurable IC delegation lifetimes | Fixed issuer; at most 16 sessions per identity |
| [dmsg_user](../src/dmsg_user/README.md) | Authentication bindings, devices, hardware approval keys, post-quantum key & recovery commitments (`pq/<account>`), root commitments, delayed login takeover, hybrid attestation receipts (schemas 2 & 3), and monthly execution accounting | 1–256 homes per deployment |
| [dmsg_cose](../src/dmsg_cose/README.md) | Content-root vetKD public key and derivation for legacy `VetKdClassic` recovery | One instance may serve several homes; no ordinary document signing |
| [dmsg_handle](../src/dmsg_handle/README.md) | Canonical names, reserved system/brand handles, legacy claims, fees, transfers, email anti-hijack versioning, and home discovery | Shared deployment registry |
| [dmsg_directory](../src/dmsg_directory/README.md) | Certified `PrincipalDocument` publication and batch queries (1–64 principals) | Directory for a fixed principal origin |
| [dmsg_commerce](../src/dmsg_commerce/README.md) | Apps/products, checkout, Apple / Google Play / Stripe subscriptions, ICRC-1 / PANDA / promo grants, and certified resource entitlements | Each home belongs to one instance |
| [membership](../src/membership/README.md) | PANDA SNS eligibility, cross-product neuron commitments, and product decisions | One shared commitment service per SNS |
| [dmsg_wallet_hub](../src/dmsg_wallet_hub/README.md) | Wallet activation, versions, upgrades, and member index | Factory for independent wallet instances |
| [dmsg_wallet](../src/dmsg_wallet/README.md) | Members, policy, proposals, funds, chain-key signing, and audit | One canister per wallet |

Shared libraries: `dmsg_types` defines public data types, `dmsg_protocol` implements deterministic encoding and cryptographic verification, and `dmsg_runtime` provides stable storage, certified trees, and call helpers. See the [canister guide](dmsg_canisters.md) for detailed interfaces.

## 4. Main flows

### 4.1 Registration and account discovery

Clients read authoritative `user_homes` and the registration subset `registration_homes` from `dmsg_handle.get_handle_config()`. Sign-in queries every home's `my_account` concurrently and, after all succeed, selects the first match in registry order. Any failed query leaves discovery unknown rather than starting a duplicate registration. New accounts select a registration home randomly and obtain an admission ticket bound to that home and login Principal when required.

An account's `home_user` and `home_cose` are fixed at creation. Clients read commerce, membership, and other service addresses from that home's `user_config`. Local workspaces protect their device keys with platform hardware whenever available: Apple Secure Enclave hybrid `se-hybrid-v1` (`ML-KEM-768 + P-256` on OS 26+, `se-p256-v1` fallback), Android Keystore hardware-backed `aes-gcm-256-v1`, or Windows Hello + TPM 2.0 (with Argon2id passcode wrapping when biometrics are not configured).

### 4.2 Devices, content roots and recovery

Account changes require a login identity and device approval bound to version, sequence, purpose, and expiration. New devices can enroll atomically through single-approval `EnrollDevice` (registering device keys, optional P-256 hardware approval key, and optional X-Wing KEM and ML-DSA-65 signing keys in one step); full device replacement with multisig wallet/cosigner handoff uses `AddSuccessor`, with append-only history exposed in `AccountInfo.successions`.

The client generates a 32-byte content root and packages it in `RootBundle v4` (`dmsg-root-v4`), wrapping the root to each approved device's certified hybrid `X-Wing` (`ML-KEM-768 + X25519`) public key (retaining classical X25519 HPKE fallback only for unmigrated devices before `pq_lock`).

**Login takeover and content recovery are decoupled:**

- **Delayed login takeover**: If every device is lost, a bound login identity can request on-chain takeover after a configurable delay (72 hours to 30 days, default 72 hours), during which any existing active device receives alerts and can veto the takeover.
- **Content-root recovery policy** (committed in the certified `pq/<account>` leaf):
  - `None` (default for new accounts): device-only; no recovery envelope exists outside approved devices.
  - `OfflinePqKit`: wraps the content root to an offline X-Wing recovery kit (`DMSG-PQK1`, 52-character Base32 secret printed or stored offline by the user).
  - `VetKdClassic` (legacy): wraps the content root with a vetKD IBE envelope derived via `dmsg_cose`.
- **One-way `pq_lock` and fresh epoch reset**: Enabling `pq_lock` permanently disables classical root wrapping and legacy vetKD derivation. If all devices and any offline recovery kit are lost, the user can explicitly call `ResetContentRoot` after login takeover to start a fresh encrypted content epoch (historical ciphertext remains unreadable). See [Accounts and roots](protocol/account_root.md).

### 4.3 Attestation

Devices sign formal COSE statements and application actions locally and submit `attest` or `attest_app_action` to their user home, which verifies approval, signature(s), and execution allowance before publishing a certified `ExecutionReceipt`.

- **Classical (`dmsg-attestation/1`)**: RFC 9052 `COSE_Sign1` (Tag 18) with Ed25519 and `ExecutionReceipt` **schema 2**.
- **Hybrid post-quantum (`dmsg-attestation/2`)**: RFC 9052 `COSE_Sign` (Tag 98) carrying both Ed25519 and FIPS 204 `ML-DSA-65` signatures, with `ExecutionReceipt` **schema 3** binding both signing digests, key thumbprints, and raw signature digests. Once a device registers an ML-DSA-65 signing key, single-signature Ed25519 attestations from that device are rejected to prevent downgrade attacks.

A bare public-key signature proves only key possession; the certified receipt proves account authorization at certification time. Exported attestation bundles verify offline without contacting dMsg servers. See [Statements and receipts](protocol/README.md).

### 4.4 Certified reads, encrypted content, email and sharing

`security_snapshot_batch` returns certified security snapshots for 1–64 accounts (at most 256 KiB per response), and `pq/<account>` certifies each account's post-quantum key digests and recovery policy. Consumers verify the IC certificate, witness, device commitment, and freshness (at most 60 seconds from certificate time), rejecting rollbacks to older observed epochs.

All user content is encrypted client-side before upload:

- **Vault, files, and transfers**: Derived AES-256-GCM keys protect vault items, versioned files, and snapshots. Small fresh account objects use single-request inline uploads (`uploads/inline`); larger objects request short-lived presigned storage URLs (`upload-urls`) for direct chunk `PUT` uploads and authenticated short-lived `GET` URLs for direct ciphertext reads, always verified by client-side SHA-256 digests and AEAD tags. Root, vault, and epoch envelopes retain device-authenticated reads.
- **File sharing, file requests, and Nearby Share**: Share links place decryption keys solely in the URL fragment (`#`); file requests (`dmsg-request/2`) let browsers without a dMsg account upload files sealed to a link-specific X-Wing public key; [Nearby Share](protocol/nearby_share.md) transfers files directly over LAN with SPAKE2-verified authentication.
- **Post-quantum encrypted email & contacts**: Internal messages (`dmsg-email/1`) and cross-domain [PQMail/1](protocol/pqmail-v1.md) messages use end-to-end hybrid X-Wing encryption and Ed25519 + ML-DSA-65 signatures; inbound external SMTP mail is sealed to the recipient's certified X-Wing key at the mail edge and filtered through Screener isolation when from unknown senders; contacts are end-to-end encrypted under the account content root. See [Post-quantum encrypted email](dmsg_email.md).
- **Encrypted channels**: Shared channels distribute epoch and history keys with post-quantum `dmsg-channel-client/3` (`ChannelPqEnvelope`, X-Wing) for PQ-enrolled devices alongside classical HPKE fallback for unmigrated devices. See [Channels](protocol/channel_migration.md) and [Cloud contract](protocol/cloud.md).

### 4.5 Names and membership

- Name operations consume exact authorizations from the account home. System and brand-reserved handles are protected against unauthorized registration; external email routing enforces `HandleRecord.version == 1` to prevent hijacking reassigned handles. New registrations charge through the PANDA ledger; legacy names claim via frozen ownership evidence.
- `dmsg_commerce` settles `Free`, `Plus`, `Pro`, `Max` memberships and storage add-ons across Apple App Store, Google Play, Stripe, `ckUSDC`, `ckUSDT`, `PANDA`, and authorized promotional grants, publishing certified entitlements.
- `membership` verifies PANDA SNS eligibility and neuron commitments before submitting product decisions. Eligibility leases last at most three days and are reused by everyday cloud operations.

See [Commerce](protocol/commerce.md).

### 4.6 Agent identities

The account home manages `PrincipalDocument` display metadata and controller public keys; `dmsg_directory` publishes certified JSON documents (with single and 1–64 batch queries). Controller private keys live in the client vault, Delegation events are signed locally, and ordinary grant/revoke operations stay off-chain. Agent Profile, Mail, Discourse, and Knowledge follow the adopted `agent-protocols` (`v0.15.0`) contracts. See [Agent contracts](protocol/agent.md).

### 4.7 Multisig wallets

The hub verifies creation approval and payment before deploying an independent wallet canister. Wallet policy and member approvals govern execution: ICP/ICRC transfers execute directly on chain, while clients independently decode, cosign, broadcast, and report BTC/EVM/SOL plans. Upgrades and code locking require an accepted administrative proposal. Multisig wallets have been removed from membership benefits and default navigation (planned to return as an optional user-installed plugin); accounts with existing wallets or historical activations retain full access across desktop, CLI, and canisters. See [Wallet scope](dMsg_wallet.md) and [Wallet contract](protocol/wallet.md).

### 4.8 Credential use and local data

Local policies govern AI/MCP tool access to credentials (`secret.use`) so agents never read raw secret values. Process delivery (`dmsg run`), SSH/Git signing, native read-only secret file mounts, and secret snapshot sharing each enforce explicit human approval scopes, and uncertain external executions are never blindly replayed. See [Secrets](protocol/secrets.md).

A `.dmsgvault` archive is an independently encrypted backup protected by a user-chosen passphrase of at least 12 characters (extended grapheme clusters), importable into any unlocked workspace. It backs up selected vault items and attachments only, not account control or device keys. See [Vault backup format](protocol/vault_backup.md).

### 4.9 Login renewal

Clients support Internet Identity and Passkey authentication (`dmsg_auth`). Passkey sessions renew on demand with delegation lifetimes from 12 hours (default) to 30 days. Locking a workspace is distinct from logging out, and revoking a session stops renewal without immediately invalidating already issued delegations. See [Passkey](protocol/passkey-v1_zh.md).

## 5. On-chain work

| Operation | ICP work |
| --- | --- |
| Vault, files, encrypted email, channels, Nearby Share | Certified queries as needed; no per-item business update |
| Login unlock | `unlock_secret` query, with login renewal when needed |
| Accounts, devices, PQ keys, root policy, public profile | Low-frequency updates; profiles also publish to directory |
| Attestation | User-home update (schemas 2 & 3); quota refresh or app-action check when needed |
| Delayed login takeover / legacy recovery | Takeover updates on `dmsg_user`; `dmsg_cose` vetKD only when `VetKdClassic` is enabled |
| Names, membership, wallets | Their own authorization, ledger, eligibility, or chain-key calls |

Keeping ordinary content off-chain reduces latency and cycles cost while retaining ICP consensus for authority, key commitments, receipts, and financial settlement.

## 6. Storage and upgrades

Stateful canisters persist business records and certified indexes in `ic-stable-structures` virtual memories using compact deterministic CBOR encodings separated from public wire types. Large immutable blobs—such as raw X-Wing and ML-DSA-65 public keys or compressed profile payloads—are separated into dedicated cold blob storage so hot certified trees and account indexes remain compact and fast to query.

Upgrades preserve all production user state in place across schema revisions and reject unrecognized layouts; reinstallation is never a valid migration path. Exact current stable schemas, incremental migration details, and upgrade regression scripts are documented in the [canister guide](dmsg_canisters.md#persistence-and-upgrades) and each canister's `README.md`.

## 7. Capacity

| Service | Governance-configurable ceiling & design bounds | Reference |
| --- | --- | --- |
| `dmsg_auth` | `max_identities` up to 500M; `daily_registrations` ≤ 10M; `requests_per_minute` / `renewals_per_minute` ≤ 200k; up to 16 sessions per identity; delegation TTL 12h–30d; stateless v3 challenge issuance | [Auth README](../src/dmsg_auth/README.md) |
| `dmsg_user` | Up to 21M accounts per home (100k new accounts per UTC day); hot/cold PQ key split; horizontally sharded across up to 256 homes | [User README](../src/dmsg_user/README.md#容量与成本) |
| `dmsg_handle` | Bounded TTL deduplication for completed operations and ownership history; `max_active_names` ≤ 500M (default 100M), `max_pending` ≤ 100k (default 1,000), `max_retained_events` ≤ 500M (default 1M), `min_liquid_cycles` ≤ 100T | [Handle README](../src/dmsg_handle/README.md#容量与成本) |
| `dmsg_cose` | TTL-only deduplication with no permanent per-account state; `max_active_accounts` ≤ 500M (default 10M); default 5 derivations / 250B cycles / 16 failures per account per UTC day; retention window 1h–7d (default 24h) | [COSE README](../src/dmsg_cose/README.md#容量与扩展) |
| `dmsg_commerce` | Up to 50M beneficiaries and 100M lifetime orders per instance | [Commerce README](../src/dmsg_commerce/README.md) |
| `membership` | `max_full_claims` ≤ 50M (default 5M); `max_operations` ≤ 500M (default 100M); 3-day `PANDA_LEASE_MS`; TTL-reclaimable pre-`Applying` tombstones with permanent post-`Applying` records | [Membership README](../src/membership/README.md) |
| `dmsg_directory` | Up to 64 KiB per document (`metadata` ≤ 32 KiB, opportunistic deflate); `max_publications` ≤ 500M (default 50M); certified batch query 1–64 accounts (≤ 256 KiB) | [Directory README](../src/dmsg_directory/README.md) |
| `dmsg_wallet` | Up to 64 members, 256 addresses, and 64 cosigners per wallet canister | [Wallet README](../src/dmsg_wallet/README.md) |

These ceilings are protective limits rather than production throughput guarantees. Recorded PocketIC scale benchmarks, memory footprints, and cycle costs live in each canister's `README.md`.

## 8. Multiple instances and scaling

### 8.1 Routing

Account Xids encode `timestamp[4] ‖ allocator fingerprint[5] ‖ counter[3]`, where the fingerprint derives from environment, issuer namespace, and creating home. Service `user_homes` registries are append-only, allow up to 256 entries, and reject fingerprint collisions so adding a home never reroutes existing accounts.

### 8.2 Instance strategy

`dmsg_user` partitions accounts across homes. Each home binds one `dmsg_commerce` and one `dmsg_cose` instance; homes may share those instances or bind new ones as traffic grows. `dmsg_handle` preserves global name uniqueness, `membership` preserves cross-product neuron commitments, and `dmsg_directory` preserves fixed principal URLs. Clients select service canisters by home, and cloud relays validate the corresponding certificate authorities and routes.

### 8.3 Adding a home

1. Install the new home canister and verify environment, namespace, and dependency addresses.
2. Register the home in `dmsg_handle`, `dmsg_cose`, `dmsg_directory`, and `dmsg_commerce`.
3. Update commerce product beneficiary authorities and membership `commerce_homes`.
4. Configure cloud home admission, routing mappings, and certificate authorities.
5. Verify end-to-end routing before adding the home to `registration_homes`. Existing homes may stop accepting new registrations while continuing to serve existing accounts.

Component READMEs document exact administrative parameters and `validate_*` entry points.

### 8.4 Scaling decisions

Monitor actual load via `*_stats` endpoints, home configuration, ledger throughput, stable memory usage, and cycle balances. Adjust governance quotas within code ceilings first; when adding new canisters, route newly added homes to them. Canisters hosted on the same ICP subnet still share subnet resources.

### 8.5 Unsupported operations

There is no live handoff of an existing account from one home canister to another, no global login-Principal uniqueness across homes, and no sharding of the `dmsg_handle` registry. Permanent commerce order deduplication records continue to consume storage capacity.

## 9. Limits and failure handling

Registration, device approvals, recovery derivation, ledger transfers, and SNS calls enforce independent rate and quota limits. Admission tickets bound registration cost without granting content access. `canister_inspect_message` provides early ingress filtering while method bodies perform full authorization.

After any inter-canister call or external wait, canisters re-read wall-clock time, mutable state, and revision numbers. Clients preserve original operation IDs and parameters for uncertain outcomes, never retrying financial transfers with new timestamps or equating ciphertext upload completion with a committed business operation.

## 10. Governance and operations

Administrative methods require controller or governance authorization. Pre-flight validation queries assist change review. Before upgrading a canister, operators verify schema compatibility, drain in-flight calls, and take snapshots; `dmsg_cose` performs unbounded cross-canister vetKD calls and must be stopped before upgrade.

Execution pruning, unresolved payout reconciliation, directory refresh, membership cleanup, and wallet cycle top-ups each expose dedicated maintenance entry points. See each canister's `README.md` for operational procedures.

## 11. Validation boundaries

Public source code maps directly across `src/dmsg_types`, `src/dmsg_protocol`, `src/dmsg_runtime`, canister crates, `src/dmsg_client`, `src/dmsg_mobile`, `src/dmsg_agent`, `src/dmsg_cli`, `src/dmsg_desktop`, `src/dmsg_ios`, `src/dmsg_android`, `src/dmsg_connect`, and `src/dmsg_frontend`.

[Integration tests](../tests/dmsg_integration/README.md), [client vectors](../tests/vectors/client/README.md), [Agent vectors](../tests/vectors/agent-protocols/README.md), [PQMail/1 vectors](../tests/vectors/pqmail-v1/), and the [security audit report](../DMSG_SECURITY_AUDIT_REPORT.md) each verify their documented scope. Local PocketIC runs, mock ledgers, and software key substitutes complement—rather than replace—device hardware, mainnet, and signed-release checks.

## 12. Further reading

- [Canisters](dmsg_canisters.md): canister responsibilities, interfaces, and upgrades.
- [Encryption](dmsg_encryption.md): post-quantum keys, local protection, and recovery boundaries.
- [Encrypted Email](dmsg_email.md): `dmsg-email/1`, `PQMail/1`, external SMTP, and Screener isolation.
- [Protocols](protocol/README.md): signatures, cloud sync, devices, commerce, and Agent contracts.
- [Client core](../src/dmsg_client/README.md), [Mobile core](../src/dmsg_mobile/README.md): shared Rust core implementation.
