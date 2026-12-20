<script lang="ts">
  import Checkbox from '../../components/Checkbox.svelte'
  import CloudStorageBreakdown from '../../components/CloudStorageBreakdown.svelte'
  import Empty from '../../components/page/Empty.svelte'
  import Icon from '../../components/Icon.svelte'
  import Notice from '../../components/page/Notice.svelte'
  import TextField from '../../components/TextField.svelte'
  import Pill from '../../components/page/Pill.svelte'
  import Progress from '../../components/Progress.svelte'
  import Tooltip from '../../components/Tooltip.svelte'
  import { iconButtonClass, buttonClass, cn } from '../../components/ui'
  import { locale, t } from '../../i18n/index.svelte'
  import { ago, size, storageSize, when } from '../../rpc'
  import { storageRoom, type CloudBreakdown, type CloudQuota } from '../cloud-storage'
  import { LINK_MAX_BYTES, fileIcon } from './files'

  /**
   * The account's backups in the cloud, from every device: what the relay
   * lists, read on request and once when the view first opens. A backup is
   * fetched into the library, where it was or into a folder picked,
   * shared by link, checked, or deleted for good.
   */
  let {
    entries,
    usage,
    account = null,
    breakdownRevision = 0,
    unlocked,
    busy,
    loaded,
    error,
    onRefresh,
    onFetch,
    onFetchTo,
    onVerify,
    onDelete,
    onLink
  }: {
    entries: any[]
    usage: CloudQuota | null
    account?: string | null
    breakdownRevision?: number
    unlocked: boolean
    busy: boolean
    loaded: boolean
    error: string
    onRefresh: () => void
    onFetch: (upload: string) => void
    /** Fetch into a folder the person picks, instead of where it was. */
    onFetchTo: (upload: string) => void
    onVerify: (upload: string) => void
    onDelete: (uploads: string[]) => void
    onLink: (entry: any) => void
  } = $props()

  let ticked = $state<string[]>([])
  let query = $state('')
  let breakdown = $state<CloudBreakdown | null>(null)
  const room = $derived(storageRoom(breakdown ?? usage))
  const backupBytes = $derived(entries.reduce((bytes, entry) => bytes + entry.bytes, 0))
  const visible = $derived.by(() => {
    const term = query.trim().toLowerCase()
    return term ? entries.filter(e => [e.name, (e.path ?? []).join('/')].some(value => value?.toLowerCase().includes(term))) : entries
  })
  /** The ticked backups still listed: what was deleted leaves the selection. */
  const picked = $derived(ticked.filter((id) => visible.some((e) => e.upload_id === id)))

  const dateFormat = $derived(new Intl.DateTimeFormat(locale(), { dateStyle: 'medium', timeStyle: 'short' }))
  const groups = $derived.by(() => {
    const map = new Map<string, any[]>()
    for (const entry of visible) {
      const key = '/' + (entry.path ?? []).join('/')
      map.set(key, [...(map.get(key) ?? []), entry])
    }
    return [...map].sort(([a], [b]) => a.localeCompare(b, locale()))
  })

  function toggle(id: string, on: boolean) {
    ticked = on ? [...new Set([...picked, id])] : picked.filter((p) => p !== id)
  }
</script>

<section class="flex h-full min-w-0 flex-col" data-testid="files-cloud">
  <header class="flex flex-wrap items-center gap-2 border-b border-line px-5 py-3">
    <div class="min-w-0 flex-1">
      <h2 class="text-title-3 font-semibold">{t('cloudBackups')}</h2>
      {#if loaded}
        <p class="text-callout text-muted" data-testid="files-cloud-stats">{t('cloudUsageLine', { backups: entries.length, bytes: storageSize(backupBytes) })}</p>
      {/if}
    </div>
    {#if picked.length}
      <span class="text-callout text-muted">{t('selectedCount', { n: picked.length })}</span>
      <button class={buttonClass('danger', 'md')} disabled={busy || !unlocked} onclick={() => onDelete(picked)} data-testid="files-cloud-delete">
        <Icon name="cloud-off" />{t('deleteCloudCopy')}
      </button>
    {/if}
    <button class={buttonClass('secondary', 'md')} disabled={busy || !unlocked} onclick={onRefresh} data-testid="files-cloud-refresh">
      <Icon name="sync" />{t('refreshCloud')}
    </button>
  </header>

  <div class="min-h-0 flex-1 overflow-y-auto px-5 py-4">
    {#if usage}
      <div
        class={cn(
          'mb-4 grid gap-2 rounded-xl border p-3.5',
          room.tone === 'danger'
            ? 'border-danger/35 bg-danger-pale'
            : room.tone === 'warn'
              ? 'border-warn/35 bg-warn-pale'
              : 'border-forest/25 bg-surface'
        )}
        data-testid="files-cloud-room"
      >
        <div class="flex flex-wrap items-center justify-between gap-x-3 gap-y-1.5">
          <div class="flex min-w-0 items-center gap-1.5 text-callout font-medium text-ink">
            <Icon
              name="sync"
              class={cn(
                'size-4 shrink-0',
                room.tone === 'danger' ? 'text-danger' : room.tone === 'warn' ? 'text-warn' : 'text-forest'
              )}
            />
            <span>{t('cloudAccountStorage')}</span>
          </div>
          <div class="flex flex-wrap items-center gap-1.5 tabular-nums">
            <Pill
              tone={room.tone === 'danger' ? 'danger' : room.tone === 'warn' ? 'warn' : 'neutral'}
              testid="files-cloud-used"
            >
              {t('storageUsed', { used: storageSize(room.used) })}
            </Pill>
            {#if room.available != null}
              <Pill
                tone={room.tone === 'danger' ? 'danger' : room.tone === 'warn' ? 'warn' : 'forest'}
                testid="files-cloud-available"
              >
                {t('storageAvailable', { available: storageSize(room.available) })}
              </Pill>
            {/if}
            {#if room.limit != null}
              <span class="text-caption text-faint">{t('storageOfLimit', { limit: storageSize(room.limit) })}</span>
            {/if}
          </div>
        </div>
        {#if room.limit != null}
          <Progress compact label={t('cloudAccountStorage')} value={room.percent} tone={room.tone}
            class={room.tone === 'forest' ? 'bg-surface-2' : 'bg-surface'} />
        {/if}
        {#if (breakdown ?? usage).status === 'over_limit'}
          <p class="text-callout text-warn" data-testid="files-cloud-over">
            {t('overLimit')} <a class="font-medium underline underline-offset-2" href="#/plan">{t('openPlan')}</a>
          </p>
        {/if}
        <CloudStorageBreakdown
          {usage}
          bind:data={breakdown}
          {account}
          {unlocked}
          revision={breakdownRevision}
          currentRoute="/files/cloud"
          testid="files-cloud-breakdown"
        />
      </div>
    {/if}
    {#if entries.length || query}
      <div class="mb-4"><TextField label={t('searchCloudBackups')} type="search" bind:value={query} oninput={() => ticked = []} data-testid="files-cloud-search" /></div>
    {/if}
    {#if error}
      <Notice tone="warn" class="mb-3" testid="files-cloud-error">{error}</Notice>
    {/if}
    {#if !visible.length}
      {#if query.trim() && entries.length}
        <p class="px-4 py-10 text-center text-body text-muted" role="status">{t('noFilesMatch', { query })}</p>
      {:else if loaded && !error}
        <Empty icon="cloud-down" title={t('cloudEmpty')} description={t('cloudEmptyHint')} testid="files-cloud-empty" />
      {/if}
    {:else}
      <div class="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-4">
        {#each groups as [path, list] (path)}
          <div>
            <h3 class="mb-1.5 flex items-center gap-1.5 px-1 text-callout font-medium text-muted"><Icon name="folder" class="size-3.5" />{path === '/' ? t('library') : path}</h3>
            <ul class="min-w-0 divide-y divide-line">
              {#each list as entry (entry.upload_id)}
                <li class="flex items-center gap-3 px-3 py-2.5" data-upload={entry.upload_id}>
                  <Checkbox checked={picked.includes(entry.upload_id)} onCheckedChange={(on) => toggle(entry.upload_id, on)} disabled={!unlocked} testid="files-cloud-pick" />
                  <span class="grid size-8 shrink-0 place-items-center rounded-lg bg-surface-2 text-faint"><Icon name={entry.needs_root ? 'cloud-off' : fileIcon(entry.mime)} /></span>
                  <div class="min-w-0 flex-1">
                    <div class="flex flex-wrap items-center gap-1.5">
                      <span class="min-w-0 max-w-full truncate text-body font-medium" title={entry.name}>{entry.name ?? entry.upload_id.slice(0, 12) + '…'}</span>
                      {#if entry.local}<Pill tone="ok"><Icon name="drive" />{t('hereToo')}</Pill>{/if}
                      {#if entry.needs_root}<Pill tone="warn"><Icon name="warning" />{t('needsRoot')}</Pill>{/if}
                    </div>
                    <div class="truncate text-caption text-faint" title={when(entry.committed_at)}>
                      {entry.size != null ? `${size(entry.size)} · ` : ''}{size(entry.bytes)} · {t('fromDevice', { device: String(entry.device).slice(0, 8) })} · {entry.committed_at ? dateFormat.format(entry.committed_at) : ago(entry.created_at)}
                      {#if entry.tags?.length}· {entry.tags.map((tag: string) => `#${tag}`).join(' ')}{/if}
                    </div>
                  </div>
                  {#if unlocked}
                    <Tooltip content={t('fetchFile')}>
                      {#snippet children(props)}
                        <button {...props} class={buttonClass('secondary', 'sm')} disabled={busy || entry.needs_root || entry.local} onclick={() => onFetch(entry.upload_id)} data-testid="files-cloud-fetch">
                          <Icon name="cloud-down" />{t('fetchFile')}
                        </button>
                      {/snippet}
                    </Tooltip>
                    <Tooltip content={t('fetchTo')}>
                      {#snippet children(props)}
                        <button {...props} class={iconButtonClass('ghost', 'md')} aria-label={t('fetchTo')} disabled={busy || entry.needs_root || entry.local} onclick={() => onFetchTo(entry.upload_id)} data-testid="files-cloud-fetch-to">
                          <Icon name="folder" />
                        </button>
                      {/snippet}
                    </Tooltip>
                    <Tooltip content={t('shareByLink')}>
                      {#snippet children(props)}
                        <button {...props} class={iconButtonClass('ghost', 'md')} aria-label={t('shareByLink')} disabled={busy || entry.needs_root || entry.size > LINK_MAX_BYTES} onclick={() => onLink(entry)} data-testid="files-cloud-link">
                          <Icon name="link" />
                        </button>
                      {/snippet}
                    </Tooltip>
                    <Tooltip content={t('verifyFile')}>
                      {#snippet children(props)}
                        <button {...props} class={iconButtonClass('ghost', 'md')} aria-label={t('verifyFile')} disabled={busy || entry.needs_root} onclick={() => onVerify(entry.upload_id)}>
                          <Icon name="verified" />
                        </button>
                      {/snippet}
                    </Tooltip>
                  {/if}
                </li>
              {/each}
            </ul>
          </div>
        {/each}
      </div>
    {/if}
    {#if entries.length}
      <Notice tone="info" class="mt-4" icon="info">{t('deleteCloudHint')}</Notice>
    {/if}
  </div>
</section>
