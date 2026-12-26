<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte'
  import { refreshSettingsApprovals, settingsApprovals } from './settings-approvals.svelte'
  import { display, watchDisplays, type Mode } from '../display.svelte'
  import DisplayNotice from '../components/DisplayNotice.svelte'
  import Dialog from '../components/Dialog.svelte'
  import { deviceCapabilities, deviceCapabilityName, deviceRoleName, sameSelection } from './security'
  import Checkbox from '../components/Checkbox.svelte'
  import Collapsible from '../components/Collapsible.svelte'
  import Icon from '../components/Icon.svelte'
  import TextField from '../components/TextField.svelte'
  import Id from '../components/page/Id.svelte'
  import Notice from '../components/page/Notice.svelte'
  import Pill from '../components/page/Pill.svelte'
  import Section from '../components/page/Section.svelte'
  import { buttonClass, cn } from '../components/ui'
  import { t } from '../i18n/index.svelte'
  import { ago, bridge, call, errorText, onChange, singleMode, when } from '../rpc'
  import DeviceTransfer from './DeviceTransfer.svelte'
  import DeviceAuthorization from './DeviceAuthorization.svelte'
  import Succession from './Succession.svelte'

  /**
   * The account's devices as the user home certified them; changes are
   * approval requests. Below them, what only this device holds, handing a
   * device over to a new one, and transfers between devices.
   */
  let { status, go }: { status: any; go?: (path: string) => void } = $props()
  let transfer = $state<DeviceTransfer>()

  let alive = true
  onDestroy(() => { alive = false })
  let view = $state<any>(null)
  let quota = $state<{ device_count?: number; device_limit?: number | null; plan?: string | null; quota_full?: boolean } | null>(null)
  let editing = $state<string | null>(null)
  let chosen = $state<string[]>([])
  let labelDraft = $state('')
  let savingLabel = $state(false)
  let error = $state('')
  let busy = $state(false)
  let loadError = $state('')
  const pending = untrack(() => settingsApprovals<string>('devices', status))
  const target = $derived(view?.devices.find((device: any) => device.device_id === editing))
  const grantable = (capabilities: string[]) => capabilities.filter(c => deviceCapabilities.has(c))
  const editable = $derived(status?.state === 'unlocked' && !!target && !target.revoked_at && !loadError && !pending[editing ?? ''])
  const canRename = $derived(status?.state === 'unlocked' && !!target && !target.revoked_at && !loadError && !busy && !savingLabel)
  const labelChanged = $derived(!!target && labelDraft.trim() !== (target.label ?? ''))
  const changed = $derived(!!target && !sameSelection(chosen, grantable(target.capabilities)))
  const canSubmit = $derived(editable && changed && !busy)

  const reload = singleMode(async (mode: Mode = 'swr') => {
    if (!alive) return
    try {
      const next = await display('account/show', {}, mode)
      if (!alive) return
      if (target) {
        const updated = next.devices.find((device: any) => device.device_id === editing)
        if (updated && !changed) chosen = grantable(updated.capabilities)
        if (updated && !labelChanged) labelDraft = updated.label ?? ''
      }
      view = next
      loadError = ''
      if (status?.state === 'unlocked') {
        void call<any>('device/quota').then((q) => { if (alive) quota = q }).catch(() => {})
      }
      await refreshSettingsApprovals(pending, () => alive)
    } catch (e) {
      if (!alive) return
      loadError = errorText(e)
    }
  })

  async function saveLabel() {
    if (!editing || !canRename || !labelChanged) return
    savingLabel = true
    error = ''
    try {
      await call('device/label_set', { device: editing, label: labelDraft.trim() })
      if (alive) await reload('fresh')
    } catch (e) {
      if (alive) error = errorText(e)
    } finally {
      if (alive) savingLabel = false
    }
  }

  /** The approval window shows the device and decides. */
  async function ask(method: string, params: { device: string; capabilities?: string[] }) {
    if (busy || loadError) return
    if (method === 'device/capabilities' && !canSubmit) return
    busy = true
    error = ''
    try {
      const id = pending[params.device] || (await call<any>(method, params)).id
      pending[params.device] = id
      if (!alive) return
      await bridge(() => window.dmsg.openApproval(id))
      if (alive) { editing = null; void reload() }
    } catch (e) {
      if (!alive) return
      error = errorText(e)
    } finally {
      if (alive) busy = false
    }
  }

  function edit(device: any) {
    if (busy || savingLabel) return
    error = ''
    editing = editing === device.device_id ? null : device.device_id
    chosen = grantable(device.capabilities)
    labelDraft = device.label ?? ''
  }

  async function showPending(device: string) {
    const id = pending[device]
    if (busy || !id) return
    busy = true
    try {
      await bridge(() => window.dmsg.openApproval(id))
      if (alive) { error = ''; if (editing === device) editing = null }
    }
    catch (e) { if (alive) error = errorText(e) }
    finally { if (alive) busy = false }
  }

  onMount(() => {
    void reload()
    const off = onChange(['approval/changed', 'session/changed', 'sync/changed'], reload)
    const stop = watchDisplays(['account-summary'], (mode) => reload(mode))
    return () => { off(); stop() }
  })
</script>
<DisplayNotice methods={['account/show']} />

{#if loadError}<Notice failure={loadError} tone="danger">{loadError}
  {#snippet action()}<button class={buttonClass('subtle', 'xs')} disabled={busy} onclick={() => reload('fresh')}>{t('retry')}</button>{/snippet}
</Notice>{/if}
{#if error && !editing}<Notice failure={error} tone="danger">{error}</Notice>{/if}
{#if !view && !loadError}<p class="px-5 text-body text-muted" role="status">{t('loading')}</p>{/if}
{#if view}
  <Section title={t('devices')} description={t('devicesRevokeHint')} icon="device" flush testid="devices">
    {#if status?.state === 'unlocked'}
      <div class="flex flex-wrap items-center justify-between gap-2 px-5 pb-4">
        <DeviceAuthorization account={status?.account} disabled={busy || !!loadError} canInvite={view.devices.some((device: any) => device.current && !device.revoked_at && device.role === 'Administrator' && device.capabilities.includes('RootManage'))} />
        {#if quota?.device_limit != null}
          <Pill tone={quota.quota_full ? 'warn' : 'neutral'}>{t('deviceQuotaUsed', { used: quota.device_count ?? 0, limit: quota.device_limit })}</Pill>
        {/if}
      </div>
    {/if}
    <ul class="divide-y divide-line">
      {#each view.devices as device (device.device_id)}
        {@const capabilityCount = `${t('capabilities')} · ${grantable(device.capabilities).length}`}
        <li class="px-5 py-3.5">
          <div class="flex flex-wrap items-start gap-3">
            <span class={cn('grid size-9 shrink-0 place-items-center rounded-xl', device.current ? 'bg-forest/12 text-forest' : 'bg-wash text-muted')}>
              <Icon name="device" />
            </span>
            <div class="min-w-48 flex-1">
              <div class="flex flex-wrap items-center gap-1.5">
                <span class="text-body font-medium">{device.label || deviceRoleName(device.role, t)}</span>
                {#if device.label}<Pill>{deviceRoleName(device.role, t)}</Pill>{/if}
                {#if device.platform}<Pill>{device.platform}</Pill>{/if}
                {#if device.current}<Pill tone="forest">{t('thisDevice')}</Pill>{/if}
                {#if device.revoked_at}<Pill tone="danger">{t('revokedAt')} {when(device.revoked_at)}</Pill>{/if}
              </div>
              <p class="mt-0.5 flex flex-wrap items-center gap-x-1.5 text-callout text-muted">
                <Id id={device.device_id} />
                <span title={when(device.added_at)}>{t('addedAt')} {ago(device.added_at)}</span>
              </p>
            </div>
            <div class="flex shrink-0 gap-1.5">
              <button class={buttonClass('subtle', 'xs')} disabled={busy} aria-label={`${capabilityCount} · ${device.current ? t('thisDevice') : deviceRoleName(device.role, t)} · ${device.device_id.slice(0, 12)}`} aria-haspopup="dialog" onclick={() => edit(device)} data-testid="device-capabilities">
                {capabilityCount}
              </button>
              {#if !device.current && !device.revoked_at && status?.state === 'unlocked'}
                <button class={buttonClass('danger', 'xs')} disabled={busy || !!loadError || !!pending[device.device_id]} data-testid="revoke-device" aria-label={`${t('revoke')} · ${device.device_id.slice(0,12)}`} onclick={() => ask('device/revoke', { device: device.device_id })}>
                  {t('revoke')}
                </button>
              {/if}
            </div>
          </div>
          {#if pending[device.device_id]}
            <Notice>{t('securityApprovalPending')}
              {#snippet action()}<button class={buttonClass('subtle', 'xs')} disabled={busy} onclick={() => showPending(device.device_id)}>{t('securityViewApproval')}</button>{/snippet}
            </Notice>
          {/if}
        </li>
      {/each}
    </ul>
    <Collapsible class="mt-3 px-5" testid="devices-technical">
      {#snippet title()}<span class="text-callout text-muted">{t('technicalDetails')}</span>{/snippet}
      <p class="flex flex-wrap gap-x-3 pb-1 text-callout text-muted" data-testid="security-snapshot">
        <span class="inline-flex items-center gap-1"><Icon name="verified" class="size-3.5 text-ok" />{t('snapshotChecked')}</span>
        <span>{t('accountVersion')} {view.account_version}</span>
        <span>{t('securityEpoch')} {view.security_epoch}</span>
        <span>{t('rootGeneration')} {view.root_generation}</span>
      </p>
      <ul class="grid gap-1 pb-1 text-callout text-muted">
        {#each view.devices.filter((device: any) => device.added_by) as device (device.device_id)}
          <li class="flex flex-wrap items-center gap-x-1.5"><Id id={device.device_id} /> {t('addedBy')} <Id id={device.added_by} /></li>
        {/each}
      </ul>
    </Collapsible>
  </Section>
{/if}
{#if status?.state === 'unlocked'}
  <Succession {go} onTransfer={(role, task) => (role === 'receive' ? transfer?.receive(task) : transfer?.send(task))} />
  <DeviceTransfer bind:this={transfer} />
{/if}

<Dialog bind:open={() => editing !== null, (open) => { if (!open) { editing = null; error = '' } }} title={t('capabilities')} description={editable ? t('securityApprovalHint') : undefined} icon="device" dismissible={!busy && !savingLabel} testid="device-editor">
  <div class="grid gap-3">
    {#if error}<Notice failure={error} tone="danger">{error}</Notice>{/if}
    {#if target?.revoked_at}<Notice tone="warn">{t('revokedAt')} {when(target.revoked_at)}</Notice>{/if}
    {#if editing && target}
      <div class="flex flex-wrap items-center gap-2"><Pill>{deviceRoleName(target.role, t)}</Pill>
        {#if target.platform}<Pill>{target.platform}</Pill>{/if}
        {#if target.current}<Pill tone="forest">{t('thisDevice')}</Pill>{/if}<Id id={editing} full wrap /></div>
      {#if !target.revoked_at && status?.state === 'unlocked'}
        <div class="flex flex-wrap items-end gap-2">
          <TextField label={t('deviceName')} hint={t('deviceNameHint')} bind:value={labelDraft} disabled={busy || savingLabel} class="min-w-44 flex-1" data-testid="device-name-input" />
          <button class={buttonClass('secondary', 'sm')} disabled={!canRename || !labelChanged} onclick={saveLabel} data-testid="device-name-save">{t('save')}</button>
        </div>
      {/if}
      {#if pending[editing]}<Notice>{t('securityApprovalPending')}
        <button class={buttonClass('secondary', 'sm')} disabled={busy} onclick={() => showPending(editing!)}>{t('securityViewApproval')}</button></Notice>{/if}
    {/if}
    {#if editable}
      {#each deviceCapabilities as [capability, label] (capability)}
        <Checkbox checked={chosen.includes(capability)} disabled={busy} onCheckedChange={(on) => (chosen = on ? [...chosen, capability] : chosen.filter(c => c !== capability))}>
          <span title={capability}>{t(label)}</span>
        </Checkbox>
      {/each}
    {:else if target}
      <div class="flex flex-wrap gap-1.5" data-testid="device-capabilities-readonly">
        {#each grantable(target.capabilities) as capability (capability)}<Pill tone="ok">{deviceCapabilityName(capability, t)}</Pill>{:else}<span class="text-muted">—</span>{/each}
      </div>
    {/if}
  </div>
  {#snippet footer()}
    {#if editable && !changed}<span class="text-callout text-muted">{t('securityUnchanged')}</span>{/if}
    <span class="flex-1"></span>
    <button class={buttonClass('secondary')} disabled={busy} onclick={() => { editing = null; error = '' }}>{t(editable ? 'cancel' : 'close')}</button>
    {#if editable}<button class={buttonClass('primary')} disabled={!canSubmit} data-testid="capabilities-submit" onclick={() => ask('device/capabilities', { device: editing!, capabilities: chosen })}>{t('submit')}</button>{/if}
  {/snippet}
</Dialog>
