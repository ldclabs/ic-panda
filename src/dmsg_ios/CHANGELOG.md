# dMsg for iOS changelog

This changelog tracks the iOS marketing version in [`project.yml`](project.yml),
independently of the desktop and CLI release. TestFlight build numbers are
tracked separately. Build and device-test evidence is recorded in
[`VALIDATION.md`](VALIDATION.md).

## 2.4.1

### Build 63 — 2026-12-31

- Upgrade `mail_model` to 1.0.0 (`DMG6` + `MMC3`, `ENGINE_REV = 9`) and add
  six-way on-device Inbox categorization (`Primary`, `Updates`, `Purchases`,
  `Promotions`, `Social`, `Forums`) across `dmsg_client`, `dmsg_mobile` and
  iOS:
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
- Update the iOS email UI (`EmailView`, `MessagesView`, `EmailSettingsView`)
  across all 23 locales: progressively disclose the Inbox category bar
  (defaulting to `All` and remembering the last selection), display neutral
  non-`Primary` category tags in `All` and search views, provide single, batch
  and reader recategorization with an "Always for this sender" rule prompt, add
  Inbox categories and Spam filtering settings, keep selection working inside a
  category, and restore and scroll back to the active category after selecting
  or unlocking.
- Give phone lists the full screen while scrolling down in Vault, Messages and
  Files: hide the toolbar, search field, scope tabs and tab bar on downward
  scroll (leaving round buttons for the current tab and primary add action) and
  restore them on slight upward scroll, while staying visible in short lists,
  folders, searches, selections, wide screens, accessibility text sizes and
  VoiceOver; match the compact Files scope menu height to the scope tabs and
  keep scrolled list rows from showing through the workspace tabs and mail
  category bar.
- Read neighbouring visible emails ahead (up to 1 MiB each, sharing in-flight
  reads, skipping collapsed suspected-spam rows and clearing when leaving
  email, locking or backgrounding without marking mail as read) for smoother
  reader navigation, and center loading spinners across the email reader and
  waiting list or form rows (`LoadingRow`).

## 2.4.0

### Build 62 — 2026-12-30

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
- Update the iOS email UI (`EmailView`, `MessagesView`) across all 23 locales:
  unmask external sender addresses and block automatic remote images when
  phishing warnings fire, show structured phishing and spam banners with
  one-tap `Not spam` and `Mark as spam` actions, and fold suspected spam into a
  collapsible group in Screener and open inboxes while excluding collapsed rows
  from Select All.
- Keep `mail_guard` verdicts and list/auto-submitted flags in rollback-safe
  companion records compatible with 2.3.0 clients and refresh cached verdicts
  automatically when opening messages.

## 2.3.0

### Build 61 — 2026-12-27

- Streamline device authorization and replacement: upgrade `PairView` to
  `activeJoinRequest` and `pollJoinProgress` with single-mailbox
  `dmsg-device-invite/4:` invitations, unified `dmsg-device-enroll/1` request
  packets, 8-hex comparison codes, `@handle`/AccountId active join resolution,
  plan quota preflight, quota-full atomic device replacement, encrypted device
  name/platform sync (`device_meta`), single-approval `EnrollDevice` on
  upgraded user homes (with automatic fallback for older homes), automatic
  expiry refresh, deferred presence unlock and auto-trimmed self-replacement
  handovers.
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
- "Upgrade hardware protection" never replaces a key with an equal or weaker one,
  and a temporary Secure Enclave failure no longer marks this device's own
  workspace as moved from another one.
- Resetting the workspace also removes the hardware keys it used.
- Harden iOS security, privacy and UI polish: complete `PrivacyInfo.xcprivacy`
  with `NSPrivacyAccessedAPICategoryUserDefaults` (`CA92.1`), clear unsubmitted
  PQ recovery kits on exit and stop retaining last QR images in memory, close
  decrypted previews on backgrounding while keeping recovery cards and share
  sheets open across Face ID and Control Center, anchor every confirmation
  dialog beside its triggering control for iOS 26/27 popovers, synchronize
  background task expiry under one main-actor owner, recheck notification
  settings before delivery and bound attachment availability checks.
- Optimize client core and iOS performance: adopt `cbor2` 1.3.2, `cose2` 1.1
  and `agent-protocols` 0.15.0, offload file-import chunk sealing from the
  client lock, inline fresh uploads up to 64 KiB, push independent item chains
  with 8-way concurrency, store cached email attachments as compact binary AEAD
  chunks, load mail attachments lazily, narrow draft observation, cache
  calendar-day conversation timelines, harden QR screen/dark-mode decoding and
  unify file workspace dispatch (removing `LetterWorkspace`).

## 2.2.8

### Build 59 — 2026-12-21

- Improve sanitized HTML email rendering and link safety: discard hidden
  preheaders (closing unclosed hidden `<p>` elements wherever HTML implies a
  paragraph end so following cells, list items and blocks are preserved) and
  preserve presentation table roles in `dmsg_client`; bundle shared mobile
  mail styles (`src/dmsg_mobile/assets/mail.css`) to distinguish layout tables
  from data grids, mark only standalone text-link cells with
  `class="dmsg-action"`, fall back to the plain-text alternative for empty
  markup, grow inline `MailHTMLView` documents with their content while
  keeping long messages bounded, reset height on HTML/Dynamic Type/width
  changes so the reader can shrink cleanly, honor remote image preferences
  through the reader API, confirm web links before handing them off, and clear
  pending link alerts on message change.
- Harden cloud storage breakdown loading on iOS: wait for the usage summary
  before fetching a breakdown, cancel superseded reads via the native
  `dmsg_mobile` operation token, bound full reports to 60 seconds with
  retryable error states, resume expanded unloaded breakdowns on `onAppear`
  after an `onDisappear` cancellation, and keep the usage section identifier
  on the header.

## 2.2.7

### Build 58 — 2026-12-20

- Highlight account-wide used and available cloud storage in Plan & usage and
  Cloud backups (`CloudStorageHighlightView`), and add an on-demand, read-only
  storage category breakdown (`CloudStorageBreakdownDisclosure` with native
  `DisclosureGroup` rows and RTL binary-unit isolation, backed by
  `dmsg_client`'s `cloud_breakdown` and `MobileEngine::cloud_storage_breakdown`
  via UniFFI) across all 23 locales, classifying cloud backups, share links,
  vault/account data, email, channels, file requests, pending cleanup and
  cleanup errors without channel fan-out or metadata decryption.
- Keep cloud storage usage and breakdowns consistent across refreshes and
  deletions: fence breakdown reports to the unlocked session, serialize relay
  ledger reads so late replies cannot restore stale totals, include reserved
  uploads in used space, hide unverified storage limits, invalidate cached
  usage on `delete_backup` (ignoring explicitly invalidated usage until
  refreshed), discard superseded capacity reads, clear loading state when a
  refresh invalidates a collapsed disclosure, and refresh both the backup list
  and file library after deleting a cloud backup even if its detail page was
  popped meanwhile.
- Refresh cached handles in `dmsg_client` when an incoming handle transfer
  completes, invalidating the cache before marking the transfer done so failed
  cache writes stay retryable and late replies cannot regress completed
  transfers.

## 2.2.4

### Build 56 — 2026-12-16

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
- Harden iOS security and correctness: default `MailHTMLView.allowRemoteImages`
  to `false`, fix AWDL partial TCP read stalls and accumulate incoming nearby
  frames on the connection queue, tighten AutoFill
  `CredentialExport.matches(service:)` against child-to-apex and shared-suffix
  subdomain matching, move vault-backup receipts and AutoFill snapshots out of
  `UserDefaults.standard` into Complete-protected backup-excluded files (with
  inline avatar migration and serialized preference read/write ordering),
  protect copied photos with `.completeFileProtection`, keep temporary
  plaintexts closed on lock, unify workspace resets with `beginBackgroundTask`
  lock handling, stop permanently latching transient Secure Enclave ML-KEM-768
  errors or silently downgrading hybrid keys and eliminate user-facing
  `localizedDescription` error leaks.
- Optimize iOS performance, responsiveness and structure: pack AutoFill
  credentials into a single sealed blob (with legacy fallback), decode email
  details, Markdown AST, incoming share announcements and clipboard photos off
  the main thread, debounce mail draft saves and Contacts/Email search, cache
  `ConversationView` timeline rows and `ContactsView` collation sections, fix
  `O(P^2)` history prepending, switch `FileTransfers` watching to reactive
  wakeups (0 Hz when idle), bound `ThumbnailStore` to 4 concurrent
  cancellation-aware workers with reset-generation guards and 48 MiB `NSCache`
  limits, add 3-entry LRU + neighbor prefetch in fullscreen previews, keep
  composer sends and live outbox queues resilient across navigation and partial
  syncs, replace 30 fps / 1 Hz timers with `Motion.countdown` and `.explicit`
  schedules and decompose `SessionModel` into focused auth, messaging and sync
  files.
- Decouple multisig wallets from Membership benefits by removing dead
  wallet-hub quota queries and unreachable wallet/legacy Inbox views, and add
  read-only display and overlap protection for active Stripe desktop
  subscriptions without exposing external purchase links.

## 2.2.2

### Build 55 — 2026-12-13

- Fix vault and list pagination across screens: replace `Group` with `ZStack`
  in `LoadMoreRow` so toggling loading state inside a SwiftUI `List` no longer
  swaps row identity and cancels `.task(id:)` in a loop, remove duplicate
  `ProgressView` rows above `LoadMoreRow` in `VaultView` and `VaultTrashView`,
  deduplicate appended pages and add re-entrancy guards across Vault, Trash,
  Picker, Reminders, Secret Activity and channel search, reset stale vault
  pagination state on lock or account switch, drive `ConversationView`'s
  earlier-message trigger from both message count and cursor, and reset
  `VaultTrashView` on Retry when no further pages remain.

### Build 54 — 2026-12-13

- Persist encrypted offline drafts and editor checkpoints across Vault, Channels
  and Email compose (cancelling pending draft autosaves cleanly before
  flushing), and recover queued mail sends, mailbox flag/folder edits, bounded
  channel deliveries and rebased contact rule projections (keeping merged
  unblocks across all block sources). Deliver eligible queued single-account
  mail using the unlocked device key without requiring an active Internet
  Identity login, recheck pinned handles against certified owners and local
  edits before submission, preserve delivery identities and verification
  evidence across retries and pauses, isolate folder conflicts
  (`Keep remote version`), let users pause, resume, hide, cancel or return
  queued drafts to the editor, and run explicit retries immediately even when
  automatic replay is disabled.
- Add independent controls in Display Cache and Email settings for queued email
  sending (`Automatically send queued email`), pending mailbox change replay
  (`Retry pending email changes`) and automatic email cache eviction
  (`Automatically clear email copies`), show Clearable vs. Protected cache
  totals, protect irreplaceable verified mail bodies during cleanup (surfacing
  `EMAIL_BODY_EVICTED` when opening an evicted copy offline) and refresh
  account, hardware, subscription and mail views from scoped display snapshots.
- Align all 11 vault item type labels and 8 vault field type labels across iOS,
  Desktop and Android in all 23 locales (`Hidden`, `Web address`, `Login`,
  `Crypto wallet` including the browse filter chip, distinct `Database` item
  type vs. `Database name` field, and corrected locale nouns), and show
  `AppGlyph` item icons and iOS 18+ SF Symbols with distinct Date vs. Month
  glyphs in every vault item-type and field-type menu.

## 2.2.1

### Build 53 — 2026-12-12

- Archive already-read emails directly on leading (right) swipe (or move back
  to Inbox / restore from Archive or Trash) while keeping leading swipe on
  unread emails as Mark as read; Mark as unread remains available from the
  context menu and batch action bar.
- Label vault one-time code fields as `TOTP / 2FA` in every language across
  all 23 locales.
- Update shared Rust core dependencies (`ssh-key` 0.7 with explicit ECDSA
  P-256/P-384/P-521 verification features and `rusqlite` 0.44).

### Build 52 — 2026-12-11

- Add shared `ZoomableQRCodeView` with full-screen tap-to-enlarge across all
  QR views, add scannable QR codes to channel invitations and PQ Recovery Kits
  (rendering each recovery QR once per generated card), and localize QR labels
  across all 23 locales.
- Refine email swipe actions in Messages: tint destructive Delete actions with
  `Theme.badgeRed` (preventing inherited green app tint) and Archive/Read with
  `Theme.forestFill`, place Archive first on trailing swipe with full-swipe
  Archive when supported alongside full-swipe Mark read/unread on leading swipe,
  and apply optimistic animated list updates with reload-on-error rollback.
- Standardize "Channels" / "Channel" terminology (and proper plural forms)
  across views and all 23 locales to align iOS, Desktop and Android and fix
  singular-for-plural mistranslations.

## 2.2.0

### Build 51 — 2026-12-10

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
  switching, draft persistence, semantic reader styling, an auto-expanding
  IME-safe `EmailBodyEditor` with guarded selection callbacks, debounced HTML
  byte-size estimates alongside attachments and 23-language translations.
- Add legacy received letter read/archive support (clearing unread state on
  open and updating reader toolbar and swipe actions without trash/star) plus
  multi-select batch operations with a Select entry, row context menu,
  select-all/done toolbar with selection count, bottom batch bar, iPad
  multi-select placeholder and Screener batch delete confirmation. Keep
  displaying batch outcome notices across folder switches or selection exit
  while scoping selection mutations to the original folder and selectable items.
- Emit typed email send error codes (`EMAIL_OUTBOUND_PLAN_REQUIRED`,
  `EMAIL_SENDER_REQUIRED`, `EMAIL_RECIPIENT_INVALID`,
  `EMAIL_RECIPIENT_NOT_FOUND`) instead of raw `INVALID_INPUT` / `NOT_FOUND`,
  distinguishing Free-account outbound limits from missing sender selection.
  Validate recipients upfront in Compose, disable Send with an inline notice
  when external recipients require a paid plan (while keeping native `@handle`
  and account ID mail available), auto-expand the Sender row on
  `EMAIL_SENDER_REQUIRED` when outbound choices exist and map all send errors
  to localized notices across all 23 languages.

## 2.1.1

### Build 50 — 2026-12-09

- Keep unread email counts, Messages tab and Email badges current without
  opening Email first by syncing native post-quantum email on
  foreground/unlock, push hints, summary taps, legacy catch-up, maintenance
  polls and mail mutations, while coalescing concurrent notification refreshes
  and automatically upgrading outdated or soon-expiring push receivers to
  `dmsg-notifications/2`. Reconcile delivered APNs notifications against
  completed feed reads by per-group cutoff timestamps so resolved remote
  notifications clear from Notification Center while active unread groups stay
  intact.
- Defer notification tap routing while the app is concealed or before the
  engine resumes, drain and resume interrupted notification routes after
  session resume or account/epoch changes, retry transient `LOCKED` or
  cancelled navigation against the fresh scoped handle and guard
  `ReminderDestinationView` against concealed-state races.
- Replace the "Waiting to sync" text on the Account synchronization row with a
  compact spinning sync indicator while actively syncing or auto-syncing
  pending changes (or a static icon when paused or manual) alongside a tabular
  pending count, keeping the full status in VoiceOver descriptions. Hide stray
  list separators and row backgrounds on empty mailbox/conversation
  placeholders and loading rows.
- Include the build number (`CFBundleVersion`) in problem report context
  (refreshing unsent drafts to the running app version while preserving
  pending, sent or expired reports) and schedule normal content sync after
  feedback delivery so eligible devices publish their post-quantum email key
  for support replies.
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

### Build 49 — 2026-12-07

- Replace the reminder history view with an Action Center
  (`dmsg-notifications/2`) that counts and displays only actionable items for
  the active account, removing the Recent tab, clear-history actions, manual
  mark-read controls and the merge-devices setting. Direct incoming emails now
  generate notifications with serialized background sync (without re-alerting
  when allowing a sender from the Screener or marking a message unread).
  Opening an uncached email notification syncs on demand and refreshes the
  mailbox list and counts. Existing notification state migrates in place, stale
  pending counts clear when notifications are disabled or credentials expire,
  and conversation read receipts stay tied to the end of the thread.
- Send problem reports as end-to-end encrypted emails (`dmsg-email/1`) instead
  of legacy letters, attaching screenshots as structured 30-day encrypted cloud
  links and syncing submitted reports to Sent across devices. Interrupted sends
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
  addresses, and right-to-left layouts preserve left-to-right address order.
- Map additional mail send and feedback errors to localized notices, refresh
  missing strings across all 23 localizations (keeping `PQMail-AI/1` verbatim)
  and add the missing accessibility identifier for starting a new report after
  expiry.
- Support direct presigned chunk uploads with automatic relay fallback and
  scoped Bearer credentials for background transfers when advertised by the
  grant. Raise the inline encrypted email limit from 4 KiB to 16 KiB and handle
  byte-budgeted incremental mailbox sync pages.
- Verify off-chain device post-quantum public keys against certified on-chain
  commitments (with on-chain fallback and background publication, including
  newly paired devices), include device ML-DSA-65 public keys in hybrid
  attestations, align hardware-control checks for key rotation and prefer
  verified read-only query previews for subscription and checkout quotes.

### Build 48 — 2026-12-05

- Send and read end-to-end encrypted email across providers that support
  PQMail/1. The reader shows whether a correspondent's key was verified or trusted
  on first use. When a message mixes encrypted and ordinary SMTP delivery,
  review which recipients will receive an unencrypted copy before sending.
- If a saved recipient key changes unexpectedly, sending stops. After checking
  the change through another channel, you can forget the key in the composer,
  review the updated delivery plan and send again.
- Use the reader toolbar to open the previous or next email in the folder.
  Long subjects expand in the composer, and the contact picker has a larger
  tap target.
- Fix channel creation getting stuck after a key rotation lease expired.

### Build 47 — 2026-12-04

- Read native and internet email replies together in conversation threads.
  Resume an interrupted draft after unlocking or restarting, including its
  recipients, reply context and attachment references.
- Switch mailbox folders from Messages and open Contacts from Account.
  Email settings show the published email key generation.

### Build 45,46 — 2026-12-03

- Add the post-quantum end-to-end encrypted Email workspace (`dmsg-email/1`)
  for native dMsg mail encrypted with X-Wing + AES-256-GCM and signed with
  Ed25519 + ML-DSA-65 against ICP-certified recipient public keys, alongside
  external SMTP mail for `@dmsg.net` addresses, permanent privacy aliases and
  verified custom domains (BYOD).
- Review unknown senders in a 14-day Screener before allowing or blocking
  them, read sanitized HTML messages and attachments, choose the outgoing
  sender identity when composing, auto-convert 25–100 MiB attachments into
  encrypted cloud links, inspect negotiated SMTP transport and SPF/DKIM/DMARC
  warnings (kept readable at large Dynamic Type sizes) and see which dMsg
  recipients refused a sent message.
- Manage receiving rules, permanent privacy aliases and custom domain
  verification in Email settings. Accounts automatically rotate their signed
  post-quantum email key descriptor when vault-unlocking devices change,
  retry inbound copies whose key generation has not yet synced and isolate
  unreadable inbound entries without stalling the mailbox.
- Add an end-to-end encrypted Contacts workspace synced across authorized
  devices with a unified blocklist, contact picker support in email compose,
  identity-change verification and vCard 4.0 import/export.
- Refresh welcome and plan copy for dMsg 2.0 and bundle the updated offline
  privacy policy across all 23 localizations.

## 2.0.0

### Build 44 — 2026-12-02

- Upgrade to post-quantum hybrid encryption (X-Wing) and signing (ML-DSA-65).
  Devices automatically register post-quantum keys once the account home
  supports them, upgrade the content root when every vault device is ready,
  and show each channel's live post-quantum protection status while staying
  compatible with older clients during rollout.
- Manage post-quantum recovery in account security settings: configure delayed
  login takeover and content recovery separately, generate and verify an
  offline PQ Recovery Kit paper card (`DMSG-PQK1-...`), enable the one-way
  post-quantum lock once all authorized devices have post-quantum keys, or
  reset the content root after takeover if earlier history is unreachable.
- On iOS 26 and later, upgrade Secure Enclave workspace protection to hybrid
  post-quantum ML-KEM-768 + P-256 (falling back to P-256 on earlier versions),
  with an in-place Upgrade hardware protection option that preserves existing
  bindings without unbinding. Devices without a passcode stay on the
  login-only path when creating new bindings.
- Check for App Store updates automatically (with a dismissible prompt at most
  every 12 hours in production builds) and manually from About dMsg, with an
  update indicator when a newer release is available.
- Route documents opened or shared from other apps into dMsg for review, and
  select multiple pending files to import or send together in one Nearby Share
  batch. Sent copies are cleared without removing pending imports, ready files
  stay actionable if another import is interrupted, and discard confirmation
  lists the files to remove. Nearby Share (including Apple AWDL) negotiates
  post-quantum key exchange between updated devices while staying compatible
  with older clients.
- Open the QR code scanner only when requested instead of prompting for camera
  access upfront, keeping manual entry and paste immediately available across
  invitations, pairing, handover, Nearby Share and one-time codes, with a
  shared framed scanner, localized guidance and cancellation.
- Remove paid-contact inbox rules and paid letter flows; inbox receiving rules
  now cover closed, selected accounts and free letters, while existing free
  policies, letters and retired approvals continue to work safely.
- Access-code sample workspaces skip automatic hardware binding and
  fast-unlock enrollment prompts so demo devices can open them without system
  authentication, and interrupted sample setups remain retryable.

## 1.3.2

### Build 43 — 2026-11-30

- Review files shared from other apps after unlocking dMsg. Preview a file,
  choose the account and folder to import it into, or send it directly to
  a nearby dMsg device.
- Shared links keep their URL when the source app also supplies a title.
  You can pair an existing account from share review and return to the
  pending items afterward.
- Sharing the same photo repeatedly leaves one copy waiting for review.
  If an import is already in progress, you can share the photo again for
  another account without changing the original destination.
- The welcome screen explains when vault items sync and when files leave
  the device. The backup screen lists what a vault backup can restore.

## 1.3.1

### Build 42 — 2026-11-29

- Creating a cloud workspace takes fewer network requests and keeps the
  screen awake during setup. If a connection drops, setup retries the
  interrupted step. You can also resume on the same device.
- If another device finishes registering the same login first, continue
  by pairing with the existing account.
- Nearby Share remembers the discovery setting for each workspace. Each
  receiver appears once in the list and stops advertising when it accepts
  a sender or leaves Nearby Receive.

## 1.3.0

### Build 41 — 2026-11-28

- Open Share in file details to see the available destinations. For a vault
  item, choose the fields, notes and attachments in one form. Nearby Share
  sends the snapshot as soon as the receiver accepts. The receiver can
  review it before importing.
- The Conversations and Letters tabs show unread counts that exclude
  blocked senders and archived channels. Opening a letter marks it as read,
  and a conversation's read position follows the messages you scroll to.

### Build 40 — 2026-11-27

- Share files or a vault item with a nearby dMsg device, including from a
  standalone workspace. Scan the receiver's QR code and compare the six-digit
  code on both devices. Nearby discovery is optional.
- Choose which fields and attachments to include from a vault item. Approve
  the snapshot after the receiver accepts the transfer. The receiver can review
  it before importing it.
- Open channel and inbox reminders directly in Messages. Opening a conversation
  at the first unread message leaves later messages unread until you reach them.
  Snoozing a reminder until tomorrow uses your quiet-hours time zone when set.
- Keep the status bar and image layout stable as you swipe between full-screen
  previews.
- Removed multisig wallet actions and limits from the iOS account and plan
  screens. Use dMsg on desktop to manage existing wallets.
- Yiwen AI Limited now signs the app and its five extensions. If you use the
  App Store version 1.2.3, open and unlock it on this device before updating so
  it can migrate your saved keys to the shared Keychain group.

### Build 39 — 2026-11-25

- Search the current workspace or all workspaces with pinyin and initials.
  Matches are highlighted, and tapping a message result opens it in context.
  On iPad, press Cmd+K on a hardware keyboard to open global search.
- Browse files and conversation attachments in a full-screen preview. Pinch
  or double-tap to zoom an image, read formatted Markdown and filter the
  gallery by file type.
- Read consecutive messages from the same sender in grouped bubbles. On
  iOS 26 and later, the composer floats above the conversation.
- Reveal a hidden vault field with its eye button and see confirmation
  beside a copied value. Plan and usage now breaks storage into used,
  reserved and free space. Opening Account on a portrait iPad shows its
  sidebar immediately.

## 1.2.4

### Build 38 — 2026-11-22

- See when a promotional or compensation membership ends, with a reminder
  that expiry carries no automatic charge. You can start an App Store
  subscription during the grant. Storage add-ons require an active App Store
  subscription. Membership display requires the commerce service update for
  membership terms v3.
- Compare hosted Agent ID limits by plan and see the current account's usage
  when creating an ID. Hosting the same ID on multiple devices uses one seat.
- Resume unfinished account setup from Get started. Opening an existing
  account from a reminder or browser request now dismisses the current sheet
  so the invitation screen can open.

### Build 37 — 2026-11-22

- Scan or paste an encrypted invitation to open an existing account. If the
  login is already linked, only the device needs approval. For a new login,
  an administrator reviews the login and device in two separate steps.
- Resume a confirmed pairing request after a temporary connection failure.
  If the workspace locks during pairing, return to the unlock screen.
- Resume sync when another device rotates the account key, including retrying
  pending writes after verifying the new key.
- Show participant names while avatars load in parallel, and reuse decoded
  thumbnails when the image is unchanged.
- Include the local creation date and time in new passkey names so they are
  easier to tell apart in the credential picker.

### Build 36 — 2026-11-21

- Use the vault and files in an encrypted, device-local workspace. Review
  entries and file versions before importing them into a service account.
- Create and manage sharing links from the vault item itself. See which
  fields are included and how many downloads the link allows.
- Keep confirmed approval results visible if the next refresh fails, and
  show translated vault backup and import instructions in all app languages.

## 1.2.3

### Build 35 — 2026-11-19

- Export selected vault entries and attachments to a password-protected backup
  after approving on the device. Preview backups from iOS, desktop or Android
  before importing and choose which changed entries to restore as copies.
- Refresh message search results after messages change and return to the
  latest message even when an earlier timeline request is still loading.
- Show the wallet ID on approvals and distinguish cosigning from executing a
  transaction. Keep edited vault fields and unfinished agent permission
  targets visible.
- Search vault logins directly from Password AutoFill. Fill once or remember
  multiple accounts for a known app or site, with the last used account first.
  Fix catalog creation when the shared container uses the `/private/var` path.
- Stop Keychain preparation if an existing installation's identifier is missing,
  damaged or unreadable, while treating temporary lock-screen read denials as
  retryable rather than permanent preparation failures. Retrying with the
  original identifier can resume the migration using the original saved keys.
- On an in-place update signed by the receiving team, open an existing
  workspace only with the installation's receipt from the shared Keychain.
- Keep the existing team's App Attest registration. A build signed by the
  receiving team enrolls its own key for push registration and purchases.

### Build 34 — 2026-11-18

- Keep selected attachments and replies while moving between conversations in
  an unlocked workspace. Preserve the next draft while a send with several
  attachments finishes queueing.
- Refresh the inbox again when new mail arrives during a refresh. Look up
  conversation participants as their messages appear.
- Make failed feedback saves retryable and show when a desktop pairing request
  has expired.
- Retain AutoFill selections across searches. Keep password import retries tied
  to the copy selected for preview, and let Files authenticate a published copy
  when temporary access could not be opened.
- Keep login binding requests tied to the entered account, and bring purchase
  progress into view beside the selected price.

## 1.2.2

### Build 33 — 2026-11-17

- Keep unfinished vault edits encrypted on this device across app switching,
  locking and restarts. Restore the active draft for the same account after
  unlocking, preserve input after save failures, and clear it after saving or
  explicitly discarding it.
- Keep editors attached to their source view, including items restored inside
  Trash. Swiping away an unchanged editor no longer makes it reopen after
  returning from the background.
- Fix account-status sheets that could stall when an on-chain recovery notice
  was visible, while retaining periodic status updates.
- Prepare existing Keychain credentials and approved AutoFill and Files copies
  for a future App Store team transfer. Preserve the workspace and device
  identity, and keep migration failures retryable. Cross-team upgrades still
  require signed-device validation before rollout.
- Keep AutoFill's authentication retry available when migration is cancelled or
  fails, instead of asking users to regenerate an intact copy.
- Keep device-to-device file transfers readable by previously released iOS and
  desktop clients when newer file-version metadata is present.
- Read membership terms through the versioned commerce query, including plans
  purchased through Google Play. Requires the matching commerce service upgrade
  before client rollout; purchases in this iOS app continue to use StoreKit.
- Improve translated terminology, compact labels and punctuation across locales,
  including Malay and Russian privacy text.

## 1.2.1

### Build 32 — 2026-11-15

- Explain Plus, Pro and Max with native benefit cards, StoreKit prices and clear
  subscription buttons. Compare all four plans without leaving the app.
- Keep upgrade differences visible to existing subscribers and route every
  membership badge through Plan and usage before Apple's management sheet.
- Localize plan benefits and actions in all 23 languages, including layouts for
  right-to-left languages and accessibility text sizes.
- Show purchase activity beside the selected price immediately, with separate
  preparation, App Store confirmation and activation messages in all 23 languages.
- Run purchase eligibility and device preparation concurrently, then recheck
  subscription ownership before opening Apple's confirmation sheet.
- With the matching commerce and Apple verification service updates, prevent
  refunded or superseded subscriptions from regaining benefits during restore.
  Refund reversals preserve existing plan restrictions and do not backfill
  execution allowance for the refunded period, including after legacy upgrades.
  These fixes require service deployment; installing this iOS build alone does
  not apply them.
- Show Passkey sign-in by default in welcome-screen previews, with an explicit
  Internet Identity-only fallback for testing. This changes Debug UI fixtures
  only, not production sign-in capability checks.

## 1.2.0

### Build 31 — 2026-11-14

- Report a problem from Account with a private support letter and up to three
  optional screenshots. Preview images and app information before sending;
  screenshots stay local until Send and use 30-day encrypted sharing links.
  Sending remains subject to the support account's free-inbox policy and contact
  limits.
- Keep feedback drafts encrypted across navigation and restarts, and retry
  interrupted uploads and sends with their original requests. Preserve letter
  drafts when locking even if the feedback draft cannot be saved, and request
  compatible photo encoding so HEIC screenshots can be imported as JPEG.
- Preserve notification credentials when iOS moves the app container, recovering
  the original Keychain identity during upgrades.
- Rebuild missing AutoFill copies from approved selections and renew them while
  unlocked. Open the current authenticated list for stale system suggestions,
  distinguish setup, expiry and authentication failures, and prevent interrupted
  snapshot removal from restoring deleted copies.
- Recover interrupted subscription setup using the original request and saved
  device-verification challenge. Confirm an uncertain registration before
  reporting failure, and recover invalid App Attest keys within the same action.
- Explain when a purchase has not reached Apple payment, with an immediate alert
  and a persistent page notice that retains the specific failure reason. Block
  buying another plan while an earlier payment still awaits delivery; recovery
  continues to use the original receipt.

### Build 30 — 2026-11-13

- Add an optional public profile to newly created file-sharing links, with the
  choice shown in link details. It is off by default and existing links stay
  anonymous. When enabled, anyone with the link can see the profile before
  entering its password.
- Preserve the profile choice through link restoration and recovery without
  breaking encrypted management-record reads on previously released clients.
  Service support must be deployed before updated clients; the public sharing
  page is released separately.
- Refresh workspace, backup, plan and AI-access guidance across all 23 languages.
  Clarify that file backups are explicit and on-chain recovery must be enabled
  in advance, uses a bound login and waiting period, and cannot recover unsynced
  local content.
- Limit membership reminders to the current contract's final 30 days and remove
  replaced, ended and expired terms from reminders and pending delivery. Preserve
  30/7/1-day reminders across refreshes and restarts without letting sandbox
  renewals suppress formal membership reminders.

## 1.1.2 — App Review candidate

### Build 29 — 2026-11-12

- Make explicit notification-registration retries renew the Apple registration
  even when a cached lease has not expired. Preserve the retry across the system
  token callback, keep failed renewals retryable, and log only fixed phases and
  allowlisted error codes.
- Keep reminder destinations through unlock and account selection. Acknowledge
  the displayed reminder only after its destination loads; preserve unread state
  when authentication is cancelled or loading fails. Clarify pending actions,
  unavailable destinations and notification-registration recovery.
- Distinguish expired Apple subscriptions from membership information that needs
  refreshing. Show purchase delivery, pending approval and refresh recovery
  separately, and retain the last known plan when a refresh fails.
- Add the Apple standard Terms of Use (EULA) link to every configured App Store
  description (English and Simplified Chinese) and the release checklist after
  the 3.1.2 metadata rejection. This is an App Store metadata correction.

### Earlier 1.1.2 builds

- Start the Apple transaction listener before catalogue loading and replay
  unfinished purchases after reconnecting or returning to the app. Restore
  continues after individual failures, coalesces duplicate delivery and retains
  newer refund observations. Pending payments cannot be purchased again.
- Prepare device attestation before payment and recover invalid App Attest keys.
  Keep optional app-download reads out of restore, make purchase-time status
  failures retryable inline, and refresh plan/usage after Apple's sheet closes.
- Show the pending-payment notice only after a delivery fails, not while an
  applied subscription is routinely re-verified. Replay receipts once per
  lifecycle change on the plan page, and hide the storage-pack hint where
  storage packs are not offered.
- Fix crashes after opening a system notification by completing notification
  delegate callbacks on the main thread, including notifications without a route.
- Allow a first subscription without an App download receipt. Check subscription
  ownership independently, keep offers visible on a real status failure and
  synchronize StoreKit only after explicit retry or restore. Missing download
  information no longer disables purchase or asks a new user to sign in again.
- Reconcile current App Store entitlements on startup, including already-finished
  transactions, so missed renewals and account-token repairs can refresh membership.
- Guide new sign-ins into their encrypted workspace with Get started. Hide
  biometric unlock until an account exists and its initial setup is complete;
  keep existing-account binding and interrupted setup recovery available.
- Show product-loading progress and offer Retry when App Store returns no
  products. Log missing product IDs for release diagnostics without account
  tokens or receipts.
- Fix App Store subscription account detection when historical and current
  transaction tokens differ or a subscription group includes multiple histories.
  Restore matching transactions independently while retaining service-side
  account binding and delivery confirmation.
- Align subscription notices, restore/manage actions and inline loading progress.
- Allow a new subscription on another dMsg account after the previous Apple
  subscription expires. Requires the matching commerce upgrade; restoring an old
  receipt cannot transfer it. Active subscriptions and external paid plans retain
  their purchase guards.

## 1.1.1 - 2026-11-10

Available on the [App Store](https://apps.apple.com/app/id6827050680) for
iPhone and iPad running iOS 18 or iPadOS 18 or later.

### Build 24 reminders

- Keep reminders openable when newer activity arrives after the list loads,
  acknowledging only the displayed version. Reading one letter preserves the
  system notification for other unread letters in the same inbox.
- Add visible Mark as read and Mark all as read actions. The latter covers all
  local accounts and unloaded reminders, clearing badge counts without completing
  pending actions or changing message read receipts.
- Preserve read markers across restarts and same-version updates; newer activity
  becomes unread again. Opening a reminder acknowledges its displayed version.
- Explain network and notification-registration issues separately and open the
  relevant settings. Keep receiver registration retryable even when a cached
  Apple registration was successful.

### Build 23 fixes

- Restore saved Passkey authorization before reading membership execution usage
  after local unlock or account switching. Reuse valid authorization and renew
  it when needed, while keeping local content access independent of online login.
- Stop repeated APNs token callbacks from restarting notification registration.
  Reuse a valid Apple registration when retrying a later notification-settings
  sync, and show a retryable error when native registration fails.
- Consolidate notification settings into one current status, place progress
  inside the relevant action, and reflect remote acknowledgements without
  replacing unsaved edits.
- Fetch again when a new-message hint arrives during an existing refresh.
  Prevent an older response from suppressing the newer read.
- Show specific message-send failure reasons and add diagnostics without message
  content or account identifiers. Retrying preserves the original message ID and
  the next draft; receiving a newer message is not a prerequisite for sending.

### Login and local unlock

- Add native Passkey registration and login with hardware-backed session renewal
  when online access is needed. Keep Internet Identity and the existing flow
  for binding another login identity to an account.
- Support local sign-out and Passkey-confirmed sign-out of all login sessions.
  Offer the latter when the session limit is reached; retain retry guidance for
  other capacity errors. Already-issued delegations can remain valid for up to
  12 hours after signing out all sessions.
- Use the shared production Passkey issuer by default. Server setup and signed
  real-device acceptance remain release prerequisites.
- Keep hardware-protected local content available after Internet Identity
  login expires, with an optional login action on Account for online access.
- Accept a pending login result after returning from the background, while
  still discarding results after logout, account switching or locking.
- Offer explicit choices to use an existing Passkey or create a new one for
  login and account binding. Check service readiness before creating a system
  credential and explain when registration has not been confirmed.
- Resume interrupted account bindings with the original credential and verified
  login instead of creating another Passkey. Keep retries usable throughout the
  original challenge window and discard attempts from a superseded session.
- When a Passkey reaches its session limit, reset sessions for that credential
  and continue the same login or binding without replacing the local workspace.
- Prevent automatic local unlock from reopening the previous account while
  signing into another one.

### Approvals and reminders

- Restore a valid workspace promptly after a system-authentication prompt during
  device approval. Keep approval progress visible and both decision buttons
  disabled until the result arrives; background returns still revalidate the
  session.
- Keep the approval explanation above the action buttons when text wraps.
  Use centered confirmation alerts with an explicit Cancel action for approval,
  rejection and sign-out.
- Show each local account's unread and actionable reminder count in the account
  switcher, so reminders in another workspace are visible before switching.

### Inbox

- Refresh existing free-inbox receiving keys after account security or root
  changes while preserving the signed contact rules.
- Explain pending letters and outdated receiving settings, including whether
  the recipient needs to allow another letter or unlock and sync. Retry the
  original letter instead of creating a duplicate.

### Transfers and wallet operations

- Make foreground visibility, busy operations and transfer phases explicit,
  keeping automatic device-transfer resumption limited to the receiver and
  preserving background ciphertext-transfer retry state.
- Keep uncertain wallet transfers, control changes and cosigner submissions
  on their original request IDs. Restore editing only after the journal
  confirms that a proposal is absent or rejected.

### Membership

- Place a tappable membership badge beside the avatar and name in Account,
  with a stacked layout for accessibility text sizes. Existing App Store
  subscribers open Apple's subscription management directly; other members open
  Plan and usage. Keep one Plan and usage row and remove the separate upgrade button.
- Reload membership after unlocking or returning to the app without requiring a
  tab switch, including when authentication initially hides the Account screen.
- Use App Store subscription management for an existing subscription instead of
  presenting all plans as new purchases. Remove the file-size comparison table
  from Plan and usage; the backup screen still shows the applicable file limit.
- Avoid a canister update and cloud quota synchronization before opening the
  purchase sheet, and check membership and gateway configuration concurrently.
- Distinguish the current membership from a plan change scheduled for the next
  renewal, and refresh the schedule after returning from Apple's subscription
  management.

### Vault

- Copy a field by tapping its value. Use its menu to reveal or hide secrets,
  show values in large type, open websites or view field references, with no
  second reveal confirmation on mobile.
- Read long passwords and keys in a scrollable large-type view, with direct
  copying and automatic clearing when dismissed or backgrounded.
- Compact the detail header and field rows, hide unfilled fields while reading,
  and move timestamps to Item information and favorites to the item menu.
  Keep the editing action visible and show copy feedback beside the field.
- Fix vault history ordering when several versions are saved within the same
  millisecond, preserving newest-first display and correct parent relationships.

### Subscriptions

- Enable App Store in-app purchases in the release configuration. TestFlight
  annual subscription testing uses existing production accounts and requires
  explicit service opt-ins for sandbox purchases.
- Identify test memberships and Apple's test expiry in all 23 supported
  languages. Keep formal memberships ahead of test memberships and isolate
  test upgrades and refunds from formal purchases.
- Suppress misleading plan-expiry alerts for short-lived test subscriptions.
  Hide storage packs in Sandbox and show the storage-purchase hint only when
  a storage product is available.
- Finish StoreKit transactions only after the service confirms delivery, then
  refresh the displayed plan and usage.
- Verify the existing subscription's account before purchase. Offer account
  switching when it belongs to another dMsg account and block a new purchase
  when ownership cannot be verified. Restoring purchases does not transfer a
  subscription between accounts and reports whether anything was applied.
- Keep purchase and restore delivery tied to the originating account and
  session. Returning from Apple's purchase sheet no longer starts a competing
  page reload that could discard delivery state; refresh after delivery instead.
- Clarify annual App Store auto-renewal, cancellation, purchase restoration
  and Apple refund handling in the linked terms of service.

### Localization

- Improve terminology and natural phrasing across all 22 non-English locales,
  including system integrations and the linked privacy and subscription terms.

## 1.1.0 - 2026-11-06

### Files

- Share local files and cloud backups by link, including versions without a
  local copy. Recipients can download in a browser without an account or app.
  List and revoke links from Share links; revocation stops new access but cannot
  recall downloads already started or saved.
- Collect files through request links on Plus and higher plans. Create one link
  per name, retain unfinished names after a partial failure, review arrivals and
  close links from Files.
- Save received files explicitly into `Received files/<title>/<label>`, with
  byte progress. Same-name arrivals remain separate files, and deleting a cloud
  copy leaves the saved copy intact. Stop link batches when leaving their page
  or locking the session.
- Fix photo and video import, and capture directly into the open folder with
  the system camera. Captures are encrypted in the library without being added
  to Photos; cloud backup remains a separate action.
- Add file thumbnails, drag-in import and previews on open. Keep folder and
  preview navigation in a stack, including the iPad detail column, and decode
  file listings off the main thread.

### Sync and offline use

- Receive live vault and channel activity hints while unlocked in the
  foreground, synchronize read positions across devices and refresh channel
  lists without opening each conversation.
- Retry failed sync automatically, preserve saved content during refreshes and
  back off while idle. Fast unlock waits at most one second for the network;
  status stays quiet unless an initial sync, lasting failure or action needs
  attention.
- Resume unanswered sends with their original IDs for up to 24 hours. Use the
  short background window to finish already prepared submissions; new content
  downloads wait for the foreground.
- Keep temporary reads for sharing a backup separate from durable restore jobs.

### Everyday use

- Fix an iPad freeze when switching workspace tabs or opening account pages.
  Transient presentation updates no longer rebuild workspace navigation, and
  visible screens register their feedback host only once.
- Align Vault, Files and Messages tabs and toolbars, remember the last workspace
  tab and restore navigation after locking. Put reminders in one activity menu
  and unread counts on Messages; open the Vault list initially on iPad.
- Group conversation messages by day, jump to the first unread message, keep
  the composer separate and offer invitations immediately after creating a
  conversation. Remove report and block actions from conversations while keeping
  them in the free inbox.
- Copy vault fields with one tap from details or list-row actions. Copies stay
  on this device, expire within 30 seconds and clear on lock. Revealing a sensitive
  field still asks for confirmation, with a 30-second interval per item; copying
  does not extend it. One-time codes display and refresh automatically, and
  expired codes disappear from historical versions too.
- Apply notification and mute changes automatically, preserve edits made during
  refreshes and let a started settings save finish after its page closes.
- Update all 23 supported languages for the new workflows.

### System integrations

- Let the AutoFill snapshot follow the logins explicitly selected once while
  dMsg is open and unlocked. Keep failed publications pending and prevent late
  refreshes from restoring a removed snapshot; an empty selection revokes it.
- Add AutoFill search and current-site sections, share-extension thumbnails and
  a medium-size widget.
