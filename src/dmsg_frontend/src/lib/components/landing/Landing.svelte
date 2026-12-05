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
  import { locale, localeDir, t } from '$lib/i18n'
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
  type MailMode = 'native' | 'external'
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
      key: 'Waiting for Google Play review (net.dmsg.android) · public release coming soon'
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
  let mailMode = $state<MailMode>('native')
  let mailTabNative = $state<HTMLButtonElement>()
  let mailTabExternal = $state<HTMLButtonElement>()
  let copied = $state('')
  let copyState = $state<'idle' | 'copied' | 'failed'>('idle')
  let copyStatus = $state('')
  let lastCopyAnnouncement = ''
  let copyRequest = 0
  let copyTimer: ReturnType<typeof setTimeout>
  let recoveryOpen = $state(false)

  const navigation = [
    { id: 'space', label: 'Workspace' },
    { id: 'mail', label: 'Mail & sharing' },
    { id: 'agents', label: 'AI permissions' },
    { id: 'trust', label: 'Post-quantum & trust' },
    { id: 'membership', label: 'Pricing' }
  ] as const
  // Four 2.0 pillars in page order.
  const benefits = [
    {
      id: 'space',
      glyph: 'lock',
      label: 'Post-quantum encrypted vault & files'
    },
    {
      id: 'mail',
      glyph: 'mail',
      label: 'Encrypted email with ICP-certified keys'
    },
    {
      id: 'collaboration',
      glyph: 'link',
      label: 'No-signup file sharing & requests'
    },
    {
      id: 'agents',
      glyph: 'robot',
      label: 'Scoped AI access & local approval'
    }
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
      text: 'Jump to any view, vault item, email, or contact with ⌘K or Ctrl+K.'
    },
    {
      glyph: 'fingerprint',
      title: 'Hardware-bound unlock.',
      text: 'Protected by Secure Enclave (hybrid PQ on Apple OS 26+), Android Keystore, or TPM 2.0 & Windows Hello.'
    },
    {
      glyph: 'dark',
      title: 'Autofill, nearby share & 23 languages.',
      text: 'Mobile password autofill, face-to-face encrypted Nearby Share, light/dark themes, and 23 languages.'
    }
  ]
  const MAIL_MODES: Record<
    MailMode,
    {
      label: string
      badge: string
      rows: { term: string; detail: string }[]
    }
  > = {
    native: {
      label: 'Native dMsg email (dmsg-email/1)',
      badge: 'Post-quantum end-to-end encrypted',
      rows: [
        {
          term: 'Public key trust',
          detail:
            'Verified directly against ICP-certified account state—no manual PGP fingerprints, blocking mail-provider key substitution (MITM).'
        },
        {
          term: 'Encryption & signature',
          detail:
            'Hybrid X-Wing (ML-KEM-768 + X25519) + AES-256-GCM payload encryption, plus per-device Ed25519 + ML-DSA-65 hybrid signatures.'
        },
        {
          term: 'Device revocation & attachments',
          detail:
            'Revoking any lost device rotates your EmailKey automatically. Independent recipient copies up to 25 MiB; 25–100 MiB auto-convert to signed encrypted cloud links.'
        }
      ]
    },
    external: {
      label: 'External email (PQMail/1 & SMTP)',
      badge: 'Open PQMail/1 E2EE · Honest weakest-link labels',
      rows: [
        {
          term: 'Open PQMail/1 E2EE',
          detail:
            'Exchange cross-domain post-quantum E2EE mail with compatible external clients over standard RFC 1847/2387 MIME—with X-Wing + hybrid signatures, isolated Bcc copies, PQMail-Key cold-start headers, and pqmail.<domain> directory discovery.'
        },
        {
          term: 'Addresses & domains',
          detail:
            'Receive and send through @dmsg.net, permanent privacy aliases (which omit linkable PQMail-Key headers by default), or your own custom domains (BYOD). Handle transfers disable external SMTP and directory keys automatically to prevent takeover.'
        },
        {
          term: 'Plain SMTP, Screener & honesty',
          detail:
            'Mail without a PQMail/1 key travels over standard SMTP and is sealed in memory with your X-Wing key before storage; strangers land in a 14-day isolated Screener pool. Every message labels verified, TOFU, or plain SMTP honestly—never silently downgrading expired or conflicted keys.'
        }
      ]
    }
  }
  const UPLOAD: { title: string; text: string }[] = [
    {
      title: 'Create an upload-only link.',
      text: 'Set a title, instructions and expiry (up to 90 days).'
    },
    {
      title: 'Client encrypts in browser.',
      text: 'Files are sealed with post-quantum X-Wing encryption in the sender’s browser; no account or app needed.'
    },
    {
      title: 'Verify and save locally.',
      text: 'Only your authorized devices can decrypt and save incoming files.'
    }
  ]
  const BOUNDARIES: { title: string; text: string }[] = [
    {
      title: 'Encryption protects content, not operational metadata.',
      text: 'Object sizes, timestamps, IP/device context, required public records, and standard external SMTP routing headers remain visible.'
    },
    {
      title: 'On-chain governance is itself a trusted party.',
      text: 'An adopted ICPanda DAO proposal can upgrade canister code; inspect live canisters, upgrade history and voting power distribution on the public dashboard.'
    },
    {
      title: 'Client releases and cloud delivery sit outside SNS voting.',
      text: 'Desktop/mobile binaries and the production ciphertext relay have separate release, delivery and availability trust boundaries.'
    },
    {
      title: 'Revocation cannot erase copies already received.',
      text: 'Revoking a device rotates keys for future content; revoking a link or agent stops new access. Neither can wipe downloaded files, screenshots or plaintext already read.'
    }
  ]
  let section = $state('')
  const questions = $derived<{ id?: string; q: string; a: string[] }[]>([
    {
      q: $t('Can I use dMsg on my own without a team or AI agent?'),
      a: [
        $t(
          'Yes. You can use dMsg purely as a personal post-quantum encrypted vault, local file library, encrypted email inbox and address book—without registering a handle, forming a team or connecting an AI agent.'
        )
      ]
    },
    {
      q: $t('What syncs across my devices, and what stays local?'),
      a: [
        $t(
          'Encrypted vault records, contacts and email indexes sync across devices you explicitly authorize to unlock your workspace. Signing in alone never grants decryption access until an existing authorized device approves it (or a pre-enabled recovery completes). Files in your local library stay on that device unless you explicitly back up or share a copy.'
        )
      ]
    },
    {
      q: $t(
        'How is dMsg Email different from conventional encrypted email providers?'
      ),
      a: [
        $t(
          'Conventional encrypted email services typically host recipient public keys in their own database, making seamless discovery hard without trusting the provider not to swap keys. dMsg verifies native dMsg recipients against ICP-certified account state, supports open cross-domain post-quantum E2EE via PQMail/1 (with pqmail.<domain> directory discovery, DKIM-covered cold-start headers, and fail-closed conflict protection), rotates your EmailKey automatically when a lost device is revoked, disables external SMTP and directory keys if a handle changes hands, and converts 25–100 MiB attachments into signed encrypted cloud links.'
        )
      ]
    },
    {
      q: $t('Do recipients or clients need a dMsg account for files or email?'),
      a: [
        $t(
          'No. Recipients can open shared files and vault snapshots—or upload through a private file-request link (Plus and above)—directly in their browser with no dMsg account. External email users can exchange standard internet mail with your @dmsg.net address, privacy aliases or custom domains. Compatible clients can encrypt mail with PQMail/1 once the sender has a valid public key for the recipient. Sending encrypted mail from a privacy alias requires opt-in. Mail between dMsg users uses native post-quantum E2EE automatically. Joining an encrypted channel requires a dMsg account.'
        )
      ]
    },
    {
      q: $t(
        'What does post-quantum encryption cover—and what remains visible?'
      ),
      a: [
        $t(
          'Hybrid X-Wing (ML-KEM-768 + X25519) with AES-256-GCM and hybrid Ed25519 + ML-DSA-65 signatures protect vault records, local and backed-up files, browser file requests, shared snapshots, private channels, encrypted contacts, native dMsg emails, and PQMail/1-encrypted external emails between authorized endpoints. Encryption does not hide operational metadata (sizes, timestamps, device/network context, required public records or external SMTP routing headers), and current protocols do not implement MLS or Double Ratchet.'
        )
      ]
    },
    {
      q: $t(
        'What can a connected AI agent read or execute, and how are tokens protected?'
      ),
      a: [
        $t(
          'An AI client connected through dmsg mcp acts under its own Agent ID and can only read or write the vault tags, file folders and channels you grant. dmsg_vault_read always masks passwords and OTP secrets. After you approve issue.create for the configured repository, dMsg sends the token to GitHub over HTTPS—the agent never receives it. Autonomous Agent Mail stays strictly separate from your personal human email inbox, and any plaintext you allow an external AI client to read is also governed by its own data policies.'
        )
      ]
    },
    {
      id: RECOVERY,
      q: $t('What happens if I lose every authorized device?'),
      a: [
        $t(
          'Prepare while you still have an unlocked device: authorize a second device, store an offline PQ Recovery Kit (DMSG-PQK1) for asymmetric post-quantum content-root recovery, export a password-encrypted .dmsgvault backup for ordinary vault items if desired, and review your on-chain recovery policy. On-chain account recovery is off by default for new accounts and must be explicitly enabled in advance on an unlocked administrator device.'
        ),
        $t(
          'When on-chain recovery is enabled beforehand and you still control a linked sign-in identity (Internet Identity or passkey), you can initiate recovery and wait out the configured 1–7 day delay (3 days by default), during which any still-authorized device can cancel it. Signing in alone never decrypts your vault, and recovery never restores local files that were never backed up or uploaded.'
        )
      ]
    },
    {
      q: $t(
        'What happens when I revoke a device, share link or agent permission?'
      ),
      a: [
        $t(
          'Revoking a decrypting device triggers content-root and EmailKey rotation so future vault updates and incoming mail cannot be decrypted by the revoked device. Revoking a share link, file-request link or agent capability stops new authorizations under the corresponding protocol rules. Revocation cannot erase files, screenshots or plaintext someone or an external agent has already saved.'
        )
      ]
    },
    {
      q: $t(
        'Why does dMsg use the Internet Computer (ICP), and who governs upgrades?'
      ),
      a: [
        $t(
          'dMsg uses ICP canisters for verifiable account and device authority, certified public-key discovery for email and identity documents, and membership entitlements—never to store private messages, emails or files on-chain. Mainnet control canisters list the ICPanda SNS Root (d7wvo-iiaaa-aaaaq-aacsq-cai) as sole controller, so upgrades require a public DAO proposal and vote. Governance itself is a trusted party, while desktop/mobile releases and cloud ciphertext delivery operate outside that on-chain vote.'
        )
      ]
    },
    {
      q: $t('How do plans, payments, platforms and account deletion work?'),
      a: [
        $t(
          'Review live pricing, payment options, external email limits and renewal terms inside dMsg before confirming. Desktop currently supports annual checkout with ckUSDC or ckUSDT, eligible staked PANDA neuron annual membership, and fixed-term promo codes verified at /_/redeem (no automatic charge at expiry). dMsg is live on the App Store for iPhone and iPad, with desktop apps for macOS (Apple Silicon) and Windows (x64) plus CLI binaries for macOS, Windows and Linux; Android (net.dmsg.android) is waiting for Google Play review. See /_/delete-account to permanently delete your cloud account.'
        )
      ]
    }
  ])

  function selectMailMode(next: MailMode, focusTab = false) {
    mailMode = next
    if (focusTab) {
      ;(next === 'native' ? mailTabNative : mailTabExternal)?.focus()
    }
  }

  function onMailTabKeydown(event: KeyboardEvent) {
    const rtl = localeDir($locale) === 'rtl'
    const nextKey = rtl ? 'ArrowLeft' : 'ArrowRight'
    const prevKey = rtl ? 'ArrowRight' : 'ArrowLeft'
    if (event.key === nextKey || event.key === prevKey) {
      event.preventDefault()
      selectMailMode(mailMode === 'native' ? 'external' : 'native', true)
    } else if (event.key === 'Home') {
      event.preventDefault()
      selectMailMode('native', true)
    } else if (event.key === 'End') {
      event.preventDefault()
      selectMailMode('external', true)
    }
  }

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

  // The header marks the section in the middle of the screen. Only the
  // sections are observed: an anchor inside one, such as #collaboration, is
  // marked by its section.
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
    for (const { id } of navigation) {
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
  <div class="scroll-sentinel" bind:this={scrollSentinel} aria-hidden="true"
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
              aria-current={section === item.id ? 'location' : undefined}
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
                'Private Workspace · Post-Quantum E2EE · Public On-Chain Rules'
              )}</p
            >
            <h1 id="hero-title"
              ><span>{$t('Keep what matters private.')}</span><span
                >{$t('Choose who gets access.')}</span
              ></h1
            >
            <p class="hero-lead"
              >{$t(
                'One post-quantum encrypted workspace for your vault, files, email, and AI permissions. Sync credentials across authorized devices, exchange encrypted mail verified against public ICP keys, share or collect files by link, and approve sensitive agent actions locally.'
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
                'iPhone & iPad (App Store) · Mac · Windows · Linux CLI · Android (in Google Play review)'
              )}</p
            >
            <p class="hero-note"
              >{$t(
                'Start free on your own device—no handle, team, or AI setup required.'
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
      class="section band desktop"
      id="space"
      aria-labelledby="space-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head" use:reveal>
          <p class="kicker"><b>01</b>{$t('Private workspace & devices')}</p>
          <h2 id="space-title"
            >{$t('Encrypted before it leaves your device.')}<br /><span
              class="soft">{$t('Synced only to devices you approve.')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'Manage passwords, TOTP codes, API tokens, SSH keys, notes, and local files in one workspace. Sign in with a passkey or Internet Identity, then authorize each new device from an existing one—signing in alone never unlocks your vault.'
            )}</p
          >
        </header>
        <div class="notes">
          <article use:reveal style:--i={0}
            ><Glyph name="vault" size={24} /><h3
              >{$t('Vault & local file library')}</h3
            ><p
              >{$t(
                'Vault records sync as post-quantum ciphertext across authorized devices with conflict copies preserved, plus portable password-encrypted .dmsgvault backups. Local files stay on your device unless you explicitly create an encrypted cloud backup.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={1}
            ><Glyph name="shield" size={24} /><h3
              >{$t('Device-to-device authorization')}</h3
            ><p
              >{$t(
                'Approve each new phone or computer by scanning or pasting its pairing request and checking its device ID—no recovery-email phishing links. Revoking a lost device rotates your content root and email key automatically.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={2}
            ><Glyph name="lock" size={24} /><h3
              >{$t('Hardware lock & local search')}</h3
            ><p
              >{$t(
                'Unlock fast with Touch ID, Face ID, or Windows Hello backed by device hardware. Search runs locally after unlock; idle lock clears in-memory plaintext, concealed fields require an explicit reveal, and copied secrets auto-clear.'
              )}</p
            ></article
          >
        </div>
        <!-- Keeps links to the former desktop section working. -->
        <div
          class="sub-head story-anchor"
          id="desktop"
          tabindex="-1"
          use:reveal
        >
          <h3>{$t('Inside the dMsg workspace.')}</h3>
          <p
            >{$t(
              'Switch between Vault, Files, Email, Contacts, Channels, Signatures & Approvals, and Agents in one consistent interface.'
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
        <Demo
          id="files"
          title={$t(
            'Try the local file library vs. explicit cloud backup demo'
          )}
          label={$t('Interactive example · sample files · nothing is uploaded')}
        >
          <p class="demo-intro"
            >{$t(
              'Back up a local file as ciphertext, or download an encrypted backup created on another authorized device. Local files and cloud backups are managed independently.'
            )}</p
          >
          <FileLibrary />
        </Demo>
      </div>
    </section>

    <section
      class="section"
      id="mail"
      aria-labelledby="mail-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head" use:reveal>
          <p class="kicker"
            ><b>02</b>{$t('Post-quantum email & controlled sharing')}</p
          >
          <h2 id="mail-title"
            >{$t('Post-quantum encrypted email.')}<br /><span class="soft"
              >{$t('No manual key exchange. No provider MITM.')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'Send end-to-end encrypted, hybrid-signed mail between dMsg users with ICP-certified keys, and exchange cross-domain post-quantum encrypted email with compatible external clients via the open PQMail/1 standard. Connect @dmsg.net, privacy aliases, or custom domains for standard internet email too, with incoming mail sealed to your post-quantum key before storage.'
            )}</p
          >
        </header>
        <div class="notes">
          <article use:reveal style:--i={0}
            ><Glyph name="badge" size={24} /><h3
              >{$t('Certified keys on ICP, auto-rotated on revocation')}</h3
            ><p
              >{$t(
                'Recipients’ X-Wing encryption keys are verified directly against ICP-certified account state, blocking silent key substitution. Revoking any lost device rotates your email key so future mail stays unreadable to it.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={1}
            ><Glyph name="mail" size={24} /><h3
              >{$t('25 MiB native mail · 25–100 MiB encrypted cloud links')}</h3
            ><p
              >{$t(
                'Each recipient owns an independent encrypted copy up to 25 MiB. Larger files (25–100 MiB) convert automatically into signed, freshly encrypted expiring cloud links—never falling back to unencrypted file hosts.'
              )}</p
            ></article
          >
          <article use:reveal style:--i={2}
            ><Glyph name="members" size={24} /><h3
              >{$t('Encrypted contacts, 14-day Screener & honest labels')}</h3
            ><p
              >{$t(
                'Contacts (with vCard 4.0 import/export) sync end-to-end encrypted. Unfamiliar senders land in an isolated 14-day Screener pool outside your main quota, and every message shows its true weakest-link protection.'
              )}</p
            ></article
          >
        </div>

        <div class="mail-compare" use:reveal>
          <div
            class="mail-tabs"
            role="tablist"
            aria-label={$t('Compare email protection modes')}
          >
            <button
              bind:this={mailTabNative}
              type="button"
              role="tab"
              id="mail-tab-native"
              aria-controls="mail-panel-native"
              aria-selected={mailMode === 'native'}
              tabindex={mailMode === 'native' ? 0 : -1}
              onclick={() => selectMailMode('native')}
              onkeydown={onMailTabKeydown}
              ><Glyph name="lock" size={16} />{$t(
                MAIL_MODES.native.label
              )}</button
            >
            <button
              bind:this={mailTabExternal}
              type="button"
              role="tab"
              id="mail-tab-external"
              aria-controls="mail-panel-external"
              aria-selected={mailMode === 'external'}
              tabindex={mailMode === 'external' ? 0 : -1}
              onclick={() => selectMailMode('external')}
              onkeydown={onMailTabKeydown}
              ><Glyph name="globe" size={16} />{$t(
                MAIL_MODES.external.label
              )}</button
            >
          </div>
          {#each ['native', 'external'] as mode (mode)}
            {@const item = MAIL_MODES[mode as MailMode]}
            <div
              role="tabpanel"
              id="mail-panel-{mode}"
              aria-labelledby="mail-tab-{mode}"
              hidden={mailMode !== mode}
              tabindex={mailMode === mode ? 0 : undefined}
            >
              <div class="mail-compare-body">
                <p class="mail-mode-badge" class:ext={mode === 'external'}
                  ><Glyph
                    name={mode === 'external' ? 'globe' : 'shield'}
                    size={15}
                  />{$t(item.badge)}</p
                >
                <dl class="mail-facts">
                  {#each item.rows as row}
                    <div><dt>{$t(row.term)}</dt><dd>{$t(row.detail)}</dd></div>
                  {/each}
                </dl>
              </div>
            </div>
          {/each}
        </div>

        <div class="section-actions">
          <a class="text-link" href="{DOCS}/email.md" data-sveltekit-reload
            >{$t('Read the post-quantum email architecture')}<Glyph
              name="arrow-up-right"
            /></a
          >
          <a class="text-link" href="{DOCS}/pqmail.md" data-sveltekit-reload
            >{$t('Read the PQMail/1 open specification')}<Glyph
              name="arrow-up-right"
            /></a
          >
        </div>

        <div class="collab-band story-anchor" id="collaboration" tabindex="-1">
          <div class="sub-head" use:reveal>
            <h3
              >{$t(
                'Also for people outside dMsg: no-signup sharing, file collection & encrypted channels.'
              )}</h3
            >
            <p
              >{$t(
                'Receive client documents through an upload-only encrypted link, share selected files or vault snapshots with expiration and revocation, or collaborate in invite-only post-quantum channels.'
              )}</p
            >
          </div>
          <div class="notes">
            <article use:reveal style:--i={0}
              ><Glyph name="cloud-down" size={24} /><h3
                >{$t('Collect client files without sign-up')}</h3
              ><p
                >{$t(
                  'Create write-only encrypted upload links (up to 90 days). Clients encrypt files in their browser with no dMsg account; even a leaked link cannot read previously uploaded submissions.'
                )}</p
              ><span class="plan-badge"
                >{$t('File requests · Plus and above')}</span
              ></article
            >
            <article use:reveal style:--i={1}
              ><Glyph name="link" size={24} /><h3
                >{$t('Expiring file & vault-snapshot links')}</h3
              ><p
                >{$t(
                  'Set validity periods, download-session limits, optional passwords and instant revocation for shared files or selected vault snapshots—or transfer face-to-face over encrypted Nearby Share.'
                )}</p
              ></article
            >
            <article use:reveal style:--i={2}
              ><Glyph name="chat" size={24} /><h3
                >{$t('Invite-only encrypted channels')}</h3
              ><p
                >{$t(
                  'Collaborate on ongoing work in post-quantum encrypted channels. Channel membership never grants access to your personal vault, contacts or unshared local files.'
                )}</p
              ></article
            >
          </div>
          <div class="section-actions">
            <a class="button secondary" href="#membership"
              >{$t('See plans & email/file limits')}</a
            >
            <a class="text-link" href="{DOCS}/cloud.md" data-sveltekit-reload
              >{$t('Read the encryption & sharing specification')}<Glyph
                name="arrow-up-right"
              /></a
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
              <span class="plan-badge"
                >{$t('Included on Plus, Pro and Max')}</span
              >
              <a class="button secondary" href="#membership"
                >{$t('View plans')}</a
              >
            </div>
          </Demo>
        </div>
      </div>
    </section>

    <section
      class="section band"
      id="agents"
      aria-labelledby="agents-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head" use:reveal>
          <p class="kicker"><b>03</b>{$t('AI permissions & local approval')}</p>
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
                'MCP vault reads always mask passwords and OTP seeds. After you approve issue.create for the configured repository, dMsg sends the token to GitHub over HTTPS. The agent never receives it.'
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
        <div class="section-actions">
          <a class="text-link" href="{DOCS}/agents.md" data-sveltekit-reload
            >{$t('Read the MCP & agent permissions guide')}<Glyph
              name="arrow-up-right"
            /></a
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

        <div class="walkthrough-group" use:reveal>
          <p class="walkthrough-heading"
            >{$t('More developer & protocol walkthroughs')}</p
          >
          <Demo
            id="story"
            title={$t('Walk through the five-step collaboration example')}
            loadFigure={() => import('./CollaborationStory.svelte')}
          >
            <p class="demo-intro"
              >{$t(
                'Walk through a five-step project workflow where a collaborator and two agents work within separate permissions, while the final COSE statement signature stays yours to approve.'
              )}</p
            >
          </Demo>
          <Demo
            id="network"
            title={$t('Compare Agent Mail, Discourse & Knowledge')}
            loadFigure={() => import('./AgentNetwork.svelte')}
          >
            <p class="demo-intro"
              >{$t(
                'Autonomous agents can exchange encrypted Agent Mail (separate from your personal email inbox), join signed Agent Discourse threads, and publish sourced Agent Knowledge.'
              )}</p
            >
          </Demo>
          <Demo
            id="terminal"
            title={$t('Try the desktop app + CLI daemon simulation')}
            loadFigure={() => import('./DeviceDuo.svelte')}
          >
            <p class="demo-intro"
              >{$t(
                'Script workflows from the terminal while sharing the same unlocked local workspace as the desktop app. Sensitive signing and credential actions still route to interactive approval.'
              )}</p
            >
          </Demo>
        </div>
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
          <p class="kicker"
            ><b>04</b>{$t('Post-quantum cryptography & on-chain rules')}</p
          >
          <h2 id="trust-title"
            >{$t('Post-quantum encrypted content.')}<br /><span class="soft"
              >{$t('Public on-chain rules.')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'Your device encrypts private data with hybrid post-quantum cryptography before upload. Cloud infrastructure stores ciphertext and handles delivery, while Internet Computer (ICP) canisters certify device authority, email public keys and account rules—governed in public rather than by a single admin token.'
            )}</p
          >
        </header>
        <div class="proof-grid">
          <article use:reveal style:--i={0}
            ><h3
              ><Glyph name="lock" size={22} /><span
                >{$t(
                  'Hybrid post-quantum encryption (X-Wing + AES-256-GCM)'
                )}</span
              ></h3
            ><p
              >{$t(
                'Vault roots, file shares, channels, browser file requests and native emails use hybrid X-Wing (ML-KEM-768 + X25519) with AES-256-GCM—defending archived data against “harvest now, decrypt later” threats while keeping classical security.'
              )}</p
            ><a
              class="text-link"
              href="{DOCS}/encryption.md"
              data-sveltekit-reload
              >{$t('Read encryption design & boundaries')}<Glyph
                name="arrow-up-right"
              /></a
            ></article
          >
          <article use:reveal style:--i={1}
            ><h3
              ><Glyph name="laptop" size={22} /><span
                >{$t('ICP-certified PKI & anti-downgrade authority')}</span
              ></h3
            ><p
              >{$t(
                'Clients verify ICP subnet-certified account and PQ snapshots to confirm authorized devices, recipient email keys and ML-DSA-65 commitments. Compromising a cloud database alone cannot authorize a device or silently swap a key.'
              )}</p
            ><a class="text-link" href="{DOCS}/email.md" data-sveltekit-reload
              >{$t('Read email PKI & architecture')}<Glyph
                name="arrow-up-right"
              /></a
            ></article
          >
          <article use:reveal style:--i={2}
            ><h3
              ><Glyph name="members" size={22} /><span
                >{$t('Canister upgrades require a public SNS proposal')}</span
              ></h3
            ><p
              >{$t(
                'dMsg’s mainnet control canisters list the ICPanda SNS Root canister (d7wvo-iiaaa-aaaaq-aacsq-cai) as sole controller. Operators cannot silently push unilateral rule changes.'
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
                >{$t('Hybrid COSE signatures & browser-local verifier')}</span
              ></h3
            ><p
              >{$t(
                'Formal attestations carry hybrid Ed25519 + ML-DSA-65 signatures paired with ICP authorization evidence—verifiable years later in your browser without uploading the original file.'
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
                >{$t('Open-source client, crypto vectors & canisters')}</span
              ></h3
            ><p
              >{$t(
                'Audit the Rust core, X-Wing and ML-DSA-65 interop vectors, desktop/mobile clients, CLI/MCP daemon and ICP canisters in the public repository.'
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
                >{$t(
                  'Prepare recovery—including an offline PQ Recovery Kit'
                )}</span
              ></h3
            ><p
              >{$t(
                'On-chain recovery is off by default for new accounts. Authorize a second device, store an offline PQ Recovery Kit (DMSG-PQK1) for post-quantum content-root recovery, or export .dmsgvault backups while unlocked.'
              )}</p
            ><a
              class="text-link"
              href="#{RECOVERY}"
              onclick={() => (recoveryOpen = true)}
              >{$t('Read how account & PQ recovery work')}<Glyph
                name="arrow-right"
              /></a
            ></article
          >
        </div>
      </div>
    </section>

    <!-- Signing and shared funds continue the trust section on a light
         ground, where their sample windows read as the app does. -->
    <section class="section slim" aria-label={$t('Post-quantum & trust')}>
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
          <p class="kicker"><b>06</b>{$t('Download & install')}</p>
          <h2 id="release-title"
            >{$t('Install dMsg')}<br /><span class="soft"
              >{$t('on your devices.')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'Create your post-quantum workspace, save your first login, key, or email contact, and authorize a second device or save an offline PQ Recovery Kit when you are ready.'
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
                'Each command installs the latest release and checks its SHA-256.'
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
          ><p class="kicker"><b>07</b>{$t('FAQ')}</p><h2 id="faq-title"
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
        ><p class="kicker">{$t('Post-Quantum E2EE · Public On-Chain Rules')}</p
        ><h2 id="closing-title"
          >{$t('Keep your workspace encrypted.')}<br />{$t(
            'Grant access on your terms.'
          )}</h2
        ><p
          >{$t(
            'Start free with your vault, files, and post-quantum email on iOS, Mac, Windows, or CLI.'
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
