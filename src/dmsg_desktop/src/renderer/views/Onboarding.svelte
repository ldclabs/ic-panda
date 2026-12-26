<script lang="ts">
  import CopyButton from '../components/CopyButton.svelte'
  import TextArea from '../components/TextArea.svelte'
  import TextField from '../components/TextField.svelte'
  import { onDestroy, onMount } from 'svelte'
  import Collapsible from '../components/Collapsible.svelte'

  import { accountJoinRequested, deviceRequestQr } from '../shell/session'
  import Checkbox from '../components/Checkbox.svelte'
  import Dialog from '../components/Dialog.svelte'
  import QrImage from '../components/QrImage.svelte'
  import Icon from '../components/Icon.svelte'
  import SecretInput from '../components/SecretInput.svelte'
  import Id from '../components/page/Id.svelte'
  import Notice from '../components/page/Notice.svelte'
  import Pill from '../components/page/Pill.svelte'
  import Section from '../components/page/Section.svelte'
  import { buttonClass, cn } from '../components/ui'
  import { t } from '../i18n/index.svelte'
  import { call, code, errorText, onChange, when } from '../rpc'
  import { nowSecond } from '../window-state.svelte'
  import { deviceRoleName } from './security'

  /** What a login without a ready workspace does next: create or join an account, pair, or recover. */
  let { status, refresh, create }: { status: any; refresh: () => Promise<void>; create: () => Promise<void> } = $props()

  let account = $state('')
  let direct = $state(false)
  let token = $state(''), bindingQr = $state('')
  let pairing = $state<any>(null)
  let member = $state(false)
  let predecessor = $state('')
  let replaceOpen = $state(false)
  let quotaInfo = $state<any>(null)
  let succession = $state<any>(null)
  let recovery = $state<any>(null)
  let pqKit = $state('')
  let resetOpen = $state(false)
  let resetConfirm = $state(false)
  let error = $state('')
  let busy = $state(false)
  let alive = true
  let polling = false
  const now = $derived(recovery?.pending?.this_device ? nowSecond() : Date.now())
  const recoverable = $derived(status?.state === 'pairing_required' || (status?.state === 'root_required' && !status.setup_pending))
  const canComplete = $derived(!!recovery && (recovery.ready || (recovery.pending?.this_device && now >= recovery.pending.execute_after) || (status?.state === 'root_required' && !status.setup_pending && recovery.member)))
  const replaceableDevices = $derived<any[]>(Array.isArray(quotaInfo?.replaceable_devices) ? quotaInfo.replaceable_devices : [])
  onDestroy(() => { alive = false })

  async function attempt(work: () => Promise<void>) {
    if (busy || !alive) return
    busy = true
    error = ''
    try {
      await work()
    } catch (e) {
      if (alive) error = errorText(e)
    } finally {
      if (alive) { busy = false; await refresh() }
    }
  }

  const bindRequest = () =>
    attempt(async () => {
      const target = account.trim()
      const result: any = await call('account/bind_request', { account: target })
      if (alive && target === account.trim()) { token = result.token; bindingQr = result.qr ?? '' }
    })

  const bindAccept = () =>
    attempt(async () => {
      const principal = status?.principal
      const bound = await call<{ state: string }>('account/bind_accept', { account: account.trim() })
      token = ''; bindingQr = ''
      if (bound?.state === 'pairing_required') deviceRequestQr.set({ state: bound.state, principal })
    })

  const pair = () =>
    attempt(async () => {
      const value = await call('device/pair_request', { role: member ? 'member' : 'administrator' })
      if (alive) { pairing = value; polling = true }
    })

  /** Ask to replace an administrator device: it approves this one in its place. */
  const succeed = () =>
    attempt(async () => {
      const value = await call('device/succession_request', { predecessor: predecessor.trim().toLowerCase() })
      if (alive) { succession = value; polling = true }
    })

  const joined = (automatic = false) => attempt(async () => {
    try {
      await call('session/unlock', automatic ? { pairing_poll: true } : {})
      polling = true
    } catch (e) {
      // The desktop reports a network failure inside unlock as UNAVAILABLE.
      if (!['DAEMON_DISCONNECTED', 'UNAVAILABLE', 'EXECUTION_UNKNOWN', 'POLICY_STALE', 'SYNC_BUSY'].includes(code(e))) polling = false
      throw e
    }
  })

  const recoveryCall = (method: string) =>
    attempt(async () => {
      if (method === 'recovery/complete' && !canComplete) return
      if (method === 'recovery/request' && (!recovery || recovery.enabled === false || recovery.pending)) return
      const params = method === 'recovery/complete' && pqKit.trim() ? { pq_kit: pqKit.trim() } : undefined
      const value = await call(method, params)
      if (alive && method !== 'recovery/complete') recovery = value
    })

  const resetContentRoot = () =>
    attempt(async () => {
      if (!resetConfirm) return
      await call('recovery/reset_content_root', { confirm: true })
      if (alive) { resetOpen = false; resetConfirm = false }
    })

  async function loadTargetQuota(targetAccount: string) {
    try {
      const info: any = await call('device/join_resolve', { target: targetAccount })
      if (!alive || status?.account !== targetAccount) return
      quotaInfo = info
      if (info?.quota_full) replaceOpen = true
    } catch {
      /* optional preflight */
    }
  }

  $effect(() => {
    const request = $deviceRequestQr
    if (!request || !status || busy) return
    if (status.principal !== request.principal) { deviceRequestQr.set(null); return }
    if (status.state !== request.state) return
    deviceRequestQr.set(null)
    if (request.state === 'no_account') direct = true
    else void pair()
  })

  $effect(() => {
    if (status?.state === 'pairing_required' && status?.account && quotaInfo?.account !== status.account) {
      quotaInfo = null
      void loadTargetQuota(status.account)
    }
  })

  onMount(() => {
    if (status?.state === 'root_required' && !status.setup_pending) polling = true
    if (recoverable) void recoveryCall('recovery/status')
    const off = onChange(['recovery/changed'], () => { if (recoverable) void recoveryCall('recovery/status') })
    const check = setInterval(() => {
      if (!document.hidden && !$accountJoinRequested && !busy && polling && recoverable) void joined(true)
    }, 5000)
    return () => { clearInterval(check); off() }
  })
</script>

{#if error}<Notice failure={error} tone="danger" testid="onboarding-error">{error}</Notice>{/if}
{#if status?.setup_pending}
  <Section title={t('accountSetup')} description={t(status.state === 'no_account' ? 'accountSetupUnconfirmed' : 'accountSetupHint')} icon="account" testid="account-setup">
    <button class={buttonClass('primary')} disabled={busy} onclick={create} data-testid="retry-account-setup">
      {t('continueAccountSetup')}
    </button>
  </Section>
{:else if status?.state === 'no_account'}
  <Section title={t('noAccount')} icon="add" testid="onboarding">
    <div class="grid gap-4">
      <div class="flex flex-wrap items-center gap-2 text-callout text-muted">{t('loginPrincipal')} <Id id={status.principal} full /></div>
      <button class={buttonClass('secondary', 'lg', 'justify-self-start')} disabled={busy} data-testid="create-account" onclick={create}>
        <Icon name="add" />{t('joinCreate')}
      </button>
      <Collapsible bind:open={direct} testid="join-account">
        {#snippet title()}<b class="text-body font-semibold">{t('joinShowRequest')}</b>{/snippet}
        <div class="grid gap-2 py-2">
          <p class="text-callout text-muted">{t('joinAccountHint')}</p>
          <div class="flex flex-wrap items-end gap-2">
            <TextField label={t('accountId')} bind:value={account} oninput={() => { token = ''; bindingQr = '' }} mono disabled={busy} class="min-w-48 flex-1" data-testid="bind-account" />
            <button class={buttonClass('secondary')} disabled={busy || !account.trim()} onclick={bindRequest}>{t(token ? 'refresh' : 'bindRequest')}</button>
          </div>
          {#if token}
            {#if bindingQr}<QrImage src={bindingQr} alt={t('bindRequest')} size={224} class="justify-self-start" testid="binding-qr" />{/if}
            <p>{t('principalShown')} <Id id={status.principal} full wrap /></p>
            <CopyButton class={buttonClass('secondary', 'sm', 'justify-self-start')} value={() => token} label={`${t('copy')} · ${t('requestToken')}`} />
            <Collapsible>
              {#snippet title()}{t('requestToken')}{/snippet}
              <p class="rounded-lg bg-surface px-2.5 py-2 font-mono text-code break-all select-all" data-testid="bind-token">{token}</p>
            </Collapsible>
            <button class={buttonClass('primary', 'md', 'justify-self-start')} disabled={busy} onclick={bindAccept}>{t('bindAccept')}</button>
          {/if}
        </div>
      </Collapsible>
    </div>
  </Section>
{:else if status?.state === 'pairing_required'}
  <Section title={t('pairingRequired')} icon="pair" testid="onboarding">
    <div class="grid gap-3">
      <div class="flex flex-wrap items-center gap-1.5 text-callout text-muted">
        {t('account')} {#if status.account}<Id id={status.account} />{:else}-{/if} · {t('device')} <Id id={status.device_id} />
        {#if quotaInfo?.device_limit != null}
          · <span>{t('deviceQuotaUsed', { used: quotaInfo.device_count ?? 0, limit: quotaInfo.device_limit })}</span>
        {/if}
      </div>
      {#if quotaInfo?.quota_full}
        <Notice tone="warn" testid="onboarding-quota-full">
          {quotaInfo.plan ? t('deviceQuotaFull', { plan: quotaInfo.plan, limit: quotaInfo.device_limit ?? 0 }) : t('deviceQuotaFullGeneric')}
        </Notice>
      {/if}
      <Checkbox bind:checked={member} disabled={busy} onCheckedChange={() => (pairing = null)}>{t('memberRole')}</Checkbox>
      <div class="flex flex-wrap gap-2">
        <button class={buttonClass('primary')} disabled={busy} data-testid="pair-request" onclick={pair}>{t(pairing ? 'refresh' : 'pairRequest')}</button>
        <button class={buttonClass('secondary')} disabled={busy} onclick={() => joined()}>{t('checkApproval')}</button>
      </div>
      {#if pairing}
        <Notice>
          <p>{t('pairHint')}</p>
          {#if pairing.code}
            <p class="mt-1.5">{t('joinCode')}: <b class="font-mono text-code tabular-nums" dir="ltr">{pairing.code}</b></p>
          {/if}
          {#if pairing.qr}
            <QrImage src={pairing.qr} alt={t('pairRequest')} size={224} class="mt-2" testid="pair-qr" />
          {/if}
          <p class="mt-1.5 font-mono text-code break-all select-all" data-testid="pair-token">{pairing.token}</p>
          <p class="mt-1.5">{t('device')}: <b class="font-mono text-code">{pairing.device_id}</b></p>
        </Notice>
      {/if}
      <Collapsible bind:open={replaceOpen} testid="succession-request">
        {#snippet title()}<b class="text-body font-semibold">{t('successionTitle')}</b>{/snippet}
        <div class="grid gap-2 py-2">
          <p class="text-callout text-muted">{t('successionRequestHint')}</p>
          {#if replaceableDevices.length > 0}
            <ul class="grid gap-1.5" data-testid="replaceable-device-list">
              {#each replaceableDevices as dev (dev.device_id)}
                {@const picked = predecessor.trim().toLowerCase() === dev.device_id}
                <li>
                  <button
                    type="button"
                    disabled={busy}
                    aria-pressed={picked}
                    onclick={() => { predecessor = dev.device_id; succession = null }}
                    class={cn(
                      'flex w-full flex-wrap items-center gap-2 rounded-lg border px-3 py-2 text-start transition-colors',
                      picked ? 'border-forest bg-pale' : 'border-line bg-surface hover:bg-wash'
                    )}
                  >
                    <span class="text-body font-medium">{dev.label || deviceRoleName(dev.role, t)}</span>
                    {#if dev.label}<Pill>{deviceRoleName(dev.role, t)}</Pill>{/if}
                    {#if dev.platform}<Pill>{dev.platform}</Pill>{/if}
                    <span class="ms-auto font-mono text-code text-muted">{dev.device_id.slice(0, 8)}…{dev.device_id.slice(-4)}</span>
                  </button>
                </li>
              {/each}
            </ul>
          {/if}
          <TextField label={t('successionPredecessor')} hint={t('successionPredecessorHint')} bind:value={predecessor} oninput={() => (succession = null)} mono disabled={busy} data-testid="succession-predecessor" />
          <button class={buttonClass('secondary', 'md', 'justify-self-start')} disabled={busy || !/^[0-9a-f]{64}$/.test(predecessor.trim().toLowerCase()) || !!succession} onclick={succeed} data-testid="succession-request-create">{t('successionRequest')}</button>
          {#if succession}
            <Notice testid="succession-request-made">
              <p>{t('successionRequestShown')}</p>
              {#if succession.qr}
                <QrImage src={succession.qr} alt={t('requestToken')} size={224} class="mt-2" testid="succession-qr" />
              {/if}
              <p class="mt-1.5">{t('device')}: <b class="font-mono text-code">{succession.device_id}</b></p>
              <p class="mt-1.5 flex flex-wrap gap-1">
                <Pill tone={succession.approval_key ? 'ok' : 'neutral'}>{t('successionApprovalKey')}: {succession.approval_key ? t('successionMade') : t('successionNotMade')}</Pill>
                <Pill tone={succession.cosigner ? 'ok' : 'neutral'}>{t('successionCosigner')}: {succession.cosigner ? t('successionMade') : t('successionNotMade')}</Pill>
              </p>
            </Notice>
            <TextArea label={t('requestToken')} readonly rows={3} value={succession.token} mono data-testid="succession-token-made" />
            <div class="flex flex-wrap gap-2">
              <CopyButton class={buttonClass('secondary')} value={() => succession.token} testid="succession-token-copy" label={t('copy')} />
              <button class={buttonClass('primary')} disabled={busy} onclick={() => joined()}>{t('checkApproval')}</button>
            </div>
          {/if}
        </div>
      </Collapsible>
    </div>
  </Section>
{:else if status?.state === 'root_required'}
  <Section title={t('accountSetup')} description={t('pairPreparingVault')} icon="account" testid="account-setup">
    <button class={buttonClass('primary')} disabled={busy} onclick={() => joined()} data-testid="retry-account-setup">
      {t('checkApproval')}
    </button>
  </Section>
{/if}
{#if status?.state === 'pairing_required' || (status?.state === 'root_required' && !status.setup_pending)}
  <Section title={t('recovery')} description={t('recoveryHint')} icon="recovery">
    <div class="grid gap-3">
      <p class="text-callout text-muted">{t('recoveryLimitsHint')}</p>
      <div class="flex flex-wrap gap-2">
        {#if status?.state === 'pairing_required'}
          <button class={buttonClass('secondary')} disabled={busy || !recovery || recovery.enabled === false || !!recovery.pending} data-testid="recovery-request" onclick={() => recoveryCall('recovery/request')}>{t('requestRecovery')}</button>
        {/if}
        <button class={buttonClass('primary')} disabled={busy || !canComplete} onclick={() => recoveryCall('recovery/complete')} data-testid="recovery-complete">{t('completeRecovery')}</button>
        {#if recovery?.can_reset_content_root}
          <button class={buttonClass('danger')} disabled={busy} onclick={() => { resetConfirm = false; resetOpen = true }} data-testid="recovery-reset-root">{t('pqResetContentRoot')}</button>
        {/if}
      </div>
      {#if recovery?.offline_recovery_enabled || recovery?.content_recovery === 'offline_pq_kit'}
        <SecretInput label={t('pqRecoveryKitInput')} hint={t('pqRecoveryKitInputHint')} multiline bind:value={pqKit} disabled={busy} testid="recovery-pq-kit" />
      {/if}
      {#if recovery}
        {#if recovery.enabled === false}<Notice>{t('recoveryOffHint')}</Notice>{/if}
        {#if recovery.pending}
          <Notice tone="warn" testid="recovery-pending">
            {t('pendingRecovery')} · {t('loginPrincipal')} <span class="font-mono">{recovery.pending.new_auth}</span> · {t('device')}
            <span class="font-mono">{recovery.pending.device_id.slice(0, 12)}</span>{recovery.pending.this_device ? ` (${t('thisDevice')})` : ''} ·
            {t('executeAfter')} {when(recovery.pending.execute_after)}
          </Notice>
        {:else}
          <p class="text-callout text-muted">{t('noRecovery')}</p>
        {/if}
      {/if}
    </div>
  </Section>
{/if}

<Dialog bind:open={() => resetOpen, (v) => { resetOpen = v; if (!v) resetConfirm = false }} title={t('pqResetContentRoot')} icon="recovery" dismissible={!busy} testid="recovery-reset-dialog">
  <div class="grid gap-4">
    <Notice tone="danger">{t('pqResetContentRootHint')}</Notice>
    <Checkbox bind:checked={resetConfirm} disabled={busy} testid="recovery-reset-confirm">{t('pqResetContentRootConfirm')}</Checkbox>
  </div>
  {#snippet footer()}
    <span class="flex-1"></span>
    <button class={buttonClass('secondary')} disabled={busy} onclick={() => { resetOpen = false; resetConfirm = false }}>{t('cancel')}</button>
    <button class={buttonClass('danger')} disabled={busy || !resetConfirm} data-testid="recovery-reset-submit" onclick={resetContentRoot}>{t('pqResetContentRoot')}</button>
  {/snippet}
</Dialog>
