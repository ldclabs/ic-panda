---
name: dMsg desktop
colors:
  light:
    paper: '#F7F8F4'
    paper-dim: '#EEF2EB'
    surface: '#FFFFFF'
    surface-2: '#F3F6F1'
    pale: '#E8F0E9'
    wash: 'rgb(16 37 31 / 5%)'
    line: '#DAE3D9'
    edge: '#84968A'
    edge-soft: '#C9D4CB'
    ink: '#10251F'
    ink-2: '#2B3F36'
    muted: '#4E6257'
    faint: '#637769'
    forest: '#145C45'
    forest-hover: '#0D4433'
    on-forest: '#FFFFFF'
    focus: '#145C45'
    gem: '#B45309'
    gem-pale: '#FBF1E6'
    danger: '#B91C1C'
    danger-pale: '#FDF0F0'
    ok: '#166534'
    ok-pale: '#ECF7EF'
    warn: '#92400E'
    warn-pale: '#FCF4E4'
    avatar-forest: '#C0ECD7'
    avatar-forest-ink: '#264E3E'
    avatar-sage: '#D2E8DB'
    avatar-sage-ink: '#384B42'
    avatar-amber: '#FFDBCA'
    avatar-amber-ink: '#763300'
  dark:
    paper: '#0E1512'
    paper-dim: '#111A16'
    surface: '#151F1B'
    surface-2: '#1A2621'
    pale: '#1E2D26'
    wash: 'rgb(229 238 232 / 6%)'
    line: '#26372F'
    edge: '#5F776A'
    edge-soft: '#34483E'
    ink: '#E5EEE8'
    ink-2: '#CBD8CF'
    muted: '#A3B7AC'
    faint: '#8EA398'
    forest: '#5CC497'
    forest-hover: '#7ED6AE'
    on-forest: '#08201A'
    focus: '#A9D5BD'
    gem: '#F2A65A'
    gem-pale: '#2B2117'
    danger: '#F08A8A'
    danger-pale: '#2C1818'
    ok: '#74D39E'
    ok-pale: '#13261B'
    warn: '#F0B84A'
    warn-pale: '#2A2210'
    avatar-forest: '#264E3E'
    avatar-forest-ink: '#C0ECD7'
    avatar-sage: '#384B42'
    avatar-sage-ink: '#D2E8DB'
    avatar-amber: '#763300'
    avatar-amber-ink: '#FFDBCA'
typography:
  title-1:
    fontFamily: Inter Variable
    fontSize: 26px
    lineHeight: 32px
    fontWeight: '600'
  title-2:
    fontFamily: Inter Variable
    fontSize: 20px
    lineHeight: 26px
    fontWeight: '600'
  title-3:
    fontFamily: Inter Variable
    fontSize: 15px
    lineHeight: 20px
    fontWeight: '600'
  body:
    fontFamily: Inter Variable
    fontSize: 13.5px
    fontWeight: '400'
    lineHeight: '1.55'
  callout:
    fontFamily: Inter Variable
    fontSize: 12.5px
    fontWeight: '400'
  caption:
    fontFamily: Inter Variable
    fontSize: 11.5px
    fontWeight: '400'
  code:
    fontFamily: ui-monospace
    fontSize: 12px
    fontWeight: '400'
rounded:
  pill: 6px
  control: 8px
  panel: 12px
  section: 16px
  dialog: 16px
  full: 9999px
spacing:
  unit: 4px
  control-inline: 8px–12px
  panel: 16px–24px
  between-groups: 20px–32px
  control-height-xs: 28px
  control-height-sm: 32px
  control-height-md: 32px
  control-height-lg: 40px
  sidebar: 236px
  sidebar-collapsed: 64px
  page-max: 860px
  page-max-wide: 1040px
  main-window: 1180×760 (min 760×540)
  approval-window: 460×720 (min 400×560)
motion:
  spring: '--ease-spring: what pops (notices, a radio dot)'
  spring-soft: '--ease-spring-soft, 200ms: what arrives (the command palette, dialogs)'
  calm: '--ease-calm: what moves (the sidebar collapsing, a collapsible opening)'
---

## Brand & Style

The desktop is the **Gatehouse** (门房) of the dMsg mark: it keeps the vault
and the channels, receives what websites, the terminal and agents ask for,
and lets the person decide what passes. It shares the website's palette,
type and icon family (`src/dmsg_frontend/DESIGN.md`) and adds what an
everyday application needs: density, a dark theme, and states for hover,
selection and overlays.

Three ideas decide the layout:

1. **The gate rail keeps state in view.** Locked or not, the versions
   waiting to sync, background online and the daemon connection sit at the
   foot of the sidebar, always in the same place. The lock has one control:
   its state and the step that opens the device while locked, a Lock button
   once unlocked. In the expanded sidebar, the state has its own row and the
   opening action fills the row below it; translated button text wraps and
   the rail keeps its height while navigation scrolls in short windows.
2. **Objects first.** A view is a list beside the object it opens; new
   items, imports and transfers open in dialogs instead of sharing the page
   with the list.
3. **Passing the gate is a ritual.** The approval window reads as a ticket:
   who asks, the way the request came, what is signed or paid, what
   approving does, then the technical fields.

The plan, its diagnosis and its record are in
[archived desktop design record](../../archived/docs/dmsg_desktop_design_zh.md).

### Scope and Source of Truth

This file describes the desktop renderer as built (`src/renderer`). The
tokens above are the values of `src/renderer/app.css`; when they differ, the
code wins and this file is corrected. Website pages keep their own design
file; the website's `/legacy` migration panels use the same controls in the
site's tokens (`src/dmsg_frontend/src/lib/legacy/ui`).

## Rules

- **R1 State before content.** Lock, sync and waiting requests have fixed
  places and are told by text and icon, never by color alone.
- **R2 One object, one place.** Selecting opens the object beside its list;
  flows that create or move something open in a dialog.
- **R3 Identifiers are recognizable, inspectable and copyable.** An ID shows
  as a neutral chip with its first and last four characters; the tooltip
  holds all of it and a click copies it. Equal abbreviations do not prove
  equal IDs. Internal file, version and vault-item IDs belong at the end of
  detail content, after the content and version history, in the shortened
  `Id` presentation. Version rows also use shortened IDs. Hover or keyboard
  focus exposes the full value; copying always uses the complete identifier.
  A long ID shown whole (the approval window, technical details) reads in
  groups of four with a thin gap between them (`idChunks`); copying still
  gives the plain value.
- **R4 Consequence first, details after.** Approvals, grants and transfers
  say in one sentence what will happen; raw fields stay folded below.
- **R5 Risk costs one more step.** Reject has the focus; Approve waits 1.2
  seconds after a request appears or changes, or the window comes back to
  the front; what the daemon rates high-risk (payments, device revocation,
  the signing policy, the recovery delay, binding or removing a login, the
  Agent principal) is approved by holding the button for a second and,
  where the Secure Enclave keeps the fast-unlock key, with Touch ID or the
  login password.
- **R6 Motion only shows cause and effect.** What pops springs, what arrives
  eases in, work under way shimmers. Buttons do not move or blink; one
  whose click is still waiting turns a ring. Everything stops under
  reduced motion.
- **R7 Shared controls are the default.** Views compose the kit below.
  Missing controls are implemented once in the kit, with the same tokens,
  keyboard behavior and states. A browser-default control with an accent
  color is not a finished desktop component.
- **R8 One active account.** Only the sidebar account menu selects a workspace
  or signs in to another account. Settings, reminders and the command palette
  do not offer additional account selectors. Lists and actions use the current
  session's account; a notification's original account only gates opening its
  target and never selects the account shown by a business view.

## Colors

The light theme is the website's: **Paper** ground, **Surface** white for
panels, **Ink** text, **Muted** and **Faint** for secondary and tertiary
text, **Forest** for the primary action, selection and links. The dark theme
keeps the same roles on deep forest neutrals with a lighter Forest
(`#5CC497`) that carries white-on-dark contrast. The person picks system,
light or dark; the choice lives in the profile's `appearance` file and
reaches both windows through `nativeTheme` and `prefers-color-scheme`. Write
colors as the tokens (`bg-surface`, `text-muted`, `border-line`), never as
literal hex values.

- **Line** separates content; **Edge** (3:1 on white) is the boundary of
  small controls that need one (checkboxes, radios); **Field-edge** is a
  text field's hairline (Ink at 18%, 16% in the dark theme), darker on
  hover, with a faint inset along its top, as a Mac text field: its label
  names the field and focus rings it in Forest, and Increase contrast
  (`prefers-contrast: more`) turns it back into Edge. **Edge-soft** draws
  quiet boundaries such as scrollbars; secondary buttons are raised by the
  `control` shadow instead, since their label already identifies them.
- **Gem** amber means "waiting for you": the waiting count, the request's
  kind chip, the diamond. It is not decoration.
- **Select** marks the selected row of a list without the focus (1.2:1 on
  Paper); while the list holds the focus the row takes **Select-strong**
  (Forest; a deeper Forest in the dark theme) with white text, as system
  lists do. **Pale** marks a chosen card or tint; **Wash** is hover.
- **Avatar** tints (forest, sage, amber, each with its own ink, swapped in
  the dark theme) are the iOS palette's and only color people's fallback
  avatars; a person never wears Gem or Warn.
- On light tinted surfaces, tertiary text uses the existing Muted ink. On
  Pale this gives small metadata a 5.63:1 contrast ratio; Faint on Paper is 4.50:1.
- State colors come with text and an icon. **Ok** means a named step
  completed (verified, held by the relay), **Warn** an unresolved condition
  (waiting to sync, conflict, rotation needed), **Danger** a failure or a
  destructive consequence. Reject and Cancel stay neutral.

## Typography

Inter Variable is bundled with its optical-size axis
(`@fontsource-variable/inter/opsz.css`), so titles tighten and small text
opens up; PingFang SC and Microsoft YaHei are the CJK fallbacks and
`ui-monospace` carries IDs, hashes, capabilities, packets and code.

Text takes one of seven sizes, defined in `app.css` and listed in `ui.ts`
(`typeScale`), so tailwind-merge treats them as sizes:

| Token | Size | For |
| --- | --- | --- |
| `text-title-1` | 26/32, −0.012em | the plan, an amount, the first-run title |
| `text-title-2` | 20/26, −0.008em | an open item, file, letter or reminder |
| `text-title-3` | 15/20 | the view title, a dialog, a section |
| `text-body` | 13.5 at 1.55 | reading text, list rows, buttons, menus, inputs |
| `text-callout` | 12.5 | a row's second line, descriptions, field names, notices, small buttons |
| `text-caption` | 11.5 | times, counts, badges, group names, shortcut keys |
| `text-code` | 12, monospace | IDs, hashes, paths, packets |

Titles add `font-semibold`. Tailwind's own sizes are removed, and
`tests/ui-typography.test.ts` rejects arbitrary sizes such as `text-[12px]`;
a new need is a new token here, not a size in a view.

Muted carries secondary content: a row's second line, descriptions and field
names. Faint is for times, counts, placeholders and disabled hints only.

Numbers and times use tabular figures. Lists show relative times ("2 min
ago") with the full time in a tooltip. A translated label never sits in the
monospace face: Arabic loses its letter joining there, so only the value
(an ID, a revision) is monospaced.

## Layout & Spacing

- **Main window**: sidebar (236px, 64px collapsed) and a title bar (60px)
  over the view. The sidebar's top is the title bar's line, with the
  window's buttons: the sidebar toggle, back and forward, 32px each. On
  macOS the window has no title bar of its own: the traffic lights sit over
  the sidebar's vibrancy, centred on that line, and the buttons follow them
  (82px from the edge; 18px in full screen, which hides the lights). On the
  other systems the mark leads and the buttons end the line. Collapsed, the
  title bar reaches over the rail's top and takes the buttons, on macOS at
  the same place. In right-to-left text the lights stay at the top left,
  over the title bar's end, which leaves them 84px. The title bar is the
  drag region and names the view once; a view does not repeat its name or
  a subtitle below it. It sits on the view's Paper without a rule; the
  rule appears while content scrolls beneath it. On macOS the sidebar has no
  tint of its own over the system material, and its small text uses Muted.
  The sidebar's icons are Forest; the open view's is the filled form
  (`filled` in `glyphs.ts`). The sidebar folds to its rail below 900px, whatever
  the person chose, and comes back with the room. The window's place and
  size return when it opens again.
- **Secondary navigation** uses Paper across the toolbar and Paper Dim in the
  navigation column. Email folder tabs share the toolbar above the message
  list and reader with the message actions and Compose. In the compact list,
  or when the translated tabs exceed the remaining space, a folder picker
  takes their place. The compact reader has a back button to its folder. The mail
  list gives the sender and date one line, then the subject and up to two lines
  of preview. Message actions stay in the toolbar while the letter scrolls.
  A conversation keeps its position and previous, next and latest controls
  at the top of the reader. The message picker opens at the current message,
  with the oldest first. Arrow keys browse summaries. Enter opens one letter
  and Escape returns to the reader. The original folder selection stays put.
  In Email, ⌘N writes and ⌘R replies (Ctrl on other platforms). Development
  builds use ⌘/Ctrl+Shift+R for window reload.
  Contact identities and external addresses use a single copyable value. Mail
  and contact editors share labelled header rows with visible keyboard focus.
  In Settings, Email & Domains presents custom domains, privacy aliases and
  receive policy and keys as consecutive sections on one scrollable page.
- **Pane views** (vault, files, channels, inbox) run edge to edge: a filter
  or list column (248–320px), the open object, and for channels a members
  drawer (256–280px); the file library adds a folder tree (220px) before
  its list, and its links, cloud backups and trash places take the list's and the object's
  room as one page. Container queries narrow them: the vault's filter rail turns
  into a menu below 860px; the file library’s places move into a dialog below
  800px, leaving room for its list and detail; the members drawer floats over the timeline below
  860px. Below 720px, Settings shows the current section in a Select that
  opens the full section list.
  The channel, vault and file lists take their width from `PaneHandle`: drag it,
  move it with the arrows, Home and End, or double-click for the default.
  The members drawer starts closed and stays as it was left.
- **Page views** (agents, signatures, plan, settings) scroll as one column of
  sections, 860px wide (1040px for the capability matrix), with tab bars or
  a section list for their parts. Tab bars wrap when longer labels no longer
  fit on one line. An empty inbox uses the whole narrow pane for its status.
- Spacing has a 4px base: 8–12px inside controls, 16–24px inside panels,
  32px between page sections. Text-button heights are 28, 32 and 40px. Icon tools are 32px squares; panel close buttons are 36px squares.

## Elevation & Shapes

Order of separation: spacing, a rule, a tint, a border, a shadow. Only
floating layers (menus, tooltips, the palette, dialogs, notices, the import
card) have the `pop` shadow. Radii: 6px pills and chips, 8px controls and
list rows, 12px panels, 16px sections and dialogs. People (participants,
members, letter senders, accounts, direct conversations) are circles;
channels and objects are rounded tiles, as on iOS and Android.

## Icons

One family, Remix Icon 4.6.0 (Apache-2.0, `public/licenses`), line style,
inlined in `components/glyphs.ts` so they take the text color. Names say what
an icon is for (`vault`, `conflict`, `epoch`), with the Remix name beside
each path. 18px in navigation and toolbars, 16–18px beside button text, and 20px in large buttons and section titles. Status marks remain 12–14px; empty states use 40px in Forest without a decorative frame. Panel close buttons use a 20px SVG with a tighter viewBox, giving the existing Remix cross about 14px of visible width inside a 36px hit area. Icons that point along the reading direction (`chevron-end`, `enter`,
the sidebar toggles) mirror right to left; the send icon is flipped where it
is used. Every icon-only button has an accessible name and a tooltip.

## Motion

Three curves, the springs from anda-bot's extension: `--ease-spring` for
what pops (notices, a radio dot), `--ease-spring-soft` for what arrives (the
command palette, dialogs), `--ease-calm` for what moves (the sidebar
collapsing, a collapsible opening). Menus grow out of their trigger
(`--bits-floating-transform-origin`) and only fade when they close; the
first tooltip of a hover slides 4px out of its control, and the next one,
moving along a toolbar, shows at once. Work under way uses the text `shimmer` or
the `progress-run` band; time running out uses the `drain` bar (an armed or
shown secret) and the approve delay fills inside the button. Under
`prefers-reduced-motion` every animation and transition ends at once, and the
drain bars hide.

Small motions, 120–320ms, from `components/motion.ts`, which asks for
reduced motion as each starts: a view, and the item in a detail, fade in
when they change (`arrive`, without remounting); a channel that moves up
on news slides there (`flip`) and a new one fades in, in lists under 100
rows; another's message that arrives while the conversation is open fades
in, and one's own outgoing message too; the favourite star and an ID's copy
check pop once; notices spring in and fade out. A badge pops in and shrinks
away when it clears (`pop`, `shrink`); its number is a `Count`, whose
changed digits roll up when it grows and down when it shrinks (`roll`).
A copy from an `Id` with a copy mark, or from a `CopyButton`, shows a check
for 1.2s instead of a notice. A refused password shakes its field and
selects what was typed (`shake`); releasing a hold-to-approve early runs
its fill back. A sent message's receipt draws its second tick once every
member has it.

Things that appear show how: a shown secret develops from a blur and
hides at once (`develop`); an avatar's picture fades in over its letters
once loaded; a notice that comes after its view opened unfolds and pushes
what is below down (`fold`); a tag chip pops in, and a removed one shrinks
while the rest move up; a pill's colours cross over and its words rise
when its state changes; a channel's name loses its unread weight
smoothly. A slider's thumb grows while pressed and glides on a key or a
click on the track, but follows a drag at once; a calendar's next month
slides in from the side it was paged to. A jump from the command palette
or a vault attachment brings its row into view and highlights its edge
once (`land`). A saved file note reports success in a notice. Appearance
changes apply directly to the live window. The locked page's shackle
closes as it appears and lifts while unlocking; sidebar labels fade in
after the sidebar has most of its width; a pane handle grows its line
from the middle on hover.

Controls show where a choice went (see Motion above for the
grammar and budgets). A segmented control's thumb and a tab bar's underline slide to
the new pick (`indicator` in `motion.ts`, 220ms spring-soft); a checkbox
fills from its centre and draws its tick; a switch's thumb slides across
and stretches while pressed; a collapsible unfolds to its height (220ms)
and folds faster (140ms); a keyboard focus ring settles in from a little
outside and leaves at once, except where arrow keys move the focus inside
a group (`data-roving`, lists, menus, grids).

## Components

The kit lives in `src/renderer/components`; views compose it and do not
restyle a control by hand.

- **Buttons** — `buttonClass(variant, size)` and `iconButtonClass` in `ui.ts`: `primary` (one per
  area), `secondary` (raised off the page by the `control` shadow, a hairline
  and a soft drop, as a Mac push button, not a drawn frame), `subtle` (a
  Wash tint without an edge, for actions inside a row, a notice or a line of
  text; every `xs` action), `ghost` (toolbars, the actions in an open
  object's header, icon buttons), `danger` (a destructive step, raised with
  Danger text). The pointer stays an arrow over every control; only links
  (`a[href]`) show the hand. A button its click disabled
  turns a ring over its label while the bridge calls that click started run
  (`pending.ts`, after 150 ms); views only disable it by their `busy` flag.
  A button that copies text the window shows is a `CopyButton`: its icon
  turns to a check for 1.2s instead of a notice. Secrets are copied through
  the main process and keep their countdown notice.
- **Menus** — bits-ui DropdownMenu and ContextMenu with `menuContentClass`
  and `menuItemClass`; destructive items last, after a separator, in Danger.
  `Select` is a dropdown that checks the chosen option. `SearchSelect` is a
  searchable, closed set of choices, with labels, hints and disabled options.
- **Choices** — `Switch` (a setting that is on or off and takes effect at
  once: its words first, the switch at the row's end), `Checkbox` (options
  sent with a form, several choices, a confirmation), `Radio`, `Segmented`
  (one of a short ordered set), radio cards for types and modes, `Suggest` for free text with
  suggestions, `TagInput`, `SecretInput` (hidden while typed, with a
  generator for logins).
- **Dialogs** — `Dialog`: icon tile, title, a line of description, scrolling
  body, footer with the decision on the end side. Escape cancels. The
  new-item, edit and letter forms submit with ⌘↵.
- **Pages** — `components/page`: `Page`, `Section` (unframed title, description,
  actions, flush lists), `Group` (settings rows in one Surface card with a
  rule between rows, as the system's settings group them), `Notice` (info,
  warn, danger, ok), `Pill` (states), `Id` (the neutral ID chip), `Field`,
  `Fact` (label and value rows), `TabBar` (`onPick` when a route owns the
  choice), `Count` (a badge's number), `Empty` (an empty place: 40px Forest mark, a title, one line,
  actions side by side).
- **Loading** — a list's first read shows `Placeholder` rows after 300ms,
  still under reduced motion, with a status for screen readers; small
  inline reads keep a line of text.
- **Technical details** — revision, root generation, item and version IDs,
  SHA-256, the security snapshot and raw audit fields sit in a `Collapsible`
  at the end of the detail, closed by default; footers keep the sync state
  and times.
- **Lists** — a list's container has `data-list`; its current row
  (`aria-current`) or chosen rows (`data-chosen`) take Select, and Forest
  while the list holds the focus (`app.css`). Vault and file rows lead with
  a 32px type tile (`bg-forest/12`, the icon in Forest), which follows the
  selection's ink.
- **Feedback** — `toast()` notices, above composers, footers and open dialogs:
  a raised Surface card with the `pop` shadow, at most two at once. A
  failure (a text from `errorText`) carries the warning mark; the close
  shows on hover or focus. A notice stays while the pointer or keyboard focus
  is inside it.
  A copied secret's notice counts down to the clipboard being cleared and
  never pauses, since the clipboard clears on time. Errors
  that belong to a form stay in the form.
- **Avatars** — `Avatar` with `person` for a person (a circle), without for
  a channel or object (a rounded tile); published images from certified
  public profiles, with initials (or an ID's first two characters) as the
  fallback. Participant images load
  when their rows become visible, through the daemon's bounded, encrypted URL
  cache; repeated messages and channel visits share the result. The fallback
  tone stays with the ID; it helps recognition and never means verified.

### Form control contract

Use semantic HTML inside the design system. Ordinary text inputs and
textareas already get their border, height, background, focus and disabled
styles from `app.css`; they are not unstyled just because a view contains
an `<input>`. They still need a consistent field layout and visual review.
`Field` supplies the visible label and optional help; connect help/errors
with `aria-describedby` and invalid state with `aria-invalid`. A placeholder
is an example, not the only label. For a compound control, explicitly name
its interactive element; do not nest labels or put several unrelated
controls inside one label.

| Need | Required implementation |
| --- | --- |
| Short fixed choice | `Select`; use `Segmented` for a small set worth keeping visible |
| Long list of items, files, agents or channels | `SearchSelect`, or an existing domain picker; search labels and safe metadata, show unavailable reasons |
| Free text with suggestions / multiple tags | `Suggest` / `TagInput` |
| Setting on or off that applies at once | `Switch` |
| Option sent with a form, several choices, a confirmation / one-of-many choice | `Checkbox` / `Radio` within `RadioGroup.Root` |
| Text or multiline input | `TextField` / `TextArea`, with linked labels, hints and errors; numeric text uses `inputmode`, amounts use the wallet’s amount field |
| Typed password, token, private key or secret-bearing link | `SecretInput`; preserve multiline values, masking and existing clipboard boundaries |
| Standard action / icon tool | `buttonClass` / `iconButtonClass`; icon-only controls need a name and tooltip |
| Confirmation / feedback | `Dialog` / `Notice` and `toast`; explain the consequence and retain the approval-window boundary |
| Date / month / local date-time | `DateInput`: typed calendar value, themed calendar/month popover, validation and explicit local timezone for time |
| Bounded numeric choice / progress | `Slider` / `Progress`, including keyboard controls, accessible values and unknown progress |
| OS file/directory choice or system identity confirmation | Existing main-process bridge; preserve the platform/security dialog |

Do not introduce native `select`, `datalist`, checkbox/radio/range inputs,
browser date/time/color pickers or `window.alert/confirm/prompt` directly in
a view. Do not replace them with hand-written clickable divs. A new shared
control must preserve accessible semantics and keyboard navigation, using
bits-ui where suitable. Native internals are acceptable only when their
visible states are deliberately themed and verified; a wrapper alone or
`accent-color` alone does not meet this requirement. New input types and
dynamic types require inspection of every reachable type.

Extend shared components instead of overriding their borders, heights,
focus rings or colors in a view. Width, alignment and content density may
adapt to the task. Match control rows at 32px by default; bound and scroll
long menus, wrap hints and errors, and keep labels readable in narrow and
RTL layouts. Inspect hover, focus, selection, disabled, loading, error and
empty states in both themes. Reusing a component does not prove that the
resulting layout is polished.

This contract covers the main view, settings and all its child views,
dialogs, popovers and the independent approval window. The original native-control debt is resolved.
The repository test now permits no view-level exceptions. The dynamic
input inside `TextField` is bounded to the five reviewed text types; this
component implementation is separately recognized by the checker.
When implementing a themed native primitive inside a new shared component,
add a specific checker rule and interaction coverage for that implementation;
do not add new view-level uses to the historical debt baseline.

### Shared form behavior

`TextField` and `TextArea` associate a persistent label with the input ID,
link hints and errors through `aria-describedby`, and mark invalid fields
with `aria-invalid`. Readonly values retain selection and use the secondary
surface. Keep copy actions separate from editable input, and let failure
leave the draft available for retry. Use `hideLabel` only when the same
field already has a persistent visible label, as in the vault field editor.

`DateInput` preserves `YYYY-MM-DD` and `YYYY-MM` calendar values. Local date
and time display a space between the parts and serialize with `T`; the
hint names the device timezone. Reject rollover dates, invalid times and
caller-provided maximums. Callers must also gate submission/export: a red
field alone must not let JavaScript normalize an invalid date into an action.
Its popup and the password generator fit the available viewport height and
scroll internally. Escape dismisses the topmost popup before its dialog;
inline editors alone handle their own cancel shortcut.

### Patterns

- **Sync status** — the gate rail keeps normal sync to one line. The last
  successful cloud sync is available in the tooltip on hover or keyboard
  focus. Show a pending count separately only when the main label names
  another state; failures also show the last success, retry time and relevant
  storage action. Before the first verified baseline, show the receive/verify
  stage and available counts in the rail; empty Vault and Channel lists explain
  that initial sync is pending. A server busy deadline disables retry until it
  expires. Settings uses the same state and last successful time. Optional file
  backups do not produce a persistent warning
  in the file sidebar; device-binding decisions retain their local-data warning.
- **Settings** — show effective settings first. Public profile, device
  capabilities, file preferences and account security each open their own
  editor. Language and appearance stay immediate choices. Hide migration
  and lookup forms until requested. Signing limits and purposes share one approval. Unchanged or
  invalid drafts cannot be submitted. A pending request shows its receipt
  until it settles; request creation does not change the displayed setting.
  Background refreshes retain edited fields and submission errors. Cache
  clearing needs a known, nonempty cache; cancelling system dialogs never
  reports success. Recovery
  alerts stay visible in the overview; cross-device key setup is folded.
- **Vault fields** — values remain selectable; a fixed copy icon handles the
  frequent action. The field's more menu and right-click menu share Copy,
  Open website when applicable, View in large type, and Copy field reference
  when supported. References retain a separate explanation and success notice;
  selected text keeps the system's text-copy menu. Empty fields stay hidden,
  long values wrap, and field groups preserve their original capitalization.
  Favorite moves to the item's more menu, with its state beside the title;
  Edit stays visible and metadata stays at the bottom.
- **Secret field** — one click copies through the main process. The first
  click on Show arms it for three seconds with a draining bar; the second
  shows the value, which hides after a minute. The large-type dialog shares
  that value and deadline, including the bar's elapsed time. Closing it,
  changing the source version or locking clears plaintext and cancels late
  reveals; a sync ACK for the same version keeps the view. The dialog returns
  focus to the field menu, including when closed during a pending reveal.
  Historical secrets remain read-only; managed fields keep desktop read/copy
  access without gaining field references or editing.
- **One-time code** — the field and its large-type view share the live code,
  countdown and retry action. A refresh keeps the row and its copy action in
  place, masking the expired code until the next one arrives. Clipboard copies
  expire no later than the code or the usual 30-second limit, including time
  spent waiting for its RPC; a code that expired on the way is replaced by the
  next one.
- **Conflict** — the current version and the copy side by side, changed
  fields tinted, the body diffed line by line; both choices weigh the same.
- **Adding files** — a job card per file with its chunks done, above the
  library's list; a card for a backup or a fetch the same way. Done when
  the daemon has it encrypted; a backup is its own, explicit step with a
  confirmation that names what goes and the cloud's room. Cloud tasks remain
  visible on the Cloud backups page too. Transferred bytes do not mean success:
  show an indeterminate committing/verifying phase until the daemon confirms the
  result, and keep pause, retry deadline and retry controls on the same card.
- **Status of a file** — one icon with a tooltip, in the row and as a pill
  in the detail: on this device, backing up, backed up, only in the cloud,
  over the cloud's limit, failed. Never by color alone.
- **Messages** — bubbles, up to 60 characters wide with a 16px radius.
  One's own sit at the end in Forest with white text, a deeper Forest in
  the dark theme (`bubble-mine` in `app.css`, whose inner inks follow it),
  without an avatar or name; others' sit at the start in Surface with a
  Line edge, after the sender's circle and, at the start
  of a run, the name. A message that follows the same sender closes up and
  narrows its corner on the sender's side. The time and the receipt sit at
  the bubble's end in the caption size; a reply's quote sits inside it;
  files, images and packets are cards below it. Retracted and unreadable
  messages stay plain italic lines. The hover tools float beside the bubble
  on the open side, a Surface strip with the `pop` shadow.
- **Message states** — sending (shimmer) until the relay stores it, then a
  check with its sequence number; refused messages stay with Retry and
  Discard.
- **Plan and names** — Membership, Names and Payments tabs; each section
  loads on its own and shows the locked state when it needs the device
  unlocked. Unconfirmed membership shows no effective tier, active contract
  badge or remaining days; related stale-usage failures share its refresh hint.
  Confirmed expiry is informational; export warnings require an actual
  over-limit notice. App Store sandbox terms are marked as TestFlight tests.
  Manual refresh updates membership before retrying usage.
  A plan card says what buying it does now (subscribe, renew from
  the end date, upgrade for the difference, switch at the end) or why not
  and when. An order is a pill for its state with only the actions that
  state allows. Moving a name is a dialog that gives the token to copy, a
  `dmsg://handle/accept#…` link or a direct conversation; the receiver
  accepts in its own dialog and can tell the owner in a conversation, and
  the owner completes within ten minutes.
- **Approval ticket** — kind chip with the gem diamond, the requester, the
  trail (relayed hops dashed), the content, "when you approve", folded
  technical fields, then the fixed decision area: expiry line, Reject, Approve or Hold to
  approve, and after a decision the steps the daemon reports.
- **Empty and locked states** — `Empty` and `Locked`: the 40px Forest mark,
  one sentence, and the next action (log in, unlock, continue setup, new
  item, import).
- **Devices** — each device shows its role, "this device", the ID and when
  it was added. The capability count opens the recorded permissions. An
  unlocked account can request changes to an active device's permissions.
  The audit record reads one line per entry (who, what, how it ended) with
  the recorded fields folded under it.
- **Item form** — the fields sit in one Surface card with rules between
  them; inputs keep their field hairline, and the field's type
  is caption text beside its name, changed from the field's more menu.
- **Login** — one dialog wherever it starts. The default Passkey entry first
  distinguishes an existing credential from creating a new login identity,
  with Internet Identity as an alternate. Opening the choices does not start
  registration. Authentication then shows three numbered steps (open
  the page, log in in the browser, finish on this device) with the current
  one shimmering, the page's expiry, Open the page again and Copy link; a
  failure names its cause in a Danger notice with the daemon's message in
  mono and Retry. An unconfirmed Passkey creation instead offers login with
  the saved credential, preserving account binding when applicable. The
  account-security binding entry also starts with this choice, so a saved credential
  can be linked without creating another identity. Session-capacity recovery names
  the selected Passkey, confirms sign-out of its devices, and resumes the same
  credential's login or binding while preserving the current workspace. It is
  separate from signing out the current login. Automatic
  local unlock waits while this dialog is open. The gate rail's next step is a Primary button while
  logged out.

## Interaction Integrity

- Only the approval window decides; the main window can only open a request.
- A secret reaches the screen only on the second click. It reaches the
  clipboard on one click, only through the main process, marked to stay out
  of clipboard histories and cleared after its time.
- Files enter through the main process's dialogs, a drop the preload
  resolves to a path, or an image the main process reads from the clipboard;
  a file a page made has no path and is refused. Nothing
  of the library leaves the device unless the person backs it up or shares
  it, and deleting on one side never deletes on the other. A payer's PEM
  key enters only through the main process's dialog; a window never names
  its path.
- The idle lock follows a person's input, which the main process reports;
  what windows read on events never keeps the device unlocked.
- Never present a pending or unknown result as success.
- A failed sensitive confirmation keeps its target, reason and selected permissions in the dialog.
  An explicit refusal shows its cause and offers Retry. An unconfirmed write offers Check status.
  This opens the relevant record or reads the current state. A new write requires a fresh confirmation.
- A preview belongs to the exact input that produced it. Editing an input
  invalidates that preview, including responses still in flight. A response
  from a closed view must not update the next view.
- Refresh and retry belong to their section; one failed read does not hide
  independent results. Keep retryable drafts on failure and give errors a
  cause and next action in the interface language.

## Selection

The window is an application, not a page: `html` is not selectable, so
titles, labels, buttons and navigation do not highlight under a drag.
Content is: inputs, `pre`, `code`, `dd` values, monospace values, alerts,
and every multi-line body (`select-text` beside `whitespace-pre-wrap`:
messages, notes, letters, statements to sign). A new content block that a
person may quote takes `select-text`.

## Accessibility & Languages

- Twenty-three catalogs (`i18n/messages`), checked against English, which is
  the only one in the first load: the chosen language loads before the first
  paint, and the others only when picked. Values avoid the ASCII apostrophe
  (French uses ’).
- Arabic lays the windows out right to left with logical properties
  (`ms-`/`me-`/`ps-`/`pe-`/`start-`/`end-`); IDs, code and numbers stay in
  `<bdi dir="ltr">` or the `font-mono` isolation in `app.css`.
- Focus is always visible (`focus-visible` rings in the focus color); the
  vault list moves with the arrow keys; dialogs and menus trap and return
  focus.
- Keep body text at 4.5:1 and control boundaries and large text at 3:1 in
  both themes when adding a token or a tint.

## Checking a Change

`pnpm check`, `pnpm test` (pure rules: approval, vault, channels, agents,
plan, policy, languages) and `pnpm test:e2e`, which runs the built app against a
mock daemon and saves screenshots in `test-results/` (light, dark, French
and Arabic). Look at the screenshots of the views a change touches.

`pnpm audit:controls` inventories native markup and direct browser-dialog
calls across the renderer; `pnpm audit:controls --json` includes ordinary
theme-styled text inputs too. `pnpm test` includes `ui-controls.test.ts`,
which rejects disallowed occurrences and direct settings inputs. The
scanner uses the Svelte/TypeScript AST, so comments and documentation
examples do not count. It cannot prove visual quality, accessible names,
runtime-generated controls or the behavior of third-party internals.

For changed forms, check keyboard-only entry, menu selection, Escape and
focus return; opening/closing while reads are pending; invalid inputs and
retry; empty and long lists; Chinese, long translated labels and Arabic
RTL; light/dark themes and the affected window's minimum supported size
(main 760×540, approval 400×560). Build before running the appropriate
Electron smoke script; credential workflows also have
`node scripts/secrets-smoke.mjs`. Use isolated fixtures for UI checks, and
report real-device, OS-dialog or accessibility checks separately if they
were not run. Documentation-only changes do not require a new visual run.

Visual changes compare `DMSG_DESKTOP_SMOKE=gallery node scripts/smoke.mjs`
before and after: the main views in English light and dark, Chinese,
Arabic dark (1180 wide) and the 760px window, in `test-results/gallery/`.
`tests/ui-typography.test.ts` holds the type scale. Page screenshots cannot
show the macOS sidebar material, the traffic lights or full screen; check
those on a Mac, and the window lifecycle step of the smoke needs dMsg in
front and the screen unlocked.


## 2026-10-24 UI simplification

Page sections use headings, aligned content and 32px spacing, without a
background card, enclosing border or static shadow. Since 2026-11-24 the
rows of settings pages (Settings' parts, security, recovery, membership)
sit in a `Group` card; reading content keeps no card. File and vault detail
fields are continuous groups. Lists keep useful row separators; panes keep
one boundary between independent scrolling areas. Inputs, choices, focus
rings, risk notices and floating layers retain their visible boundaries.
Decorative icon frames and empty-state dashed boxes are removed; the
type tiles of vault and file rows (2026-11-24) carry the object's kind. The gate
rail remains fixed, with sync, connection and lock state always visible.

Icon-only tools use 32px square targets with 18px glyphs. Dialog, drawer and
history closes use 36px targets with 20px glyphs; the close path uses a tighter
18-unit viewBox. Hover and keyboard focus remain visible. A dialog doing a
wallet estimate/submission cannot be dismissed until that call settles;
locking or changing accounts still closes it and clears the sensitive view.

The wallet overview shows compact metrics, current proposals and an asset /
address summary. Transfer opens a separate dialog; closing it keeps the draft
for that wallet while the view remains mounted, and reopening requires a new
estimate. Memo is in Advanced; fees and the committed preview stay visible.
Agent ID rows keep pause, profile, delegation and credential withdrawal
available; maintenance and removal live in More actions. Membership combines
a compact term summary with usage instead of repeating a tall limits table.

Vault list summaries use the item type for notes and sensitive item kinds.
Login-like items may show a visible username or a web host, never arbitrary
field content, notes, URL passwords, query strings or fragments. Full notes
remain available in the selected item's detail.

`DMSG_DESKTOP_VISUAL_MATRIX=1 node scripts/smoke.mjs` additionally captures the
wallet and transfer dialog at 760, 1180 and 1600px, across six representative
languages and both themes. It checks horizontal fit;
visual inspection is still needed for typography, focus and grouping.

## 2026-11-06 Interaction review

**Loading.** The two windows share one build and load different parts of it.
`App.svelte` holds only what both need; the main window's shell and each view
load on their own, then the rest when the window is idle. The approval window
loads one view and one catalog.

**Coming back.** A view opens where it was left. IDs and tabs last until the
account changes, plaintext and drafts until it locks (`view-memory.ts`). Tabs
live in the route (`/approvals/<tab>`, `/agents/<tab>`, `/vault/<workflow>`,
`/wallet/<id>?tab=`), so back, the palette and the sidebar all return to them.

**First run.** A device with no account opens on `shell/Welcome.svelte`:
language, login, then fast unlock and alerts. Settings keeps its account and
pairing sections for later, and no other page tells the person to go to setup.

**Selecting.** Lists select the way a file manager does, and show it the
same way (Lists, above): a click opens, ⌘ or
Shift adds, Shift with the arrows extends, ⌘A takes all, Enter opens, Delete
asks and Esc clears. A batch bar appears only for a selection. The menu on a
row and its right-click are one `TargetMenu`. There is no selection mode and no
checkbox column.

**Reading.** Long lists render a page at a time and read the next near the end.
A channel rereads its latest bounded page so edits and withdrawals update the
original messages. Reads from a keystroke
or an event coalesce; the palette never scans every list on each character.

**Text and links.** Messages and plain-text letters show links through
`LinkedText`. HTML mail keeps links in place inside a scriptless sandbox.
The reader shows the host beside standalone actions. All external links
require confirmation in `LinkConfirm`, which shows the real address.
The app never fetches link previews.

**HTML mail.** Layout tables flow as borderless rows at the body type size.
Data tables retain their grid. Short letters scroll with their attachments.
Large documents and mail with images have a bounded reading area because
the sandbox cannot report loaded image dimensions.

**Reminders.** The title bar's bell and its count belong to the active account,
as does the full reminder page. Switching sessions closes the popover and drops
its old responses. The account menu shows each workspace’s actionable plus unread
count beside a bell (hidden at zero, capped visually at 99+), independent of the
system badge preference. The Dock and tray keep the installation-wide totals. Each
row opens what it is about; the whole list is one step further. Rows share an
unread dot, a concise event title, an explanation and a separate pending-action
label. Row housekeeping lives in its More menu; installation-wide acknowledgement
lives in the full page's More menu, where its cross-account scope is explicit.

Opening a reminder acknowledges its displayed version only after its original
content is visibly loaded in the focused window. A failed acknowledgement cannot
block reading. A locked destination offers unlock and continues the same item;
another-account destination opens the existing sidebar account menu on request.
It never chooses an account itself. Expired, inaccessible and unavailable results
are scoped to that destination and have a return action, not a persistent banner
above unrelated reminders.

**Locking.** Security holds what closes the account: the idle time, which the
daemon applies from `preferences.json`, and the screen lock or sleep, on by
default, which only the main process can hear. The approval window closes by
itself two seconds after its last request is decided.

**Global shortcuts.** Settings → Keyboard shortcuts records the keys that open
or lock dMsg while it is running, including from another app. Defaults are
Command/Ctrl + Shift + Space to open and Command/Ctrl + Shift + L to lock.
Opening restores the current view; locking uses the daemon without opening a
hidden window. `ShortcutInput` uses `TextField` with a persistent label and
instructions: Escape cancels, Tab leaves the field, Backspace disables the
binding. Recording suspends this app’s global shortcuts; losing focus, leaving
the page or closing the window resumes them. Conflicts and failed local saves
retain the working bindings and the editable draft. Settings and the shortcut
help display the actual saved bindings; app-local Command/Ctrl + L still locks.

**Secrets.** Credential use, sharing and maintenance are workflows of the vault
(`/vault/<workflow>`), and Approvals decides requests only. The vault's
filters hold one Credential use entry, which returns to the part opened
last; the parts are tabs on its page (a Select below 860px).
