# dMsg Documentation

English | [简体中文](README_zh.md)

dMsg is an ICPanda DAO product for post-quantum, end-to-end encrypted personal storage and private collaboration between people and AI agents. Across macOS, Windows, Linux, iOS, iPadOS, and Android, dMsg brings together an encrypted vault, encrypted files and versioned snapshots, post-quantum encrypted email and contacts, file sharing and file requests, Nearby Share, encrypted team channels, governed local MCP access for AI tools, and ICP-certified document and action signatures.

Start with the [product overview and downloads](../README.md#-dmsg--private-collaboration), then choose a guide or specification below.

## Guides for Users & Developers

| Topic | Guide |
| --- | --- |
| Install & releases | [Latest releases](https://github.com/ldclabs/ic-panda/releases/latest) · [Release scripts](../scripts/dmsg/README.md) |
| Architecture & capacity | [English](dmsg_architecture.md) · [简体中文](dmsg_architecture_zh.md) |
| Encryption & recovery model | [English](dmsg_encryption.md) · [简体中文](dmsg_encryption_zh.md) |
| Post-quantum encrypted email | [English](dmsg_email.md) · [简体中文](dmsg_email_zh.md) |
| Credentials, file references & developer workflows | [Tutorial (简体中文)](dmsg_secrets_tutorial_zh.md) · [Secrets contract](protocol/secrets.md) |
| Desktop & mobile clients | [Desktop](../src/dmsg_desktop/README.md) · [iOS](../src/dmsg_ios/README.md) · [Android](../src/dmsg_android/README.md) |
| CLI, daemon & MCP | [CLI & daemon](../src/dmsg_cli/README.md) · [Agent connector](../src/dmsg_agent/README.md) |
| Reusable Rust core | [dmsg_client](../src/dmsg_client/README.md) · [dmsg_mobile](../src/dmsg_mobile/README.md) |
| Web & app integration | [dmsg-sdk](../packages/dmsg-sdk/README.md) · [Account adapter example](../examples/dmsg-account-product/README.md) · [Connect bridge](../src/dmsg_connect/README.md) |
| Multisig wallets (existing holders) | [Product scope](dMsg_wallet.md) · [Public contract](protocol/wallet.md) |

## On-Chain Canisters & Open Protocol Specifications

| Topic | Documentation |
| --- | --- |
| Canister roles, upgrades & verification | [English](dmsg_canisters.md) · [简体中文](dmsg_canisters_zh.md) |
| Protocol index, signatures & receipts | [English](protocol/README.md) · [简体中文](protocol/README_zh.md) |
| Accounts, devices & post-quantum roots | [English](protocol/account_root.md) · [简体中文](protocol/account_root_zh.md) |
| PQMail/1 open email standard | [Core](protocol/pqmail-v1.md) · [Profile B](protocol/pqmail-profile-b-v1.md) · [Profile C](protocol/pqmail-profile-c-v1.md) · [AI Profile](protocol/pqmail-ai-v1.md) |
| Offline vault backup | [`.dmsgvault` format and import boundaries](protocol/vault_backup.md) |
| Mobile & Android platform contracts | [Mobile (中文)](protocol/mobile_zh.md) · [Android services (中文)](protocol/android_zh.md) · [Google Play (中文)](protocol/google_play_zh.md) · [Notifications (中文)](protocol/notifications_zh.md) |
| Passkeys & login | [Browser login](protocol/login-v1.md) · [Passkey contract (中文)](protocol/passkey-v1_zh.md) |

The [protocol index](protocol/README.md#protocol-map) also covers cloud sync and presigned transfers, shared channels, device pairing and transfer, Nearby Share, `dmsg-connect/1`, third-party app integration, commerce and subscriptions, Agent Protocols (`v0.15.0`), and Mail events. Each canister's `README.md` documents its detailed limits and cycle benchmarks, while Candid definitions and shared test vectors specify the executable wire contract.

## Current Platform & Capability Summary

- **Clients & runtime**: Desktop, CLI, and MCP share a local Rust daemon. iOS, iPadOS, and Android reuse the Rust core directly via UniFFI. Android is distributed via Google Play (`gms` flavor) and as a Google-free direct APK / F-Droid build (`none` flavor). Web applications integrate through `dmsg-connect/1` without a browser extension.
- **Post-quantum cryptography**: Accounts, devices, files, channels, email, file requests, MCP events, and web-bridge traffic use hybrid post-quantum cryptography (`X-Wing` = `ML-KEM-768 + X25519` for encryption and `Ed25519 + ML-DSA-65` for hybrid attestations), backed by on-chain certified key commitments (`pq/<account>`) and optional offline `DMSG-PQK1` recovery kits.
- **Encrypted email & contacts**: Native end-to-end encrypted email (`dmsg-email/1`), cross-domain open `PQMail/1`, external SMTP interop (inbound messages sealed to the recipient's certified X-Wing key at the edge), privacy aliases, BYOD custom domains, Screener isolation, and encrypted contacts.
- **Subscriptions & billing**: Membership plans (`Free`, `Plus`, `Pro`, `Max`) and storage add-ons are settled via Apple App Store, Google Play, Stripe, `ckUSDC`, `ckUSDT`, `PANDA`, and promotional redemption codes.
- **Multisig wallets**: Removed from membership benefits and default navigation (planned to return as an optional user-installed plugin). Existing wallet holders retain full access across the desktop sidebar, `dmsg://wallet/...`, CLI, and on-chain canisters.
- **Security audit & test vectors**: See the [security audit report](../DMSG_SECURITY_AUDIT_REPORT.md), [integration tests](../tests/dmsg_integration/README.md), [client vectors](../tests/vectors/client/README.md), [Agent vectors](../tests/vectors/agent-protocols/README.md), and [PQMail/1 vectors](../tests/vectors/pqmail-v1/).

## Migration, Verification & Historical Records

| Topic | Documentation |
| --- | --- |
| Legacy data & migration | [Personal archives](protocol/legacy_archive.md) · [Freeze evidence](protocol/legacy_freeze.md) · [Read-only inventory](legacy_inventory.md) |
| Passkey verification guide | [Validation guide (中文)](passkey-validation_zh.md) |
| Archived design & investigation records | [Statement v3 rationale](../archived/docs/statement-v3-design.md) · [Desktop design record (中文)](../archived/docs/dmsg_desktop_design_zh.md) · [2026-10-22 unlock/performance investigation (中文)](../archived/docs/dmsg_desktop_performance_zh.md) |

Most topics have English (`name.md`) and Simplified Chinese (`name_zh.md`) counterparts with a language switch at the top. Tutorials, some mobile platform contracts, and maintainer verification guides are currently published in one language, and both languages share the same machine-readable CDDL schemas.
