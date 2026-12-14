<script lang="ts">
  import { RadioGroup } from 'bits-ui'
  import { onDestroy, untrack } from 'svelte'
  import Checkbox from '../../components/Checkbox.svelte'
  import CopyButton from '../../components/CopyButton.svelte'
  import Dialog from '../../components/Dialog.svelte'
  import Icon from '../../components/Icon.svelte'
  import Fact from '../../components/page/Fact.svelte'
  import Field from '../../components/page/Field.svelte'
  import Id from '../../components/page/Id.svelte'
  import Notice from '../../components/page/Notice.svelte'
  import Pill from '../../components/page/Pill.svelte'
  import Radio from '../../components/Radio.svelte'
  import Segmented from '../../components/Segmented.svelte'
  import Select from '../../components/Select.svelte'
  import { buttonClass, cn } from '../../components/ui'
  import { locale, t } from '../../i18n/index.svelte'
  import { bridge, call, code, errorText, single, storageSize, units, when } from '../../rpc'
  import { reviewApproval } from './approval'
  import { cashTotal, methodLabels, neuronUnlockAt, reusableQuote } from './plan'

  /**
   * Paying for an offer: Stripe card subscription (primary when enabled),
   * stablecoin cash (ckUSDC / ckUSDT), or a PANDA SNS neuron waiver.
   * Stripe opens Hosted Checkout in the system browser; Cash and PANDA
   * fix terms here and confirm in the approval window.
   */
  let {
    offer = $bindable(null),
    currentTerm = null,
    onPaid,
    onStripeOpened,
    onStripeCheck,
    onWallet,
    onOrders,
    available,
    onRefresh
  }: {
    offer: any
    currentTerm?: { method: string; ends_at_ms: number } | null
    available: boolean
    onRefresh: () => Promise<void>
    onPaid: () => void
    onStripeOpened?: () => void
    onStripeCheck?: () => Promise<void> | void
    onWallet: (orderId?: string) => void
    onOrders: () => void
  } = $props()

  let alive = true
  let payRun = 0
  let quotedFor = ''
  let loadingPanda = $state(false), loadingAssets = $state(false)
  let assetError = $state(''), pandaError = $state(''), errorKey = $state('')
  let openingApproval = $state(false), shortBalance = $state(false)
  let method = $state<'Stripe' | 'Cash' | 'Panda'>('Stripe')
  let assets = $state<any[]>([])
  let ledger = $state('')
  let panda = $state<any>(null)
  let neuron = $state('')
  let error = $state('')
  let busy = $state(false)
  let checkOrders = $state(false)
  let confirmImmediateSwitch = $state(false)
  let stripeRequestId = ''
  let stripeSession = $state<{ url: string; scheduled_start_ms?: number | null } | null>(null)
  /** The quote this click fixed, for the amount a short balance needs. */
  let quoted = $state<any>(null)

  const allowedMethods = $derived<string[]>(Array.isArray(offer?.methods) ? offer.methods : ['Cash'])
  const stripeAllowed = $derived(allowedMethods.includes('Stripe'))
  const cashAllowed = $derived(allowedMethods.includes('Cash'))
  const pandaAllowed = $derived(allowedMethods.includes('Panda'))
  const methodOptions = $derived([
    ...(stripeAllowed ? [{ value: 'Stripe', label: t('methodStripe') }] : []),
    ...(cashAllowed ? [{ value: 'Cash', label: t('methodCash') }] : []),
    ...(pandaAllowed ? [{ value: 'Panda', label: t('methodPanda') }] : [])
  ])
  const stripeMode = $derived<'immediate' | 'scheduled'>(
    offer?.stripe_mode === 'scheduled' ? 'scheduled' : 'immediate'
  )
  const needsImmediateConfirm = $derived(
    method === 'Stripe' && stripeMode === 'immediate' && !!currentTerm
  )

  /** What this plan needs staked at the current rate; none without a rate. */
  const required = $derived<string | null>(panda?.plans?.find((p: any) => p.plan_id === offer?.plan)?.required_stake_e8s ?? null)
  const enough = (n: any) => required != null && BigInt(n.stake_e8s) >= BigInt(required)
  /** The term end the neuron's lock must cover; the quote fixes it exactly. */
  const lockUntil = $derived<number | null>(offer?.ends_at_ms ?? null)
  const covered = (n: any) => lockUntil == null || neuronUnlockAt(n) >= Number(lockUntil)

  const newRequestId = () =>
    Array.from(crypto.getRandomValues(new Uint8Array(32)), (v) => v.toString(16).padStart(2, '0')).join('')

  // Each offer opens on Stripe when enabled, else Cash or Panda.
  $effect(() => {
    const opened = offer
    untrack(() => {
      payRun += 1
      busy = openingApproval = shortBalance = checkOrders = confirmImmediateSwitch = false
      stripeSession = null
      if (!opened) return
      const list: string[] = Array.isArray(opened.methods) ? opened.methods : ['Cash']
      method = list.includes('Stripe') ? 'Stripe' : list.includes('Cash') ? 'Cash' : 'Panda'
      stripeRequestId = newRequestId()
      neuron = ''
      error = ''
      quoted = null
    })
  })

  $effect(() => {
    if (offer && method === 'Cash') untrack(() => { if (!assets.length) void readAssets() })
    if (offer && method === 'Panda') untrack(() => void readPanda())
  })

  const readAssets = single(async () => {
    if (!alive) return
    loadingAssets = true
    try {
      const next = await call('plan/assets')
      if (!alive) return
      assets = next
      if (!assets.some(a => a.ledger === ledger)) ledger = assets[0]?.ledger ?? ''
      assetError = ''
    } catch (e) { if (alive) assetError = errorText(e) }
    finally { if (alive) loadingAssets = false }
  })

  const readPanda = single(async () => {
    if (!alive) return
    loadingPanda = true
    try {
      const next = await call('plan/panda')
      if (alive) {
        panda = next
        pandaError = ''
        if (neuron && !canUseNeuron(next.neurons?.find((n: any) => n.id === neuron))) neuron = ''
      }
    } catch (e) {
      if (alive) pandaError = errorText(e)
    } finally {
      loadingPanda = false
    }
  })

  onDestroy(() => { alive = false })
  const selectionKey = () =>
    JSON.stringify([
      offer?.sku,
      method,
      method === 'Cash' ? ledger : method === 'Panda' ? neuron : stripeMode
    ])

  function canUseNeuron(n: any) {
    return !!n && !panda?.paused && !panda?.neurons_error && enough(n) && covered(n)
  }
  const canPay = $derived(
    available &&
      (method === 'Stripe'
        ? stripeAllowed && (!needsImmediateConfirm || confirmImmediateSwitch)
        : method === 'Cash'
          ? !!ledger && !assetError && !loadingAssets && assets.some(a => a.ledger === ledger)
          : !pandaError && !loadingPanda && canUseNeuron(panda?.neurons?.find((n: any) => n.id === neuron)))
  )
  const selection = $derived(selectionKey())

  async function pay() {
    if (busy || !offer || !canPay || (checkOrders && errorKey === selection)) return
    const opened = offer
    const run = ++payRun
    const key = selectionKey()
    const current = () => alive && run === payRun && offer === opened && available && selectionKey() === key
    busy = true
    errorKey = key
    error = ''
    shortBalance = checkOrders = false
    try {
      if (method === 'Stripe') {
        const res = await bridge(() =>
          window.dmsg.stripeCheckout({
            plan: String(opened.plan),
            interval: 'Year',
            mode: stripeMode,
            request_id: stripeRequestId
          })
        )
        if (!current()) return
        stripeSession = { url: res.url, scheduled_start_ms: res.scheduled_start_ms ?? null }
        onStripeOpened?.()
        return
      }
      const cash = method === 'Cash'
      if (quotedFor !== key || !reusableQuote(quoted)) {
        quoted = null
        quotedFor = ''
      }
      const job: any = quoted ?? await call('plan/quote', { sku: opened.sku, method: cash ? 'cash' : 'panda', selection: cash ? ledger : neuron })
      if (!current()) return
      quoted = job
      quotedFor = key
      if (!cash) {
        // The quote fixes the term end and stake; do not approve a neuron the claim will reject.
        const chosen = panda?.neurons?.find((n: any) => n.id === neuron)
        const stake = job?.terms?.required_stake_e8s
        const end = Number(job?.expires_at_ms ?? 0)
        if (chosen && stake != null && BigInt(chosen.stake_e8s) < BigInt(stake)) {
          error = t('stakeTooLow')
          return
        }
        if (chosen && end > 0 && neuronUnlockAt(chosen) < end) {
          error = t('unlockTooEarly')
          return
        }
      }
      openingApproval = true
      if (!await reviewApproval('checkout:' + job.id, () => call('plan/checkout', { id: job.id }), current)) return
      offer = null
      onPaid()
    } catch (e) {
      if (!current()) return
      if (method === 'Stripe') {
        // Retrying an uncertain checkout must reuse Stripe's idempotency key.
        if (['INVALID_INPUT', 'FORBIDDEN', 'VERSION_CONFLICT'].includes(code(e))) stripeRequestId = newRequestId()
        error = errorText(e)
        return
      }
      if (['EXPIRED', 'POLICY_STALE', 'VERSION_CONFLICT', 'FEE_BLOCKED', 'FORBIDDEN'].includes(code(e))) {
        quoted = null
        quotedFor = ''
      }
      const total = quoted?.terms?.method === 'Cash' ? cashTotal(quoted.terms) : null
      shortBalance = code(e) === 'INSUFFICIENT_FUNDS'
      checkOrders = ['EXECUTION_UNKNOWN', 'PENDING', 'RESULT_EXPIRED'].includes(code(e))
      error = checkOrders ? t('operationUnknown') : shortBalance && total !== null
        ? t('insufficientFunds', { asset: quoted.terms.asset, amount: units(total.toString(), quoted.terms.decimals) })
        : errorText(e)
    } finally {
      if (run === payRun) busy = openingApproval = false
    }
  }

  async function reopenStripe() {
    if (!stripeSession?.url) return
    const opened = stripeSession
    try {
      await bridge(() => window.dmsg.openUrl(opened.url))
    } catch (e) {
      if (alive && stripeSession === opened) error = errorText(e)
    }
  }

  function finishStripeWaiting() {
    offer = null
    void onStripeCheck?.()
  }

  const price = (cents: number) => new Intl.NumberFormat(locale(), { style: 'currency', currency: 'USD' }).format(cents / 100)
  const title = $derived(
    !offer ? '' : offer.kind === 'storage' ? t('storagePackOf', { size: storageSize(offer.bytes ?? 0) }) : offer.action === 'upgrade' ? t('upgradeTo', { plan: offer.plan }) : String(offer.plan)
  )
  const term = $derived(
    !offer
      ? ''
      : offer.kind === 'storage'
        ? t('storagePackTerm', { time: when(offer.until) })
        : method === 'Stripe'
          ? stripeMode === 'scheduled' ? t('termStartsAt', { time: when(offer.starts_at_ms) }) : t('termStartsNow')
          : offer.action === 'upgrade'
            ? t('upgradeTerm')
            : offer.action === 'subscribe'
              ? t('termStartsNow')
              : t('termStartsAt', { time: when(offer.starts_at_ms) })
  )
  const currentMethodLabel = $derived(
    currentTerm && methodLabels[currentTerm.method] ? t(methodLabels[currentTerm.method]) : currentTerm?.method ?? ''
  )
</script>

<Dialog bind:open={() => offer !== null, (open) => (offer = open ? offer : null)} dismissible={!openingApproval} {title} description={term} icon="coins" testid="checkout">
  {#if offer}
    <div class="grid gap-4">
      {#if !available}<Notice tone="warn" testid="checkout-offer-changed">{t('membershipRefreshHint')}
        <button class={buttonClass('subtle', 'xs')} onclick={() => { offer = null; void onRefresh() }}>{t('refresh')}</button>
      </Notice>{/if}

      {#if stripeSession}
        <div class="grid gap-3" data-testid="checkout-stripe-waiting">
          <Notice tone="info" icon="info">
            <p class="font-medium">{t('stripeWaitingTitle')}</p>
            <p class="mt-1">{stripeSession.scheduled_start_ms ? t('stripeScheduledHint', { time: when(stripeSession.scheduled_start_ms) }) : t('stripeWaitingHint')}</p>
          </Notice>
          {#if error}<Notice tone="danger">{error}</Notice>{/if}
          <div class="flex flex-wrap items-center gap-2">
            <button class={buttonClass('secondary', 'sm')} onclick={reopenStripe} data-testid="checkout-stripe-reopen">{t('stripeReopenLink')}</button>
            <CopyButton class={buttonClass('subtle', 'sm')} value={() => stripeSession?.url ?? ''} label={t('copy')} />
          </div>
        </div>
      {:else}
        {#if method === 'Stripe'}
          <p class="text-body" data-testid="checkout-stripe-price">
            <b class="text-title-2 font-semibold tabular-nums">{price(offer.price_cents)}</b>
            <span class="text-muted">/ {t('year')}</span>
          </p>
        {:else if method === 'Cash'}
          {#if offer.action === 'upgrade' || offer.kind === 'storage'}
            <p class="text-title-3 font-semibold" data-testid="checkout-prorated">{t(offer.action === 'upgrade' ? 'upgradeProrated' : 'planStorageProrated')}</p>
            <p class="text-callout text-muted">{t('planAnnualReference', { price: price(offer.price_cents) })} · {t('amountInApproval')}</p>
          {:else}<p class="text-body">
            <b class="text-title-2 font-semibold tabular-nums">{price(offer.price_cents)}</b>
            <span class="text-muted">/ {t('year')} · {t('amountInApproval')}</span>
          </p>{/if}
        {/if}

        {#if methodOptions.length > 1}
          <Segmented bind:value={method} disabled={busy} label={t('payWith')} options={methodOptions} testid="checkout-method" />
        {/if}

        {#if method === 'Stripe'}
          <div class="grid gap-3" data-testid="checkout-stripe">
            <p class="text-callout leading-relaxed text-muted">{t('stripeAdaptiveNote')}</p>
            <p class="text-callout leading-relaxed text-muted">{t('stripeCheckoutHint')}</p>
            {#if stripeMode === 'scheduled'}
              <Notice tone="info" icon="info" testid="checkout-stripe-scheduled">
                {t('stripeScheduledHint', { time: when(offer.starts_at_ms) })}
              </Notice>
            {:else if needsImmediateConfirm}
              <Notice tone="warn" icon="warning" testid="checkout-stripe-immediate-switch">
                {t('stripeImmediateSwitchHint', { method: currentMethodLabel })}
              </Notice>
              <Checkbox bind:checked={confirmImmediateSwitch} disabled={busy} testid="checkout-stripe-confirm-switch">
                <span class="text-callout">{t('stripeImmediateSwitchConfirm')}</span>
              </Checkbox>
            {/if}
          </div>
        {:else if method === 'Cash'}
          <Field label={t('wallet.asset')}>
            <Select bind:value={ledger} label={t('wallet.asset')} disabled={busy || loadingAssets} testid="plan-asset" placeholder={t('choose')} options={assets.map((a) => ({ value: a.ledger, label: a.asset }))} />
          </Field>
          {#if loadingAssets}<p role="status" class="text-callout text-muted">{t('loading')}</p>
          {:else if assetError || !assets.length}<Notice tone="warn" testid="checkout-assets-error">{assetError || t('planNoAssets')}
            <button class={buttonClass('subtle', 'xs')} onclick={readAssets}>{t('retry')}</button></Notice>{/if}
        {:else if pandaError || !panda}
          {#if loadingPanda}<p role="status" class="text-callout text-muted">{t('loading')}</p>
          {:else if pandaError}<Notice tone="warn" testid="checkout-panda-error">{pandaError}
            <button class={buttonClass('subtle', 'xs')} onclick={readPanda}>{t('retry')}</button></Notice>{/if}
        {:else}
          <div class="grid gap-3" data-testid="checkout-panda">
            {#if panda.paused}<Notice tone="warn" icon="warning">{t('pandaPaused')}</Notice>{/if}
            <Notice tone="info" icon="info">
              <p>{t('pandaHotkeyHint')}</p>
              <p class="mt-1"><Id id={panda.payer} full wrap testid="checkout-payer" /></p>
              {#snippet action()}<CopyButton class={buttonClass('subtle', 'xs')} value={() => panda.payer} label={t('copy')} />{/snippet}
            </Notice>
            <dl>
              <Fact label={t('stake')} testid="checkout-stake">{required != null ? `${units(required, 8)} PANDA` : t('pandaNoRate')}</Fact>
              {#if lockUntil != null}
                <Fact label={t('lockRequirement')} testid="checkout-lock">{t('lockNotBefore', { time: when(lockUntil) })}</Fact>
              {/if}
            </dl>
            <p class="text-callout text-muted">{t('pandaTermsHint')}</p>
            {#if panda.neurons_error}
              <Notice tone="danger">{t('error')}: {panda.neurons_error}</Notice>
            {:else if !panda.neurons?.length}
              <p class="text-callout text-muted" data-testid="checkout-no-neurons">{t('noNeurons')}</p>
            {:else}
              <RadioGroup.Root bind:value={neuron} aria-label={t('neuron')}>
                <ul class="divide-y divide-line">
                  {#each panda.neurons as n (n.id)}
                    <li class={cn('px-3.5 py-2.5', neuron === n.id && 'bg-pale/60')}>
                      <Radio value={n.id} disabled={busy || loadingPanda || !canUseNeuron(n)} testid="checkout-neuron">
                        <span class="flex flex-wrap items-center gap-1.5 text-callout">
                          <span class="font-mono">{n.id.slice(0, 12)}…</span>
                          <span class="tabular-nums">{units(n.stake_e8s, 8)} PANDA</span>
                          <span class="text-faint">{t('lockedUntil', { time: when(neuronUnlockAt(n)) })}</span>
                          {#if n.dissolving}<Pill tone="warn">{t('dissolving')}</Pill>{/if}
                          {#if required != null && !enough(n)}<Pill tone="warn">{t('stakeTooLow')}</Pill>{/if}
                          {#if !covered(n)}<Pill tone="warn">{t('unlockTooEarly')}</Pill>{/if}
                        </span>
                      </Radio>
                    </li>
                  {/each}
                </ul>
              </RadioGroup.Root>
            {/if}
            <div>
              <button class={buttonClass('ghost', 'xs')} disabled={busy || loadingPanda} onclick={readPanda}><Icon name="sync-now" />{t('refresh')}</button>
            </div>
          </div>
        {/if}
        {#if error && errorKey === selection}<Notice tone={checkOrders ? 'warn' : 'danger'} testid="checkout-error">{error}
          {#if shortBalance || checkOrders}<button class={buttonClass('secondary', 'sm')} onclick={() => {
            offer = null
            if (checkOrders) onOrders(); else onWallet(quoted?.id)
          }}>{t(checkOrders ? 'orders' : 'openWallet')}</button>{/if}
        </Notice>{/if}
      {/if}
    </div>
  {/if}
  {#snippet footer()}
    {#if stripeSession}
      <button class={buttonClass('secondary')} onclick={() => (offer = null)}>{t('close')}</button>
      <button class={buttonClass('primary')} onclick={finishStripeWaiting} data-testid="checkout-stripe-check">{t(stripeSession.scheduled_start_ms ? 'refresh' : 'stripeCheckNow')}</button>
    {:else}
      <button class={buttonClass('secondary')} disabled={openingApproval} onclick={() => (offer = null)}>{t('cancel')}</button>
      <button class={buttonClass('primary')} disabled={busy || !canPay || (checkOrders && errorKey === selection)} aria-busy={busy} onclick={pay} data-testid="checkout-pay">
        {busy ? t('loading') : method === 'Stripe' ? t('continueToStripe') : t('continueToApprove')}
      </button>
    {/if}
  {/snippet}
</Dialog>
