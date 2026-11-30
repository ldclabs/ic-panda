<script lang="ts">
  import { onMount } from 'svelte'
  import {
    APP_STORE,
    MAC_APP,
    RELEASE,
    REPO,
    WINDOWS_APP
  } from '$lib/downloads'
  import LocaleSwitcher from '$lib/i18n/LocaleSwitcher.svelte'
  import { locale, t } from '$lib/i18n'
  import AgentPlayground from './AgentPlayground.svelte'
  import Brand from './Brand.svelte'
  import Demo from './Demo.svelte'
  import DesktopTour from './DesktopTour.svelte'
  import FileLibrary from './FileLibrary.svelte'
  import Glyph from './Glyph.svelte'
  import HeroArt from './HeroArt.svelte'
  import Membership from './Membership.svelte'
  import type { GlyphName } from './glyphs'
  import { MARK } from './hero-art.js'
  import { reveal } from './motion'
  import './site.css'
  import './home.css'
  import './collaboration.css'
  import './hero.css'
  import './tour.css'

  type Method = 'brew' | 'sh' | 'ps'
  const METHODS: Method[] = ['brew', 'sh', 'ps']
  const INSTALL: Record<Method, { label: string; lines: string[] }> = {
    brew: {
      label: 'Homebrew',
      lines: [
        'brew install --cask ldclabs/tap/dmsg-desktop',
        'brew install ldclabs/tap/dmsg'
      ]
    },
    sh: {
      label: 'macOS · Linux',
      lines: [
        'curl -fsSL https://raw.githubusercontent.com/ldclabs/ic-panda/main/scripts/dmsg/install.sh | sh'
      ]
    },
    ps: {
      label: 'Windows',
      lines: [
        'irm https://raw.githubusercontent.com/ldclabs/ic-panda/main/scripts/dmsg/install.ps1 | iex'
      ]
    }
  }
  const PLATFORMS: { glyph: GlyphName; name: string; key: string }[] = [
    {
      glyph: 'apple',
      name: 'iOS · iPadOS',
      key: 'Available on the App Store (iOS 18 / iPadOS 18 or later)'
    },
    {
      glyph: 'apple',
      name: 'macOS',
      key: 'Apple Silicon · desktop app and command line'
    },
    {
      glyph: 'windows',
      name: 'Windows',
      key: 'x64 · desktop app and command line (less validation coverage than macOS)'
    },
    {
      glyph: 'terminal',
      name: 'Linux',
      key: 'Command line · x86_64 and arm64'
    },
    {
      glyph: 'time',
      name: 'Android',
      key: 'In internal testing · public release in progress'
    }
  ]
  const DOCS = '/_/docs'
  // The public record of ICPanda DAO's SNS: proposals, votes and the
  // canisters it controls.
  const GOVERNANCE =
    'https://dashboard.internetcomputer.org/sns/d7wvo-iiaaa-aaaaq-aacsq-cai'
  const RECOVERY = 'faq-recovery'

  let menuOpen = $state(false)
  let compactNav = $state(false)
  const nativePopover =
    typeof HTMLElement !== 'undefined' && 'popover' in HTMLElement.prototype
  let menuButton = $state<HTMLButtonElement>()
  let menu: HTMLElement
  let scrollSentinel = $state<HTMLDivElement>()
  let scrolled = $state(false)
  let install = $state<Method>('brew')
  let copied = $state('')
  let copyState = $state<'idle' | 'copied' | 'failed'>('idle')
  let copyStatus = $state('')
  let lastCopyAnnouncement = ''
  let copyRequest = 0
  let copyTimer: ReturnType<typeof setTimeout>
  let recoveryOpen = $state(false)

  const navigation = [
    { id: 'space', label: 'Private space' },
    { id: 'collaboration', label: 'Collect & share' },
    { id: 'agents', label: 'AI permissions' },
    { id: 'trust', label: 'Privacy & trust' },
    { id: 'membership', label: 'Pricing' }
  ] as const
  // The desktop section belongs to the private space in the header.
  const SECTIONS = [...navigation.map((item) => item.id), 'desktop']
  // In page order, so each item leads to the next section down.
  const benefits = [
    { id: 'space', glyph: 'lock', label: 'End-to-end encrypted vault' },
    { id: 'desktop', glyph: 'laptop', label: 'Device-verified sync' },
    {
      id: 'collaboration',
      glyph: 'link',
      label: 'Controlled file sharing & collection'
    },
    { id: 'agents', glyph: 'robot', label: 'Scoped AI access & local approval' }
  ] as const
  const EVERYDAY: {
    glyph?: GlyphName
    keys?: string[]
    title: string
    text: string
  }[] = [
    {
      keys: ['⌘', 'K'],
      title: 'Command palette.',
      text: 'Jump to any view or vault item by title with ⌘K or Ctrl+K.'
    },
    {
      glyph: 'fingerprint',
      title: 'Hardware fast unlock.',
      text: 'Unlock with Touch ID on Mac or Face ID / Touch ID on iPhone and iPad.'
    },
    {
      glyph: 'dark',
      title: 'System autofill & 23 languages.',
      text: 'Use credential autofill and Files integration on mobile, with light/dark themes and 23 interface languages.'
    }
  ]
  const STEPS: { glyph: GlyphName; title: string; text: string }[] = [
    {
      glyph: 'cloud-down',
      title: 'Collect',
      text: 'Create an encrypted file-request link for a client or partner. They upload directly in their browser with no dMsg account or app install.'
    },
    {
      glyph: 'folder',
      title: 'Keep',
      text: 'Inspect incoming submissions on your device and explicitly save chosen files into your encrypted local library.'
    },
    {
      glyph: 'link',
      title: 'Deliver',
      text: 'Send a separately encrypted file copy or selected vault-item snapshot by link or in an encrypted channel. The rest of your vault and files stay untouched.'
    }
  ]
  const UPLOAD: { title: string; text: string }[] = [
    {
      title: 'Create an upload-only link.',
      text: 'Set a title, instructions and expiry (up to 90 days).'
    },
    {
      title: 'Client encrypts in browser.',
      text: 'Files are sealed in the sender’s browser; no account or app needed.'
    },
    {
      title: 'Verify and save locally.',
      text: 'Only your authorized devices can decrypt and save incoming files.'
    }
  ]
  const BOUNDARIES: { title: string; text: string }[] = [
    {
      title: 'Encryption protects content, not operational metadata.',
      text: 'Object sizes, timestamps, IP/device context, and public identity or delegation records required by protocol remain visible.'
    },
    {
      title: 'On-chain governance is itself a trusted party.',
      text: 'An adopted ICPanda DAO proposal can upgrade canister code; inspect live canisters, upgrade history and voting power distribution on the public dashboard.'
    },
    {
      title: 'Client releases and cloud delivery sit outside SNS voting.',
      text: 'Desktop/mobile binaries and the production Cloudflare ciphertext relay have separate release and availability trust boundaries.'
    },
    {
      title: 'Revocation cannot erase copies already received.',
      text: 'Revoking a link, device or agent stops new authorizations, but cannot wipe downloaded files, screenshots or plaintext already read by an external AI client.'
    }
  ]
  let section = $state('')
  const current = $derived(section === 'desktop' ? 'space' : section)
  const questions = $derived<{ id?: string; q: string; a: string[] }[]>([
    {
      q: $t('Can I use dMsg on my own without a team or AI agent?'),
      a: [
        $t(
          'Yes. You can use dMsg purely as a personal end-to-end encrypted vault and local file library for passwords, TOTP codes, keys, notes and documents. Inviting collaborators or connecting an AI agent via MCP is optional.'
        )
      ]
    },
    {
      q: $t('What syncs automatically across my devices, and what stays local?'),
      a: [
        $t(
          'Encrypted vault entries sync across devices you explicitly authorize to unlock your vault. Signing in on a new device does not decrypt anything until an existing authorized device approves it (or a pre-enabled recovery completes). Files in your local file library stay on that device unless you explicitly create an encrypted cloud backup or share a copy; backed-up files can then be downloaded on your other authorized devices.'
        )
      ]
    },
    {
      q: $t('Do recipients or clients need a dMsg account to receive or send files?'),
      a: [
        $t(
          'No. Recipients can preview or download shared files—and view or copy shared vault-item snapshots—directly in their browser without registering or installing dMsg. Clients can also upload files in their browser via a private file-request link (creating file-request links requires Plus or above). Joining an ongoing encrypted channel requires a dMsg account.'
        )
      ]
    },
    {
      q: $t('What can a connected AI agent read or execute, and how are tokens protected?'),
      a: [
        $t(
          'An AI client connected through dmsg mcp acts under its own Agent ID and can only read or write the vault tags, file folders and channels you grant. dmsg_vault_read always masks passwords and OTP secrets. For supported local credential policies (currently GitHub issue.create on a specified repository via secret.use), the token never leaves your device in plaintext and runs only after you approve the exact request in dMsg. Any plaintext you allow an external AI client to read is also subject to that client’s data policies.'
        )
      ]
    },
    {
      q: $t('What does end-to-end encryption cover—and what remains visible?'),
      a: [
        $t(
          'End-to-end encryption protects vault entries, local and backed-up file contents, filenames in manifests, shared snapshots and private channel messages between authorized endpoints. It does not hide operational metadata such as ciphertext sizes, timestamps, connection metadata, or public identity, handle and delegation records required by protocol.'
        )
      ]
    },
    {
      id: RECOVERY,
      q: $t('What happens if I lose every authorized device?'),
      a: [
        $t(
          'Prepare while you still have an unlocked device: authorize a second device, export an independent password-encrypted .dmsgvault backup for ordinary vault items if desired, and review your on-chain recovery policy. On-chain account recovery is off by default for new accounts and must be explicitly enabled in advance on an unlocked administrator device.'
        ),
        $t(
          'If on-chain recovery was enabled beforehand and you still control a linked sign-in identity (Internet Identity or passkey), you can initiate recovery and wait out the configured 1–7 day delay (3 days by default), during which any still-authorized device can cancel the request. If all authorized devices are lost while on-chain recovery is off, sign-in credentials alone cannot decrypt your vault, and recovery never restores local files that were never backed up or uploaded.'
        )
      ]
    },
    {
      q: $t('What happens when I revoke a share link, device or agent permission?'),
      a: [
        $t(
          'Revoking a share link, file-request link, device or agent capability stops new authorizations under the corresponding protocol rules (with short bounded cache windows on cloud safety snapshots). Downloads or actions already authorized may finish, and revocation cannot delete files, screenshots or plaintext someone or an external agent has already saved.'
        )
      ]
    },
    {
      q: $t('Why does dMsg use the Internet Computer (ICP) blockchain?'),
      a: [
        $t(
          'dMsg uses ICP canisters for verifiable account and device authority, public identity directory certificates, payment escrow and membership entitlements—not to store private messages or files on-chain. Mainnet control canisters are governed through ICPanda SNS proposals (d7wvo-iiaaa-aaaaq-aacsq-cai), preventing cloud operators from unilaterally rewriting on-chain account rules.'
        )
      ]
    },
    {
      q: $t('How do I subscribe, pay for a plan, or redeem a code?'),
      a: [
        $t(
          'Review live pricing, payment options and renewal terms inside dMsg before confirming. Desktop currently supports annual checkout with ckUSDC or ckUSDT, as well as annual membership backed by an eligible staked PANDA neuron; fixed-term promo codes can be verified at /_/redeem and confirmed in the app with no automatic charge at expiry. Available purchase paths vary by platform and release.'
        )
      ]
    },
    {
      q: $t('Who builds dMsg, and what are the governance boundaries?'),
      a: [
        $t(
          'dMsg is built by ICPanda DAO. Upgrades to dMsg’s on-chain canisters require a public proposal and vote on the ICPanda SNS dashboard. Governance itself is a trusted party, while desktop/mobile client releases and production cloud delivery infrastructure are operated and released outside that on-chain vote.'
        )
      ]
    },
    {
      q: $t('Which platforms are supported today, and how can I delete my account?'),
      a: [
        $t(
          'dMsg is live on the App Store for iPhone and iPad, with desktop apps for macOS (Apple Silicon) and Windows (x64), plus CLI binaries for macOS, Windows and Linux (x86_64 / arm64). Android is in internal testing. You can delete local workspace data or permanently delete your dMsg cloud service account at any time—see /_/delete-account for step-by-step instructions.'
        )
      ]
    }
  ])

  function closeMenu() {
    if (
      menu?.getAttribute('popover') === 'auto' &&
      menu.matches(':popover-open')
    )
      menu.hidePopover()
    menuOpen = false
  }

  $effect(() => {
    if (!menuOpen) return
    function dismissOutside(event: Event) {
      const target = event.target
      if (
        target instanceof Node &&
        !menu.contains(target) &&
        !menuButton?.contains(target)
      )
        closeMenu()
    }
    function escape(event: KeyboardEvent) {
      if (event.key === 'Escape') {
        closeMenu()
        menuButton?.focus()
      }
    }
    document.addEventListener('focusin', dismissOutside)
    if (!nativePopover) {
      document.addEventListener('pointerdown', dismissOutside)
      document.addEventListener('keydown', escape)
    }
    return () => {
      document.removeEventListener('focusin', dismissOutside)
      document.removeEventListener('pointerdown', dismissOutside)
      document.removeEventListener('keydown', escape)
    }
  })

  async function copy(line: string) {
    const req = ++copyRequest
    clearTimeout(copyTimer)
    let ok = false
    try {
      await navigator.clipboard.writeText(line)
      ok = true
    } catch {
      ok = false
    }
    if (req !== copyRequest) return
    copied = ok ? line : ''
    copyState = ok ? 'copied' : 'failed'
    let message = ok ? $t('Copied') : $t('Copy failed')
    if (message === lastCopyAnnouncement) message += '\u00A0'
    lastCopyAnnouncement = message
    copyStatus = ''
    requestAnimationFrame(() => {
      if (req === copyRequest) copyStatus = message
    })
    copyTimer = setTimeout(() => {
      copied = ''
      copyState = 'idle'
      copyStatus = ''
    }, 2000)
  }

  $effect(() => () => {
    ++copyRequest
    clearTimeout(copyTimer)
  })

  // The header marks the section in the middle of the screen.
  onMount(() => {
    const compact = matchMedia('(max-width: 1280px)')
    const updateNav = () => {
      closeMenu()
      compactNav = compact.matches
    }
    updateNav()
    compact.addEventListener('change', updateNav)
    const headerObserver = scrollSentinel
      ? new IntersectionObserver(([entry]) => {
          scrolled = !entry?.isIntersecting
        })
      : null
    if (scrollSentinel && headerObserver) headerObserver.observe(scrollSentinel)
    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries)
          if (entry.isIntersecting) section = entry.target.id
          else if (section === entry.target.id) section = ''
      },
      { rootMargin: '-45% 0px -50% 0px' }
    )
    for (const id of SECTIONS) {
      const target = document.getElementById(id)
      if (target) observer.observe(target)
    }
    // A link to the recovery answer opens it.
    const showRecovery = () => {
      if (location.hash === `#${RECOVERY}`) recoveryOpen = true
    }
    showRecovery()
    addEventListener('hashchange', showRecovery)
    return () => {
      compact.removeEventListener('change', updateNav)
      headerObserver?.disconnect()
      observer.disconnect()
      removeEventListener('hashchange', showRecovery)
    }
  })
</script>

<svelte:head><meta name="color-scheme" content="light" /></svelte:head>

{#snippet headerDownload()}
  <a class="button primary header-action" href="#release">{$t('Download')}</a>
{/snippet}

<div class="dmsg-site home">
  <div
    class="scroll-sentinel"
    bind:this={scrollSentinel}
    aria-hidden="true"
  ></div>
  <a class="skip" href="#main">{$t('Skip to content')}</a>
  <header class="site-header" class:scrolled>
    <div class="wrap nav-wrap">
      <Brand />
      <LocaleSwitcher />
      {#if compactNav}{@render headerDownload()}{/if}
      <nav aria-label={$t('Main navigation')}>
        {#if compactNav}
          <button
            bind:this={menuButton}
            type="button"
            class="icon-button menu-toggle"
            aria-label={$t('Main navigation')}
            aria-expanded={menuOpen}
            aria-controls="main-navigation"
            popovertarget={nativePopover ? 'main-navigation' : undefined}
            popovertargetaction={nativePopover ? 'toggle' : undefined}
            onclick={nativePopover ? undefined : () => (menuOpen = !menuOpen)}
          >
            <Glyph name={menuOpen ? 'close' : 'menu'} />
          </button>
        {/if}
        <div
          bind:this={menu}
          id="main-navigation"
          class="nav-links"
          popover={compactNav && nativePopover ? 'auto' : undefined}
          ontoggle={(event) =>
            (menuOpen = compactNav && event.newState === 'open')}
          class:open={!nativePopover && menuOpen}
        >
          {#each navigation as item}
            <a
              href="#{item.id}"
              aria-current={current === item.id ? 'location' : undefined}
              onclick={closeMenu}>{$t(item.label)}</a
            >
          {/each}
          <a class="mobile-download" href="#release" onclick={closeMenu}
            >{$t('Download dMsg')}</a
          >
        </div>
      </nav>
      {#if !compactNav}{@render headerDownload()}{/if}
    </div>
  </header>

  <main id="main" tabindex="-1">
    <section class="hero" id="top" aria-labelledby="hero-title">
      <div class="wrap">
        <div class="hero-grid">
          <div class="hero-copy">
            <p class="kicker hero-kicker"
              >{$t(
                'Private Workspace · End-to-End Encrypted · Public On-Chain Rules'
              )}</p
            >
            <h1 id="hero-title"
              ><span>{$t('Keep what matters private.')}</span><span
                >{$t('Choose who gets access.')}</span
              ></h1
            >
            <p class="hero-lead"
              >{$t(
                'Store passwords, keys, notes and files in an end-to-end encrypted workspace. Sync your vault across authorized devices, collect and share files by expiring link, and set explicit permissions and local approval for AI agents.'
              )}</p
            >
            <div class="hero-actions">
              <a class="button primary" href="#release"
                >{$t('Download dMsg')}<Glyph name="arrow-right" /></a
              >
              <a class="button secondary" href="#space"
                >{$t('See how it works')}</a
              >
            </div>
            <p class="hero-note"
              >{$t(
                'iPhone & iPad (App Store) · Mac · Windows · Linux CLI'
              )}</p
            >
            <p class="hero-note"
              >{$t(
                'Start free on your own device. Invite collaborators or connect an AI agent when needed.'
              )}</p
            >
          </div>
          <HeroArt />
        </div>
        <div class="value-strip">
          {#each benefits as item}
            <a href="#{item.id}"
              ><Glyph name={item.glyph} size={20} /><strong
                >{$t(item.label)}</strong
              ><Glyph name="arrow-right" size={16} /></a
            >
          {/each}
        </div>
      </div>
    </section>

    <section
      class="section band"
      id="space"
      aria-labelledby="space-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head" use:reveal>
          <p class="kicker"><b>01</b>{$t('Your private space')}</p>
          <h2 id="space-title"
            >{$t('Encrypt credentials and files')}<br /><span class="soft"
              >{$t('before anything leaves your device.')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'Manage logins, one-time codes, API tokens, SSH keys, private notes and sensitive documents in one encrypted workspace. Import from existing password managers locally, and use dMsg on your own with no team or agent setup required.'
            )}</p
          >
        </header>
        <div class="notes">
          <article use:reveal style:--i={0}
            ><Glyph name="vault" size={24} /><h3
              >{$t('Structured encrypted vault')}</h3
            ><p
              >{$t(
                'Store passwords, TOTP codes, API credentials, SSH keys and notes in an encrypted vault. Search runs locally after unlock, and portable .dmsgvault backups stay protected with an independent password.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={1}
            ><Glyph name="folder" size={24} /><h3
              >{$t('Local file library, explicit cloud backups')}</h3
            ><p
              >{$t(
                'Files stay encrypted in your local library by default. Choose which files to back up to encrypted cloud storage and which copies to share—nothing uploads automatically.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={2}
            ><Glyph name="lock" size={24} /><h3
              >{$t('Local lock and clipboard hygiene')}</h3
            ><p
              >{$t(
                'dMsg locks automatically after inactivity. Concealed fields require an explicit action to reveal, and copied secrets clear from the clipboard automatically after a short interval.'
              )}</p
            ></article
          >
        </div>
        <Demo
          id="files"
          open
          title={$t('Local encrypted files vs. explicit cloud backups.')}
          label={$t(
            'Interactive example · sample files · nothing is uploaded'
          )}
        >
          <p class="demo-intro"
            >{$t(
              'Back up a local file as ciphertext, or download an encrypted backup created on another authorized device. Local files and cloud backups are managed independently.'
            )}</p
          >
          <FileLibrary />
        </Demo>
        <a class="text-link section-link" href="#desktop"
          >{$t('See how multi-device sync works')}<Glyph
            name="arrow-right"
          /></a
        >
      </div>
    </section>

    <section
      class="section desktop"
      id="desktop"
      aria-labelledby="desktop-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head" use:reveal>
          <p class="kicker"><b>02</b>{$t('Across your devices')}</p>
          <h2 id="desktop-title"
            >{$t('Synced across devices you authorize.')}<br /><span
              class="soft">{$t('No email-link decryption.')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'Sign in with a passkey or Internet Identity, then approve each new device from an existing authorized device by QR scan and device-ID verification. Signing in alone never unlocks your encrypted vault.'
            )}</p
          >
        </header>
        <div class="notes">
          <article use:reveal style:--i={0}
            ><Glyph name="refresh" size={24} /><h3
              >{$t('Encrypted vault sync')}</h3
            ><p
              >{$t(
                'Logins, keys and notes stay synchronized as ciphertext across the devices you authorize to unlock your vault, with conflict copies preserved instead of silently overwritten.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={1}
            ><Glyph name="cloud-up" size={24} /><h3
              >{$t('On-demand encrypted file retrieval')}</h3
            ><p
              >{$t(
                'Explicitly backed-up files can be downloaded and verified on any authorized device when needed, without mirroring your entire local disk everywhere.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={2}
            ><Glyph name="shield" size={24} /><h3
              >{$t('Device-to-device authorization & revocation')}</h3
            ><p
              >{$t(
                'Approve a new phone or computer from an already authorized device after checking its identity and permissions—reducing exposure to forged recovery emails. Revoke lost or retired devices at any time.'
              )}</p
            ></article
          >
        </div>
        <div class="sub-head" use:reveal>
          <h3>{$t('Inside the dMsg workspace.')}</h3>
          <p
            >{$t(
              'Switch between Vault, Files, Channels, Inbox, Signatures & Approvals, and Agents in one consistent interface.'
            )}</p
          >
        </div>
        <div use:reveal><DesktopTour /></div>
        <ul class="everyday">
          {#each EVERYDAY as item, i}
            <li use:reveal style:--i={i}
              >{#if item.keys}<span class="keys" dir="ltr"
                  >{#each item.keys as key}<kbd>{key}</kbd>{/each}</span
                >{:else if item.glyph}<Glyph
                  name={item.glyph}
                  size={22}
                />{/if}<h3>{$t(item.title)}</h3><p>{$t(item.text)}</p></li
            >
          {/each}
        </ul>
      </div>
    </section>

    <section
      class="section band"
      id="collaboration"
      aria-labelledby="collaboration-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head" use:reveal>
          <p class="kicker"><b>03</b>{$t('Collect & share')}</p>
          <h2 id="collaboration-title"
            >{$t('Collect files without recipient sign-up.')}<br /><span
              class="soft">{$t('Share with expiry and revocation.')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'Receive client documents through an upload-only encrypted link, save what you need into your library, and deliver selected files or vault snapshots with expiration, download limits or optional passwords.'
            )}</p
          >
        </header>
        <ol class="steps">
          {#each STEPS as step, i}
            <li use:reveal style:--i={i}
              ><span class="step-mark"
                ><b>{i + 1}</b><Glyph name={step.glyph} size={22} /></span
              ><h3>{$t(step.title)}</h3><p>{$t(step.text)}</p>{#if i === 0}<span
                  class="plan-badge"
                  >{$t('File requests · Plus and above')}</span
                >{/if}</li
            >
          {/each}
        </ol>
        <div class="section-actions">
          <a class="button secondary" href="#membership"
            >{$t('See plans with file requests')}</a
          >
          <a class="text-link" href="{DOCS}/cloud.md" data-sveltekit-reload
            >{$t('Read the encryption & sharing specification')}<Glyph
              name="arrow-up-right"
            /></a
          >
        </div>
        <div class="notes">
          <article use:reveal style:--i={0}
            ><Glyph name="link" size={24} /><h3
              >{$t('Expiring, revocable share links')}</h3
            ><p
              >{$t(
                'Set validity periods, download-session limits or an optional password for shared files and selected vault snapshots. Recipients open or save in their browser without registering.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={1}
            ><Glyph name="chat" size={24} /><h3
              >{$t('End-to-end encrypted channels')}</h3
            ><p
              >{$t(
                'Collaborate on ongoing work in invite-only encrypted channels. Channel membership never grants access to your personal vault or unshared local files.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={2}
            ><Glyph name="inbox" size={24} /><h3
              >{$t('Contact rules you set')}</h3
            ><p
              >{$t(
                'Publish an optional verified profile so collaborators can verify your identity, and configure whether strangers, only contacts, or paid letters can reach your inbox.'
              )}</p
            ></article
          >
        </div>
        <Demo
          id="upload-flow"
          title={$t('Inspect how client upload links work')}
          label=""
        >
          <p class="demo-intro"
            ><strong
              >{$t(
                'Collecting client documents without shared folders or email attachments'
              )}</strong
            ></p
          >
          <ol class="upload-cards">
            {#each UPLOAD as card, i}
              <li
                ><b>{i + 1}</b><h4>{$t(card.title)}</h4><p>{$t(card.text)}</p
                ></li
              >
            {/each}
          </ol>
          <p class="demo-intro"
            >{$t(
              'Write-only capability: even if an upload link leaks, nobody can use it to read files already submitted.'
            )}</p
          >
          <div class="section-actions">
            <span class="plan-badge">{$t('Included on Plus, Pro and Max')}</span>
            <a class="button secondary" href="#membership">{$t('View plans')}</a
            >
          </div>
        </Demo>
      </div>
    </section>

    <section
      class="section"
      id="agents"
      aria-labelledby="agents-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head" use:reveal>
          <p class="kicker"><b>04</b>{$t('AI permissions & local approval')}</p>
          <h2 id="agents-title"
            >{$t('Connect AI agents via MCP.')}<br /><span class="soft"
              >{$t('Keep secrets and approvals local.')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'Give each compatible AI client its own cryptographic Agent ID and granular permissions over selected vault tags, folders and channels. Concealed credentials stay masked, and formal signatures or supported local token actions wait for your explicit approval.'
            )}</p
          >
        </header>
        <div class="notes">
          <article use:reveal style:--i={0}
            ><Glyph name="fingerprint" size={24} /><h3
              >{$t('Verifiable Agent ID & delegation')}</h3
            ><p
              >{$t(
                'Each agent acts under its own Agent ID rather than your root key. Signed Agent Delegations let services verify whom the agent represents and its exact scope.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={1}
            ><Glyph name="shield" size={24} /><h3
              >{$t('Masked secrets & local token proxy')}</h3
            ><p
              >{$t(
                'MCP vault reads always mask passwords and OTP seeds. For supported local credential policies (currently supporting GitHub issue.create on a specified repository), your token stays on your device and runs only after per-request approval.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={2}
            ><Glyph name="pen" size={24} /><h3
              >{$t('Deliberate approval UI')}</h3
            ><p
              >{$t(
                'Agents can draft content and submit signature or credential-use requests, never self-approve. On desktop, Reject holds default focus and Approve unlocks after a 1.2-second delay to prevent accidental confirmation.'
              )}</p
            ></article
          >
        </div>
        <Demo
          id="permissions"
          open
          title={$t('Toggle MCP capabilities and run the live simulation')}
        >
          <p class="demo-intro"
            >{$t(
              'Enable or revoke individual permissions, then run the agent task to see which calls succeed, which stay masked, and which pause for your approval.'
            )}</p
          >
          <AgentPlayground />
        </Demo>
        <p class="side-note"
          ><Glyph name="eye" size={18} />{$t(
            'Plaintext you authorize an external AI client to read is also governed by that client’s own data policies. Grant only the tags and folders a task requires.'
          )}</p
        >
        <a
          class="text-link section-link"
          href="{DOCS}/agents.md"
          data-sveltekit-reload
          >{$t('Read the MCP & agent permissions guide')}<Glyph
            name="arrow-up-right"
          /></a
        >

        <div class="sub-head" use:reveal>
          <h3
            >{$t('From private draft to signed review.')}<br /><span
              class="soft">{$t('Every participant within role.')}</span
            ></h3
          >
          <p
            >{$t(
              'Walk through a five-step project workflow where a collaborator and two agents work within separate permissions, while the final COSE statement signature stays yours to approve.'
            )}</p
          >
        </div>
        <Demo
          id="story"
          title={$t('Walk through the five-step collaboration example')}
          loadFigure={() => import('./CollaborationStory.svelte')}
        />

        <div class="sub-head" use:reveal>
          <h3>{$t('Interoperate across open Agent Protocols.')}</h3>
          <p
            >{$t(
              'Agents can exchange end-to-end encrypted Agent Mail, participate in signed Agent Discourse threads, and publish sourced Agent Knowledge. Each protocol defines its own visibility—public discourse and knowledge are distinct from private encrypted channels.'
            )}</p
          >
          <a
            class="text-link"
            href="https://github.com/ldclabs/agent-protocols"
            target="_blank"
            rel="noopener noreferrer"
            >{$t('Explore Agent Protocols on GitHub')}<Glyph
              name="arrow-up-right"
            /></a
          >
        </div>
        <Demo
          id="network"
          title={$t('Compare Agent Mail, Discourse & Knowledge')}
          loadFigure={() => import('./AgentNetwork.svelte')}
        />

        <div class="sub-head" use:reveal>
          <h3>{$t('Desktop app and CLI over one local daemon.')}</h3>
          <p
            >{$t(
              'Script workflows from the terminal while sharing the same unlocked local workspace as the desktop app. Sensitive signing and credential actions still route to interactive approval.'
            )}</p
          >
        </div>
        <Demo
          id="terminal"
          title={$t('Try the desktop app + CLI daemon simulation')}
          loadFigure={() => import('./DeviceDuo.svelte')}
        />
      </div>
    </section>

    <section
      class="section dark"
      id="trust"
      aria-labelledby="trust-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head" use:reveal>
          <p class="kicker"><b>05</b>{$t('Privacy & on-chain governance')}</p>
          <h2 id="trust-title"
            >{$t('End-to-end encrypted content.')}<br /><span class="soft"
              >{$t('Public on-chain rules.')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'Your device encrypts and decrypts private content. Cloud storage holds ciphertext and handles delivery, while Internet Computer (ICP) canisters enforce account authority, device permissions and settlement—governed in public rather than by a single admin token.'
            )}</p
          >
        </header>
        <div class="proof-grid">
          <article use:reveal style:--i={0}
            ><h3
              ><Glyph name="lock" size={22} /><span
                >{$t('Encrypted on your device first')}</span
              ></h3
            ><p
              >{$t(
                'Vault items, file versions, share packages and private channel messages are encrypted on authorized devices before upload. Cloud infrastructure never holds your vault root key or file keys.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={1}
            ><h3
              ><Glyph name="laptop" size={22} /><span
                >{$t('Certified account & device authority on ICP')}</span
              ></h3
            ><p
              >{$t(
                'Clients verify authenticated ICP state to confirm which devices hold unlock or approval rights. Modifying a cloud database alone cannot authorize a new device.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={2}
            ><h3
              ><Glyph name="members" size={22} /><span
                >{$t('Canister upgrades require a public SNS proposal')}</span
              ></h3
            ><p
              >{$t(
                'dMsg’s mainnet control canisters list the ICPanda SNS Root canister (d7wvo-iiaaa-aaaaq-aacsq-cai) as sole controller. Backend operators cannot silently push unilateral rule changes.'
              )}</p
            ><a
              class="text-link"
              href={GOVERNANCE}
              target="_blank"
              rel="noopener noreferrer"
              >{$t('Verify controllers & proposals on ICP Dashboard')}<Glyph
                name="arrow-up-right"
              /></a
            ></article
          >
          <article use:reveal style:--i={3}
            ><h3
              ><Glyph name="badge" size={22} /><span
                >{$t('Browser-local COSE signature verification')}</span
              ></h3
            ><p
              >{$t(
                'Export a signed statement or file attestation bundle and verify mathematical integrity, signer binding and authorization evidence locally in your browser without uploading the original file.'
              )}</p
            ><a class="text-link" href="/_/verify"
              >{$t('Open the local signature verifier')}<Glyph
                name="arrow-right"
              /></a
            ></article
          >
        </div>
        <div class="boundary-grid four" use:reveal>
          {#each BOUNDARIES as item}
            <div><h3>{$t(item.title)}</h3><p>{$t(item.text)}</p></div>
          {/each}
        </div>
        <Demo
          id="privacy"
          title={$t(
            'Inspect what your device, the cloud relay and ICP each see'
          )}
          loadFigure={() => import('./CipherLanes.svelte')}
        />
        <div class="trust-grid">
          <article use:reveal style:--i={0}
            ><h3
              ><Glyph name="github" size={22} /><span
                >{$t('Open-source client, protocols & canisters')}</span
              ></h3
            ><p
              >{$t(
                'Audit the Rust core, desktop/mobile clients, CLI/MCP daemon, cryptographic vectors and ICP canisters in the public repository.'
              )}</p
            ><a
              class="text-link"
              href={REPO}
              target="_blank"
              rel="noopener noreferrer"
              >{$t('Inspect the repository on GitHub')}<Glyph
                name="arrow-up-right"
              /></a
            ></article
          >
          <article use:reveal style:--i={1}
            ><h3
              ><Glyph name="refresh" size={22} /><span
                >{$t('Prepare recovery before you lose a device')}</span
              ></h3
            ><p
              >{$t(
                'On-chain recovery is off by default for new accounts. Authorize a second device or review recovery settings while unlocked—sign-in credentials alone cannot decrypt your vault.'
              )}</p
            ><a
              class="text-link"
              href="#{RECOVERY}"
              onclick={() => (recoveryOpen = true)}
              >{$t('Read how account & vault recovery works')}<Glyph
                name="arrow-right"
              /></a
            ></article
          >
        </div>
      </div>
    </section>

    <!-- Signing and shared funds continue the trust section on a light
         ground, where their sample windows read as the app does. -->
    <section class="section slim" aria-label={$t('Privacy & trust')}>
      <div class="wrap">
        <Demo
          id="connect"
          title={$t(
            'Approve website sign-in and document signatures without browser extensions'
          )}
          label={$t('Interactive example · no real file is signed')}
          loadFigure={() => import('./ConnectFlow.svelte')}
        >
          <p class="demo-intro"
            >{$t(
              'Web applications connect via connect.dmsg.net and route encrypted requests to your authorized device. Inspect the exact file digest, statement or bounded action in dMsg before approving or rejecting.'
            )}</p
          >
          {#snippet afterFigure()}<p class="small"
              >{$t(
                'The bridge page relays the browser-reported origin (MessageEvent.origin) signed by your pairing key; the approval window labels this clearly, as it is not an independent cryptographic proof of domain identity.'
              )}</p
            >{/snippet}
        </Demo>
        <Demo
          id="wallets"
          title={$t(
            'Coordinate shared treasury assets under explicit approval policies'
          )}
          loadFigure={() => import('./TeamWallet.svelte')}
          label={$t(
            'Wallet simulation · no funds move · no blockchain transaction is broadcast'
          )}
        >
          <p class="demo-intro"
            >{$t(
              'Configure proposers, M-of-N approval thresholds and timelock windows in dedicated canister wallets. Agents can prepare proposals; only authorized members can approve or veto.'
            )}</p
          >
        </Demo>
      </div>
    </section>

    <Membership />

    <section
      class="section release"
      id="release"
      aria-labelledby="release-title"
      tabindex="-1"
    >
      <div class="wrap release-grid">
        <div class="sec-head" use:reveal>
          <p class="kicker"><b>07</b>{$t('Download & install')}</p>
          <h2 id="release-title"
            >{$t('Install dMsg')}<br /><span class="soft"
              >{$t('on your devices.')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'Create your encrypted workspace, store your first login, key or document, and authorize a second device by QR scan when you are ready.'
            )}</p
          >
          <ul class="platforms">
            {#each PLATFORMS as platform}<li
                ><Glyph name={platform.glyph} size={22} /><span
                  ><strong>{platform.name}</strong><small
                    >{$t(platform.key)}</small
                  ></span
                ></li
              >{/each}
          </ul>
          <div class="release-actions"
            ><a class="button primary" href={APP_STORE}
              ><Glyph name="apple" />{$t('Download on the App Store')}</a
            ><a class="button secondary" href={MAC_APP}
              ><Glyph name="download" />{$t('Download for Mac')}</a
            ><a class="button secondary" href={WINDOWS_APP}
              ><Glyph name="download" />{$t('Download for Windows')}</a
            ></div
          >
          <a
            class="text-link"
            href={RELEASE}
            target="_blank"
            rel="noopener noreferrer"
            >{$t('All releases, CLI binaries & SHA-256 checksums')}<Glyph
              name="arrow-up-right"
            /></a
          >
        </div>
        <div class="install" use:reveal>
          <p class="install-heading">{$t('Install from the command line')}</p>
          <div class="install-bar"
            ><div
              class="install-tabs"
              role="group"
              aria-label={$t('Install method')}
            >
              {#each METHODS as id}<button
                  type="button"
                  aria-pressed={install === id}
                  onclick={() => (install = id)}>{INSTALL[id].label}</button
                >{/each}
            </div></div
          >
          <div class="install-body">
            {#each INSTALL[install].lines as line}<div class="install-line"
                ><code dir="ltr"><span class="tp">$</span>{line}</code><button
                  type="button"
                  class="cc-copy"
                  onclick={() => copy(line)}
                  aria-label={$t('Copy command')}
                  ><Glyph
                    name={copied === line ? 'check' : 'copy'}
                    size={16}
                  /></button
                ></div
              >{/each}
            <p class="install-note"
              ><Glyph name="check" size={14} />{$t(
                'Each installer fetches the latest signed release and verifies its SHA-256 digest.'
              )}</p
            >
            <p
              class="install-status"
              class:visible={copyState === 'failed'}
              class:sr-only={copyState !== 'failed'}
              role="status">{copyStatus}</p
            >
          </div>
        </div>
      </div>
    </section>

    <section
      class="section band"
      id="faq"
      aria-labelledby="faq-title"
      tabindex="-1"
    >
      <div class="wrap two-col">
        <header class="sec-head" use:reveal
          ><p class="kicker"><b>08</b>{$t('FAQ')}</p><h2 id="faq-title"
            >{$t('Technical & product questions.')}</h2
          ></header
        >
        <div class="faq" use:reveal>
          {#each questions as item}<details
              id={item.id}
              open={item.id ? recoveryOpen : undefined}
              ontoggle={(event) => {
                if (item.id) recoveryOpen = event.currentTarget.open
              }}
              ><summary>{item.q}<span aria-hidden="true"></span></summary
              >{#each item.a as paragraph}<p>{paragraph}</p>{/each}</details
            >{/each}
          <div class="legacy-group"
            ><h3>{$t('Migrating from legacy dMsg?')}</h3><p
              >{$t(
                'Open Settings › Legacy in dMsg Desktop to import your archived history. Do not clear your old browser storage until migration verification is complete.'
              )}</p
            ><a class="text-link" href="/legacy" data-sveltekit-reload
              >{$t('Open the read-only legacy archive')}<Glyph
                name="arrow-up-right"
              /></a
            ></div
          >
        </div>
      </div>
    </section>

    <section class="closing" aria-labelledby="closing-title">
      <div class="wrap" use:reveal
        ><svg class="closing-mark" viewBox="0 0 42 48" aria-hidden="true"
          ><mask
            id="closing-cut"
            maskUnits="userSpaceOnUse"
            x="0"
            y="0"
            width="42"
            height="48"
            ><rect width="42" height="48" fill="#fff" /><path
              d={MARK.gem}
              stroke="#000"
              stroke-width="5"
              stroke-linejoin="round"
            /></mask
          ><g mask="url(#closing-cut)"
            ><path d={MARK.post} /><path d={MARK.dome} /></g
          ><path class="closing-gem" d={MARK.gem} /></svg
        ><p class="kicker"
          >{$t('End-to-End Encrypted · Public On-Chain Rules')}</p
        ><h2 id="closing-title"
          >{$t('Keep your workspace encrypted.')}<br />{$t(
            'Grant access on your terms.'
          )}</h2
        ><p
          >{$t(
            'Start free with one password, key or document on iOS, Mac, Windows or CLI.'
          )}</p
        ><a class="button primary" href="#release"
          >{$t('Download dMsg')}<Glyph name="arrow-right" /></a
        ></div
      >
    </section>
  </main>
  <footer class="site-footer"
    ><div class="wrap footer-row"
      ><span
        ><a href="https://panda.fans" target="_blank" rel="noopener noreferrer"
          >{$t('A product of ICPanda DAO.')}</a
        >
        {$t('On-chain rules governed in public.')}</span
      ><div class="footer-links"
        ><a
          href={$locale.startsWith('zh') ? '/_/about.zh.html' : '/_/about.html'}
          data-sveltekit-reload>{$t('Documentation')}</a
        ><a href="/_/redeem">{$t('Redeem code')}</a><a href="/_/privacy"
          >{$t('Privacy Policy')}</a
        ><a href="/_/terms">{$t('Terms of Service')}</a><a
          href="/_/delete-account">{$t('Delete account')}</a
        ><a href="/_/support">{$t('Support')}</a><a
          href={GOVERNANCE}
          target="_blank"
          rel="noopener noreferrer">{$t('Governance')}</a
        ><a href={REPO} target="_blank" rel="noopener noreferrer">GitHub</a><a
          href="#top">{$t('Back to top')}</a
        ></div
      ></div
    ></footer
  >
</div>
