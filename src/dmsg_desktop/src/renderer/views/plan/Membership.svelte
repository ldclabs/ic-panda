<script lang="ts">
  import { daemonBlocked } from '../../connection-gate'
  import { onMount } from 'svelte'
  import { display, watchDisplays, type Mode } from '../../display.svelte'
  import DisplayNotice from '../../components/DisplayNotice.svelte'
  import CloudStorageBreakdown from '../../components/CloudStorageBreakdown.svelte'
  import Confirm from '../../components/Confirm.svelte'
  import Icon from '../../components/Icon.svelte'
  import Id from '../../components/page/Id.svelte'
  import Fact from '../../components/page/Fact.svelte'
  import Group from '../../components/page/Group.svelte'
  import Notice from '../../components/page/Notice.svelte'
  import Page from '../../components/page/Page.svelte'
  import Pill from '../../components/page/Pill.svelte'
  import Section from '../../components/page/Section.svelte'
  import { toast } from '../../components/toast.svelte'
  import { buttonClass, cn } from '../../components/ui'
  import { locale, t } from '../../i18n/index.svelte'
  import { bridge, call, code, errorText, onChange, single, storageSize, units, when } from '../../rpc'
  import { startLogin } from '../../shell/login.svelte'
  import Promotions from './Promotions.svelte'
  import Checkout from './Checkout.svelte'
  import { storageRoom } from '../cloud-storage'
  import { canIssueGuestPass, daysLeft, effectiveOffer, eligibilityLabels, membershipState, methodLabels, offerLabels, refundOutcome, sameOffer, sourceLabels, stripeCheckoutAvailable, stripeRenewal, stripeRenewalTime, stripeSwitchPending, waitLabels } from './plan'

  /**
   * The membership: the plan in force and its term, what it allows and what
   * is used of it, the relay's notices, the first purchase's refund window,
   * Stripe card billing status, and what each plan and storage pack offers
   * this account now. Each part is read on its own, so one that fails leaves
   * the others.
   */
  let {
    status,
    redemption = $bindable(null),
    billingReturn = $bindable(null),
    onReviewPayments,
    onWallet
  }: {
    status: any
    redemption?: { code: string } | null
    billingReturn?: 'success' | 'cancel' | 'return' | null
    onReviewPayments: () => void
    onWallet: (orderId?: string) => void
  } = $props()
  let plan = $state<any>(null)
  let catalog = $state<any>(null)
  let cloud = $state<any>(null)
  let stripe = $state<any>(null)
  let execution = $state<any>(null)
  let executionNeedsLogin = $state(false)
  let errors = $state<Record<string, string>>({})
  let stale = $state<Record<string, boolean>>({})
  let busy = $state(false)
  /** The offer the checkout dialog pays: a plan card's or a storage pack's. */
  let buying = $state<any>(null)
  /** The first purchase's refund, quoted before it is confirmed. */
  let refund = $state<any>(null)
  /** One-shot notice shown after returning from Stripe Checkout or Portal. */
  let returnBanner = $state(false)
  /** When this page last opened a payment: approval or Stripe return reads the plan anew. */
  let paidAt = 0
  let stripeOpenedAt = 0
  let syncTimers: ReturnType<typeof setTimeout>[] = []
  let alive = true
  let refreshPlan = false
  let breakdownRevision = $state(0)

  let now = $state(Date.now())
  const current = $derived(plan?.current ?? null)
  const membership = $derived(membershipState(plan, now))
  const pending = $derived(membership.pending || !!stale.plan)
  const needsRefresh = $derived(pending || Object.values(stale).some(Boolean))
  const canManageMembership = $derived(!!plan && !pending && !errors.plan)
  const canChoose = $derived(canManageMembership && !!catalog && !stale.catalog && !errors.catalog)
  const stripeEnabled = $derived(stripe?.enabled === true)
  const stripeCheckoutOpen = $derived(stripeCheckoutAvailable(stripe))
  const stripeSub = $derived(stripe?.subscription ?? null)
  const renewalLabel = $derived(stripeRenewal(stripeSub))
  const stripeScheduled = $derived(stripeSwitchPending(stripeSub))
  const stripePastDue = $derived(stripeSub?.status === 'past_due')
  const stripeManaged = $derived(membership.active && !pending && current?.method === 'Stripe' && current?.store_environment !== 'Test')
  // A canceled switch keeps its trial until the term ends: it leaves Cash and PANDA open, but not a second Stripe checkout.
  const offers = $derived(
    new Map<string, any>(
      (plan?.offers ?? []).map((o: any) => [
        o.plan,
        effectiveOffer(o, stripeEnabled && stripeSub?.status !== 'trialing', stripeScheduled, stripe?.annual_plans)
      ])
    )
  )
  const buyingAvailable = $derived(canChoose && (!buying || (buying.kind === 'storage' ? plan.storage_available
    : sameOffer(buying, offers.get(buying.plan)))))
  const paid = $derived<any[]>((catalog?.plans ?? []).filter((p: any) => p.price_cents > 0))
  const packs = $derived<any[]>(catalog?.storage_products ?? [])
  const currentPriceCents = $derived(catalog?.plans?.find((p: any) => p.plan_id === plan?.plan)?.price_cents ?? 0)
  const notice = $derived(cloud?.notice ?? null)
  const storage = $derived(cloud ? storageRoom(cloud) : null)

  /** One part of the page: its failure shows in its place and leaves the others. */
  async function part(key: string, read: () => Promise<void>) {
    try {
      await read()
      if (alive) { errors[key] = ''; stale[key] = false }
    } catch (e) {
      if (alive) {
        stale[key] = code(e) === 'MEMBERSHIP_STALE'
        errors[key] = stale[key] ? '' : errorText(e)
      }
    }
  }

  // Each part coalesces its own reads. A slow usage request never queues
  // a later entitlement refresh behind it.
  const readPlan = single((mode: Mode = 'swr') => part('plan', async () => {
    if (!alive) return
    const refresh = refreshPlan || (mode !== 'local' && !daemonBlocked() && Date.now() - paidAt < 15 * 60_000)
    refreshPlan = false
    const next = refresh ? await call('plan/status', { refresh: true }) : await display('plan/status', { refresh: false }, mode)
    if (alive) plan = next
  }))
  const readCatalog = single((mode: Mode = 'swr') => part('catalog', async () => {
    if (!alive) return
    const next = await display('plan/catalog', {}, mode)
    if (alive) catalog = next
  }))
  const readCloud = single((mode: Mode = 'swr') => part('cloud', async () => {
    if (!alive) return
    const next = await display('files/cloud_usage', {}, mode)
    if (alive) cloud = next
  }))
  const readStripe = single(async () => {
    if (!alive || daemonBlocked()) return
    try {
      const next = await call('plan/stripe_status')
      if (alive) stripe = next
    } catch {
      // Relay offline or Stripe unavailable: keep catalog, Cash and PANDA usable.
    }
  })
  const readExecution = single(async () => {
    if (!alive) return
    try {
      const next = await call('attest/usage')
      if (!alive) return
      execution = next
      executionNeedsLogin = false
      stale.execution = false
      errors.execution = ''
    } catch (e) {
      if (!alive) return
      execution = null
      // Local unlock remains usable after the online login expires.
      // The private execution ledger still requires that login.
      executionNeedsLogin = code(e) === 'AUTH_REQUIRED'
      stale.execution = code(e) === 'MEMBERSHIP_STALE'
      errors.execution = executionNeedsLogin || stale.execution ? '' : errorText(e)
    }
  })

  async function load(refresh = false) {
    refreshPlan ||= refresh
    const catalogRead = readCatalog(refresh ? 'fresh' : 'swr')
    const planRead = readPlan()
    // A manual refresh updates rights before retrying their dependent usage.
    // Initial reads remain independent, including when a usage read is slow.
    if (refresh) {
      breakdownRevision += 1
      await planRead
    }
    await Promise.all([catalogRead, planRead, readCloud(refresh ? 'fresh' : 'swr'), readStripe(), readExecution()])
  }

  function clearSyncTimers() {
    for (const timer of syncTimers) clearTimeout(timer)
    syncTimers = []
  }

  /** Sync pending Stripe checkout/portal changes and refresh plan & quota with bounded backoff. */
  async function syncStripeNow(followUp = false) {
    if (!alive || daemonBlocked()) return
    const baseline = plan?.notification_revision ?? 0
    try {
      await call('plan/stripe_sync')
    } catch {
      /* continue with direct entitlement read */
    }
    if (!alive) return
    await load(true)
    if (!alive) return
    if (followUp && (plan?.notification_revision ?? 0) === baseline) {
      clearSyncTimers()
      for (const delay of [2500, 6000, 14000, 26000]) {
        syncTimers.push(
          setTimeout(() => {
            if (!alive || daemonBlocked()) return
            void (async () => {
              try {
                const res: any = await call('plan/stripe_sync')
                if (!alive) return
                await load(true)
                if (!alive) return
                if (res?.updated_commerce || (plan?.notification_revision ?? 0) !== baseline) {
                  clearSyncTimers()
                }
              } catch { /* retry on next tick */ }
            })()
          }, delay)
        )
      }
    }
  }

  const openPortal = (flow: 'manage' | 'upgrade' | 'payment_method' | 'cancel' = 'manage') =>
    attempt(async () => {
      stripeOpenedAt = Date.now()
      await bridge(() => window.dmsg.stripePortal(flow))
    })

  $effect(() => {
    if (!billingReturn) return
    const outcome = billingReturn
    billingReturn = null
    // Anyone can open a billing link. Only a refreshed plan confirms payment.
    if (stripeOpenedAt) buying = null
    stripeOpenedAt = 0
    returnBanner = true
    paidAt = Date.now()
    void syncStripeNow(outcome !== 'cancel')
  })

  async function attempt(work: () => Promise<unknown>) {
    if (busy) return
    busy = true
    try {
      await work()
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      busy = false
    }
  }

  /** The refund is quoted first: what comes back, the network fee, and when the rights stop. */
  const quoteRefund = () =>
    attempt(async () => {
      const { order, contract } = plan.refund
      const planName = contract && contract === current?.contract ? plan.plan : null
      const quote = await call('plan/refund_quote', { id: order })
      if (alive && plan?.refund?.order === order) refund = { ...quote, planName }
    })

  async function confirmRefund() {
    const done: any = await call('plan/cancel', { id: refund.order })
    if (!alive) return
    const outcome = refundOutcome(done?.refunds ?? [])
    toast(() => outcome.error ? `${t('error')}: ${outcome.error}` : t(outcome.label))
    void load(true)
  }

  /** Acknowledging the notice starts its export window now at the latest. */
  const acknowledge = () =>
    attempt(async () => {
      await call('plan/notice_ack', { id: notice.id })
      await readCloud('fresh')
    })

  const buy = (p: any, offer: any) => (buying = { kind: 'plan', plan: p.plan_id, price_cents: p.price_cents, ...offer })
  const buyPack = (pack: any) =>
    (buying = { kind: 'storage', sku: pack.product_id, bytes: pack.storage_bytes, price_cents: pack.price_cents, methods: ['Cash'], until: current?.ends_at_ms })

  onMount(() => {
    void load()
    const clock = setInterval(() => { now = Date.now() }, 1000)
    const onFocus = () => {
      if (!alive || daemonBlocked()) return
      if (Date.now() - stripeOpenedAt < 15 * 60_000) {
        void syncStripeNow(false)
      }
    }
    const onVis = () => { if (document.visibilityState === 'visible') onFocus() }
    window.addEventListener('focus', onFocus)
    document.addEventListener('visibilitychange', onVis)
    const off = onChange(['approval/changed'], () => {
      // A session event remounts this view. Its old payment-follow-up state
      // must never update the account being selected during that transition.
      if (daemonBlocked()) return
      void readPlan()
      void readExecution()
      if (Date.now() - paidAt < 15 * 60_000) void readCloud()
    })
    const stop = watchDisplays(['plan', 'catalog', 'usage'], (mode) => {
      return Promise.all([readPlan(mode), readCatalog(mode), readCloud(mode)])
    })
    return () => {
      alive = false
      clearInterval(clock)
      clearSyncTimers()
      window.removeEventListener('focus', onFocus)
      document.removeEventListener('visibilitychange', onVis)
      off()
      stop()
    }
  })

  const price = (cents: number) => new Intl.NumberFormat(locale(), { style: 'currency', currency: 'USD' }).format(cents / 100)
  function share(used?: number | null, limit?: number | null) {
    if (!used || limit == null) return 0
    return limit === 0 ? 100 : Math.min(100, Math.round(used / limit * 100))
  }
  const label = (labels: Record<string, any>, value: string) => (labels[value] ? t(labels[value]) : value)
</script>


{#snippet ack()}
  <button class={buttonClass('subtle', 'xs')} disabled={busy} onclick={acknowledge} data-testid="plan-notice-ack">{t('acknowledge')}</button>
{/snippet}

{#snippet meter(name: string, used: string, limit: string, percent: number, testid: string)}
  <div class="grid content-start gap-1.5 rounded-xl border border-line bg-surface px-3.5 py-3" data-testid={testid}>
    <div class="flex items-baseline justify-between gap-2 text-callout">
      <span class="text-muted">{name}</span>
      <span class="tabular-nums"><b class="font-semibold">{used}</b> <span class="text-faint">/ {limit}</span></span>
    </div>
    <div class="h-1.5 overflow-hidden rounded-full bg-surface-2">
      <div class={cn('h-full rounded-full', percent >= 100 ? 'bg-danger' : percent >= 80 ? 'bg-warn' : 'bg-forest')} style:width="{percent}%"></div>
    </div>
  </div>
{/snippet}

<Page testid="membership">
  <DisplayNotice methods={['plan/status', 'plan/catalog', 'files/cloud_usage']} />
  <section class="px-5" data-testid="plan-hero">
    <div class="flex flex-wrap items-start gap-3">
      <div class="min-w-0 flex-1">
        <p class="text-callout font-medium text-muted">{t('plan')}</p>
        <p class="text-title-1 leading-tight font-semibold" data-testid="plan-name">{pending ? '—' : plan?.plan ?? '—'}</p>
        {#if plan}
          <div class="mt-1.5 flex flex-wrap items-center gap-1.5 text-callout text-muted">
            {#if pending}<Pill tone="warn" testid="plan-source">{t('sourceUnverifiable')}</Pill>
            {:else if plan.source}<Pill testid="plan-source">{label(sourceLabels, plan.source)}</Pill>{/if}
            {#if !pending && current?.method === 'Panda' && plan.eligibility}<Pill tone={plan.eligibility === 'Eligible' ? 'forest' : 'warn'}>{label(eligibilityLabels, plan.eligibility)}</Pill>{/if}
            {#if current}
              <Pill>{label(methodLabels, current.method)}</Pill>
              {#if current.store_environment === 'Sandbox'}<Pill testid="plan-sandbox">{t('appStoreSandbox')}</Pill>{/if}
              {#if membership.active && !pending}<span data-testid="plan-ends">{t('termEnds', { time: when(current.ends_at_ms), n: daysLeft(current.ends_at_ms, now) })}</span>{/if}
            {/if}
          </div>
          {#if membership.active && !pending && (current?.method === 'Promo' || current?.method === 'Compensation')}
            <p class="mt-1.5 text-callout text-muted" data-testid="plan-no-charge">{t('promoNoCharge')}</p>
          {/if}
        {/if}
      </div>
      <Promotions account={status?.account} bind:redemption guest={canManageMembership && canIssueGuestPass(plan, now)} refresh={() => load(true)} />
      {#if stripe?.has_customer && stripeEnabled}
        <button class={buttonClass(stripeManaged ? 'primary' : 'secondary', 'sm')} disabled={busy} onclick={() => openPortal('manage')} data-testid="plan-stripe-portal">
          {t(stripeManaged ? 'manageStripe' : 'manageBilling')}
        </button>
      {/if}
      <button class={buttonClass('secondary', 'sm')} disabled={busy} onclick={() => attempt(() => stripeEnabled && stripe?.has_customer ? syncStripeNow(false) : load(true))} data-testid="plan-refresh"><Icon name="sync-now" />{t('refresh')}</button>
    </div>
    {#if errors.plan}<div class="px-6 pb-4"><Notice failure={errors.plan} tone="danger" testid="plan-error">{errors.plan}</Notice></div>{/if}
    {#if plan}
      <Group class="mt-3">
        {#if current}<Fact label={t(pending ? 'recordedTerm' : 'term')} testid="plan-term">{when(current.term_starts_at_ms ?? current.starts_at_ms)} – {when(current.ends_at_ms)}</Fact>{/if}
        {#if stripeManaged && renewalLabel && stripeSub.status === 'active'}
          <Fact label={t('renewal')} testid="plan-stripe-renewal">
            {t(renewalLabel, { time: when(stripeSub.expires_at_ms) })}
          </Fact>
        {/if}
        {#each plan.addons ?? [] as addon (addon.order)}
          <Fact label={t('storagePack')}>+{storageSize(addon.storage_bytes)} · {t('until', { time: when(addon.expires_at_ms) })}</Fact>
        {/each}
        {#if stripeScheduled && renewalLabel}
          <Fact label={t('renewal')} testid="plan-stripe-scheduled">
            {t(renewalLabel, { plan: stripeSub.plan, time: when(stripeRenewalTime(stripeSub)) })}
          </Fact>
        {:else if plan.next}
          <Fact label={t('renewal')} testid="plan-next">{plan.next.plan} · {when(plan.next.starts_at_ms)} – {when(plan.next.expires_at_ms)}</Fact>
        {:else if plan.renew_from_ms}
          <Fact label={t('renewal')}>{t('renewalOpens', { time: when(plan.renew_from_ms) })}</Fact>
        {/if}
      </Group>
    {/if}
  </section>

  {#if returnBanner}
    <Notice tone="info" icon="info" testid="plan-billing-return">
      {t('billingReturnNotice')}
      {#snippet action()}<button class={buttonClass('subtle', 'xs')} onclick={() => (returnBanner = false)}>{t('close')}</button>{/snippet}
    </Notice>
  {/if}
  {#if stripePastDue && stripeEnabled}
    <Notice tone="warn" icon="warning" testid="plan-stripe-past-due">
      {t('stripePastDueNotice')}
      {#snippet action()}<button class={buttonClass('primary', 'xs')} disabled={busy} onclick={() => openPortal('payment_method')} data-testid="plan-stripe-update-card">{t('updatePaymentMethod')}</button>{/snippet}
    </Notice>
  {/if}

  {#if plan?.refund && plan.refund.until_ms > now}
    <Notice tone="info" icon="info" testid="plan-refund">
      {t('refundWindow', { time: when(plan.refund.until_ms) })}
      {#snippet action()}<button class={buttonClass('subtle', 'xs')} disabled={busy || !canManageMembership} onclick={quoteRefund} data-testid="plan-refund-quote">{t('requestRefund')}</button>{/snippet}
    </Notice>
  {/if}
  {#if needsRefresh}
    <Notice tone="warn" testid="plan-status-pending">
      <p>{t('membershipRefreshHint')}</p>
      {#if current?.method === 'AppStore'}<p class="mt-1">{t('appStoreRefreshHint')}</p>{/if}
    </Notice>
  {:else if membership.endedAt}
    <Notice tone="info" testid="plan-ended">{t('serviceEnded', { time: when(membership.endedAt) })}</Notice>
  {/if}
  {#if notice}
    <Notice tone="warn" icon="warning" testid="plan-notice" action={notice.acknowledged_at ? undefined : ack}>
      <p>{t('overLimitNotice')}</p>
      {#if notice.minimum_export_until}<p class="mt-1">{t('exportUntil', { time: when(notice.minimum_export_until) })}</p>{/if}
    </Notice>
  {:else if cloud?.status === 'over_limit'}
    <Notice tone="warn" icon="warning" testid="plan-over-limit">{t('overLimit')}</Notice>
  {/if}

  <Section title={t('usageOverview')} icon="health" testid="plan-usage">
    <div class="grid gap-3 sm:grid-cols-3">
      <div
        class={cn(
          'grid content-start gap-1.5 rounded-xl border px-3.5 py-3',
          storage?.tone === 'danger'
            ? 'border-danger/35 bg-danger-pale'
            : storage?.tone === 'warn'
              ? 'border-warn/35 bg-warn-pale'
              : 'border-forest/25 bg-pale'
        )}
        data-testid="usage-storage"
      >
        <div class="flex items-baseline justify-between gap-2 text-callout">
          <span class="font-medium text-ink-2">{t('storage')}</span>
          {#if storage}
            <span class="tabular-nums">
              <b class="font-semibold text-ink">{storageSize(storage.used)}</b>
              <span class="text-faint">/ {storage.limit != null ? storageSize(storage.limit) : '—'}</span>
            </span>
          {:else}
            <span class="tabular-nums">
              <b class="font-semibold text-ink">—</b>
              <span class="text-faint">/ {!pending && plan?.limits ? storageSize(plan.limits.storage_bytes) : '—'}</span>
            </span>
          {/if}
        </div>
        <div class="h-1.5 overflow-hidden rounded-full bg-surface">
          <div
            class={cn(
              'h-full rounded-full',
              storage?.tone === 'danger' ? 'bg-danger' : storage?.tone === 'warn' ? 'bg-warn' : 'bg-forest'
            )}
            style:width="{storage?.percent ?? 0}%"
          ></div>
        </div>
        {#if storage?.available != null}
          <div class="flex flex-wrap items-center justify-between gap-x-2 gap-y-0.5 text-caption tabular-nums" data-testid="usage-storage-available">
            <span class={cn('font-medium', storage.tone === 'danger' ? 'text-danger' : storage.tone === 'warn' ? 'text-warn' : 'text-forest')}>
              {t('storageAvailable', { available: storageSize(storage.available) })}
            </span>
            <span class="text-faint">{storage.percent}%</span>
          </div>
        {/if}
      </div>
      {#if cloud}
        {@render meter(t('activeChannels'), String(cloud.active_channels ?? '-'), String(cloud.channel_limit ?? '-'), share(cloud.active_channels, cloud.channel_limit), 'usage-channels')}
      {:else}
        {@render meter(t('activeChannels'), '—', String(!pending ? plan?.limits?.active_channels ?? '—' : '—'), 0, 'usage-channels')}
      {/if}
      {#if execution}
        {@render meter(t('signaturesThisMonth'), String(execution.charged), String(execution.allowed), share(execution.charged, execution.allowed), 'usage-signatures')}
      {:else}
        {@render meter(t('signaturesThisMonth'), '—', '—', 0, 'usage-signatures')}
      {/if}
    </div>
    {#if cloud && status?.state === 'unlocked'}
      <div class="mt-3">
        <CloudStorageBreakdown
          account={status?.account}
          unlocked={status?.state === 'unlocked'}
          revision={breakdownRevision}
          currentRoute="/plan"
          testid="plan-storage-breakdown"
        />
      </div>
    {/if}
    {#if plan?.limits && !pending}
      <ul class="mt-3 flex flex-wrap gap-x-4 gap-y-1 text-callout text-muted" data-testid="plan-benefits">
        <li data-testid="plan-backup-limit">{t('backupFileLimit')}: <bdi class="whitespace-nowrap">{cloud?.backup_max_file_bytes != null ? `${cloud.backup_max_file_bytes / 1048576} MiB` : '—'}</bdi></li>
        <li>{t('signaturesMonthly')}: {plan.limits.monthly_execution_units}</li>
        <li data-testid="plan-device-limit">{t('deviceSlots', { n: plan.limits.active_devices ?? '—' })}</li>
        <li data-testid="plan-agent-limit">{t('hostedAgentIds')} · {plan.limits.agent_ids ?? '—'}</li>
      </ul>
    {/if}
    {#if errors.cloud}<Notice failure={errors.cloud} tone="danger" class="mt-3">{errors.cloud}</Notice>{/if}
    {#if executionNeedsLogin}
      <Notice tone="info" class="mt-3" testid="plan-usage-login">
        {t('executionUsageNeedsLogin')}
        {#snippet action()}<button class={buttonClass('secondary', 'sm')} onclick={() => startLogin()} data-testid="plan-usage-login-button">{t('login')}</button>{/snippet}
      </Notice>
    {/if}
    {#if errors.execution}<Notice failure={errors.execution} tone="danger" class="mt-3" testid="plan-usage-error">{errors.execution}</Notice>{/if}
  </Section>

  {#if errors.catalog}<Notice failure={errors.catalog} tone="danger">{errors.catalog}</Notice>{/if}
  {#if paid.length}
    <Section title={t('plans')} description={stripeCheckoutOpen ? t('plansStripeHint') : t('plansHint')} icon="coins" testid="plan-cards">
      <p class="mb-3 text-callout leading-relaxed text-muted">{t('plansValue')}</p>
      <div class="grid gap-2 lg:grid-cols-3">
        {#each paid as p (p.plan_id)}
          {@const offer = offers.get(p.plan_id)}
          {@const value = String(p.plan_id).toLowerCase()}
          {@const mine = membership.active && !pending && plan?.plan === p.plan_id}
          {@const higherThanCurrent = stripeManaged && p.price_cents > currentPriceCents}
          <div class={cn('grid content-start gap-2 rounded-xl border p-4', mine ? 'border-forest bg-pale' : 'border-line bg-surface')} data-testid={`plan-${value}`}>
            <div class="flex items-center justify-between gap-2">
              <b class="text-title-3 font-semibold">{p.plan_id}</b>
              {#if mine}<Pill tone="forest">{t('current')}</Pill>{/if}
            </div>
            <p><span class="text-title-1 font-semibold tabular-nums">{price(p.price_cents)}</span> <span class="text-callout text-muted">/ {t('year')}</span></p>
            <ul class="grid gap-1 text-callout text-muted">
              <li class="flex items-center gap-1.5" data-testid={`plan-${value}-storage`}><Icon name="sync" class="size-3.5 text-faint" />{storageSize(p.limits.storage_bytes)}</li>
              <li class="flex items-start gap-1.5" data-testid={`plan-${value}-backup-limit`}><Icon name="file" class="mt-0.5 size-3.5 shrink-0 text-faint" /><span>{t('backupFileLimit')}: <bdi class="whitespace-nowrap">{p.plan_id === 'Max' ? '1000 MiB' : '100 MiB'}</bdi></span></li>
              <li class="flex items-center gap-1.5"><Icon name="channels" class="size-3.5 text-faint" />{t('channelSlots', { n: p.limits.active_channels })}</li>
              <li class="flex items-center gap-1.5"><Icon name="signature" class="size-3.5 text-faint" />{t('executionUnits', { n: p.limits.monthly_execution_units })}</li>
              <li class="flex items-center gap-1.5" data-testid={`plan-${value}-devices`}><Icon name="device" class="size-3.5 shrink-0 text-faint" />{t('deviceSlots', { n: p.limits.active_devices ?? '—' })}</li>
              <li class="flex items-center gap-1.5" data-testid={`plan-${value}-agents`}><Icon name="agents" class="size-3.5 shrink-0 text-faint" />{t('hostedAgentIds')} · {p.limits.agent_ids ?? '—'}</li>
            </ul>
            {#if stripeManaged && stripeEnabled && stripe?.has_customer}
              <button
                class={buttonClass(higherThanCurrent ? 'primary' : 'secondary', 'sm', 'mt-1')}
                disabled={busy || !canChoose}
                onclick={() => openPortal(higherThanCurrent ? 'upgrade' : 'manage')}
                data-testid={`plan-${value}-stripe-${higherThanCurrent ? 'upgrade' : 'manage'}`}
              >{t(higherThanCurrent ? 'upgradeInStripe' : 'manageStripe')}</button>
            {:else if offer && offer.action !== 'unavailable'}
              <button
                class={buttonClass(offer.action === 'subscribe' || offer.action === 'upgrade' ? 'primary' : 'secondary', 'sm', 'mt-1')}
                disabled={busy || !canChoose} aria-label={`${t(offerLabels[offer.action] ?? 'subscribe')} · ${p.plan_id}`}
                onclick={() => buy(p, offer)}
                data-testid={`plan-${value}-${offer.action}`}>{t(offerLabels[offer.action] ?? 'subscribe')}</button
              >
              {#if offer.methods?.includes('Stripe') && offer.stripe_mode === 'immediate'}
                <p class="text-caption text-faint">{t('methodStripe')} · {t('termStartsNow')}</p>
              {:else if offer.action === 'upgrade'}
                <p class="text-caption text-faint">{t('upgradeProrated')}</p>
              {:else if offer.action !== 'subscribe'}
                <p class="text-caption text-faint">{t('startsAt', { time: when(offer.starts_at_ms) })}</p>
              {/if}
            {:else if offer}
              <p class="text-caption text-faint" data-testid={`plan-${value}-wait`}>{waitLabels[offer.reason] ? t(waitLabels[offer.reason], { time: when(offer.available_at_ms) }) : offer.reason}</p>
            {/if}
          </div>
        {/each}
      </div>
    </Section>
  {/if}

  {#if packs.length}
    <Section
      title={t('storagePacks')}
      description={plan?.storage_available ? t('storagePacksHint', { time: when(current?.ends_at_ms) }) : t('storagePacksPaidOnly')}
      icon="database"
      testid="plan-packs"
    >
      <ul class="grid gap-2 sm:grid-cols-3">
        {#each packs as pack (pack.product_id)}
          <li class="flex items-center gap-3 rounded-xl border border-line px-4 py-3">
            <div class="min-w-0 flex-1">
              <b class="text-title-3 font-semibold">+{storageSize(pack.storage_bytes)}</b>
              <p class="text-callout text-faint tabular-nums">{price(pack.price_cents)} / {t('year')}</p>
            </div>
            <button class={buttonClass('subtle', 'xs')} disabled={busy || !canChoose || !plan?.storage_available} aria-label={`${t('addStorage')} · ${storageSize(pack.storage_bytes)}`} onclick={() => buyPack(pack)} data-testid="plan-pack-buy">{t('addStorage')}</button>
          </li>
        {/each}
      </ul>
    </Section>
  {/if}
</Page>

<Checkout
  bind:offer={buying}
  available={buyingAvailable}
  currentTerm={membership.active && !pending && current && ['Cash', 'Panda'].includes(current.method) ? current : null}
  onRefresh={() => load(true)}
  {onWallet}
  onOrders={onReviewPayments}
  onPaid={() => (paidAt = Date.now())}
  onStripeOpened={() => { stripeOpenedAt = Date.now(); paidAt = Date.now() }}
  onStripeCheck={() => syncStripeNow(true)}
/>

<Confirm
  bind:open={() => refund !== null, (open) => (refund = open ? refund : null)}
  title={t('requestRefund')}
  description={t('refundHint', { time: when(refund?.stops_at_ms) })}
  confirm={t('requestRefund')}
  tone="warn"
  busy={busy || (!!refund && (plan?.refund?.order !== refund.order || refund.until_ms <= now))}
  focusCancel
  testid="refund"
  onConfirm={confirmRefund}
  onReview={onReviewPayments}
>
  {#snippet body()}
    {#if refund}
      <Group>
        {#if refund.planName}<Fact label={t('plan')}>{refund.planName}</Fact>{/if}
        <Fact label={t('planOrderId')}><Id id={refund.order} full wrap /></Fact>
        <Fact label={t('refundAmount')} testid="refund-amount">{units(refund.refund, refund.decimals)} {refund.asset}</Fact>
        <Fact label={t('networkFee')}>{units(refund.fee, refund.decimals)} {refund.asset}</Fact>
        <Fact label={t('refundReceived')}>{units(refund.received, refund.decimals)} {refund.asset}</Fact>
      </Group>
    {/if}
  {/snippet}
</Confirm>
