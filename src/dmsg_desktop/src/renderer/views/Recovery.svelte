<script lang="ts">
  import { RadioGroup } from 'bits-ui'
  import { onDestroy, onMount, untrack } from 'svelte'
  import { refreshSettingsApprovals, settingsApprovals } from './settings-approvals.svelte'
  import { display, watchDisplays, type Mode } from '../display.svelte'
  import { noticeVisibility } from '../notification-visibility'
  import Checkbox from '../components/Checkbox.svelte'
  import CopyButton from '../components/CopyButton.svelte'
  import Dialog from '../components/Dialog.svelte'
  import DisplayNotice from '../components/DisplayNotice.svelte'
  import Radio from '../components/Radio.svelte'
  import SecretInput from '../components/SecretInput.svelte'
  import Segmented from '../components/Segmented.svelte'
  import TextArea from '../components/TextArea.svelte'
  import Fact from '../components/page/Fact.svelte'
  import Field from '../components/page/Field.svelte'
  import Group from '../components/page/Group.svelte'
  import Id from '../components/page/Id.svelte'
  import Notice from '../components/page/Notice.svelte'
  import Pill from '../components/page/Pill.svelte'
  import Section from '../components/page/Section.svelte'
  import { buttonClass } from '../components/ui'
  import { t } from '../i18n/index.svelte'
  import { bridge, call, code, errorText, onChange, single, when } from '../rpc'
  import { startLogin } from '../shell/login.svelte'

  let { status }: { status: any } = $props()
  type Pending = 'recovery' | 'cancel'
  type ContentMode = 'none' | 'offline_pq_kit' | 'vetkd_classic'
  type GeneratedKit = { kit_id: string; suite: string; rk_pub: string; digest: string; card_text: string; qr?: string | null }

  let alive = true
  onDestroy(() => { alive = false })
  let security = $state<any>(null)
  let loading = $state(true)
  let loadError = $state('')
  let error = $state('')
  let needsLogin = $state(false)
  let busy = $state(false)
  let open = $state(false)
  let enabled = $state(false)
  let days = $state('')
  let contentMode = $state<ContentMode>('none')
  let pqLock = $state(false)
  let generatedKit = $state<GeneratedKit | null>(null)
  let kitVerifyInput = $state('')
  let kitVerified = $state(false)
  let kitError = $state('')
  let kitRevision = 0

  const pending = untrack(() => settingsApprovals<Pending>('recovery', status))
  const pq = $derived(security?.pq ?? null)
  const currentMode = $derived<ContentMode>((pq?.content_recovery as ContentMode | undefined) ?? (security?.recovery_enabled ? 'vetkd_classic' : 'none'))
  const currentLock = $derived(!!pq?.pq_lock)
  const allVaultPq = $derived(!!pq?.all_vault_devices_pq)
  const blocked = $derived(busy || needsLogin || !security || !!loadError)
  const modeLabel = (mode: string) =>
    mode === 'offline_pq_kit' ? t('pqRecoveryKit') : mode === 'vetkd_classic' ? t('pqRecoveryClassic') : t('pqRecoveryNone')
  const keepingExistingKit = $derived(
    contentMode === 'offline_pq_kit' && !generatedKit && currentMode === 'offline_pq_kit' && !!pq?.offline_kit_id && !!pq?.offline_rk_pub
  )
  const kitReady = $derived(contentMode !== 'offline_pq_kit' || keepingExistingKit || (!!generatedKit && kitVerified))
  const changed = $derived(
    /^[1-7]$/.test(days) && (
      enabled !== security?.recovery_enabled ||
      (enabled && Number(days) * 86_400_000 !== security?.recovery_delay_ms) ||
      contentMode !== currentMode ||
      pqLock !== currentLock ||
      (contentMode === 'offline_pq_kit' && !!generatedKit)
    )
  )
  const canUpgradeRoot = $derived(
    !!pq?.all_vault_devices_pq && !!pq?.root_suite && pq.root_suite !== 'dmsg-root-v4' && !security?.recovery_updating
  )

  const reload = single(async (mode: Mode = 'swr') => {
    if (!alive) return
    try {
      const next: any = await display('account/security', {}, mode)
      if (!alive) return
      if (!open) {
        days = String(next.recovery_delay_ms / 86_400_000)
        enabled = next.recovery_enabled
        contentMode = (next.pq?.content_recovery as ContentMode | undefined) ?? (next.recovery_enabled ? 'vetkd_classic' : 'none')
        pqLock = !!next.pq?.pq_lock
      }
      security = next; needsLogin = false; loadError = ''
    } catch (e) {
      if (!alive) return
      needsLogin = code(e) === 'AUTH_REQUIRED'
      loadError = needsLogin ? '' : errorText(e)
    } finally { if (alive) loading = false }
    await refreshSettingsApprovals(pending, () => alive)
  })

  const reportNotice = noticeVisibility(() => security?.notification && status?.state === 'unlocked'
    ? { account: status.account, session: status.session, ...security.notification } : null, '[data-testid="pending-recovery"]')
  $effect(() => { void security?.notification; void status?.session; reportNotice() })

  function begin() {
    if (blocked) return
    enabled = security.recovery_enabled
    days = String(security.recovery_delay_ms / 86_400_000)
    contentMode = currentMode
    pqLock = currentLock
    generatedKit = null
    kitVerifyInput = ''
    kitVerified = false
    kitError = ''
    kitRevision++
    error = ''
    open = true
  }

  function setEnabled(next: boolean) {
    enabled = next
    if (!next && contentMode === 'vetkd_classic') contentMode = 'none'
  }

  function setPqLock(next: boolean) {
    pqLock = next
    if (next && contentMode === 'vetkd_classic') contentMode = 'none'
  }

  function setContentMode(next: string) {
    const picked = next as ContentMode
    contentMode = picked
    if (picked === 'vetkd_classic') pqLock = false
    if (picked !== 'offline_pq_kit') {
      generatedKit = null
      kitVerifyInput = ''
      kitVerified = false
      kitError = ''
      kitRevision++
    }
  }

  function editVerifyInput(next: string) {
    kitVerifyInput = next
    kitVerified = false
    kitError = ''
    kitRevision++
  }

  async function generateKit() {
    if (blocked) return
    const turn = ++kitRevision
    busy = true; error = ''; kitError = ''
    try {
      const made = await call<GeneratedKit>('recovery/generate_pq_kit')
      if (!alive || turn !== kitRevision) return
      generatedKit = made
      kitVerifyInput = ''
      kitVerified = false
    } catch (e) {
      if (alive && turn === kitRevision) kitError = errorText(e)
    } finally { if (alive) busy = false }
  }

  async function verifyKit() {
    if (blocked || !generatedKit || !kitVerifyInput.trim()) return
    const turn = ++kitRevision
    busy = true; kitError = ''
    try {
      await call('recovery/verify_pq_kit', {
        card_text: kitVerifyInput.trim(),
        kit_id: generatedKit.kit_id,
        rk_pub: generatedKit.rk_pub
      })
      if (!alive || turn !== kitRevision) return
      kitVerified = true
    } catch (e) {
      if (alive && turn === kitRevision) {
        kitVerified = false
        kitError = errorText(e)
      }
    } finally { if (alive) busy = false }
  }

  async function upgradePqRoot() {
    if (blocked) return
    busy = true; error = ''
    try {
      await call('account/upgrade_pq_root')
      if (alive) await reload('fresh')
    } catch (e) { if (alive) error = errorText(e) }
    finally { if (alive) busy = false }
  }

  async function ask(group: Pending, method?: string, params?: unknown) {
    if (blocked) return
    busy = true; error = ''
    try {
      const id = pending[group] || (method && (await call<any>(method, params)).id)
      if (!id) return
      pending[group] = id
      if (!alive) return
      await bridge(() => window.dmsg.openApproval(id))
      if (!alive) return
      open = false
      generatedKit = null
      kitVerifyInput = ''
      kitVerified = false
      void reload()
    } catch (e) { if (alive) error = errorText(e) }
    finally { if (alive) busy = false }
  }

  function submit() {
    if (!changed || !kitReady || pending.recovery) return
    const kit_id = contentMode === 'offline_pq_kit' ? (generatedKit?.kit_id ?? pq?.offline_kit_id ?? null) : null
    const rk_pub = contentMode === 'offline_pq_kit' ? (generatedKit?.rk_pub ?? pq?.offline_rk_pub ?? null) : null
    return ask('recovery', 'account/pq_recovery_policy', {
      takeover_enabled: enabled,
      days: enabled ? Number(days) : Math.round(security.recovery_delay_ms / 86_400_000),
      content_recovery: contentMode,
      ...(kit_id && rk_pub ? { kit_id, rk_pub } : {}),
      pq_lock: pqLock
    })
  }

  onMount(() => {
    void reload()
    const off = onChange(['approval/changed', 'session/changed', 'recovery/changed'], reload)
    const stop = watchDisplays(['account'], (mode) => reload(mode))
    return () => { off(); stop() }
  })
</script>

{#snippet receipt(group: Pending)}
  {#if pending[group]}
    <Notice tone="info" class="mt-3" testid={`security-pending-${group}`}>
      {t('securityApprovalPending')}
      {#snippet action()}<button class={buttonClass('subtle', 'xs')} disabled={blocked} onclick={() => ask(group)}>{t('securityViewApproval')}</button>{/snippet}
    </Notice>
  {/if}
{/snippet}

<DisplayNotice methods={['account/security']} />
{#if loadError}
  <Notice failure={loadError} tone="danger">{loadError}
    {#snippet action()}<button class={buttonClass('subtle', 'xs')} disabled={busy} onclick={() => reload('fresh')}>{t('retry')}</button>{/snippet}
  </Notice>
{/if}
{#if error && !open}<Notice failure={error} tone="danger">{error}</Notice>{/if}
{#if needsLogin}
  <Notice>{t('securityNeedsLogin')}
    {#snippet action()}<button class={buttonClass('primary', 'sm')} onclick={() => startLogin()}>{t('login')}</button>{/snippet}
  </Notice>
{/if}
{#if loading && !security}<p role="status" class="text-body text-muted">{t('loading')}</p>{/if}
{#if security}
  <p class="px-5 text-callout leading-relaxed text-muted" data-testid="recovery-preparation">{t('recoveryPreparation')}</p>
  {#if pq}
    <Section title={t('pqProtection')} icon="lock" testid="security-pq">
      <div class="mb-2 flex flex-wrap items-center gap-2">
        <Pill tone={pq.pq_root_strict ? 'forest' : 'neutral'}>{t(pq.pq_root_strict ? 'pqStrictActive' : 'pqStandardMode')}</Pill>
        {#if pq.pq_lock}<Pill tone="ok">{t('pqLock')}</Pill>{/if}
      </div>
      <Group>
        {#if pq.pq_since_generation != null}
          <Fact label={t('pqProtection')}>{t('pqSinceGeneration', { n: pq.pq_since_generation })}</Fact>
        {/if}
        <Fact label={t('pqLock')}>{t(pq.pq_lock ? 'on' : 'off')}</Fact>
        <Fact label={t('pqContentRecovery')}>
          {modeLabel(currentMode)}
          {#if currentMode === 'offline_pq_kit'}
            <Pill tone={pq.offline_recovery_ready ? 'ok' : 'warn'}>{t(pq.offline_recovery_ready ? 'pqRecoveryKitReady' : 'pqRecoveryKitPending')}</Pill>
          {/if}
        </Fact>
      </Group>
      {#if pq.devices_without_pq > 0}
        <Notice tone="warn" class="mt-3" testid="pq-devices-need-update">{t('pqDevicesNeedUpdate', { n: pq.devices_without_pq })}</Notice>
      {/if}
      {#if canUpgradeRoot}
        <button class={buttonClass('secondary', 'sm', 'mt-3')} disabled={blocked} data-testid="pq-upgrade-root" onclick={upgradePqRoot}>{t('pqUpgradeRoot')}</button>
      {/if}
    </Section>
  {/if}
  <Section title={t('onChainRecovery')} description={t(security.recovery_enabled ? 'recoveryOnHint' : 'recoveryOffHint')} icon="recovery" testid="security-recovery">
    <div class="mb-2"><Pill tone={security.recovery_enabled ? 'forest' : 'neutral'}>{t(security.recovery_enabled ? 'on' : 'off')}</Pill></div>
    {#if security.recovery_updating}<Notice tone="warn" class="mb-3">{t('recoveryUpdating')}</Notice>{/if}
    {#if security.recovery_enabled}<Group><Fact label={t('recoveryDays')}>{t('daysN', { n: security.recovery_delay_ms / 86_400_000 })}</Fact></Group>{/if}
    <button class={buttonClass('secondary', 'sm', 'mt-3')} disabled={blocked || !!pending.recovery} aria-label={`${t('edit')} · ${t('recovery')}`} data-testid="security-recovery-edit" onclick={begin}>{t('edit')}</button>
    {@render receipt('recovery')}
  </Section>
  {#if security.pending_recovery}
    <Section title={t('pendingRecovery')} icon="recovery" testid="pending-recovery">
      <Group>
        <Fact label={t('loginPrincipal')}><Id id={security.pending_recovery.new_auth} full /></Fact>
        <Fact label={t('executeAfter')}>{when(security.pending_recovery.execute_after)}</Fact>
        {#if security.pending_recovery.expires_at}<Fact label={t('expires')}>{when(security.pending_recovery.expires_at)}</Fact>{/if}
      </Group>
      <button class={buttonClass('danger', 'sm', 'mt-3')} disabled={blocked || !!pending.cancel} data-testid="recovery-cancel" onclick={() => ask('cancel', 'recovery/dispute', {})}>{t('disputeRecovery')}</button>
      {@render receipt('cancel')}
    </Section>
  {:else}<p class="px-5 text-callout text-muted" data-testid="recovery-empty">{t('noRecovery')}</p>{/if}
{/if}

<Dialog bind:open={() => open, (value) => { open = value; if (!value) { error = ''; kitError = ''; generatedKit = null; kitVerifyInput = ''; kitVerified = false } }} title={t('pqRecoveryPolicy')} description={t('securityApprovalHint')} icon="recovery" dismissible={!busy} testid="security-editor">
  <div class="grid gap-4">
    {#if error}<Notice failure={error} tone="danger" testid="security-editor-error">{error}</Notice>{/if}
    {#if needsLogin || loadError}<Notice tone="warn">{needsLogin ? t('securityNeedsLogin') : loadError}</Notice>{/if}
    <Checkbox checked={enabled} onCheckedChange={setEnabled} disabled={blocked || !!pending.recovery} testid="recovery-enabled">{t('pqTakeoverEnabled')}</Checkbox>
    {#if enabled}
      <Notice tone="warn">{t('pqTakeoverAuthorityWarning')}</Notice>
      <Field label={t('recoveryDays')}><Segmented bind:value={days} disabled={blocked || !!pending.recovery} label={t('recoveryDelay')} options={['1', '2', '3', '4', '5', '6', '7'].map((d) => ({ value: d, label: d }))} testid="recovery-days" /></Field>
    {/if}
    <Field label={t('pqContentRecovery')}>
      <RadioGroup.Root value={contentMode} onValueChange={setContentMode} disabled={blocked || !!pending.recovery} class="grid gap-2" data-testid="recovery-content-mode">
        <Radio value="none" disabled={blocked || !!pending.recovery} testid="recovery-mode-none">{t('pqRecoveryNone')}</Radio>
        <Radio value="offline_pq_kit" disabled={blocked || !!pending.recovery} testid="recovery-mode-kit">{t('pqRecoveryKit')}</Radio>
        <Radio value="vetkd_classic" disabled={blocked || !!pending.recovery || pqLock || !enabled} testid="recovery-mode-classic">{t('pqRecoveryClassic')}</Radio>
      </RadioGroup.Root>
    </Field>
    {#if contentMode === 'offline_pq_kit'}
      <div class="grid gap-3 rounded-xl border border-line bg-paper p-3" data-testid="pq-kit-setup">
        <div class="flex flex-wrap items-center gap-2">
          <button class={buttonClass('secondary', 'sm')} disabled={blocked || !!pending.recovery} data-testid="pq-kit-generate" onclick={generateKit}>{t('pqRecoveryKitGenerate')}</button>
          {#if keepingExistingKit && !generatedKit}
            <Pill tone={pq?.offline_recovery_ready ? 'ok' : 'warn'}>{t(pq?.offline_recovery_ready ? 'pqRecoveryKitReady' : 'pqRecoveryKitPending')}</Pill>
          {/if}
        </div>
        {#if kitError}<Notice failure={kitError} tone="danger" testid="pq-kit-error">{kitError}</Notice>{/if}
        {#if generatedKit}
          <Notice tone="warn">{t('pqRecoveryKitHint')}</Notice>
          {#if generatedKit.qr}
            <img src={generatedKit.qr} alt={t('pqRecoveryKit')} width="184" height="184" class="max-w-full justify-self-center rounded-lg bg-white p-2 [image-rendering:pixelated]" data-testid="pq-kit-qr" />
          {/if}
          <TextArea label={t('pqRecoveryKit')} readonly rows={3} value={generatedKit.card_text} mono data-testid="pq-kit-card" />
          <CopyButton class={buttonClass('secondary', 'sm', 'justify-self-start')} value={() => generatedKit!.card_text} testid="pq-kit-copy" label={t('copy')} />
          <SecretInput label={t('pqRecoveryKitVerifyLabel')} hint={t('pqRecoveryKitVerifyHint')} multiline bind:value={() => kitVerifyInput, editVerifyInput} disabled={blocked || !!pending.recovery} testid="pq-kit-verify-input" />
          <div class="flex flex-wrap items-center gap-2">
            <button class={buttonClass('secondary', 'sm')} disabled={blocked || !kitVerifyInput.trim() || !!pending.recovery} data-testid="pq-kit-verify" onclick={verifyKit}>{t('pqRecoveryKitVerifyAction')}</button>
            {#if kitVerified}<Pill tone="ok" testid="pq-kit-verified">{t('pqRecoveryKitVerified')}</Pill>{/if}
          </div>
        {/if}
      </div>
    {/if}
    <Checkbox checked={pqLock} onCheckedChange={setPqLock} disabled={blocked || !!pending.recovery || !allVaultPq || contentMode === 'vetkd_classic'} testid="recovery-pq-lock">{t('pqLock')}</Checkbox>
    <p class="text-callout text-muted">{t('pqLockHint')}</p>
    {#if currentLock && !pqLock}<Notice tone="danger" testid="pq-unlock-warning">{t('pqUnlockWarning')}</Notice>{/if}
    {#if !allVaultPq && (pq?.devices_without_pq ?? 0) > 0}<Notice tone="warn">{t('pqDevicesNeedUpdate', { n: pq.devices_without_pq })}</Notice>{/if}
    {@render receipt('recovery')}
  </div>
  {#snippet footer()}
    {#if !changed}<span class="text-callout text-muted" role="status">{t('securityUnchanged')}</span>{/if}
    <span class="flex-1"></span>
    <button class={buttonClass('secondary')} disabled={busy} onclick={() => { open = false; error = '' }}>{t('cancel')}</button>
    <button class={buttonClass('primary')} disabled={blocked || !changed || !kitReady || !!pending.recovery} data-testid="security-submit" onclick={submit}>{t('submit')}</button>
  {/snippet}
</Dialog>
