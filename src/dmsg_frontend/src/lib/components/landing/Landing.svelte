<script lang="ts">
  import { onMount } from 'svelte'
  import {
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
  const PLATFORMS: { glyph: GlyphName; name: string; key: MessageKey }[] = [
    {
      glyph: 'apple',
      name: 'iOS · iPadOS',
      key: 'landingAvailableApp'
    },
    {
      glyph: 'google-play',
      name: 'Android',
      key: 'landingAvailableGoogle'
    },
    {
      glyph: 'apple',
      name: 'macOS',
      key: 'landingAppleSilicon'
    },
    {
      glyph: 'windows',
      name: 'Windows',
      key: 'landingX64Desktop'
    },
    {
      glyph: 'terminal',
      name: 'Linux',
      key: 'landingCommandLine'
    }
  ]
  const DOWNLOADS: { href: string; glyph: GlyphName; key: MessageKey }[] = [
    { href: APP_STORE, glyph: 'apple', key: 'downloadAppStore' },
    { href: GOOGLE_PLAY, glyph: 'google-play', key: 'downloadGooglePlay' },
    { href: MAC_APP, glyph: 'download', key: 'downloadMac' },
    { href: WINDOWS_APP, glyph: 'download', key: 'landingDownloadWindows' }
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
  let preferredDownload = $state(APP_STORE)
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
    { id: 'space', label: 'landingWorkspace' },
    { id: 'mail', label: 'landingMailSharing' },
    { id: 'agents', label: 'landingAiPermissions' },
    { id: 'trust', label: 'landingPostQuantumTrust' },
    { id: 'membership', label: 'commonPricing' }
  ] as const
  // Four 2.0 pillars in page order.
  const benefits = [
    {
      id: 'space',
      glyph: 'lock',
      label: 'pillarVaultFiles'
    },
    {
      id: 'mail',
      glyph: 'mail',
      label: 'pillarEncryptedEmail'
    },
    {
      id: 'collaboration',
      glyph: 'link',
      label: 'landingNoSignup'
    },
    {
      id: 'agents',
      glyph: 'robot',
      label: 'pillarScopedAi'
    }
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
          detail:
            'landingVerified'
        },
        {
          term: 'landingEncryptionSignature',
          detail:
            'landingHybridX'
        },
        {
          term: 'landingDevice',
          detail:
            'landingRevokingLost'
        }
      ]
    },
    external: {
      label: 'landingExternalEmail',
      badge: 'landingOpenPqmail',
      rows: [
        {
          term: 'landingOpenPqmail1',
          detail:
            'landingExchangeCross'
        },
        {
          term: 'landingAddresses',
          detail:
            'landingReceiveSend'
        },
        {
          term: 'landingPlainSmtp',
          detail:
            'landingMailWithout'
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
      a: [
        $t(
          'landingYesUse'
        )
      ]
    },
    {
      q: $t('landingSyncsAcross'),
      a: [
        $t(
          'landingEncryptedVault'
        )
      ]
    },
    {
      q: $t(
        'landingDmsgEmail'
      ),
      a: [
        $t(
          'landingConventional'
        )
      ]
    },
    {
      q: $t('landingDoRecipients'),
      a: [
        $t(
          'landingNoRecipients'
        )
      ]
    },
    {
      q: $t(
        'landingDoesPost'
      ),
      a: [
        $t(
          'landingHybridXWing'
        )
      ]
    },
    {
      q: $t(
        'landingConnectedAi'
      ),
      a: [
        $t(
          'landingAiClient'
        )
      ]
    },
    {
      id: RECOVERY,
      q: $t('landingHappensI'),
      a: [
        $t(
          'landingPrepareWhile'
        ),
        $t(
          'landingChainRecoveryEnabled'
        )
      ]
    },
    {
      q: $t(
        'landingHappensIRevoke'
      ),
      a: [
        $t(
          'landingRevoking'
        )
      ]
    },
    {
      q: $t(
        'landingWhyDoes'
      ),
      a: [
        $t(
          'landingDmsgUses'
        )
      ]
    },
    {
      q: $t('landingDoPlans'),
      a: [
        $t(
          'landingReviewLive'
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

  // The header marks the section in the middle of the screen. Only the
  // sections are observed: an anchor inside one, such as #collaboration, is
  // marked by its section.
  onMount(() => {
    const detected = installFor(
      navigator.userAgent,
      navigator.maxTouchPoints
    ).href
    if (DOWNLOADS.some((item) => item.href === detected)) {
      preferredDownload = detected
    }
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
  <a class="button primary header-action" href="#release">{$t('commonDownload')}</a>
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

  <main id="main" tabindex="-1">
    <section class="hero" id="top" aria-labelledby="hero-title">
      <div class="wrap">
        <div class="hero-grid">
          <div class="hero-copy">
            <p class="kicker hero-kicker"
              >{$t(
                'landingPrivate'
              )}</p
            >
            <h1 id="hero-title"
              ><span>{$t('heroKeepPrivate')}</span><span
                >{$t('heroChooseAccess')}</span
              ></h1
            >
            <p class="hero-lead"
              >{$t(
                'landingOnePost'
              )}</p
            >
            <div class="hero-actions">
              <a class="button primary" href="#release"
                >{$t('downloadDmsg')}<Glyph name="arrow-right" /></a
              >
              <a class="button secondary" href="#space"
                >{$t('landingSeeWorks')}</a
              >
            </div>
            <p class="hero-note"
              >{$t(
                'landingIphoneIpad'
              )}</p
            >
            <p class="hero-note"
              >{$t(
                'landingStartFree'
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
          <p class="kicker"><b>01</b>{$t('landingPrivateWorkspace')}</p>
          <h2 id="space-title"
            >{$t('landingEncryptedBefore')}<br /><span
              class="soft">{$t('landingSyncedDevices')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'landingManagePasswords'
            )}</p
          >
        </header>
        <div class="notes">
          <article use:reveal style:--i={0}
            ><Glyph name="vault" size={24} /><h3
              >{$t('landingVaultLocal')}</h3
            ><p
              >{$t(
                'landingVaultRecords'
              )}</p
            ></article
          >
          <article use:reveal style:--i={1}
            ><Glyph name="shield" size={24} /><h3
              >{$t('landingDeviceDevice')}</h3
            ><p
              >{$t(
                'landingApproveNew'
              )}</p
            ></article
          >
          <article use:reveal style:--i={2}
            ><Glyph name="lock" size={24} /><h3
              >{$t('landingHardwareLock')}</h3
            ><p
              >{$t(
                'landingUnlockFast'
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
          <h3>{$t('landingInsideDmsg')}</h3>
          <p
            >{$t(
              'landingSwitchBetween'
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
            'landingTryLocal'
          )}
          label={$t('landingInteractiveExample')}
        >
          <p class="demo-intro"
            >{$t(
              'landingBackUp'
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
            ><b>02</b>{$t('landingPostQuantumEmail')}</p
          >
          <h2 id="mail-title"
            >{$t('landingPostQuantumEncryptedEmail')}<br /><span class="soft"
              >{$t('landingNoManual')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'landingSendEnd'
            )}</p
          >
        </header>
        <div class="notes">
          <article use:reveal style:--i={0}
            ><Glyph name="badge" size={24} /><h3
              >{$t('landingCertifiedKeys')}</h3
            ><p
              >{$t(
                'landingRecipientsX'
              )}</p
            ></article
          >
          <article use:reveal style:--i={1}
            ><Glyph name="mail" size={24} /><h3
              >{$t('landing25Mib')}</h3
            ><p
              >{$t(
                'landingRecipientOwns'
              )}</p
            ></article
          >
          <article use:reveal style:--i={2}
            ><Glyph name="members" size={24} /><h3
              >{$t('landingEncrypted')}</h3
            ><p
              >{$t(
                'landingContactsVcard'
              )}</p
            ></article
          >
        </div>

        <div class="mail-compare" use:reveal>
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
            >{$t('landingReadPost')}<Glyph
              name="arrow-up-right"
            /></a
          >
          <a class="text-link" href="{DOCS}/pqmail.md" data-sveltekit-reload
            >{$t('landingReadPqmail')}<Glyph
              name="arrow-up-right"
            /></a
          >
        </div>

        <div class="collab-band story-anchor" id="collaboration" tabindex="-1">
          <div class="sub-head" use:reveal>
            <h3
              >{$t(
                'landingPeopleOutside'
              )}</h3
            >
            <p
              >{$t(
                'landingReceiveClient'
              )}</p
            >
          </div>
          <div class="notes">
            <article use:reveal style:--i={0}
              ><Glyph name="cloud-down" size={24} /><h3
                >{$t('landingCollectClient')}</h3
              ><p
                >{$t(
                  'landingCreateWrite'
                )}</p
              ><span class="plan-badge"
                >{$t('landingFileRequests')}</span
              ></article
            >
            <article use:reveal style:--i={1}
              ><Glyph name="link" size={24} /><h3
                >{$t('landingExpiringFile')}</h3
              ><p
                >{$t(
                  'landingSetValidity'
                )}</p
              ></article
            >
            <article use:reveal style:--i={2}
              ><Glyph name="chat" size={24} /><h3
                >{$t('landingInviteEncrypted')}</h3
              ><p
                >{$t(
                  'landingCollaborate'
                )}</p
              ></article
            >
          </div>
          <div class="section-actions">
            <a class="button secondary" href="#membership"
              >{$t('landingSeePlans')}</a
            >
            <a class="text-link" href="{DOCS}/cloud.md" data-sveltekit-reload
              >{$t('landingReadEncryption')}<Glyph
                name="arrow-up-right"
              /></a
            >
          </div>
          <Demo
            id="upload-flow"
            title={$t('landingInspectClient')}
            label=""
          >
            <p class="demo-intro"
              ><strong
                >{$t(
                  'landingCollecting'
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
                'landingWriteCapability'
              )}</p
            >
            <div class="section-actions">
              <span class="plan-badge"
                >{$t('landingIncludedPlus')}</span
              >
              <a class="button secondary" href="#membership"
                >{$t('landingViewPlans')}</a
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
          <p class="kicker"><b>03</b>{$t('landingAiPermissionsLocal')}</p>
          <h2 id="agents-title"
            >{$t('landingConnectAi')}<br /><span class="soft"
              >{$t('landingKeepSecrets')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'landingGiveCompatible'
            )}</p
          >
        </header>
        <div class="notes">
          <article use:reveal style:--i={0}
            ><Glyph name="fingerprint" size={24} /><h3
              >{$t('landingVerifiableAgent')}</h3
            ><p
              >{$t(
                'landingAgentActs'
              )}</p
            ></article
          >
          <article use:reveal style:--i={1}
            ><Glyph name="shield" size={24} /><h3
              >{$t('landingMaskedSecrets')}</h3
            ><p
              >{$t(
                'landingMcpVault'
              )}</p
            ></article
          >
          <article use:reveal style:--i={2}
            ><Glyph name="pen" size={24} /><h3
              >{$t('landingDeliberate')}</h3
            ><p
              >{$t(
                'landingAgentsDraft'
              )}</p
            ></article
          >
        </div>
        <Demo
          id="permissions"
          open
          title={$t('landingToggleMcp')}
        >
          <p class="demo-intro"
            >{$t(
              'landingEnableRevoke'
            )}</p
          >
          <AgentPlayground />
        </Demo>
        <p class="side-note"
          ><Glyph name="eye" size={18} />{$t(
            'landingPlaintext'
          )}</p
        >
        <div class="section-actions">
          <a class="text-link" href="{DOCS}/agents.md" data-sveltekit-reload
            >{$t('landingReadMcp')}<Glyph
              name="arrow-up-right"
            /></a
          >
          <a
            class="text-link"
            href="https://github.com/ldclabs/agent-protocols"
            target="_blank"
            rel="noopener noreferrer"
            >{$t('landingExploreAgent')}<Glyph
              name="arrow-up-right"
            /></a
          >
        </div>

        <div class="walkthrough-group" use:reveal>
          <p class="walkthrough-heading"
            >{$t('landingDeveloper')}</p
          >
          <Demo
            id="story"
            title={$t('landingWalkThroughFive')}
            loadFigure={() => import('./CollaborationStory.svelte')}
          >
            <p class="demo-intro"
              >{$t(
                'landingWalkThrough'
              )}</p
            >
          </Demo>
          <Demo
            id="network"
            title={$t('landingCompareAgent')}
            loadFigure={() => import('./AgentNetwork.svelte')}
          >
            <p class="demo-intro"
              >{$t(
                'landingAutonomous'
              )}</p
            >
          </Demo>
          <Demo
            id="terminal"
            title={$t('landingTryDesktop')}
            loadFigure={() => import('./DeviceDuo.svelte')}
          >
            <p class="demo-intro"
              >{$t(
                'landingScriptWorkflows'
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
            ><b>04</b>{$t('landingPostQuantumCryptography')}</p
          >
          <h2 id="trust-title"
            >{$t('landingPostQuantumEncrypted')}<br /><span class="soft"
              >{$t('landingPublicChain')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'landingDeviceEncrypts'
            )}</p
          >
        </header>
        <div class="proof-grid">
          <article use:reveal style:--i={0}
            ><h3
              ><Glyph name="lock" size={22} /><span
                >{$t(
                  'landingHybridPost'
                )}</span
              ></h3
            ><p
              >{$t(
                'landingVaultRoots'
              )}</p
            ><a
              class="text-link"
              href="{DOCS}/encryption.md"
              data-sveltekit-reload
              >{$t('landingReadEncryptionDesign')}<Glyph
                name="arrow-up-right"
              /></a
            ></article
          >
          <article use:reveal style:--i={1}
            ><h3
              ><Glyph name="laptop" size={22} /><span
                >{$t('landingIcpCertified')}</span
              ></h3
            ><p
              >{$t(
                'landingClientsVerify'
              )}</p
            ><a class="text-link" href="{DOCS}/email.md" data-sveltekit-reload
              >{$t('landingReadEmail')}<Glyph
                name="arrow-up-right"
              /></a
            ></article
          >
          <article use:reveal style:--i={2}
            ><h3
              ><Glyph name="members" size={22} /><span
                >{$t('landingCanister')}</span
              ></h3
            ><p
              >{$t(
                'landingDmsgMainnet'
              )}</p
            ><a
              class="text-link"
              href={GOVERNANCE}
              target="_blank"
              rel="noopener noreferrer"
              >{$t('landingVerify')}<Glyph
                name="arrow-up-right"
              /></a
            ></article
          >
          <article use:reveal style:--i={3}
            ><h3
              ><Glyph name="badge" size={22} /><span
                >{$t('landingHybridCose')}</span
              ></h3
            ><p
              >{$t(
                'landingFormal'
              )}</p
            ><a class="text-link" href="/_/verify"
              >{$t('landingOpenLocal')}<Glyph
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
            'landingInspectDevice'
          )}
          loadFigure={() => import('./CipherLanes.svelte')}
        />
        <div class="trust-grid">
          <article use:reveal style:--i={0}
            ><h3
              ><Glyph name="github" size={22} /><span
                >{$t('landingOpenSource')}</span
              ></h3
            ><p
              >{$t(
                'landingAuditRust'
              )}</p
            ><a
              class="text-link"
              href={REPO}
              target="_blank"
              rel="noopener noreferrer"
              >{$t('landingInspect')}<Glyph
                name="arrow-up-right"
              /></a
            ></article
          >
          <article use:reveal style:--i={1}
            ><h3
              ><Glyph name="refresh" size={22} /><span
                >{$t(
                  'landingPrepareRecovery'
                )}</span
              ></h3
            ><p
              >{$t(
                'landingChainRecovery'
              )}</p
            ><a
              class="text-link"
              href="#{RECOVERY}"
              onclick={() => (recoveryOpen = true)}
              >{$t('landingReadAccount')}<Glyph
                name="arrow-right"
              /></a
            ></article
          >
        </div>
      </div>
    </section>

    <!-- Signing and shared funds continue the trust section on a light
         ground, where their sample windows read as the app does. -->
    <section class="section slim" aria-label={$t('landingPostQuantumTrust')}>
      <div class="wrap">
        <Demo
          id="connect"
          title={$t(
            'landingApproveWebsite'
          )}
          label={$t('landingInteractive')}
          loadFigure={() => import('./ConnectFlow.svelte')}
        >
          <p class="demo-intro"
            >{$t(
              'landingWebApplications'
            )}</p
          >
          {#snippet afterFigure()}<p class="small"
              >{$t(
                'landingBridgePage'
              )}</p
            >{/snippet}
        </Demo>
        <Demo
          id="wallets"
          title={$t(
            'landingCoordinate'
          )}
          loadFigure={() => import('./TeamWallet.svelte')}
          label={$t(
            'landingWallet'
          )}
        >
          <p class="demo-intro"
            >{$t(
              'landingConfigure'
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
          <p class="kicker"><b>06</b>{$t('landingDownloadInstall')}</p>
          <h2 id="release-title"
            >{$t('landingInstallDmsg')}<br /><span class="soft"
              >{$t('landingOnYour')}</span
            ></h2
          >
          <p class="sec-lead"
            >{$t(
              'landingCreatePost'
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
            >{#each DOWNLOADS as item}<a
                class={item.href === preferredDownload
                  ? 'button primary'
                  : 'button secondary'}
                href={item.href}
                ><Glyph name={item.glyph} />{$t(item.key)}</a
              >{/each}</div
          >
          <a
            class="text-link"
            href={RELEASE}
            target="_blank"
            rel="noopener noreferrer"
            >{$t('landingReleasesCli')}<Glyph
              name="arrow-up-right"
            /></a
          >
        </div>
        <div class="install" use:reveal>
          <p class="install-heading">{$t('landingInstallCommand')}</p>
          <div class="install-bar"
            ><div
              class="install-tabs"
              role="group"
              aria-label={$t('landingInstallMethod')}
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
                  aria-label={$t('landingCopyCommand')}
                  ><Glyph
                    name={copied === line ? 'check' : 'copy'}
                    size={16}
                  /></button
                ></div
              >{/each}
            <p class="install-note"
              ><Glyph name="check" size={14} />{$t(
                'landingCommandInstalls'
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
          ><p class="kicker"><b>07</b>{$t('landingFaq')}</p><h2 id="faq-title"
            >{$t('landingTechnical')}</h2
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
            ><h3>{$t('landingMigratingLegacy')}</h3><p
              >{$t(
                'landingOpenSettings'
              )}</p
            ><a class="text-link" href="/legacy" data-sveltekit-reload
              >{$t('landingOpenRead')}<Glyph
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
        ><p class="kicker">{$t('landingPostQuantum')}</p
        ><h2 id="closing-title"
          >{$t('landingKeepWorkspace')}<br />{$t(
            'landingGrantAccess'
          )}</h2
        ><p
          >{$t(
            'landingStartFreeVault'
          )}</p
        ><a class="button primary" href="#release"
          >{$t('downloadDmsg')}<Glyph name="arrow-right" /></a
        ></div
      >
    </section>
  </main>
  <footer class="site-footer"
    ><div class="wrap footer-row"
      ><span
        ><a href="https://panda.fans" target="_blank" rel="noopener noreferrer"
          >{$t('landingProductIcpanda')}</a
        >
        {$t('landingChainRules')}</span
      ><div class="footer-links"
        ><a
          href={$locale.startsWith('zh') ? '/_/about.zh.html' : '/_/about.html'}
          data-sveltekit-reload>{$t('commonDocumentation')}</a
        ><a href="/_/redeem">{$t('commonRedeemCode')}</a><a href="/_/privacy"
          >{$t('commonPrivacyPolicy')}</a
        ><a href="/_/terms">{$t('commonTermsService')}</a><a
          href="/_/delete-account">{$t('commonDeleteAccount')}</a
        ><a href="/_/support">{$t('commonSupport')}</a><a
          href={GOVERNANCE}
          target="_blank"
          rel="noopener noreferrer">{$t('landingGovernance')}</a
        ><a href={REPO} target="_blank" rel="noopener noreferrer">GitHub</a><a
          href="#top">{$t('landingBackTop')}</a
        ></div
      ></div
    ></footer
  >
</div>
