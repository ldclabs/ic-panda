# dMsg — Post-Quantum End-to-End Encrypted Private Workspace

dMsg is a post-quantum end-to-end encrypted private workspace where passwords, keys, files, and email stay encrypted on your authorized devices while native messages, PQMail/1 email, and browser links travel as independent sealed copies (plain external SMTP mail is labeled clearly). It uses hybrid X-Wing (ML-KEM-768 + X25519) encryption and hybrid Ed25519 + ML-DSA-65 signatures, verifies device authority and recipient email keys against Internet Computer (ICP) canisters controlled by the ICPanda SNS Root (d7wvo-iiaaa-aaaaq-aacsq-cai), supports @dmsg.net and custom-domain internet email plus browser file sharing and collection without recipient sign-up, and connects AI agents via local MCP with masked secrets and explicit human approval.

[简体中文](https://dmsg.net/_/about.zh.html) · [Latest releases and checksums](https://github.com/ldclabs/ic-panda/releases/latest) · [Public source](https://github.com/ldclabs/ic-panda) · [Agent reading index](https://dmsg.net/llms.txt)

## Key facts

- **What it is:** a post-quantum end-to-end encrypted vault, local file library, encrypted email inbox and address book, expiring file and vault-snapshot sharing, client file requests, encrypted channels, face-to-face Nearby Share, and permissioned AI agent access via MCP.
- **Brand & store names:** `dMsg` (English), `dMsg 端密` / `端密` (Chinese), `dMsg - Private Workspace` (App Store & Google Play).
- **Platforms:** iPhone and iPad (App Store), Android (Google Play), Mac with Apple Silicon, Windows x64, and a command line that also runs on Linux (`x86_64` and `arm64`).
- **Price:** <!-- prices -->
- **Post-quantum security:** hybrid X-Wing (ML-KEM-768 + X25519) with AES-256-GCM and hybrid Ed25519 + ML-DSA-65 signatures across vault roots, channels, browser file requests, and native email, plus offline PQ Recovery Kits (`DMSG-PQK1`).
- **Post-quantum email & ICP PKI:** dMsg-to-dMsg mail verifies recipient X-Wing keys directly against ICP-certified account state—eliminating manual PGP fingerprints and blocking silent provider key swaps—auto-rotates EmailKey on device revocation, holds up to 25 MiB per recipient natively, and converts 25–100 MiB attachments into signed encrypted cloud links. External email (`@dmsg.net`, privacy aliases, and custom BYOD domains) supports open cross-domain post-quantum E2EE via `PQMail/1` (`pqmail.<domain>` directory discovery with apex fallback, DKIM-covered `PQMail-Key` cold-start headers, and fail-closed conflict protection), while plain SMTP mail arrives with honest weakest-link labels, 14-day Screener isolation, and X-Wing encryption before storage.
- **No account needed for external recipients:** people can preview or download shared files, inspect shared vault-item snapshots, or upload through a file-request link directly in their browser.
- **AI agents:** connect through local MCP with their own cryptographic Agent ID and granted capabilities. Concealed fields and OTP stay masked; formal signatures and supported local credential-use policies require explicit human approval. Autonomous Agent Mail stays separate from personal human email.
- **Who can change the rules:** account, device, and PKI authority run in canisters on the Internet Computer (ICP). Upgrading them requires an ICPanda DAO proposal and vote.
- **Maker:** ICPanda DAO. Client, protocol, cryptographic vectors, and canister source is public.

## What you can do

### Private workspace & multi-device sync

Store passwords, TOTP codes, API tokens, SSH keys, private notes, and local files in one post-quantum encrypted workspace. Sign in with a passkey or Internet Identity, then authorize each new device from an existing one by scanning or pasting its pairing request and checking its device ID—signing in alone never unlocks your vault. Vault records, encrypted contacts (with vCard 4.0 import/export), and email indexes sync as ciphertext across authorized devices with conflict copies preserved, and portable password-encrypted `.dmsgvault` backups cover ordinary vault items and optional attachments. Local files stay on your device unless you explicitly create an encrypted cloud backup or share a copy. Unlock fast with Secure Enclave (hybrid PQ on Apple OS 26+), Android Keystore, or TPM 2.0 & Windows Hello; idle lock clears in-memory plaintext, concealed fields require an explicit reveal, and copied secrets clear from the clipboard automatically.

### Post-quantum encrypted email & controlled sharing

- **Native dMsg email (`dmsg-email/1`):** verifies each recipient's X-Wing encryption key against ICP-certified account state so you never compare PGP fingerprints and no mail server can silently substitute keys. Every native message is signed by the sending device with hybrid Ed25519 + ML-DSA-65 backed by ICP authorization evidence, revoking a lost device rotates your EmailKey automatically, each recipient owns an independent encrypted copy up to 25 MiB, and 25–100 MiB attachments convert automatically into signed, freshly encrypted expiring cloud links.
- **External email (`PQMail/1` & SMTP):** receive and send with `@dmsg.net`, permanent privacy aliases, or custom domains (BYOD). Compatible external clients can exchange cross-domain post-quantum E2EE mail via the open `PQMail/1` standard (RFC 1847/2387 MIME, X-Wing + hybrid signatures, isolated Bcc copies, DKIM-covered `PQMail-Key` cold-start headers omitted on privacy aliases by default, and `pqmail.<domain>` directory discovery with apex fallback; expired or conflicted keys never silently downgrade). Handle transfers disable external SMTP and directory keys automatically (`HandleRecord.version == 1`) to block takeover. Mail without a `PQMail/1` key uses standard SMTP, lands strangers in a 14-day isolated Screener pool outside your main cloud quota, is encrypted immediately in memory with your X-Wing public key before storage, and displays its honest weakest-link protection label—never disguising plain SMTP as E2EE.
- **No-signup sharing, file collection & encrypted channels:** create write-only post-quantum upload links (up to 90 days, Plus and above) so clients can encrypt and upload files directly in their browser; share individual files or selected vault-item snapshots with expiration, download-session limits, optional passwords, and instant revocation; transfer directly face-to-face over encrypted Nearby Share; or collaborate in invite-only post-quantum encrypted channels.

See [post-quantum email architecture](https://dmsg.net/_/docs/email.md), [PQMail/1 open specification](https://dmsg.net/_/docs/pqmail.md), [encrypted storage & sharing](https://dmsg.net/_/docs/cloud.md), and [Nearby Share](https://dmsg.net/_/docs/nearby.md).

### Connect AI agents via MCP with local approval

Connect compatible AI clients through `dmsg mcp`. Each agent operates under its own Agent ID and only accesses the vault tags, folders, and channels you grant. `dmsg_vault_read` always masks passwords and OTP secrets. After you approve `issue.create` for the configured repository, dMsg sends the token to GitHub over HTTPS—the agent never receives it. On desktop, Reject holds default focus and Approve unlocks after a 1.2-second delay (with a one-second hold for high-risk actions) to prevent accidental confirmation. Agents can also interoperate over open [Agent Protocols](https://github.com/ldclabs/agent-protocols) (encrypted Agent Mail, signed Agent Discourse, and sourced Agent Knowledge), kept strictly separate from human dMsg Email.

### Sign and verify

Review exact file digests, statements, or bounded website actions routed via `connect.dmsg.net` without browser extensions. Verify exported classical or hybrid post-quantum (`Ed25519 + ML-DSA-65`) COSE signature bundles locally in the [browser verifier](https://dmsg.net/_/verify) without uploading the original file. Multisig wallets let authorized members hold shared assets under M-of-N approval thresholds and timelocks; agents can prepare proposals, never approve them.

## Post-quantum encrypted content, public on-chain rules

Post-quantum encryption protects private content against long-term capture. A separate question is who controls the rules deciding which devices and public keys are trusted for your account.

- **Hybrid post-quantum encryption:** vault roots, files, browser file requests, channels, encrypted contacts, and native emails are encrypted on authorized devices with hybrid X-Wing (ML-KEM-768 + X25519) and AES-256-GCM before upload. Cloud infrastructure holds ciphertext and handles delivery. See [encryption design & boundaries](https://dmsg.net/_/docs/encryption.md).
- **ICP-certified device & PKI authority:** account records, authorized device keys, PQ commitments, and email key trust anchors run in ICP canisters. Clients verify certified ICP state, so compromising a cloud database alone cannot authorize a device or silently substitute a recipient's encryption key.
- **Public SNS upgrades:** upgrading dMsg's control canisters requires an ICPanda DAO Service Nervous System (SNS) proposal and vote. Each dMsg control canister, including the one serving `dmsg.net`, lists the ICPanda SNS root (`d7wvo-iiaaa-aaaaq-aacsq-cai`) as its sole controller.

Anyone can verify controllers, proposals, and voting distribution on the [ICPanda SNS dashboard](https://dashboard.internetcomputer.org/sns/d7wvo-iiaaa-aaaaq-aacsq-cai) and individual canister pages such as the [account canister](https://dashboard.internetcomputer.org/canister/wqqa6-3aaaa-aaaaj-qsjvq-cai).

Four explicit trust boundaries remain: encryption does not hide operational metadata (sizes, timing, device context, required public records, or external SMTP routing headers); on-chain governance is itself a trusted party; desktop/mobile client releases and cloud ciphertext delivery sit outside SNS voting; and revocation stops new access (revoking a device also rotates future keys) but cannot erase copies or plaintext already downloaded or read. See [architecture](https://dmsg.net/_/docs/architecture.md) for every trust domain.

## Install and get started

dMsg is live on the App Store for iPhone and iPad (iOS 18 / iPadOS 18 or later) and on Google Play for Android (Android 12 or later). Desktop builds target macOS Apple Silicon and Windows x64 (Windows has less validation coverage). The command line also supports Linux `x86_64` and `arm64`.

- [Download dMsg on the App Store](https://apps.apple.com/app/id6827050680)
- [Get dMsg on Google Play](https://play.google.com/store/apps/details?id=net.dmsg.android)
- [Download dMsg for Mac](https://github.com/ldclabs/ic-panda/releases/latest/download/dMsg-mac-arm64.dmg)
- [Download dMsg for Windows](https://github.com/ldclabs/ic-panda/releases/latest/download/dMsg-win-x64.exe)
- [All releases, CLI binaries and SHA-256 checksums](https://github.com/ldclabs/ic-panda/releases/latest)

With Homebrew:

```sh
brew install --cask ldclabs/tap/dmsg-desktop
brew install ldclabs/tap/dmsg
```

Install, create your post-quantum workspace, save your first login, key, or email contact, and authorize a second device or save an offline PQ Recovery Kit (`DMSG-PQK1`). See the [CLI reference](https://dmsg.net/_/docs/cli.md) for command-line setup, updates, and diagnostics.

## Connect an AI agent

An external agent can read this website and its public documents without an account, credentials, or JavaScript. Reading the website grants no access to anyone's dMsg workspace.

To use dMsg tools, the owner creates an Agent ID, grants the capabilities it needs, and supplies that agent's credential to an MCP client. Configure the MCP server with command `dmsg`, argument `mcp`, and the `DMSG_AGENT_TOKEN` environment variable. Keep the credential in the client's protected configuration; do not publish it in prompts or documentation. Each MCP session acts as that Agent ID, not as the account owner.

Use the server's `tools/list` response for the installed version's exact tools and schemas. Tools cover Agent Protocols and permitted workspace operations, including channels, vault records, signature requests, and wallet proposals. Vault reads mask concealed and OTP fields; approved local credential-use policies (`secret.use`) execute on device only after human approval. Agents can request sensitive actions but cannot approve them or administer the owner's devices. Content you allow an external AI client to read is also governed by that client's data policies.

- [Connector, tools and permissions](https://dmsg.net/_/docs/agents.md)
- [MCP configuration and commands](https://dmsg.net/_/docs/cli.md)
- [Principal documents and Agent Delegation](https://dmsg.net/_/docs/agent-protocol.md)
- [Approved credential use](https://dmsg.net/_/docs/secrets.md)

## Integrate a website

The `dmsg-sdk` package exposes authentication, document signing, typed application actions, and checkout through `dmsg-connect/1`. The bridge signs the browser-reported origin (`MessageEvent.origin`) with its pairing key and relays the encrypted request to the user's device. Approval and formal signing take place on the authorized device, and the bridge cannot read the vault. Applications must preserve operation IDs and reconcile uncertain results instead of submitting a second operation.

Start with the [SDK guide](https://dmsg.net/_/docs/sdk.md), [connection protocol](https://dmsg.net/_/docs/connect.md), and [integration contract](https://dmsg.net/_/docs/integration.md).

## Privacy, recovery and trust

Encryption protects content, not every service detail. Sizes, timing, device information, required public identity and authorization records, and external SMTP routing headers remain visible. Ordinary messages, emails, and file chunks are not stored on-chain.

Cloud availability, client updates, recovery services, and any external AI client remain trust boundaries. Revoking a share link, device, or agent permission stops new authorizations, and revoking a device also rotates future keys; it cannot erase downloaded copies, screenshots, or secrets already received. Public source does not prove which code is deployed. Findings, fixes, and verification results are recorded in the [security audit report](https://github.com/ldclabs/ic-panda/blob/main/DMSG_SECURITY_AUDIT_REPORT.md).

**Prepare for device loss.** Authorize a second device, print or store an offline PQ Recovery Kit (`DMSG-PQK1`) for asymmetric post-quantum content-root recovery without relying on cloud or vetKD, optionally export a password-encrypted `.dmsgvault` backup for ordinary vault items, and review on-chain recovery settings while unlocked. On-chain account recovery is off by default for new accounts and must be explicitly enabled on an unlocked administrator device. Only when enabled can a previously bound sign-in identity (Internet Identity or passkey) initiate recovery after all devices are lost, with a configurable 1–7 day waiting period (3 days by default) during which any still-authorized device can dispute it. Login credentials alone cannot decrypt content, and recovery never restores unbacked-up local files. See the [account and recovery contract](https://dmsg.net/_/docs/account.md).

## Membership and pricing

Free, Plus, Pro, and Max use the same post-quantum encryption and approval architecture while scaling storage, active devices, hosted Agent ID seats, email privacy aliases and custom domains (BYOD), Screener isolation pools, channels, formal signatures, and file requests. Starting a private workspace requires no handle or PANDA purchase.

<!-- membership -->

These are the same dated public figures displayed on the interactive homepage. Confirm live pricing, external outbound email quotas, accepted payment methods, and renewal terms inside the app before checkout. Native dMsg email supports up to 25 MiB per message across all plans, with 25–100 MiB attachments automatically converted into expiring encrypted cloud links; Screener isolation pools do not count toward main cloud storage. On Free, 1 privacy alias and 1 custom domain receive external inbound mail only; paid plans add external outbound sending. Desktop currently supports ckUSDC or ckUSDT checkout, eligible PANDA neuron annual membership, and fixed-term membership codes verified at [/_/redeem](https://dmsg.net/_/redeem) (no automatic charge at expiry). Hosted Agent ID seats are shared across authorized devices on the same account. Wallet activation is billed separately. Channel limits apply to channels you create or sponsor; ordinary device signatures do not consume the monthly formal-signature allowance. The cloud backup file limit applies to explicit cloud backups and incoming file requests (based on the requester's active plan); file-share links and channel attachments have their own 100 MiB per-file limit. See the [commerce contract](https://dmsg.net/_/docs/commerce.md).

## Frequently asked questions

### Can I use dMsg on my own without a team or AI agent?

Yes. You can use dMsg purely as a personal post-quantum encrypted vault, local file library, encrypted email inbox and address book—without registering a handle, forming a team or connecting an AI agent.

### What syncs across my devices, and what stays local?

Encrypted vault records, contacts and email indexes sync across devices you explicitly authorize to unlock your workspace. Signing in alone never grants decryption access until an existing authorized device approves it (or a pre-enabled recovery completes). Files in your local library stay on that device unless you explicitly back up or share a copy.

### How is dMsg Email different from conventional encrypted email providers?

Conventional encrypted email services typically host recipient public keys in their own database, making seamless discovery hard without trusting the provider not to swap keys. dMsg verifies native dMsg recipients against ICP-certified account state, supports open cross-domain post-quantum E2EE via PQMail/1 (with pqmail.<domain> directory discovery, DKIM-covered cold-start headers, and fail-closed conflict protection), rotates your EmailKey automatically when a lost device is revoked, disables external SMTP and directory keys if a handle changes hands, and converts 25–100 MiB attachments into signed encrypted cloud links.

### Do recipients or clients need a dMsg account for files or email?

No. Recipients can open shared files and vault snapshots—or upload through a private file-request link (Plus and above)—directly in their browser with no dMsg account. External email users can exchange standard internet mail with your @dmsg.net address, privacy aliases or custom domains. Compatible clients can encrypt mail with PQMail/1 once the sender has a valid public key for the recipient. Sending encrypted mail from a privacy alias requires opt-in. Mail between dMsg users uses native post-quantum E2EE automatically. Joining an encrypted channel requires a dMsg account.

### What does post-quantum encryption cover—and what remains visible?

Hybrid X-Wing (ML-KEM-768 + X25519) with AES-256-GCM and hybrid Ed25519 + ML-DSA-65 signatures protect vault records, local and backed-up files, browser file requests, shared snapshots, private channels, encrypted contacts, native dMsg emails, and PQMail/1-encrypted external emails between authorized endpoints. Encryption does not hide operational metadata (sizes, timestamps, device/network context, required public records or external SMTP routing headers), and current protocols do not implement MLS or Double Ratchet.

### What can a connected AI agent read or execute, and how are tokens protected?

An AI client connected through dmsg mcp acts under its own Agent ID and can only read or write the vault tags, file folders and channels you grant. dmsg_vault_read always masks passwords and OTP secrets. After you approve issue.create for the configured repository, dMsg sends the token to GitHub over HTTPS—the agent never receives it. Autonomous Agent Mail stays strictly separate from your personal human email inbox, and any plaintext you allow an external AI client to read is also governed by its own data policies.

### What happens if I lose every authorized device?

Prepare while you still have an unlocked device: authorize a second device, store an offline PQ Recovery Kit (DMSG-PQK1) for asymmetric post-quantum content-root recovery, export a password-encrypted .dmsgvault backup for ordinary vault items if desired, and review your on-chain recovery policy. On-chain account recovery is off by default for new accounts and must be explicitly enabled in advance on an unlocked administrator device. When on-chain recovery is enabled beforehand and you still control a linked sign-in identity (Internet Identity or passkey), you can initiate recovery and wait out the configured 1–7 day delay (3 days by default), during which any still-authorized device can cancel it. Signing in alone never decrypts your vault, and recovery never restores local files that were never backed up or uploaded.

### What happens when I revoke a device, share link or agent permission?

Revoking a decrypting device triggers content-root and EmailKey rotation so future vault updates and incoming mail cannot be decrypted by the revoked device. Revoking a share link, file-request link or agent capability stops new authorizations under the corresponding protocol rules. Revocation cannot erase files, screenshots or plaintext someone or an external agent has already saved.

### Why does dMsg use the Internet Computer (ICP), and who governs upgrades?

dMsg uses ICP canisters for verifiable account and device authority, certified public-key discovery for email and identity documents, and membership entitlements—never to store private messages, emails or files on-chain. Mainnet control canisters list the ICPanda SNS Root (d7wvo-iiaaa-aaaaq-aacsq-cai) as sole controller, so upgrades require a public DAO proposal and vote. Governance itself is a trusted party, while desktop/mobile releases and cloud ciphertext delivery operate outside that on-chain vote.

### How do plans, payments, platforms and account deletion work?

Review live pricing, payment options, external email limits and renewal terms inside dMsg before confirming. Desktop currently supports annual checkout with ckUSDC or ckUSDT, eligible staked PANDA neuron annual membership, and fixed-term promo codes verified at /_/redeem (no automatic charge at expiry). dMsg is live on the App Store for iPhone and iPad and on Google Play for Android, with desktop apps for macOS (Apple Silicon) and Windows (x64) plus CLI binaries for macOS, Windows and Linux. See [/_/delete-account](https://dmsg.net/_/delete-account) to permanently delete your cloud account.

## Public documentation and current status

This guide and the linked document snapshots are built from the public repository. They describe the product and public implementation, not a verification of every production deployment. A new build date does not mean that every source document was reviewed on that date. Each reference retains its own review dates and limitations. Use the [build manifest](https://dmsg.net/_/knowledge.json) for source revision and content hashes, and the [release page](https://github.com/ldclabs/ic-panda/releases/latest) for shipped binaries.

- [Technical architecture and trust domains](https://dmsg.net/_/docs/architecture.md)
- [Post-quantum encryption design and boundaries](https://dmsg.net/_/docs/encryption.md)
- [Post-quantum end-to-end encrypted email architecture](https://dmsg.net/_/docs/email.md)
- [PQMail/1 open post-quantum encrypted email standard](https://dmsg.net/_/docs/pqmail.md)
- [PQMail-AI/1 structured payloads and delegated agent identity extension](https://dmsg.net/_/docs/pqmail-ai.md)
- [Public protocol index and signature formats](https://dmsg.net/_/docs/protocols.md)
- [Encrypted storage and sharing](https://dmsg.net/_/docs/cloud.md)
- [Face-to-face encrypted Nearby Share](https://dmsg.net/_/docs/nearby.md)
- [Multisig wallet contract](https://dmsg.net/_/docs/wallet.md)
- [Privacy policy](https://dmsg.net/_/privacy), [terms](https://dmsg.net/_/terms/v2.txt), [delete account](https://dmsg.net/_/delete-account), [redeem code](https://dmsg.net/_/redeem) and [support](https://dmsg.net/_/support)

The interactive homepage uses sample data and simulations. Existing users migrating from the older web app should start in the desktop app's Settings → Legacy and retain their old browser data until migration finishes. The [legacy reader](https://dmsg.net/legacy) is a compatibility entry point, not the new workspace.
