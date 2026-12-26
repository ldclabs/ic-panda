<script lang="ts">
  import SecretInput from '../components/SecretInput.svelte'
  import { deviceCapabilityName, deviceRoleName } from './security'
  import Notice from '../components/page/Notice.svelte'
  import UnlockRecovery, { showUnlockRecovery } from '../shell/UnlockRecovery.svelte'
  import { onMount, tick, untrack } from 'svelte'
  import { isNoticeHash } from '../../shared/notifications'
  import { locale, t, stateLabel, type Label } from '../i18n/index.svelte'
  import { bridge, call, code, errorText, onChange, single, size, storageSize, units, when } from '../rpc'
  import { nowSecond } from '../window-state.svelte'
  import {
    actionValue,
    changeLabels,
    hardwarePurposeLabels,
    holdToApprove,
    kindOf,
    pickLabel,
    purposeLabels,
    reasonLabels,
    renderedAction,
    statementOf,
    stepsOf,
    titleOf,
    trailOf
  } from '../approval'
  import SecretReview from './secrets/Review.svelte'
  import WalletIntent from './wallet/Intent.svelte'
  import { knownIntent, durationText, amountText, assetInfo, intentFeeAsset } from './wallet/model'
  import { w } from './wallet/text'
  import Collapsible from '../components/Collapsible.svelte'
  import Icon from '../components/Icon.svelte'
  import Select from '../components/Select.svelte'
  import TextField from '../components/TextField.svelte'
  import { buttonClass, cn } from '../components/ui'
  import { idChunks } from '../components/form-values'
  import { callerLabels, cashTotal, nameActionLabels, skuOf } from './plan/plan'

  /**
   * The approval window, laid out as a ticket: who asks and the way the
   * request came, what exactly is signed, paid or changed, what approving
   * does, and the technical fields folded below. Only this window decides,
   * with the digest of what it shows. Approve opens after a short delay and
   * again whenever the request changes or the window comes back to the
   * front; Reject has the focus; requests the daemon rates high-risk take a
   * one-second hold, and Touch ID or the login password where the Mac can
   * ask. Locked, it shows nothing of the request and offers the unlock.
   */
  let { id }: { id: string } = $props()
  let alive = true
  let revision = 0
  type Work = { kind: 'idle' | 'approve' | 'reject' | 'quote' | 'check-file' }
  let work = $state.raw<Work>({ kind: 'idle' })
  const valid = (at: number, target = id) => alive && at === revision && target === id && status?.state === 'unlocked'
  let request = $state<any>(null)
  let status = $state<any>(null)
  let ownerPassword = $state('')
  const needsPassword = $derived(request?.type === 'vault_backup' && status?.account_kind === 'local' && status?.local_unlock_method === 'password')
  $effect(() => { void status?.session; void request?.id; ownerPassword = '' })
  let error = $state('')
  let readError = $state('')
  const busy = $derived(work.kind !== 'idle')
  const approving = $derived(work.kind === 'approve')
  /** A decision made in this window, and whether the person went on using it since. */
  let completion = $state<'undecided' | 'decided' | 'staying'>('undecided')
  let assets = $state<any[]>([])
  let selection = $state('')
  let readiness = $state<any>(null)
  let walletAssets = $state<any[]>([])
  let walletReadiness = $state<any>(null)
  let queue = $state<string[]>([])
  let agents = $state<Record<string, string>>({})
  const needsClock = $derived(request?.state === 'awaiting_user' && !!request?.expires_at)
  const now = $derived(needsClock ? nowSecond() : Date.now())
  type Review =
    | { kind: 'inactive' }
    | { kind: 'waiting'; digest: string; timer: ReturnType<typeof setTimeout> }
    | { kind: 'ready'; digest: string }
    | { kind: 'holding'; digest: string; started: number; progress: number; frame: number }
  let review = $state<Review>({ kind: 'inactive' })
  const ready = $derived(review.kind === 'ready' || review.kind === 'holding')
  const held = $derived(review.kind === 'holding' ? review.progress : 0)
  let rejectButton = $state<HTMLButtonElement>()
  /** This window read the device's state once already. */
  let offered = false
  /** The deadline passed here, and the daemon was asked once. */
  let lapsed = false

  const APPROVE_DELAY_MS = 1200
  const HOLD_MS = 1000
  const inset = window.dmsg.platform === 'darwin'

  /** A request seen for the first time or changed is reviewed afresh: Approve waits again, and a hold under way stops. */
  function arm() {
    resetReview()
    const digest = request?.digest
    if (!digest) return
    lapsed = false
    review = { kind: 'waiting', digest, timer: 0 }
    const waiting = review
    waiting.timer = setTimeout(() => {
      if (review === waiting && alive && status?.state === 'unlocked' && request?.digest === digest)
        review = { kind: 'ready', digest }
    }, APPROVE_DELAY_MS)
  }

  function resetReview() {
    if (review.kind === 'waiting') clearTimeout(review.timer)
    if (review.kind === 'holding') cancelAnimationFrame(review.frame)
    review = { kind: 'inactive' }
  }

  async function load() {
    const at = revision
    const target = id
    if (!alive || status?.state !== 'unlocked') return
    try {
      const next: any = await call('approval/show', { id: target })
      if (!valid(at, target)) return
      const changed = next?.digest !== request?.digest || !!readError
      const first = !request
      const before = request?.state
      request = next
      readError = next ? '' : t('noResults')
      if (changed) arm()
      // A pending execution that settled no longer shows its old notice;
      // a failure's reason is rendered with the outcome below.
      if (before === 'executing' && next?.state !== 'executing') error = ''
      if (first && next?.state === 'awaiting_user') {
        await tick()
        rejectButton?.focus()
      }
      void loadReadiness()
      if (first && next?.type === 'wallet') {
        if (next.detail?.wallet) void call<any>('wallet/assets', { wallet: next.detail.wallet }).then((r) => { if (valid(at, target)) walletAssets = r.assets }, () => undefined)
      }
      void loadQueue()
      // An agent's request, a grant to an agent or its credential names Agent IDs.
      if (first && (String(next?.source).startsWith('agent:') || ['delegation', 'grant'].includes(next?.type))) void loadAgents()
    } catch (e) {
      if (!valid(at, target)) return
      // Locked: nothing of the request stays on screen.
      if (code(e) === 'LOCKED') request = null
      readError = errorText(e)
      resetReview()
    }
  }

  const reload = single(load)
  $effect(() => {
    const isUnlocked = status?.state === 'unlocked'
    const account = status?.account
    const session = status?.session
    const target = isUnlocked && isNoticeHash(id) ? { kind: 'approval' as const, id } : null
    if (isUnlocked && account && session) {
      void window.dmsg.notificationActive({ account, session, target }).catch(() => {})
    } else {
      void window.dmsg.notificationActive(null).catch(() => {})
    }
  })

  /** Whether signing can happen now: the request's purpose, this device's approval right, the policy and the login. */
  const loadReadiness = single(async () => {
    const at = revision
    const current = request
    if (!valid(at)) return
    const signs = current?.type === 'attest' || (current?.type === 'connect' && ['signDocument', 'signAction'].includes(current?.detail?.method))
    const next = signs && current?.state === 'awaiting_user' ? await call('attest/readiness', { id }).catch(() => null) : null
    if (!valid(at) || request?.digest !== current?.digest || request?.state !== current?.state) return
    readiness = next
    walletReadiness = null
    if (current?.type === 'wallet' && current.detail?.action !== 'cosign' && current.state === 'awaiting_user') {
      const result = await call('wallet/readiness').catch(() => ({ blockers: ['WALLET_REGISTRATION_UNAVAILABLE'] }))
      if (valid(at) && request?.digest === current.digest && request?.state === 'awaiting_user') walletReadiness = result
    }
  })

  /** Queue navigation needs only IDs, not every request's private detail. */
  const loadQueue = single(async () => {
    const at = revision
    if (!valid(at)) return
    const ids: string[] = await call('approval/list', { ids_only: true }).catch(() => [])
    if (valid(at)) queue = ids.filter((next) => next !== id)
  })

  async function loadAgents() {
    const at = revision
    const hosted: any = await call('agent/ids').catch(() => null)
    if (valid(at)) agents = Object.fromEntries((hosted?.agents ?? []).map((a: any) => [a.agent_id, a.label]))
  }

  /** The device's state: locked, the request goes from the window; unlocked again, it comes back. */
  const refreshStatus = single(async () => {
    const at = revision
    const next = await call('daemon/status').catch(() => null)
    if (!alive || at !== revision) return
    status = next
    const opening = !offered
    offered = true
    if (status && status.state !== 'unlocked') {
      request = null
      readError = ''
      readiness = null
      walletReadiness = null
      resetReview()
      // Opened while locked: ask for the fast unlock once, as the main
      // window does; a lock while it is open asks nothing.
      if (opening && status.state === 'locked' && status.fast_presence) void unlockHere()
    } else if (status && !request) {
      error = ''
      await reload()
    }
  })

  let unlocking = $state(false)
  async function unlockHere() {
    if (unlocking) return
    const session = status?.session
    unlocking = true
    error = ''
    try {
      await call('session/unlock', { fast: true })
    } catch (e) {
      if (!showUnlockRecovery(e, session) && code(e) !== 'FORBIDDEN') error = errorText(e)
    } finally {
      unlocking = false
    }
  }

  const showMain = (route: string) => bridge(() => window.dmsg.showMain(route)).catch((e) => (error = errorText(e)))

  /** Decide exactly what is shown: the digest of this view goes with the answer. */
  async function decide(approve: boolean) {
    if (busy || !request || readError || request.state !== 'awaiting_user' || request.expires_at <= Date.now()) return
    const run: Work = { kind: approve ? 'approve' : 'reject' }
    work = run
    const at = ++revision
    const shown = request
    stopHold()
    error = ''
    try {
      const next = await bridge(() => window.dmsg.decide(shown.id, shown.digest, approve, approve && needsPassword ? ownerPassword : undefined))
      if (!valid(at)) return
      revision += 1
      request = next
      completion = 'decided'
      void loadQueue()
    } catch (e) {
      if (!valid(at)) return
      revision += 1
      const label = reasonLabels[code(e)]
      error = label ? t(label) : errorText(e)
      await reload()
    } finally {
      if (work === run) work = { kind: 'idle' }
    }
  }

  // Decided here and nothing else is waiting: the window has done its work.
  // An outcome that needs reading stays; so does a window the person goes on using.
  $effect(() => {
    if (completion !== 'decided' || busy || queue.length || !['done', 'rejected'].includes(request?.state)) return
    const stay = () => (completion = 'staying')
    const timer = setTimeout(() => void window.dmsg.closeApproval(), 2000)
    window.addEventListener('pointerdown', stay)
    window.addEventListener('keydown', stay)
    return () => {
      clearTimeout(timer)
      window.removeEventListener('pointerdown', stay)
      window.removeEventListener('keydown', stay)
    }
  })

  /** A web checkout is quoted here first, so the amount approved is the amount shown. */
  async function quote() {
    if (busy || !request) return
    const run: Work = { kind: 'quote' }
    work = run
    const at = ++revision
    const target = request.id
    error = ''
    try {
      const next = await call('approval/quote', { id: target, selection: selection.trim() })
      if (!valid(at)) return
      revision += 1
      request = next
      arm()
    } catch (e) {
      if (valid(at)) error = errorText(e)
    } finally {
      if (work === run) work = { kind: 'idle' }
    }
  }

  /** Compare a file the person has with the digest to sign; what is approved stays the same. */
  async function checkFile() {
    if (busy || !request) return
    const run: Work = { kind: 'check-file' }
    work = run
    const at = ++revision
    const target = request.id
    error = ''
    try {
      const checked = await bridge(() => window.dmsg.checkFile(target))
      if (!valid(at)) return
      revision += 1
      if (checked) request = checked
    } catch (e) {
      if (valid(at)) error = errorText(e)
    } finally {
      if (work === run) work = { kind: 'idle' }
    }
  }

  /** Turn on formal approval for this device: its own request, decided here first. */
  async function enableFormal() {
    try {
      const created: any = await call('device/formal_approve', { enable: true })
      location.hash = `/approval/${created.id}`
    } catch (e) {
      error = errorText(e)
    }
  }

  function startHold() {
    if (!canApprove || review.kind !== 'ready') return
    review = { kind: 'holding', digest: review.digest, started: performance.now(), progress: 0, frame: 0 }
    const holding = review
    const step = (time: number) => {
      if (review !== holding) return
      holding.progress = Math.min(1, (time - holding.started) / HOLD_MS)
      if (holding.progress < 1) {
        holding.frame = requestAnimationFrame(step)
        return
      }
      review = { kind: 'ready', digest: holding.digest }
      if (canApprove) void decide(true)
    }
    holding.frame = requestAnimationFrame(step)
  }

  function stopHold() {
    if (review.kind !== 'holding') return
    cancelAnimationFrame(review.frame)
    review = { kind: 'ready', digest: review.digest }
  }

  function holdKey(event: KeyboardEvent, down: boolean) {
    if (event.key !== ' ' && event.key !== 'Enter') return
    event.preventDefault()
    if (!down) stopHold()
    else if (!event.repeat) startHold()
  }

  /** Back in front, the request is reviewed afresh: a click meant for another window does not approve. */
  const refocus = () => {
    if (request?.state === 'awaiting_user') {
      arm()
      void loadReadiness()
    }
  }

  onMount(() => {
    void refreshStatus().then(async () => {
      if (request?.detail?.method === 'checkout' && request.detail.content?.method === 'Cash') {
        const at = revision
        const next = await call('plan/assets').catch(() => [])
        if (valid(at)) {
          assets = next
          if (assets.length) selection = assets[0].ledger
        }
      }
    })
    const offs = [onChange(['approval/changed'], reload), onChange(['session/changed'], () => {
      revision += 1; work = { kind: 'idle' }
      request = readiness = walletReadiness = null
      queue = []; assets = []; walletAssets = []; agents = {}
      completion = 'undecided'
      resetReview()
      void refreshStatus()
    })]
    window.addEventListener('focus', refocus)
    return () => {
      alive = false; revision += 1; work = { kind: 'idle' }
      void window.dmsg.notificationActive(null).catch(() => {})
      for (const off of offs) off()
      resetReview()
      window.removeEventListener('focus', refocus)
    }
  })

  const locked = $derived(!!status && status.state !== 'unlocked')
  const d = $derived(request?.detail ?? {})
  /** The purposes a hardware policy names, as read. */
  const purposeNames = (list?: string[]) =>
    list?.length ? list.map((p) => (hardwarePurposeLabels[p] ? t(hardwarePurposeLabels[p]) : p)).join(', ') : t('nothingRequired')
  const s = $derived(statementOf(request))
  const rendered = $derived(renderedAction(request))
  /** Terms of a checkout: a web checkout's quote, or this device's own. */
  const terms = $derived(request?.type === 'connect' ? d.checkout : request?.type === 'checkout' ? request.detail : null)
  const checkoutTotal = $derived(terms?.terms?.method === 'Cash' ? cashTotal(terms.terms) : null)
  const unquoted = $derived(request?.type === 'connect' && d.method === 'checkout' && !d.checkout)

  /** The catalog names a storage pack's size; read once a checkout shows. */
  let catalog = $state<any>(null)
  $effect(() => {
    if (request?.type === 'checkout' && !catalog)
      untrack(() => {
        call('plan/catalog').then(
          (read) => (catalog = read),
          () => undefined
        )
      })
  })

  /** What a checkout buys, for people. */
  function bought(view: any) {
    const sku = skuOf(String(view.sku ?? ''), catalog)
    if (sku.kind === 'upgrade') return t('upgradeTo', { plan: sku.plan ?? '' })
    if (sku.kind === 'storage') return sku.bytes != null ? t('storagePackOf', { size: storageSize(sku.bytes) }) : t('storagePack')
    return sku.plan ?? String(view.sku ?? '')
  }

  /** What to know before paying: when a renewal starts, what an upgrade or a pack covers, what a stake commits. */
  function checkoutNotes(view: any): string {
    const sku = skuOf(String(view.sku ?? ''), catalog)
    const notes: string[] = []
    if (sku.kind === 'upgrade') notes.push(t('approvalUpgradeNote', { time: when(view.expires_at_ms) }))
    else if (sku.kind === 'storage') notes.push(t('approvalStorageNote', { time: when(view.expires_at_ms) }))
    else if (view.created_at_ms != null && view.starts_at_ms > view.created_at_ms + 60_000) notes.push(t('approvalRenewalNote', { time: when(view.starts_at_ms) }))
    if (view.terms?.method === 'Panda') notes.push(t('approvalPandaNote', { time: when(view.terms.committed_until_ms) }))
    return notes.join(' ')
  }
  const waiting = $derived(request?.state === 'awaiting_user')
  const left = $derived(request?.expires_at ? Math.max(0, request.expires_at - now) : null)
  const expired = $derived(left === 0)
  /** How long the request had from its creation, for the bar of the time left. */
  const lifetime = $derived(Math.max(1, (request?.expires_at ?? 0) - (request?.created_at ?? (request?.expires_at ?? 0) - 600_000)))
  const hold = $derived(holdToApprove(request))
  const blockers = $derived<string[]>([...(readiness?.blockers ?? []), ...(request?.type === 'wallet' && request?.detail?.action !== 'cosign' ? (walletReadiness?.blockers ?? ['WALLET_REGISTRATION_UNAVAILABLE']) : []), ...(request?.type === 'wallet' && request?.detail?.proposal && !knownIntent(request.detail.proposal.intent) ? ['WALLET_UNSUPPORTED_INTENT'] : [])])
  const canApprove = $derived((!needsPassword || !!ownerPassword) && waiting && ready && !busy && !readError && !unquoted && !expired && !blockers.length)
  const trail = $derived(trailOf(request, agents))
  const kind = $derived(kindOf(request))
  const steps = $derived(stepsOf(request, approving))
  const lang = $derived(locale())

  // The deadline passed while the window was open: the daemon says it expired.
  $effect(() => {
    if (waiting && expired && !lapsed) {
      lapsed = true
      resetReview()
      void reload()
    }
  })

  const title = $derived.by(() => {
    if (!request) return ''
    const found = titleOf(request)
    return found.detail ? `${t(found.label)}: ${found.detail}` : t(found.label)
  })

  /** An account security change for people; unknown changes show as they are. */
  const change = (name: string): string => (changeLabels[name] ? t(changeLabels[name]) : name)
  const purpose = (name: string): string => (purposeLabels[name] ? t(purposeLabels[name]) : name)
  const purposes = (names?: string[]) => (names ?? []).map(purpose).join(', ')
  const reason = (codeName: string): string => codeName.startsWith('WALLET_') ? (codeName==='WALLET_UNSUPPORTED_INTENT' ? w('unsupported') : w(codeName)) : (reasonLabels[codeName] ? t(reasonLabels[codeName]) : `${t('error')}: ${codeName}`)
  const authPurposes: Record<string, Label> = { Login: 'authLogin', Link: 'authLink', Reauthenticate: 'authReauthenticate' }
  const method = (name?: string) => (name === 'Cash' ? t('methodCash') : name === 'Panda' ? t('methodPanda') : String(name ?? ''))

  /** Who asks: the web application, the agent, the terminal or this device's main window. */
  const who = $derived(
    request?.type === 'connect' ? { name: String(d.app_id ?? ''), detail: String(d.origin ?? '') } : { name: trail[0]?.name ?? '', detail: t(trail[0]?.role ?? 'sourceOther') }
  )

  /** A web page asks this device to vouch that the account approved the page's session. */
  const authenticating = $derived(request?.type === 'connect' && d.method === 'authenticate')

  const section = $derived<Label>(request?.type === 'vault_backup' ? 'review' : String(request?.type).startsWith('secret_') ? 'secretUses' : s || authenticating ? 'youSign' : kind === 'kindPayment' ? 'youPay' : 'youChange')

  /** What approving does, in plain words; the last lines say what cannot be undone. */
  const after = $derived.by((): [string, boolean][] => {
    if (!request || request.detail === null) return []
    if (s)
      return [
        [t('afterSign'), false],
        [request.type === 'connect' ? t('afterSignWeb', { origin: String(d.origin ?? '') }) : t('afterSignRecord'), false],
        [t('afterNoUndoSign'), true]
      ]
    const pay: [string, boolean] = [t('afterPay'), false]
    const final: [string, boolean] = [t('afterNoUndoPay'), true]
    switch (request.type) {
      case 'connect':
        if (authenticating) return [[t('afterAuthenticate', { origin: String(d.origin ?? '') }), false]]
        return d.method === 'checkout' ? [pay, final] : []
      case 'checkout':
        return [pay, final]
      case 'handle':
        if (d.total) return [pay, final]
        return d.action === 'Transfer' ? [[t('afterName'), false], [t('afterNoUndoName'), true]] : [[t('afterName'), false]]
      case 'delegation':
        return d.kind?.type === 'revoke'
          ? [
              [t('afterRevokeGrant'), false],
              [t('delegationWarn'), true]
            ]
          : [[t('afterGrant'), false]]
      case 'principal':
        return [[t('afterController'), false]]
      case 'grant':
        return [[t('afterCapabilityGrant'), false]]
      case 'account': {
        if (d.change === 'recovery_policy') return [[t(d.enabled ? 'recoveryOnHint' : 'recoveryOffHint'), true], [t('recoveryUpdating'), false]]
        if (d.change === 'pq_recovery_policy') {
          const notes: [string, boolean][] = []
          if (d.takeover_authority_warning) notes.push([t('pqTakeoverAuthorityWarning'), true])
          if (d.pq_unlock_history_exposure_warning) notes.push([t('pqUnlockWarning'), true])
          notes.push([t('recoveryUpdating'), false])
          return notes
        }
        const line = ({
          bind_login: t('afterBindLogin'),
          remove_login: t('afterRemoveLogin'),
          policy: t('afterPolicy'),
          recovery_delay: t('afterRecoveryDelay'),
          dispute_recovery: t('afterDispute')
        } as Record<string, string>)[d.change]
        return line ? [[line, false]] : []
      }
      case 'device_capabilities':
        return [[t('afterCapabilities'), false]]
      case 'device_pair':
        return [
          [t('afterPairDevice'), true],
          [t('afterRotate'), false]
        ]
      case 'device_revoke':
        return [
          [t('afterRevokeDevice'), false],
          [t('afterRotate'), false],
          [t('afterCopies'), true]
        ]
      case 'approval_key':
        return [[t('afterApprovalKey'), false]]
      case 'approval_key_retire':
        return [[t('afterRetireApprovalKey'), true]]
      case 'hardware_policy':
        return d.purposes?.length
          ? [
              [t('afterRequireKeys'), false],
              ...(d.without_keys?.length ? [[t('afterWithoutKeys', { n: d.without_keys.length }), true] as [string, boolean]] : []),
              [t('afterRecoveryStill'), true]
            ]
          : [[t('afterStopRequiring'), true]]
      case 'wallet':
        if (d.action === 'create') return [[t('twAfterCreate'), false], final]
        if (d.action === 'join')
          return [[t('twAfterJoin'), false], ...(d.exclusive || d.replaces?.length ? [[t('twAfterTakeover'), true] as [string, boolean]] : [])]
        if (d.action === 'unbind') return [[t('twAfterUnbind'), true]]
        if (d.action === 'cosign') return d.collect_only ? [[w('collectOnlyAfter'), false]] : [[t('twAfterCosign'), false], final]
        return [[t('twAfterDecide'), false]]
      default:
        return []
    }
  })

  /** Where the person can fix what stops a signature. */
  const fixes: Record<string, { label: Label; run: () => unknown }> = {
    AUTH_REQUIRED: { label: 'loginInMain', run: () => showMain('/login') },
    FORMAL_APPROVE: { label: 'enableFormalHere', run: enableFormal },
    FROZEN: { label: 'openSecurity', run: () => showMain('/settings/security') },
    PURPOSE: { label: 'openSecurity', run: () => showMain('/settings/security') },
    QUOTA: { label: 'openPlan', run: () => showMain('/plan') }
  }

  const clock = (ms: number) => {
    const seconds = Math.ceil(ms / 1000)
    return seconds >= 6000 ? when(request?.expires_at) : `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`
  }
</script>

{#snippet failedRead()}
  <Notice tone="danger" testid="approval-read-error">{readError}
    {#snippet action()}<button class={buttonClass('secondary', 'sm')} onclick={reload}>{t('retry')}</button>{/snippet}
  </Notice>
{/snippet}

{#snippet grouped(value: string)}<bdi dir="ltr">{#each idChunks(value) as part, i}<span class={i ? 'ms-[0.4ch]' : undefined}>{part}</span>{/each}</bdi>{/snippet}

{#snippet row(label: string, value: string, options: { mono?: boolean; multiline?: boolean; testid?: string } = {})}
  <dt class="text-faint">{label}</dt>
  <dd class={cn('min-w-0 [overflow-wrap:anywhere] text-ink-2', options.mono && 'font-mono text-code leading-5', options.multiline && 'whitespace-pre-wrap')} data-testid={options.testid}>{#if options.mono}{@render grouped(value)}{:else}{value}{/if}</dd>
{/snippet}

{#snippet nameRows()}
  {@render row(t('names'), `@${d.name ?? ''}`)}
  {@render row(t('nameAction'), nameActionLabels[d.action] ? t(nameActionLabels[d.action]) : String(d.action ?? ''), { testid: 'approval-name-action' })}
  {@render row(callerLabels[d.caller_role] ? t(callerLabels[d.caller_role]) : t('payer'), String(d.caller ?? ''), { mono: true })}
  {#if d.from}{@render row(t('fromAccount'), d.from, { mono: true })}{/if}
  {#if d.to}{@render row(t('toAccount'), d.to, { mono: true, testid: 'approval-name-to' })}{/if}
  {#if d.total}
    {@render row(t('price'), `${units(d.total, 8)} PANDA`)}
    {@render row(t('networkFee'), `${units(d.fee ?? '0', 8)} PANDA`)}
    {@render row(t('atMost'), `${units(d.most ?? d.total, 8)} PANDA`)}
  {/if}
  {#if d.action === 'Transfer'}
    {@render row(t('note'), t('approvalTransferNote'), { testid: 'approval-note' })}
  {:else if d.action === 'AcceptTransfer'}
    {@render row(t('note'), t('approvalAcceptNote'), { testid: 'approval-note' })}
  {/if}
{/snippet}

{#snippet field(f: any)}
  <dt class="text-faint">{pickLabel(f.label, lang)}</dt>
  <dd class={cn('min-w-0 [overflow-wrap:anywhere] text-ink-2', ['hash', 'principal', 'artifact'].includes(f.value?.type) && 'font-mono text-code leading-5', f.value?.multiline && 'whitespace-pre-wrap')}>
    {#if f.value?.type === 'record'}
      <dl class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 border-s border-line ps-2.5">
        {#each f.value.fields as inner (inner.name)}{@render field(inner)}{/each}
      </dl>
    {:else if ['hash', 'principal', 'artifact'].includes(f.value?.type)}
      {@render grouped(actionValue(f.value, lang))}
    {:else}
      {actionValue(f.value, lang)}
    {/if}
  </dd>
{/snippet}

<div class="flex h-screen flex-col overflow-hidden bg-surface text-body text-ink">
  {#if inset}
    <div class="h-9 shrink-0 border-b border-line bg-paper-dim text-center text-callout leading-9 text-muted [-webkit-app-region:drag]">{t('approvalWindow')}</div>
  {/if}
  {#if locked}
    <div class="grid flex-1 place-items-center p-6" data-testid="approval-locked">
      <div class="grid max-w-xs justify-items-center gap-3 text-center">
        <span class="grid size-12 place-items-center rounded-2xl border border-line bg-paper text-faint [&_svg]:size-6"><Icon name="lock" /></span>
        <p class="text-body text-muted">{t('approvalLocked')}</p>
        {#if status?.state === 'locked' && status.fast_unlock}
          <UnlockRecovery session={status.session} />
          <button class={buttonClass('primary')} disabled={unlocking} aria-busy={unlocking} onclick={unlockHere} data-testid="approval-unlock">
            <Icon name={unlocking ? 'pending' : 'unlock'} class={unlocking ? 'motion-safe:animate-spin' : ''} />{t(unlocking ? 'unlocking' : status.fast_presence === 'biometrics' ? 'touchIdUnlock' : 'fastUnlock')}
          </button>
        {/if}
        <button class={buttonClass('ghost', 'sm')} onclick={() => showMain(status?.state === 'locked' && status.fast_unlock ? '/approvals' : '/login')} data-testid="approval-main">
          {t('openMainToUnlock')}
        </button>
        {#if error}<Notice failure={error} tone="danger">{error}</Notice>{/if}
      </div>
    </div>
  {:else if !request}
    <div class="p-5">{#if readError}{@render failedRead()}{:else}<p class="text-muted" role="status">{t('loading')}</p>{/if}</div>
  {:else}
    <div class="min-h-0 flex-1 overflow-y-auto px-5 pt-4 pb-5">
      <div class="flex flex-wrap items-center gap-2">
        <span class="inline-flex min-h-6 min-w-0 items-center gap-1.5 rounded-md bg-gem-pale px-2 py-0.5 text-callout font-semibold text-gem [overflow-wrap:anywhere]">
          <i class="size-[7px] shrink-0 rotate-45 rounded-[1px] bg-current"></i>{t(kind)}
        </span>
        {#if request.risk === 'high'}<span class="inline-flex min-h-6 items-center rounded-md bg-warn-pale px-2 py-0.5 text-callout font-medium text-warn" data-testid="approval-risk">{t('highRisk')}</span>{/if}
        {#if queue.length}<span class="text-callout text-muted" data-testid="approval-queue">{t('moreWaiting', { n: queue.length })}</span>{/if}
        {#if waiting && left !== null}
          <span class={cn('ms-auto inline-flex items-center gap-1.5 text-callout tabular-nums', left <= 60_000 ? 'text-warn' : 'text-faint')}>
            <Icon name="time" class="size-3.5" />{expired ? stateLabel('expired') : t('expiresIn', { time: clock(left) })}
          </span>
        {/if}
      </div>
      <h1 class="mt-3 text-title-1 leading-tight font-[650] tracking-[-0.025em] text-balance" data-testid="approval-title">{title}</h1>
      <div class="mt-2.5 flex min-w-0 items-center gap-2.5">
        <span class="grid size-9 shrink-0 place-items-center rounded-[10px] bg-pale text-title-3 font-semibold text-forest">{(who.name || '?').slice(0, 1).toUpperCase()}</span>
        <div class="min-w-0">
          <b class="block truncate text-title-3 font-semibold">{who.name}</b>
          <span class={cn('block truncate text-callout text-muted', request.type === 'connect' && 'font-mono')} data-testid={request.type === 'connect' ? 'approval-origin' : undefined}>{who.detail}</span>
        </div>
      </div>

      <ol class="mt-4 grid auto-cols-fr grid-flow-col rounded-xl border border-line bg-paper px-1.5 pt-3 pb-2.5" aria-label={t('from')}>
        {#each trail as hop, i (i)}
          <li class="relative grid min-w-0 justify-items-center gap-0.5 px-0.5 text-center">
            {#if i > 0}
              <span
                class={cn('absolute top-3.5 end-[calc(50%+17px)] w-[calc(100%-34px)] border-t-[1.5px] border-edge', hop.relayed && 'border-dashed')}
                aria-hidden="true"
              ></span>
            {/if}
            <span
              class={cn(
                'mb-1 grid size-7 place-items-center rounded-full border',
                i === trail.length - 1 ? 'border-forest bg-forest text-on-forest' : 'border-edge-soft bg-surface text-ink-2'
              )}><Icon name={hop.icon} class="size-3.5" /></span
            >
            <!-- Host names break only after a dot. -->
            <b class="max-w-full text-caption leading-tight font-semibold break-words"
              >{#if hop.name}{#each hop.name.split(/(?<=\.)/) as part, j (j)}{part}<wbr />{/each}{:else}{t(hop.role)}{/if}</b
            >
            {#if hop.name}<small class="text-caption leading-tight text-faint">{t(hop.role)}</small>{/if}
          </li>
        {/each}
      </ol>
      {#if request.type === 'connect'}
        <p class="mt-2 flex gap-1.5 text-callout text-muted" data-testid="approval-relayed"><Icon name="info" class="mt-0.5 size-3.5 text-faint" />{t('relayed')}</p>
      {/if}

      {#if waiting && request.error}
        <div class="mt-4 flex items-start gap-2 rounded-xl bg-warn-pale p-3 text-body" data-testid="approval-last-error">
          <Icon name="warning" class="mt-0.5 size-[15px] shrink-0 text-warn" />
          <div class="min-w-0 flex-1">
            <p>{t('notRunYet')} {reason(request.error)}</p>
            {#if request.error === 'AUTH_REQUIRED'}
              <button class={cn(buttonClass('secondary', 'sm'), 'mt-2')} onclick={() => showMain('/login')}>{t('loginInMain')}</button>
            {/if}
          </div>
        </div>
      {/if}

      {#if waiting && (blockers.length || readiness?.warnings?.length)}
        <ul class="mt-4 grid gap-2 rounded-xl border border-warn/35 bg-warn-pale p-3 text-body" data-testid="approval-blockers">
          {#each [...blockers, ...(readiness?.warnings ?? [])] as blocker (blocker)}
            <li class="flex flex-wrap items-center gap-2">
              <Icon name="warning" class="size-[15px] text-warn" />
              <span class="min-w-0 flex-1">{reason(blocker)}</span>
              {#if fixes[blocker]}<button class={buttonClass('subtle', 'xs')} onclick={fixes[blocker].run}>{t(fixes[blocker].label)}</button>{/if}
            </li>
          {/each}
        </ul>
        {#if walletReadiness?.blockers?.length}
          <button class={cn(buttonClass('secondary', 'sm'), 'mt-2')} onclick={loadReadiness} data-testid="approval-wallet-retry">{w('retry')}</button>
        {/if}
      {/if}

      <section class="mt-5">
        <h2 class="mb-2 text-callout font-semibold tracking-[0.03em] text-muted">{t(section)}</h2>
        {#if request.detail === null}
          <p class="rounded-xl border border-line bg-paper px-4 py-3.5 text-body text-muted" data-testid="approval-detail-unavailable">{t('approvalDetailUnavailable')}</p>
        {:else if request.type.startsWith('secret_')}
          <SecretReview {request} />
        {:else if s}
          <div class="rounded-xl border border-line bg-paper px-4 py-3.5">
            <div class="font-mono text-code text-faint">{s.profile}{s.subject ? ` · ${s.subject}` : ''}</div>
            {#if s.content?.text}<p class="mt-1.5 text-title-3 leading-normal whitespace-pre-wrap select-text [overflow-wrap:anywhere]" data-testid="approval-text">{s.content.text}</p>{/if}
            {#if s.content?.sha256}
              <p class="mt-1.5 font-mono text-code break-all text-ink-2">sha256 {s.content.sha256}</p>
              {#if d.file}
                <p class="mt-1.5 flex flex-wrap items-center gap-x-1.5 text-callout text-ink-2" data-testid="approval-file">
                  <Icon name={d.file.library ? 'folder' : 'file'} class="size-3.5 text-faint" /><b class="font-medium">{d.file.name}</b>
                  <span class="text-faint">{size(d.file.size)} · {d.file.library ? t('fromLibrary') : d.file.path}</span>
                </p>
                <p class={cn('mt-1 text-callout', d.file_checked ? 'text-ok' : 'text-warn')}>{d.file_checked ? t('fileChecked') : t('fileChanged')}</p>
              {:else if request.file_check}
                <p class={cn('mt-1.5 text-callout', request.file_check.matches ? 'text-ok' : 'text-danger')} data-testid="approval-file-check">
                  {request.file_check.matches ? t('fileMatches', { name: request.file_check.name }) : t('fileDiffers', { name: request.file_check.name })}
                </p>
              {:else}
                <p class="mt-1.5 text-callout text-warn">{t('digestOnly')}</p>
              {/if}
              {#if waiting && !d.file}
                <button class={cn(buttonClass('secondary', 'sm'), 'mt-2')} disabled={busy} onclick={checkFile} data-testid="approval-check-file">
                  <Icon name="file" />{t('compareFile')}
                </button>
              {/if}
            {/if}
            {#if s.profile === 'app_action'}
              {#if rendered}
                <p class="mt-1.5 text-title-3 font-semibold" data-testid="approval-command">{pickLabel(rendered.title, lang)}</p>
                <dl class="mt-2 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1.5 text-body" data-testid="approval-fields">
                  {@render row(t('application'), s.content.app_id, { testid: 'approval-app' })}
                  {#each rendered.fields as f (f.name)}{@render field(f)}{/each}
                  {#each rendered.files as f, i (i)}{@render row(t('file'), `${f.name} · r${f.revision} · ${size(f.size)} · sha256 ${f.sha256}`, { mono: true })}{/each}
                </dl>
                <p class="mt-2 text-callout text-warn">{t('appActionWarn')}</p>
              {:else}
                <dl class="mt-2 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1.5 text-body">
                  {@render row(t('application'), s.content.app_id, { testid: 'approval-app' })}
                  {@render row(t('command'), s.content.command, { testid: 'approval-command' })}
                  {#each s.content.args as arg (arg.name)}{@render row(arg.name, arg.value, { mono: true })}{/each}
                </dl>
                <p class="mt-2 text-callout text-warn" data-testid="approval-unrendered">{t('actionUnrendered')}</p>
              {/if}
            {/if}
          </div>
          <dl class="mt-3 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1.5 text-body">
            {@render row(t('issuer'), s.issuer, { mono: true })}
            {#if request.type === 'connect'}{@render row(t('account'), d.account, { mono: true })}{/if}
            {#if d.origin && request.type === 'attest'}{@render row(t('origin'), d.origin)}{/if}
            {#if d.purpose ?? readiness?.purpose}{@render row(t('purpose'), purpose(d.purpose ?? readiness?.purpose))}{/if}
            {#if s.content?.content_type}{@render row(t('contentType'), s.content.content_type, { mono: true })}{/if}
            {#if s.content?.location}{@render row(t('location'), s.content.location, { mono: true })}{/if}
            {#if s.issued_at}{@render row(t('issuedAt'), when(s.issued_at * 1000))}{/if}
            {#if readiness?.usage}{@render row(t('usage'), t('usageLeft', { n: readiness.usage.remaining, time: when(readiness.usage.read_at) }))}{/if}
          </dl>
        {:else if terms || (request.type === 'handle' && d.total) || unquoted}
          <div class="rounded-xl border border-line bg-paper px-4 py-3.5">
            {#if terms?.terms?.method === 'Cash'}
              <div class="text-callout text-muted">{t(checkoutTotal === null ? 'price' : 'planTotalDebit')}</div>
              <div class="text-title-1 leading-tight font-[650] tracking-[-0.03em] tabular-nums" data-testid={checkoutTotal === null ? 'approval-amount' : 'approval-total'}>
                {units(checkoutTotal?.toString() ?? terms.terms.amount, terms.terms.decimals)} {terms.terms.asset}
              </div>
            {:else if terms?.terms}
              <div class="text-title-1 leading-tight font-[650] tracking-[-0.03em] tabular-nums" data-testid="approval-amount">
                {units(terms.terms.required_stake_e8s, 8)} PANDA
              </div>
              <div class="mt-0.5 text-callout text-muted">{t('stake')}</div>
            {:else if request.type === 'handle'}
              <div class="text-title-1 leading-tight font-[650] tracking-[-0.03em] tabular-nums" data-testid="approval-amount">{units(d.total, 8)} PANDA</div>
            {:else}
              <div class="text-title-1 leading-tight font-[650] tracking-[-0.03em] tabular-nums">${units(d.content?.amount_usd_micros ?? '0', 6)}</div>
              <div class="mt-0.5 text-callout text-muted">{method(d.content?.method)}</div>
            {/if}
          </div>
          <dl class="mt-3 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1.5 text-body">
            {#if request.type === 'checkout'}
              {@render row(t('plan'), `${bought(terms)} · ${terms.origin}`, { testid: 'approval-sku' })}
              {@render row(t('price') + ' (USD)', `$${units(terms.amount_usd_micros, 6)}`)}
              {@render row(t('serviceTerm'), `${when(terms.starts_at_ms)} – ${when(terms.expires_at_ms)}`, { testid: 'approval-period' })}
              {#if checkoutNotes(terms)}{@render row(t('note'), checkoutNotes(terms), { testid: 'approval-note' })}{/if}
            {:else if request.type === 'connect'}
              {@render row(t('plan'), `${d.content?.product_id} · ${d.content?.sku}`)}
              {@render row(t('price'), `$${units(d.content?.amount_usd_micros ?? '0', 6)} · ${method(d.content?.method)}`)}
            {/if}
            {#if request.type === 'handle'}
              {@render nameRows()}
            {/if}
            {#if terms?.terms?.method === 'Cash'}
              {#if checkoutTotal !== null}{@render row(t('price'), `${units(terms.terms.amount, terms.terms.decimals)} ${terms.terms.asset}`, {testid:'approval-amount'})}{/if}
              {@render row(t('planFeeReserve'), terms.terms.fee_reserve != null ? `${units(terms.terms.fee_reserve, terms.terms.decimals)} ${terms.terms.asset}` : '—')}
              {@render row(t('networkFee'), terms.terms.network_fee != null ? `${units(terms.terms.network_fee, terms.terms.decimals)} ${terms.terms.asset}` : '—', {testid:'approval-network-fee'})}
              {@render row(t('ledger'), terms.terms.ledger, { mono: true })}
              {@render row(t('deadline'), when(terms.terms.funding_deadline_ms))}
            {:else if terms?.terms}
              {@render row(t('neuron'), terms.terms.neuron, { mono: true })}
              {@render row(t('deadline'), when(terms.terms.application_deadline_ms))}
            {/if}
            {#if terms}{@render row(t('payer'), terms.actor, { mono: true })}{/if}
          </dl>
        {:else}
          <dl class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1.5 rounded-xl border border-line bg-paper px-4 py-3.5 text-body">
            {#if authenticating}
              {@render row(t('authPurpose'), authPurposes[d.content?.purpose] ? t(authPurposes[d.content?.purpose]) : String(d.content?.purpose ?? ''), { testid: 'approval-purpose' })}
              {@render row(t('account'), d.account, { mono: true })}
              {@render row(t('authReceiver'), String(d.content?.receiver ?? ''), { mono: true, testid: 'approval-receiver' })}
              {@render row(t('expires'), when(d.content?.expires_at))}
            {:else if request.type === 'account'}
              {@render row(t('change'), change(d.change), { testid: 'approval-change' })}
              {#if d.principal}{@render row(t('loginPrincipal'), d.principal, { mono: true, testid: 'approval-principal' })}{/if}
              {#if d.change === 'policy'}
                {@const was = d.previous}
                {@render row(t('signingPolicy'), `${was ? `${was.frozen ? t('frozen') : t('policyOpen')} → ` : ''}${d.frozen ? t('frozen') : t('policyOpen')}`, { testid: 'approval-policy' })}
                {@render row(t('dailyExecutions'), `${was ? `${was.daily_executions} → ` : ''}${d.daily_executions}`)}
                {@render row(t('purposes'), `${was ? `${purposes(was.allowed_purposes)} → ` : ''}${purposes(d.allowed_purposes)}`)}
              {/if}
              {#if d.change === 'recovery_policy'}{@render row(t('onChainRecovery'), t(d.enabled ? 'on' : 'off'))}{/if}
              {#if d.change === 'pq_recovery_policy'}
                {@render row(t('pqTakeoverEnabled'), t(d.takeover_enabled ? 'on' : 'off'))}
                {@render row(t('pqContentRecovery'), d.content_recovery === 'offline_pq_kit' ? t('pqRecoveryKit') : d.content_recovery === 'vetkd_classic' ? t('pqRecoveryClassic') : t('pqRecoveryNone'))}
                {#if d.offline_kit_id}{@render row('Kit ID', d.offline_kit_id, { mono: true })}{/if}
                {@render row(t('pqLock'), t(d.pq_lock ? 'on' : 'off'))}
              {/if}
              {#if d.delay_ms && d.enabled !== false && d.takeover_enabled !== false}{@render row(t('recoveryDelay'), t('daysCount', { n: Math.round(d.delay_ms / 86_400_000) }))}{/if}
              {#if d.op_id}{@render row(t('recovery'), d.op_id, { mono: true })}{/if}
            {:else if request.type === 'delegation'}
              {#if d.kind?.type === 'grant'}
                {@render row(t('grantee'), agents[d.kind.subject] ? `${agents[d.kind.subject]} · ${d.kind.subject}` : d.kind.subject, { mono: true, testid: 'approval-subject' })}
                {@render row(t('scopeLabel'), d.kind.scopes.join(', '), { mono: true })}
                {@render row(t('audienceLabel'), d.kind.audiences.join(', '), { mono: true })}
                {@render row(t('expires'), when(d.kind.expires_at))}
                {#if d.kind.relationship}{@render row(t('relationship'), d.kind.relationship, { testid: 'approval-relationship' })}{/if}
                {@render row('ID', d.kind.id, { mono: true })}
              {:else}
                {@render row('ID', d.kind?.id ?? '', { mono: true })}
                {#if d.kind?.reason}{@render row(t('revokeReason'), d.kind.reason)}{/if}
              {/if}
            {:else if request.type === 'grant'}
              {@render row(t('grantee'), agents[d.grantee] ? `${agents[d.grantee]} · ${d.grantee}` : d.grantee, { mono: true, testid: 'approval-grantee' })}
              {@render row(t('capabilities'), (d.capabilities ?? []).join('\n'), { mono: true, multiline: true, testid: 'approval-capabilities' })}
              {@render row(t('grantLifetime'), d.days ? t('daysCount', { n: d.days }) : t('untilRevoked'))}
            {:else if request.type === 'principal'}
              {@render row(t('method'), d.change, { testid: 'approval-change' })}
              {#if d.generation}{@render row(t('controllers'), `#${d.generation}${d.name ? ` · ${d.name}` : ''}`)}{/if}
              {#if d.delegation}{@render row(t('ceiling'), d.delegation === 'Unrestricted' ? t('everything') : JSON.stringify(d.delegation), { mono: d.delegation !== 'Unrestricted' })}{/if}
              {#if d.principal_type}{@render row(t('principal'), d.principal_type)}{/if}
              {#if d.invalid_from}{@render row(t('deadline'), when(d.invalid_from))}{/if}
            {:else if request.type === 'device_capabilities'}
              {#if d.device_label}{@render row(t('deviceName'), `${d.device_label}${d.device_platform ? ` · ${d.device_platform}` : ''}`)}{/if}
              {@render row(t('device'), `${d.device_id}${d.this_device ? ` (${t('thisDevice')})` : ''}`, { mono: true })}
              {@render row(t('capabilities'), d.capabilities?.map((c: string) => deviceCapabilityName(c, t)).join('\n') ?? '', { multiline: true })}
            {:else if request.type === 'device_pair'}
              {#if d.code}{@render row(t('joinCode'), d.code, { mono: true, testid: 'approval-join-code' })}{/if}
              {#if d.device_label || d.device_platform}{@render row(t('deviceName'), [d.device_label, d.device_platform].filter(Boolean).join(' · '))}{/if}
              {@render row(t('device'), d.device_id, { mono: true, testid: 'approval-device' })}
              {#if d.principal}{@render row(t('loginPrincipal'), d.principal, { mono: true, testid: 'approval-principal' })}{/if}
              {#if d.replaces}{@render row(t('deviceReplaceTarget'), d.replaces_label ? `${d.replaces_label} · ${d.replaces}` : d.replaces, { mono: !d.replaces_label })}{/if}
              {@render row(t('role'), deviceRoleName(d.role, t))}
              {@render row(t('capabilities'), d.capabilities?.map((c: string) => deviceCapabilityName(c, t)).join('\n') ?? '', { multiline: true })}
            {:else if request.type === 'vault_backup'}
              {@render row(t('vaultBackupItems'), String(d.items))}
              {@render row(t('attachments'), String(d.files))}
              {@render row(t('vaultBackupOmitted'), String(d.omitted))}
              {#if d.wallet}<Notice tone="warn">{t('vaultBackupWallet')}</Notice>{/if}
            {:else if request.type === 'device_transfer'}
              {@render row(t('deviceTransferTo'), d.to_device, { mono: true, testid: 'approval-transfer-device' })}
              {@render row(t('deviceTransferSession'), d.session, { mono: true })}
              {@render row(t('files'), size(d.bytes))}
              {@render row('SHA-256', d.manifest, { mono: true })}
            {:else if request.type === 'device_revoke'}
              {@render row(t('device'), `${d.device_id}${d.this_device ? ` (${t('thisDevice')})` : ''}`, { mono: true })}
            {:else if request.type === 'approval_key' || request.type === 'approval_key_retire'}
              {@render row(t('device'), `${d.device_id}${d.this_device ? ` (${t('thisDevice')})` : ''}`, { mono: true, testid: 'approval-device' })}
              {#if d.key_id}{@render row(t('approvalKey'), d.key_id, { mono: true, testid: 'approval-key-id' })}{/if}
            {:else if request.type === 'hardware_policy'}
              {@render row(t('approvalKeysRequiredFor'), purposeNames(d.purposes), { testid: 'approval-hardware-purposes' })}
              {@render row(t('previously'), purposeNames(d.previous))}
              {#if d.without_keys?.length}
                {@render row(t('devicesWithoutKeys'), d.without_keys.join('\n'), { mono: true, multiline: true, testid: 'approval-without-keys' })}
              {/if}
            {:else if request.type === 'handle'}
              {@render nameRows()}
            {:else if request.type === 'wallet'}
              {@render row(t('twWallet'), `${d.name}${d.wallet ? ` · ${d.wallet}` : ''}`, { testid: 'approval-wallet' })}
              {#if d.action === 'join' && (d.exclusive || d.replaces?.length)}
                {@render row(t('twTakesOver'), d.exclusive ? t('twEveryOtherDevice') : d.replaces.join('\n'), { mono: !d.exclusive, multiline: true, testid: 'approval-wallet-devices' })}
              {:else if d.action === 'unbind'}
                {@render row(t('twUnbindDevices'), (d.devices ?? []).join('\n'), { mono: true, multiline: true, testid: 'approval-wallet-devices' })}
              {:else if d.action === 'create'}
                {@render row(t('price'), `${units(d.price_e8s, 8)} ICP + ${units(d.ledger_fee_e8s, 8)}`, { testid: 'approval-amount' })}
                {@render row(t('twPolicy'), t('twPolicyLine', { approvals: d.policy.approver_threshold, admin: d.policy.admin_threshold, version: d.policy.version }))}
                <div class="col-span-2"><WalletIntent intent={{kind:'set_policy',policy:d.policy}} /></div>
                {#each d.members as m (m.id)}{@render row(w(m.role), `${m.id}${m.label ? ` · ${m.label}` : ''}${m.agent_ids?.length ? ` · ${m.agent_ids.join(', ')}` : ''}`, { mono: true })}{/each}
              {:else if d.proposal}
                <div class="col-span-2" data-testid="approval-proposal">
                  <WalletIntent intent={d.proposal.intent} metadata={walletAssets} before={d.before} />
                </div>
                {@render row(t('twProposal'), `#${d.proposal.id}`)}
                {@render row(t('twMember'), d.proposal.proposer, { mono: true })}
                {#if d.proposal.via_agent}{@render row('Agent ID', d.proposal.via_agent, { mono: true })}{/if}
                {@render row(t('twApprovals'), `${d.proposal.requirement.approvals} · ${w(d.proposal.requirement.admin ? 'Admin' : 'Approver')}`)}
                {@render row(w('delay_ms'), durationText(d.proposal.requirement.delay_ms, locale()))}
                {@render row(t('expires'), when(d.proposal.expires_at))}
                {#if d.plan}
                  {@render row(w('plan'), `#${d.plan.seq} · ${d.plan.chain} · ${d.plan.from}`, { mono: true })}
                  {@render row(w('fee'), amountText(d.plan.fee, intentFeeAsset(d.proposal.intent, walletAssets), w('atomic')), { mono: true })}
                  {#each d.plan.outputs ?? [] as o,i (i)}{@render row(w('recipient'), `${amountText(o.amount, assetInfo(d.proposal.intent.asset ?? intentFeeAsset(d.proposal.intent, walletAssets), walletAssets), w('atomic'))} → ${o.to}`, { mono: true })}{/each}
                  {#if d.plan.change}{@render row(t('twChange'), `${amountText(d.plan.change.amount, intentFeeAsset(d.proposal.intent, walletAssets), w('atomic'))} → ${d.plan.change.to}`, { mono: true })}{/if}
                  {@render row(t('expires'), when(d.plan.expires_at))}
                {/if}
                {#if d.collect_only}{@render row(w('cosigners'), w('collectHint'))}{/if}
                {@render row(t('digest'), d.proposal.digest, { mono: true })}
              {/if}
            {/if}
          </dl>
        {/if}
      </section>

      {#if after.length}
        <section class="mt-5">
          <h2 class="mb-2 text-callout font-semibold tracking-[0.03em] text-muted">{t('afterApproval')}</h2>
          <ul class="grid gap-1.5">
            {#each after as [line, warn], i (i)}
              <li class={cn('grid grid-cols-[16px_minmax(0,1fr)] gap-2 text-body', warn ? 'text-warn' : 'text-ink-2')}>
                <Icon name={warn ? 'warning' : 'info'} class={cn('mt-0.5 size-[15px]', !warn && 'text-faint')} /><span>{line}</span>
              </li>
            {/each}
            {#if request.risk === 'high'}
              <li class="grid grid-cols-[16px_minmax(0,1fr)] gap-2 text-body text-ink-2"><Icon name="security" class="mt-0.5 size-[15px] text-faint" /><span>{t('afterPresence')}</span></li>
            {/if}
          </ul>
        </section>
      {/if}

      <Collapsible class="mt-4 py-1">
        {#snippet title()}<span class="text-callout text-muted">{t('technical')}</span>{/snippet}
        <dl class="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 pb-2 text-callout" data-testid="approval-technical">
          {@render row(t('requestId'), request.id, { mono: true })}
          {@render row(t('digest'), request.digest, { mono: true })}
          {@render row(t('from'), request.source, { mono: true, testid: 'approval-source' })}
          {#if request.type === 'device_pair' || request.type === 'device_capabilities'}
            {#if d.role}{@render row(t('role'), d.role, { mono: true })}{/if}
            {@render row(t('capabilities'), d.capabilities?.join('\n') ?? '', { mono: true, multiline: true })}
          {/if}
          {#if request.type === 'connect' && request.detail !== null}
            {@render row(t('method'), `${d.method} · v${d.app_version}`, { mono: true })}
            {@render row(t('operation'), d.operation_id ?? '', { mono: true })}
            {@render row(t('requested'), when(d.requested_at))}
          {/if}
          {#if s?.profile === 'app_action'}
            {@render row(t('operation'), s.content.operation_id, { mono: true })}
            {@render row(t('expires'), when(s.content.expires_at))}
          {/if}
          {#if request.type === 'delegation' && request.detail !== null}{@render row(t('controllers'), `#${d.generation} · ${d.kind?.id ?? ''}`, { mono: true })}{/if}
          {@render row(t('status'), stateLabel(request.state))}
          {@render row(t('created'), when(request.created_at))}
          {#if request.decided_at}{@render row(t('decided'), `${when(request.decided_at)} · ${request.decided_via}`, { testid: 'approval-decided' })}{/if}
          {#if request.execution}{@render row(t('execution'), request.execution, { mono: true })}{/if}
          {#if request.error}{@render row(t('error'), request.error, { mono: true })}{/if}
          {@render row(t('expires'), when(request.expires_at))}
        </dl>
      </Collapsible>

      {#if unquoted && waiting}
        <div class="mt-4 rounded-xl bg-warn-pale p-3" data-testid="checkout-quote">
          <p class="text-body text-warn">{t('quoteFirst')}</p>
          <div class="mt-2 flex items-center gap-2">
            {#if d.content?.method === 'Cash'}
              <Select bind:value={selection} testid="quote-asset" placeholder={t('choose')} options={assets.map((a) => ({ value: a.ledger, label: a.asset }))} />
            {:else}
              <TextField label={t('neuronHint')} hideLabel class="flex-1" placeholder={t('neuronHint')} bind:value={selection} />
            {/if}
            <button class={buttonClass()} disabled={busy || !selection.trim()} onclick={quote}>{t('quote')}</button>
          </div>
        </div>
      {/if}
      {#if error}<Notice failure={error} tone="danger" testid="approval-error">{error}</Notice>{/if}
    </div>

    <!-- The review and its fixed decision controls keep one clear boundary. -->
    <div class="h-px shrink-0 bg-line" aria-hidden="true"></div>
    <div class="shrink-0 px-5 pt-3.5 pb-4">
      {#if readError}{@render failedRead()}{/if}
      {#if needsPassword && waiting}<SecretInput label={t('localPassword')} bind:value={ownerPassword} disabled={busy} />{/if}
      {#if waiting && !approving}
        {#if left !== null}
          <div class="h-[3px] overflow-hidden rounded-full bg-line" aria-hidden="true">
            <i
              class={cn('block h-full transition-[width] duration-1000 ease-linear', left <= 60_000 ? 'bg-warn' : 'bg-forest')}
              style:width="{Math.min(100, (left / lifetime) * 100)}%"
            ></i>
          </div>
        {/if}
        <div class="mt-3 grid grid-cols-[minmax(0,1fr)_minmax(0,1.4fr)] gap-2.5">
          <button bind:this={rejectButton} class={buttonClass('secondary', 'lg', 'h-auto min-h-10 min-w-0 whitespace-normal py-2 [overflow-wrap:anywhere]')} disabled={busy || !!readError || expired} data-testid="reject" onclick={() => decide(false)}>
            {t('reject')}
          </button>
          <button
            class={buttonClass('primary', 'lg', 'h-auto min-h-10 min-w-0 whitespace-normal py-2 [overflow-wrap:anywhere] overflow-hidden disabled:border-transparent disabled:bg-forest/45 disabled:opacity-100')}
            disabled={!canApprove}
            data-testid="approve"
            onclick={() => !hold && decide(true)}
            onpointerdown={(event) => hold && (event.preventDefault(), startHold())}
            onpointerup={stopHold}
            onpointerleave={stopHold}
            onpointercancel={stopHold}
            onkeydown={(event) => hold && holdKey(event, true)}
            onkeyup={(event) => hold && holdKey(event, false)}
          >
            {#if waiting && !ready && !expired}
              {#key request.digest}<span class="absolute inset-0 origin-left animate-[approve-delay_1.2s_linear_forwards] bg-on-forest/20 rtl:origin-right"></span>{/key}
            {/if}
            {#if hold}<span
                class={cn('absolute inset-0 origin-left bg-on-forest/25 rtl:origin-right', review.kind !== 'holding' && 'transition-transform duration-220 ease-calm')}
                style:transform="scaleX({held})"
              ></span>{/if}
            <span class="relative">{hold ? t('holdToApprove') : t('approve')}</span>
          </button>
        </div>
        <p class="mt-2 text-center text-caption text-faint">
          {blockers.length ? t('cannotSignYet') : unquoted ? t('quoteFirst') : !ready ? t('approveSoon') : hold ? t('holdHint') : t('approveHint')}
        </p>
      {:else}
        <ol class="grid gap-2" data-testid="approval-outcome">
          {#each steps as step, i (i)}
            <li class="flex items-center gap-2.5 text-body">
              <span
                class={cn(
                  'grid size-5 place-items-center rounded-full',
                  step.tone === 'ok' && 'bg-ok text-surface',
                  step.tone === 'danger' && 'bg-danger text-surface',
                  step.tone === 'warn' && 'bg-warn text-surface',
                  step.tone === 'muted' && 'bg-muted text-surface',
                  step.tone === 'pending' && 'border-[1.5px] border-edge-soft text-faint'
                )}><Icon name={step.icon} class={cn('size-3', step.tone === 'pending' && 'animate-spin motion-reduce:animate-none')} /></span
              >
              {step.label ? t(step.label) : stateLabel(step.state ?? '')}
            </li>
          {/each}
        </ol>
        {#if ['failed', 'lost', 'unknown'].includes(request.state) && request.error}
          <p class="mt-2 text-callout text-muted" data-testid="approval-reason">{reason(request.error)}</p>
          {#if request.error === 'PENDING' && (request.type === 'checkout' || request.detail?.method === 'checkout')}
            <button class={cn(buttonClass('secondary', 'sm'), 'mt-2')} onclick={() => showMain('/plan?tab=payments')} data-testid="approval-open-orders">
              {t('openOrders')}
            </button>
          {/if}
        {/if}
        {#if !approving && queue.length}
          <button class={cn(buttonClass('secondary'), 'mt-3 w-full')} onclick={() => (location.hash = `/approval/${queue[0]}`)} data-testid="approval-next">
            {t('nextRequest', { n: queue.length })}<Icon name="chevron-end" />
          </button>
        {/if}
      {/if}
    </div>
  {/if}
</div>
