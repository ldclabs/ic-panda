<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte'
  import Avatar from '../components/Avatar.svelte'
  import Collapsible from '../components/Collapsible.svelte'
  import Confirm from '../components/Confirm.svelte'
  import Count from '../components/Count.svelte'
  import HighlightText from '../components/HighlightText.svelte'
  import type { HighlightSpan } from '../components/highlight'
  import Icon from '../components/Icon.svelte'
  import Empty from '../components/page/Empty.svelte'
  import Locked from '../components/page/Locked.svelte'
  import Notice from '../components/page/Notice.svelte'
  import Pill from '../components/page/Pill.svelte'
  import PaneHandle from '../components/PaneHandle.svelte'
  import Select from '../components/Select.svelte'
  import TextField from '../components/TextField.svelte'
  import { toast } from '../components/toast.svelte'
  import { buttonClass, cn, iconButtonClass } from '../components/ui'
  import { t, type Label } from '../i18n/index.svelte'
  import { ago, call, errorText, onChange, single, when } from '../rpc'
  import { remember, remembered } from '../view-memory'
  import { label } from './channels/names.svelte'
  import ComposeEmail from './email/ComposeEmail.svelte'

  type Folder = 'inbox' | 'screener' | 'sent' | 'archive' | 'trash'

  let {
    status,
    mod,
    route = '/email',
    go
  }: {
    status: any
    mod: string
    route?: string
    go?: (path: string) => void
  } = $props()

  let folder = $state<Folder>((remembered('email.folder') as Folder) ?? 'inbox')
  let items = $state<any[]>([])
  let counts = $state({ inbox: 0, inbox_unread: 0, screener: 0, sent: 0, archive: 0, trash: 0 })
  let screenerPool = $state<any>(null)
  let settings = $state<any>(null)
  let selectedId = $state<string | null>(remembered('email.selected') ?? null)
  let detail = $state<any>(null)
  let detailLoading = $state(false)
  let allowRemoteImages = $state(false)
  let query = $state('')
  let searchHits = $state<Map<string, { rank: number; spans: HighlightSpan[] }> | null>(null)
  let loading = $state(false)
  let syncing = $state(false)
  let busy = $state(false)
  let error = $state('')
  let composeOpen = $state(false)
  let composeTo = $state('')
  let composeSubject = $state('')
  let composeInReplyTo = $state('')
  let composeThreadId = $state('')
  let confirmEmptyTrash = $state(false)
  let handledQueryTo = ''
  let handledQueryOpen = ''

  let alive = true
  let generation = 0
  let detailSeq = 0
  let searchSeq = 0

  const unlocked = $derived(status?.state === 'unlocked')
  const sessionKey = $derived(`${status?.account ?? ''}:${status?.state ?? ''}`)
  const routeParams = $derived(new URLSearchParams(route.split('?')[1] ?? ''))
  const wantedTo = $derived(routeParams.get('to') ?? '')
  const wantedOpen = $derived(routeParams.get('open') ?? '')

  const folders: { value: Folder; label: Label; icon: 'inbox' | 'filter' | 'send' | 'archive' | 'trash' }[] = [
    { value: 'inbox', label: 'emailFolderInbox', icon: 'inbox' },
    { value: 'screener', label: 'emailFolderScreener', icon: 'filter' },
    { value: 'sent', label: 'emailFolderSent', icon: 'send' },
    { value: 'archive', label: 'emailFolderArchive', icon: 'archive' },
    { value: 'trash', label: 'emailFolderTrash', icon: 'trash' }
  ]

  const visibleItems = $derived.by(() => {
    if (!query.trim()) return items
    if (!searchHits) return items
    return items
      .filter((item) => searchHits!.has(item.email_id))
      .sort((a, b) => (searchHits!.get(a.email_id)?.rank ?? 1e9) - (searchHits!.get(b.email_id)?.rank ?? 1e9))
  })

  const screenerPercent = $derived(
    screenerPool && screenerPool.max_bytes > 0
      ? Math.min(100, Math.round((screenerPool.used_bytes / screenerPool.max_bytes) * 100))
      : 0
  )

  const formatMiB = (bytes: number) => `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
  const formatBytes = (bytes: number) =>
    bytes >= 1024 * 1024
      ? `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
      : bytes >= 1024
        ? `${Math.max(1, Math.round(bytes / 1024))} KiB`
        : `${bytes} B`

  function displaySender(item: any): string {
    if (item.folder === 'sent') {
      const target = item.to?.[0] ?? ''
      return target ? `${t('emailToPrefix')} ${label(target) || target}` : t('emailNoRecipient')
    }
    if (item.sender_account) {
      return label(item.sender_account) || item.from || item.sender_account
    }
    return item.from || item.mail_from || t('emailUnknownSender')
  }

  function securityMeta(tier: string): {
    tone: 'ok' | 'warn' | 'neutral'
    icon: 'lock' | 'warning' | 'key' | 'website' | 'inbox'
    labelKey: Label
  } {
    switch (tier) {
      case 'dmsg_e2ee_pq':
        return { tone: 'ok', icon: 'lock', labelKey: 'emailSecurityPqActive' }
      case 'dmsg_e2ee_classic':
        return { tone: 'warn', icon: 'warning', labelKey: 'emailSecurityDowngraded' }
      case 'pgp_e2ee':
        return { tone: 'ok', icon: 'key', labelKey: 'emailSecurityPgp' }
      case 'external_plain':
        return { tone: 'warn', icon: 'warning', labelKey: 'emailSecurityPlain' }
      case 'legacy_letter':
        return { tone: 'neutral', icon: 'inbox', labelKey: 'emailSecurityLegacy' }
      default:
        return { tone: 'neutral', icon: 'website', labelKey: 'emailSecurityExternal' }
    }
  }

  const reloadLocal = single(async () => {
    if (!alive || !unlocked) return
    const at = generation
    loading = true
    error = ''
    try {
      const [listRes, countsRes] = await Promise.all([
        call<any[]>('email/list', { folder }),
        call<any>('email/counts', {})
      ])
      if (!alive || at !== generation) return
      items = listRes ?? []
      if (countsRes) counts = countsRes
      if (selectedId && !items.some((i) => i.email_id === selectedId)) {
        selectedId = items[0]?.email_id ?? null
      } else if (!selectedId && items.length > 0) {
        selectedId = items[0].email_id
      }
    } catch (e) {
      if (alive && at === generation) error = errorText(e)
    } finally {
      if (alive && at === generation) loading = false
    }
  })

  async function syncRemote() {
    if (!unlocked || syncing) return
    const at = generation
    syncing = true
    try {
      await call('email/sync', {})
      const [pool, cfg] = await Promise.all([
        call<any>('email/screener_status', {}).catch(() => null),
        call<any>('email/settings_get', {}).catch(() => null)
      ])
      if (!alive || at !== generation) return
      if (pool) screenerPool = pool
      if (cfg) settings = cfg
      await reloadLocal()
    } catch (e) {
      if (alive && at === generation) toast(() => errorText(e))
    } finally {
      if (alive && at === generation) syncing = false
    }
  }

  async function loadDetail(id: string | null, remoteImgs = false) {
    const seq = ++detailSeq
    if (!id || !unlocked) {
      detail = null
      return
    }
    detailLoading = true
    try {
      const res = await call<any>('email/get', {
        email_id: id,
        allow_remote_images: remoteImgs
      })
      if (!alive || seq !== detailSeq) return
      detail = res
      // Auto-mark unread inbox messages as read when opened.
      if (res?.summary && !res.summary.read && !id.startsWith('legacy') && res.summary.folder === 'inbox') {
        void call('email/mark', { email_id: id, read: true }).then(() => reloadLocal()).catch(() => {})
      }
    } catch (e) {
      if (alive && seq === detailSeq) {
        detail = null
        toast(() => errorText(e))
      }
    } finally {
      if (alive && seq === detailSeq) detailLoading = false
    }
  }

  async function runSearch(q: string) {
    const seq = ++searchSeq
    if (!q.trim() || !unlocked) {
      searchHits = null
      return
    }
    try {
      const hits = await call<any[]>('email/search', { query: q, folder, limit: 100 })
      if (!alive || seq !== searchSeq) return
      const map = new Map<string, { rank: number; spans: HighlightSpan[] }>()
      hits.forEach((hit, idx) => {
        map.set(hit.summary.email_id, { rank: idx, spans: hit.subject_spans ?? [] })
      })
      searchHits = map
    } catch {
      if (alive && seq === searchSeq) searchHits = null
    }
  }

  async function decideScreener(decision: 'allow' | 'block' | 'delete', allowSender = false) {
    if (!detail?.summary?.email_id || busy) return
    busy = true
    try {
      await call('email/screener_decide', {
        email_id: detail.summary.email_id,
        decision,
        allow_sender: allowSender
      })
      toast(() =>
        t(
          decision === 'allow'
            ? 'emailScreenerAllowed'
            : decision === 'block'
              ? 'emailScreenerBlocked'
              : 'emailScreenerDeleted'
        )
      )
      selectedId = null
      detail = null
      await syncRemote()
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      busy = false
    }
  }

  async function markCurrent(patch: { folder?: string; read?: boolean; starred?: boolean }) {
    if (!detail?.summary?.email_id || detail.summary.email_id.startsWith('legacy') || busy) return
    busy = true
    try {
      await call('email/mark', { email_id: detail.summary.email_id, ...patch })
      await reloadLocal()
      if (selectedId) await loadDetail(selectedId, allowRemoteImages)
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      busy = false
    }
  }

  async function doEmptyTrash() {
    busy = true
    try {
      await call('email/empty_trash', {})
      toast(() => t('emailTrashEmptied'))
      selectedId = null
      detail = null
      await reloadLocal()
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      busy = false
    }
  }

  function startCompose(opts?: { to?: string; subject?: string; inReplyTo?: string; threadId?: string }) {
    composeTo = opts?.to ?? ''
    composeSubject = opts?.subject ?? ''
    composeInReplyTo = opts?.inReplyTo ?? ''
    composeThreadId = opts?.threadId ?? ''
    composeOpen = true
  }

  function replyCurrent() {
    if (!detail?.summary) return
    const s = detail.summary
    const target = s.sender_account || s.mail_from || s.from || ''
    const subj = s.subject?.toLowerCase().startsWith('re:') ? s.subject : `Re: ${s.subject || ''}`.trim()
    startCompose({
      to: target,
      subject: subj,
      inReplyTo: detail.message_id || s.email_id,
      threadId: s.thread_id || s.email_id
    })
  }

  function selectFolder(next: Folder) {
    folder = next
    remember('email.folder', next)
    selectedId = null
    detail = null
    allowRemoteImages = false
  }

  function selectEmail(id: string) {
    selectedId = id
    remember('email.selected', id)
    allowRemoteImages = false
  }

  function sandboxSrcdoc(sanitizedHtml: string): string {
    const csp = allowRemoteImages
      ? "default-src 'none'; img-src https: http:; style-src 'unsafe-inline';"
      : "default-src 'none'; style-src 'unsafe-inline';"
    return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${csp}"><style>body{margin:0;padding:0;font-family:system-ui,-apple-system,sans-serif;font-size:13.5px;line-height:1.55;color:#10251f;background:transparent;word-break:break-word;}img{max-width:100%;height:auto;}a{color:#145c45;}.dmsg-blocked-img{display:inline-block;padding:2px 6px;border:1px dashed #84968a;border-radius:4px;font-size:11.5px;color:#4e6257;}</style></head><body>${sanitizedHtml}</body></html>`
  }

  $effect(() => {
    void sessionKey
    generation += 1
    if (unlocked) {
      untrack(() => {
        void reloadLocal()
        void syncRemote()
      })
    } else {
      items = []
      detail = null
    }
  })

  $effect(() => {
    void folder
    if (unlocked) {
      untrack(() => void reloadLocal())
    }
  })

  $effect(() => {
    const id = selectedId
    const remote = allowRemoteImages
    if (unlocked) {
      untrack(() => void loadDetail(id, remote))
    }
  })

  $effect(() => {
    const q = query
    void folder
    untrack(() => void runSearch(q))
  })

  $effect(() => {
    if (wantedTo && wantedTo !== handledQueryTo && unlocked) {
      handledQueryTo = wantedTo
      startCompose({ to: wantedTo })
    }
  })

  $effect(() => {
    if (wantedOpen && wantedOpen !== handledQueryOpen && unlocked) {
      handledQueryOpen = wantedOpen
      selectedId = wantedOpen
      remember('email.selected', wantedOpen)
      allowRemoteImages = false
    }
  })

  onMount(() => {
    const offList = onChange(['email/changed', 'inbox/changed'], () => void reloadLocal())
    const offSettings = onChange(['email/settings_changed'], () =>
      void call<any>('email/settings_get', {}).then((v) => (settings = v)).catch(() => {})
    )
    return () => {
      offList()
      offSettings()
    }
  })

  onDestroy(() => {
    alive = false
    generation += 1
  })
</script>

{#if !unlocked}
  <Locked {status} />
{:else}
  <div class="flex h-full min-h-0 flex-col bg-paper" data-testid="email-view">
    <header class="flex flex-wrap items-center gap-2 border-b border-line bg-surface px-4 py-2.5">
      <div class="flex items-center gap-1.5">
        <Icon name="mail" class="text-forest" />
        <h1 class="text-title-3 font-semibold text-ink">{t('emailTitle')}</h1>
      </div>

      <div class="hidden items-center gap-1 md:flex" role="tablist" aria-label={t('emailFolders')}>
        {#each folders as f (f.value)}
          <button
            type="button"
            role="tab"
            aria-selected={folder === f.value}
            class={cn(
              'inline-flex h-8 items-center gap-1.5 rounded-lg px-2.5 text-callout transition-colors',
              folder === f.value
                ? 'bg-pale font-medium text-forest'
                : 'text-muted hover:bg-wash hover:text-ink'
            )}
            onclick={() => selectFolder(f.value)}
            data-testid={`email-folder-${f.value}`}
          >
            <Icon name={f.icon} class="size-3.5" />
            <span>{t(f.label)}</span>
            {#if f.value === 'inbox' && counts.inbox_unread > 0}
              <Count value={counts.inbox_unread} />
            {:else if f.value === 'screener' && counts.screener > 0}
              <Pill tone="warn">{counts.screener}</Pill>
            {/if}
          </button>
        {/each}
      </div>

      <div class="w-40 md:hidden">
        <Select
          value={folder}
          options={folders.map((f) => ({ value: f.value, label: t(f.label) }))}
          label={t('emailFolders')}
          onChange={(v) => selectFolder(v as Folder)}
          testid="email-folder-select"
        />
      </div>

      <div class="ms-auto flex flex-wrap items-center gap-2">
        <div class="w-48 sm:w-56">
          <TextField
            id="email-search"
            bind:value={query}
            placeholder={t('emailSearchPlaceholder')}
            label={t('search')}
            hideLabel
            data-testid="email-search-input"
          />
        </div>
        <button
          type="button"
          class={iconButtonClass()}
          disabled={syncing}
          aria-label={t('sync')}
          title={t('sync')}
          onclick={syncRemote}
          data-testid="email-sync-btn"
        >
          <Icon name="sync" class={syncing ? 'motion-safe:animate-spin' : ''} />
        </button>
        {#if go}
          <button
            type="button"
            class={iconButtonClass()}
            aria-label={t('emailAndDomains')}
            title={t('emailAndDomains')}
            onclick={() => go?.('/settings/email')}
            data-testid="email-settings-btn"
          >
            <Icon name="settings" />
          </button>
        {/if}
        <button
          type="button"
          class={buttonClass('primary', 'sm')}
          onclick={() => startCompose()}
          data-testid="email-compose-btn"
        >
          <Icon name="edit" />
          {t('emailWrite')}
        </button>
      </div>
    </header>

    {#if settings && (settings.excess_aliases > 0 || settings.excess_domains > 0)}
      <div class="border-b border-line bg-warn-pale/50 px-4 py-2">
        <Notice tone="warn" testid="email-downgrade-banner">
          {settings.outbound_allowed ? t('emailDowngradePaidNotice') : t('emailDowngradeFreeNotice')}
          {#snippet action()}
            {#if go}
              <button class={buttonClass('subtle', 'xs')} onclick={() => go?.('/settings/email')}>
                {t('emailManageAddresses')}
              </button>
            {/if}
          {/snippet}
        </Notice>
      </div>
    {/if}

    <div class="flex min-h-0 flex-1">
      <!-- Message List Pane -->
      <aside class="flex w-[var(--pane,320px)] shrink-0 flex-col border-e border-line bg-surface" data-testid="email-list-pane">
        {#if folder === 'screener' && screenerPool}
          <div class="border-b border-line bg-surface-2/60 px-3 py-2 text-caption text-muted" data-testid="email-screener-bar">
            <div class="flex items-center justify-between gap-2">
              <span>
                {t('emailScreenerPoolSummary', {
                  used: formatMiB(screenerPool.used_bytes),
                  max: formatMiB(screenerPool.max_bytes)
                })}
              </span>
              <span class="tabular-nums">{screenerPool.used_count} / {screenerPool.max_count}</span>
            </div>
            {#if screenerPercent >= 85}
              <p class="mt-1 text-warn">{t('emailScreenerNearFull')}</p>
            {/if}
          </div>
        {/if}

        {#if folder === 'trash' && items.length > 0}
          <div class="flex items-center justify-between border-b border-line bg-surface-2/60 px-3 py-2">
            <span class="text-caption text-muted">{t('emailTrashHint')}</span>
            <button
              type="button"
              class={buttonClass('danger', 'xs')}
              disabled={busy}
              onclick={() => (confirmEmptyTrash = true)}
              data-testid="email-empty-trash-btn"
            >
              {t('emailEmptyTrash')}
            </button>
          </div>
        {/if}

        {#if error}
          <div class="p-3">
            <Notice tone="danger">
              {error}
              {#snippet action()}
                <button class={buttonClass('subtle', 'xs')} onclick={() => reloadLocal()}>{t('retry')}</button>
              {/snippet}
            </Notice>
          </div>
        {/if}

        <div class="min-h-0 flex-1 overflow-y-auto divide-y divide-line">
          {#if loading && visibleItems.length === 0}
            <p class="p-4 text-callout text-muted">{t('loading')}</p>
          {:else if visibleItems.length === 0}
            <div class="p-6">
              <Empty icon="mail" title={t('emailEmptyFolder')} description={t('emailEmptyFolderBody')} />
            </div>
          {:else}
            {#each visibleItems as item (item.email_id)}
              {@const isSelected = selectedId === item.email_id}
              {@const spans = searchHits?.get(item.email_id)?.spans ?? []}
              <button
                type="button"
                class={cn(
                  'grid w-full gap-0.5 px-3.5 py-2.5 text-start transition-colors',
                  isSelected ? 'bg-pale' : 'hover:bg-wash'
                )}
                onclick={() => selectEmail(item.email_id)}
                data-testid={`email-row-${item.email_id}`}
              >
                <div class="flex items-center gap-2">
                  <Avatar id={item.sender_account ?? item.from ?? item.email_id} name={displaySender(item)} size="sm" person />
                  <span class={cn('min-w-0 flex-1 truncate text-body', !item.read ? 'font-semibold text-ink' : 'text-ink-2')}>
                    {displaySender(item)}
                  </span>
                  {#if !item.read}
                    <span class="size-1.5 shrink-0 rounded-full bg-forest" aria-label={t('unread')}></span>
                  {/if}
                  <span class="shrink-0 text-caption tabular-nums text-faint">{ago(item.date_ms)}</span>
                </div>

                <div class="flex items-center gap-1.5 ps-8">
                  <span class={cn('min-w-0 flex-1 truncate text-callout', !item.read ? 'font-medium text-ink' : 'text-ink-2')}>
                    {#if spans.length > 0}
                      <HighlightText text={item.subject || t('emailNoSubject')} {spans} />
                    {:else}
                      {item.subject || (item.security_tier === 'legacy_letter' ? t('emailSecurityLegacy') : t('emailNoSubject'))}
                    {/if}
                  </span>
                  {#if item.security_tier === 'legacy_letter'}
                    <Pill tone="neutral">{t('emailLegacyBadge')}</Pill>
                  {/if}
                </div>

                <div class="flex items-center gap-1.5 ps-8">
                  <span class="min-w-0 flex-1 truncate text-caption text-muted">
                    {item.legacy_body_unrecoverable ? t('emailLegacyUnrecoverableShort') : item.snippet || '—'}
                  </span>
                  {#if item.has_attachments}
                    <Icon name="attach" class="size-3 shrink-0 text-faint" />
                  {/if}
                  {#if item.starred}
                    <Icon name="starred" class="size-3 shrink-0 text-gem" />
                  {/if}
                  {#if item.security_tier === 'external_plain'}
                    <Pill tone="warn">{t('emailSecurityPlain')}</Pill>
                  {:else if item.security_tier === 'external_tls' || item.security_tier === 'external_tls_pq' || item.security_tier === 'dmsg_e2ee_classic'}
                    <Icon
                      name={item.security_tier === 'dmsg_e2ee_classic' ? 'warning' : 'website'}
                      class={cn('size-3 shrink-0', item.security_tier === 'dmsg_e2ee_classic' ? 'text-warn' : 'text-faint')}
                    />
                  {/if}
                </div>
              </button>
            {/each}
          {/if}
        </div>
      </aside>

      <PaneHandle name="email-list" />

      <!-- Detail Reading Pane -->
      <main class="flex min-w-0 flex-1 flex-col overflow-y-auto bg-paper p-5" data-testid="email-detail-pane">
        {#if detailLoading && !detail}
          <p class="text-callout text-muted">{t('loading')}</p>
        {:else if !detail}
          <div class="m-auto max-w-sm">
            <Empty icon="mail" title={t('emailSelectPrompt')} description={t('emailSelectPromptBody')} />
          </div>
        {:else}
          {@const s = detail.summary}
          {@const sec = securityMeta(s.security_tier)}
          <article class="mx-auto grid w-full max-w-3xl gap-4">
            <!-- Header & Actions -->
            <div class="flex flex-wrap items-start justify-between gap-3">
              <div class="min-w-0 flex-1">
                <h2 class="text-title-2 font-semibold text-ink">
                  {s.subject || (s.security_tier === 'legacy_letter' ? t('emailSecurityLegacy') : t('emailNoSubject'))}
                </h2>
                <div class="mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-callout text-muted">
                  <span class="font-medium text-ink">{displaySender(s)}</span>
                  {#if s.rcpt_to}
                    <span>→ <bdi dir="ltr" class="font-mono text-code">{s.rcpt_to}</bdi></span>
                  {/if}
                  <span class="tabular-nums text-faint">· {when(s.date_ms)}</span>
                </div>
              </div>

              <div class="flex flex-wrap items-center gap-1.5">
                <button type="button" class={buttonClass('secondary', 'sm')} onclick={replyCurrent} data-testid="email-reply-btn">
                  <Icon name="reply" />
                  {t('reply')}
                </button>
                {#if !s.email_id.startsWith('legacy')}
                  <button
                    type="button"
                    class={iconButtonClass()}
                    disabled={busy}
                    aria-label={t('emailStar')}
                    onclick={() => markCurrent({ starred: !s.starred })}
                  >
                    <Icon name={s.starred ? 'starred' : 'star'} class={s.starred ? 'text-gem' : ''} />
                  </button>
                  <button
                    type="button"
                    class={iconButtonClass()}
                    disabled={busy}
                    aria-label={s.folder === 'archive' ? t('emailMoveToInbox') : t('archive')}
                    onclick={() => markCurrent({ folder: s.folder === 'archive' ? 'inbox' : 'archive' })}
                  >
                    <Icon name={s.folder === 'archive' ? 'unarchive' : 'archive'} />
                  </button>
                  <button
                    type="button"
                    class={iconButtonClass()}
                    disabled={busy}
                    aria-label={t('remove')}
                    onclick={() => markCurrent({ folder: 'trash' })}
                  >
                    <Icon name="trash" />
                  </button>
                {/if}
              </div>
            </div>

            <!-- Single-line Security Status Bar + Collapsible Technical Details (EMAIL-D02) -->
            <div class="rounded-xl border border-line bg-surface px-3.5 py-2.5" data-testid="email-security-bar">
              <Collapsible>
                {#snippet title()}
                  <span class="inline-flex items-center gap-2 text-callout">
                    <Icon
                      name={sec.icon}
                      class={cn(
                        'size-4 shrink-0',
                        sec.tone === 'ok' ? 'text-ok' : sec.tone === 'warn' ? 'text-warn' : 'text-muted'
                      )}
                    />
                    <span class={sec.tone === 'ok' ? 'text-ok font-medium' : sec.tone === 'warn' ? 'text-warn font-medium' : 'text-muted'}>
                      {s.security_tier === 'external_tls_pq' ? 'SMTP · PQ TLS' : t(sec.labelKey)}
                    </span>
                  </span>
                {/snippet}
                <div class="mt-2 grid gap-1 border-t border-line pt-2 text-caption text-muted">
                  <div>{t('emailDetailSignature')}: {s.signature_verified ? (s.post_quantum_signed ? 'Ed25519 + ML-DSA-65' : 'Ed25519') : t('emailDetailUnverified')}</div>
                  {#if detail.email_key_gen}
                    <div>EmailKey Gen: <span class="font-mono">#{detail.email_key_gen}</span></div>
                  {/if}
                  {#if s.dmarc_pass !== null && s.dmarc_pass !== undefined}
                    <div>DMARC: {s.dmarc_pass ? 'pass' : 'fail'}</div>
                  {/if}
                  {#if detail.auth_results}
                    <div class="font-mono text-code break-all">{JSON.stringify(detail.auth_results)}</div>
                  {/if}
                </div>
              </Collapsible>
            </div>

            <!-- Spoof / Phishing Warnings -->
            {#if s.spoof_warnings?.length > 0}
              <Notice tone="danger" testid="email-spoof-warning">
                {t('emailSpoofWarningBanner')}
              </Notice>
            {/if}

            <!-- Screener Decision Card -->
            {#if s.folder === 'screener'}
              <div class="rounded-xl border border-line bg-pale p-4" data-testid="email-screener-card">
                <p class="text-callout font-medium text-ink">{t('emailScreenerDecisionTitle')}</p>
                <p class="mt-0.5 text-caption text-muted">{t('emailScreenerDecisionHint')}</p>
                <div class="mt-3 flex flex-wrap gap-2">
                  <button
                    type="button"
                    class={buttonClass('primary', 'sm')}
                    disabled={busy}
                    onclick={() => decideScreener('allow', true)}
                    data-testid="email-screener-allow-contact"
                  >
                    <Icon name="check" />
                    {t('emailScreenerAllowAdd')}
                  </button>
                  <button
                    type="button"
                    class={buttonClass('secondary', 'sm')}
                    disabled={busy}
                    onclick={() => decideScreener('allow', false)}
                    data-testid="email-screener-allow-once"
                  >
                    {t('emailScreenerAllowOnce')}
                  </button>
                  <button
                    type="button"
                    class={buttonClass('danger', 'sm')}
                    disabled={busy}
                    onclick={() => decideScreener('block', false)}
                    data-testid="email-screener-block"
                  >
                    {t('emailScreenerBlock')}
                  </button>
                  <button
                    type="button"
                    class={buttonClass('subtle', 'sm')}
                    disabled={busy}
                    onclick={() => decideScreener('delete', false)}
                  >
                    {t('remove')}
                  </button>
                </div>
              </div>
            {/if}

            <!-- Remote Image Blocker Notice -->
            {#if detail.blocked_remote_images > 0}
              <Notice tone="info" testid="email-remote-images-notice">
                {t('emailRemoteImagesBlocked', { n: detail.blocked_remote_images })}
                {#snippet action()}
                  <button
                    type="button"
                    class={buttonClass('subtle', 'xs')}
                    onclick={() => (allowRemoteImages = true)}
                    data-testid="email-load-remote-images"
                  >
                    {t('emailShowRemoteOnce')}
                  </button>
                {/snippet}
              </Notice>
            {/if}

            <!-- Body Content -->
            <div class="rounded-xl border border-line bg-surface p-5">
              {#if s.legacy_body_unrecoverable}
                <Empty
                  icon="inbox"
                  title={t('emailLegacyUnrecoverableTitle')}
                  description={t('emailLegacyUnrecoverableBody')}
                />
              {:else if detail.sanitized_html}
                <iframe
                  title={s.subject || t('emailTitle')}
                  sandbox=""
                  srcdoc={sandboxSrcdoc(detail.sanitized_html)}
                  class="min-h-64 w-full border-0"
                  data-testid="email-html-frame"
                ></iframe>
              {:else}
                <div class="whitespace-pre-wrap text-body text-ink" data-testid="email-text-body">
                  {detail.text || '—'}
                </div>
              {/if}
            </div>

            <!-- Native & ShareDO Cloud Attachments -->
            {#if detail.attachments?.length > 0 || detail.cloud_attachments?.length > 0}
              <div class="grid gap-2 rounded-xl border border-line bg-surface p-4" data-testid="email-attachments">
                <span class="text-caption font-medium text-muted">{t('emailAttachmentsTitle')}</span>
                <div class="flex flex-wrap gap-2">
                  {#each detail.attachments ?? [] as att (att.sha256 + att.filename)}
                    <div class="inline-flex items-center gap-2 rounded-lg border border-line bg-surface-2 px-3 py-1.5 text-callout">
                      <Icon name="file" class="size-4 text-forest" />
                      <span class="font-medium text-ink">{att.filename}</span>
                      <span class="text-caption tabular-nums text-faint">{formatBytes(att.size)}</span>
                    </div>
                  {/each}
                  {#each detail.cloud_attachments ?? [] as cloud (cloud.share_url)}
                    <div class="inline-flex items-center gap-2 rounded-lg border border-forest/30 bg-pale px-3 py-1.5 text-callout">
                      <Icon name="link" class="size-4 text-forest" />
                      <span class="font-medium text-ink">{cloud.filename}</span>
                      <span class="text-caption tabular-nums text-muted">{formatBytes(cloud.size)}</span>
                      <Pill tone="ok">{t('emailCloudAttachmentBadge')}</Pill>
                    </div>
                  {/each}
                </div>
              </div>
            {/if}
          </article>
        {/if}
      </main>
    </div>
  </div>

  <ComposeEmail
    bind:open={composeOpen}
    to={composeTo}
    subjectInit={composeSubject}
    inReplyTo={composeInReplyTo}
    threadId={composeThreadId}
    {mod}
    {settings}
    onSent={syncRemote}
  />

  <Confirm
    bind:open={confirmEmptyTrash}
    title={t('emailEmptyTrashConfirmTitle')}
    description={t('emailEmptyTrashConfirmBody')}
    confirm={t('emailEmptyTrash')}
    tone="danger"
    onConfirm={doEmptyTrash}
    onReview={reloadLocal}
  />
{/if}
