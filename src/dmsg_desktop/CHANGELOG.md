# dMsg client changelog

The `dmsg` CLI and daemon ([`src/dmsg_cli`](../dmsg_cli/README.md)) and this
desktop app share one version and one release. Starting with 1.3.0, tags are
bare versions (`1.3.0`, `1.4.0-beta.1`); historical release links stay unchanged.
Canister and website changes are released separately; they appear here only
where the client depends on them.

## [2.4.1] - 2026-12-31

- Upgrade `mail_model` to 1.0.0 (`DMG6` + `MMC3`, `ENGINE_REV = 9`) and add
  six-way on-device Inbox categorization (`Primary`, `Updates`, `Purchases`,
  `Promotions`, `Social`, `Forums`) across `dmsg_client`, `dmsg_cli` and
  Desktop:
  - Sync category preferences, sender rules and per-message overrides via a
    `VRK_g`-encrypted CRDT vault object (`kind = "mail_categories"`,
    `dmsg-mail-categories/1`) with offline local staging, master and
    per-category toggles (folding disabled categories into `Primary` while
    preserving `raw_category`), bounded sender rules (up to 256 authenticated
    senders without spoof or phishing warnings) and bounded per-message
    overrides (up to 512 entries), keeping recent deletions intact across sync.
  - Resolve `effective_category`, `raw_category` and `category_source` at
    runtime while keeping `email-item:<id>` rollback-safe, extend folder counts
    with reconciled `inbox_categories`, incrementally backfill older engine
    revisions locally in bounded 500-message batches without dropping verdicts
    or categories for uncached bodies, and load guard context once per
    header-index page.
  - Expose `email/category_set`, `email/category_set_batch`,
    `email/category_config`, `email/category_rules` and `email/list` `category`
    filtering over daemon RPC (allowlisted in desktop policy), suppress
    redundant change events on read-only settings queries, and reflect
    `effective_category` in redacted Agent MCP `mail_guard` output.
- Update the Desktop email workspace and Email Settings across all 23 locales:
  progressively disclose the Inbox category bar (defaulting to `All` and
  remembering the last selection), show neutral non-`Primary` category tags in
  `All` and search views, provide single, batch and reader recategorization
  with an "Always for this sender" rule prompt, and add Inbox categories and
  Spam filtering sections in Email Settings.
- Stabilize Desktop email reader and category state: keep the active category
  while selecting or reading, leave an incompatible category when opening mail
  from a notification, guard "Always for this sender" against session changes,
  restore saved category toggles when saving fails, refresh on cross-device
  category sync, preserve the selected search hit, and reset one-time
  remote-image consent (`Show once`) whenever leaving a thread.

## [2.4.0] - 2026-12-30

- Add client-side anti-phishing, BEC impersonation detection and personal spam
  filtering powered by `mail_model` 0.2.1 (`DMG5` + `MMC2`), running offline on
  the local device in a single pass with HTML sanitization so the guard judges
  the exact sanitized copy shown in the reader:
  - Detect deceptive link anchors (including through multi-layer rewritten
    tracking URLs), hosted phishing pages in cloud file storage, inline
    credential forms, zero-link QR authenticator phishing (`QrCodeAuthLure`),
    password-locked archive and double-extension attachment lures, lookalike
    letter-swapped words, brand and mailbox-provider impersonation, links
    carrying the reader's address, payment/bank-detail confirmation prompts,
    UTS-39/edit-distance lookalike correspondent domains and names against
    contacts and Sent recipients, and unexpected sender domains on
    single-merchant privacy aliases, while exempting domain-self-consistent
    DMARC transactional mail.
  - Combine a compact offline cold-start wording model with sealed edge
    reputation signals (`InboundReputation`: newly registered domains and MX
    blocklist hits) and a privacy-preserving, `VRK_g`-synced CRDT Naive Bayes
    sketch (`kind = "mail_guard"`, packed canonical CBOR within the 64 KiB
    inline budget) trained from Screener decisions and explicit
    `email/guard_feedback` (`spam` / `not_spam` / `clear`) votes, reconciling
    offline feedback across devices without letting Screener allows dismiss
    active phishing warnings.
- Update the Desktop email workspace across all 23 locales: unmask external
  sender addresses and block automatic remote images whenever phishing warnings
  fire, show structured localized phishing and spam banners with one-tap
  `Not spam` and `Mark as spam` actions, fold suspected spam into a collapsible
  group in Screener and open inboxes (excluding collapsed rows from `Select all`
  / `Cmd+A` and keeping open or selected rows in place), and allowlist
  `email/guard_feedback` in the desktop RPC policy.
- Enforce the MCP security gate: refuse `dmsg_pqmail_structured_parts` and
  `dmsg_pqmail_attachment_read` for unapproved Screener or high-risk phishing
  mail unless explicitly marked `not_spam` by the owner, exposing only
  prose-free reason codes.
- Keep `mail_guard` verdicts and RFC 2369/2919/3834 list/auto-submitted flags
  in rollback-safe companion records (`email-meta:<id>`, `email-body-ext:<id>`)
  compatible with 2.3.0 clients, and add offline `.eml`/mailbox evaluation tools
  and 70+ regression fixtures.

## [2.3.0] - 2026-12-27

- Streamline device authorization and replacement: introduce single-mailbox
  `dmsg-device-invite/4:` invitations, unified `dmsg-device-enroll/1` request
  packets, 8-hex comparison codes, `@handle`/AccountId active join resolution,
  plan quota preflight, quota-full atomic device replacement, encrypted device
  name/platform sync (`device_meta`), single-approval `EnrollDevice` on
  upgraded user homes (with automatic fallback for older homes), and
  auto-trimmed self-replacement handovers—removing manual Principal and
  device-ID retyping.
- Make email sending and receiving durable and resilient: seal outgoing mail in
  the outbox before submission so lost replies stay pending with the same
  request, display SES bounces beside recipients on Sent copies, distinguish
  permanent refusals (`EMAIL_OUTBOUND_REFUSED`, `EMAIL_TOO_LARGE`) from storage
  limits, keep all text parts and inline images, honor `Reply-To` and aligned
  DKIM/SPF when no DMARC policy is published, skip unreadable records without
  stalling sync, retry Screener decisions idempotently, and advance email key
  generations and PQMail/1 directory bundle versions above abandoned history
  after an account history reset.
- Mail marks, queued messages and Sent copies no longer wait for each other or
  for incoming mail. Each waiting item goes out when it is due, and one that
  fails no longer holds back the rest.
- A queued message whose outcome stays unknown can be treated as sent, or
  stopped and removed. The list now says why a message waits for you, such as a
  recipient whose name points to another account.
- Reminders is now To do. It lists what only you can move on, by name and with
  its deadline: account recovery, approvals, wallet proposals, sync problems, a
  membership in its last day, and messages or mail that could not be sent. What
  retries by itself stays with its mail or conversation.
- A later reminder can be cancelled.
- A membership that renews itself through a store or card no longer raises an
  expiry reminder.
- Messages from someone you block no longer notify you in a shared channel.
- One conversation shows at most one in-app alert a minute.
- Notification settings save as you change them; a change that could not be saved
  stays on screen with Retry. The read receipt setting moved to Account security.
- The tray counts the open account's to-dos, as the bell does.
- Notifications left from a finished item are closed when the app starts.
- Sending queued mail and retrying mailbox changes are now set with the other
  mail settings.
- The mail list loads in steps, and a mark updates one message instead of
  rebuilding the list.
- The first message after creating an account no longer fails with
  `POLICY_STALE` while the device is still adding its encryption keys; only
  signing operations wait for key enrollment, eliminating client-lock deadlocks
  and upload/cursor stalls.
- Saved copies of account pages stay visible after a login expires.
- `email/outbox` is replaced by `pending/list`, and draft saves answer `saved`,
  `stale` or `consumed`.
- A device whose clock is a few minutes off now says so and asks for automatic
  date and time, instead of reporting a failed verification.
- New encrypted vault backups and optional share-link passwords need at least 12
  characters. Backups made with a shorter password still open.
- Recovery continues with a new request when a key derivation failed or its
  result expired; it no longer stays on the failed one.
- Signing in with a Passkey is bound to this device's key (`issue_challenge_v3`),
  and a sign-in that the network has not caught up with yet is retried instead
  of failing.
- A device that already opened an earlier content root downloads only the newer
  ones, so old bundles no longer slow down or block opening the workspace.
- An interrupted import whose file has changed since starts over with the new
  content; imports nobody resumes are removed after a month, and active import
  chunks are protected from premature collection.
- "Upgrade hardware protection" never replaces a key with an equal or weaker one,
  and a temporary Secure Enclave failure no longer marks this device's own
  workspace as moved from another one.
- Resetting the workspace also removes the hardware keys it used.
- Harden desktop security and reliability: seal Electron fuses (`runAsNode`
  disabled, cookie encryption, `NODE_OPTIONS`/CLI inspect disabled, embedded
  ASAR integrity validation and ASAR-only loading), reject userinfo-credentialed
  external URLs, use fd-based bounded local file reads and session-fenced temp
  cleanup (removing async drag-start plaintext temp copies), exclude
  secret-revealing reads from background replay, prune 26 unused window RPCs,
  avoid cold-start daemon disconnect races and add WebSocket daemon heartbeats.
- Optimize client core and desktop performance: adopt `cbor2` 1.3.2 and `cose2`
  1.1, offload file-import chunk sealing from the client lock, inline fresh
  uploads up to 64 KiB, push independent item chains with 8-way concurrency,
  store cached email attachments as compact binary AEAD chunks, stream device
  transfers chunk-by-chunk, harden QR screen/dark-mode decoding, add incremental
  channel tail fetches (`channel/messages_after`), paginated lightweight
  `vault/browse` reads, `O(N)` diff/link algorithms, batched email contact
  lookups, demand-driven countdown clocks and lazy compact JSON locale catalogs.
- Align `agent-protocols` to `0.15.0` (with synchronized normative fixtures) and
  update Rust (`dmsg_types`/`dmsg_protocol` `0.5.0`, `serde_jcs` 1, `rpassword`
  8) and desktop dependencies (Electron `45.8.2`, Svelte `5.63`, Vite `8.4.6`).

## [2.2.8] - 2026-12-21

- Improve sanitized HTML email rendering and invitation layout: discard hidden
  preheaders (closing unclosed hidden `<p>` elements wherever HTML implies a
  paragraph end so following cells, list items and blocks are not swallowed)
  and preserve presentation table roles in `dmsg_client`; keep data grids
  readable, size ordinary messages to their content, classify standalone
  `.mail-action` cells without matching images/rules, prune empty spacer cells
  so trailing spacers do not suppress `.mail-host`, and route scriptless iframe
  links through destination confirmation.
- Simplify desktop email thread navigation with a localized conversation picker
  (`MailThread`) and adjacent previous/next message controls across all 23
  locales.

## [2.2.7] - 2026-12-20

- Highlight account-wide used and available cloud storage in Membership and
  Cloud backups — separating account-wide relay quota from backup totals — and
  add an on-demand, read-only category breakdown (`CloudStorageBreakdown`
  collapsible across all 23 locales), backed by `dmsg_client`'s
  `cloud_breakdown` (classifying cloud backups, share links, vault/account
  data, email, channels, file requests, pending cleanup and cleanup errors from
  the relay accounting ledger and inventories without channel fan-out or
  metadata decryption).
- Expose the read-only `files/cloud_breakdown` daemon RPC (allowlisted in
  desktop policy) and add `--breakdown` to `dmsg files cloud usage` (documented
  in `src/dmsg_cli/README.md`).
- Keep cloud usage and breakdowns accurate across refreshes and deletions:
  fence reports to the unlocked session, serialize ledger reads so late replies
  cannot restore stale totals, include reserved uploads in used space, hide
  unverified storage limits (including in backup confirmations via
  `storageRoom`), invalidate and reload cached usage after deleting backups or
  partial deletions (retrying only remaining copies), and fetch fresh usage on
  "Refresh from the relay" instead of reusing the 60-second display cache.

## [2.2.6] - 2026-12-17

- Build the Android `rustls-platform-verifier` JVM component from vendored
  upstream Kotlin source (`:rustls-platform-verifier`, pinned to `v/0.7.1`)
  instead of downloading a prebuilt AAR from a GitHub Maven archive, removing
  the third-party Maven repository and `scanignore` exception required for
  F-Droid official main repository inclusion.
- CLI and desktop client functionality matches `2.2.5`; this release keeps the
  unified client version aligned for the `2.2.6` reproducible Android release.

## [2.2.5] - 2026-12-16

- Publish the standalone signed FOSS Android APK (`dMsg-android-arm64.apk` and
  its `.sha256` checksum, zero GMS/Firebase) alongside the `dmsg` CLI and
  desktop releases, with pinned signer verification and unified release version
  validation across CLI, desktop, and Android.
- CLI and desktop client functionality matches `2.2.4`; this release aligns the
  unified tag so `2.2.5` is the first release carrying `dMsg-android-arm64.apk`
  for GitHub direct downloads and reproducible F-Droid builds.

## [2.2.4] - 2026-12-16

- Decouple multisig wallets from Membership benefits, hub quota checks and
  default sidebar navigation (`Cmd+9`) in preparation for making them an
  optional plugin while keeping `/wallet` routes, deep links and command-palette
  lookup available. Auto-show the sidebar entry for unlocked cloud accounts with
  existing wallets or pending activation deposits, leave `/wallet` and reset
  navigation history on account switches, keep confirmed deposit entries across
  transient failures and show `wallet.*` Agent capability options only for
  accounts with wallets or live grants.
- Harden desktop security and reliability: switch Electron permission handlers
  to default-deny allowlists, enforce a least-privilege `APPROVAL_METHODS` RPC
  allowlist for the approval window, sanitize export/drag filenames with
  `safeFileName()` and path containment checks (allowing valid dot-prefixed
  export names), hash daemon in-flight request keys with SHA-256 and report
  synchronous send errors as `DAEMON_DISCONNECTED`, guard native file dialogs
  across session changes, cap IPC payload sizes and write reports/attestation
  bundles with mode `0o600`, use atomic writes and pre-quit preference
  persistence, clear tray/dock badges in offline mode, preserve `#` in quoted
  `config.toml` URLs and replace FSKit `FileHandle` readability polling with a
  serial `DispatchSourceRead` and backed-off idle metadata polling.
- Optimize desktop rendering, IPC and bundles: replace per-row floating menus
  and tooltips across Files, Channels (`TargetMenu`, shared
  `IntersectionObserver`) and Email while resolving actions against live rows
  and blocking stale search menus; debounce Email and Contacts search without
  flashing empty states or resetting open messages on whitespace edits, empty
  the Email list when a folder switch clears search, serialize transfer reads
  separately from metadata with retries, lazy-load heavy dialogs and Settings /
  Vault views, cache `Intl` formatters and button classes, gate idle timers and
  remove unreachable legacy Inbox views and 95 unused i18n keys across all 23
  locales.
- Harden and speed up the shared Rust client core (`pqmail_core` and
  `dmsg_client`): enforce CBOR node-count caps, strict Ed25519 verification,
  X25519 small-order validation in X-Wing, `subtle` constant-time comparisons,
  secret/search-plaintext zeroization on drop, hardened HTML email sanitization
  (including SVG/MathML self-closing rawtext tags and nested containers),
  strict nearby/transfer frame decoding, bounded hint frames and safe
  no-clobber/exFAT file export fallbacks; speed up CBOR decoding
  (`decode_local`, canonical `Scanner`), SQLite indexes/prepared queries/WAL
  tuning, search indexing, unread channel/email counts, AES-GCM reuse, pooled
  IC HTTP clients and shared verified-certificate caching.

## [2.2.3] - 2026-12-14

- Add Stripe annual card subscriptions (`Plus`, `Pro`, `Max`, USD pricing with
  Stripe Adaptive Pricing) as the primary desktop payment method alongside
  stablecoin Cash and PANDA, backed by the `dmsg_commerce` Stripe entitlement
  adapter (24-hour fallback leases capped at the 14-day past-due grace
  deadline, superseded Cash/PANDA product-book cleanup, and mutual exclusion
  against store subscriptions and queued renewals starting at or after the
  Stripe segment).
- Open Stripe Hosted Checkout and Customer Billing Portal strictly in the
  system browser through main-process IPC (`checkout.stripe.com` and
  `billing.stripe.com` on default HTTPS ports, without exposing portal session
  URLs to the renderer) and handle `dmsg://billing/{success,cancel,return}`
  deep-link returns as navigation-only sync triggers with neutral status
  banners and bounded backoff retries until refreshed membership confirms the
  change. Add past-due recovery notices, Stripe billing management in
  Membership and Payments, and 23-locale translations.
- Support switching active Cash and PANDA memberships to Stripe — scheduled at
  term end when at least 48 hours remain, or immediate mid-term takeover with
  explicit checkbox confirmation — while preserving Cash and PANDA renewals
  inside the renewal window (including when a scheduled Stripe switch is
  canceled in Stripe), degrading cleanly when Stripe or individual annual plans
  are disabled, keeping `Test` records isolated from formal offers, and
  exposing `plan/stripe_status`, `plan/stripe_checkout`, `plan/stripe_portal`
  and `plan/stripe_sync` across the daemon RPCs and `dmsg` CLI.
- Use ThinLTO for native `dmsg` CLI release builds and local desktop runtime
  preparation to stay within hosted runner memory budgets, and allow `main`
  `workflow_dispatch` recovery publishing for already-pushed unpublished tags.

## [2.2.2] - 2026-12-13

- Persist encrypted offline drafts and session-bound editor checkpoints across
  Vault items, Channel messages and Email compose so work in progress survives
  restarts and offline periods, with serialized draft saves and explicit notices
  when channel draft save or restore fails.
- Queue and recover offline mail sends, mailbox flag/folder changes, bounded
  channel deliveries (scanned across all pages and resumed in order) and
  contact rule projections (rebased against the relay while preserving merged
  unblocks across all block sources). Deliver eligible queued single-account
  mail using the unlocked device key without requiring an active Internet
  Identity login, recheck pinned handles against certified owners and local
  edits before submission, preserve delivery identities and verification
  evidence across pauses, retries and login expiry, isolate folder conflicts
  (`Keep remote version`), let users pause, resume, hide, cancel or return
  queued drafts to the editor, and run explicit retries even when automatic
  replay is disabled.
- Make offline mail automation and display cache cleanup independently
  controllable in Cache settings (`Automatically send queued email`,
  `Retry pending email changes` and `Automatically clear email copies`), show
  Total / Clearable / Protected cache totals, protect irreplaceable verified
  mail bodies with fenced eviction (returning `EMAIL_BODY_EVICTED` when opening
  an evicted copy offline), refresh account, hardware and mail views from
  scoped display snapshots and expose the new draft, checkpoint, outbox,
  automation and channel-delivery daemon RPCs.
- Align all 11 vault item type labels and 8 vault field type labels across
  Desktop, iOS and Android in all 23 locales (`Hidden`, `Web address`, `Login`,
  `Crypto wallet`, distinct `Database` item type vs. `Database name` field, and
  corrected locale nouns), and add Remix icons with distinct Date vs. Month
  glyphs and RTL-mirrored text alignment to every vault item-type and
  field-type menu.

## [2.2.1] - 2026-12-11

- Surface app update status directly in the bottom-left sidebar (`GateRail`) in
  both expanded and collapsed layouts (available, downloading, and
  restart-to-update), with applying feedback while restarting and retryable
  toast errors so users no longer need to inspect the tray menu.
- Add a secondary switch action inside the Internet Identity browser wait step
  for legacy `panda.fans` sign-in and binding flows across all locales while
  keeping Welcome and Passkey screens focused on `dmsg.net` and Passkey sign-in.
- Stabilize channel post-quantum protection status and upgrade QR codes: move
  the PQ status pill into the channel header subtitle row, recheck live device
  evidence while visible, serialize checks across epoch changes and avoid
  duplicate `channel/pq_status` fetches when jumping from search results. Add
  busy feedback, duplicate-click/channel-switch guards, IME-safe Enter handling
  and scannable `dmsg://channel/join` QR codes (via the new read-only `qr/png`
  local daemon RPC) to channel invitations, and add a shared crisp zoomable
  `QrImage` modal with white quiet zones across Recovery, Onboarding, Device
  Authorization, Security, Nearby Share, Wallet and Channels.
- Standardize "Channels" / "Channel" terminology (and proper plural forms)
  across views and all 23 locales to align Desktop, iOS and Android and fix
  singular-for-plural mistranslations.

## [2.2.0] - 2026-12-10

- Support multi-account custom-domain (BYOD) prefix delegation backed by
  hybrid-signed `DomainRoutingManifest` records (`COSE_Sign`,
  `dmsg/email-domain-manifest/1`). Domain owners can assign, manage and revoke
  member prefixes with seat/prefix quota visibility, ContactPicker selection and
  force-unbind warnings; invited accounts can accept, decline or leave shared
  domain mailboxes and send from delegated addresses in Compose. Refresh
  authoritative owner domain views before signing, re-sign manifests
  automatically after root or device key updates, keep delegated routes and
  BYOD PQMail/1 directory keys publishing and renewing across primary and
  standby devices with short retry backoff, and expose the `email/domain_member`
  daemon RPC.
- Add opt-in semantic Markdown rich-text email compose and preview (`plain` or
  `markdown` body format) via a pure-Rust allowlisted renderer
  (`email/render_markdown`) so native `dmsg-email/1`, PQMail/1, Sent copies and
  SMTP `multipart/alternative` messages share identical sanitized HTML while
  preserving plain-text bodies verbatim and keeping encrypted cloud links in
  both alternatives. Include a lightweight formatting toolbar with symmetric
  `*` italic toggling, Write/Preview switching with error Retry, draft
  persistence, semantic reader CSS, debounced HTML byte-size estimates alongside
  attachments (with exact send-time verification and responsive Send /
  `Cmd+Enter`), localized `QUOTA_EXCEEDED` notices and 23-language translations.
- Add legacy received letter management, quick actions and batch mailbox
  operations (`email/mark_batch` and `email/screener_decide_batch`, up to 200
  items with idempotent no-op skips and per-item failure reporting). Legacy
  letters now clear unread state on open and can be marked read/unread or
  archived while keeping inbox unread counts and notifications consistent. Add
  row hover/focus quick actions, right-click context menus with offline reply
  fallback, keyboard shortcuts (`E`, `Delete`/`Cmd+Backspace`, `Shift+U`, `S`,
  `Cmd/Ctrl+A`, `Shift+Arrow`, `Esc`), session-scoped Undo toasts, and
  multi-select batch bars/panes with Screener delete confirmation, failed-item
  retention and strict session/account scope guards.
- Emit typed email send error codes (`EMAIL_OUTBOUND_PLAN_REQUIRED`,
  `EMAIL_SENDER_REQUIRED`, `EMAIL_RECIPIENT_INVALID`,
  `EMAIL_RECIPIENT_NOT_FOUND`) instead of opaque `INVALID_INPUT` / `NOT_FOUND`,
  distinguishing Free-account outbound limits from missing sender selection.
  Validate recipients upfront in Compose, block external recipients before
  sending when outbound email requires a paid plan (while keeping native
  `@handle` and account ID mail available) and map all send error codes to
  localized notices across all 23 languages.

## [2.1.1] - 2026-12-09

- Smooth daemon handoff during updates and restarts: `dmsg start` now waits for
  stopping or lock-holding daemons and follows handoffs instead of returning a
  stopping instance or spawning a colliding child. The desktop app clears stale
  disconnect errors on intentional update shutdowns, shows update-restart
  progress while the platform updater runs, defers the connection-failure
  overlay while an active startup retry is in flight and checks live connection
  state before showing recovery.
- Sync native post-quantum email automatically when notification hints connect,
  the network returns or a notification refresh sees pending mail so unread
  counts stay current without opening Email first. Schedule normal content sync
  after sending a problem report so eligible devices publish their post-quantum
  email key descriptor for support replies.
- Harden PQMail/1 envelope, manifest, MIME header/part, per-key decryption and
  cumulative attachment-size bounds while preserving encrypted classification
  independently of MIME parse limits. Seal independent blob keys, stream IDs,
  ciphertexts and `Content-ID`s for isolated Bcc copies, require Merkle proofs
  by default on blob chunks, validate `https://` blob locators and bearer
  tokens, enforce RFC 9052 COSE `crit` rules, preserve verified recipient pins,
  surface surreptitious-forwarding errors reliably across multi-key decryption
  and retry accepted directory bundle refreshes against current client state.
- Support stateless passkey v2 challenges (`issue_challenge` with automatic v1
  fallback for older issuers), accept governance-configured delegation
  lifetimes up to 30 days and preserve renewal quota errors instead of masking
  them as revoked sessions. Derive production recovery keys offline from the
  pinned mainnet vetKD root key and verify IC subnet-certified recovery root
  keys in staging and local environments.

## [2.1.0] - 2026-12-07

- Add the post-quantum end-to-end encrypted Email workspace (`dmsg-email/1`)
  for native dMsg mail (X-Wing + AES-256-GCM, Ed25519 + ML-DSA-65 against
  ICP-certified keys) alongside external SMTP mail for `@dmsg.net` addresses,
  permanent privacy aliases and verified custom domains (BYOD). Includes a
  14-day Screener for unknown senders, conversation threads uniting native and
  internet replies, sanitized HTML rendering, automatic encrypted cloud links
  for 25–100 MiB attachments, SMTP transport and local SPF/DKIM/DMARC badges,
  folder switching above the reading pane and automatic post-quantum email key
  rotation.
- Send and read end-to-end encrypted email across compatible external providers
  with PQMail/1, showing verified vs. trust-on-first-use status, requiring
  confirmation before mixed encrypted and ordinary SMTP delivery, and stopping
  sends when a saved recipient key changes unexpectedly until reviewed. Display
  automated sender attribution and structured PQMail-AI/1 data, and let
  connected agents request structured parts or individual attachments under
  mailbox permissions.
- Add an end-to-end encrypted Contacts workspace synced across authorized
  devices with a unified blocklist, identity-change verification and vCard 4.0
  import/export. Contacts remember preferred `@handle` capitalization
  (compatible with older devices, round-tripped via `X-DMSG-HANDLE`, without
  resetting verification on casing-only edits); the contact picker, email
  headers, Reply and Reply All prefer `@handle` while anchoring drafts and
  signed headers to account IDs and deduplicating Reply All Cc entries. Contact
  cards with multiple addresses offer a Compose menu respecting blocked
  addresses and left-to-right address direction in RTL layouts.
- Replace the reminder history view with an Action Center
  (`dmsg-notifications/2`) counting only actionable items for the active
  account, with direct incoming `dmsg-email/1` notifications, serialized
  background email sync, route-level active-target suppression and in-place
  migration from v1 state. Remove the Recent tab, history clearing, manual
  mark-read controls, the merge-devices setting and the legacy daemon RPC
  methods `notifications/observed`, `notifications/mark_read`,
  `notifications/mark_all_read` and `notifications/clear_recent`. Clear stale
  pending counts when notifications are disabled or credentials expire, and
  keep channel read receipts tied to the end of the thread.
- Send problem reports as end-to-end encrypted emails (`dmsg-email/1`) instead
  of legacy letters, attaching screenshots as structured 30-day encrypted cloud
  links and syncing submitted reports to Sent across devices. Journal original
  encrypted requests for 72-hour deduplicated replay after interrupted sends,
  roll back cleanly on confirmed rejections, keep reconciling pre-upgrade
  drafts and update feedback and expiry copy across all 23 languages.
- Show copyable DKIM CNAME records in the custom domain wizard, keep Verify DNS
  available for paid inbound-only domains awaiting DKIM verification, reflect
  actual verification status, cache claimed DNS records and align copy buttons
  across Email settings and Contacts. Localize additional mail send errors and
  fix Traditional Chinese phrasing.
- Support direct presigned chunk uploads with automatic relay fallback, bounded
  retries, shared grant renewal, cancellation tied to the workspace session and
  clock-skew protection. Raise the inline encrypted email limit from 4 KiB to
  16 KiB and handle byte-budgeted incremental mailbox sync pages.
- Verify off-chain device post-quantum public keys against certified on-chain
  commitments (with on-chain fallback and background publication outside the
  client lock, including newly paired devices), include device ML-DSA-65 public
  keys in hybrid attestations, mirror hardware-control checks for key rotation
  and prefer verified read-only query previews for subscription and checkout
  quotes (with fallback for older canisters).
- Refresh welcome, workspace and plan copy for dMsg 2.0, update Agent Protocols
  integration to 0.14.0 and fix channel creation getting stuck after a key
  rotation lease expired.

## [2.1.0-beta.3] - 2026-12-05

- Send and read end-to-end encrypted email across providers that support
  PQMail/1. The reader distinguishes verified keys from keys trusted on
  first use. For mixed delivery, the composer lists the recipients who will
  receive ordinary SMTP copies and asks for confirmation. Changes to the
  recipients or their pinned keys require a fresh review.
- An unexpected recipient key change blocks sending. After verifying the
  change through another channel, you can forget the saved key in the
  composer and review delivery again. Account signing keys sync across
  devices, and directory bundles retain endorsements when keys rotate.
- Read automated sender attribution and structured PQMail-AI/1 data
  alongside the message. Connected agents can request structured parts or
  an individual attachment under the corresponding mailbox permissions.
- Switch folders above the reading pane and manage mail settings in one
  view. Fix channel creation getting stuck after a key rotation lease expired.

## [2.1.0-beta.2] - 2026-12-04

- Read native and internet email replies in conversation threads. Opening a
  message updates its read state, and the reader shows the SMTP delivery
  address when it differs from the visible To address.

## [2.1.0-beta.1] - 2026-12-03

- Add the post-quantum end-to-end encrypted Email workspace (`dmsg-email/1`)
  for native dMsg mail encrypted with X-Wing + AES-256-GCM and dual-signed
  with Ed25519 + ML-DSA-65 against ICP-certified recipient public keys,
  alongside external SMTP mail for `@dmsg.net` addresses, permanent privacy
  aliases and verified custom domains (BYOD).
- Route unknown external and dMsg senders into a 14-day Screener before
  allowing or blocking them. Open authenticated inline and chunked inbound
  SMTP envelopes with sanitized HTML rendering, attachment saving,
  trusted-sender remote image preferences and negotiated SMTP transport plus
  local SPF/DKIM/DMARC badges. Attachments between 25 MiB and 100 MiB
  automatically convert to encrypted cloud links, sent mail reports which
  dMsg recipients refused delivery and clarifies uncertain external delivery,
  reply drafts and sender identities stay scoped to each message, and narrow
  windows use a full-width reading pane.
- Manage `@dmsg.net` receiving rules, permanent privacy aliases, custom
  domain verification (BYOD) and outgoing sender addresses in Email settings.
  The daemon automatically syncs and rotates the account's signed
  post-quantum email key descriptor when vault-unlocking devices change,
  retries inbound copies whose key generation has not yet synced and isolates
  unreadable inbound entries without stalling the mailbox.
- Add an end-to-end encrypted Contacts workspace synced across authorized
  devices with a unified blocklist across mail and inbox, identity-change
  verification against current certified evidence, contact picker integration
  in email compose and vCard 4.0 import/export.
- Refresh welcome, workspace and plan copy for dMsg 2.0 and update Agent
  Protocols integration to 0.14.0.

## [2.0.0] - 2026-12-02

- Upgrade to post-quantum hybrid encryption (X-Wing) and signing (ML-DSA-65)
  across accounts, channels, inbox letters, device pairing and succession,
  Nearby Share (including Apple AWDL), `dmsg-connect` and MCP events, while
  staying compatible with older clients during rollout. Devices register
  post-quantum keys automatically once the account home supports them (or on
  demand with `dmsg device ensure-pq-keys`).
- Upgrade the content root to post-quantum encryption once every
  vault-unlocking device has registered a post-quantum key (resuming
  automatically if interrupted, or with `dmsg account upgrade-pq-root`).
  Channel member views and `dmsg channel pq-status <id>` show live certified
  post-quantum protection status for the current channel.
- Formal attestations dual-sign with Ed25519 and ML-DSA-65 once a device
  registers its post-quantum signing key and export verifiable
  `dmsg-attestation/2` bundles.
- Configure delayed login takeover and content recovery separately in
  Recovery settings or with `dmsg account pq-recovery`. Generate and verify an
  offline PQ Recovery Kit paper card (`DMSG-PQK1-...`, `dmsg recovery
  generate-pq-kit`, never saved to disk), supply it when completing recovery
  (`dmsg recovery complete --pq-kit`), enable the one-way post-quantum lock
  once all authorized devices have post-quantum keys, or reset the content
  root after takeover (`dmsg recovery reset-content-root --confirm`) if
  earlier history is unreachable.
- On macOS 26+, Secure Enclave workspace binding upgrades to hybrid
  post-quantum ML-KEM-768 + P-256 (falling back to P-256 on earlier macOS
  versions), with an in-place Upgrade hardware protection option
  (`dmsg device migrate-binding`) that preserves existing bindings without
  unbinding. Windows Hello now supports hardware-protected native wallets.
- Reserve system names and `dmsg`-prefixed names from new handle
  registration. Names displays a reserved-by-the-system status without quotes
  or a Register action, and saved pending registrations are rechecked before
  spending a fee.
- Remove paid-contact inbox rules, paid letter escrow and refund flows, new
  `payment_offer` device permission grants and their CLI commands
  (`dmsg payment`, `dmsg inbox pay`, `dmsg inbox escrow`, `dmsg inbox refund`,
  `dmsg inbox configure paid` and `dmsg inbox send --pay`). Existing free
  inbox policies, historical letters and retired approvals continue to work
  without blocking the approval queue.

## [1.6.4] - 2026-11-30

- If dMsg cannot access the macOS Keychain while unlocking or switching
  accounts, you can restart the local dMsg service from the same screen
  and retry. An unlock already in progress can finish safely.
- Save and Cancel stay in the vault item's header as you scroll through
  a long edit form.
- The welcome screen explains which devices can sync your vault and when
  files leave the device. The backup screen explains that a `.dmsgvault`
  file restores vault items and any included attachments. Recovering
  account access is a separate process.

## [1.6.3] - 2026-11-29

- Creating a cloud workspace takes fewer network requests. Setup retries
  temporary connection failures and lets you resume on the same device
  after an interruption. If another device registers the same login
  first, setup guides you to pair with the existing account.
- Nearby Share remembers the discovery setting for each workspace and
  lists each receiver once, even when several network routes reach it.
  A receiver stops advertising when it accepts a sender or leaves Nearby
  Receive.
- Plan limits, cloud storage usage and storage packs now use binary units
  (MiB and GiB), so you can compare usage directly with your allowance.

## [1.6.2] - 2026-11-28

- Choose Nearby Share, a link or a channel from the Share menu in file
  details. The full-window file preview also offers Nearby Share and links.
  Open Nearby Receive from the sidebar or the command palette.
- Select vault fields, notes and attachments in one sharing form. Nearby
  Share sends the snapshot as soon as the recipient accepts the transfer.
  The recipient can preview it before choosing Import. This also works in
  standalone workspaces.
- Publish a prepared CLI snapshot with `dmsg secrets shares publish <id>`.
  Retrying an interrupted publication reuses the original job. Desktop
  updates wait for active snapshot publications and imports before
  restarting the daemon.
- The inbox badge counts unread letters from unblocked senders. Channel
  badges use verified message history and omit archived channels.

## [1.6.1] - 2026-11-27

- Use Nearby Share to send selected files or a vault snapshot to another
  dMsg device, including from a standalone workspace. Scan the receiver's
  QR code or paste its offer, then check the six-digit code on both devices.
  Local discovery is opt-in. The CLI supports the same transfers with
  `dmsg nearby`.
- Choose which vault fields and attachments to share. The sender approves
  the snapshot after the recipient accepts the transfer, and the recipient
  can preview it before approving the import.
- Use Passkey login on Windows PCs with Windows Hello set up and a TPM 2.0
  that supports P-256. Windows Hello also supports fast unlock and device
  binding.
- Retry a failed first launch from the same window and resume account setup
  if device binding was interrupted after registration.
- Keep channel read status current when returning to the latest message,
  and sync incoming letters in the background while the account is unlocked.
- The Windows app, installer and CLI now carry timestamped Yiwen AI Limited
  signatures. The PowerShell installer and `dmsg update` verify the CLI
  against the publisher certificate for the selected release.

## [1.6.1-beta.2] - 2026-11-26

The fixes below are also part of the `1.6.1-beta.1` source tag.

- Keep channel read status current when you return to a conversation at its
  latest message. Marking a channel as read now uses its latest known message.
- Sync incoming letters in the background while the account is unlocked.
  Show a generic in-app alert if an incoming message is still unverified
  after 10 seconds.
- Use the app language when registering for notifications. Snoozing a
  reminder until tomorrow morning follows the quiet-hours time zone when
  available and the device's time zone otherwise.
- Fix Windows release signing by using an updated Certum SimplySign Desktop
  installer that avoids an update prompt during automated sign-in.

## [1.6.1-beta.1] - 2026-11-26

- Require timestamped Authenticode signatures from Yiwen AI Limited on the
  Windows desktop app, installer and CLI. The standalone CLI download is the
  same executable bundled with the desktop app.
- For releases after 1.6.0, the Windows PowerShell installer and `dmsg update`
  verify the CLI signature against that release's publisher certificate. To try this beta
  with the installer, set `$env:DMSG_VERSION = '1.6.1-beta.1'` before running it.

## [1.6.0] - 2026-11-25

- Keep vault items and files in a standalone local account, then review
  what to import into a service account.
- Join an existing account on a new device with an encrypted invitation.
  Setup resumes after sign-in or an interrupted approval. Sync also resumes
  after another device rotates the account key.
- Preview the account, plan and duration before redeeming a membership
  code. Eligible members can issue guest passes. Hosting the same Agent ID
  on several devices uses one account seat. Check usage in Agents or with
  `dmsg agent id quota`.
- Search vault items, files, conversations and received letters from the
  command palette using pinyin or initials. Open a matching message with
  the surrounding conversation.
- Browse images and Markdown in a full-window preview. File-type filters
  now respond to clicks in the preview toolbar, and macOS window buttons
  stay hidden until the preview closes.
- The macOS app, daemon and secret-files extension are now signed by
  Yiwen AI Limited. Versions 1.5.8 and 1.5.10 accept the new signature.

## [1.6.0-beta.4] - 2026-11-25

- Search from the command palette (Cmd+K on macOS, Ctrl+K elsewhere) across
  vault items, files, conversations and received letters. Search recognizes
  pinyin and initials, highlights matches and opens a message with the
  surrounding conversation. Hidden vault values stay out of search.
- Open files and conversation attachments in a full-window preview. Zoom,
  pan or rotate images, switch between rendered Markdown and its source, and
  use the keyboard to browse by file type. Preview actions use the file
  version on screen.
- Distinguish your messages by their green bubbles and see delivery receipts
  beside the timestamp. Copying a value shows confirmation beside it.
- Expand an audit entry for its recorded fields, or open Technical details
  for identifiers and digests in vault and file details.
- See startup progress while the desktop app reconnects to its local service.

## [1.6.0-beta.3] - 2026-11-22

- Preview the account, plan and duration before redeeming a membership code.
  Check redemption status in Plan and usage. Promotional memberships end
  without an automatic charge.
- Eligible members can issue or replace guest passes. If the response is
  lost, retrying recovers the same pass. Promotions require the updated
  commerce service with membership terms v3 and grants enabled.
- See hosted Agent ID usage in Agents or with `dmsg agent id quota`. Hosting
  the same ID on several devices uses one account seat. Free, Plus, Pro and
  Max allow 1, 3, 5 and 10 distinct IDs respectively. Existing IDs remain
  usable after a downgrade.

## [1.6.0-beta.2] - 2026-11-22

- Open an existing account on a new device with one encrypted invitation. If
  the login is new to the account, an administrator reviews the login first
  and the device second. A phone can scan requests shown on a desktop.
- Keep the invitation through sign-in and resume confirmed requests after
  temporary failures. Device authorization can finish in the same unlocked
  session when the account key arrives.
- Resume sync after another device rotates the account key. Verify the new
  key before retrying pending writes, and preserve Mail key deletions made
  while the workspace was locked.
- Load cached avatars immediately and fetch missing images in parallel.
  Participants who share an avatar URL use the same download.

## [1.6.0-beta.1] - 2026-11-20

- Use the vault and files with a standalone local account and review imports
  before adding them to the workspace.
- Sign the macOS app, daemon and FSKit secret-files extension with Yiwen AI
  Limited (`63G8VNQPXB`). Both LDC bridges, 1.5.8 and 1.5.10, accept this
  signing team. New official updates require Yiwen's Developer ID.
- Include the provisioned `SecretsFS.appex` in macOS release packages and
  verify it in the notarized update ZIP. Secret-file mounts use macOS 27.

## [1.5.10] - 2026-11-19

- Export selected vault entries and attachments to a password-protected backup
  after approving on the device. Preview an import from desktop, iOS or Android
  and choose which changed entries to restore as separate copies.
- Protect unsaved vault edits when opening Settings. Keep name invitations
  through unlock and show quotes for the current name search.
- Show session status in compact navigation and identify the device permissions
  requested during pairing and approval.
- Cache the owner credential during `dmsg start` and allow more time for
  macOS Keychain prompts after a signing-team change. If credential access
  fails for a running daemon, the command returns the error immediately.

## [1.5.9] - 2026-11-18

- Keep unsent channel drafts when switching conversations. Retry a direct
  invitation in the channel already created, and show when a browser pairing
  invitation has expired.
- Keep file selections across searches, offer retry when a search fails, and
  refresh visible sender names after clearing the display cache.
- Keep inputs after a refused confirmation. When a write has no confirmed
  outcome, open its status or approval history from the explicit review action.
- Preserve local preferences and window placement, and keep composition
  keystrokes in the input when using an input method.
- Update the macOS secret-files volume and cache probe to the current FSKit
  handlers.

## [1.5.8] - 2026-11-18

### macOS signing transition

- Prepare desktop and CLI updates for the move from LDC Labs Limited to
  Yiwen AI Limited. This version still uses LDC's Developer ID signature and
  additionally accepts the specific Yiwen team for future dMsg updates.
- Discover complete releases for the selected update channel without depending
  on GitHub's Latest label. This beta does not replace the planned stable 1.5.8
  bridge required by older stable updaters before the signing-team change.
- Preserve existing workspaces and credential storage. macOS may request
  Keychain permission after the future signing-team change; this release
  does not copy credentials or reset hardware keys.

### Compatibility and localization

- Keep device-to-device file transfers readable by previously released iOS and
  desktop clients when newer file-version metadata is present.
- Read membership terms through the versioned commerce query, including plans
  purchased through Google Play. Requires the matching commerce service upgrade
  before client rollout.
- Improve translated terminology, payment and application deadlines, compact
  labels and punctuation across locales.

## [1.5.7] - 2026-11-14

### Problem feedback

- Report a problem from Settings with a private support letter and up to three
  optional screenshots. Preview images and app information before sending;
  screenshots stay local until Send and use 30-day encrypted sharing links.
- Keep account-local drafts encrypted across navigation and restarts. Retry
  interrupted uploads and sends with their original requests, preserve edits
  after failed saves, and distinguish unconfirmed delivery from success.
- Keep screenshot previews stable while editing and allow unsent reports to
  return to editing without reading unrelated letter history. Sending remains
  subject to the support account's free-inbox policy and contact limits.

### Locking and session controls

- Close the main and approval windows after the global lock shortcut succeeds,
  keeping the tray and daemon running. Open the main window with a retryable
  error if locking fails.
- Keep sidebar login and unlock actions on their own row, with wrapping labels
  and space for session controls in narrow windows and long translations.

## [1.5.6] - 2026-11-13

### File sharing

- Choose whether to show your public profile when creating a file-sharing link.
  The option is off by default and existing links stay anonymous. When enabled,
  anyone with the link can see your profile, even before entering its password.
- Show the saved choice in the links list and file details. The CLI supports
  `--show-profile` for both `files link` and `files cloud link` and reports the
  choice in link output.
- Preserve the choice when restoring or recovering links while keeping their
  encrypted management records readable by previously released clients.
- Requires service support for the optional profile choice before client rollout;
  the public sharing page is released separately.

## [1.5.5] - 2026-11-13

### Global shortcuts

- Configure shortcuts in Settings to open or lock dMsg from another app while
  it is running. Defaults are Command/Ctrl + Shift + Space to open and
  Command/Ctrl + Shift + L to lock. Opening restores the current view; locking
  also works while the window is hidden.
- Record, disable or restore bindings with keyboard controls. Keep working
  shortcuts and the editable draft when a combination is unavailable or saving
  fails, and show the saved bindings in shortcut help.

### Reminders and membership

- Share clearer reminder rows between the bell popover and full page, with
  separate unread and pending-action states and housekeeping in menus. Keep
  unavailable destinations scoped to the reminder being opened.
- Acknowledge the displayed reminder version only after its original content
  is visible in the focused window. Continue the same destination after unlock
  or an explicit account switch; a failed acknowledgement does not block reading.
- Show membership reminders only within the current contract's final 30 days.
  Remove replaced, ended and expired terms from the list, badges and pending
  delivery. Keep 30/7/1-day phase coverage across refreshes and restarts, and
  prevent sandbox renewals from suppressing formal membership reminders.
- Distinguish confirmed subscription expiry from a failed or stale membership
  lookup. Keep unconfirmed benefits and usage from appearing current, label
  TestFlight terms, and refresh membership before retrying usage.

### Workspace guidance

- Update introductions, About and plan guidance across all 23 languages around
  the encrypted private workspace, device sync and scoped AI access. Clarify
  explicit file backups and ICPanda DAO's governance role.
- Explain that on-chain recovery must be enabled in advance, uses a bound login
  and waiting period, and cannot recover unsynced local content.

## [1.5.4] - 2026-11-10

### Reminders

- Keep reminders openable when newer activity arrives after the list loads,
  acknowledging only the displayed version. Reading one letter preserves the
  system notification for other unread letters in the same inbox.
- Mark individual reminders or all reminders across this device's accounts as
  read, directly from the bell popover or reminder page. Clear their badge counts
  while keeping unfinished actions available and message read receipts unchanged.
- Keep read markers across restarts and same-version updates; newer activity
  becomes unread again. Opening a reminder acknowledges its displayed version.
- Route notification registration issues to notification settings and network
  issues to synchronization settings.

## [1.5.3] - 2026-11-10

### Membership

- Restore saved Passkey authorization before loading monthly execution usage
  after local unlock or account switching. Reuse a valid delegation and renew
  it when needed, without requiring a visit to another feature first.
- Show a login action when authorization is actually required, and clear stale
  usage values after a failed refresh. Keep local content available independently
  of online login.

### Message synchronization

- Prevent an older message read from suppressing a refresh requested while that
  read was still running, so newly arrived messages can be fetched promptly.

## [1.5.2] - 2026-11-10

### Account reminders

- Show each local account's unread and actionable reminder count in the account
  switcher, so reminders in another workspace are visible before switching.
- Keep the main-window bell scoped to the active account and ignore reminder
  results from a previous account or session. The Dock and tray retain totals
  across local accounts.

## [1.5.1] - 2026-11-10

### Passkey login and account binding

- Choose an existing Passkey or explicitly create a new one when binding a
  login to an existing account.
- Resume interrupted bindings with the original credential and verified login,
  avoiding duplicate credential creation after temporary failures. Keep retries
  usable throughout the original challenge window.
- When a Passkey reaches its session limit, reset sessions for that specific
  credential and continue login or account binding with the same Passkey.
  Preserve the current local workspace and ignore results from superseded flows.

### Maintenance

- Update Electron and client dependencies, including SQLite and WebDAV support.

## [1.5.0] - 2026-11-09

### Login and local unlock

- Add Passkey registration and login through the system browser on supported
  hardware-bound devices, with automatic renewal when online access is needed.
  Keep Internet Identity available and use the existing account-binding flow
  to add a Passkey identity to an existing account.
- Support signing out locally or confirming with a Passkey to sign out all
  login sessions. Only reaching the session limit prompts this recovery action;
  other capacity errors retain retry guidance. Already-issued delegations can
  remain valid for up to 12 hours after signing out all sessions.
- Use the built-in production Passkey issuer when an existing production
  configuration omits it, while preserving explicit overrides. Server setup
  and real-hardware acceptance remain release prerequisites.
- Keep hardware-protected local reading, search and copying available after
  Internet Identity login expires. Show an optional login action in the account
  menu, including when expiry occurs while unlocked; online actions still
  require a valid login.

### Reliability

- Reject stale results after connection attempts, approval reviews, wallet
  setup and file operations are superseded. Wait for daemon initialization
  before accepting business requests.
- Keep interrupted secret-mount stops retryable until unmounting is confirmed,
  including during lock and sign-out cleanup.
- Settle cancelled wallet activation dialogs and report completed vault imports
  even when their dialog has already closed.

## [1.4.2] - 2026-11-08

### Account recovery

- Keep the recovery policy, pending request and cancellation in Settings ›
  Account recovery. Account security and recovery reminders open this page.
  Show the waiting-period end in local date and time, and reuse the pending
  approval when reviewing a cancellation.
- Clarify recovery controls and approval-key guidance across all 23 languages.

### Privacy and security

- Limit shared vault list previews to usernames or HTTP(S) website hosts for
  account-like items. Do not fall back to notes or arbitrary field values,
  and omit URL credentials, paths and query parameters.
- Restrict Agent vault searches to the metadata available in their results;
  hidden values and note bodies no longer affect search matches.
- Preserve pending logins when callbacks have an invalid origin, format or
  session state. Limit MCP webhook verification-key downloads while streaming
  to prevent oversized responses from being fully buffered.
- Require an independent password for Linux file-library mounts, passed to
  GIO through private stdin. A visible mount URL alone no longer grants access.

## [1.4.1] - 2026-11-07

### Vault

- Keep field values selectable with a direct copy button; use the field menu
  or right-click for large-type viewing, website opening and field references.
  Hide empty fields while reading and keep long values and translated labels
  usable in narrow windows.
- Read long values in a scrollable large-type view. Secret values retain the
  two-click reveal and original one-minute deadline; closing the view clears
  them. Refreshing the same version preserves the open view.
- Keep copy feedback visible above dialogs and keyboard focus on one-time
  codes while they refresh. Clear copied codes when they expire or after
  30 seconds, whichever comes first, and fetch a fresh code if it expires
  during copying.
- Keep vault history in write order when versions share the same timestamp.

### Reminders

- Reconcile reminders on every unlock and prevent delayed message hints from
  reopening already-read messages or replacing verified unread counts.
- Show a message-verification hint and a shortcut to recent reminders instead
  of an indefinite loading label. Verification status follows the selected
  account.
- Suppress expiry reminders for short-lived App Store sandbox subscriptions.

## [1.4.0] - 2026-11-06

### Files

- Share a cloud backup or a file version without a local copy by link. Show
  progress while temporarily downloading and verifying the source; keep these
  reads separate from saved restore jobs.
- Collect files through request links on Plus and higher plans. Create one link
  or a batch of named links, review arrivals and close links from Files. Senders
  can upload in a browser without an account or app.
- Save received files to the library only when requested, with byte progress.
  Each arrival becomes a separate file, even when names match; deleting its
  cloud copy preserves the saved copy. Stop link batches when leaving the page
  or locking the session, and keep unfinished imports separate by source.
- Ask before opening a library file that could run as a program.
- Add `dmsg files cloud link` and `dmsg files request` to the CLI.

### Sync and offline use

- Use live hints to bring vault changes and channel activity to other unlocked
  devices, and synchronize the account's read position across devices. Idle
  clients back off while keeping fallback polling available.
- Retry failed sync automatically and keep a rejected version from blocking
  other work. Resume unanswered sends with their original IDs for up to 24 hours.
- Keep saved content visible during refreshes and show sync status when an
  initial sync, lasting failure or needed action requires attention. Fast unlock
  waits at most one second for the network; file backups and downloads remain
  explicit actions.

### Everyday use

- Open on a first-run page on a device with no account. Views come back where
  they were left, and tabs are part of the route, so back and the sidebar
  return to them. Press ⌘/ for the shortcuts; ⌘1–⌘8 now follow the sidebar's
  order, so ⌘1 is Channels and ⌘3 is Vault.
- Select in lists as in a file manager: ⌘ or Shift click, Shift with the arrows,
  ⌘A, Enter, Delete and Esc. Selection mode and its checkboxes are gone.
- Copy a secret with one click. Showing one still takes two.
- Move Credential use and the other secret workflows from Approvals into Vault
  (`/vault/<workflow>`).
- Keep the text of sent letters for their sender. Search letters, reply, and read
  an order's state in words.
- Open links in messages and letters after seeing their real address. The bell
  in the title bar lists the latest reminders, and each one opens what it is about.
- Lock on screen lock or sleep, on by default, and choose the idle time in
  Settings › Security. The approval window closes itself after its last request.
- Localize the menus; restore the window's place and size; say what closing the
  window does the first time; offer a retry and details when the daemon cannot
  start.
- Drag list widths, drag files out of the library, preview them with Space and
  paste images into a message.

### Performance

- Load each window, view and language on its own. The approval window no longer
  loads the main window's code and every catalog.
- Stop scanning every list on each key in the command palette. Page long Vault
  lists, and reread a bounded message page while a channel is open.

### Fixes

- Clear reminder names, link confirmations and retained drafts on session changes.
- Apply Delete to the selected vault items, including a single remaining selection.
- Refresh edits to earlier messages and order states after letter payments.
- Restore vault filters after loading and retain the original order when retrying a restored letter draft.
- Stop pasted images failing with an invalid input error.
- Stop a dialog closing on a stray click outside it.
- Keep at most four toasts on screen.

## [1.3.3] - 2026-11-04

### Fixes

- Clear the macOS Dock badge when the configured notification count is zero.
  Pending verification no longer leaves a dot or overrides actions-only mode.
- Restore reading and upgrade proposals for multisig wallets created before
  per-device member bindings, while preserving certificate and payload validation.
- Show wallet upgrade proposal progress and failures beside the selected release,
  prevent duplicate submissions and keep long release notes readable in narrow
  windows.

## [1.3.2] - 2026-11-02

### Sync and offline use

- Start account sync independently of mailbox, backup and mount maintenance,
  so a newly authorized device can receive its content promptly after unlock.
  Show first-sync stages, counts and downloaded bytes until the initial
  baseline is verified; empty lists explain when content is still arriving.
- Recover missing inbox keys through the same incremental receive path.
  Manual retries preserve pending uploads and honor server retry deadlines;
  sync status and Settings share progress and the last successful sync time.
- Keep normal account sync to one status line, with the last successful sync
  in its tooltip. Failures retain pending work, retry details and storage
  actions. Remove the file sidebar's persistent optional-backup warning;
  device-binding decisions still explain which content is only on this device.

### Files

- Resume explicit cloud backups and queued downloads after locks, restarts
  and transient failures, retaining the original jobs and acknowledged blocks.
  Run transfers independently of routine maintenance and remove whole-file
  desktop timeouts that could interrupt large transfers.
- Show cloud confirmation and verification separately from transferred bytes.
  Keep failed jobs available for retry or cancellation, preserve cancellation
  while earlier work finishes, and offer retry only for saved transfer jobs.
- Report terminal success or failure for synchronous CLI downloads as well as
  queued transfers.

### Channels

- Keep pending and delivered outgoing messages on the right. Cache visible
  participants' names and avatars, and keep titles and actions usable in
  narrow windows and right-to-left layouts.
- Align reply, copy, edit, withdrawal and local hiding actions, and remove
  report and block entries from channel message menus.

### Updates

- After an update waits for unfinished work, offer an explicit restart that
  preserves saved tasks for the new daemon to resume after unlock. This lets
  users install a fix when an older version cannot finish a pending rotation.
  Deferring remains the default; a failed stop request cannot trigger installation.

## [1.3.1] - 2026-11-02

### Sync and offline use

- Show saved display data before refreshing it, and retain verified message
  attachments for offline reading. Cache clearing removes reconstructible
  data while preserving vault records, messages, library copies and pending work.
- Enable debounced vault synchronization by default. Message bodies refresh
  for visible channel and inbox views; file backup and restore remain explicit.
- Pull incremental account changes after a verified snapshot instead of
  fetching the full inventory on every sync. Interrupted snapshots resume,
  while initialization and recovery retain full verification.
- Keep reads available when uploads hit storage limits or server backpressure.
  Show pending changes, the last successful cloud sync and retry status
  separately from the local daemon connection.

### Channels

- Load recent verified messages before older history. Keep sends running
  across navigation and the composer available while delivery is pending.
- Reconcile slow or lost acknowledgments using the original message ID.
  Retrying a queued attachment retains its original file version even if
  the library copy has changed, preventing duplicate sends and retry conflicts.
- Separate message refreshes from attachment metadata and delivery-report work.

### Devices and files

- Move device authorization to Devices, with invitations that iOS can scan
  through an encrypted, short-lived relay mailbox and direct authorization
  request scanning. Enrollment still requires the existing approval flow.
- Complete device enrollment on older account homes with compatible root
  bundles, and resume approved enrollments after partial failures.
- Support explicit cloud backups up to 1000 MiB per file for eligible Max
  accounts; Free, Plus and Pro retain the 100 MiB limit. Membership cards
  show these limits, and existing backups remain restorable after a downgrade.
- Keep channel attachment pickers within the separate 100 MiB sharing limit.
  Long filenames leave sizes readable, including in right-to-left layouts.
- Preserve last-copy deletion protection after cache clearing and keep
  restore and verification chunks available until their operations finish.

### Desktop fixes

- Keep account selection in the global account switcher and remove alternate
  account entry points from settings, reminders and the command palette.
- Use loading rings for sync and unlock progress, and remove optional-backup
  reminders from Devices.
- Show closed membership orders as Ended instead of promising a refund.
  Unpaid orders can enter the same terminal state after a timeout; refund
  balances and transfers remain available under Payments → Advanced.

## [1.3.0] - 2026-11-01

### Updates

- Rename Team wallets to Multisig wallets and clarify personal and shared
  asset management, approval thresholds and device co-signing. Update wallet
  descriptions, empty states and related labels in all 23 locales.
- Add an opt-in Beta channel in Settings › About dMsg, saved only on this
  installation. Stable remains the default, including on a manually installed
  beta. Leaving Beta cancels pending beta downloads and waits for a newer
  stable release without downgrading.
- Select complete client releases by SemVer across stable and beta publication
  order. Cancelled or late checks cannot restore an ineligible install; an
  installation waits for the daemon to become idle as before.
- Compare beta sequence numbers correctly when installing or starting the
  shared daemon. A packaged desktop refuses an older runtime. Homebrew-managed
  installations update through Homebrew and cannot opt into Beta.
- Publish beta releases as GitHub prereleases without changing Latest or
  Homebrew. Verify package manifests and checksums before publishing a draft;
  new client release tags no longer use the `dmsg-v` prefix.

### Fixes

- Notification settings stay on the current account instead of offering a
  separate account picker. Agent Mail alerts use individual rows with
  wrapping names, copyable IDs and an explicit empty state.
- Recover stalled HTTP/2 connections after a network change, allowing read
  retries to reconnect within their existing retry budget. Writes with an
  uncertain outcome are not automatically replayed.
- Fix CLI update checks when GitHub's latest-release response contains a
  stable tag without draft or prerelease flags. Explicit drafts and
  prereleases remain excluded from stable updates.

## [1.2.1] - 2026-10-31

### Fixes

- Fix `INTEGRITY_FAILED` when opening Signatures & approvals after upgrading
  to 1.2.0 with older wallet approvals in the local history. Wallet proposal
  and cosigning records now read snapshots saved before per-device bindings
  were introduced, while preserving their original bytes and approved digests.
  Existing history remains available without clearing local data.

## [1.2.0] - 2026-10-31

### Security and recovery

- New accounts start with on-chain recovery disabled. An unlocked
  administrator device can explicitly enable or disable it in Security,
  with an approval and content-key rotation. Existing accounts retain
  their previous recovery setting.
- Recovery through a bound login is available only if it was enabled
  before all authorized devices were lost. Disabling it cancels pending
  recovery and removes the recovery envelope from the new content root.
  Losing every device with recovery disabled leaves content unrecoverable.
- Supported devices now bind the local workspace to hardware by default
  during setup and login, while preserving an explicit unbind preference.
  Failed or cancelled hardware authentication does not fall back to
  login-only unlocking.
- Obsolete local key wrappings are checkpointed out of SQLite's write-ahead
  log after key changes. Incomplete cleanup is retried before unlocking;
  copies made before the upgrade are not erased by this change.
- Interrupted recovery and recovery-policy changes remain resumable when
  root upload or rotation fails. The daemon also avoids a worker-stack
  overflow in the recovery approval path.

### Notifications

- A shared Reminders view collects channel and inbox activity, approvals,
  recovery alerts, Agent Mail and wallet events. Notification settings add
  account preferences, quiet hours, timed mutes and snoozes.
- New installations opt in to notifications; existing installations retain
  their previous selected-account alerts. Enabling another account explains
  the shared-device relationship before registering it with the service.
- Notifications can reach enabled accounts that are not currently selected.
  Opening one returns to its original account and current business state;
  viewing the reminder list does not mark messages as read.
- Locked summaries contain no message content and are cleared after unlocked
  reconciliation. Badge counts remain available for the selected account
  even when alerts are disabled, and receiver cleanup survives account removal.

### Device replacement and files

- Guided device replacement works when the account is already at its device
  limit. A request can be copied or scanned as a QR code; the handover tracks
  device approval, keys, local content, wallet bindings and native addresses
  before the old device is revoked. Tasks survive restarts.
- Direct encrypted transfers move the Files library between authorized
  devices, using local-network discovery on macOS or an entered address.
  Interrupted transfers resume in the same session. Export requires an
  approval bound to the receiving device, session and file manifest.
- Workspaces copied to another machine are detected and kept read-only for
  supported import or recovery flows. They cannot silently continue as the
  original device. A running transfer is preserved when a handover resumes.
- Files and device settings show unbacked local versions, changes waiting
  to sync and the last successful sync, so a handover can identify content
  that would otherwise be left behind.
- Handovers no longer fail because another device created a team wallet,
  and wallet access is retained until the required native-address moves finish.

### Team wallets

- Wallet bindings are tracked per device. Owners can remove lost-device
  bindings, move them during replacement and rotate cosigner keys without
  changing the cosigner identity. Lost keys can be replaced through an
  administrator proposal with the required delay.
- Imported signing packets identify signatures made by superseded keys
  as stale and require those cosigners to sign again.
- Creating a hardware cosigner no longer silently falls back to software.
  Software keys require an explicit choice.
- Native Taproot keys and signing support address migration to a new
  device, including proposal-by-proposal transfers and L1 or time-eligible
  L2 sweeps. The desktop shows this device's native-key protection and the
  addresses still awaiting migration.

### Desktop

- SSH/Git credential approvals and related secret reviews render correctly
  in the separate approval window. Long translated badges and decision
  buttons wrap at the minimum window size.

### Upgrade notes

- Device succession and explicit recovery policies require the matching
  `dmsg_user` update. Deploy cloud and public-reader support before enabling
  the new account state; older clients must update before reading schema-5
  accounts or version-3 root bundles. Existing version-2 bundles remain readable.
- Per-device wallet bindings and cosigner replacement require the matching
  wallet contract. Remote notifications depend on the service advertising
  support and the user enabling them; a client upgrade alone does not deploy
  or activate these services.

## [1.1.4] - 2026-10-28

### Desktop

- The desktop and approval windows now support 23 locales. New choices include
  Traditional Chinese, Hindi, Indonesian, Brazilian Portuguese, Japanese,
  German, Korean, Italian, Turkish, Vietnamese, Thai, Filipino, Malay,
  Bengali, Urdu, Polish and Dutch. Urdu uses a right-to-left layout.
- Translations use more natural wording and consistent terms for approvals,
  cryptographic keys, wallets and storage.
- The sidebar scrollbar sits beside the divider, with the same content
  spacing in left-to-right and right-to-left layouts.
- Closed output pipes from a terminal or launcher no longer cause a
  main-process error when the app writes a log message.

### Membership

- Plan benefits show active-device allowances: Free 2, Plus 3, Pro 5 and
  Max 10. Team-wallet creation quotas come from the wallet hub's configuration,
  and plan cards adapt to narrow windows.
- If wallet quotas cannot be read, other plan benefits remain visible and
  wallet quotas show as unknown. Refresh retries the catalog immediately,
  allowing the display to recover without waiting for a cached error to expire.

### Upgrade notes

- Enforcing the new-device limits requires the corresponding `dmsg_user`
  upgrade. Revoked devices free a slot; existing devices remain usable after
  expiry or downgrade, and revocation, recovery and root rotation remain
  available. Previously committed enrollments retain their operation receipts.

## [1.1.3] - 2026-10-28

### Desktop

- The tray icon adds a padlock while the account is locked. The approval
  badge stays visible beside it, and connecting or setup states show no lock.

### Files

- The Cloud storage page is removed. Membership still shows storage usage,
  and Files keeps the Links and Cloud backups pages.
- Links searches by name or ID, copies active links and revokes them after a
  confirmation. A failed revocation keeps its error for a retry; replies that
  arrive after locking or leaving the page are dropped.
- Links reads the relay when it opens or on Refresh. Library changes,
  background backups included, only re-read the saved list.
- File details no longer list cloud copies, and sharing only notes how many
  copies of the version already exist.

### Account setup and uploads

- Upload deadlines stay five minutes below the relay's 24-hour limit, so a
  device clock slightly ahead of the relay no longer fails account setup,
  sync, backups, links or avatars with `RESULT_EXPIRED`.
- When the initial root upload expires, setup checks the old upload first,
  reuses it if it was committed, and otherwise retries once under a new
  upload ID with the same root, bundle and reservation. Setup plans saved by
  earlier versions resume the same way.

### Daemon

- `files/storage`, `files/storage_refresh` and `files/storage_action` are
  deprecated. They still answer explicit callers; the desktop no longer
  uses them.

## [1.1.2] - 2026-10-27

### Desktop

- New windows open Channels by default.
- Settings show the current configuration before opening an editor for a
  specific task. Profile, device, account security, file, browser connection
  and migration pages explain the next action and keep drafts after failures
  or background refreshes.
- Unchanged or invalid settings cannot be submitted. Signing limits and
  purposes share one approval; pending changes show their request status
  until they finish, and cancelling a system dialog no longer reports success.
- Opening a local file cleans up an unfinished temporary copy if the operation
  is interrupted.

### Team wallets

- Code management distinguishes the installed version from an accepted
  version waiting for installation, without displaying internal debug text.
  An already accepted version no longer offers a duplicate upgrade proposal.
- Installation progress, failures and completion appear beside the install
  button. Pending installation prevents duplicate clicks; a failed attempt
  offers a state refresh and can be retried.
- A completed installation updates the displayed version immediately. Older
  reads cannot overwrite that result, and leaving the page discards late
  feedback.

### Membership

- App Store terms are identified as managed by Apple. While such a base term
  is active, plan cards do not offer cash or PANDA renewals, upgrades or
  switches, and do not show a separate renewal window.

### Upgrade notes

- Installing an already accepted upgrade from a `canisters-v3.1.0` wallet
  requires the wallet-hub fix from this source. Upgrade the hub first, then
  install the accepted wallet version; no new proposal or approval is needed.
- The service-side refusal of overlapping App Store and cash/PANDA base
  terms requires the corresponding `dmsg_commerce` update.

## [1.1.1] - 2026-10-26

### Credential use

- The credential pages open on one compact navigation row. Sources are chosen
  from searchable pickers that show names and IDs, never values; empty pages
  explain how to set up each workflow.
- Approvals show structured summaries, health findings link to the item or
  setting to fix, rotations list their steps in order, imports report what
  they created, and device activity filters by status, type and period with
  stable pages.
- Each workflow loads, fails and retries on its own. A snapshot or mount
  preview no longer applies once its inputs change, a failed import keeps the
  masked input, and results that arrive after leaving a page are dropped.
- A rotation offers "new credential created" only once the field's value
  actually changed; editing only the item's title no longer enables it. The
  daemon compares the values without returning them.
- Health reports and cloud storage's sharing management read file share links
  created by earlier versions again; they failed with an integrity error.

### Account security

- Fast unlock waits for Touch ID without holding the daemon, so other windows
  and commands keep answering while the prompt is open. Locking or switching
  accounts meanwhile cancels the unlock, and a failed unlock clears the
  previous account's views.
- When the account requires an approval-key signature for an action, a device
  without the registered key refuses before sending, instead of leaving the
  user home to reject it. Replacing a required approval key asks for Touch ID
  once, with the stricter setting of the old and new key.

### Desktop

- Choices, dates, sliders, progress bars and confirmations use the app's
  themed controls everywhere, with persistent labels. Settings fields share one
  layout, failed edits keep their drafts, invalid date ranges are refused, and
  dialogs and popovers stay inside narrow windows.
- File and Vault item details keep IDs at the end, with shorter version chips;
  tooltips and copies still give full values. File places open in a dialog and
  toolbar actions wrap, so details stay readable in narrow windows.
- When this Mac joins an account as a new device, onboarding also shows the
  pairing request as a QR code.
- Saving a channel attachment to Files checks the Files size limit before
  downloading and re-encrypts it chunk by chunk, instead of holding the whole
  file in memory.

## [1.1.0] - 2026-10-25

### Credential use

- Signatures & approvals → Credential use lets programs, Git and agents use
  a Vault credential without receiving the Vault. Every use is an approval
  request; approvals and history never hold values. Fields are referenced as
  `dmsg-secret://<account>/<item>/<field>`, Files versions as
  `dmsg-file://<file>/<version>`.
- `dmsg run` delivers referenced fields and file versions to one approved run
  of a program, as environment variables (`--env-file`, references only) or as
  inherited sequential pipes (`--file`, up to 8 files of 8 MiB each). The plan
  binds the program, its arguments, working directory and sources; a change to
  any of them, to the credential or to the session before the start voids it.
- SSH and Git: an Ed25519 key generated in the Vault signs through
  `dmsg secrets ssh socket` with one approval per signature, for commit
  signing (`git_sign`) and SSH login (`ssh_auth`, session-bind only, no agent
  forwarding). The private key never leaves dMsg.
- Secret files: a project mapping mounts `.env` content and Files versions as
  ordinary paths whose reads wait for approval (on macOS a window of at most
  60 seconds per file and user, on Linux per open handle, over FUSE). On macOS
  it needs the "dMsg secret files" extension; the Secret files page explains
  how to turn it on in System Settings, and each start failure names its
  cause. A mount never falls back to a plaintext file.
- Agents: a device-local policy lets an agent ask to create a GitHub issue with
  a concealed token (MCP `dmsg_secret_use_request`, `dmsg_secret_use_status`,
  `dmsg_secret_use_cancel`). The approval shows the repository, title and body;
  the agent gets the issue number and URL, never the token. An uncertain
  result is `lost` and is never sent again.
- Secret snapshots copy chosen fields, notes and attachments of one item to a
  link (one day and one download session by default; 6 minutes to 7 days, 1 to
  100 sessions) or to a channel. Nothing is selected by default, recipients
  import verified copies as new items, and copies cannot be recalled.
- Health and discovery reviews findings, scans a chosen directory for
  `.env`-style credentials to import, lists the policies, grants, mounts, SSH
  bindings and snapshots that use a field, and tracks a rotation through
  upstream revocation, checking that list again before it completes.
- File details and Vault items show complete, copyable IDs. Files copy
  version references; fields get value-free references from the daemon.
  Walkthrough (Chinese): [credentials, file references and developer
  workflows](../../docs/dmsg_secrets_tutorial_zh.md).

### Account security

- Approval keys: a Mac can register a Secure Enclave approval key, and the
  account can require its signature for account, device and Agent principal
  control, optionally also payments and attestations. The user home verifies
  it, so a stolen software device key and login are no longer enough. A login
  recovery retires every key and clears the policy.
- Device-bound unlock makes login unlock also need this Mac's Secure Enclave
  secret, as fast unlock does; Touch ID only removes the password fallback. A
  fingerprint state that cannot be read counts as unknown, not changed, so a
  temporarily unavailable Touch ID keeps the key.
- Pairing a device and changing its capabilities are high-risk approval
  requests, like revoking one; the approval shows the device, role and
  capabilities.
- Pending recovery alerts: the daemon checks the selected account's certified
  recovery status about once a minute, also while locked. The desktop notifies
  once per request, without account details, and opens Account security to
  cancel it; `dmsg status` warns as well. Alerts need the daemon and desktop
  running, the device online and notifications allowed.

### Desktop

- Profiles, names, the account, membership, wallets, Inbox policy and cloud
  storage open from encrypted, account-local display snapshots and refresh in
  the background. Settings → Files → Display cache shows and clears them;
  locking or switching accounts takes them off screen.
- Legacy migration waits until the account is ready and says which setup step
  remains. An interrupted initial account setup resumes on the same account.
- Team wallets with hundreds of proposals load their history again: the
  history cache is stored in pages.
- The Chinese interface calls the vault 保险库.

### Upgrade notes

- Approval keys add fields to the user home's account (`dmsg_user` schema 16,
  canisters 3.1.3). This client cannot read the account from an older user
  home, so upgrade the user homes first.
- Opening a secret snapshot link in a browser needs the website's share page
  from this source.
- On macOS, secret files need a dMsg.app whose daemon and extension are signed
  by the same team, as packaging checks. The extension stays off until turned
  on in System Settings.

## [1.0.2] - 2026-10-24

### Team wallets

- The wallet is organized in four sections: Overview, Assets and addresses,
  Transactions and proposals, and Team and security. History and audit open
  from transactions; runtime and code management from team and security.
  Transfers open in a dialog that keeps the draft.
- Policies take durations in days, hours and minutes (decimals included) and
  amounts at each asset's precision. Reviews show the network, the settlement
  and the highest total spend before anything is proposed.
- Policy usage per asset (approved but unexecuted reservations, amounts
  executed in the last 24 hours), a complete pending queue that does not
  depend on the first page of history, history filtered by number, asset,
  recipient, note and date with CSV export (spreadsheet formulas escaped),
  and bookkeeping notes kept encrypted on this device, never shared, approved
  or sent as a memo. Daemon methods `wallet/queue`, `wallet/history`,
  `wallet/policy_usage` and `wallet/notes`.
- Cosigner setup in four steps (generate, register, bind, test). The key
  self-test (`wallet/cosigner_test`) signs and verifies a random local
  challenge and builds no transaction.
- Approval and cosigning read the certified proposal and judge expiry and
  delay against the certified wallet version and the current time. Approval
  tickets show labels, canister methods and other proposer text exactly as
  proposed; only booleans and enumerations are translated.
- Payment recovery: an ICP/ICRC transfer with an unknown result is reconciled
  against the ledger block you name (`wallet reconcile-transfer`), never paid
  again. An interrupted activation whose code was not installed can be
  aborted and refunded (`wallet abort-activation`). Surplus and late
  activation deposits stay listed and claimable. A pending EVM transfer offers
  cancel or release bound to that proposal and nonce, and a Solana address can
  get a durable nonce account.
- Native EVM transfers estimate gas from the final call, so a contract
  recipient is no longer treated as a 21,000-gas transfer. An independently
  decoded EVM cancellation must match the nonce of the approved intent.
- Fixes: Bitcoin transfers take at most 16 recipients, as the wallet does; a
  memo hidden after changing the number of sources or recipients is no longer
  sent; Transfer loads token metadata and the address book from every tab; the
  wallet header keeps its name readable in narrow windows.
- Creating a wallet from the desktop stays paused. Existing wallets, joining,
  continuing activations and refunds work as before.

### Agents

- Agent Protocols 0.12.6. Publishing a mailbox first commits its encrypted
  keys to a checkpoint, and every connector call restores from the last
  checkpoint, so a restart or a lost reply no longer leaves a mailbox whose
  keys were never saved.
- Mailbox recovery: Agents → Mail → Recover mailbox records reads retained
  records from the relays you enter, page by page (from `dmsg ap` or MCP,
  `agent_protocols_mail_mailboxes_list` with `host`). It shows missing keys
  and pending routes. It restores records, not keys or message text; a
  mailbox without its key can be closed or have its key rotated but not
  renewed, and background push skips it.
- The owner's view of public Agent Profiles keeps verified pins across
  restarts and services, refusing rollbacks, conflicting envelopes with the
  same nonce and cross-origin discovery.
- A controller's definitive `409 nonce_not_greater`, as when another device
  used a higher nonce, allows one journaled re-sign under the same approval
  instead of failing it.
- An agent with `vault.write` can no longer reveal a concealed or one-time
  password field by changing its type. It can still set a new value or remove
  the field; any other type is refused with `FORBIDDEN`.

### Network recovery

- IC queries, status reads and relay GETs share one bounded retry policy
  (three attempts, 5 seconds each, 12 seconds in all). Chunk reads and file
  downloads allow 30 seconds per attempt and 60 in all, so slow links can
  finish a chunk. Writes are sent once: a lost reply stays
  `EXECUTION_UNKNOWN` for the journals to reconcile and is never replayed.
- During an outage the desktop keeps loaded content, shows one
  reconnecting or offline notice and retries reviewed reads in the background
  after 5, 10, 20, 40 and 60 seconds, starting afresh for each outage. Locking,
  switching accounts or losing the daemon drops the queue. Identical
  concurrent calls share one request; reads time out after 45 seconds and
  writes after 180.
- A write that could not reach the network reports `UNAVAILABLE` and asks to
  be tried again. Notices use localized text, never raw transport messages,
  URLs or tokens; integrity and permission failures stay errors.
- An unlocked account retries a failed sync (`NETWORK_UNAVAILABLE`,
  `UNAVAILABLE`, `EXECUTION_UNKNOWN`) after 60 seconds, even with periodic
  sync off.
- `dmsg logs` records the failing subsystem, an allowlisted cause, the HTTP
  status and the failed sync stage, never parameters, IDs, URLs or messages.
  On Unix the log directory is owner-only and new log files are mode 0600.

### Desktop

- Simpler surfaces: one style of icon tools and panel closes, no decorative
  frames or static shadows, with boundaries kept for inputs, focus, risk and
  floating layers. Agent maintenance actions and read failures are gathered
  in one place, and membership summaries are compact.
- Vault list previews show a user name, a web address's host or the item
  type, never notes, hidden fields or credentials in URLs.
- Long mail addresses no longer overflow.
- macOS: a Secure Enclave failure keeps its native `OSStatus` code for
  diagnosis.

### Upgrade notes

- Policy usage, transfer reconciliation and activation abort call methods
  added in the `dmsg_wallet` and `dmsg_wallet_hub` canisters of this source,
  together with their safety fixes (membership changes invalidate unexecuted
  proposals, spending reservations last until a definite outcome, a Solana
  retry cannot pay twice, upgrades and code locks are serialized). Upgrade
  wallet instances through the hub first, then the hub. Until then the
  desktop shows policy usage as unavailable and the other two are refused.
- Cancel or release proposals created before that upgrade, which do not name
  their target proposal, must be created again.

## [1.0.1] - 2026-10-23

- Connect an MCP client adds Codex (`codex mcp add`, or TOML for
  `~/.codex/config.toml`, shared by the Codex CLI and the ChatGPT desktop) and
  Anda bot (`mcp.json`) to Claude Code and generic `mcpServers` JSON. It
  explains Anda's optional `events.webhook_ingress` flag and the
  `events.endpoint` grant its event automations need. See
  [Connecting MCP clients](../dmsg_cli/README.md#connecting-mcp-clients).
- An Agent ID without a published profile suggests asking the agent to
  publish one; the Chinese interface calls agent profiles 档案.
- Capability grants: suggestions are clickable and never added twice, `<…>`
  target placeholders are selected for editing, and a capability with an
  unfilled placeholder cannot be granted.

## [1.0.0] - 2026-10-23

The first release of the dMsg client.

[2.4.1]: https://github.com/ldclabs/ic-panda/compare/2.4.0...2.4.1
[2.4.0]: https://github.com/ldclabs/ic-panda/compare/2.3.0...2.4.0
[2.3.0]: https://github.com/ldclabs/ic-panda/compare/2.2.8...2.3.0
[2.3.0-beta.1]: https://github.com/ldclabs/ic-panda/compare/2.2.8...2.3.0-beta.1
[2.2.8]: https://github.com/ldclabs/ic-panda/compare/2.2.7...2.2.8
[2.2.7]: https://github.com/ldclabs/ic-panda/compare/2.2.6...2.2.7
[2.2.6]: https://github.com/ldclabs/ic-panda/compare/2.2.5...2.2.6
[2.2.5]: https://github.com/ldclabs/ic-panda/compare/2.2.4...2.2.5
[2.2.4]: https://github.com/ldclabs/ic-panda/compare/2.2.3...2.2.4
[2.2.4-beta.1]: https://github.com/ldclabs/ic-panda/compare/2.2.3...2.2.4-beta.1
[2.2.3]: https://github.com/ldclabs/ic-panda/compare/2.2.2...2.2.3
[2.2.2]: https://github.com/ldclabs/ic-panda/compare/2.2.1...2.2.2
[2.2.1]: https://github.com/ldclabs/ic-panda/compare/2.2.0...2.2.1
[2.2.0]: https://github.com/ldclabs/ic-panda/compare/2.1.1...2.2.0
[2.1.1]: https://github.com/ldclabs/ic-panda/compare/2.1.0...2.1.1
[2.1.0]: https://github.com/ldclabs/ic-panda/compare/2.0.0...2.1.0
[2.1.0-beta.3]: https://github.com/ldclabs/ic-panda/compare/2.1.0-beta.2...2.1.0-beta.3
[2.1.0-beta.2]: https://github.com/ldclabs/ic-panda/compare/2.1.0-beta.1...2.1.0-beta.2
[2.1.0-beta.1]: https://github.com/ldclabs/ic-panda/compare/2.0.0...2.1.0-beta.1
[2.0.0]: https://github.com/ldclabs/ic-panda/compare/1.6.4...2.0.0
[2.0.0-beta.1]: https://github.com/ldclabs/ic-panda/compare/1.6.4...2.0.0-beta.1
[1.6.4]: https://github.com/ldclabs/ic-panda/compare/1.6.3...1.6.4
[1.6.3]: https://github.com/ldclabs/ic-panda/compare/1.6.2...1.6.3
[1.6.2]: https://github.com/ldclabs/ic-panda/compare/1.6.1...1.6.2
[1.6.1]: https://github.com/ldclabs/ic-panda/compare/1.6.0...1.6.1
[1.6.1-beta.2]: https://github.com/ldclabs/ic-panda/compare/1.6.0...1.6.1-beta.2
[1.6.1-beta.1]: https://github.com/ldclabs/ic-panda/compare/1.6.0...1.6.1-beta.1
[1.6.0]: https://github.com/ldclabs/ic-panda/compare/1.5.10...1.6.0
[1.6.0-beta.4]: https://github.com/ldclabs/ic-panda/compare/1.6.0-beta.3...1.6.0-beta.4
[1.6.0-beta.3]: https://github.com/ldclabs/ic-panda/compare/1.6.0-beta.2...1.6.0-beta.3
[1.6.0-beta.2]: https://github.com/ldclabs/ic-panda/compare/1.6.0-beta.1...1.6.0-beta.2
[1.6.0-beta.1]: https://github.com/ldclabs/ic-panda/compare/1.5.10...1.6.0-beta.1
[1.5.10-beta.1]: https://github.com/ldclabs/ic-panda/compare/1.5.9...1.5.10-beta.1
[1.5.7]: https://github.com/ldclabs/ic-panda/compare/1.5.6...1.5.7
[1.5.6]: https://github.com/ldclabs/ic-panda/compare/1.5.5...1.5.6
[1.5.5]: https://github.com/ldclabs/ic-panda/compare/1.5.4...1.5.5
[1.5.4]: https://github.com/ldclabs/ic-panda/compare/1.5.3...1.5.4
[1.5.3]: https://github.com/ldclabs/ic-panda/compare/1.5.2...1.5.3
[1.5.2]: https://github.com/ldclabs/ic-panda/compare/1.5.1...1.5.2
[1.5.1]: https://github.com/ldclabs/ic-panda/compare/1.5.0...1.5.1
[1.5.0]: https://github.com/ldclabs/ic-panda/compare/1.4.2...1.5.0
[1.4.2]: https://github.com/ldclabs/ic-panda/compare/1.4.1...1.4.2
[1.4.1]: https://github.com/ldclabs/ic-panda/compare/1.4.0...1.4.1
[1.4.0]: https://github.com/ldclabs/ic-panda/compare/1.3.3...1.4.0
[1.3.3]: https://github.com/ldclabs/ic-panda/compare/1.3.2...1.3.3
[1.3.2]: https://github.com/ldclabs/ic-panda/compare/1.3.1...1.3.2
[1.3.1]: https://github.com/ldclabs/ic-panda/compare/1.3.0...1.3.1
[1.3.0]: https://github.com/ldclabs/ic-panda/compare/dmsg-v1.2.1...1.3.0
[1.1.0]: https://github.com/ldclabs/ic-panda/compare/dmsg-v1.0.2...dmsg-v1.1.0
[1.0.2]: https://github.com/ldclabs/ic-panda/compare/dmsg-v1.0.1...dmsg-v1.0.2
[1.0.1]: https://github.com/ldclabs/ic-panda/compare/dmsg-v1.0.0...dmsg-v1.0.1
[1.0.0]: https://github.com/ldclabs/ic-panda/releases/tag/dmsg-v1.0.0
