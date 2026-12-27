<script lang="ts">
  import { onMount } from 'svelte'
  import {
    ANDROID_APK,
    APP_STORE,
    GOOGLE_PLAY,
    installFor,
    MAC_APP,
    RELEASE,
    REPO,
    WINDOWS_APP
  } from '$lib/downloads'
  import LocaleSwitcher from '$lib/i18n/LocaleSwitcher.svelte'
  import { locale, localeDir, t, type MessageKey } from '$lib/i18n'
  import AgentPlayground from './AgentPlayground.svelte'
  import Brand from './Brand.svelte'
  import Demo from './Demo.svelte'
  import DeveloperBand from './DeveloperBand.svelte'
  import Glyph from './Glyph.svelte'
  import HeroEveryday from './HeroEveryday.svelte'
  import Membership from './Membership.svelte'
  import QuickStartSteps from './QuickStartSteps.svelte'
  import ShareSandbox from './ShareSandbox.svelte'
  import SmartDownloadCTA from './SmartDownloadCTA.svelte'
  import type { GlyphName } from './glyphs'
  import { MARK } from './hero-art.js'
  import './site.css'
  import './home.css'
  import './collaboration.css'
  import './hero.css'
  import './tour.css'
  import './everyday.css'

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
  const APP_DOWNLOADS: {
    glyph: GlyphName
    name: string
    desc: MessageKey
    href: string
    btnGlyph: GlyphName
    cta: MessageKey
    alt?: { href: string; label: MessageKey }
  }[] = [
    {
      glyph: 'apple',
      name: 'iOS · iPadOS',
      desc: 'landingAvailableApp',
      href: APP_STORE,
      btnGlyph: 'apple',
      cta: 'downloadAppStore'
    },
    {
      glyph: 'google-play',
      name: 'Android',
      desc: 'landingAvailableGoogle',
      href: GOOGLE_PLAY,
      btnGlyph: 'google-play',
      cta: 'downloadGooglePlay',
      alt: {
        href: ANDROID_APK,
        label: 'downloadAndroidApk'
      }
    },
    {
      glyph: 'apple',
      name: 'macOS',
      desc: 'landingAppleSilicon',
      href: MAC_APP,
      btnGlyph: 'download',
      cta: 'downloadMac'
    },
    {
      glyph: 'windows',
      name: 'Windows',
      desc: 'landingX64Desktop',
      href: WINDOWS_APP,
      btnGlyph: 'download',
      cta: 'landingDownloadWindows'
    }
  ]
  const LINUX_PLATFORM = 'Linux'
  const DOCS = '/_/docs'
  const GOVERNANCE =
    'https://dashboard.internetcomputer.org/sns/d7wvo-iiaaa-aaaaq-aacsq-cai'
  const RECOVERY = 'faq-recovery'
  const SCREENER_COUNT = '2'
  const INBOX_SAMPLES: {
    from: string
    address: string
    subject: MessageKey
    badge: MessageKey
    detail: MessageKey
    external?: boolean
    attachment?: string
    time: string
    unread: boolean
  }[] = [
    {
      from: 'Ada',
      address: 'ada@dmsg.net',
      subject: 'tourAuditNotes',
      badge: 'tourPostQuantum',
      detail: 'landingVerified',
      attachment: 'release-assets.zip · 42 MB',
      time: '09:12',
      unread: true
    },
    {
      from: 'Mei',
      address: 'mei@partner.example',
      subject: 'tourDraftCommunity',
      badge: 'landingOpenPqmail1',
      detail: 'landingExchangeCross',
      time: '08:30',
      unread: false
    },
    {
      from: 'Billing',
      address: 'billing@example.com',
      subject: 'tourMonthly',
      badge: 'tourExternalTls',
      detail: 'landingMailWithout',
      external: true,
      time: '07:45',
      unread: false
    }
  ]
  let selectedMailIdx = $state(0)
  const activeMail = $derived(INBOX_SAMPLES[selectedMailIdx])

  let menuOpen = $state(false)
  let compactNav = $state(false)
  const nativePopover =
    typeof HTMLElement !== 'undefined' && 'popover' in HTMLElement.prototype
  let menuButton = $state<HTMLButtonElement>()
  let menu: HTMLElement
  let scrollSentinel = $state<HTMLDivElement>()
  let scrolled = $state(false)
  let install = $state<Method>('brew')
  let preferredDownload = $state('')
  const downloads = $derived(
    APP_DOWNLOADS.toSorted(
      (a, b) =>
        Number(b.href === preferredDownload) -
        Number(a.href === preferredDownload)
    )
  )
  let main: HTMLElement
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
    { id: 'collaboration', label: 'navShare' },
    { id: 'space', label: 'landingWorkspace' },
    { id: 'mail', label: 'commonEmail' },
    { id: 'agents', label: 'navAiGuard' },
    { id: 'trust', label: 'landingPostQuantumTrust' },
    { id: 'membership', label: 'commonPricing' }
  ] as const

  const EVERYDAY: {
    glyph?: GlyphName
    keys?: string[]
    title: MessageKey
    text: MessageKey
  }[] = [
    {
      keys: ['⌘', 'K'],
      title: 'landingCommandPalette',
      text: 'landingJumpView'
    },
    {
      glyph: 'fingerprint',
      title: 'landingHardwareBound',
      text: 'landingProtectedSecure'
    },
    {
      glyph: 'dark',
      title: 'landingAutofillNearby',
      text: 'landingMobilePassword'
    }
  ]

  const MAIL_MODES: Record<
    MailMode,
    {
      label: MessageKey
      badge: MessageKey
      rows: { term: MessageKey; detail: MessageKey }[]
    }
  > = {
    native: {
      label: 'landingNativeDmsg',
      badge: 'landingPostQuantumEnd',
      rows: [
        {
          term: 'landingPublicKey',
          detail: 'landingVerified'
        },
        {
          term: 'landingEncryptionSignature',
          detail: 'landingHybridX'
        },
        {
          term: 'landingDevice',
          detail: 'landingRevokingLost'
        }
      ]
    },
    external: {
      label: 'landingExternalEmail',
      badge: 'landingOpenPqmail',
      rows: [
        {
          term: 'landingOpenPqmail1',
          detail: 'landingExchangeCross'
        },
        {
          term: 'landingAddresses',
          detail: 'landingReceiveSend'
        },
        {
          term: 'landingPlainSmtp',
          detail: 'landingMailWithout'
        }
      ]
    }
  }

  const UPLOAD: { title: MessageKey; text: MessageKey }[] = [
    {
      title: 'landingCreateUpload',
      text: 'landingSetTitle'
    },
    {
      title: 'landingClientEncrypts',
      text: 'landingFilesSealed'
    },
    {
      title: 'landingVerifySave',
      text: 'landingAuthorized'
    }
  ]

  const BOUNDARIES: { title: MessageKey; text: MessageKey }[] = [
    {
      title: 'landingEncryption',
      text: 'landingObjectSizes'
    },
    {
      title: 'landingChainGovernance',
      text: 'landingAdoptedIcpanda'
    },
    {
      title: 'landingClientReleases',
      text: 'landingDesktopMobile'
    },
    {
      title: 'landingRevocation',
      text: 'landingRevokingDevice'
    }
  ]

  let section = $state('')
  const questions = $derived<{ id?: string; q: string; a: string[] }[]>([
    {
      q: $t('landingIUse'),
      a: [$t('landingYesUse')]
    },
    {
      q: $t('landingDoRecipients'),
      a: [$t('landingNoRecipients')]
    },
    {
      q: $t('landingSyncsAcross'),
      a: [$t('landingEncryptedVault')]
    },
    {
      q: $t('landingDmsgEmail'),
      a: [$t('landingConventional')]
    },
    {
      q: $t('landingConnectedAi'),
      a: [$t('landingAiClient')]
    },
    {
      id: RECOVERY,
      q: $t('landingHappensI'),
      a: [$t('landingPrepareWhile'), $t('landingChainRecoveryEnabled')]
    },
    {
      q: $t('landingDoesPost'),
      a: [$t('landingHybridXWing')]
    },
    {
      q: $t('landingHappensIRevoke'),
      a: [$t('landingRevoking')]
    },
    {
      q: $t('landingWhyDoes'),
      a: [$t('landingDmsgUses')]
    },
    {
      q: $t('landingDoPlans'),
      a: [$t('landingReviewLive')]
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
    let message = ok ? $t('commonCopied') : $t('commonCopyFailed')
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

  onMount(() => {
    const detected = installFor(
      navigator.userAgent,
      navigator.maxTouchPoints
    ).href
    if (APP_DOWNLOADS.some((item) => item.href === detected)) {
      preferredDownload = detected
    }
    if (detected === WINDOWS_APP) install = 'ps'
    else if (
      /Linux/.test(navigator.userAgent) &&
      !/Android/.test(navigator.userAgent)
    )
      install = 'sh'

    // Capture the actual reading position before changing text or direction.
    // A URL fragment may be stale after the visitor scrolls away.
    let scrollFrame = 0
    let initial = true
    const unsubscribe = locale.subscribe(() => {
      if (initial) {
        initial = false
        return
      }
      const target = main.querySelector(':target')
      const targetTop = target?.getBoundingClientRect().top
      const section =
        targetTop !== undefined && targetTop >= 0 && targetTop < innerHeight / 3
          ? target
          : [...main.children].find(
              (el) => el.getBoundingClientRect().bottom > 100
            )
      if (!section) return
      const offset = section.getBoundingClientRect().top
      // Let the picker close and the new language reflow before measuring.
      cancelAnimationFrame(scrollFrame)
      scrollFrame = requestAnimationFrame(() => {
        if (!section.isConnected) return
        const shift = section.getBoundingClientRect().top - offset
        if (shift) window.scrollBy({ top: shift, behavior: 'instant' })
      })
    })
    const compact = matchMedia('(max-width: 1280px)')
    const updateNav = () => {
      const next = compact.matches
      if (next !== compactNav) closeMenu()
      compactNav = next
    }
    updateNav()
    compact.addEventListener('change', updateNav)
    addEventListener('resize', updateNav)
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
    const showRecovery = () => {
      if (location.hash === `#${RECOVERY}`) recoveryOpen = true
    }
    showRecovery()
    addEventListener('hashchange', showRecovery)
    return () => {
      unsubscribe()
      cancelAnimationFrame(scrollFrame)
      compact.removeEventListener('change', updateNav)
      removeEventListener('resize', updateNav)
      headerObserver?.disconnect()
      observer.disconnect()
      removeEventListener('hashchange', showRecovery)
    }
  })
</script>

<svelte:head><meta name="color-scheme" content="light" /></svelte:head>

{#snippet headerDownload()}
  <a class="button primary header-action" href="#release"
    >{$t('commonDownload')}</a
  >
{/snippet}

<div class="dmsg-site home">
  <div class="scroll-sentinel" bind:this={scrollSentinel} aria-hidden="true"
  ></div>
  <a class="skip" href="#main">{$t('commonSkipContent')}</a>
  <header class="site-header" class:scrolled>
    <div class="wrap nav-wrap">
      <Brand />
      <LocaleSwitcher />
      {#if compactNav}{@render headerDownload()}{/if}
      <nav aria-label={$t('landingMainNavigation')}>
        {#if compactNav}
          <button
            bind:this={menuButton}
            type="button"
            class="icon-button menu-toggle"
            aria-label={$t('landingMainNavigation')}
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
            >{$t('downloadDmsg')}</a
          >
        </div>
      </nav>
      {#if !compactNav}{@render headerDownload()}{/if}
    </div>
  </header>

  <main bind:this={main} id="main" tabindex="-1">
    <section class="hero" id="top" aria-labelledby="hero-title">
      <div class="wrap">
        <div class="hero-grid">
          <div class="hero-copy">
            <p class="kicker hero-kicker">{$t('heroKickerEveryday')}</p>
            <h1 id="hero-title">
              <span>{$t('heroHeadline1')}</span><span
                >{$t('heroHeadline2')}</span
              >
            </h1>
            <p class="hero-lead">{$t('heroSubtitleEveryday')}</p>
            <div class="hero-actions">
              <SmartDownloadCTA />
              <a class="button secondary" href="#collaboration">
                <Glyph name="play" size={17} />
                <span>{$t('ctaTryBrowserShare')}</span>
              </a>
            </div>
            <p class="hero-all-platforms">
              <a class="smart-cta-all" href="#release">
                <span>{$t('ctaAllPlatforms')}</span>
                <Glyph name="arrow-right" size={15} />
              </a>
            </p>
            <p class="hero-trust"
              ><Glyph name="check" size={16} />{$t('planFreeBadge')}</p
            >
          </div>
          <HeroEveryday />
        </div>
      </div>
    </section>

    <section
      class="section band"
      id="collaboration"
      aria-labelledby="sandbox-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head">
          <p class="kicker"><b>01</b>{$t('sandboxKicker')}</p>
          <h2 id="sandbox-title">{$t('sandboxTitle')}</h2>
        </header>

        <ShareSandbox />

        <div class="notes">
          <article>
            <Glyph name="link" size={24} />
            <h3>{$t('landingExpiringFile')}</h3>
            <p>{$t('landingSetValidity')}</p>
          </article>
          <article>
            <Glyph name="cloud-down" size={24} />
            <h3>{$t('landingCollectClient')}</h3>
            <p>{$t('landingCreateWrite')}</p>
            <span class="plan-badge">{$t('landingFileRequests')}</span>
          </article>
          <article>
            <Glyph name="chat" size={24} />
            <h3>{$t('landingInviteEncrypted')}</h3>
            <p>{$t('landingCollaborate')}</p>
          </article>
        </div>

        <Demo
          id="upload-flow"
          icon="cloud-down"
          title={$t('landingInspectClient')}
          label=""
        >
          <p class="demo-intro">
            <strong>{$t('landingCollecting')}</strong>
          </p>
          <ol class="upload-cards">
            {#each UPLOAD as card, i}
              <li>
                <b>{i + 1}</b>
                <h4>{$t(card.title)}</h4>
                <p>{$t(card.text)}</p>
              </li>
            {/each}
          </ol>
          <p class="demo-intro">{$t('landingWriteCapability')}</p>
          <div class="section-actions">
            <span class="plan-badge">{$t('landingIncludedPlus')}</span>
            <a class="button secondary" href="#membership"
              >{$t('landingViewPlans')}</a
            >
            <a class="text-link" href="{DOCS}/cloud.md" data-sveltekit-reload>
              {$t('landingReadEncryption')}<Glyph name="arrow-up-right" />
            </a>
          </div>
        </Demo>
      </div>
    </section>

    <section
      class="section desktop"
      id="space"
      aria-labelledby="space-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head">
          <p class="kicker"><b>02</b>{$t('landingPrivateWorkspace')}</p>
          <h2 id="space-title">
            {$t('workspaceTitle1')}<br /><span class="soft"
              >{$t('workspaceTitle2')}</span
            >
          </h2>
          <p class="sec-lead">{$t('workspaceLeadEveryday')}</p>
        </header>

        <div class="notes">
          <article>
            <Glyph name="vault" size={24} />
            <h3>{$t('landingVaultLocal')}</h3>
            <p>{$t('landingVaultRecords')}</p>
          </article>
          <article>
            <Glyph name="shield" size={24} />
            <h3>{$t('landingDeviceDevice')}</h3>
            <p>{$t('landingApproveNew')}</p>
          </article>
          <article>
            <Glyph name="lock" size={24} />
            <h3>{$t('landingHardwareLock')}</h3>
            <p>{$t('landingUnlockFast')}</p>
          </article>
        </div>

        <Demo
          id="desktop"
          title={$t('landingInsideDmsg')}
          label=""
          loadFigure={() => import('./WorkspaceSwitcher.svelte')}
        >
          <p class="demo-intro">{$t('landingSwitchBetween')}</p>
          {#snippet afterFigure()}
            <ul class="everyday">
              {#each EVERYDAY as item}
                <li>
                  {#if item.keys}
                    <span class="keys" dir="ltr">
                      {#each item.keys as key}<kbd>{key}</kbd>{/each}
                    </span>
                  {:else if item.glyph}
                    <Glyph name={item.glyph} size={22} />
                  {/if}
                  <h3>{$t(item.title)}</h3>
                  <p>{$t(item.text)}</p>
                </li>
              {/each}
            </ul>
          {/snippet}
        </Demo>

        <Demo
          id="files"
          loadFigure={() => import('./FileLibrary.svelte')}
          title={$t('landingTryLocal')}
          label={$t('landingInteractiveExample')}
        >
          <p class="demo-intro">{$t('landingBackUp')}</p>
        </Demo>
      </div>
    </section>

    <section
      class="section band"
      id="mail"
      aria-labelledby="mail-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head">
          <p class="kicker"><b>03</b>{$t('pillarEncryptedEmail')}</p>
          <h2 id="mail-title">
            {$t('mailTitleEveryday1')}<br /><span class="soft"
              >{$t('mailTitleEveryday2')}</span
            >
          </h2>
          <p class="sec-lead">{$t('mailLeadEveryday')}</p>
        </header>

        <figure class="inbox-fig">
          <div class="inbox-honesty crop-frame">
            <header class="inbox-honesty-head">
              <div class="inbox-win-title">
                <span class="lights" aria-hidden="true"
                  ><i></i><i></i><i></i></span
                >
                <h3>{$t('mailInboxPreviewTitle')}</h3>
              </div>
              <span class="tp-chip">
                <Glyph name="shield" size={13} />
                <span>{$t('tourScreener', { count: SCREENER_COUNT })}</span>
              </span>
            </header>
            <ul class="inbox-rows">
              {#each INBOX_SAMPLES as mail, idx}
                <li class:unread={mail.unread}>
                  <button
                    type="button"
                    class="inbox-row-btn"
                    aria-pressed={selectedMailIdx === idx}
                    onclick={() => (selectedMailIdx = idx)}
                  >
                    <span class="tp-av">{mail.from[0]}</span>
                    <span class="tp-mail-body">
                      <span class="tp-mail-row">
                        <b>{mail.from}</b>
                        <code dir="ltr">{mail.address}</code>
                      </span>
                      <small>{$t(mail.subject)}</small>
                      <span class="tp-mail-badges">
                        <span class="tp-chip" class:ext={mail.external}>
                          <Glyph
                            name={mail.external ? 'globe' : 'lock'}
                            size={12}
                          />
                          <span>{$t(mail.badge)}</span>
                        </span>
                        {#if mail.attachment}
                          <span class="tp-chip ext">
                            <Glyph name="link" size={12} />
                            <bdi>{mail.attachment}</bdi>
                          </span>
                        {/if}
                      </span>
                    </span>
                    <time dir="ltr">{mail.time}</time>
                  </button>
                </li>
              {/each}
            </ul>
            {#if activeMail}
              <div
                class="inbox-inspector"
                class:ext={activeMail.external}
                aria-live="polite"
              >
                <Glyph
                  name={activeMail.external ? 'globe' : 'shield'}
                  size={18}
                />
                {#key selectedMailIdx}
                  <p class="ev-enter">{$t(activeMail.detail)}</p>
                {/key}
              </div>
            {/if}
          </div>
          <figcaption class="mt-caption">
            <small>{$t('commonInteractive')}</small>
          </figcaption>
        </figure>

        <details class="deep-dive">
          <summary>
            <Glyph name="mail" size={18} />
            <span>{$t('mailSpecSummary')}</span>
            <Glyph name="arrow-right" size={18} />
          </summary>
          <div class="deep-body">
            <div class="notes">
              <article>
                <Glyph name="badge" size={24} />
                <h3>{$t('landingCertifiedKeys')}</h3>
                <p>{$t('landingRecipientsX')}</p>
              </article>
              <article>
                <Glyph name="mail" size={24} />
                <h3>{$t('landing25Mib')}</h3>
                <p>{$t('landingRecipientOwns')}</p>
              </article>
              <article>
                <Glyph name="members" size={24} />
                <h3>{$t('landingEncrypted')}</h3>
                <p>{$t('landingContactsVcard')}</p>
              </article>
            </div>

            <div class="mail-compare">
              <div
                class="mail-tabs"
                role="tablist"
                aria-label={$t('landingCompareEmail')}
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
                >
                  <Glyph name="lock" size={16} />{$t(MAIL_MODES.native.label)}
                </button>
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
                >
                  <Glyph name="globe" size={16} />{$t(
                    MAIL_MODES.external.label
                  )}
                </button>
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
                    <p class="mail-mode-badge" class:ext={mode === 'external'}>
                      <Glyph
                        name={mode === 'external' ? 'globe' : 'shield'}
                        size={15}
                      />{$t(item.badge)}
                    </p>
                    <dl class="mail-facts">
                      {#each item.rows as row}
                        <div>
                          <dt>{$t(row.term)}</dt>
                          <dd>{$t(row.detail)}</dd>
                        </div>
                      {/each}
                    </dl>
                  </div>
                </div>
              {/each}
            </div>
            <div class="section-actions">
              <a class="text-link" href="{DOCS}/email.md" data-sveltekit-reload>
                {$t('landingReadPost')}<Glyph name="arrow-up-right" />
              </a>
              <a
                class="text-link"
                href="{DOCS}/pqmail.md"
                data-sveltekit-reload
              >
                {$t('landingReadPqmail')}<Glyph name="arrow-up-right" />
              </a>
            </div>
          </div>
        </details>
      </div>
    </section>

    <section
      class="section"
      id="agents"
      aria-labelledby="agents-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head">
          <p class="kicker"><b>04</b>{$t('landingAiPermissionsLocal')}</p>
          <h2 id="agents-title">
            {$t('aiTitleEveryday1')}<br /><span class="soft"
              >{$t('aiTitleEveryday2')}</span
            >
          </h2>
          <p class="sec-lead">{$t('landingGiveCompatible')}</p>
        </header>
        <Demo id="permissions" title={$t('landingToggleMcp')}>
          <p class="demo-intro">{$t('landingEnableRevoke')}</p>
          <div class="notes">
            <article>
              <Glyph name="shield" size={24} />
              <h3>{$t('landingMaskedSecrets')}</h3>
              <p>{$t('landingMcpVault')}</p>
            </article>
            <article>
              <Glyph name="pen" size={24} />
              <h3>{$t('landingDeliberate')}</h3>
              <p>{$t('landingAgentsDraft')}</p>
            </article>
            <article>
              <Glyph name="fingerprint" size={24} />
              <h3>{$t('landingVerifiableAgent')}</h3>
              <p>{$t('landingAgentActs')}</p>
            </article>
          </div>
          <AgentPlayground />
        </Demo>
        <p class="side-note">
          <Glyph name="eye" size={18} />{$t('landingPlaintext')}
        </p>
        <div class="section-actions">
          <a class="text-link" href="{DOCS}/agents.md" data-sveltekit-reload>
            {$t('landingReadMcp')}<Glyph name="arrow-up-right" />
          </a>
          <a
            class="text-link"
            href="https://github.com/ldclabs/agent-protocols"
            target="_blank"
            rel="noopener noreferrer"
          >
            {$t('landingExploreAgent')}<Glyph name="arrow-up-right" />
          </a>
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
        <header class="sec-head">
          <p class="kicker"><b>05</b>{$t('landingPostQuantumCryptography')}</p>
          <h2 id="trust-title">
            {$t('landingPostQuantumEncrypted')}<br /><span class="soft"
              >{$t('landingPublicChain')}</span
            >
          </h2>
          <p class="sec-lead">{$t('landingDeviceEncrypts')}</p>
        </header>

        <Demo
          id="privacy"
          title={$t('landingInspectDevice')}
          loadFigure={() => import('./CipherLanes.svelte')}
        />
        <Demo
          id="architecture"
          icon="shield"
          title={$t('landingArchitectureTitle')}
          label=""
        >
          <div class="proof-grid">
            <article>
              <h3>
                <Glyph name="lock" size={22} /><span
                  >{$t('landingHybridPost')}</span
                >
              </h3>
              <p>{$t('landingVaultRoots')}</p>
              <a
                class="text-link"
                href="{DOCS}/encryption.md"
                data-sveltekit-reload
              >
                {$t('landingReadEncryptionDesign')}<Glyph
                  name="arrow-up-right"
                />
              </a>
            </article>
            <article>
              <h3>
                <Glyph name="laptop" size={22} /><span
                  >{$t('landingIcpCertified')}</span
                >
              </h3>
              <p>{$t('landingClientsVerify')}</p>
              <a class="text-link" href="{DOCS}/email.md" data-sveltekit-reload>
                {$t('landingReadEmail')}<Glyph name="arrow-up-right" />
              </a>
            </article>
            <article>
              <h3>
                <Glyph name="members" size={22} /><span
                  >{$t('landingCanister')}</span
                >
              </h3>
              <p>{$t('landingDmsgMainnet')}</p>
              <a
                class="text-link"
                href={GOVERNANCE}
                target="_blank"
                rel="noopener noreferrer"
              >
                {$t('landingVerify')}<Glyph name="arrow-up-right" />
              </a>
            </article>
            <article>
              <h3>
                <Glyph name="badge" size={22} /><span
                  >{$t('landingHybridCose')}</span
                >
              </h3>
              <p>{$t('landingFormal')}</p>
              <a class="text-link" href="/_/verify">
                {$t('landingOpenLocal')}<Glyph name="arrow-right" />
              </a>
            </article>
          </div>
        </Demo>

        <div class="boundary-grid four">
          {#each BOUNDARIES as item}
            <div>
              <h3>{$t(item.title)}</h3>
              <p>{$t(item.text)}</p>
            </div>
          {/each}
        </div>

        <div class="trust-grid">
          <article>
            <h3>
              <Glyph name="github" size={22} /><span
                >{$t('landingOpenSource')}</span
              >
            </h3>
            <p>{$t('landingAuditRust')}</p>
            <a
              class="text-link"
              href={REPO}
              target="_blank"
              rel="noopener noreferrer"
            >
              {$t('landingInspect')}<Glyph name="arrow-up-right" />
            </a>
          </article>
          <article>
            <h3>
              <Glyph name="refresh" size={22} /><span
                >{$t('landingPrepareRecovery')}</span
              >
            </h3>
            <p>{$t('landingChainRecovery')}</p>
            <a
              class="text-link"
              href="#{RECOVERY}"
              onclick={() => (recoveryOpen = true)}
            >
              {$t('landingReadAccount')}<Glyph name="arrow-right" />
            </a>
          </article>
        </div>
      </div>
    </section>

    <Membership />

    <section
      class="section release"
      id="release"
      aria-labelledby="release-title"
      tabindex="-1"
    >
      <div class="wrap">
        <header class="sec-head">
          <p class="kicker"><b>07</b>{$t('landingDownloadInstall')}</p>
          <h2 id="release-title">
            {$t('landingInstallDmsg')}<br /><span class="soft"
              >{$t('landingOnYour')}</span
            >
          </h2>
        </header>

        <div class="release-grid">
          <ul class="release-apps" role="list">
            {#each downloads as item (item.href)}
              {@const isPreferred = item.href === preferredDownload}
              <li class:preferred={isPreferred}>
                <div class="release-app-info">
                  <span class="release-app-icon">
                    <Glyph name={item.glyph} size={20} />
                  </span>
                  <span>
                    <strong>{item.name}</strong>
                    <small>{$t(item.desc)}</small>
                  </span>
                </div>
                <div class="release-app-actions">
                  <a
                    class={isPreferred ? 'button primary' : 'button secondary'}
                    href={item.href}
                  >
                    <Glyph name={item.btnGlyph} size={18} />
                    <span>{$t(item.cta)}</span>
                  </a>
                  {#if item.alt}
                    <a
                      class="text-link release-alt-link"
                      href={item.alt.href}
                      target="_blank"
                      rel="noopener noreferrer"
                    >
                      {$t(item.alt.label)}<Glyph
                        name="arrow-up-right"
                        size={14}
                      />
                    </a>
                  {/if}
                </div>
              </li>
            {/each}
          </ul>

          <div class="release-cli">
            <div class="install">
              <p class="install-heading">{$t('landingInstallCommand')}</p>
              <div class="install-bar">
                <div
                  class="install-tabs"
                  role="group"
                  aria-label={$t('landingInstallMethod')}
                >
                  {#each METHODS as id}
                    <button
                      type="button"
                      aria-pressed={install === id}
                      onclick={() => (install = id)}>{INSTALL[id].label}</button
                    >
                  {/each}
                </div>
              </div>
              <div class="install-body">
                {#each INSTALL[install].lines as line (line)}
                  <div class="install-line">
                    <code dir="ltr"><span class="tp">$</span>{line}</code>
                    <button
                      type="button"
                      class="cc-copy"
                      onclick={() => copy(line)}
                      aria-label={$t('landingCopyCommand')}
                    >
                      <Glyph
                        name={copied === line ? 'check' : 'copy'}
                        size={16}
                      />
                    </button>
                  </div>
                {/each}
                <p class="install-note">
                  <Glyph name="check" size={14} />{$t('landingCommandInstalls')}
                </p>
                <p
                  class="install-status"
                  class:visible={copyState === 'failed'}
                  class:sr-only={copyState !== 'failed'}
                  role="status">{copyStatus}</p
                >
              </div>
            </div>

            <div class="release-cli-foot">
              <div class="release-linux">
                <Glyph name="terminal" size={18} />
                <span>
                  <strong>{LINUX_PLATFORM}</strong>
                  <small>{$t('landingCommandLine')}</small>
                </span>
              </div>
              <a
                class="text-link"
                href={RELEASE}
                target="_blank"
                rel="noopener noreferrer"
              >
                {$t('landingReleasesCli')}<Glyph name="arrow-up-right" />
              </a>
            </div>
          </div>
        </div>
        <QuickStartSteps />
      </div>
    </section>

    <DeveloperBand />

    <section
      class="section band"
      id="faq"
      aria-labelledby="faq-title"
      tabindex="-1"
    >
      <div class="wrap two-col">
        <header class="sec-head">
          <p class="kicker"><b>08</b>{$t('landingFaq')}</p>
          <h2 id="faq-title">{$t('landingTechnical')}</h2>
        </header>
        <div class="faq">
          {#each questions as item}
            <details
              id={item.id}
              open={item.id ? recoveryOpen : undefined}
              ontoggle={(event) => {
                if (item.id) recoveryOpen = event.currentTarget.open
              }}
            >
              <summary>{item.q}<span aria-hidden="true"></span></summary>
              {#each item.a as paragraph}<p>{paragraph}</p>{/each}
            </details>
          {/each}
          <div class="legacy-group">
            <h3>{$t('landingMigratingLegacy')}</h3>
            <p>{$t('landingOpenSettings')}</p>
            <a class="text-link" href="/legacy" data-sveltekit-reload>
              {$t('landingOpenRead')}<Glyph name="arrow-up-right" />
            </a>
          </div>
        </div>
      </div>
    </section>

    <section class="closing" aria-labelledby="closing-title">
      <div class="wrap">
        <svg class="closing-mark" viewBox="0 0 42 48" aria-hidden="true">
          <mask
            id="closing-cut"
            maskUnits="userSpaceOnUse"
            x="0"
            y="0"
            width="42"
            height="48"
          >
            <rect width="42" height="48" fill="#fff" />
            <path
              d={MARK.gem}
              stroke="#000"
              stroke-width="5"
              stroke-linejoin="round"
            />
          </mask>
          <g mask="url(#closing-cut)">
            <path d={MARK.post} /><path d={MARK.dome} />
          </g>
          <path class="closing-gem" d={MARK.gem} />
        </svg>
        <p class="kicker">{$t('landingPostQuantum')}</p>
        <h2 id="closing-title">
          {$t('landingKeepWorkspace')}<br />{$t('landingGrantAccess')}
        </h2>
        <p>{$t('landingStartFreeVault')}</p>
        <SmartDownloadCTA />
      </div>
    </section>
  </main>

  <footer class="site-footer">
    <div class="wrap footer-row">
      <span>
        <a href="https://pandadao.org" target="_blank" rel="noopener noreferrer"
          >{$t('landingProductIcpanda')}</a
        >
        {$t('landingChainRules')}
      </span>
      <div class="footer-links">
        <a
          href={$locale.startsWith('zh') ? '/_/about.zh.html' : '/_/about.html'}
          data-sveltekit-reload>{$t('commonDocumentation')}</a
        >
        <a href="/_/redeem">{$t('commonRedeemCode')}</a>
        <a href="/_/privacy">{$t('commonPrivacyPolicy')}</a>
        <a href="/_/terms">{$t('commonTermsService')}</a>
        <a href="/_/delete-account">{$t('commonDeleteAccount')}</a>
        <a href="/_/support">{$t('commonSupport')}</a>
        <a href={GOVERNANCE} target="_blank" rel="noopener noreferrer"
          >{$t('landingGovernance')}</a
        >
        <a href={REPO} target="_blank" rel="noopener noreferrer">GitHub</a>
        <a href="#top">{$t('landingBackTop')}</a>
      </div>
    </div>
  </footer>
</div>
