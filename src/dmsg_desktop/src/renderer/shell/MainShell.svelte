<script lang="ts">
  import { onMount, untrack, type Component } from 'svelte'
  import LinkConfirm from '../components/LinkConfirm.svelte'
  import Toaster from '../components/Toaster.svelte'
  import { t } from '../i18n/index.svelte'
  import { modalOpen } from '../components/ui'
  import { arrive } from '../components/motion'
  import { MessageDeliveries, type Delivery } from '../message-delivery'
  import { call, onChange, single } from '../rpc'
  import { lastRoute, noteRoute, visitRoute } from '../view-memory'
  import { namesChanged } from '../views/channels/names.svelte'
  import { routeNoticeTarget, type NoticeStatus } from '../../shared/notifications'
  import CommandPalette from './CommandPalette.svelte'
  import Moved from '../views/Moved.svelte'
  import LocalAccount from './LocalAccount.svelte'
  import Header from './Header.svelte'
  import LoginDialog from './LoginDialog.svelte'
  import { setupStates } from './login.svelte'
  import { entryOf, shortcuts, viewOf, views } from './nav'
  import RecoveryBanner from './RecoveryBanner.svelte'
  import UnlockRecovery from './UnlockRecovery.svelte'
  import { lock, offerUnlock, settleOffer } from './session'
  import Shortcuts from './Shortcuts.svelte'
  import Sidebar from './Sidebar.svelte'
  import JoinAccount from '../views/JoinAccount.svelte'
  import Welcome from './Welcome.svelte'
  import WindowNav from './WindowNav.svelte'

  /**
   * Everything only the main window has: the sidebar, the title bar, the views
   * and the shortcuts. The views load when first asked for and the rest soon
   * after the window is up, so the approval window carries none of this.
   */
  let {
    status,
    lastStatus,
    route,
    viewSession,
    verified,
    blocked,
    accounts,
    refresh,
    go
  }: {
    status: any
    lastStatus: any
    route: string
    viewSession: string | null
    verified: boolean
    blocked: boolean
    accounts: number | null
    refresh: () => Promise<void>
    go: (path: string) => void
  } = $props()

  const pages: Record<string, () => Promise<{ default: Component<any> }>> = {
    [views.files.path]: () => import('../views/Files.svelte'),
    [views.channels.path]: () => import('../views/Channels.svelte'),
    [views.inbox.path]: () => import('../views/Email.svelte'),
    [views.contacts.path]: () => import('../views/Contacts.svelte'),
    [views.reminders.path]: () => import('../views/Reminders.svelte'),
    [views.plan.path]: () => import('../views/Plan.svelte'),
    [views.wallet.path]: () => import('../views/Wallet.svelte'),
    [views.agents.path]: () => import('../views/Agents.svelte'),
    [views.approvals.path]: () => import('../views/Approvals.svelte'),
    [views.settings.path]: () => import('../views/Settings.svelte'),
    [views.vault.path]: () => import('../views/Vault.svelte')
  }
  let loaded = $state.raw<Record<string, Component<any>>>({})

  function load(path: string) {
    if (!loaded[path]) void pages[path]().then((page) => (loaded = { ...loaded, [path]: page.default }))
  }

  const SIDEBAR_KEY = 'dmsg.sidebar'
  /** Below this the sidebar folds on its own; the person's own choice is kept for a wider window. */
  const narrowWindow = matchMedia('(max-width: 899px)')

  /** On macOS the main window draws its own title bar over the sidebar's material. */
  const inset = window.dmsg.platform === 'darwin'
  const mod = inset ? '⌘' : 'Ctrl+'
  /** Back and forward: ⌘[ and ⌘] on macOS, Alt+← and Alt+→ elsewhere. */
  const travelKeys = inset ? { back: '⌘[', forward: '⌘]' } : { back: 'Alt+←', forward: 'Alt+→' }
  const travelCodes: Record<string, -1 | 1> = inset ? { BracketLeft: -1, BracketRight: 1 } : { ArrowLeft: -1, ArrowRight: 1 }

  let reminderSnapshot = $state<{ session: string; account: string; accounts: NoticeStatus['accounts'] } | null>(null)
  const reminderAccounts = $derived(reminderSnapshot?.session === viewSession && reminderSnapshot?.account === status?.account ? reminderSnapshot?.accounts ?? [] : [])
  const activeCounts = $derived(reminderAccounts.find((entry) => entry.account === status?.account)?.counts)
  const reminders = $derived(activeCounts ? activeCounts.actionable : 0)
  let deliveries = $state<Delivery[]>([])
  const messageDeliveries = new MessageDeliveries((rows) => { deliveries = rows }, () => verified && status?.state === 'unlocked')
  let palette = $state(false)
  let helping = $state(false)
  let nearbyReceiveOpen = $state(false)
  /** Content has scrolled under the title bar, which then draws its rule. */
  let scrolled = $state(false)
  let mainArea = $state<HTMLElement>()
  let foldedByChoice = $state(stored(SIDEBAR_KEY) === 'collapsed')
  let compact = $state(narrowWindow.matches)
  /** A narrow window's own unfolding, until the width changes again. */
  let unfolded = $state<boolean | null>(null)
  const collapsed = $derived(unfolded === null ? foldedByChoice || compact : !unfolded)
  /** Legacy pairing offers started and not imported yet, and those whose notice was dismissed. */
  let offers = $state<string[]>([])
  let dismissed = $state<string[]>((stored('dmsg.legacy-notice') ?? '').split(',').filter(Boolean))
  /** Accounts that already have a multisig wallet or pending activation keep their sidebar entry. */
  let walletEntry = $state<{ session: string; account: string; hasWallets: boolean } | null>(null)
  let lastAccount: string | undefined
  /** Setup is finished; the choices at the end of the welcome are still on screen. */
  let finishing = $state(false)
  let welcomed = false

  const local = $derived(status?.account_kind === 'local')
  const view = $derived(local && entryOf(route) === views.settings ? views.settings
    : local && ![views.files, views.settings, views.vault].some(v => v === viewOf(route)) ? views.vault : viewOf(route))
  const page = $derived(view === views.legacy ? views.settings.path : view.path)
  $effect(() => {
    void page
    scrolled = false
  })

  /** A scroll area that starts at the title bar decides whether its rule shows. */
  function underTitle(event: Event) {
    const area = event.target
    if (!(area instanceof Element) || !mainArea) return
    const next = area.scrollTop > 0
    if (next === scrolled) return
    if (area.getBoundingClientRect().top - mainArea.getBoundingClientRect().top > 1) return
    scrolled = next
  }
  const unlocked = $derived(status?.state === 'unlocked')
  $effect(() => {
    if (!unlocked) nearbyReceiveOpen = false
  })
  $effect(() => {
    if (!unlocked || local || !status?.account || !status?.session) {
      void window.dmsg.notificationActive(null).catch(() => {})
      return
    }
    // Channels tracks its active conversation in component state when no `?open=` query is present.
    if (page === views.channels.path && !route.includes('?open=')) return
    const target = routeNoticeTarget(route)
    void window.dmsg.notificationActive({ account: status.account, session: status.session, target }).catch(() => {})
  })
  const legacyNotice = $derived(offers.some((nonce) => !dismissed.includes(nonce)))
  const showWalletNav = $derived(!local && unlocked && walletEntry?.session === viewSession && walletEntry?.account === status?.account && walletEntry.hasWallets)
  const setup = $derived(!!status && (setupStates.includes(status.state) || !!status.setup_pending))
  const fresh = $derived(status?.state === 'logged_out' && accounts === 0)
  const welcoming = $derived(setup || fresh || finishing)
  const Page = $derived(loaded[page])

  function stored(key: string): string | null {
    try {
      return localStorage.getItem(key)
    } catch {
      return null
    }
  }

  function store(key: string, value: string) {
    try {
      localStorage.setItem(key, value)
    } catch {
      /* the choice lasts until the window closes */
    }
  }

  $effect(() => load(page))

  // A device that was being set up ends the welcome once it opens.
  $effect(() => {
    if (setup || fresh) welcomed = true
    else if (welcomed && unlocked) {
      welcomed = false
      finishing = !local
    }
  })

  // The first status: a window opened in front of a locked device offers its fast unlock.
  let first = true
  $effect(() => {
    if (!status) return
    settleOffer(status)
    untrack(() => {
      if (first && document.hasFocus() && !route.startsWith('/reminders')) offerUnlock(status)
    })
    first = false
  })

  // A session change ended every view: what they were sending goes with them.
  $effect.pre(() => {
    void viewSession
    untrack(() => {
      messageDeliveries.reset()
      palette = false
    })
  })

  const loadReminders = single(async () => {
    const session = viewSession, account = status?.account
    if (!session || !account || local) return
    try {
      const next = await call<NoticeStatus>('notifications/status')
      if (session !== viewSession || account !== status?.account) return
      // The bell opens this workspace's list. Installation totals belong to the Dock/tray.
      reminderSnapshot = { session, account, accounts: next.accounts }
    } catch { /* Keep the last verified count while disconnected/locked. */ }
  })

  $effect(() => {
    void viewSession
    void status?.account
    untrack(() => void loadReminders())
  })

  // The offers change on unlock and with legacy state, never on a status refresh.
  async function loadOffers() {
    const session = viewSession
    const pairs = unlocked && !local ? await call<any[]>('legacy/pairs').catch(() => []) : []
    if (session === viewSession) offers = pairs.map((p) => p.nonce)
  }

  $effect(() => {
    void unlocked
    void loadOffers()
  })

  const loadWalletEntry = single(async (mode: 'local' | 'swr' = 'swr') => {
    const session = viewSession, account = status?.account
    if (!unlocked || local || !session || !account) return
    const snapshot = await call<{ state?: string; data?: unknown[] } | unknown[]>('wallet/list', { mode }).catch(() => null)
    if (session !== viewSession || account !== status?.account || !unlocked) return
    const list = Array.isArray(snapshot) ? snapshot : snapshot?.state === 'present' && Array.isArray(snapshot.data) ? snapshot.data : null
    if (list && list.length > 0) {
      walletEntry = { session, account, hasWallets: true }
      return
    }
    const deposits = await call<unknown[]>('wallet/deposits').catch(() => null)
    if (session !== viewSession || account !== status?.account || !unlocked) return
    if (Array.isArray(deposits) && deposits.length > 0) {
      walletEntry = { session, account, hasWallets: true }
      return
    }
    if (list !== null) {
      walletEntry = { session, account, hasWallets: false }
    }
  })

  $effect(() => {
    void viewSession
    void status?.account
    void unlocked
    void local
    untrack(() => void loadWalletEntry('swr'))
  })

  // Switching to another account leaves the optional multisig wallet route.
  $effect(() => {
    const next = status?.account
    untrack(() => {
      if (lastAccount && next && lastAccount !== next && route.startsWith(views.wallet.path)) {
        go(views.channels.path)
      }
      if (next) lastAccount = next
    })
  })

  function dismissLegacy() {
    dismissed = [...offers]
    store('dmsg.legacy-notice', dismissed.join(','))
  }

  function toggleSidebar() {
    if (compact) unfolded = collapsed
    else {
      foldedByChoice = !foldedByChoice
      store(SIDEBAR_KEY, foldedByChoice ? 'collapsed' : 'expanded')
    }
  }

  /** Back and forward walk the views this window showed, as in anda-bot. */
  let visits = $state(untrack(() => [visitRoute(route)]))
  let visit = $state(0)
  let pendingTravel: { target: string; index: number; visits?: string[] } | null = null

  $effect(() => {
    const next = visitRoute(route)
    noteRoute(entryOf(next).path, next)
    untrack(() => {
      const travel = pendingTravel
      pendingTravel = null
      if (travel?.target === next) {
        if (travel.visits) visits = travel.visits
        visit = travel.index
      } else if (next !== visits[visit]) {
        visits = [...visits.slice(0, visit + 1), next].slice(-50)
        visit = visits.length - 1
      }
    })
  })

  /** Neighbouring visits differ, so the hash changes and the route follows. */
  function travel(step: -1 | 1) {
    const target = visits[visit + step]
    if (target === undefined) return
    pendingTravel = { target, index: visit + step }
    go(target)
  }

  function cancelTravel() { pendingTravel = null }

  /** Dismiss a detail route without recording the dismissal as another visit. */
  function closeRoute(target: string, openedHere: boolean) {
    pendingTravel = visits[visit - 1] === target
      ? { target, index: visit - 1 }
      : { target, index: visit, visits: [...visits.slice(0, visit), target, ...visits.slice(visit + 1)] }
    if (openedHere) window.history.back()
    else location.replace('#' + target)
  }

  /** A view's entry returns to where it was left; pressed again, it goes to the view's start. */
  const enter = (path: string) => go(entryOf(route).path === path ? path : lastRoute(path))

  /** ⌘K opens the palette, ⌘1–⌘8 and ⌘, go to a view, ⌘L locks, ⌘/ lists the shortcuts (Ctrl elsewhere); ⌘[ and ⌘] go back and forward (Alt+arrows elsewhere). */
  function onKey(event: KeyboardEvent) {
    if (event.isComposing || event.defaultPrevented || welcoming) return
    const step = travelCodes[event.code]
    const travelHeld = inset ? event.metaKey && !event.ctrlKey && !event.altKey : event.altKey && !event.ctrlKey && !event.metaKey
    if (step && travelHeld && !event.shiftKey) {
      event.preventDefault()
      if (!modalOpen()) travel(step)
      return
    }
    const held = inset ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey
    if (!held || event.altKey || event.shiftKey) return
    const key = event.key.toLowerCase()
    const target = shortcuts.find(v => v.key === key)
    if (!target && !['k', '/', 'l'].includes(key)) return
    event.preventDefault()
    // Keep editing and pending decisions in their dialog. Lock is always available.
    if (key === 'l') { if (unlocked) void lock(); return }
    if (palette && key === 'k') { palette = false; return }
    if (helping && key === '/') { helping = false; return }
    if (modalOpen()) return
    if (key === 'k') palette = !local
    else if (key === '/') helping = true
    else if (target) enter(target.path)
  }

  onMount(() => {
    const online = () => messageDeliveries.resume()
    const onNarrow = () => {
      compact = narrowWindow.matches
      unfolded = null
    }
    window.addEventListener('online', online)
    narrowWindow.addEventListener('change', onNarrow)
    // A long sync reports often; the rail needs it about once a second.
    let progressing: ReturnType<typeof setTimeout> | undefined
    let refreshing: ReturnType<typeof setTimeout> | undefined
    const scheduleRefresh = () => {
      refreshing ??= setTimeout(() => {
        refreshing = undefined
        void refresh()
      }, 120)
    }
    const onProgress = () => {
      progressing ??= setTimeout(() => {
        progressing = undefined
        void refresh()
      }, 1000)
    }
    const offs = [
      () => window.removeEventListener('online', online),
      () => narrowWindow.removeEventListener('change', onNarrow),
      onChange(['notifications/changed', 'resync'], loadReminders),
      onChange(['approval/changed', 'sync/changed', 'sync/finished', 'channel/changed', 'channel/read', 'inbox/changed', 'email/changed'], scheduleRefresh),
      onChange(['sync/progress'], onProgress),
      onChange(['sync/finished'], () => messageDeliveries.resume()),
      onChange(['legacy/changed'], loadOffers),
      onChange(['wallet/changed', 'resync', 'network/returned'], () => void loadWalletEntry('swr')),
      window.dmsg.onEvent((event) => {
        const kind = (event.data as { kind?: string } | undefined)?.kind
        if (event.type === 'cache/changed' && (kind === 'all' || kind === 'wallets')) {
          void loadWalletEntry('local')
        }
      }),
      onChange(['names/changed'], namesChanged)
    ]
    return () => {
      clearTimeout(progressing)
      clearTimeout(refreshing)
      offs.forEach((off) => off())
    }
  })
</script>

<JoinAccount {status} {refresh} />

<svelte:window onkeydown={onKey} onfocus={() => !route.startsWith('/reminders') && offerUnlock(status)} />

{#snippet windowNav()}
  <WindowNav
    {collapsed}
    canBack={visit > 0}
    canForward={visit < visits.length - 1}
    keys={travelKeys}
    onToggle={toggleSidebar}
    onTravel={travel}
  />
{/snippet}

<div class="flex h-screen min-h-0" inert={blocked} aria-hidden={blocked}>
  {#if welcoming}
    <Welcome {status} {refresh} {finishing} onDone={() => (finishing = false)} />
  {:else}
    <Sidebar
      {route}
      status={status ?? lastStatus}
      {collapsed}
      {inset}
      {mod}
      {legacyNotice}
      {showWalletNav}
      {reminderAccounts}
      onDismissLegacy={dismissLegacy}
      onNearbyReceive={unlocked ? () => (nearbyReceiveOpen = true) : undefined}
      {go}
      {enter}
      {windowNav}
    />
    <div class="flex min-w-0 flex-1 flex-col bg-paper">
      {#key viewSession}
        <Header {view} {mod} {collapsed} {scrolled} {windowNav} {go} {reminders} {status} onPalette={() => (palette = true)} />
        {#if status?.state === 'locked'}<UnlockRecovery session={status.session} />{/if}
      {/key}
      {#if !local}{#key viewSession}<RecoveryBanner />{/key}{/if}
      <main bind:this={mainArea} class="min-h-0 flex-1 overflow-hidden" aria-busy={!Page} onscrollcapture={underTitle} use:arrive={view}>
        {#key viewSession}
          <!-- A session change ended every view; the next status opens one. -->
          {#if local && status?.state === 'moved'}
            <section class="mx-auto max-w-xl p-6"><Moved {status} {refresh} /></section>
          {:else if local && status?.state === 'locked'}
            <div class="grid h-full place-content-center justify-items-center gap-4"><h1>{t('offlineAccount')}</h1><LocalAccount action="unlock" {status} {refresh} /></div>
          {:else if viewSession && Page}
            <Page {status} {mod} {route} {go} {closeRoute} {cancelTravel} {refresh} {deliveries} {messageDeliveries} hasWallets={showWalletNav} />
          {/if}
        {/key}
      </main>
    </div>
    {#key viewSession}
      <CommandPalette bind:open={palette} {status} {mod} {collapsed} {showWalletNav} {go} onToggleSidebar={toggleSidebar} onShortcuts={() => (helping = true)} onNearbyReceive={unlocked ? () => (nearbyReceiveOpen = true) : undefined} />
      {#if nearbyReceiveOpen}
        {#await import('../views/NearbyShare.svelte') then { default: NearbyShare }}
          <NearbyShare bind:open={nearbyReceiveOpen} mode="receive" />
        {/await}
      {/if}
    {/key}
    <Shortcuts bind:open={helping} {mod} keys={travelKeys} />
  {/if}
  {#key viewSession}
    <LoginDialog />
    <LinkConfirm />
    <Toaster />
  {/key}
</div>
