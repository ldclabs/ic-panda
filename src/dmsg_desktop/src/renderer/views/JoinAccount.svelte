<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte'
  import { accountJoinRequested, deviceRequestQr } from '../shell/session'
  import CopyButton from '../components/CopyButton.svelte'
  import Dialog from '../components/Dialog.svelte'
  import QrCamera from '../components/QrCamera.svelte'
  import QrImage from '../components/QrImage.svelte'
  import SecretInput from '../components/SecretInput.svelte'
  import Segmented from '../components/Segmented.svelte'
  import Select from '../components/Select.svelte'
  import TextField from '../components/TextField.svelte'
  import Fact from '../components/page/Fact.svelte'
  import Id from '../components/page/Id.svelte'
  import Notice from '../components/page/Notice.svelte'
  import Pill from '../components/page/Pill.svelte'
  import { buttonClass } from '../components/ui'
  import { t } from '../i18n/index.svelte'
  import { bridge, call, CallError, code, errorText } from '../rpc'
  import { login, startLogin } from '../shell/login.svelte'
  import { deviceRoleName } from './security'

  let { status, refresh }: { status: any; refresh: () => Promise<void> } = $props()
  type Preview = { stage: string; account: string; current_account?: string; principal?: string; device_id?: string; code?: string; single_enroll?: boolean; needs_presence?: boolean; expires_at: number }
  type ReplaceableDevice = { device_id: string; role: string; label?: string | null; platform?: string | null; is_last_admin?: boolean }
  type ActiveJoin = {
    stage: string
    token?: string
    qr?: string
    code?: string
    device_id?: string
    account: string
    handle?: string | null
    principal?: string
    replaces?: string | null
    expires_at?: number
    auto_unlock?: boolean
    quota?: {
      plan?: string | null
      device_count?: number
      device_limit?: number | null
      quota_full?: boolean
      replaceable_devices?: ReplaceableDevice[]
    }
  }

  let open = $state(false), scanning = $state(false), busy = $state(false)
  let mode = $state<'scan' | 'show'>('scan')
  let token = $state(''), error = $state(''), view = $state<Preview | null>(null)
  let targetQuery = $state(''), replaceTarget = $state(''), activeView = $state<ActiveJoin | null>(null)
  let revision = 0, timer: ReturnType<typeof setTimeout> | undefined
  let paused = $state(false), expired = $state(false), directAfterLogin = $state(false), resumeActiveAfterLogin = $state(false)
  let retryContinuation = $state(false)

  function edit(value: string) {
    revision++; clearTimeout(timer); token = value; view = null; busy = false; paused = false; expired = false; error = ''; retryContinuation = false
  }

  function switchMode(next: 'scan' | 'show') {
    if (mode === next) return
    revision++; clearTimeout(timer); mode = next; scanning = false; busy = false; paused = false; expired = false; error = ''
    if (next === 'scan') activeView = null
    else view = null
  }

  function show(value: boolean) {
    if (!value) accountJoinRequested.set(false)
    open = value; scanning = false; mode = 'scan'; directAfterLogin = false; resumeActiveAfterLogin = false
    targetQuery = ''; replaceTarget = ''; activeView = null; edit('')
    if (value) {
      const turn = revision
      void call<string | null>('device/saved_invitation').then(saved => {
        if (open && revision === turn && saved) { edit(saved); void check() }
      }).catch(() => {})
    }
  }

  onMount(() => accountJoinRequested.subscribe(value => { if (value && !open) show(true) }))
  onDestroy(() => { revision++; clearTimeout(timer); if (open) accountJoinRequested.set(false) })

  /** Nobody can approve this request any more; one approved in time is no longer waiting. */
  const hasExpired = (request: { expires_at?: number }) => (request.expires_at ?? Infinity) <= Date.now()

  /** A login the account already knows needs no @handle or account ID. */
  const linked = $derived(status?.state === 'pairing_required')

  function schedule() {
    clearTimeout(timer)
    if (!open || paused) return
    if (mode === 'show' && ['waiting_approval', 'waiting_root'].includes(activeView?.stage ?? '')) {
      timer = setTimeout(() => {
        if (document.hidden || !status || login.phase !== 'idle') schedule()
        else void pollActiveJoin()
      }, 2500)
      return
    }
    if (mode === 'scan' && ['waiting_login', 'waiting_device', 'waiting_root', 'authorized'].includes(view?.stage ?? '')) {
      timer = setTimeout(() => {
        if (document.hidden || !status || login.phase !== 'idle') schedule()
        else void check(true)
      }, 3000)
    }
  }

  async function unlockWorkspace() {
    if (busy) return
    const turn = revision
    clearTimeout(timer)
    busy = true; error = ''
    try {
      const targetAccount = activeView?.account ?? view?.account
      const unlocked = await call<{ state?: string; account?: string } | null>('session/unlock', targetAccount ? { account: targetAccount } : {})
      await refresh()
      if (turn !== revision) return
      const nextState = unlocked?.state ?? status?.state
      const nextAccount = unlocked?.account ?? status?.account
      if (nextState === 'unlocked' && (!targetAccount || nextAccount === targetAccount)) { show(false); return }
    } catch (e) {
      if (turn === revision) error = errorText(e)
    } finally {
      if (turn === revision) busy = false
    }
  }

  async function pollActiveJoin() {
    if (busy || !activeView) return
    const turn = revision
    clearTimeout(timer)
    try {
      const progress = await call<ActiveJoin>('device/join_poll', { account: activeView.account })
      if (turn !== revision) return
      if (progress.stage === 'ready_to_unlock') {
        if (progress.auto_unlock) await unlockWorkspace()
        // Still here: the person unlocks, or tries again.
        if (turn === revision) activeView = { ...activeView, stage: 'ready_to_unlock' }
        return
      }
      if (progress.stage === 'waiting_approval' && hasExpired(activeView)) { void loadActiveJoin(); return }
      if (progress.stage === 'waiting_root' && activeView.stage !== 'waiting_root') {
        activeView = { ...activeView, stage: 'waiting_root' }
      }
      schedule()
    } catch (e) {
      if (turn !== revision) return
      if (!['DAEMON_DISCONNECTED', 'NETWORK_UNAVAILABLE', 'UNAVAILABLE', 'EXECUTION_UNKNOWN', 'POLICY_STALE', 'SYNC_BUSY'].includes(code(e))) {
        error = errorText(e)
        paused = true
        return
      }
      schedule()
    }
  }

  async function loadActiveJoin() {
    if (busy) return
    const turn = ++revision
    clearTimeout(timer)
    busy = true; error = ''; paused = false
    try {
      const query = targetQuery.trim()
      const result = await call<ActiveJoin>('device/join_active', {
        ...(query ? { target: query } : {}),
        ...(replaceTarget ? { replaces: replaceTarget } : {})
      })
      if (turn !== revision) return
      activeView = result
      if (result.stage === 'ready_to_unlock' && result.auto_unlock) {
        busy = false
        await unlockWorkspace()
        return
      }
      schedule()
    } catch (e) {
      if (turn === revision) error = errorText(e)
    } finally {
      if (turn === revision) busy = false
    }
  }

  async function check(continueJoin = false) {
    if (busy || !token.trim()) return
    const turn = revision
    clearTimeout(timer)
    retryContinuation = continueJoin
    busy = true; error = ''; expired = false
    try {
      if (continueJoin && view?.principal && view.principal === status?.principal && ['waiting_device', 'waiting_root', 'authorized'].includes(view.stage)) {
        if (view.single_enroll) {
          const progress = await call<ActiveJoin>('device/join_poll', { account: view.account })
          if (turn !== revision) return
          if (progress.stage === 'ready_to_unlock') {
            if (progress.auto_unlock) { busy = false; await unlockWorkspace() }
            if (turn === revision) view = { ...view, stage: 'ready_to_unlock' }
            return
          }
          if (progress.stage === 'waiting_approval' && hasExpired(view)) throw new CallError('EXPIRED')
          if (progress.stage === 'waiting_root' && view.stage !== 'waiting_root') {
            view = { ...view, stage: 'waiting_root' }
          }
          schedule()
          return
        }
        const needsUnlock = view.stage === 'authorized' && status.state === 'locked'
        const unlocked = await call<{ state?: string; account?: string } | null>('session/unlock', needsUnlock ? {} : { pairing_poll: true })
        await refresh()
        if (turn !== revision) return
        const nextState = unlocked?.state ?? status?.state
        const nextAccount = unlocked?.account ?? status?.account
        if (nextState === 'unlocked' && nextAccount === view?.account) { show(false); return }
        if (nextState === 'root_required') { schedule(); return }
        if (view?.stage === 'authorized' && nextState === 'locked') { paused = true; return }
      }
      const result = await call<Preview>('device/join_invitation', { invitation: token.trim(), ...(continueJoin && view?.principal ? { principal: view.principal, bind_login: view.stage === 'bind_login' } : {}) })
      if (turn !== revision) return
      if (result.stage === 'authorized' && status?.state === 'unlocked' && status?.account === result.account) { show(false); return }
      if (result.stage === 'authorized' && result.single_enroll && result.needs_presence) {
        view = { ...result, stage: 'ready_to_unlock' }
        return
      }
      view = result; schedule()
    } catch (e) {
      if (turn !== revision) return
      const failure = code(e)
      error = errorText(e)
      if (failure === 'EXPIRED') { view = null; expired = true; paused = true; return }
      if (['AUTH_REQUIRED', 'LOGIN_EXPIRED'].includes(failure) && view) {
        view = { account: view.account, expires_at: view.expires_at, stage: 'sign_in' }; paused = true; return
      }
      if (!['DAEMON_DISCONNECTED', 'NETWORK_UNAVAILABLE', 'UNAVAILABLE', 'EXECUTION_UNKNOWN', 'POLICY_STALE', 'SYNC_BUSY'].includes(failure)) paused = true
      schedule()
    } finally { if (turn === revision) busy = false }
  }

  async function scan(image: string) {
    const turn = revision
    const result = await call<Preview & { token: string }>('device/pair_scan', { image, invitation: true })
    if (turn === revision && scanning) { edit(result.token); view = result; scanning = false; schedule() }
  }

  async function scanImage(source: 'file' | 'clipboard') {
    const turn = revision
    busy = true; error = ''
    try {
      const result = await bridge<(Preview & { token: string }) | null>(() => window.dmsg.deviceQrImage(source, true))
      if (turn === revision && result) { edit(result.token); view = result; schedule() }
    } catch (e) { if (turn === revision) error = errorText(e) }
    finally { if (turn === revision) busy = false }
  }

  /** Sign in, then show this device's QR code under that login. */
  function signInToShow() {
    resumeActiveAfterLogin = true
    void startLogin()
  }

  function showRequest() {
    const state = status?.state
    if (state === 'no_account' || state === 'pairing_required') {
      show(false)
      deviceRequestQr.set({ state, principal: status.principal })
    } else {
      directAfterLogin = true
      void startLogin()
    }
  }

  function deviceOptionLabel(dev: ReplaceableDevice) {
    const base = dev.label || deviceRoleName(dev.role, t)
    const plat = dev.platform ? ` (${dev.platform})` : ''
    return `${base}${plat} · ${dev.device_id.slice(0, 8)}`
  }

  let lastSession: string | undefined
  $effect(() => {
    const checked = status, currentBusy = busy, loggingIn = login.phase !== 'idle'
    untrack(() => {
      if (!checked || currentBusy || loggingIn) return
      const principal = checked.principal
      const session = `${checked.session}:${principal}`
      const changed = session !== lastSession
      lastSession = session
      if (!open) return
      if (directAfterLogin && ['no_account', 'pairing_required'].includes(checked.state)) { showRequest(); return }
      if (resumeActiveAfterLogin && principal && mode === 'show') {
        resumeActiveAfterLogin = false
        if (targetQuery.trim() || linked) void loadActiveJoin()
        return
      }
      if (!view || !changed) return
      if (principal && (view.stage === 'sign_in' || view.principal !== principal)) { view = null; void check() }
      else if (!principal && view.principal) show(false)
    })
  })
</script>

<Dialog
  bind:open={() => open, show}
  title={t('joinOpen')}
  description={t(mode === 'show' ? (activeView?.code ? 'joinCompareHint' : 'joinTargetHint') : view?.code ? 'joinCompareHint' : 'joinScanHint')}
  icon="pair"
  dismissible={!busy}
  testid="join-account-invitation"
>
  <div class="grid gap-3" aria-busy={busy}>
    {#if !scanning && !view}
      <Segmented
        bind:value={() => mode, (next) => switchMode(next as 'scan' | 'show')}
        options={[{ value: 'scan', label: t('joinModeScan') }, { value: 'show', label: t('joinModeShow') }]}
        label={t('joinOpen')}
        disabled={busy}
        testid="join-mode"
        class="justify-self-start"
      />
    {/if}
    {#if mode === 'scan'}
      {#if scanning}
        <QrCamera onImage={scan} onCancel={() => { revision++; scanning = false }} />
      {:else if !view}
        <div class="flex flex-wrap gap-2">
          <button class={buttonClass('secondary', 'sm')} disabled={busy} onclick={() => { edit(''); scanning = true }}>{t('scanQrCamera')}</button>
          <button class={buttonClass('secondary', 'sm')} disabled={busy} onclick={() => scanImage('file')}>{t('scanQrImage')}</button>
          <button class={buttonClass('secondary', 'sm')} disabled={busy} onclick={() => scanImage('clipboard')}>{t('scanQrClipboard')}</button>
        </div>
        {#if ['logged_out', 'no_account', 'pairing_required'].includes(status?.state)}
          <button class={buttonClass('secondary', 'sm')} disabled={busy} onclick={showRequest} data-testid="join-show-request">{t('joinShowRequest')}</button>
        {/if}
        <SecretInput label={t('pasteRequest')} multiline bind:value={() => token, edit} testid="join-invitation-token" />
        <button class={buttonClass('primary')} disabled={!token.trim() || busy} onclick={() => check()}>{t('review')}</button>
      {:else}
        <dl>
          <Fact label={t('account')}><Id id={view.account} full wrap /></Fact>
          {#if view.stage === 'bind_login' && view.principal}<Fact label={t('loginPrincipal')}><Id id={view.principal} full wrap /></Fact>{/if}
          {#if view.code}<Fact label={t('joinCode')}><b class="font-mono text-code tabular-nums" dir="ltr">{view.code}</b></Fact>{/if}
          {#if view.device_id && !view.code}<Fact label={t('device')}><Id id={view.device_id} full wrap /></Fact>{/if}
          {#if view.stage === 'waiting_device' && !view.single_enroll}<Fact label={t('loginPrincipal')}>{t('done')}</Fact>{/if}
        </dl>
        {#if ['sign_in', 'other_account', 'linked_login_required'].includes(view.stage)}
          {#if view.stage !== 'sign_in'}<Notice>{t(view.stage === 'other_account' ? 'joinOther' : 'passkeyExistingHint')}</Notice>{/if}
          <button class={buttonClass('primary')} disabled={busy} onclick={() => startLogin()}>{t('login')}</button>
        {:else if view.stage === 'ready_to_unlock'}
          <Notice tone="ok">{t('joinReadyToUnlock')}</Notice>
          <button class={buttonClass('primary')} disabled={busy} onclick={unlockWorkspace} data-testid="join-unlock-workspace">{t('joinUnlockWorkspace')}</button>
        {:else if view.stage === 'bind_login' || view.stage === 'device'}
          <button class={buttonClass('primary')} disabled={busy} onclick={() => check(true)}>{t(view.stage === 'bind_login' ? 'joinConfirm' : 'pairRequest')}</button>
        {:else}
          <p role="status">{t(view.stage === 'waiting_root' || status?.state === 'root_required' ? 'pairPreparingVault' : view.stage === 'waiting_login' ? 'joinWaitLogin' : 'joinWaitDevice')}</p>
        {/if}
      {/if}
    {:else}
      <TextField
        label={t('joinTargetLabel')}
        hint={t('joinTargetHint')}
        bind:value={targetQuery}
        oninput={() => { revision++; clearTimeout(timer); activeView = null; replaceTarget = ''; error = '' }}
        disabled={busy}
        data-testid="join-target-input"
      />
      {#if status?.state === 'logged_out'}
        <Notice>{t('joinSignInToShowQr')}</Notice>
        <button class={buttonClass('primary')} disabled={busy} onclick={signInToShow}>{t('login')}</button>
      {:else if !activeView}
        <button class={buttonClass('primary')} disabled={busy || (!targetQuery.trim() && !linked)} onclick={() => void loadActiveJoin()} data-testid="join-generate-qr">
          {t('joinGenerateQr')}
        </button>
      {:else if activeView.stage === 'other_account' || activeView.stage === 'linked_login_required'}
        <Notice>{t(activeView.stage === 'other_account' ? 'joinOther' : 'passkeyExistingHint')}</Notice>
        <button class={buttonClass('primary')} disabled={busy} onclick={signInToShow}>{t('login')}</button>
      {:else if activeView.stage === 'ready_to_unlock'}
        <Notice tone="ok">{t('joinReadyToUnlock')}</Notice>
        <button class={buttonClass('primary')} disabled={busy} onclick={unlockWorkspace} data-testid="join-unlock-workspace">{t('joinUnlockWorkspace')}</button>
      {:else}
        <dl>
          <Fact label={t('account')}>
            {#if activeView.handle}<Pill tone="forest">@{activeView.handle}</Pill>{/if}
            <Id id={activeView.account} full wrap />
          </Fact>
          {#if activeView.code}<Fact label={t('joinCode')}><b class="font-mono text-code tabular-nums" dir="ltr">{activeView.code}</b></Fact>{/if}
          {#if activeView.quota?.device_limit != null}
            <Fact label={t('devices')}>
              {t('deviceQuotaUsed', { used: activeView.quota.device_count ?? 0, limit: activeView.quota.device_limit })}
            </Fact>
          {/if}
        </dl>
        {#if activeView.quota?.quota_full && activeView.quota.replaceable_devices?.length}
          <Notice tone="warn">
            {activeView.quota.plan ? t('deviceQuotaFull', { plan: activeView.quota.plan, limit: activeView.quota.device_limit ?? 0 }) : t('deviceQuotaFullGeneric')}
          </Notice>
          <Select
            value={replaceTarget}
            label={t('deviceReplacePick')}
            options={[
              { value: '', label: t('deviceReplaceNone') },
              ...activeView.quota.replaceable_devices.map(dev => ({ value: dev.device_id, label: deviceOptionLabel(dev) }))
            ]}
            onChange={(next) => { replaceTarget = next; activeView = null; void loadActiveJoin() }}
            disabled={busy}
            testid="join-replace-select"
          />
        {/if}
        {#if activeView.qr}
          <QrImage src={activeView.qr} alt={t('joinOpen')} size={224} class="justify-self-center" testid="join-active-qr" />
        {/if}
        <p class="text-center text-callout text-muted" role="status">{t(activeView.stage === 'waiting_root' ? 'pairPreparingVault' : 'joinWaitDevice')}</p>
        <div class="flex flex-wrap gap-2">
          {#if activeView.token}<CopyButton class={buttonClass('secondary', 'sm')} value={() => activeView!.token!} label={t('copy')} />{/if}
          <button class={buttonClass('ghost', 'sm')} disabled={busy} onclick={() => void loadActiveJoin()}>{t('refresh')}</button>
        </div>
      {/if}
    {/if}
    {#if busy}<p class="text-body text-muted" role="status">{t('loading')}</p>{/if}
    {#if error}
      <Notice failure={error} tone="danger">{error}</Notice>
      {#if mode === 'scan' && !expired && token.trim()}
        <button class={buttonClass('secondary')} disabled={busy} onclick={() => { paused = false; void check(retryContinuation) }}>{t('retry')}</button>
      {/if}
    {/if}
  </div>
</Dialog>
