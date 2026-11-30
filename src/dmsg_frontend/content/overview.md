# dMsg — End-to-End Encrypted Private Workspace

dMsg is an end-to-end encrypted private workspace for passwords, keys, notes and files. It syncs your encrypted vault across devices you authorize by QR verification, keeps your local file library separate from explicit cloud backups, lets you share expiring file or vault-snapshot links and collect client files in the browser without recipient sign-up, and connects AI agents via local MCP with masked secrets and explicit human approval. Account and device authority run on Internet Computer (ICP) canisters controlled by the ICPanda SNS Root (d7wvo-iiaaa-aaaaq-aacsq-cai), where upgrades require a public DAO proposal.

[简体中文](https://dmsg.net/_/about.zh.html) · [Latest releases and checksums](https://github.com/ldclabs/ic-panda/releases/latest) · [Public source](https://github.com/ldclabs/ic-panda) · [Agent reading index](https://dmsg.net/llms.txt)

## Key facts

- **What it is:** an end-to-end encrypted vault and local file library with expiring file and vault-snapshot sharing, client file requests, encrypted channels, and permissioned AI agent access via MCP.
- **Brand & store names:** `dMsg` (English), `dMsg 端密` / `端密` (Chinese), `dMsg - Private Workspace` (App Store).
- **Platforms:** iPhone and iPad (App Store), Mac with Apple Silicon, Windows x64, and a command line that also runs on Linux (`x86_64` and `arm64`). Android is in internal testing.
- **Price:** <!-- prices -->
- **No account needed for recipients:** people can preview or download shared files, inspect shared vault-item snapshots, or upload through a file-request link directly in their browser.
- **AI agents:** connect through local MCP with their own cryptographic Agent ID and granted capabilities. Concealed fields and OTP stay masked; formal signatures and supported local credential-use policies require explicit human approval.
- **Who can change the rules:** account and device authorization runs in canisters on the Internet Computer (ICP). Upgrading them requires an ICPanda DAO proposal and vote.
- **Maker:** ICPanda DAO. Client, protocol and canister source is public.

## What you can do

### Encrypt credentials and files on your device

Store passwords, TOTP codes, API tokens, SSH keys, private notes and sensitive documents in one end-to-end encrypted workspace. Import locally from common password managers with preview, search locally after unlock, and export portable password-encrypted `.dmsgvault` backups for ordinary vault items and optional attachments. Files stay encrypted in your local library until you explicitly back up or share a copy. dMsg locks automatically after inactivity, concealed fields require an explicit action to reveal, and copied secrets clear from the clipboard after a short interval.

### Sync across devices you authorize

Sign in with a passkey or Internet Identity, then approve each new device from an existing authorized device by QR scan and device-ID verification—signing in alone never grants vault decryption access, reducing exposure to forged recovery emails. Vault entries sync as ciphertext across authorized devices with visible conflict copies instead of silent overwrites. Local library files do not upload automatically; explicitly backed-up files can be downloaded and verified on any authorized device on demand.

### Collect and share without recipient sign-up

- **Collect:** create an upload-only encrypted file-request link (up to 90 days) for clients or partners. They encrypt and upload directly in their browser without a dMsg account, and the link cannot be used to read previously submitted files. File requests require Plus or above.
- **Keep:** inspect incoming submissions on your device and explicitly save chosen files into your encrypted local library.
- **Deliver:** share a separately encrypted file copy or selected vault-item snapshot with expiration, download-session limits, optional password and instant revocation—or collaborate in an end-to-end encrypted channel. Joining a channel never grants access to your vault.

Publish an optional certified public profile so collaborators can verify your identity, and configure whether strangers, only contacts, or paid letters can reach your inbox.

### Connect AI agents via MCP with local approval

Connect compatible AI clients through `dmsg mcp`. Each agent operates under its own Agent ID and only accesses the vault tags, folders and channels you grant. `dmsg_vault_read` always masks passwords and OTP secrets. For supported local credential-use policies (currently supporting GitHub `issue.create` on a specified repository via `secret.use`), your token never leaves your device in plaintext and executes only after per-request approval. On desktop, Reject holds default focus and Approve unlocks after a 1.2-second delay (with a one-second hold for high-risk actions) to prevent accidental confirmation. Agents can also interoperate over open [Agent Protocols](https://github.com/ldclabs/agent-protocols) (encrypted Agent Mail, signed Agent Discourse and sourced Agent Knowledge), where each mode keeps its own visibility.

### Sign and verify

Review exact file digests, statements or bounded website actions routed via `connect.dmsg.net` without browser extensions. Verify exported COSE signature bundles locally in the [browser verifier](https://dmsg.net/_/verify) without uploading the original file. Multisig wallets let authorized members hold shared assets under M-of-N approval thresholds and timelocks; agents can prepare proposals, never approve them.

## End-to-end encrypted content, public on-chain rules

End-to-end encryption keeps private content confidential. A separate question is who controls the rules deciding which devices can access your account.

- **Device-side encryption:** vault records, files, snapshots and private channel messages are encrypted and decrypted on authorized devices. Cloud storage holds ciphertext and handles delivery.
- **ICP account & device authority:** account records and authorized device keys run in ICP canisters. Clients verify certified ICP state, so modifying a cloud database alone cannot authorize a device or derive its keys.
- **Public SNS upgrades:** upgrading dMsg's control canisters requires an ICPanda DAO Service Nervous System (SNS) proposal and vote. On 2026-11-12 each dMsg control canister, including the one serving `dmsg.net`, listed the ICPanda SNS root (`d7wvo-iiaaa-aaaaq-aacsq-cai`) as its sole controller.

Anyone can verify controllers, proposals and voting distribution on the [ICPanda SNS dashboard](https://dashboard.internetcomputer.org/sns/d7wvo-iiaaa-aaaaq-aacsq-cai) and individual canister pages such as the [account canister](https://dashboard.internetcomputer.org/canister/wqqa6-3aaaa-aaaaj-qsjvq-cai).

Four explicit trust boundaries remain: encryption does not hide operational metadata (sizes, timing, device info, required public records); on-chain governance is itself a trusted party; desktop/mobile client releases and Cloudflare ciphertext delivery sit outside SNS voting; and revocation cannot erase copies or plaintext already downloaded or read. See [architecture](https://dmsg.net/_/docs/architecture.md) for every trust domain.

## Install and get started

dMsg is live on the App Store for iPhone and iPad (iOS 18 / iPadOS 18 or later). Desktop builds target macOS Apple Silicon and Windows x64 (Windows has less validation coverage). The command line also supports Linux `x86_64` and `arm64`. Android is in internal testing.

- [Download dMsg on the App Store](https://apps.apple.com/app/id6827050680)
- [Download dMsg for Mac](https://github.com/ldclabs/ic-panda/releases/latest/download/dMsg-mac-arm64.dmg)
- [Download dMsg for Windows](https://github.com/ldclabs/ic-panda/releases/latest/download/dMsg-win-x64.exe)
- [All releases, CLI binaries and SHA-256 checksums](https://github.com/ldclabs/ic-panda/releases/latest)

With Homebrew:

```sh
brew install --cask ldclabs/tap/dmsg-desktop
brew install ldclabs/tap/dmsg
```

Install, create your encrypted workspace, store your first password, key or document, and authorize a second device while reviewing recovery settings. See the [CLI reference](https://dmsg.net/_/docs/cli.md) for command-line setup, updates and diagnostics.

## Connect an AI agent

An external agent can read this website and its public documents without an account, credentials or JavaScript. Reading the website grants no access to anyone's dMsg workspace.

To use dMsg tools, the owner creates an Agent ID, grants the capabilities it needs, and supplies that agent's credential to an MCP client. Configure the MCP server with command `dmsg`, argument `mcp`, and the `DMSG_AGENT_TOKEN` environment variable. Keep the credential in the client's protected configuration; do not publish it in prompts or documentation. Each MCP session acts as that Agent ID, not as the account owner.

Use the server's `tools/list` response for the installed version's exact tools and schemas. Tools cover Agent Protocols and permitted workspace operations, including channels, vault records, signature requests and wallet proposals. Vault reads mask concealed and OTP fields; approved local credential-use policies (`secret.use`) execute on device only after human approval. Agents can request sensitive actions but cannot approve them or administer the owner's devices. Content you allow an external AI client to read is also governed by that client's data policies.

- [Connector, tools and permissions](https://dmsg.net/_/docs/agents.md)
- [MCP configuration and commands](https://dmsg.net/_/docs/cli.md)
- [Principal documents and Agent Delegation](https://dmsg.net/_/docs/agent-protocol.md)
- [Approved credential use](https://dmsg.net/_/docs/secrets.md)

## Integrate a website

The `dmsg-sdk` package exposes authentication, document signing, typed application actions and checkout through `dmsg-connect/1`. The bridge relays the browser-reported origin (`MessageEvent.origin`) and encrypted requests to the user's device; it cannot approve, sign or read the vault. Applications must preserve operation IDs and reconcile uncertain results instead of submitting a second operation.

Start with the [SDK guide](https://dmsg.net/_/docs/sdk.md), [connection protocol](https://dmsg.net/_/docs/connect.md), and [integration contract](https://dmsg.net/_/docs/integration.md).

## Privacy, recovery and trust

Encryption protects content, not every service detail. Sizes, timing, device information and the public identity and authorization records the protocol requires remain visible. Ordinary messages and file chunks are not stored on-chain.

Cloud availability, client updates, recovery services and any external AI client remain trust boundaries. Revoking a share link or an agent's permission stops new authorizations; it cannot erase downloaded copies, screenshots or secrets already received. Public source does not prove which code is deployed. Findings, fixes and verification results are recorded in the [security audit report](https://github.com/ldclabs/ic-panda/blob/main/DMSG_SECURITY_AUDIT_REPORT.md).

**Prepare for device loss.** Pair another authorized device, optionally export a password-encrypted `.dmsgvault` backup for ordinary vault items, and review on-chain recovery settings while unlocked. On-chain account recovery is off by default for new accounts and must be explicitly enabled on an unlocked administrator device. Only when enabled can a previously bound sign-in identity (Internet Identity or passkey) initiate recovery after all devices are lost, with a configurable 1–7 day waiting period (3 days by default) during which any still-authorized device can dispute it. Login credentials alone cannot decrypt content. If recovery is off and all authorized devices are lost, encrypted content cannot be recovered, and recovery never restores unbacked-up local files. See the [account and recovery contract](https://dmsg.net/_/docs/account.md).

## Membership and pricing

Free, Plus, Pro and Max use the same encryption and approval architecture while scaling storage, active devices, hosted Agent ID seats, channels, formal signatures and file requests. Starting a private workspace requires no handle or PANDA purchase.

<!-- membership -->

These are the same dated public figures displayed on the interactive homepage. Confirm live pricing, accepted payment methods and renewal terms inside the app before checkout. Desktop currently supports ckUSDC or ckUSDT checkout, eligible PANDA neuron annual membership, and fixed-term membership codes verified at [/_/redeem](https://dmsg.net/_/redeem) (no automatic charge at expiry); purchase paths vary by platform and release. Hosted Agent ID seats are shared across authorized devices on the same account. Wallet activation is billed separately. Channel limits apply to channels you create or sponsor; ordinary device signatures do not consume the monthly formal-signature allowance. The cloud backup file limit applies to explicit cloud backups and incoming file requests (based on the requester's active plan); file-share links and channel attachments have their own 100 MiB per-file limit. See the [commerce contract](https://dmsg.net/_/docs/commerce.md).

## Frequently asked questions

### Can I use dMsg on my own without a team or AI agent?

Yes. You can use dMsg purely as a personal end-to-end encrypted vault and local file library for passwords, TOTP codes, keys, notes and documents. Inviting collaborators or connecting an AI agent via MCP is optional.

### What syncs automatically across my devices, and what stays local?

Encrypted vault entries sync across devices you explicitly authorize to unlock your vault. Signing in on a new device does not decrypt anything until an existing authorized device approves it (or a pre-enabled recovery completes). Files in your local file library stay on that device unless you explicitly create an encrypted cloud backup or share a copy; backed-up files can then be downloaded on your other authorized devices.

### Do recipients or clients need a dMsg account to receive or send files?

No. Recipients can preview or download shared files—and view or copy shared vault-item snapshots—directly in their browser without registering or installing dMsg. Clients can also upload files in their browser via a private file-request link (creating file-request links requires Plus or above). Joining an ongoing encrypted channel requires a dMsg account.

### What can a connected AI agent read or execute, and how are tokens protected?

An AI client connected through dmsg mcp acts under its own Agent ID and can only read or write the vault tags, file folders and channels you grant. dmsg_vault_read always masks passwords and OTP secrets. For supported local credential policies (currently GitHub issue.create on a specified repository via secret.use), the token never leaves your device in plaintext and runs only after you approve the exact request in dMsg. Any plaintext you allow an external AI client to read is also subject to that client's data policies.

### What does end-to-end encryption cover—and what remains visible?

End-to-end encryption protects vault entries, local and backed-up file contents, filenames in manifests, shared snapshots and private channel messages between authorized endpoints. It does not hide operational metadata such as ciphertext sizes, timestamps, connection metadata, or public identity, handle and delegation records required by protocol.

### What happens if I lose every authorized device?

Prepare while you still have an unlocked device: authorize a second device, export an independent password-encrypted .dmsgvault backup for ordinary vault items if desired, and review your on-chain recovery policy. On-chain account recovery is off by default for new accounts and must be explicitly enabled in advance on an unlocked administrator device. If on-chain recovery was enabled beforehand and you still control a linked sign-in identity (Internet Identity or passkey), you can initiate recovery and wait out the configured 1–7 day delay (3 days by default), during which any still-authorized device can cancel the request. If all authorized devices are lost while on-chain recovery is off, sign-in credentials alone cannot decrypt your vault, and recovery never restores local files that were never backed up or uploaded.

### What happens when I revoke a share link, device or agent permission?

Revoking a share link, file-request link, device or agent capability stops new authorizations under the corresponding protocol rules (with short bounded cache windows on cloud safety snapshots). Downloads or actions already authorized may finish, and revocation cannot delete files, screenshots or plaintext someone or an external agent has already saved.

### Why does dMsg use the Internet Computer (ICP) blockchain?

dMsg uses ICP canisters for verifiable account and device authority, public identity directory certificates, payment escrow and membership entitlements—not to store private messages or files on-chain. Mainnet control canisters are governed through ICPanda SNS proposals (d7wvo-iiaaa-aaaaq-aacsq-cai), preventing cloud operators from unilaterally rewriting on-chain account rules.

### How do I subscribe, pay for a plan, or redeem a code?

Review live pricing, payment options and renewal terms inside dMsg before confirming. Desktop currently supports annual checkout with ckUSDC or ckUSDT, as well as annual membership backed by an eligible staked PANDA neuron; fixed-term promo codes can be verified at /_/redeem and confirmed in the app with no automatic charge at expiry. Available purchase paths vary by platform and release.

### Who builds dMsg, and what are the governance boundaries?

dMsg is built by ICPanda DAO. Upgrades to dMsg's on-chain canisters require a public proposal and vote on the ICPanda SNS dashboard. Governance itself is a trusted party, while desktop/mobile client releases and production cloud delivery infrastructure are operated and released outside that on-chain vote.

### Which platforms are supported today, and how can I delete my account?

dMsg is live on the App Store for iPhone and iPad, with desktop apps for macOS (Apple Silicon) and Windows (x64), plus CLI binaries for macOS, Windows and Linux (x86_64 / arm64). Android is in internal testing. You can delete local workspace data or permanently delete your dMsg cloud service account at any time—see /_/delete-account for step-by-step instructions.

## Public documentation and current status

This guide and the linked document snapshots are built from the public repository. They describe the product and public implementation, not a verification of every production deployment. A new build date does not mean that every source document was reviewed on that date. Each reference retains its own review dates and limitations. Use the [build manifest](https://dmsg.net/_/knowledge.json) for source revision and content hashes, and the [release page](https://github.com/ldclabs/ic-panda/releases/latest) for shipped binaries.

- [Technical architecture and trust domains](https://dmsg.net/_/docs/architecture.md)
- [Public protocol index and signature formats](https://dmsg.net/_/docs/protocols.md)
- [Encrypted storage and sharing](https://dmsg.net/_/docs/cloud.md)
- [Multisig wallet contract](https://dmsg.net/_/docs/wallet.md)
- [Privacy policy](https://dmsg.net/_/privacy), [terms](https://dmsg.net/_/terms/v1.txt), [delete account](https://dmsg.net/_/delete-account), [redeem code](https://dmsg.net/_/redeem) and [support](https://dmsg.net/_/support)

The interactive homepage uses sample data and simulations. Existing users migrating from the older web app should start in the desktop app's Settings → Legacy and retain their old browser data until migration finishes. The [legacy reader](https://dmsg.net/legacy) is a compatibility entry point, not the new workspace.
