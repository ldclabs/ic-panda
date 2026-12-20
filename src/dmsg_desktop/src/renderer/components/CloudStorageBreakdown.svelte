<script lang="ts">
  import { onMount, untrack } from 'svelte'
  import Collapsible from './Collapsible.svelte'
  import type { Glyph } from './glyphs'
  import Icon from './Icon.svelte'
  import Notice from './page/Notice.svelte'
  import { buttonClass, cn } from './ui'
  import { t } from '../i18n/index.svelte'
  import { call, errorText, storageSize } from '../rpc'
  import { breakdownRows, type BreakdownKey, type CloudBreakdown } from '../views/cloud-storage'

  /**
   * Read-only per-category cloud storage breakdown loaded only when expanded.
   * Resets and discards late replies when the account changes, locks, or unmounts.
   */
  let {
    account = null,
    unlocked = true,
    revision = 0,
    currentRoute = '',
    testid = 'cloud-breakdown',
    class: className
  }: {
    account?: string | null
    unlocked?: boolean
    revision?: number
    currentRoute?: string
    testid?: string
    class?: string
  } = $props()

  let open = $state(false)
  let loading = $state(false)
  let error = $state('')
  let data = $state<CloudBreakdown | null>(null)
  let alive = true
  let requestId = 0
  let seenAccount: string | null | undefined = undefined
  let seenRevision: number | undefined = undefined

  const rows = $derived(data ? breakdownRows(data) : [])
  const totalBytes = $derived(data ? (data.reserved ?? 0) + (data.committed ?? 0) : 0)
  const pendingBytes = $derived(
    data ? (data.pending_release?.reserved ?? 0) + (data.pending_release?.committed ?? 0) : 0
  )

  const icons: Record<BreakdownKey, Glyph> = {
    backups: 'cloud-up',
    links: 'link',
    email: 'mail',
    channels: 'channels',
    vault: 'vault',
    file_requests: 'download',
    pending_release: 'pending',
    other: 'database'
  }

  function labelFor(key: BreakdownKey): string {
    switch (key) {
      case 'backups':
        return t('cloudBackups')
      case 'links':
        return t('shareLinks')
      case 'email':
        return t('emailTitle')
      case 'channels':
        return t('channels')
      case 'vault':
        return t('storageCatVault')
      case 'file_requests':
        return t('fileRequests')
      case 'pending_release':
        return t('storageCatPending')
      case 'other':
        return t('storageCatOther')
    }
  }

  async function load() {
    if (!alive || !unlocked) return
    const seq = ++requestId
    const targetAccount = account ?? null
    loading = true
    error = ''
    try {
      const next = await call<CloudBreakdown>('files/cloud_breakdown')
      if (!alive || seq !== requestId || (account ?? null) !== targetAccount || !unlocked) return
      data = next
    } catch (e) {
      if (!alive || seq !== requestId || (account ?? null) !== targetAccount || !unlocked) return
      error = errorText(e)
    } finally {
      if (alive && seq === requestId) loading = false
    }
  }

  $effect(() => {
    const nextAccount = account ?? null
    if (seenAccount === undefined) {
      seenAccount = nextAccount
      return
    }
    if (seenAccount !== nextAccount) {
      seenAccount = nextAccount
      requestId += 1
      open = false
      loading = false
      error = ''
      data = null
    }
  })

  $effect(() => {
    if (!unlocked) {
      requestId += 1
      open = false
      loading = false
      error = ''
      data = null
    }
  })

  $effect(() => {
    const nextRevision = revision
    if (seenRevision === undefined) {
      seenRevision = nextRevision
      return
    }
    if (seenRevision !== nextRevision) {
      seenRevision = nextRevision
      untrack(() => {
        data = null
        error = ''
        if (open && unlocked) void load()
      })
    }
  })

  $effect(() => {
    if (open && unlocked) {
      untrack(() => {
        if (!data && !loading && !error) void load()
      })
    }
  })

  onMount(() => {
    return () => {
      alive = false
      requestId += 1
    }
  })
</script>

<Collapsible bind:open {testid} class={className}>
  {#snippet title()}
    <span class="text-callout font-medium text-ink-2">{t('storageBreakdown')}</span>
  {/snippet}
  <div class="pt-2 pb-1">
    <div class="mb-2 flex flex-wrap items-center justify-between gap-2">
      <p class="min-w-0 flex-1 text-caption text-faint">{t('storageBreakdownHint')}</p>
      <button
        type="button"
        class={buttonClass('ghost', 'xs')}
        disabled={loading || !unlocked}
        onclick={() => void load()}
        data-testid={`${testid}-refresh`}
      >
        <Icon name="sync-now" class={cn(loading && 'animate-spin motion-reduce:animate-none')} />
        {t('refresh')}
      </button>
    </div>

    {#if loading && !data}
      <p class="flex items-center gap-2 py-2 text-callout text-muted" role="status" data-testid={`${testid}-loading`}>
        <Icon name="pending" class="animate-spin motion-reduce:animate-none text-faint" />
        {t('loading')}
      </p>
    {/if}

    {#if error}
      <Notice tone="warn" testid={`${testid}-error`}>
        {error}
        {#snippet action()}
          <button
            type="button"
            class={buttonClass('subtle', 'xs')}
            disabled={loading || !unlocked}
            onclick={() => void load()}
            data-testid={`${testid}-retry`}
          >
            {t('retry')}
          </button>
        {/snippet}
      </Notice>
    {/if}

    {#if data}
      {#if totalBytes === 0 && pendingBytes === 0 && rows.every((r) => r.bytes === 0)}
        <p class="py-1.5 text-callout text-muted" role="status" data-testid={`${testid}-empty`}>
          {t('storageBreakdownEmpty')}
        </p>
      {:else}
        <ul class="divide-y divide-line rounded-lg border border-line bg-surface" data-testid={`${testid}-list`}>
          {#each rows as row (row.key)}
            {@const warn = row.key === 'pending_release'}
            <li class="px-3 py-2" data-testid={`${testid}-row-${row.key}`}>
              <div class="flex items-center gap-2.5">
                <Icon
                  name={icons[row.key]}
                  class={cn('size-4 shrink-0', warn ? 'text-warn' : row.bytes > 0 ? 'text-forest' : 'text-faint')}
                />
                <div class="min-w-0 flex-1">
                  <div class="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-0.5">
                    {#if row.route && row.route !== currentRoute}
                      <a
                        class="min-w-0 text-callout font-medium text-ink hover:underline underline-offset-2"
                        href={`#${row.route}`}
                      >
                        {labelFor(row.key)}
                      </a>
                    {:else}
                      <span class={cn('min-w-0 text-callout font-medium', warn ? 'text-warn' : 'text-ink')}>
                        {labelFor(row.key)}
                      </span>
                    {/if}
                    <span
                      class={cn(
                        'shrink-0 text-callout tabular-nums',
                        row.bytes > 0 ? (warn ? 'font-semibold text-warn' : 'font-semibold text-ink') : 'text-faint'
                      )}
                    >
                      {storageSize(row.bytes)}
                    </span>
                  </div>
                  {#if row.key === 'links' && row.bytes > 0}
                    <p class="mt-0.5 text-caption text-faint">{t('storageLinksNote')}</p>
                  {/if}
                  {#if row.bytes > 0}
                    <div class="mt-1.5 h-1 overflow-hidden rounded-full bg-surface-2">
                      <div
                        class={cn('h-full rounded-full', warn ? 'bg-warn' : 'bg-forest')}
                        style:width={`${row.sharePercent}%`}
                      ></div>
                    </div>
                  {/if}
                </div>
              </div>
            </li>
          {/each}
        </ul>
      {/if}

      {#if pendingBytes > 0}
        {#if data.cleanup_errors > 0}
          <Notice tone="warn" class="mt-2" testid={`${testid}-cleanup-error`}>
            {t('storageCleanupError')}
          </Notice>
        {:else}
          <Notice tone="info" class="mt-2" testid={`${testid}-pending`}>
            {t('storagePendingCleanupHint')}
          </Notice>
        {/if}
      {/if}

      {#if !data.reconciled}
        <Notice tone="info" class="mt-2" testid={`${testid}-unsettled`}>
          {t('storageBreakdownUnsettled')}
        </Notice>
      {/if}
    {/if}
  </div>
</Collapsible>
