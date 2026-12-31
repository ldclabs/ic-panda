# dMsg for Android changelog

The app version and build number are set in [app/build.gradle.kts](app/build.gradle.kts).

## 2.4.1

### Build 34 — 2026-12-31

- Upgrade `mail_model` to 1.0.0 (`DMG6` + `MMC3`, `ENGINE_REV = 9`) and add
  six-way on-device Inbox categorization (`Primary`, `Updates`, `Purchases`,
  `Promotions`, `Social`, `Forums`) across `dmsg_client`, `dmsg_mobile` and
  Android:
  - Sync category preferences, bounded sender rules (up to 256 authenticated
    senders without spoof or phishing warnings) and bounded per-message
    overrides (up to 512 entries) via a `VRK_g`-encrypted CRDT vault object
    (`kind = "mail_categories"`) with offline local staging, master and
    per-category toggles (folding disabled categories into `Primary` while
    preserving provenance), and deletion-preserving sync.
  - Keep `email-item:<id>` rollback-safe, incrementally backfill older engine
    revisions locally in bounded 500-message batches without dropping verdicts
    or categories for uncached bodies, load guard context once per header-index
    page, and refresh the mail list when category changes sync from another
    device.
- Update the Android email UI and Email Settings across all 23 locales:
  progressively disclose the Inbox category bar (defaulting to `All` and
  remembering the last selection), display neutral non-`Primary` category tags
  in `All` and search views, provide single, batch and reader recategorization
  with an "Always for this sender" rule prompt, add Inbox categories and Spam
  filtering settings, restore folder and search pagination after choosing a
  category, and prevent departing mail rows from drawing over the search field
  during quick category switches.
- Give phone lists the full screen while scrolling down: retreat the top search
  bar and bottom navigation bar as a list scrolls down (keeping the floating
  action button visible) and return them on upward scroll, while staying pinned
  at the top, in short lists, during search or selection, on wide windows and
  with TalkBack; preserve scroll position in Mail and Contacts lists when
  returning from a detail view.

## 2.4.0

### Build 33 — 2026-12-30

- Add client-side anti-phishing, BEC impersonation detection and personal spam
  filtering powered by `mail_model` 0.2.1 (`DMG5` + `MMC2`), running offline on
  device in a single pass with HTML sanitization so the guard judges the exact
  sanitized copy shown in the reader:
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
    reputation signals (`InboundReputation`) and a privacy-preserving,
    `VRK_g`-synced CRDT Naive Bayes sketch (`kind = "mail_guard"`) trained from
    Screener decisions and explicit `Mark as spam` / `Not spam` feedback,
    reconciling offline votes across devices without letting Screener allows
    dismiss active phishing warnings.
- Update the Android email UI and localization sources across all 23 locales:
  unmask external sender addresses and block automatic remote images when
  phishing warnings fire, show structured phishing and spam banners with
  one-tap `Not spam` and `Mark as spam` actions, and fold suspected spam into a
  collapsible group in Screener and open inboxes while excluding collapsed rows
  from Select All.
- Keep `mail_guard` verdicts and list/auto-submitted flags in rollback-safe
  companion records compatible with 2.3.0 clients and refresh cached verdicts
  automatically when opening messages.

## 2.3.0

### Build 32 — 2026-12-27

- Streamline device authorization and replacement: introduce single-mailbox
  `dmsg-device-invite/4:` invitations, unified `dmsg-device-enroll/1` request
  packets, 8-hex comparison codes, `@handle`/AccountId active join resolution,
  plan quota preflight, quota-full atomic device replacement, encrypted device
  name/platform sync (`device_meta`), single-approval `EnrollDevice` on
  upgraded user homes (with automatic fallback for older homes), and
  auto-trimmed self-replacement handovers—removing manual Principal and
  device-ID retyping.
- Fix CameraX QR scanning on portrait high-megapixel devices by replacing
  deprecated `imageAnalysisTargetSize` with a sensor-oriented
  `ResolutionSelector` and stride-downsampling fallback, adding a viewfinder
  overlay, flashlight toggle and target-specific guidance across all 23 locales,
  plus downsampled, center-cropped and inverted QR decoding passes in
  `dmsg_client`.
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
- A push that arrives while the app is open is shown there or after you leave,
  instead of being lost.
- Changing one notification category offline no longer pauses the others.
- Sending queued mail and retrying mailbox changes are now set with the other
  mail settings.
- The mail list loads in steps, and a mark updates one message instead of
  rebuilding the list.
- The first message after creating an account no longer fails with
  `POLICY_STALE` while the device is still adding its encryption keys; only
  signing operations wait for key enrollment, eliminating client-lock deadlocks
  and upload/cursor stalls.
- A mail draft is saved at least every 2 seconds while you type.
- With automatic sync off, only what you mark or send goes out.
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
- "Upgrade hardware protection" never replaces a key with an equal or weaker one.
- Resetting the workspace also removes the hardware keys it used.
- Harden Android security, lifecycle and reliability: lock on
  `ACTION_SCREEN_OFF` even while backgrounded, gate all external activity,
  picker, permission and Play billing lock exemptions post-launch, unconceal
  failed or cancelled transitions cleanly, serialize `AndroidKeyStore` access
  and trust-anchor verification, fix persisted background `JobInfo` crashes
  while keeping transfer jobs persisted across restarts, receive legacy letters
  on newly paired devices, preserve foldable posture state and keep screen bar
  actions current when page data arrives early.
- Optimize client core and Android performance: adopt `cbor2` 1.3.2, `cose2` 1.1
  and `agent-protocols` 0.15.0, offload file-import chunk sealing from the
  client lock, inline fresh uploads up to 64 KiB, push independent item chains
  with 8-way concurrency, store cached email attachments as compact binary AEAD
  chunks, add single-pass lazy email attachment decryption
  (`email_reader_view`) and binary thumbnails (`file_thumbnail`), prune Compose
  recompositions and idle polling, and consolidate confirmation dialogs, library
  file pickers and sidecar crypto helpers.

## 2.2.8

### Build 31 — 2026-12-21

- Improve sanitized HTML email rendering and link safety: discard hidden
  preheaders (closing unclosed hidden `<p>` elements wherever HTML implies a
  paragraph end so following cells, list items and blocks are preserved) and
  preserve presentation table roles in `dmsg_client`; bundle shared mobile
  mail styles (`src/dmsg_mobile/assets/mail.css`) to distinguish layout tables
  from data grids, mark only standalone text-link cells with
  `class="dmsg-action"`, fall back to the plain-text alternative for empty
  markup, grow inline documents with their content while keeping long messages
  bounded, honor remote image preferences through the reader API, confirm web
  links before handing them off, and expose native Android accessibility link
  actions with cleaned labels.
- Make cloud storage breakdown reads cancellable through the native
  `dmsg_mobile` operation token and wait for the usage summary before fetching
  a breakdown so superseded reads are cancelled cleanly.

## 2.2.7

### Build 30 — 2026-12-20

- Highlight account-wide used and available cloud storage in Membership usage
  and Cloud backups (`CloudStorageHighlightBlock`), and add an on-demand,
  read-only storage category breakdown (`CloudStorageBreakdownPanel`, backed by
  `dmsg_client`'s `cloud_breakdown` and `MobileEngine::cloud_storage_breakdown`
  via UniFFI) across all 23 locales, classifying cloud backups, share links,
  vault/account data, email, channels, file requests, pending cleanup and
  cleanup errors without channel fan-out or metadata decryption, with
  over-limit progress contrast and RTL numeric isolation.
- Keep cloud storage usage and breakdowns consistent across refreshes and
  deletions: fence breakdown reports to the unlocked session, serialize relay
  ledger reads so late replies cannot restore stale totals, include reserved
  uploads in used space, hide unverified storage limits, invalidate cached
  usage on `delete_backup` (ignoring explicitly invalidated usage until
  refreshed), refresh inventory and usage after partial deletions, scope
  Android reports to their pages, load only expanded breakdown panels and open
  the intended workspace list from breakdown rows.

## 2.2.6

### Build 29 — 2026-12-17

- Compile the JVM half of `rustls-platform-verifier` directly from vendored
  upstream Kotlin source (`src/dmsg_android/rustls-platform-verifier/`, pinned
  to `rustls/rustls-platform-verifier` tag `v/0.7.1`, commit
  `252e25161a91af476cbea620e29d277592d27ec7`, matching
  `rustls-platform-verifier-android 0.2.0`) instead of downloading a prebuilt
  AAR from the upstream GitHub Maven archive.
- Remove the third-party `raw.githubusercontent.com/rustls/...` Maven repository
  from `settings.gradle.kts`, drop the prebuilt `org.rustls` AAR/POM entries
  from `gradle.lockfile` and `verification-metadata.xml`, and enforce source-only
  `rustls-platform-verifier` alignment in `app/build.gradle.kts` and
  `sync-fdroid-metadata.py`.
- Simplify the F-Droid build recipe (`net.dmsg.android.yml.in`) by removing
  `scanignore` and `settings.gradle.kts` checksum workarounds and adopting the
  trimmed Debian Trixie `sudo` package set requested in F-Droid review.

## 2.2.5

### Build 28 — 2026-12-16

- Add standalone direct-signed `arm64-v8a` APK distribution
  (`dMsg-android-arm64.apk`) and reproducible F-Droid official main repository
  build support: disable Google Play `dependenciesInfo`, isolate proprietary GMS
  dependencies in `gms-dependencies.txt` with `-Pdmsg.fossOnly=true` support,
  add deterministic Rust/C path remapping and `--build-id=none`, enforce the
  pinned NDK (`28.2.13676358`) and OpenJDK 21 toolchain across CI and F-Droid,
  and validate absent `DependencyInfoBlock` and expected signer fingerprints in
  `verify-package.py`.
- Detect F-Droid installers at runtime in `AppUpdateCoordinator` and
  `ClientController` so F-Droid installations suppress startup update prompts
  and route manual updates to F-Droid while keeping the APK byte-for-byte
  identical to the GitHub direct release.
- Add 23-locale Fastlane metadata, F-Droid recipe rendering/pin verification
  (`sync-fdroid-metadata.py`), and direct APK links plus updated
  `assetlinks.json` trust entries for `dmsg.net` and `connect.dmsg.net`.

## 2.2.4

### Build 27 — 2026-12-16

- Harden and optimize the shared Rust client and mobile core: enforce strict
  Ed25519 verification, X25519 small-order checks in X-Wing, CBOR node-count
  caps, extra COSE tag rejection in email envelopes, `subtle` constant-time
  checks, secret/search-plaintext zeroization, hardened HTML email
  sanitization, strict nearby/transfer frame decoding and durable blob/journal
  writes; adopt `cbor2` 1.3 zero-copy APIs and updated IC dependencies; speed
  up SQLite indexes/prepared queries, search indexing, unread channel/email
  counts, AES-GCM reuse, HTTP connection pooling and verified-certificate
  caching; raise `dmsg_mobile`'s Tokio blocking thread cap to 8, reduce
  synchronous FFI allocations and drop unused desktop SSH dependencies from
  mobile builds.
- Harden Android security, concurrency and state reliability: authenticate
  internal `OPEN_REMINDER` and `OPEN_TRANSFERS` intents with an installation
  token, disable cookies and block non-HTTPS/data subresources in the
  `MailHtml` WebView, unify `AndroidKeyStore` locking, scope `HintObserver`
  coroutines and `ExportFileAccess` part copies under active grant locks,
  harden push cleanup and atomic push policy reads so local push errors cannot
  block logout or account removal, persist and reconcile interrupted Google
  Play checkouts (clearing `checkoutPending` cleanly on finish, cancel or
  restore), restore legacy letter refresh on hint reconnect, clear
  `ThumbnailCache` on backgrounding and expire OTP codes revealed in vault
  history.
- Optimize Android rendering, I/O and transfers: eliminate root Compose
  recomposition storms by memoizing composition locals and isolating
  high-frequency state into leaf composables, remove redundant `readSession()`
  FFI calls on pure reads and debounce search/draft saves, move disk, package
  manager, ICU sorting and FFI work off the main thread, replace 1 Hz idle
  polling with deadline-driven clocks and stop idle background/Play Billing
  polling, add a session-scoped 16 MiB `ThumbnailCache`, cache decrypted 1 MiB
  export parts, pipeline 4 concurrent cipher transfer parts with HTTP
  keep-alive, switch incoming share storage to per-item envelope encryption and
  consolidate confirmation and fullscreen dialogs into `ui/kit`.
- Decouple multisig wallets from Membership benefits by removing dead
  wallet-hub quota queries on mobile, and add read-only display and overlap
  protection for active Stripe desktop subscriptions without exposing external
  purchase links.

## 2.2.2

### Build 26 — 2026-12-13

- Fix vault and list pagination across screens: keep already-loaded vault pages
  across same-query refreshes, preserve loaded channel history and anchored
  search windows across background reloads and re-entry (while refreshing the
  channel on re-entry without replacing the anchored window), show progress and
  disable bottom pagination buttons while loading, and guard concurrent
  pagination in `MessageCoordinator`, `NotificationCoordinator` and
  `SecretToolsCoordinator`.

### Build 25 — 2026-12-13

- Persist encrypted offline drafts and editor checkpoints across Vault, Channels
  and Email compose, and recover queued mail sends, mailbox flag/folder edits,
  bounded channel deliveries and rebased contact rule projections (keeping
  merged unblocks across all block sources). Deliver eligible queued
  single-account mail using the unlocked device key without requiring an active
  Internet Identity login, recheck pinned handles against certified owners and
  local edits before submission, preserve delivery identities and verification
  evidence across retries and pauses, isolate folder conflicts
  (`Keep remote version`), let users pause, resume, hide, cancel or return
  queued drafts to the editor, and run explicit retries immediately even when
  automatic replay is disabled (passing `early=true` on the sync-error retry
  action).
- Add independent controls for queued email sending
  (`Automatically send queued email`), pending mailbox change replay
  (`Retry pending email changes`) and automatic email cache eviction
  (`Automatically clear email copies`), show Clearable vs. Protected cache
  totals, protect irreplaceable verified mail bodies during cleanup (surfacing
  `EMAIL_BODY_EVICTED` when opening an evicted copy offline) and refresh
  account, hardware and mail screens from scoped display snapshots.
- Align all 11 vault item type labels and 8 vault field type labels across
  Android, Desktop and iOS in all 23 locales (`Hidden`, `Web address`, `Login`,
  `Crypto wallet` including the browse filter chip, distinct `Database` item
  type vs. `Database name` field, and corrected locale nouns), and show
  Material Outlined icons with distinct `Event` vs. `CalendarMonth` glyphs in
  every vault item-type and field-type menu.

## 2.2.1

### Build 24 — 2026-12-12

- Fix Google Play Billing 9.1.0 subscription callbacks and restore queries
  failing with `INTEGRITY_FAILED` when `obfuscatedProfileId`,
  `obfuscatedAccountId` or order IDs are absent by normalizing empty string
  identifiers to `null` before purchase validation.
- Preserve explicit Google Play, validation and account error codes from
  `PurchasesUpdatedListener` instead of masking them as
  `PAYMENT_STORAGE_UNAVAILABLE`, clear launch context immediately on callback,
  avoid overwriting saved purchases if a follow-up restore fails, route all
  explicit listener errors through `PlayPurchaseCoordinator.failed`, and
  forward `force`/`recoverUnknown` when refresh falls back to load.

### Build 23 — 2026-12-11

- Enable Google Play paid annual subscriptions (`Plus`, `Pro`, `Max`) with
  `CHARGE_PRORATED_PRICE` upgrades so immediate tier upgrades keep the current
  renewal date and stay within the authoritative contract period ceiling.
- Show certified plan highlights, current-plan state and external-channel
  guards on Google Play offer cards, add direct Privacy Policy and Terms of
  Service links on the Plan and usage screen, link paused or on-hold Google
  Play subscriptions directly and open the subscriptions center when the
  current product is unknown, and update the
  pre-purchase renewal disclosure across all 23 locales.
- Archive already-read emails directly on leading (right) swipe (or move back
  to Inbox / restore from Archive or Trash) while keeping leading swipe on
  unread emails as Mark as read and keeping Mark as unread in the batch bar;
  deduplicate TalkBack custom actions by label when Archive appears on both
  swipe edges.
- Label vault one-time code fields as `TOTP / 2FA` in every language, and
  update shared Rust core dependencies (`ssh-key` 0.7 with explicit ECDSA
  P-256/P-384/P-521 verification features and `rusqlite` 0.44).

### Build 22 — 2026-12-11

- Upgrade QR code display across the app with crisp nearest-neighbor scaling,
  white quiet zones and a full-screen tap-to-enlarge viewer covering system
  bars, add scannable QR codes and recovery-card labeling for PQ Recovery Kits,
  and localize QR labels across all 23 locales.
- Optimize email swipe actions: set a 64dp minimum row height and refine pill
  spacing to prevent vertical label truncation on compact rows, move horizontal
  drag handling to the stationary outer container with deferred offset/layer
  reads for smooth 60/120fps motion, and add full-swipe Archive (trailing edge,
  non-destructive) and full-swipe Mark read/unread (leading edge) with tactile
  threshold detents and optimistic list updates.
- Standardize "Channels" / "Channel" terminology (and proper plural forms)
  across views and all 23 locales to align Android, Desktop and iOS and fix
  singular-for-plural mistranslations.

## 2.2.0

### Build 21 — 2026-12-10

- Support multi-account custom-domain (BYOD) prefix delegation backed by
  hybrid-signed `DomainRoutingManifest` records (`COSE_Sign`,
  `dmsg/email-domain-manifest/1`). Domain owners can assign, manage and revoke
  member prefixes with force-unbind confirmation; invited accounts can accept,
  decline or leave shared domain mailboxes and compose from delegated addresses.
  Refresh authoritative owner domain views before signing, re-sign manifests
  after root or device key updates and keep delegated routes and BYOD PQMail/1
  directory keys publishing and renewing across primary and standby devices
  with short retry backoff.
- Add opt-in semantic Markdown rich-text email compose and preview (`plain` or
  `markdown` body format) using a pure-Rust allowlisted renderer so native
  `dmsg-email/1`, PQMail/1, Sent copies and SMTP `multipart/alternative`
  messages share identical sanitized HTML while preserving plain-text bodies
  verbatim and keeping encrypted cloud links in both alternatives. Add a
  formatting toolbar with symmetric `*` italic toggling, Write/Preview
  switching, draft persistence, debounced HTML byte-size estimates, inline
  Compose HTML preview (with vertical scrolling, remote-image consent, clamped
  list-indent CSS and the isolated `MailHtmlReader` for structured content),
  `QUOTA_EXCEEDED` notices and 23-language translations.
- Add legacy received letter read/archive support, Material 3 swipe actions
  (right swipe mark read/unread with full-swipe trigger, left swipe Archive +
  Delete without full-swipe delete, RTL mirroring, large-text icon layout and
  TalkBack custom actions), avatar/long-press multi-select with a contextual
  batch bar, Undo snackbars and Screener batch delete confirmation. Legacy
  letters now clear unread state on open and stay consistent with inbox unread
  counts; batch writes and Undo actions guard against session epoch and
  folder/query switches while intersecting selections with selectable items.
- Emit typed email send error codes (`EMAIL_OUTBOUND_PLAN_REQUIRED`,
  `EMAIL_SENDER_REQUIRED`, `EMAIL_RECIPIENT_INVALID`,
  `EMAIL_RECIPIENT_NOT_FOUND`) instead of raw `INVALID_INPUT` / `NOT_FOUND`,
  distinguishing Free-account outbound limits from missing sender selection.
  Validate recipients upfront in Compose, disable Send with an inline notice
  when external recipients require a paid plan (while keeping native `@handle`
  and account ID mail available) and map all send errors to localized notices
  across all 23 languages.

## 2.1.1

### Build 20 — 2026-12-09

- Keep unread email counts and badges current without opening Email first by
  syncing native post-quantum email on foreground/unlock, push hints,
  maintenance polls and mail mutations, while coalescing concurrent
  notification refreshes and automatically upgrading outdated or soon-expiring
  push receivers to `dmsg-notifications/2`. Reconcile delivered FCM
  notifications against completed feed reads by per-group cutoff timestamps so
  read, muted, snoozed or disabled remote notifications and stale launcher
  badge dots clear cleanly while active unread groups remain intact.
- Harden push notification tap routing: wait until the app is active, unlocked
  and not starting or concealed, drain pending routes on foreground resume,
  retry transient `LOCKED` or cancelled navigation against a fresh session
  snapshot and refresh notifications and remote email on short foreground
  bounces. Tapping a general email notification now always syncs the remote
  mailbox from any folder or screen, and foreground FCM suppression no longer
  fires while the app is still starting or concealed.
- Show a compact spinning sync indicator (or a static icon when paused or
  manual) alongside a tabular pending count on the Account synchronization row
  while keeping the full status in TalkBack descriptions.
- Treat missing or null `links` in Public Profile snapshots as an empty list
  instead of failing with `INTEGRITY_FAILED`, unblocking profile editing on new
  accounts and accounts without links. Include the build number (`versionCode`)
  and distribution channel (`gms`/`none`) in problem report context (refreshing
  unsent drafts to the running app version while preserving submitted reports)
  and trigger normal content sync after feedback delivery so eligible devices
  publish their post-quantum email key for support replies.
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

## 2.1.0

### Build 19 — 2026-12-07

- Replace the reminder history view with an Action Center
  (`dmsg-notifications/2`) that counts and displays only actionable items for
  the active account, removing the Recent tab, clear-history actions, manual
  mark-read controls and the merge-devices setting. Direct incoming emails now
  generate notifications with serialized background sync (without re-alerting
  when allowing a sender from the Screener or marking a message unread).
  Opening an uncached email notification syncs on demand and refreshes the
  mailbox list and counts, and tapping a general inbox alert while already in
  Inbox syncs from the relay. Existing notification state migrates in place,
  stale pending counts clear when notifications are disabled or credentials
  expire, and conversation read receipts stay tied to the end of the thread.
- Send problem reports as end-to-end encrypted emails (`dmsg-email/1`) instead
  of legacy letters, attaching screenshots as structured 30-day encrypted cloud
  links and syncing submitted reports to Sent across devices. Screenshot-only
  reports can now be submitted without description text. Interrupted sends
  replay the original encrypted request within the 72-hour deduplication window,
  remain retryable after transient relay expiry, roll back cleanly on confirmed
  rejections and clearly explain when the replay window expires; pre-upgrade
  drafts continue to reconcile.
- Remember preferred `@handle` capitalization on contacts (stored compatibly
  for older devices and round-tripped in vCard exports, without resetting
  identity verification on casing-only edits). The contact picker, email
  headers, Reply and Reply All prefer `@handle` while anchoring drafts and
  signed headers to account IDs and deduplicating Reply All Cc entries. Contact
  cards with multiple addresses show a Compose menu that respects blocked
  addresses, and right-to-left layouts keep addresses (including all-digit
  `@handles`) left-to-right.
- Keep Verify DNS available for paid inbound-only custom domains while DKIM
  verification is pending, show copyable DKIM CNAME records in the domain
  wizard and reopen the DNS step when newly provisioned records arrive.
- Map additional mail send and feedback errors to localized notices and refresh
  missing strings across all 23 localizations.
- Support direct presigned chunk uploads with automatic relay fallback and
  scoped Bearer credentials for background transfers when advertised by the
  grant. Raise the inline encrypted email limit from 4 KiB to 16 KiB and handle
  byte-budgeted incremental mailbox sync pages.
- Verify off-chain device post-quantum public keys against certified on-chain
  commitments (with on-chain fallback and background publication, including
  newly paired devices), include device ML-DSA-65 public keys in hybrid
  attestations, align hardware-control checks for key rotation and prefer
  verified read-only query previews for subscription and checkout quotes.

### Build 18 — 2026-12-05

- Send and read end-to-end encrypted email across providers that support
  PQMail/1. The reader shows whether a correspondent's key was verified or trusted
  on first use. When a message mixes encrypted and ordinary SMTP delivery,
  review which recipients will receive an unencrypted copy before sending.
- If a saved recipient key changes unexpectedly, sending stops. After checking
  the change through another channel, you can forget the key in the composer,
  review the updated delivery plan and send again.
- Move to the previous or next email directly from the reader. Select the
  locked account on the welcome screen to unlock it or sign in, and return
  to Account after switching accounts.
- Fix channel creation getting stuck after a key rotation lease expired.

### Build 17 — 2026-12-04

- Read native and internet email replies together in conversation threads.
  Resume an interrupted draft after unlocking or restarting, including its
  recipients, reply context and attachment references.
- Switch mailbox folders from Messages and open Contacts from Account.
  Email settings show the published email key generation.

### Build 15,16 — 2026-12-03

- Add the post-quantum end-to-end encrypted Email workspace (`dmsg-email/1`)
  for native dMsg mail encrypted with X-Wing + AES-256-GCM and signed with
  Ed25519 + ML-DSA-65 against ICP-certified recipient public keys, alongside
  external SMTP mail for `@dmsg.net` addresses, permanent privacy aliases and
  verified custom domains (BYOD).
- Review unknown senders in a 14-day Screener before allowing or blocking
  them, read sanitized HTML messages and attachments, choose the outgoing
  sender address when composing, auto-convert 25–100 MiB attachments into
  encrypted cloud links, inspect negotiated SMTP transport and SPF/DKIM/DMARC
  warnings (kept readable at large font scales) and see which dMsg recipients
  refused a sent message.
- Manage receiving rules, permanent privacy aliases and custom domain
  verification in Email settings. Accounts automatically rotate their signed
  post-quantum email key descriptor when vault-unlocking devices change,
  retry inbound copies whose key generation has not yet synced and isolate
  unreadable inbound entries without stalling the mailbox.
- Add an end-to-end encrypted Contacts workspace synced across authorized
  devices with a unified blocklist, contact picker integration in email
  compose, identity-change verification and vCard 4.0 import/export.
- Refresh welcome and plan copy for dMsg 2.0 and bundle the updated offline
  privacy policy across all 23 localizations.

## 2.0.0

### Build 14 — 2026-12-02

- Upgrade to post-quantum hybrid encryption (X-Wing) and signing (ML-DSA-65).
  Devices automatically register post-quantum keys once the account home
  supports them, upgrade the content root when every vault device is ready,
  and show each channel's live post-quantum protection status while staying
  compatible with older clients during rollout.
- Manage post-quantum recovery in security settings: configure delayed login
  takeover and content recovery separately, generate and verify an offline
  PQ Recovery Kit paper card (`DMSG-PQK1-...`), enable the one-way
  post-quantum lock once all authorized devices have post-quantum keys, or
  reset the content root after takeover if earlier history is unreachable.
- Upgrade hardware-bound workspace protection from RSA-2048 to hardware-backed
  256-bit AES-GCM (StrongBox preferred with TEE fallback) while keeping
  existing bindings readable, and upgrade existing bindings in place without
  unbinding. Devices without hardware Keystore or a screen lock now report
  their status accurately and avoid showing false binding-key warnings.
- Check for app updates automatically (with a dismissible store prompt at most
  every 12 hours in production builds) and manually from About dMsg, including
  an update badge announced to TalkBack. Updates open Google Play on GMS
  builds or the official release page on direct builds.
- Select multiple files shared from other apps to import or send together in
  one Nearby Share batch; sent copies are cleared without removing pending
  imports, and ready files stay actionable if another file's import is
  interrupted. Nearby Share automatically uses post-quantum key exchange
  between updated devices while staying compatible with older clients.
- Remove paid-contact inbox rules and paid letter flows; inbox receiving rules
  now cover closed, selected accounts and free letters, while existing free
  policies, letters and retired approvals continue to work safely.
- Access-code sample workspaces skip automatic hardware binding and
  fast-unlock enrollment prompts so demo devices can open them without system
  authentication, and interrupted sample setups remain retryable.

## 1.1.0

### Build 13 — 2026-11-30

- Send a file shared from another app to a nearby dMsg device without
  importing it into your workspace first.
- Sharing the same photo with dMsg more than once leaves one copy waiting
  for review, even if the source app changes its filename. If an import is
  already in progress, you can share the photo again for another account.
- Unlocking dMsg repairs affected Autofill catalogs and keeps your
  remembered login choices. The vault now shows recently updated items first.
- The welcome screen explains when vault items sync and when files leave
  the device. The backup screen lists what a vault backup can restore.

### Build 12 — 2026-11-29

- Creating a cloud workspace takes fewer network requests and keeps the
  screen awake during setup. If a connection drops, setup retries the
  interrupted step. You can also resume on the same device.
- If another device finishes registering the same login first, continue
  by pairing with the existing account.
- Nearby Share remembers the discovery setting for each workspace. Each
  receiver appears once in the list and stops advertising when it accepts
  a sender or leaves Nearby Receive.

### Build 11 — 2026-11-28

- Send files or a vault item to a nearby dMsg device, including from a
  standalone workspace. Scan the receiver's QR code and compare the
  six-digit code on both devices.
- Choose which vault fields, notes and attachments to share. Once the
  receiver accepts, the snapshot is sent. The receiver can review it
  before importing.
- Check unread counts on the Conversations and Letters tabs. Blocked
  senders and archived channels no longer contribute to the badges.
- Opening a menu keeps the vault editor visible. Returning to the vault
  refreshes the list.

## 1.0.0

### Build 10 — 2026-11-25

- Enter an access code on the welcome screen to open a separate encrypted
  cloud workspace with sample vault entries and files. If setup is
  interrupted, it resumes the same redemption and adds the sample data
  once membership is confirmed.
- Redeem a promotional code in Plan and usage. Check the recipient account,
  plan and duration before confirming, and retry a pending redemption.
- Open the account deletion guide from About or the account deletion
  screen to review the steps and proof of account ownership.
- Remove multisig wallet actions from the app and wallet slots and
  activation fees from the plan comparison. Account cleanup and handover
  still show existing wallet references as text.
- Keep the image layout steady while the next preview loads and restore
  system bar icon colors when the preview closes.

### Build 9 — 2026-11-25

- Search the current workspace or all workspaces with pinyin and initials.
  Open a highlighted message result in its conversation and read earlier or
  later messages from there. The Autofill picker also matches pinyin.
- Browse files and conversation attachments in a full-screen preview.
  Filter by file type, zoom images and read formatted Markdown. Sharing
  uses the selected file version, including the original bytes for text.
- Read long filenames and conversation titles in the redesigned detail
  screens. File import progress and form actions stay within reach, and
  letter actions stack at larger font sizes.
- See copy confirmation beside the value and track when a vault one-time
  code expires with its countdown ring. Copies from decrypted file previews
  use the private clipboard.
