<script lang="ts">
  import Avatar from '../components/Avatar.svelte'
  import Checkbox from '../components/Checkbox.svelte'
  import Confirm from '../components/Confirm.svelte'
  import CopyButton from '../components/CopyButton.svelte'
  import Dialog from '../components/Dialog.svelte'
  import HighlightText from '../components/HighlightText.svelte'
  import type { HighlightSpan } from '../components/highlight'
  import Icon from '../components/Icon.svelte'
  import { idChunks } from '../components/id-chunks'
  import PaneHandle from '../components/PaneHandle.svelte'
  import Placeholder from '../components/Placeholder.svelte'
  import Switch from '../components/Switch.svelte'
  import TagInput from '../components/TagInput.svelte'
  import TextArea from '../components/TextArea.svelte'
  import TextField from '../components/TextField.svelte'
  import Empty from '../components/page/Empty.svelte'
  import Id from '../components/page/Id.svelte'
  import Locked from '../components/page/Locked.svelte'
  import Notice from '../components/page/Notice.svelte'
  import Pill from '../components/page/Pill.svelte'
  import TabBar from '../components/page/TabBar.svelte'
  import { toast } from '../components/toast.svelte'
  import { buttonClass, cn } from '../components/ui'
  import { t } from '../i18n/index.svelte'
  import { call, errorText, onChange, single } from '../rpc'
  import { onMount, untrack } from 'svelte'

  interface ExternalEmailEntry {
    address: string
    trust_screener: boolean
    auto_load_images: boolean
  }

  interface ContactRecord {
    contact_id: string
    nickname: string
    display_name?: string | null
    groups: string[]
    notes?: string | null
    dmsg?: {
      account_id: string
      pinned_handle?: string | null
      known_reset_generation?: number | null
      inbox_allow: boolean
      verified_at?: number | null
    } | null
    external_emails: ExternalEmailEntry[]
    fields: { label: string; kind: string; value: string }[]
    blocked: boolean
    updated_at: number
  }

  interface ContactEntry {
    id: string
    revision: string
    state: string
    conflict: boolean
    deleted: boolean
    record: ContactRecord
  }

  interface SearchHit {
    entry: ContactEntry
    name_spans?: HighlightSpan[]
    match_field?: string | null
    match_value?: string | null
    score: number
  }

  interface BlockSources {
    legacy_policy: boolean
    unified_contact: boolean
    mobile_safety: boolean
  }

  interface ProjectionState {
    applied_contact_updated_at: number
    allow_accounts: string[]
    blocked_accounts: Record<string, BlockSources>
    effective_blocked_accounts: string[]
    blocked_external: string[]
    allowed_external: string[]
    standalone_blocked_external?: string[]
    standalone_blocked_accounts?: string[]
  }

  interface SafetyWarning {
    kind: 'handle_transferred' | 'content_root_reset'
    pinned_handle?: string
    expected_account_id?: string
    observed_account_id?: string
    account_id?: string
    known_reset_generation?: number
    observed_reset_generation?: number
  }

  let { status, go }: { status: any; go?: (path: string) => void } = $props()

  const unlocked = $derived(status?.state === 'unlocked')
  let tab = $state<'all' | 'dmsg' | 'external' | 'blocked'>('all')
  let selectedGroup = $state<string | null>(null)
  let query = $state('')
  let hits = $state<SearchHit[]>([])
  let groups = $state<string[]>([])
  let selectedId = $state<string | null>(null)
  let projection = $state<ProjectionState | null>(null)
  let pendingJobs = $state(0)
  let loading = $state(true)
  let syncingProjection = $state(false)
  let error = $state('')
  let generation = 0
  let alive = true

  // Editor dialog state (preserved on error for zero-loss retry)
  let editorOpen = $state(false)
  let editingEntry = $state<ContactEntry | null>(null)
  let draftNickname = $state('')
  let draftDisplayName = $state('')
  let draftAccountId = $state('')
  let draftPinnedHandle = $state('')
  let draftInboxAllow = $state(true)
  let draftGroups = $state<string[]>([])
  let draftExternalEmails = $state<ExternalEmailEntry[]>([])
  let newExternalEmail = $state('')
  let draftNotes = $state('')
  let draftError = $state('')
  let saving = $state(false)

  // Standalone external block form
  let newBlockedExternal = $state('')
  let blockExternalBusy = $state(false)

  // Confirmations
  let blockConfirmOpen = $state(false)
  let deleteConfirmOpen = $state(false)

  // Safety hard-block dialog (Handle transfer / Content root reset)
  let safetyDialogOpen = $state(false)
  let safetyWarnings = $state<SafetyWarning[]>([])
  let safetyChecked = $state(false)
  let safetyBusy = $state(false)

  // vCard 4.0 export/import dialog
  let vcardOpen = $state(false)
  let vcardDraft = $state('')
  let vcardExportText = $state('')
  let vcardBusy = $state(false)
  let vcardError = $state('')
  let vcardResult = $state<{ total_cards: number; imported: number; updated: number; skipped: number } | null>(null)

  const selected = $derived(hits.find((h) => h.entry.id === selectedId)?.entry ?? null)

  function effectiveName(rec: ContactRecord): string {
    if (rec.nickname.trim()) return rec.nickname.trim()
    if (rec.display_name?.trim()) return rec.display_name.trim()
    if (rec.dmsg?.pinned_handle) return `@${rec.dmsg.pinned_handle}`
    if (rec.external_emails[0]?.address) return rec.external_emails[0].address
    return rec.dmsg?.account_id ?? rec.contact_id
  }

  function subtitle(rec: ContactRecord): string {
    if (rec.dmsg?.pinned_handle) return `@${rec.dmsg.pinned_handle}`
    if (rec.external_emails[0]?.address) return rec.external_emails[0].address
    return rec.dmsg?.account_id ?? ''
  }

  function formatSources(src?: BlockSources): string {
    if (!src) return ''
    const parts: string[] = []
    if (src.unified_contact) parts.push('contacts')
    if (src.legacy_policy) parts.push('legacy')
    if (src.mobile_safety) parts.push('mobile')
    return parts.join(' · ')
  }

  const refresh = single(async () => {
    const at = ++generation
    if (!unlocked) {
      hits = []
      groups = []
      projection = null
      pendingJobs = 0
      loading = false
      return
    }
    try {
      const filter = selectedGroup ? { group: selectedGroup } : tab
      const [found, grp, proj] = await Promise.all([
        call<SearchHit[]>('contacts/search', { query, filter, limit: 200 }),
        call<string[]>('contacts/groups'),
        call<{ projection: ProjectionState; pending_jobs: number }>('contacts/projection')
      ])
      if (!alive || at !== generation) return
      hits = found
      groups = grp
      projection = proj.projection
      pendingJobs = proj.pending_jobs
      error = ''
      if (selectedId && !found.some((h) => h.entry.id === selectedId)) {
        selectedId = found[0]?.entry.id ?? null
      } else if (!selectedId && found[0]) {
        selectedId = found[0].entry.id
      }
    } catch (e) {
      if (!alive || at !== generation) return
      error = errorText(e)
    } finally {
      if (alive && at === generation) loading = false
    }
  })

  $effect(() => {
    void status?.account
    void status?.state
    void tab
    void selectedGroup
    void query
    untrack(() => void refresh())
  })

  onMount(() => {
    const off = onChange(['contacts/changed', 'session/changed'], () => void refresh())
    return () => {
      alive = false
      off()
    }
  })

  function openNew() {
    editingEntry = null
    draftNickname = ''
    draftDisplayName = ''
    draftAccountId = ''
    draftPinnedHandle = ''
    draftInboxAllow = true
    draftGroups = selectedGroup ? [selectedGroup] : []
    draftExternalEmails = []
    newExternalEmail = ''
    draftNotes = ''
    draftError = ''
    editorOpen = true
  }

  function openEdit(entry: ContactEntry) {
    editingEntry = entry
    draftNickname = entry.record.nickname
    draftDisplayName = entry.record.display_name ?? ''
    draftAccountId = entry.record.dmsg?.account_id ?? ''
    draftPinnedHandle = entry.record.dmsg?.pinned_handle ?? ''
    draftInboxAllow = entry.record.dmsg?.inbox_allow ?? true
    draftGroups = [...entry.record.groups]
    draftExternalEmails = entry.record.external_emails.map((e) => ({ ...e }))
    newExternalEmail = ''
    draftNotes = entry.record.notes ?? ''
    draftError = ''
    editorOpen = true
  }

  function addDraftEmail() {
    const addr = newExternalEmail.trim().toLowerCase()
    if (!addr || !addr.includes('@')) return
    if (!draftExternalEmails.some((e) => e.address === addr)) {
      draftExternalEmails = [
        ...draftExternalEmails,
        { address: addr, trust_screener: false, auto_load_images: false }
      ]
    }
    newExternalEmail = ''
  }

  async function saveDraft() {
    saving = true
    draftError = ''
    try {
      const dmsg = draftAccountId.trim()
        ? {
            account_id: draftAccountId.trim(),
            pinned_handle: draftPinnedHandle.trim().replace(/^@/, '') || null,
            known_reset_generation: editingEntry?.record.dmsg?.known_reset_generation ?? null,
            inbox_allow: draftInboxAllow,
            verified_at: editingEntry?.record.dmsg?.verified_at ?? null
          }
        : null
      const saved = await call<ContactEntry>('contacts/upsert', {
        id: editingEntry?.id ?? null,
        parent: editingEntry?.revision ?? null,
        input: {
          nickname: draftNickname.trim(),
          display_name: draftDisplayName.trim() || null,
          groups: draftGroups,
          notes: draftNotes.trim() || null,
          dmsg,
          external_emails: draftExternalEmails,
          fields: editingEntry?.record.fields ?? [],
          blocked: editingEntry?.record.blocked ?? false
        }
      })
      selectedId = saved.id
      editorOpen = false
      toast(() => t('contactsSaved'))
      void refresh()
    } catch (e) {
      draftError = errorText(e)
    } finally {
      saving = false
    }
  }

  async function toggleEmailRule(
    entry: ContactEntry,
    index: number,
    key: 'trust_screener' | 'auto_load_images',
    value: boolean
  ) {
    const updated = entry.record.external_emails.map((item, i) =>
      i === index ? { ...item, [key]: value } : item
    )
    try {
      await call('contacts/upsert', {
        id: entry.id,
        parent: entry.revision,
        input: {
          nickname: entry.record.nickname,
          display_name: entry.record.display_name ?? null,
          groups: entry.record.groups,
          notes: entry.record.notes ?? null,
          dmsg: entry.record.dmsg ?? null,
          external_emails: updated,
          fields: entry.record.fields,
          blocked: entry.record.blocked
        }
      })
      void refresh()
    } catch (e) {
      toast(() => errorText(e))
    }
  }

  async function markVerified(entry: ContactEntry) {
    try {
      await call('contacts/mark_verified', { id: entry.id })
      toast(() => t('contactsVerified'))
      void refresh()
    } catch (e) {
      toast(() => errorText(e))
    }
  }

  async function syncProjectionNow() {
    syncingProjection = true
    try {
      const res = await call<{ projection: ProjectionState; pending_jobs: number }>(
        'contacts/sync_projection'
      )
      projection = res.projection
      pendingJobs = res.pending_jobs
      toast(() => t('contactsProjectionSynced'))
      void refresh()
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      syncingProjection = false
    }
  }

  async function addExternalBlock() {
    const rule = newBlockedExternal.trim().toLowerCase()
    if (!rule) return
    blockExternalBusy = true
    try {
      await call('contacts/block_external', { rule, blocked: true })
      newBlockedExternal = ''
      void refresh()
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      blockExternalBusy = false
    }
  }

  async function removeExternalBlock(rule: string) {
    try {
      await call('contacts/block_external', { rule, blocked: false })
      void refresh()
    } catch (e) {
      toast(() => errorText(e))
    }
  }

  async function confirmSafetyPinUpdate() {
    if (!selected || !safetyChecked) return
    safetyBusy = true
    try {
      const transferWarn = safetyWarnings.find((w) => w.kind === 'handle_transferred')
      const resetWarn = safetyWarnings.find((w) => w.kind === 'content_root_reset')
      await call('contacts/confirm_identity_change', {
        id: selected.id,
        new_account_id: transferWarn?.observed_account_id ?? null,
        new_pinned_handle: transferWarn?.pinned_handle ?? null,
        new_reset_generation: resetWarn?.observed_reset_generation ?? null
      })
      safetyDialogOpen = false
      safetyWarnings = []
      safetyChecked = false
      void refresh()
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      safetyBusy = false
    }
  }

  async function exportVcardNow() {
    vcardBusy = true
    vcardError = ''
    try {
      const res = await call<{ vcard: string }>('contacts/export_vcard')
      vcardExportText = res.vcard
      if (res.vcard && typeof Blob !== 'undefined' && typeof URL !== 'undefined') {
        const blob = new Blob([res.vcard], { type: 'text/vcard;charset=utf-8' })
        const href = URL.createObjectURL(blob)
        const link = document.createElement('a')
        link.href = href
        link.download = 'dmsg-contacts.vcf'
        link.click()
        URL.revokeObjectURL(href)
      }
      toast(() => t('contactsVcardExported'))
    } catch (e) {
      vcardError = errorText(e)
    } finally {
      vcardBusy = false
    }
  }

  async function importVcardNow() {
    const raw = vcardDraft.trim()
    if (!raw) return
    vcardBusy = true
    vcardError = ''
    try {
      const res = await call<{
        total_cards: number
        imported: number
        updated: number
        skipped: number
      }>('contacts/import_vcard', { vcard: raw })
      vcardResult = res
      vcardDraft = ''
      toast(() =>
        t('contactsVcardImportResult', {
          imported: res.imported,
          updated: res.updated,
          skipped: res.skipped
        })
      )
      void refresh()
    } catch (e) {
      vcardError = errorText(e)
    } finally {
      vcardBusy = false
    }
  }

  const tabs = $derived([
    { value: 'all', label: t('contactsTabAll') },
    { value: 'dmsg', label: t('contactsTabDmsg') },
    { value: 'external', label: t('contactsTabExternal') },
    {
      value: 'blocked',
      label: t('contactsTabBlocked'),
      count: projection?.effective_blocked_accounts.length || undefined
    }
  ])

  const blockedExternalRules = $derived.by(() => {
    const set = new Set<string>([
      ...(projection?.blocked_external ?? []),
      ...(projection?.standalone_blocked_external ?? [])
    ])
    return [...set].sort()
  })
</script>

{#if !unlocked}
  <Locked {status} />
{:else}
  <div class="flex h-full min-h-0 min-w-0 bg-paper" data-testid="contacts-view">
    <aside
      class="flex shrink-0 flex-col border-e border-line bg-surface"
      style="width: var(--pane, 288px)"
    >
      <div class="flex items-center justify-between gap-2 px-4 pt-4 pb-2">
        <h1 class="text-title-3 font-semibold text-ink">{t('contacts')}</h1>
        <div class="flex items-center gap-1.5">
          <button
            type="button"
            class={buttonClass('secondary', 'sm')}
            onclick={() => {
              vcardError = ''
              vcardResult = null
              vcardOpen = true
            }}
            data-testid="contacts-vcard"
          >
            {t('contactsVcard')}
          </button>
          <button
            type="button"
            class={buttonClass('primary', 'sm')}
            onclick={openNew}
            data-testid="contacts-new"
          >
            {t('contactsNew')}
          </button>
        </div>
      </div>

      <div class="px-4 pb-2">
        <TextField
          bind:value={query}
          label={t('contactsSearchPlaceholder')}
          hideLabel
          placeholder={t('contactsSearchPlaceholder')}
          data-testid="contacts-search"
        />
      </div>

      <TabBar
        value={tab}
        items={tabs}
        label={t('contacts')}
        testid="contacts-tab"
        onPick={(next) => {
          selectedGroup = null
          tab = next as typeof tab
        }}
      />

      {#if groups.length > 0 && tab === 'all'}
        <div class="flex flex-wrap gap-1.5 border-b border-line px-4 py-2">
          {#each groups as grp (grp)}
            <button
              type="button"
              class={cn(
                'rounded-md px-2 py-0.5 text-caption transition-colors',
                selectedGroup === grp
                  ? 'bg-forest text-on-forest'
                  : 'bg-wash text-muted hover:text-ink'
              )}
              onclick={() => (selectedGroup = selectedGroup === grp ? null : grp)}
            >
              {grp}
            </button>
          {/each}
        </div>
      {/if}

      {#if pendingJobs > 0}
        <div class="border-b border-line px-3 py-2">
          <Notice tone="warn" testid="contacts-projection-pending">
            <span>{t('contactsProjectionPending', { count: pendingJobs })}</span>
            {#snippet action()}
              <button
                type="button"
                class={buttonClass('subtle', 'xs')}
                disabled={syncingProjection}
                onclick={syncProjectionNow}
              >
                {t('contactsProjectionRetry')}
              </button>
            {/snippet}
          </Notice>
        </div>
      {/if}

      <div class="min-h-0 flex-1 overflow-y-auto">
        {#if loading}
          <div class="p-4"><Placeholder rows={5} /></div>
        {:else if error}
          <div class="p-4"><Notice tone="danger">{error}</Notice></div>
        {:else if hits.length === 0}
          <Empty
            icon="profile"
            title={t('contactsEmptyTitle')}
            description={t('contactsEmptyBody')}
            testid="contacts-empty"
          >
            {#snippet actions()}
              <button type="button" class={buttonClass('primary', 'sm')} onclick={openNew}>
                {t('contactsNew')}
              </button>
            {/snippet}
          </Empty>
        {:else}
          <ul class="divide-y divide-line" role="listbox" aria-label={t('contacts')}>
            {#each hits as hit (hit.entry.id)}
              {@const rec = hit.entry.record}
              {@const name = effectiveName(rec)}
              {@const active = hit.entry.id === selectedId}
              <li>
                <button
                  type="button"
                  role="option"
                  aria-selected={active}
                  class={cn(
                    'flex min-h-14 w-full items-center gap-2.5 px-4 py-2 text-start outline-none transition-colors duration-100',
                    active ? 'bg-pale text-ink' : 'hover:bg-wash text-ink-2'
                  )}
                  onclick={() => (selectedId = hit.entry.id)}
                  data-testid={`contact-row-${hit.entry.id}`}
                >
                  <Avatar id={rec.dmsg?.account_id ?? hit.entry.id} {name} size="md" person />
                  <span class="min-w-0 flex-1">
                    <span class="flex items-center gap-1.5">
                      <span class="truncate text-body font-medium text-ink">
                        <HighlightText text={name} spans={hit.name_spans} />
                      </span>
                      {#if rec.dmsg?.verified_at}
                        <Icon name="check" class="size-3.5 shrink-0 text-ok" />
                      {/if}
                      {#if rec.blocked}
                        <Pill tone="danger">{t('contactsTabBlocked')}</Pill>
                      {/if}
                    </span>
                    <span class="block truncate text-caption text-muted" dir="ltr">
                      {subtitle(rec)}
                    </span>
                  </span>
                </button>
              </li>
            {/each}
          </ul>
        {/if}
      </div>
    </aside>

    <PaneHandle name="contacts" min={220} max={420} />

    <section class="min-h-0 min-w-0 flex-1 overflow-y-auto p-6">
      {#if tab === 'blocked'}
        <div class="mx-auto mb-6 max-w-2xl rounded-xl border border-line bg-surface p-5">
          <h2 class="text-title-3 font-semibold text-ink">{t('contactsBlockExternalTitle')}</h2>
          <div class="mt-3 flex gap-2">
            <TextField
              bind:value={newBlockedExternal}
              label={t('contactsBlockExternalTitle')}
              hideLabel
              placeholder={t('contactsBlockExternalPlaceholder')}
              class="flex-1"
            />
            <button
              type="button"
              class={buttonClass('secondary', 'sm')}
              disabled={blockExternalBusy || !newBlockedExternal.trim()}
              onclick={addExternalBlock}
            >
              {t('contactsBlockExternalAdd')}
            </button>
          </div>
          {#if blockedExternalRules.length > 0}
            <ul class="mt-3 divide-y divide-line rounded-lg border border-line">
              {#each blockedExternalRules as rule (rule)}
                <li class="flex items-center justify-between gap-2 px-3 py-2">
                  <span class="font-mono text-code text-ink" dir="ltr">{rule}</span>
                  <button
                    type="button"
                    class={buttonClass('subtle', 'xs')}
                    onclick={() => removeExternalBlock(rule)}
                  >
                    {t('contactsUnblockGlobal')}
                  </button>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}

      {#if selected}
        {@const rec = selected.record}
        {@const name = effectiveName(rec)}
        {@const sources = rec.dmsg ? projection?.blocked_accounts[rec.dmsg.account_id] : undefined}
        <div class="mx-auto grid max-w-2xl gap-5" data-testid="contact-detail">
          <header class="flex flex-wrap items-start justify-between gap-4 rounded-xl border border-line bg-surface p-5">
            <div class="flex min-w-0 items-center gap-3.5">
              <Avatar id={rec.dmsg?.account_id ?? selected.id} {name} size="lg" person />
              <div class="min-w-0">
                <div class="flex flex-wrap items-center gap-2">
                  <h2 class="truncate text-title-2 font-semibold text-ink">{name}</h2>
                  {#if rec.blocked}
                    <Pill tone="danger">{t('contactsTabBlocked')}</Pill>
                  {:else if rec.dmsg?.verified_at}
                    <Pill tone="ok">{t('contactsVerified')}</Pill>
                  {:else if rec.dmsg}
                    <Pill tone="neutral">{t('contactsUnverified')}</Pill>
                  {/if}
                </div>
                {#if rec.display_name && rec.display_name !== name}
                  <p class="mt-0.5 text-callout text-muted">{rec.display_name}</p>
                {/if}
                {#if sources && formatSources(sources)}
                  <p class="mt-1 text-caption text-danger">
                    {t('contactsBlockSources', { sources: formatSources(sources) })}
                  </p>
                {/if}
              </div>
            </div>

            <div class="flex flex-wrap gap-2">
              {#if rec.dmsg && go}
                <button
                  type="button"
                  class={buttonClass('primary', 'sm')}
                  onclick={() => go(`/inbox?to=${encodeURIComponent(rec.dmsg!.account_id)}`)}
                >
                  {t('contactsSendLetter')}
                </button>
                <button
                  type="button"
                  class={buttonClass('secondary', 'sm')}
                  onclick={() => go(`/channels?direct=${encodeURIComponent(rec.dmsg!.account_id)}`)}
                >
                  {t('startConversation')}
                </button>
              {/if}
              <button
                type="button"
                class={buttonClass('secondary', 'sm')}
                onclick={() => openEdit(selected)}
              >
                {t('edit')}
              </button>
              {#if rec.dmsg && !rec.dmsg.verified_at}
                <button
                  type="button"
                  class={buttonClass('subtle', 'sm')}
                  onclick={() => markVerified(selected)}
                >
                  {t('contactsMarkVerified')}
                </button>
              {/if}
              <button
                type="button"
                class={buttonClass(rec.blocked ? 'secondary' : 'danger', 'sm')}
                onclick={() => (blockConfirmOpen = true)}
              >
                {rec.blocked ? t('contactsUnblockGlobal') : t('contactsBlockGlobal')}
              </button>
              <button
                type="button"
                class={buttonClass('subtle', 'sm')}
                onclick={() => (deleteConfirmOpen = true)}
              >
                {t('remove')}
              </button>
            </div>
          </header>

          {#if rec.dmsg}
            <div class="grid gap-3 rounded-xl border border-line bg-surface p-5">
              <h3 class="text-title-3 font-semibold text-ink">{t('contactsTabDmsg')}</h3>
              <div class="flex flex-wrap items-center justify-between gap-2">
                <span class="text-callout text-muted">{t('contactsAccountId')}</span>
                <Id id={rec.dmsg.account_id} copyLabel={t('copy')} />
              </div>
              {#if rec.dmsg.pinned_handle}
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <span class="text-callout text-muted">{t('contactsPinnedHandle')}</span>
                  <div class="flex items-center gap-1.5" dir="ltr">
                    <span class="font-mono text-code text-ink">@{rec.dmsg.pinned_handle}</span>
                    <CopyButton value={`@${rec.dmsg.pinned_handle}`} label={t('copy')} />
                  </div>
                </div>
              {/if}
              <div class="flex items-center justify-between gap-2">
                <span class="text-callout text-muted">{t('contactsInboxAllow')}</span>
                <Pill tone={rec.dmsg.inbox_allow ? 'ok' : 'neutral'}>
                  {rec.dmsg.inbox_allow ? t('on') : t('off')}
                </Pill>
              </div>
            </div>
          {/if}

          {#if rec.external_emails.length > 0}
            <div class="grid gap-3 rounded-xl border border-line bg-surface p-5">
              <h3 class="text-title-3 font-semibold text-ink">{t('contactsExternalEmails')}</h3>
              {#each rec.external_emails as email, idx (email.address)}
                <div class="grid gap-2 rounded-lg border border-line bg-paper p-3">
                  <div class="flex items-center justify-between gap-2">
                    <span class="font-mono text-code text-ink" dir="ltr">{email.address}</span>
                    <CopyButton value={email.address} label={t('copy')} />
                  </div>
                  <Switch
                    checked={email.trust_screener}
                    onCheckedChange={(v) => void toggleEmailRule(selected, idx, 'trust_screener', v)}
                  >
                    <span class="text-callout text-ink-2">{t('contactsTrustScreener')}</span>
                  </Switch>
                  <Switch
                    checked={email.auto_load_images}
                    onCheckedChange={(v) => void toggleEmailRule(selected, idx, 'auto_load_images', v)}
                  >
                    <span class="text-callout text-ink-2">{t('contactsAutoLoadImages')}</span>
                  </Switch>
                </div>
              {/each}
            </div>
          {/if}

          {#if rec.groups.length > 0 || rec.notes}
            <div class="grid gap-3 rounded-xl border border-line bg-surface p-5">
              {#if rec.groups.length > 0}
                <div>
                  <h3 class="text-callout font-medium text-muted">{t('contactsGroups')}</h3>
                  <div class="mt-2 flex flex-wrap gap-1.5">
                    {#each rec.groups as grp (grp)}
                      <Pill tone="forest">{grp}</Pill>
                    {/each}
                  </div>
                </div>
              {/if}
              {#if rec.notes}
                <div>
                  <h3 class="text-callout font-medium text-muted">{t('contactsNotes')}</h3>
                  <p class="mt-1 whitespace-pre-wrap text-body text-ink-2">{rec.notes}</p>
                </div>
              {/if}
            </div>
          {/if}
        </div>
      {:else if hits.length > 0}
        <Empty icon="profile" title={t('contacts')} description={t('contactsSelectHint')} />
      {/if}
    </section>
  </div>

  <Dialog
    bind:open={editorOpen}
    title={editingEntry ? t('contactsEdit') : t('contactsNew')}
    icon="profile"
    wide
    testid="contact-editor-dialog"
  >
    <div class="grid gap-4">
      {#if draftError}
        <Notice tone="danger">{draftError}</Notice>
      {/if}
      <TextField
        bind:value={draftNickname}
        label={t('contactsNickname')}
        hint={t('contactsNicknameHint')}
        data-testid="contact-nickname-input"
      />
      <TextField bind:value={draftDisplayName} label={t('contactsDisplayName')} />
      <div class="grid gap-3 sm:grid-cols-2">
        <TextField bind:value={draftAccountId} label={t('contactsAccountId')} mono />
        <TextField
          bind:value={draftPinnedHandle}
          label={t('contactsPinnedHandle')}
          hint={t('contactsPinnedHandleHint')}
          mono
        />
      </div>
      {#if draftAccountId.trim()}
        <Checkbox bind:checked={draftInboxAllow}>
          <span class="text-callout text-ink-2">{t('contactsInboxAllow')}</span>
        </Checkbox>
      {/if}
      <div>
        <p class="mb-1.5 text-callout font-medium text-ink-2">{t('contactsGroups')}</p>
        <TagInput bind:tags={draftGroups} placeholder={t('contactsGroupsPlaceholder')} />
      </div>
      <div class="grid gap-2">
        <p class="text-callout font-medium text-ink-2">{t('contactsExternalEmails')}</p>
        <div class="flex gap-2">
          <TextField
            bind:value={newExternalEmail}
            label={t('contactsExternalEmailAdd')}
            hideLabel
            type="email"
            placeholder={t('contactsExternalEmailPlaceholder')}
            class="flex-1"
          />
          <button
            type="button"
            class={buttonClass('secondary', 'sm')}
            onclick={addDraftEmail}
            disabled={!newExternalEmail.trim().includes('@')}
          >
            {t('contactsExternalEmailAdd')}
          </button>
        </div>
        {#if draftExternalEmails.length > 0}
          <ul class="divide-y divide-line rounded-lg border border-line">
            {#each draftExternalEmails as item, idx (item.address)}
              <li class="flex items-center justify-between gap-2 px-3 py-1.5">
                <span class="font-mono text-code text-ink" dir="ltr">{item.address}</span>
                <button
                  type="button"
                  class={buttonClass('subtle', 'xs')}
                  onclick={() =>
                    (draftExternalEmails = draftExternalEmails.filter((_, i) => i !== idx))}
                >
                  {t('remove')}
                </button>
              </li>
            {/each}
          </ul>
        {/if}
      </div>
      <TextArea bind:value={draftNotes} label={t('contactsNotes')} rows={3} />
    </div>
    {#snippet footer()}
      <button type="button" class={buttonClass('secondary')} onclick={() => (editorOpen = false)}>
        {t('cancel')}
      </button>
      <button
        type="button"
        class={buttonClass('primary')}
        disabled={saving}
        onclick={saveDraft}
        data-testid="contact-save-btn"
      >
        {t('save')}
      </button>
    {/snippet}
  </Dialog>

  {#if selected}
    <Confirm
      bind:open={blockConfirmOpen}
      title={selected.record.blocked ? t('contactsUnblockConfirmTitle') : t('contactsBlockConfirmTitle')}
      description={selected.record.blocked ? t('contactsUnblockConfirmBody') : t('contactsBlockConfirmBody')}
      confirm={selected.record.blocked ? t('contactsUnblockGlobal') : t('contactsBlockGlobal')}
      tone={selected.record.blocked ? 'warn' : 'danger'}
      focusCancel={true}
      onConfirm={async () => {
        await call('contacts/set_blocked', { id: selected.id, blocked: !selected.record.blocked })
        void refresh()
      }}
      onReview={() => refresh()}
    />
    <Confirm
      bind:open={deleteConfirmOpen}
      title={t('contactsDeleteConfirmTitle')}
      description={t('contactsDeleteConfirmBody')}
      confirm={t('remove')}
      tone="danger"
      focusCancel={true}
      onConfirm={async () => {
        await call('contacts/delete', { id: selected.id, parent: selected.revision })
        toast(() => t('contactsDeleted'))
        void refresh()
      }}
      onReview={() => refresh()}
    />
  {/if}

  <Dialog
    bind:open={safetyDialogOpen}
    title={t('contactsSafetyAlertTitle')}
    icon="warning"
    tone="danger"
    testid="contact-safety-dialog"
  >
    <div class="grid gap-3">
      {#each safetyWarnings as w, idx (idx)}
        <Notice tone="danger">
          {#if w.kind === 'handle_transferred'}
            <div class="grid gap-1">
              <p>{t('contactsSafetyHandleTransferred', { handle: w.pinned_handle ?? '' })}</p>
              {#if w.expected_account_id && w.observed_account_id}
                <p class="font-mono text-code" dir="ltr">
                  {idChunks(w.expected_account_id).join(' ')} -&gt; {idChunks(w.observed_account_id).join(' ')}
                </p>
              {/if}
            </div>
          {:else}
            <p>
              {t('contactsSafetyRootReset', {
                known: w.known_reset_generation ?? 0,
                observed: w.observed_reset_generation ?? 0
              })}
            </p>
          {/if}
        </Notice>
      {/each}
      <Checkbox bind:checked={safetyChecked}>
        <span class="text-callout text-ink">{t('contactsSafetyConfirmCheck')}</span>
      </Checkbox>
    </div>
    {#snippet footer()}
      <button
        type="button"
        class={buttonClass('secondary')}
        onclick={() => (safetyDialogOpen = false)}
      >
        {t('contactsSafetyStop')}
      </button>
      <button
        type="button"
        class={buttonClass('danger')}
        disabled={!safetyChecked || safetyBusy}
        onclick={confirmSafetyPinUpdate}
      >
        {t('contactsSafetyUpdatePin')}
      </button>
    {/snippet}
  </Dialog>

  <Dialog
    bind:open={vcardOpen}
    title={t('contactsVcardTitle')}
    wide
    testid="contact-vcard-dialog"
  >
    <div class="grid gap-4">
      {#if vcardError}
        <Notice tone="danger">{vcardError}</Notice>
      {/if}
      {#if vcardResult}
        <Notice tone="ok">
          {t('contactsVcardImportResult', {
            imported: vcardResult.imported,
            updated: vcardResult.updated,
            skipped: vcardResult.skipped
          })}
        </Notice>
      {/if}
      <div class="flex items-center justify-between gap-2 rounded-lg border border-line bg-surface p-3">
        <div class="text-callout text-ink">{t('contactsVcardExport')}</div>
        <div class="flex items-center gap-2">
          {#if vcardExportText}
            <CopyButton value={vcardExportText} label={t('copy')} />
          {/if}
          <button
            type="button"
            class={buttonClass('secondary', 'sm')}
            disabled={vcardBusy}
            onclick={exportVcardNow}
            data-testid="contacts-vcard-export"
          >
            {t('contactsVcardExport')}
          </button>
        </div>
      </div>
      <TextArea
        bind:value={vcardDraft}
        label={t('contactsVcardImportLabel')}
        placeholder={t('contactsVcardImportPlaceholder')}
        rows={6}
        data-testid="contacts-vcard-input"
      />
    </div>
    {#snippet footer()}
      <button
        type="button"
        class={buttonClass('secondary')}
        onclick={() => (vcardOpen = false)}
      >
        {t('close')}
      </button>
      <button
        type="button"
        class={buttonClass('primary')}
        disabled={vcardBusy || !vcardDraft.trim()}
        onclick={importVcardNow}
        data-testid="contacts-vcard-import"
      >
        {t('contactsVcardImport')}
      </button>
    {/snippet}
  </Dialog>
{/if}
