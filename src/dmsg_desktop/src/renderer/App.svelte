<script lang="ts">
  import { Tooltip } from 'bits-ui'
  import { onMount } from 'svelte'
  import { toast } from './components/toast.svelte'
  import { notificationBody } from '../shared/notification-text'
  import { isNoticePlan } from '../shared/notifications'
  import Toaster from './components/Toaster.svelte'
  import Collapsible from './components/Collapsible.svelte'
  import Icon from './components/Icon.svelte'
  import Progress from './components/Progress.svelte'
  import { buttonClass, modalOpen } from './components/ui'
  import Brand from './shell/Brand.svelte'
  import RecoveryBanner from './shell/RecoveryBanner.svelte'
  import { startLogin } from './shell/login.svelte'
  import { call, single } from './rpc'
  import { clearDisplays } from './display.svelte'
  import { locale, t } from './i18n/index.svelte'
  import { namesSession } from './views/channels/names.svelte'
  import { forgetPlain, settleMemory } from './view-memory'
  import { feedback } from './feedback.svelte'

  /**
   * What both windows share: the route, the daemon's status and the page that
   * covers a lost daemon. The approval window shows one request, and the main
   * window's shell loads only there.
   */
  const isMain = window.dmsg.role === 'main'
  const Shell = isMain ? import('./shell/MainShell.svelte') : null
  const Single = isMain ? null : import('./views/Approval.svelte')

  let route = $state(location.hash.slice(1) || '/channels')
  type ViewSession = { key: string; status: any }
  type Connection =
    | { kind: 'verifying'; view: ViewSession | null; error?: string }
    | { kind: 'disconnected'; view: ViewSession | null; error?: string; connecting?: boolean; updating?: boolean }
    | { kind: 'verified'; view: ViewSession }
  let connection = $state<Connection>({ kind: 'verifying', view: null })
  const status = $derived(connection.view?.status ?? null)
  const viewSession = $derived(connection.view?.key ?? null)
  const verifiedConnection = $derived(connection.kind === 'verified')
  const updating = $derived(connection.kind === 'disconnected' && !!connection.updating)
  const connecting = $derived(connection.kind === 'disconnected' && !!connection.connecting)
  const connectionError = $derived(connection.kind === 'verified' || updating ? undefined : connection.error)
  let reconnecting = $state(false)
  /** The status last read: the shell keeps showing it while the next is read, where the views are gone at once. */
  let lastStatus = $state<any>(null)
  let showProgress = $state(false)
  let failureElapsed = $state(false)
  let showFailure = $state(false)
  /** How many accounts this device holds, read while logged out: none means a first run. */
  let accounts = $state<number | null>(null)

  const blocked = $derived(!verifiedConnection)
  // Cover a cold start and any retained forms immediately. A session change
  // already removed its contents, so a fast verification needs no overlay.
  const covered = $derived(blocked && (!lastStatus || viewSession !== null || showProgress || updating))
  const hasConnectionError = $derived(!!connectionError)
  const failed = $derived(showFailure && hasConnectionError && !updating)

  let stateRevision = 0

  const refresh = single(async () => {
    const revision = stateRevision
    try {
      const remote = await window.dmsg.connection()
      if (revision !== stateRevision) return
      if (!remote.connected) {
        connection = {
          kind: 'disconnected',
          view: connection.view,
          error: remote.updating ? undefined : remote.error,
          connecting: !!remote.connecting,
          updating: !!remote.updating
        }
        return
      }
      if (connection.kind === 'disconnected') connection = { kind: 'verifying', view: connection.view }
      const next: any = await call('daemon/status')
      if (revision !== stateRevision) return
      if (isMain && next.state === 'logged_out') {
        const known = await call<any[]>('session/accounts')
        if (revision !== stateRevision) return
        accounts = known.length
      }
      // Without an opaque token, a reconnect cannot prove it is the same
      // unlocked session (for example while the installed daemon is older).
      const key = `${next.session || `unknown:${revision}`}:${next.account ?? ''}:${next.state}`
      if (viewSession !== key) clearDisplays()
      // Leave the previous account's wallet before mounting a page in the new session.
      // Waiting for hashchange would let Wallet start reading the old ID first.
      if (isMain && lastStatus?.account && lastStatus.account !== next.account && route.startsWith('/wallet')) {
        route = '/channels'
        location.replace('#' + route)
      }
      namesSession(next)
      settleMemory(next)
      feedback.scope(next?.state === 'unlocked' ? next.account : null, key)
      lastStatus = next
      connection = { kind: 'verified', view: { key, status: next } }
    } catch (error) {
      if (revision !== stateRevision) return
      const remote = await window.dmsg.connection().catch(() => null)
      if (revision !== stateRevision) return
      if (remote && !remote.connected) {
        connection = {
          kind: 'disconnected',
          view: connection.view,
          error: remote.updating ? undefined : remote.error,
          connecting: !!remote.connecting,
          updating: !!remote.updating
        }
        return
      }
      connection = { kind: 'verifying', view: connection.view, error: error instanceof Error ? error.message : String(error) }
    }
  })

  // A connected socket need not emit another event when a failed local
  // status read becomes available. Verify until this window has its session.
  $effect(() => {
    if (!blocked) return
    let active = true, delay = 1000
    let timer = setTimeout(recheck, delay)
    async function recheck() {
      await refresh()
      if (active && blocked) {
        delay = Math.min(delay * 2, 10_000)
        timer = setTimeout(recheck, delay)
      }
    }
    return () => { active = false; clearTimeout(timer) }
  })

  // Portalled dialogs live outside the app's inert wrapper. Mask those too,
  // while retaining same-session forms only for a connection interruption.
  $effect(() => {
    document.body.toggleAttribute('data-daemon-unverified', blocked)
    return () => document.body.removeAttribute('data-daemon-unverified')
  })

  $effect(() => {
    showProgress = false
    if (!blocked) return
    if (updating) { showProgress = true; return }
    const timer = setTimeout(() => (showProgress = true), 400)
    return () => clearTimeout(timer)
  })

  $effect(() => {
    failureElapsed = false
    if (!hasConnectionError) return
    // Start at the first error, even after a slow launch. Allow the daemon's
    // initial automatic retries (1, 2 and 4 seconds) before offering recovery.
    let active = true
    const timer = setTimeout(async () => {
      // A retry can start between state broadcasts. Decide from the current attempt.
      await refresh()
      if (active) failureElapsed = true
    }, 10_000)
    return () => { active = false; clearTimeout(timer) }
  })

  $effect(() => {
    if (!hasConnectionError) { showFailure = false; return }
    // Keep startup progress visible while a retry (such as `dmsg start`
    // draining an older daemon or checking a newly signed binary) is still running.
    if (failureElapsed && !connecting) showFailure = true
  })

  $effect(() => {
    if (!failureElapsed || !connecting || showFailure) return
    const timer = setInterval(() => void refresh(), 1000)
    return () => clearInterval(timer)
  })

  async function reconnect() {
    reconnecting = true
    try {
      await window.dmsg.reconnect()
      await refresh()
    } catch {
      /* the page keeps saying why */
    } finally {
      reconnecting = false
    }
  }

  const go = (next: string) => (location.hash = next)

  onMount(() => {
    // The route follows the hash only, so a view the hash still names opens again on a click.
    // `/login` is not a view: the approval window asks the main window to log in.
    const offNavigate = window.dmsg.onNavigate(next => {
      if (next === '/login') void startLogin()
      // The native Settings menu also handles ⌘, before the renderer sees it.
      else if (next !== '/settings' || !modalOpen()) go(next)
    })
    const onHash = () => (route = location.hash.slice(1) || '/channels')
    window.addEventListener('hashchange', onHash)
    const offs = [offNavigate, () => window.removeEventListener('hashchange', onHash)]
    offs.push(window.dmsg.onEvent((event) => {
      if (event.type === 'session/changed' || event.type === 'connection/changed') {
        stateRevision++
        if (event.type === 'session/changed') connection = { kind: 'verifying', view: null }
        else if (verifiedConnection) connection = { kind: 'verifying', view: connection.view }
        document.body.setAttribute('data-daemon-unverified', '')
        if (event.type === 'session/changed') {
          // Destroy plaintext views immediately, even if the subsequent status
          // query is blocked or the daemon disconnects before it can answer.
          namesSession(null)
          forgetPlain()
          feedback.scope(null)
          clearDisplays()
        }
        void refresh()
      } else if (event.type === 'resync') void refresh()
      else if (event.type === 'cache/changed' && (event.data as any)?.kind === 'all') {
        namesSession(null)
        namesSession(status)
      }
    }))
    offs.push(window.dmsg.onEvent((event) => {
      if (event.type === 'shortcuts/lock-failed') toast(() => t('shortcutLockFailed'))
      if (event.type !== 'notifications/present' || !isNoticePlan(event.data) || !document.hasFocus()) return
      const plan = event.data
      // A relay hint also echoes our own sends. It wakes reconciliation, but
      // cannot yet establish an incoming message worth interrupting the user.
      if (plan.category === 'message' && plan.count === null) return
      toast(() => notificationBody(locale(), plan.category, plan.count), { testid: 'notification-toast', ms: 6000,
        action: { label: t('open'), run: () => window.dmsg.notificationOpen(plan.account, plan.covered.length === 1 ? plan.covered[0].id : plan.category, plan.covered.length === 1 ? plan.covered[0].version : undefined) } })
    }))
    const verifyWhenShown = () => { if (blocked && !document.hidden) void refresh() }
    window.addEventListener('focus', verifyWhenShown)
    document.addEventListener('visibilitychange', verifyWhenShown)
    // Subscribe before reading the initial snapshot, including on a reload.
    void refresh()
    return () => {
      stateRevision++
      window.removeEventListener('focus', verifyWhenShown)
      document.removeEventListener('visibilitychange', verifyWhenShown)
      offs.forEach((off) => off())
    }
  })
</script>

{#if covered}
  <div class="fixed inset-0 z-[100] grid place-items-center overflow-auto bg-paper p-6 [-webkit-app-region:drag]" data-testid="daemon-disconnected">
    <span class="sr-only" role="status">{failed ? t('daemonFailed') : ''}</span>
    {#if failed}
      <div class="grid w-[min(460px,100%)] gap-3 [-webkit-app-region:no-drag]" data-testid="daemon-failed">
        <span class="text-danger [&_svg]:size-6"><Icon name="warning" /></span>
        <h1 class="text-title-3 font-semibold">{t('daemonFailed')}</h1>
        <p class="text-body text-muted">{t('daemonFailedHint')}</p>
        <div class="flex flex-wrap gap-2">
          <button class={buttonClass('primary')} disabled={reconnecting} aria-busy={reconnecting} onclick={reconnect} data-testid="daemon-retry">{t('retry')}</button>
          <button class={buttonClass('ghost')} onclick={() => void window.dmsg.quit()} data-testid="daemon-quit">{t('quitApp')}</button>
        </div>
        <Collapsible testid="daemon-details">
          {#snippet title()}<span class="text-callout text-muted">{t('technicalDetails')}</span>{/snippet}
          <pre class="max-h-48 overflow-auto rounded-lg bg-surface-2 p-3 font-mono text-code break-words whitespace-pre-wrap select-text" dir="ltr">{connectionError}</pre>
        </Collapsible>
      </div>
    {:else if showProgress}
      <div class="grid w-52 max-w-full gap-4" data-testid="daemon-connecting">
        <div class="flex items-center gap-2.5" aria-hidden="true">
          <Brand class="h-8 w-7" />
          <span class="text-title-2 leading-none font-extrabold tracking-[-0.04em]">{t('productName')}</span>
        </div>
        <Progress label={updating ? t('restartToUpdate') : lastStatus ? t('daemonDisconnected') : t('desktopStarting')} />
      </div>
    {/if}
  </div>
{/if}
<!-- Shared controls, including approval identifiers, need this in both windows. -->
<Tooltip.Provider delayDuration={350}>
{#if Single}
  <main class="h-screen" inert={blocked} aria-hidden={blocked}>
    <RecoveryBanner />
    {#if viewSession && route.startsWith('/approval/')}
      {#await Single then { default: Approval }}
        {#key `${viewSession}:${route}`}
          <Approval id={route.slice('/approval/'.length)} />
        {/key}
      {/await}
    {/if}
  </main>
  <Toaster />
{:else if Shell && lastStatus}
  {#await Shell then { default: MainShell }}
    <MainShell {status} {lastStatus} {route} {viewSession} verified={verifiedConnection} {blocked} {accounts} {refresh} {go} />
  {/await}
{/if}
</Tooltip.Provider>

<style>
  :global(body[data-daemon-unverified] > :not(#app)) { visibility: hidden !important; }
</style>
