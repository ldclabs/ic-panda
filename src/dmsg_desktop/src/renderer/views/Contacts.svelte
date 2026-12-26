<script lang="ts">
  import { DropdownMenu } from 'bits-ui'
  import { localeDir } from '../../shared/locales'
  import { dmsgMailRecipient, visibleDmsgHandle } from './email/recipients'
  import Select from '../components/Select.svelte'
  import { focusListRow } from '../components/list-keys'
  import Avatar from '../components/Avatar.svelte'
  import Checkbox from '../components/Checkbox.svelte'
  import Collapsible from '../components/Collapsible.svelte'
  import Fact from '../components/page/Fact.svelte'
  import Confirm from '../components/Confirm.svelte'
  import CopyButton from '../components/CopyButton.svelte'
  import Dialog from '../components/Dialog.svelte'
  import HighlightText from '../components/HighlightText.svelte'
  import type { HighlightSpan } from '../components/highlight'
  import Icon from '../components/Icon.svelte'
  import { idChunks } from '../components/form-values'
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
  import { buttonClass, cn, iconButtonClass, menuContentClass, menuItemClass } from '../components/ui'
  import { locale, t } from '../i18n/index.svelte'
  import { bridge, call, CallError, errorText, onChange, single, when } from '../rpc'
  import { onMount, tick, untrack } from 'svelte'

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
      display_handle?: string | null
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
  let listedQuery = $state('')
  let hits = $state<SearchHit[]>([])
  let groups = $state<string[]>([])
  let selectedId = $state<string | null>(null)
  let projection = $state<ProjectionState | null>(null)
  let pendingJobs = $state(0)
  let projectionFailure = $state('')
  let loading = $state(true)
  let syncingProjection = $state(false)
  let error = $state('')
  let width = $state(0)
  const compact = $derived(width > 0 && width < 740)
  let reading = $state(false)
  let detailPane = $state<HTMLElement>()
  let ruleBusy = $state(false)
  let rulesError = $state('')
  let addressError = $state('')
  let unblockRule = $state<{value: string; account: boolean} | null>(null)
  const blockedAccounts = $derived([...new Set([...(projection?.effective_blocked_accounts ?? []), ...(projection?.standalone_blocked_accounts ?? [])])].filter(account =>
    !hits.some(hit => hit.entry.record.blocked && hit.entry.record.dmsg?.account_id === account)))
  let confirmEntry = $state<ContactEntry | null>(null)
  let verifyOpen = $state(false)
  let safetyEntry = $state.raw<ContactEntry | null>(null)
  let alive = true

  // Editor dialog state (preserved on error for zero-loss retry)
  let editorOpen = $state(false)
  let editorTrigger: HTMLElement | null = null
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
  let draftFailure = $state.raw<unknown>(null)
  let saving = $state(false)
  let limit = $state(200)
  let hasMore = $state(false)
  let loadingMore = $state(false)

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
  let safetyError = $state.raw<unknown>(null)

  // vCard 4.0 export/import dialog
  let vcardOpen = $state(false)
  let vcardDraft = $state('')
  let vcardBusy = $state(false)
  let vcardError = $state('')
  let vcardExportText = $state('')
  let vcardResult = $state<{ total_cards: number; imported: number; updated: number; skipped: number } | null>(null)

  const staleList = $derived(listedQuery !== query)
  const selected = $derived(staleList ? null : hits.find((h) => h.entry.id === selectedId)?.entry ?? null)

  const blockedEmails = $derived(new Set([...(projection?.blocked_external ?? []), ...(projection?.standalone_blocked_external ?? [])]))

  function emailBlocked(address: string) {
    return blockedEmails.has(address) || blockedEmails.has(address.split('@')[1])
  }

  function composeTargets(rec: ContactRecord) {
    const targets = rec.external_emails.map(({ address }) => ({
      address, recipient: address,
      blocked: emailBlocked(address)
    }))
    if (rec.dmsg) {
      const account = rec.dmsg.account_id
      targets.unshift({
        address: dmsgMailRecipient(account, rec.dmsg.pinned_handle, rec.dmsg.display_handle),
        recipient: account, blocked: blockedAccounts.includes(account)
      })
    }
    return targets
  }

  function composeTo(target: { address: string; recipient: string }) {
    const params = new URLSearchParams({ to: target.address })
    if (target.recipient !== target.address) params.set('account', target.recipient)
    go?.(`/inbox?${params}`)
  }

  function effectiveName(rec: ContactRecord): string {
    if (rec.nickname.trim()) return rec.nickname.trim()
    if (rec.display_name?.trim()) return rec.display_name.trim()
    const handle = visibleDmsgHandle(rec.dmsg?.pinned_handle, rec.dmsg?.display_handle)
    if (handle) return `@${handle}`
    if (rec.external_emails[0]?.address) return rec.external_emails[0].address
    return rec.dmsg?.account_id ?? rec.contact_id
  }

  function subtitle(rec: ContactRecord): string {
    const handle = visibleDmsgHandle(rec.dmsg?.pinned_handle, rec.dmsg?.display_handle)
    if (handle) return `@${handle}`
    if (rec.external_emails[0]?.address) return rec.external_emails[0].address
    return rec.dmsg?.account_id ?? ''
  }

  function formatSources(src?: BlockSources): string {
    if (!src) return ''
    const parts: string[] = []
    if (src.unified_contact) parts.push(t('contacts'))
    if (src.legacy_policy) parts.push('legacy')
    if (src.mobile_safety) parts.push('mobile')
    return parts.join(' · ')
  }

  const refresh = single(async () => {
    if (!unlocked) return
    const term = query, group = selectedGroup, currentTab = tab
    const current = () => alive && unlocked && term === query && group === selectedGroup && currentTab === tab
    error = ''
    if (hits.length === 0) loading = true
    try {
      const found = await call<SearchHit[]>('contacts/search', { query: term, filter: group ? { group } : currentTab, limit: limit + 1 })
      if (!current()) return
      listedQuery = term
      hasMore = found.length > limit
      hits = found.slice(0, limit)
      error = ''
      if (!found.some(hit => hit.entry.id === selectedId)) {
        selectedId = found[0]?.entry.id ?? null
        reading = false
      }
    } catch (e) {
      if (current()) {
        if (staleList) hits = []
        error = errorText(e)
      }
    } finally {
      if (current()) loading = false
    }
  })

  const refreshRules = single(async () => {
    const [groupResult, ruleResult] = await Promise.allSettled([
      call<string[]>('contacts/groups'), call<{projection: ProjectionState; pending_jobs: number; last_error?: string; retry_at?: number}>('contacts/projection')
    ])
    if (!alive || !unlocked) return
    if (groupResult.status === 'fulfilled') groups = groupResult.value
    if (ruleResult.status === 'fulfilled') {
      projection = ruleResult.value.projection
      pendingJobs = ruleResult.value.pending_jobs
      const { last_error, retry_at } = ruleResult.value
      projectionFailure = last_error ? errorText(new CallError(last_error)) + (retry_at && retry_at > Date.now() ? ' · ' + when(retry_at) : '') : ''
    }
    const failed = [groupResult, ruleResult].find(result => result.status === 'rejected')
    rulesError = failed?.status === 'rejected' ? errorText(failed.reason) : ''
  })

  let previousQuery = ''
  let previousTab: typeof tab | null = null
  let previousGroup: string | null | undefined = undefined
  $effect(() => {
    const currentTab = tab
    const currentGroup = selectedGroup
    const currentQuery = query
    if (!unlocked) {
      previousTab = null
      return
    }
    let timer: ReturnType<typeof setTimeout> | undefined
    untrack(() => {
      const searchChanged = currentQuery !== previousQuery
      const filterChanged = currentTab !== previousTab || currentGroup !== previousGroup
      previousQuery = currentQuery
      previousTab = currentTab
      previousGroup = currentGroup
      limit = 200
      hasMore = false
      reading = false
      error = ''
      if (!searchChanged || filterChanged) hits = []
      if (searchChanged && currentQuery.trim() && !filterChanged) {
        timer = setTimeout(() => { if (alive && unlocked && tab === currentTab && selectedGroup === currentGroup && query === currentQuery) void refresh() }, 150)
        return
      }
      loading = true
      void refresh()
    })
    return () => clearTimeout(timer)
  })

  function refreshAll() {
    return Promise.all([refresh(), refreshRules()])
  }

  onMount(() => {
    if (unlocked) void refreshRules()
    const off = onChange(['contacts/changed', 'session/changed'], () => { if (unlocked) void refreshAll() })
    return () => { alive = false; off() }
  })

  async function selectContact(id: string) {
    if (id !== selectedId) detailPane?.scrollTo({ top: 0 })
    selectedId = id
    reading = true
    if (compact) { await tick(); detailPane?.focus() }
  }

  async function backToList() {
    reading = false
    await tick()
    document.getElementById(`contact-${selectedId}`)?.focus()
  }

  function pickTab(value: string) {
    selectedGroup = null
    tab = value as typeof tab
    reading = false
  }

  function openNew() {
    editorTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null
    editingEntry = null
    draftNickname = ''
    draftDisplayName = ''
    draftAccountId = ''
    draftPinnedHandle = ''
    draftInboxAllow = true
    draftGroups = selectedGroup ? [selectedGroup] : []
    draftExternalEmails = []
    newExternalEmail = ''
    addressError = ''
    draftNotes = ''
    draftFailure = null
    editorOpen = true
  }

  function openEdit(entry: ContactEntry) {
    editorTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null
    editingEntry = entry
    draftNickname = entry.record.nickname
    draftDisplayName = entry.record.display_name ?? ''
    draftAccountId = entry.record.dmsg?.account_id ?? ''
    draftPinnedHandle = visibleDmsgHandle(entry.record.dmsg?.pinned_handle, entry.record.dmsg?.display_handle) ?? ''
    draftInboxAllow = entry.record.dmsg?.inbox_allow ?? true
    draftGroups = [...entry.record.groups]
    draftExternalEmails = entry.record.external_emails.map((e) => ({ ...e }))
    newExternalEmail = ''
    addressError = ''
    draftNotes = entry.record.notes ?? ''
    draftFailure = null
    editorOpen = true
  }

  function addDraftEmail() {
    const addr = newExternalEmail.trim().toLowerCase()
    if (!addr) return true
    const input = document.getElementById('contact-email-input') as HTMLInputElement
    if (!input.validity.valid || !addr.split('@')[1]?.includes('.')) {
      addressError = t('contactEmailInvalid')
      input.focus()
      return false
    }
    addressError = ''
    if (!draftExternalEmails.some((e) => e.address === addr)) {
      draftExternalEmails = [
        ...draftExternalEmails,
        { address: addr, trust_screener: false, auto_load_images: false }
      ]
    }
    newExternalEmail = ''
    return true
  }

  async function saveDraft() {
    if (saving || !addDraftEmail()) return
    saving = true
    draftFailure = null
    try {
      const previous = editingEntry?.record.dmsg
      const rawHandle = draftPinnedHandle.trim().replace(/^@+/, '')
      const canonicalHandle = rawHandle.toLowerCase()
      const sameIdentity = previous?.account_id === draftAccountId.trim()
        && (previous?.pinned_handle ?? '').toLowerCase() === canonicalHandle
      const dmsg = draftAccountId.trim()
        ? {
            account_id: draftAccountId.trim(),
            pinned_handle: canonicalHandle || null,
            display_handle: rawHandle && rawHandle !== canonicalHandle ? rawHandle : null,
            known_reset_generation: sameIdentity ? previous?.known_reset_generation ?? null : null,
            inbox_allow: draftInboxAllow,
            verified_at: sameIdentity ? previous?.verified_at ?? null : null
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
      if (!alive || !unlocked) return
      if (!editingEntry) { tab = 'all'; query = '' }
      selectedId = saved.id
      editorOpen = false
      toast(() => saved.conflict ? t('conflictTitle', {title: effectiveName(saved.record)}) : t('contactsSaved'))
      await refreshAll()
      if (selectedId === saved.id) reading = true
    } catch (e) {
      draftFailure = e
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
    if (ruleBusy) return
    ruleBusy = true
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
      await refreshAll()
    } catch (e) {
      if (alive) toast(() => errorText(e))
    } finally { ruleBusy = false }
  }

  async function markVerified(entry: ContactEntry) {
    const report = await call<{warnings: SafetyWarning[]}>('contacts/check_safety', {id: entry.id, parent: entry.revision})
    if (!alive || !unlocked) return
    if (report.warnings.length) {
      safetyError = null
      safetyEntry = entry
      safetyWarnings = report.warnings
      safetyChecked = false
      safetyDialogOpen = true
      return
    }
    await call('contacts/mark_verified', {id: entry.id, parent: entry.revision})
    if (alive) { toast(() => t('contactsVerified')); await refresh() }
  }

  async function syncProjectionNow() {
    syncingProjection = true
    try {
      const res = await call<{ projection: ProjectionState; pending_jobs: number }>(
        'contacts/sync_projection'
      )
      projection = res.projection
      pendingJobs = res.pending_jobs
      if (!alive) return
      if (!pendingJobs) toast(() => t('contactsProjectionSynced'))
      void refreshAll()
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
      void refreshAll()
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      blockExternalBusy = false
    }
  }

  async function confirmSafetyPinUpdate() {
    if (!safetyEntry || !safetyChecked) return
    safetyBusy = true
    safetyError = null
    try {
      const transferWarn = safetyWarnings.find((w) => w.kind === 'handle_transferred')
      const resetWarn = safetyWarnings.find((w) => w.kind === 'content_root_reset')
      await call('contacts/confirm_identity_change', {
        id: safetyEntry.id,
        parent: safetyEntry.revision,
        new_account_id: transferWarn?.observed_account_id ?? null,
        new_pinned_handle: transferWarn?.pinned_handle ?? null,
        new_reset_generation: resetWarn?.observed_reset_generation ?? null
      })
      safetyDialogOpen = false
      safetyWarnings = []
      safetyChecked = false
      void refreshAll()
    } catch (e) {
      if (alive) safetyError = e
    } finally {
      safetyBusy = false
    }
  }

  async function exportVcardNow() {
    vcardBusy = true
    vcardError = ''
    try {
      const result = await bridge(() => window.dmsg.exportVcard())
      if (result !== null && alive) {
        vcardExportText = result
        toast(() => t('contactsVcardExported'))
      }
    } catch (e) { if (alive) vcardError = errorText(e) }
    finally { vcardBusy = false }
  }

  async function chooseVcard() {
    vcardBusy = true
    vcardError = ''
    try {
      const raw = await bridge(() => window.dmsg.pickVcard())
      if (raw !== null && alive) { vcardDraft = raw; vcardResult = null }
    } catch (e) { if (alive) vcardError = errorText(e) }
    finally { vcardBusy = false }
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
      void refreshAll()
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

{#snippet blockRules()}
        <div class="mx-auto mb-4 min-w-0 max-w-2xl border-b border-line p-3">
          <h2 class="text-title-3 font-semibold text-ink">{t('contactsBlockExternalTitle')}</h2>
          <div class="mt-2 grid gap-2">
            <TextField
              bind:value={newBlockedExternal} disabled={blockExternalBusy}
              label={t('contactsBlockExternalTitle')}
              hideLabel
              placeholder={t('contactsBlockExternalPlaceholder')}
              class="flex-1"
            />
            <button
              type="button"
              class={buttonClass('secondary', 'sm', 'justify-self-start')}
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
                  <span class="min-w-0 break-all font-mono text-code text-ink" dir="ltr">{rule}</span>
                  <button
                    type="button"
                    class={buttonClass('subtle', 'xs')}
                    onclick={() => unblockRule = {value: rule, account: false}}
                  >
                    {t('contactsUnblockGlobal')}
                  </button>
                </li>
              {/each}
            </ul>
          {/if}
          {#if blockedAccounts.length}
            <h3 class="mt-4 text-callout font-medium">{t('contactsTabDmsg')}</h3>
            <ul class="divide-y divide-line">
              {#each blockedAccounts as account (account)}
                <li class="flex flex-wrap items-center justify-between gap-2 py-2">
                  <Id id={account} copyLabel={t('copy')} />
                  <button class={buttonClass('subtle', 'xs')} onclick={() => unblockRule = {value: account, account: true}}>{t('contactsUnblockGlobal')}</button>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
{/snippet}

{#if !unlocked}
  <Locked {status} />
{:else}
  <div bind:clientWidth={width} class="flex h-full min-h-0 min-w-0 flex-col bg-paper" data-testid="contacts-view">
    <header class="flex shrink-0 flex-wrap items-center gap-2 border-b border-line bg-paper px-3 py-1.5">
      {#if compact && reading}
        <button class={buttonClass('subtle', 'sm')} onclick={backToList} data-testid="contact-back"><Icon name="back" class="rtl:rotate-180" />{t('contacts')}</button>
      {:else if compact}
        <div class="max-w-52"><Select value={tab} options={tabs.map(item => ({value: item.value, label: item.label}))} label={t('contacts')} onChange={pickTab} testid="contacts-filter" /></div>
      {:else}
        <TabBar embedded value={tab} items={tabs} label={t('contacts')} testid="contacts-tab" onPick={pickTab} />
      {/if}
      <div class="ms-auto flex flex-wrap items-center gap-2">
        <button class={buttonClass('secondary','sm')} onclick={() => { vcardError = ''; vcardResult = null; vcardExportText = ''; vcardOpen = true }} data-testid="contacts-vcard">{t('contactsVcard')}</button>
        <button class={buttonClass('primary','sm')} onclick={openNew} data-testid="contacts-new"><Icon name="add" />{t('contactsNew')}</button>
      </div>
    </header>
    <div class="flex min-h-0 flex-1">
    <aside class={cn('min-w-0 flex-col bg-paper-dim', compact ? (reading ? 'hidden' : 'flex flex-1') : 'flex w-[min(var(--pane,288px),42%)] shrink-0 border-e border-line')}>
      <div class="border-b border-line px-3 py-2">
        <TextField type="search" bind:value={query} label={t('contactsSearchPlaceholder')} hideLabel placeholder={t('contactsSearchPlaceholder')} data-testid="contacts-search" />
      </div>

      {#if groups.length > 0 && tab === 'all'}
        <div class="flex max-h-24 flex-wrap gap-1.5 overflow-y-auto border-b border-line px-3 py-2">
          {#each groups as grp (grp)}
            <button
              type="button"
              class={cn(
                'max-w-full truncate rounded-md px-2 py-1 text-caption transition-colors',
                selectedGroup === grp
                  ? 'bg-forest text-on-forest'
                  : 'bg-wash text-muted hover:text-ink'
              )}
              aria-pressed={selectedGroup === grp} title={grp}
              onclick={() => (selectedGroup = selectedGroup === grp ? null : grp)}
            >
              {grp}
            </button>
          {/each}
        </div>
      {/if}

      {#if rulesError}<Notice tone="warn">{rulesError}{#snippet action()}<button class={buttonClass('subtle','sm')} onclick={refreshRules}>{t('retry')}</button>{/snippet}</Notice>{/if}
      {#if pendingJobs > 0}
        <div class="border-b border-line px-3 py-2">
          <Notice tone="warn" testid="contacts-projection-pending">
            <span>{t('contactsProjectionPending', { count: pendingJobs })}</span>
            {#if projectionFailure}<p>{projectionFailure}</p>{/if}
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
        {#if compact && tab === 'blocked'}{@render blockRules()}{/if}

        {#if loading || (!error && staleList && hits.length === 0)}
          <div class="p-4"><Placeholder rows={5} /></div>
        {:else if error}
          <div class="p-4"><Notice tone="danger">{error}{#snippet action()}<button class={buttonClass('subtle','sm')} onclick={refresh}>{t('retry')}</button>{/snippet}</Notice></div>
        {:else if !hits.length && (query.trim() || selectedGroup || tab !== 'all')}
          <Empty icon="search" title={t(query.trim() || selectedGroup ? 'noResults' : 'contactsPickerEmpty')} testid="contacts-filter-empty">
            {#snippet actions()}
              {#if query.trim() || selectedGroup}<button class={buttonClass('secondary','sm')} onclick={() => { query = ''; selectedGroup = null }}>{t('clearSearch')}</button>{/if}
            {/snippet}
          </Empty>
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
          <ul data-list inert={staleList} class="grid gap-0.5 px-2 py-1" aria-label={t('contacts')}>
            {#each hits as hit (hit.entry.id)}
              {@const rec = hit.entry.record}
              {@const name = effectiveName(rec)}
              {@const active = hit.entry.id === selectedId}
              <li>
                <button
                  type="button"
                  data-row onkeydown={focusListRow} tabindex={active || !selectedId ? 0 : -1}
                  id={`contact-${hit.entry.id}`} aria-current={active ? 'true' : undefined}
                  class={cn(
                    'flex min-h-14 w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-start transition-colors duration-100',
                    active ? 'bg-select text-ink' : 'hover:bg-wash text-ink-2'
                  )}
                  onclick={() => selectContact(hit.entry.id)}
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
                    {#if subtitle(rec) && subtitle(rec) !== name}
                      <bdi dir="ltr" class="block truncate text-caption text-muted">{subtitle(rec)}</bdi>
                    {/if}
                  </span>
                </button>
              </li>
            {/each}
          </ul>
          {#if hasMore}<button class={buttonClass('subtle', 'sm', 'm-2')} disabled={loadingMore}
            onclick={async () => { loadingMore = true; limit += 200; try { await refresh() } finally { loadingMore = false } }}>{t('more')}</button>{/if}
        {/if}
      </div>
    </aside>

    {#if !compact}<PaneHandle name="contacts" min={220} max={420} />{/if}

    <section bind:this={detailPane} tabindex="-1" aria-label={t('contacts')} class={cn('min-h-0 min-w-0 flex-1 overflow-y-auto p-5 outline-none [overflow-wrap:anywhere]', compact && !reading ? 'hidden' : '')}>

      {#if !compact && tab === 'blocked'}{@render blockRules()}{/if}
      {#if selected}
        {@const rec = selected.record}
        {@const name = effectiveName(rec)}
        {@const sources = rec.dmsg ? projection?.blocked_accounts[rec.dmsg.account_id] : undefined}
        <div class="mx-auto grid max-w-2xl min-w-0 grid-cols-[minmax(0,1fr)] gap-6" data-testid="contact-detail">
          <header class="flex flex-wrap items-start justify-between gap-4 border-b border-line pb-4">
            <div class="flex min-w-0 items-center gap-3.5">
              <Avatar id={rec.dmsg?.account_id ?? selected.id} {name} size="lg" person />
              <div class="min-w-0">
                <div class="flex flex-wrap items-center gap-2">
                  <h2 dir="auto" class="select-text text-title-2 font-semibold text-ink">{name}</h2>
                  {#if rec.blocked}
                    <Pill tone="danger">{t('contactsTabBlocked')}</Pill>
                  {:else if rec.dmsg?.verified_at}
                    <Pill tone="ok">{t('contactsVerified')}</Pill>
                  {:else if rec.dmsg}
                    <Pill tone="neutral">{t('contactsUnverified')}</Pill>
                  {/if}
                </div>
                {#if rec.display_name && rec.display_name !== name}
                  <p dir="auto" class="mt-0.5 select-text text-callout text-muted">{rec.display_name}</p>
                {/if}
                {#if sources && formatSources(sources)}
                  <p class="mt-1 text-caption text-danger">
                    {t('contactsBlockSources', { sources: formatSources(sources) })}
                  </p>
                {/if}
              </div>
            </div>

            <div class="flex flex-wrap items-center gap-2">
              {#if (rec.dmsg || rec.external_emails.length) && go && !rec.blocked}
                {@const targets = composeTargets(rec)}
                {#if targets.length > 1}
                  <DropdownMenu.Root dir={localeDir(locale())}>
                    <DropdownMenu.Trigger class={buttonClass('primary', 'sm')} disabled={targets.every(target => target.blocked)} data-testid="contact-compose"><Icon name="mail" />{t('emailWrite')}<Icon name="chevron-down" /></DropdownMenu.Trigger>
                    <DropdownMenu.Portal><DropdownMenu.Content class={menuContentClass}>
                      {#each targets as target (target.recipient)}
                        <DropdownMenu.Item class={menuItemClass} disabled={target.blocked} onSelect={() => composeTo(target)}><bdi dir="ltr">{target.address}</bdi></DropdownMenu.Item>
                      {/each}
                    </DropdownMenu.Content></DropdownMenu.Portal>
                  </DropdownMenu.Root>
                {:else}
                  <button
                    type="button"
                    class={buttonClass('primary', 'sm')}
                    disabled={targets[0].blocked}
                    onclick={() => composeTo(targets[0])}
                  >
                    <Icon name="mail" />{t('emailWrite')}
                  </button>
                {/if}
                {#if rec.dmsg}<button
                  type="button"
                  class={buttonClass('secondary', 'sm')}
                  onclick={() => go(`/channels?direct=${encodeURIComponent(rec.dmsg!.account_id)}`)}
                >
                  {t('startConversation')}
                </button>{/if}
              {/if}
              <button
                type="button"
                class={buttonClass('secondary', 'sm')}
                onclick={() => openEdit(selected)}
              >
                {t('edit')}
              </button>
              <DropdownMenu.Root dir={localeDir(locale())}>
                <DropdownMenu.Trigger class={iconButtonClass()} aria-label={t('moreActions')} title={t('moreActions')} data-testid="contact-more"><Icon name="more" /></DropdownMenu.Trigger>
                <DropdownMenu.Portal><DropdownMenu.Content class={menuContentClass}>
                  {#if rec.dmsg}
                    <DropdownMenu.Item class={menuItemClass} onSelect={() => { confirmEntry = selected; verifyOpen = true }}>{t('contactsMarkVerified')}</DropdownMenu.Item>
                  {/if}
                  <DropdownMenu.Item class={menuItemClass} onSelect={() => { confirmEntry = selected; blockConfirmOpen = true }}>{t(rec.blocked ? 'contactsUnblockGlobal' : 'contactsBlockGlobal')}</DropdownMenu.Item>
                  <DropdownMenu.Item class={cn(menuItemClass, 'text-danger')} onSelect={() => { confirmEntry = selected; deleteConfirmOpen = true }}>{t('remove')}</DropdownMenu.Item>
                </DropdownMenu.Content></DropdownMenu.Portal>
              </DropdownMenu.Root>
            </div>
          </header>

          {#if rec.dmsg}
            <section class="@container">
              <h3 class="mb-1 text-title-3 font-semibold text-ink">{t('contactsTabDmsg')}</h3>
              <dl class="divide-y divide-line">
                <Fact compact label={t('contactsAccountId')}><Id id={rec.dmsg.account_id} copyLabel={t('copy')} /></Fact>
                {#if rec.dmsg.pinned_handle}
                  {@const shownHandle = visibleDmsgHandle(rec.dmsg.pinned_handle, rec.dmsg.display_handle) ?? rec.dmsg.pinned_handle}
                  <Fact compact label={t('contactsPinnedHandle')}>
                    <Id id={`@${shownHandle}`} full wrap copyLabel={t('copy')} testid="contact-copy-handle" />
                  </Fact>
                {/if}
                <Fact compact label={t('contactsInboxAllow')}>
                  <Pill tone={rec.dmsg.inbox_allow ? 'ok' : 'neutral'}>{t(rec.dmsg.inbox_allow ? 'on' : 'off')}</Pill>
                </Fact>
              </dl>
            </section>
          {/if}

          {#if rec.external_emails.length}
            <section class="grid min-w-0 gap-1">
              <h3 class="text-title-3 font-semibold text-ink">{t('contactsExternalEmails')}</h3>
              {#each rec.external_emails as email, idx (selected.id + ':' + email.address)}
                <div class="grid min-w-0 gap-1 border-b border-line py-2">
                  <div class="flex min-w-0 items-center gap-2">
                    <Id id={email.address} full wrap copyLabel={t('copy')} />
                    {#if go && !rec.blocked}
                      <button class={iconButtonClass('ghost', 'md', 'shrink-0')} title={t('emailWrite')} aria-label={t('emailWrite') + ' · ' + email.address} disabled={emailBlocked(email.address)} onclick={() => go(`/inbox?to=${encodeURIComponent(email.address)}`)}><Icon name="mail" /></button>
                    {/if}
                  </div>
                  <Collapsible class="text-callout text-muted">
                    {#snippet title()}{t('settings')}{/snippet}
                    <div class="grid gap-2 py-2">
                      <Switch disabled={ruleBusy} bind:checked={() => email.trust_screener, v => void toggleEmailRule(selected!, idx, 'trust_screener', v)}>
                        <span class="text-callout text-ink-2">{t('contactsTrustScreener')}</span>
                      </Switch>
                      <Switch disabled={ruleBusy} bind:checked={() => email.auto_load_images, v => void toggleEmailRule(selected!, idx, 'auto_load_images', v)}>
                        <span class="text-callout text-ink-2">{t('contactsAutoLoadImages')}</span>
                      </Switch>
                    </div>
                  </Collapsible>
                </div>
              {/each}
            </section>
          {/if}

          {#if rec.fields.length}
            <dl class="grid gap-2">{#each rec.fields as field}<div><dt class="text-callout font-medium text-muted">{field.label}</dt><dd class="select-text whitespace-pre-wrap text-body" dir="auto">{field.value}</dd></div>{/each}</dl>
          {/if}
          {#if rec.groups.length > 0 || rec.notes}
            <div class="grid min-w-0 gap-3">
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
                  <p class="mt-1 select-text whitespace-pre-wrap text-body text-ink-2">{rec.notes}</p>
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
  </div>

  <Dialog
    bind:open={editorOpen} dismissible={!saving}
    onCloseAutoFocus={e => {
      if (editorTrigger?.isConnected) { e.preventDefault(); editorTrigger.focus() }
    }}
    onOpenAutoFocus={e => { e.preventDefault(); document.getElementById('contact-nickname')?.focus() }}
    title={editingEntry ? t('contactsEdit') : t('contactsNew')}
    icon="profile"
    wide
    testid="contact-editor-dialog"
  >
    <fieldset class="editor-fields grid min-w-0 gap-4" disabled={saving}>
      {#if draftFailure}
        <Notice tone="danger">{errorText(draftFailure)}</Notice>
      {/if}
      <div class="divide-y divide-line border-y border-line">
        <TextField inline id="contact-nickname" bind:value={draftNickname} label={t('contactsNickname')}
          hint={t('contactsNicknameHint')} data-testid="contact-nickname-input" />
        <TextField inline bind:value={draftDisplayName} label={t('contactsDisplayName')} />
      </div>
      <section>
        <h3 class="mb-1 text-body font-semibold">{t('contactsTabDmsg')}</h3>
        <div class="divide-y divide-line border-y border-line">
          <TextField inline bind:value={draftAccountId} label={t('contactsAccountId')} mono dir="ltr" />
          <TextField inline bind:value={draftPinnedHandle} disabled={!draftAccountId.trim()} label={t('contactsPinnedHandle')}
            hint={t('contactsPinnedHandleHint')} mono dir="ltr" />
        </div>
        {#if draftAccountId.trim()}
          <div class="pt-2"><Checkbox bind:checked={draftInboxAllow}>
            <span class="text-callout text-ink-2">{t('contactsInboxAllow')}</span>
          </Checkbox></div>
        {/if}
      </section>
      <div class="grid gap-2">
        <p class="text-callout font-medium text-ink-2">{t('contactsExternalEmails')}</p>
        <div class="flex items-start gap-2">
          <TextField
            id="contact-email-input" bind:value={newExternalEmail} error={addressError}
            oninput={() => addressError = ''} onkeydown={event => { if (event.key === 'Enter' && !event.isComposing) { event.preventDefault(); addDraftEmail() } }}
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
            disabled={!newExternalEmail.trim()}
          >
            {t('contactsExternalEmailAdd')}
          </button>
        </div>
        {#if draftExternalEmails.length > 0}
          <ul class="divide-y divide-line rounded-lg border border-line">
            {#each draftExternalEmails as item, idx (item.address)}
              <li class="flex items-center justify-between gap-2 px-3 py-1.5">
                <span class="min-w-0 break-all font-mono text-code text-ink" dir="ltr">{item.address}</span>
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
      <div>
        <p class="mb-1.5 text-callout font-medium text-ink-2">{t('contactsGroups')}</p>
        <TagInput label={t('contactsGroups')} max={32} maxLength={64} bind:tags={draftGroups} placeholder={t('contactsGroupsPlaceholder')} />
      </div>
      <TextArea bind:value={draftNotes} label={t('contactsNotes')} rows={3} />
    </fieldset>
    {#snippet footer()}
      <button type="button" class={buttonClass('ghost', 'md', 'ms-auto')} disabled={saving} onclick={() => (editorOpen = false)}>
        {t('cancel')}
      </button>
      <button
        type="button"
        class={buttonClass('primary')}
        disabled={saving || !(draftNickname.trim() || draftDisplayName.trim() || draftAccountId.trim() || newExternalEmail.trim() || draftExternalEmails.length)}
        onclick={saveDraft}
        data-testid="contact-save-btn"
      >
        {t('save')}
      </button>
    {/snippet}
  </Dialog>

  <Confirm bind:open={() => unblockRule !== null, next => { if (!next) unblockRule = null }} title={t('contactsUnblockConfirmTitle')}
    confirm={t('contactsUnblockGlobal')} focusCancel tone="warn" onReview={refreshAll}
    onConfirm={async () => {
      const rule = unblockRule
      if (!rule) return
      if (rule.account) await call('contacts/block_account', {account_id: rule.value, blocked: false})
      else await call('contacts/block_external', {rule: rule.value, blocked: false})
      if (alive) await refreshAll()
    }}>
    {#snippet body()}<bdi dir="ltr" class="select-text break-all font-mono text-code">{unblockRule?.value}</bdi>{/snippet}
  </Confirm>
  {#if confirmEntry}
    {@const target = confirmEntry}
    <Confirm
      bind:open={blockConfirmOpen}
      title={target.record.blocked ? t('contactsUnblockConfirmTitle') : t('contactsBlockConfirmTitle')}
      description={target.record.blocked ? t('contactsUnblockConfirmBody') : t('contactsBlockConfirmBody')}
      confirm={target.record.blocked ? t('contactsUnblockGlobal') : t('contactsBlockGlobal')}
      tone={target.record.blocked ? 'warn' : 'danger'}
      focusCancel={true}
      onConfirm={async () => {
        await call('contacts/set_blocked', { id: target.id, blocked: !target.record.blocked })
        void refreshAll()
      }}
      onReview={() => refresh()}
    >{#snippet body()}<p class="break-all text-body">{effectiveName(target.record)}</p>{/snippet}</Confirm>
    <Confirm
      bind:open={deleteConfirmOpen}
      title={t('contactsDeleteConfirmTitle')}
      description={t('contactsDeleteConfirmBody')}
      confirm={t('remove')}
      tone="danger"
      focusCancel={true}
      onConfirm={async () => {
        await call('contacts/delete', { id: target.id, parent: target.revision })
        toast(() => t('contactsDeleted'))
        void refreshAll()
      }}
      onReview={() => refresh()}
    >{#snippet body()}<p class="break-all text-body">{effectiveName(target.record)}</p>{/snippet}</Confirm>
    <Confirm bind:open={verifyOpen} title={t('contactsMarkVerified')} description={t('contactVerifyHint')} confirm={t('contactsMarkVerified')} tone="warn" focusCancel onConfirm={() => markVerified(target)} onReview={refresh}>
      {#snippet body()}<p>{effectiveName(target.record)}</p><bdi dir="ltr" class="font-mono text-code">{target.record.dmsg?.account_id}</bdi>{/snippet}
    </Confirm>
  {/if}

  <Dialog
    bind:open={safetyDialogOpen} dismissible={!safetyBusy}
    title={t('contactsSafetyAlertTitle')}
    icon="warning"
    tone="danger"
    testid="contact-safety-dialog"
  >
    <div class="grid gap-3">
      {#if safetyEntry}
        <div>
          <p class="text-body font-medium">{effectiveName(safetyEntry.record)}</p>
          <bdi dir="ltr" class="select-text break-all font-mono text-code text-muted">{safetyEntry.record.dmsg?.account_id}</bdi>
        </div>
      {/if}
      {#if safetyError}<Notice tone="danger">{errorText(safetyError)}</Notice>{/if}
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
      <Checkbox disabled={safetyBusy} bind:checked={safetyChecked}>
        <span class="text-callout text-ink">{t('contactsSafetyConfirmCheck')}</span>
      </Checkbox>
    </div>
    {#snippet footer()}
      <button
        type="button"
        class={buttonClass('secondary')}
        disabled={safetyBusy} onclick={() => (safetyDialogOpen = false)}
      >
        {t('cancel')}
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
    bind:open={vcardOpen} dismissible={!vcardBusy}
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
      <div class="flex flex-wrap gap-2">
        <button class={buttonClass('secondary', 'sm')} disabled={vcardBusy} onclick={chooseVcard} data-testid="contacts-vcard-pick">{t('chooseFile')}</button>
        <button class={buttonClass('subtle', 'sm')} disabled={vcardBusy} onclick={exportVcardNow} data-testid="contacts-vcard-export">{t('contactsVcardExport')}</button>
        {#if vcardExportText}<CopyButton class={buttonClass('subtle', 'sm')} value={vcardExportText} label={t('copy')} />{/if}
      </div>
      <TextArea
        bind:value={vcardDraft} disabled={vcardBusy} oninput={() => { vcardResult = null; vcardError = '' }}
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
        disabled={vcardBusy} onclick={() => (vcardOpen = false)}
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
