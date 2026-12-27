# Landing and legacy archive integration

The marketing route is isolated from legacy authentication and token-price initialization. It preserves the original IC asset canister `index.html` SPA fallback so existing `/[handle]`, `/_/[channel]`, profile and authentication URLs remain routable.

The English HTML hydrates before the reader's language is applied. The
homepage preserves the visible section as translations change its height.
Keep the public title, description, social metadata and multilingual content
consistent with the primary page.

## Current landing page · 2026-12-12

A first-time visitor should understand password sync and encrypted file
sharing without interacting. Recipients can open the link in their browser
without signing up. Sending a real file starts in the app. Requesting uploads
and sending external mail require a paid plan. Prices and quotas come from
`membership.json`. Do not infer a new pricing review date from a web build.

The four previews are Share, Vault, Email and AI. Share is initially selected.
The mobile apps offer password autofill. An authorized device may approve
a new device after checking a scanned or pasted pairing request. Recovery
depends on prior setup. For the precise boundaries see the public
[account](../../docs/protocol/account_root_zh.md) and
[sharing](../../docs/protocol/cloud_zh.md) contracts.

The download buttons use `installFor`. The app list includes iOS and iPadOS
(App Store), Android (Google Play), macOS (Apple silicon) and Windows (x64).
Keep platform requirements visible before starting any direct download.
Linux uses the command-line installer. The page retains links to release
assets and checksums, the local signature verifier and the legacy archive.

## Regression checklist

Run `pnpm check`, `pnpm test` and `pnpm build` in `src/dmsg_frontend`.
Preview the generated `dist` with `pnpm preview`. The build checks the English
HTML before hydration and the two reading guides, including plan access flags.

1. Read the first screen with no interaction. The heading, explanation,
   download and optional demo must be visible immediately. The preview must
   stay on the chosen task. Check 320, 390, 1024 and 1440 CSS pixels with
   short and long translations, RTL and reduced motion.
2. Use the keyboard. Test Left/Right in the horizontal tab list (mirrored for
   RTL), Up/Down in the vertical layout, Home, End, Tab and menu Escape.
3. Enter `#collaboration`. Initially there is no generated link fragment,
   verified result or rejection notice. Encrypt a sample. Compare ciphertext
   with the opened sample and try the changed key. The original fragment
   should still open the same sample. Test Wi-Fi reveal and hide.
4. Use an empty and a non-empty note. Editing, changing samples or switching
   language must invalidate the previous result. Test unavailable WebCrypto,
   retry, late completion and a failed wrong-key check in the component suite.
   Never enter real secrets. No backend or real link is needed for this demo.
5. On narrow screens check that the result replaces the editor in place,
   with an Edit action to restore the draft. Follow the download action.
   Switch language both here and after manually scrolling away from a hash.
6. Compare Free with Plus, Pro and Max. Check file requests and outbound mail
   in the cards, comparison rows, English and Chinese static guides.
7. Open the device tour, file library, email details, permissions, privacy,
   architecture and developer examples on demand. Test direct visits to
   `#desktop`, `#permissions`, `#privacy`, `#terminal`, `#release` and
   `#faq-recovery` as well as clicks within the page.

### Assessing the message

For a short comprehension test, show either the previous first screen or
the new one to each participant for five seconds without clicks. Ask what
they can do, who needs an account and where they would start. Compare
unprompted correct answers for the two versions. Separately measure whether
the first action and result fit without scrolling. Layout measurements alone
cannot establish comprehension or conversion. No tracking is needed in the
page for this test.

## Local verification · 2026-12-12

The Chinese page was compared with `e7b9d855` using the built static preview
in the same embedded browser. Heights are CSS pixels with details closed.

| Viewport | First section, before → after | Document, before → after |
| --- | ---: | ---: |
| 1440 × 900 | 780 → 528 | 13,935 → 9,150 |
| 390 × 844 | 2,046 → 868 | 24,469 → 12,509 |

At 390 × 844, the first encryption action started 554px below the top of
the viewport after following the trial link. The old regeneration button
started at 1,090px. The new recipient view's download action ended at 808px.
The default sample, comparison and download could all be used without
additional scrolling after entering the trial.

- Checked the sample contract, edited text, empty input, server and recipient
  views, wrong-key feedback, and return to editing. The component tests
  exercise unavailable crypto, edits during work, failures and retry.
- Checked the desktop and narrow layout, German at 1024px, Arabic at 320px
  and 1024px, and English and Chinese. Switched between Chinese, English
  and Arabic at `#release`. The section stayed 88px from the top. Scrolling
  back to plans before switching preserved that position instead.
- Opened `#desktop`, `#files`, `#permissions`, `#privacy`, `#terminal` and
  `#faq-recovery` from fresh pages. The correct details opened below the
  header, including the developer parent of the terminal example.

The narrow viewports used a Mac user agent. Automated tests cover platform
selection. Physical devices, store installations, assistive technology,
production links, user comprehension and conversion were outside these checks.

## Figures

These examples run locally. The optional `ShareSandbox.svelte` performs
actual encryption and verification on a sample or the typed note, entirely
in browser memory. It never creates a public link. The other figures
illustrate app behavior with sample data.

- **The developer gatehouse** (`HeroArt.svelte`, scene in `hero-art.js`, shared with the six social cards): the mark drawn flat on its own 42 × 48 grid (the paths of `mark.svg`, no gradient or shadow) with five rooms in its dome: vault, files, mail, channels and the agent's Agent ID. You (desktop and terminal), Mei (a teammate), `project-assistant` (your agent) and a website (`connect.dmsg.net`) ask on the left; their traces rise over the post and drop down the gap without crossing. Agent Mail, Discourse and Knowledge, with their production hosts from `src/dmsg_client/production.toml`, sit on the right. Each round sends an item to the Vault, a message from Mei to Mail or Channels, and an agent write to Files. Each trace draws behind its packet and the destination lights up. A request stops at the gem, alternating between a statement to sign and a sign-in to `example.com`. Two rings mark it and one drains over 15 seconds. The approval window under the scene shows the kind, the source (`agent:` or `connect:`), what approving does, an expiry bar, Reject and Approve. Every state shares one grid cell so the window keeps its height. Approving sends a signature or sign-in result back up the trace to the asker, which gets a check. Rejection or expiry leaves the request unapproved. The agent then sends a letter to a host via the Agent ID room, which lights up as it signs. A log beside it keeps the last three events, and the idle window says “Approved without you: 0”. The scene runs on a clock that advances only while it plays: the pause button, scrolling it out of view or hiding the tab stop it. Below 560px the scene switches to a narrow layout with the network under the gate, and the approval window comes first. With reduced motion the scene is still, a request already waits, and each decision brings the next.
- **The desktop app** (`DesktopTour.svelte`): the main window with its sidebar, gate rail and title bar with the palette; each view shows one glance with sample data (a channel with an agent's message, files and their backup states, a login with its one-time password, contact rules and letters, requests waiting and decided, agents with their capabilities and an audit record with a `FORBIDDEN`). The tour advances every 5.6 seconds while on screen and not hovered, focused or chosen by the visitor; Lock shows the locked state with Unlock with Touch ID.
- **The project story** (`CollaborationStory.svelte`) and **the agent network** (`AgentNetwork.svelte`) are step-by-step examples; the story plays only when asked and shows each step's time running out on its tab.
- **Desktop and terminal** (`DeviceDuo.svelte`): one simulated daemon behind a desktop window and a terminal that accepts a few `dmsg` commands (`status`, `vault list|show|add`, `lock`, `unlock`, `attest file`, `approvals list`, `help`). Files has its own entry in the sidebar. The vault has no file items. `attest file` opens the approval sheet in the window; either side can decide. Locking in one pane is enforced in the other.
- **Files** (`FileLibrary.svelte`): the library on this device beside what the cloud holds. Back up asks first with the room it takes, then uploads under a random ID; a trashed file keeps its cloud copy; deleting a cloud copy takes a second click and leaves the file; a backup from another device gets its name only when fetched. “Uploaded without you” and “Deletions that crossed over” stay 0.
- **Agents** (`AgentPlayground.svelte`): capability switches, a scripted MCP run whose calls succeed or fail with `FORBIDDEN` according to the switches (a file-library write among them), and an audit record of grants and calls.
- **Websites** (`ConnectFlow.svelte`): the dmsg-connect/1 sequence, which stops at the approval window until the visitor approves or rejects.
- **Privacy** (`CipherLanes.svelte`): the visitor's text is encrypted in the browser with a throwaway AES-GCM key to show what the cloud holds, including its size; the note says dMsg's own format differs.

With `prefers-reduced-motion: reduce` the figures show still scenes that remain interactive, the headline and sections appear without motion, and smooth scrolling is off.

## Historical checks

The following dated records describe earlier builds and their release
conditions. Their platform availability, page order and test totals are
historical. Use the checklist above for new changes. Older screenshots and
manual notes remain available in the Git history of this file.

### Localization expansion (2026-10-28)

The website now offers 15 locales, adding `hi`, `id`, `pt-BR`, `ja`, `de`, `ko`,
`it`, `tr` and one `zh-Hant` catalog. Published legal translations and localized
social cards accompany the interface catalogs. The English terms and their
published digest are unchanged.

- `pnpm check`, `pnpm test` (four signer tests and 99 Vitest tests passed,
  one existing skip), and the production build passed. The local installed
  signer packages needed the repository's already-declared heartbeat patch;
  no dependency or lockfile changes were made.
- Headless Chrome verified all 15 menu choices, reload persistence, keyboard
  selection and regional startup preferences. All locales fit at 1280 and
  390 pixels without horizontal page overflow or uncaught page errors.
- Screenshots and the nine new social cards were inspected. The social-card
  generator now measures text with the renderer's font engine and keeps
  punctuation with its word when wrapping.

Machine translations received terminology and representative UI review;
native-speaker review, Firefox, WebKit and physical devices were not tested
in this pass.

### Second-stage languages (2026-10-28)

The site now offers 23 locales, adding Vietnamese (`vi`), Thai (`th`), Filipino
(`fil`), Malay (`ms`), Bengali (`bn`), Urdu (`ur`), Polish (`pl`) and Dutch (`nl`).
Every catalog has the English catalog's 960 messages and interpolation arguments.
Privacy, support, terms and SVG/PNG social cards also include all eight languages.
Regional preferences resolve to these catalogs; legacy `tl` selects Filipino.
Urdu uses RTL for the document, menus and hero illustration. Thai/Bengali/Urdu
have system font fallbacks and script-appropriate heading spacing.

Validation: `pnpm check`, four signer checks, 99 Vitest tests (one existing skip),
`pnpm build`, and generation/inspection of the eight new social cards passed.
Chrome checks covered all 23 selections, reload persistence, menu keyboard access,
regional startup, and screenshots at 1280 and 390 CSS pixels. Reviewed all eight
new mobile screenshots, including Urdu RTL. Translation review corrected key
software terms, approval gestures, storage actions and quantity labels; it did
not include native-speaker proofreading of every sentence.

### Membership benefits (2026-10-28)

The landing page now compares Free, Plus, Pro and Max, with annual prices,
encrypted cloud storage, active devices and channels, monthly formal signatures
and multisig wallet creation slots. It links to installation and explains payment
options, quota scope and the separate wallet activation fee. All 23 locales
include the new copy; numbers, prices and the configuration check date follow
the selected locale. The header labels the section Pricing; the section itself
keeps Membership. The landing navigation folds into its menu at 1280px.

The displayed figures are a dated public configuration snapshot, not a live
quote. Anonymous mainnet queries on this date checked commerce
`uwist-sqaaa-aaaaj-qsjyq-cai` (`list_catalogs`, effective version 2) and wallet hub
`ghcje-dyaaa-aaaas-qg7va-cai` (`get_hub_config`). Annual USD prices are
0/10/50/200, storage is 100 MiB/1 GiB/10 GiB/100 GiB, channels and monthly
formal signatures are both 5/20/100/10,000, and wallet slots are 0/1/3/10.
Device limits 2/3/5/10 follow the public `PlanId::device_limit` implementation.
Recheck these sources when updating the snapshot; the Rust default catalog
differs from the current production catalog. The app confirms current terms.

Validation: `pnpm check`, four signer tests, 99 Vitest tests (one existing skip)
and the production build passed. The Codex in-app browser checked the production
build in all 23 locales at 320, 390, 760, 1000, 1100, 1280, 1281 and 1440 CSS
pixels: all four plans remained present, no horizontal page/header/benefit
overflow occurred, and benefit rows aligned across adjacent columns. No browser
errors occurred during this final matrix. Representative desktop and mobile
screenshots and keyboard navigation were checked separately.

The three trust-section icons now sit inside their headings, beside the text
instead of on a separate line. Checks across all 23 locales at 320, 390, 760,
1100, 1281 and 1440px confirmed the 10px inline gap, first-line alignment and
absence of overflow, including Arabic and Urdu RTL. The Chinese mobile
rendering was inspected with all three headings visible together.

At that review, the mobile-app FAQ stated that iOS was in private beta and Android development
is expected to finish soon, consistently across all 23 locales. Its English,
Chinese, French and Arabic answers were checked at 390 and 1280px with no text
or page overflow; the updated Chinese answer was inspected in the preview.

Not run: Firefox, WebKit, physical devices, screen readers, native-speaker
proofreading, or checkout/payment against production. No site was deployed.

### iOS App Store release (2026-11-10)

The homepage and download section now link to the public iPhone/iPad app at
`https://apps.apple.com/app/id6827050680`, without a country or region path.
The three platform/availability messages are updated in all 23 locales; Android
remains in development. The shared download selector sends iPhones and iPads,
including iPadOS using a desktop user agent, directly to the App Store. The
unreleased-app fallback is removed. Bilingual reading guides, generated HTML,
Markdown/LLM guides and SoftwareApplication metadata also include iOS downloads.

Validation: `npm run check` reported zero errors and warnings; `npm test` passed
7 Node tests and 144 Vitest tests, with the 2 live share/request tests skipped
because their environment inputs were absent. `npm run build` passed, including
the generated public-content checks for the region-neutral download link and
iOS/iPadOS metadata. The pnpm launcher could not create its temporary package
manager directory in the restricted environment, so the same package scripts
were run through npm using the existing dependencies.

The production preview was checked in the Codex in-app browser across all 23
locales at 320, 390 and 1440 CSS pixels. Both App Store buttons kept the same
region-neutral destination, fit their viewport and had no text overflow; there
was no horizontal page overflow. English/Chinese desktop, Chinese mobile and
Arabic RTL screenshots were inspected. Keyboard navigation reached the App Store
link with visible focus and opened the phone FAQ; the Chinese and Arabic answers
showed public availability. No browser console errors were recorded.

Not run: physical iPhone/iPad installation, Firefox, screen readers or
native-speaker proofreading. No site was deployed.

### Copy and micro-motion pass (2026-12-27)

Copy changed in all 23 locales: the closing headline no longer says that only
encrypted copies are sent, because ordinary email also exists; the four trust
notes and the encrypted-email answer are shorter; and the payment answer now
lists the yearly Stripe card subscription, which a read-only mainnet query of
commerce `get_stripe_config` reported as live for Plus, Pro and Max. The German
page addresses the reader as "Sie" throughout. Both reading guides carry the
same answers. Footer links to ICPanda point at `https://pandadao.org`.

Motion follows the micro-motion list in `DESIGN.md`. Arrows on primary buttons
previously jumped on hover because the transition named `transform` while the
rule moved `translate`; they now ease. Reduced motion also covers
pseudo-elements. In the trust section, two adjacent disclosures share one rule
instead of standing 30px apart.

Validation: `svelte-check` reported zero errors and warnings, 7 Node tests and
212 Vitest tests passed (2 live tests skipped, no environment inputs), and the
production build passed its public-content checks. Headless Chrome opened the
production build in all 23 locales at 320, 390, 1024 and 1440px with every
disclosure open: no horizontal overflow and no page errors. The new motion was
probed in English, Arabic RTL and reduced motion. Chinese, English, German and
Arabic screenshots of the changed sections were inspected.

Not run: Firefox, WebKit, physical devices, screen readers or native-speaker
proofreading. No site was deployed.
