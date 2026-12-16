<script lang="ts">
  import { onDestroy, onMount } from 'svelte'
  import type { AppUpdates } from '../../shared/contract'
  import Progress from '../components/Progress.svelte'
  import Icon from '../components/Icon.svelte'
  import Tooltip from '../components/Tooltip.svelte'
  import { toast } from '../components/toast.svelte'
  import { iconButtonClass, buttonClass, cn } from '../components/ui'
  import { sessionLabel, t } from '../i18n/index.svelte'
  import { bridge, errorText, onChange, size, when } from '../rpc'
  import { syncShown, syncState } from '../sync-state'
  import { lock, nextStep, sync, unlocking } from './session'

  /**
   * The gate rail at the foot of the sidebar: the step that opens the device
   * when it is not unlocked, what has not reached the relay yet, background
   * online while it is on (PRD §6–§7 ask for both to stay in view), in-flight
   * or downloaded app updates, and the Lock button while it is unlocked. A
   * lost daemon covers the whole window.
   */
  let { status, collapsed = false, mod }: { status: any; collapsed?: boolean; mod: string } = $props()

  let alive = true
  onDestroy(() => { alive = false })
  let requested = $state(false)
  let now = $state(Date.now())
  /** Active app update progress or ready restart, kept in view rather than only in the tray or About. */
  let updateInfo = $state<AppUpdates | null>(null)
  let applyingUpdate = $state(false)
  let updateSeq = 0
  const readUpdate = () => {
    const seq = ++updateSeq
    void bridge(() => window.dmsg.updates()).then(
      (info) => { if (alive && seq === updateSeq) updateInfo = info },
      () => {}
    )
  }
  onMount(() => {
    readUpdate()
    return onChange(['updates/changed'], readUpdate)
  })
  const update = $derived(updateInfo?.state ?? null)
  const updateBusy = $derived(applyingUpdate || !!updateInfo?.applying)
  const updateShown = $derived(
    update && (update.kind === 'downloading' || update.kind === 'ready' || update.kind === 'available')
      ? update
      : null
  )
  const updateLabel = $derived(
    !updateShown ? ''
      : updateShown.kind === 'ready' ? t('restartToUpdate')
      : updateShown.kind === 'downloading' ? t('updateDownloading', { version: updateShown.version })
      : t('updateAvailable', { version: updateShown.version })
  )
  const updateHint = $derived(
    !updateShown ? ''
      : updateShown.kind === 'ready' ? `${t('restartToUpdate')} · ${t('updateReady', { version: updateShown.version })}`
      : updateLabel
  )

  async function onUpdateClick() {
    if (!updateShown) return
    if (updateShown.kind !== 'ready') {
      location.hash = '/settings/about'
      return
    }
    if (updateBusy) return
    applyingUpdate = true
    try {
      await bridge(() => window.dmsg.applyUpdate())
    } catch (e) {
      if (alive) toast(() => errorText(e))
    } finally {
      if (alive) applyingUpdate = false
    }
  }
  let syncingSince = $state<number | undefined>()
  $effect(() => {
    if (!status?.syncing) syncingSince = undefined
    else if (syncingSince === undefined) syncingSince = Date.now()
  })
  const syncing = $derived(syncShown(status, requested, syncingSince, now))

  const session = $derived<string>(status?.state ?? '')
  const unlocked = $derived(session === 'unlocked')
  /** A login, an unlock or the setup: what opens the device from here. */
  const step = $derived(nextStep(status))
  const sessionAction = $derived($unlocking ? t('unlocking') : unlocked ? t('lock') : step ? t(step.label) : '')
  const sessionHint = $derived([sessionLabel(session), sessionAction].filter(Boolean).join(' · '))
  const presentation = $derived(syncState({ ...status, syncing }, now))
  const needsClock = $derived(!!status?.syncing || requested || presentation.coolingDown || !!presentation.retryAt)
  $effect(() => {
    if (!needsClock) return
    now = Date.now()
    const timer = setInterval(() => { now = Date.now() }, 1000)
    return () => clearInterval(timer)
  })
  const pending = $derived(presentation.pending)
  const failed = $derived(presentation.failed)
  const transient = $derived(presentation.transient)
  const syncText = $derived(t(presentation.label, { n: pending }))
  const syncLabel = $derived(`${t('sync')} · ${syncText}`)
  const showPending = $derived(pending > 0 && presentation.label !== 'syncPending')
  const lastSuccess = $derived(presentation.okAt ? t('syncLastSuccess', { time: when(presentation.okAt) }) : t('localOnlyNever'))
  const retryText = $derived(presentation.retryAt ? t('syncRetryAt', { time: when(presentation.retryAt) }) : '')
  const syncHint = $derived([syncText, presentation.initial && syncing ? t(presentation.stage) : '', showPending ? t('syncPending', { n: pending }) : '', lastSuccess, retryText, t('syncScope')].filter(Boolean).join(' · '))

  async function syncNow() {
    if (syncing || presentation.coolingDown) return
    requested = true
    try { await sync() } finally { requested = false }
  }
</script>

{#if collapsed}
  <div class="flex flex-col items-center gap-1 pb-1" data-testid="gate-rail">
    <Tooltip
      content={sessionHint}
      side="right"
    >
      {#snippet children(props)}
        <button
          {...props}
          class={iconButtonClass('ghost', 'md', 'relative')}
          aria-label={sessionHint}
          disabled={$unlocking}
          aria-busy={$unlocking}
          onclick={() => (unlocked ? lock() : step?.run())}
          data-testid="gate-toggle"
        >
          <Icon name={$unlocking ? 'pending' : unlocked ? 'unlock' : 'lock'} class={$unlocking ? 'motion-safe:animate-spin' : ''} />
        </button>
      {/snippet}
    </Tooltip>
    {#if status?.account}
      <Tooltip content={syncHint} side="right">
        {#snippet children(props)}
          <button {...props} class={iconButtonClass('ghost', 'md', 'relative')} aria-label={syncLabel} disabled={syncing || $unlocking || presentation.paused || presentation.coolingDown} onclick={syncNow} data-testid="gate-sync">
            <Icon name={syncing ? 'pending' : 'sync'} class={cn(syncing && 'motion-safe:animate-spin', failed && (transient ? 'text-warn' : 'text-danger'))} />
            {#if pending}<span class="absolute top-1.5 end-1.5 size-1.5 rounded-full bg-gem"></span>{/if}
          </button>
        {/snippet}
      </Tooltip>
    {/if}
    {#if updateShown}
      <Tooltip content={updateHint} side="right">
        {#snippet children(props)}
          <button
            {...props}
            class={iconButtonClass('ghost', 'md', 'relative text-forest')}
            aria-label={updateHint}
            disabled={updateShown.kind === 'ready' && updateBusy}
            aria-busy={updateShown.kind === 'downloading' || (updateShown.kind === 'ready' && updateBusy)}
            onclick={onUpdateClick}
            data-testid="gate-update"
            data-state={updateShown.kind}
          >
            <Icon name={updateShown.kind === 'downloading' || updateBusy ? 'pending' : 'download'} class={updateShown.kind === 'downloading' || updateBusy ? 'motion-safe:animate-spin' : ''} />
            {#if updateShown.kind === 'ready' && !updateBusy}<span class="absolute top-1.5 end-1.5 size-1.5 rounded-full bg-forest"></span>{/if}
          </button>
        {/snippet}
      </Tooltip>
    {/if}
    {#if status?.background_online}
      <Tooltip content={`${t('backgroundOnline')} · ${t('on')}`} side="right">
        {#snippet children(props)}
          <span {...props} class="grid size-8 place-items-center text-gem"><Icon name="background" /></span>
        {/snippet}
      </Tooltip>
    {/if}
  </div>
{:else}
  <div class="grid min-w-0 grid-cols-1 gap-2 border-t border-line py-2.5 ps-3 pe-2 text-callout" data-testid="gate-rail">
    {#if step}
      <!-- Keep the state and action on separate rows in every language. -->
      <div class="grid min-w-0 gap-2">
        <span class="flex min-w-0 items-center gap-2">
          <Icon name="lock" class="shrink-0 text-faint" />
          <b class="font-semibold" data-testid="gate-state">{session ? sessionLabel(session) : '-'}</b>
        </span>
        <button class={buttonClass(session === 'logged_out' ? 'primary' : 'secondary', 'xs', 'h-auto min-h-7 w-full min-w-0 whitespace-normal py-1')} disabled={$unlocking} aria-busy={$unlocking} onclick={step.run} data-testid="gate-unlock">
          {$unlocking ? t('unlocking') : t(step.label)}
        </button>
      </div>
    {/if}
    {#if status?.account}
      <Tooltip content={syncHint}>
        {#snippet children(props)}
          <button
            {...props}
            class={buttonClass('ghost', 'xs', '-my-0.5 h-auto min-h-6 justify-start gap-2 px-0 text-start whitespace-normal')}
            onclick={syncNow}
            aria-label={syncLabel}
            disabled={syncing || $unlocking || presentation.paused || presentation.coolingDown}
            data-testid="gate-sync"
          >
            <Icon name={syncing ? 'pending' : 'sync'} class={cn('shrink-0 text-faint', syncing && 'motion-safe:animate-spin', failed && (transient ? 'text-warn' : 'text-danger'))} />
            <span role="status" class={cn(syncing && 'shimmer', failed && (transient ? 'text-warn' : 'text-danger'))}>{syncText}</span>
          </button>
        {/snippet}
      </Tooltip>
      {#if presentation.initial && !presentation.paused}
        <div class="grid gap-1.5 ps-6 text-caption text-faint" data-testid="gate-sync-initial">
          {#if syncing}
            <Progress value={presentation.progress?.total > 0 ? presentation.progress.entries : null} max={presentation.progress?.total || 100} label={t(presentation.stage)} testid="gate-sync-progress" />
          {/if}
          {#if presentation.progress?.total > 0}<span class="tabular-nums"><bdi dir="ltr">{presentation.progress.entries} / {presentation.progress.total}</bdi></span>{/if}
          {#if presentation.progress?.downloaded_bytes > 0}<span><Icon name="cloud-down" class="inline size-3" /> {size(presentation.progress.downloaded_bytes)}</span>{/if}
        </div>
      {/if}
      {#if failed || showPending || retryText}
        <div class="grid gap-0.5 ps-6 text-caption text-faint" data-testid="gate-sync-detail">
          {#if showPending}<span data-testid="gate-sync-pending">{t('syncPending', { n: pending })}</span>{/if}
          {#if failed}<span data-testid="gate-sync-success">{lastSuccess}</span>{/if}
          {#if retryText}<span data-testid="gate-sync-retry">{retryText}</span>{/if}
          {#if status?.last_sync?.upload_error === 'QUOTA_EXCEEDED'}
            <button class={buttonClass('ghost', 'xs', 'h-auto justify-start px-0 text-start whitespace-normal')} onclick={() => (location.hash = '/plan')} data-testid="gate-sync-storage">{t('openPlan')}</button>
          {/if}
        </div>
      {/if}
    {/if}
    {#if status?.background_online}
      <div class="flex min-h-6 items-center gap-2 text-gem" data-testid="gate-background">
        <Icon name="background" />
        <span>{t('backgroundOnline')} · {t('on')}{status?.resident ? ` · ${t('deviceKeyResident')}` : ''}</span>
      </div>
    {/if}
    {#if updateShown}
      <Tooltip content={updateHint}>
        {#snippet children(props)}
          {#if updateShown.kind === 'ready'}
            <button
              {...props}
              class={buttonClass('secondary', 'xs', 'h-auto min-h-7 w-full min-w-0 justify-start gap-2 whitespace-normal py-1 text-start text-forest')}
              disabled={updateBusy}
              aria-busy={updateBusy}
              onclick={onUpdateClick}
              data-testid="gate-update"
              data-state="ready"
            >
              <Icon name={updateBusy ? 'pending' : 'download'} class={cn('shrink-0', updateBusy && 'motion-safe:animate-spin')} />
              <span class="min-w-0 flex-1">{updateLabel}</span>
            </button>
          {:else}
            <button
              {...props}
              class={buttonClass('ghost', 'xs', '-my-0.5 h-auto min-h-6 justify-start gap-2 px-0 text-start whitespace-normal text-forest')}
              aria-busy={updateShown.kind === 'downloading'}
              onclick={onUpdateClick}
              data-testid="gate-update"
              data-state={updateShown.kind}
            >
              <Icon name={updateShown.kind === 'downloading' ? 'pending' : 'download'} class={cn('shrink-0', updateShown.kind === 'downloading' && 'motion-safe:animate-spin')} />
              <span role="status" class={cn('min-w-0 flex-1', updateShown.kind === 'downloading' && 'shimmer')}>{updateLabel}</span>
            </button>
          {/if}
        {/snippet}
      </Tooltip>
    {/if}
    {#if unlocked}
      <button class={buttonClass('ghost', 'xs', '-my-0.5 h-auto min-h-6 justify-start gap-2 px-0 text-start')} onclick={lock} data-testid="gate-lock">
        <Icon name="lock" class="shrink-0 text-faint" /><span class="min-w-0 flex-1 truncate">{t('lock')}</span>
        <kbd class="font-mono text-caption font-normal text-faint">{mod}L</kbd>
      </button>
    {/if}
  </div>
{/if}
