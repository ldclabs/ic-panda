# dMsg Privacy Policy

Last updated: 2026-12-03.

dMsg encrypts private content on your authorized devices using hybrid post-quantum cryptography. This policy covers dmsg.net, connect.dmsg.net, the read-only legacy web app, the desktop, iOS, Android and CLI apps, the cloud service and the Internet Computer (ICP) canisters. “We” means the team operating dMsg under ICPanda DAO governance. Availability of individual features depends on the app version, platform, plan and service configuration.

This policy also covers dMsg for Android. When enabled, Firebase Cloud Messaging processes an installation ID and delivery token for generic reminders. Play Integrity verifies the installation. For Google Play purchases, Google handles billing and dMsg verifies the purchase token, product, account binding and subscription status.

We do not sell personal data or use your content for advertising. The website contains no advertising or analytics trackers.

## 1. Content and public information

Vault items, local and backed-up files, contacts (vCard 4.0), private channels, browser file-request uploads, shared snapshots and native dMsg emails (`dmsg-email/1`) are encrypted on your device using hybrid post-quantum encryption (X-Wing + AES-256-GCM) and signed with per-device hybrid keys (Ed25519 + ML-DSA-65) before upload. Content keys remain on authorized devices or in recovery/device envelopes that the service cannot open. Recipients can read and retain shared copies.

Standard internet email sent to or from external addresses (`@dmsg.net`, permanent privacy aliases or custom domains) travels over standard internet SMTP infrastructure and is not end-to-end encrypted in transit over external mail networks. When external mail arrives for your account, our inbound mail gateway verifies sender authentication and your contact or Screener rules and encrypts the message immediately in memory to your X-Wing public key before cloud storage, without writing plaintext to disk. When you send external outbound email, your device submits the message over TLS so our mail delivery infrastructure can format, DKIM-sign and relay it over SMTP to the recipient’s mail provider; attachments above inline limits (or 25–100 MiB) stay encrypted in cloud storage as expiring links whose decryption key stays in the URL fragment. Messages from unfamiliar external senders are held in an isolated 14-day Screener pool outside your main quota until you approve, block or let them expire automatically after 14 days.

Public profiles, avatars, handles, certified email public keys, directory documents, Agent Delegations and information you intentionally publish are public. A report is a separate disclosure: moderators receive your reason, note, account/resource identifiers and only the message text you explicitly choose to include. Reporting does not give moderators the keys to your account.

When you export a `.dmsgvault` backup or create an offline post-quantum Recovery Kit (`DMSG-PQK1`), the app generates it locally on your device. dMsg never receives the backup, its password or the offline recovery kit. Any storage provider you choose to store them with may retain a copy.

## 2. Service metadata

The service processes account and login identifiers, device and email public keys, channel membership, contact, blocking and Screener rules, object sizes, request timing, IP addresses and operational request information. For external internet email (SMTP), the service also processes standard routing headers (`MAIL FROM`, `RCPT TO`, subject/routing headers), SPF/DKIM/DMARC authentication results, delivery and bounce status, rate-limit counters, privacy alias status and destroyed-alias tombstones, custom domain DNS verification records and 14-day Screener queue timestamps. Certified account state, email key commitments, signature receipts and entitlements allow clients and services to verify authority. Ledger transactions and public or certified on-chain records generally cannot be erased.

If you connect an external AI client through local `dmsg mcp`, it acts under its own Agent ID with only the vault tags, folders and channels you grant; concealed passwords and OTP secrets stay masked on vault reads, and autonomous Agent Mail stays separate from your personal email inbox. Any plaintext you permit an external AI client to read is also governed by that AI provider’s own privacy policy.

If you turn on notifications, the notification service also processes what it needs to filter alerts before they are sent: opaque resource identifiers, which channels you muted or hid, your quiet hours and time zone, view receipts (when you actually viewed a reminder and up to which message), and which accounts are registered on the same installation. For deadline reminders about a pending account recovery, your device uploads the recovery record, including the new login identity and device public key; the service verifies it and keeps only the reminder and its execution time. The service does not receive channel names, message content or keys to decrypt them. Revoking the registration, removing the account from the device or deleting the service account clears these preferences, view receipts and installation links; delivery and retry records are kept only until they expire.

## 3. Apple, Google and payment services

On iOS, optional notifications use Apple Push Notification service. Apple and our delivery service process an installation identifier, device token and delivery metadata. Notifications contain a generic reminder and an opaque route, not a message body, email subject, password or filename. You can disable notifications in dMsg or system settings; already delivered notifications cannot always be recalled. If several accounts receive notifications on one installation, the shared device token lets Apple and our delivery service link them; dMsg asks before you turn on notifications for another account.

App Attest (iOS) and Play Integrity (Android) verify app installations using platform attestation evidence and challenges. Face ID, Touch ID, Android biometrics, Windows Hello and the device passcode are handled by the operating system; dMsg does not receive biometric images or your passcode.

StoreKit (Apple App Store) and Google Play purchases are handled by Apple or Google. Our verifier and commerce canister process transaction/product identifiers, an account-binding token, purchase and expiry dates, and refund/revocation status. They do not receive your payment-card details. Other dMsg clients may support ICP wallet payments (`ckUSDC`, `ckUSDT`), qualifying PANDA neuron membership and promo codes, with public ledger and entitlement records. Account deletion does not cancel an Apple or Google Play subscription; manage subscriptions in your store account.

Multisig wallet policies and proposals are processed by the wallet canisters; their visibility follows the wallet’s settings. Blockchain RPC providers receive the addresses, transaction data and IP information needed for balance queries, fee simulation and broadcasting. Default endpoints include mempool.space, PublicNode, mainnet.base.org and api.mainnet-beta.solana.com; configured alternatives have their own privacy practices.

## 4. Local data and system integrations

The native apps keep a local encrypted workspace, keys protected by device hardware where supported (Secure Enclave, Android Keystore, or TPM 2.0 and Windows Hello), drafts, pending operations and preferences. Unlocking makes selected content available in app memory; idle lock clears in-memory plaintext. Exported files and copied text may be retained by their destination apps.

Face-to-face encrypted Nearby Share discovers and transfers selected files or vault snapshots directly over local network or peer-to-peer transport after short-code verification, without routing file contents through cloud storage.

The iOS Share extension stages only the items you select for a later account import. Password AutoFill (on iOS and Android) keeps a separately encrypted copy of vault logins on this device, updated when dMsg is unlocked. After system authentication, you choose which login to fill. You can remember several accounts for an identified app or website. On iOS, remembered usernames and services may appear in system suggestions. Selected Files copies expire after 24 hours and need to be exported again after edits. Files access lasts up to five minutes and ends when dMsg locks. Recipients may retain downloaded files.

Explicit background transfers store only bounded ciphertext and transfer authority in a separate device directory accessible after the first device unlock. They do not hold account signing or content keys. The original account must be unlocked to verify and finish a transfer. The system may delay or stop delivery.

The website remembers your language locally. The legacy app uses browser storage for sessions and cached data; its wallet view may request prices from ICPSwap. Removing an app or clearing its data can permanently lose content that was never synchronized or exported.

## 5. Providers and retention

Cloudflare processes cloud ciphertext and request metadata. ICP node providers and gateways operate canisters and websites. Apple and Google distribute the mobile apps and provide the optional store, push and integrity services described above. Standard external internet email (SMTP) relies on third-party email delivery and DNS infrastructure as well as the external mail servers you correspond with. Internet Identity, wallet providers, external AI providers and connected applications have their own privacy policies. We may disclose information we hold when legally required, including explicitly submitted reports; we cannot disclose plaintext that we do not possess.

Cloud ciphertext follows the account’s storage and deletion rules. Unapproved external messages in the Screener pool expire automatically after 14 days. Service-account deletion is a tracked cleanup request: it blocks new service access, removes account-owned cloud content (including vault records, backed-up files, encrypted email copies, Screener pool items, encrypted contacts, active privacy alias routing, custom-domain bindings and public avatar copies), and reports completion only after cleanup. It does not erase other people’s shared copies, local copies on other devices, destroyed-alias anti-reuse tombstones, public ledger history or necessary financial/anti-replay records. Unsettled transactions or owned active channels may need resolution first. Report records are retained for up to 90 days for review; delivery tokens expire unless renewed. Operational logs are kept only as needed for security, abuse prevention and troubleshooting.

## 6. Choices, rights and contact

You can export or delete content, revoke devices, browsers or AI agents (revoking a decrypting device rotates your content root and email key for future items), block senders, report abuse, change contact and external email or Screener rules, pause or destroy privacy aliases, unbind custom domains, request service-account deletion (inside the app or via the [Delete account](https://dmsg.net/_/delete-account) page) and separately remove this device’s account data. Depending on your location, you may have rights to access, correct, delete or object to processing of personal information. Contact [Support](https://dmsg.net/_/support) for requests or private vulnerability reports. We explain when encryption, retained transaction records or immutable public records limit a request.

No system is perfectly secure. App updates and canister upgrades under DAO governance remain points of trust. dMsg is not intended for children under 13 or below the applicable minimum age for using online services without parental consent. We update the date above and announce material policy changes in the app or on the website.
