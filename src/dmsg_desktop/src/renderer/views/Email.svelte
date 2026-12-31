<script lang="ts">
  import { ContextMenu, DropdownMenu } from 'bits-ui'
  import { onDestroy, onMount, tick, untrack } from 'svelte'
  import Avatar from '../components/Avatar.svelte'
  import Checkbox from '../components/Checkbox.svelte'
  import Collapsible from '../components/Collapsible.svelte'
  import Confirm from '../components/Confirm.svelte'
  import Count from '../components/Count.svelte'
  import { MediaQuery } from 'svelte/reactivity'
  import { focusListRow } from '../components/list-keys'
  import LinkedText from '../components/LinkedText.svelte'
  import { followLink } from '../components/link-confirm.svelte'
  import { webDestination } from '../../shared/links'
  import { emailHtmlContent, sizeEmail } from './email/html'
  import { emailHtmlDocument } from './email/format'
  import HighlightText from '../components/HighlightText.svelte'
  import type { HighlightSpan } from '../components/highlight'
  import type { Glyph } from '../components/glyphs'
  import Icon from '../components/Icon.svelte'
  import Empty from '../components/page/Empty.svelte'
  import Locked from '../components/page/Locked.svelte'
  import Notice from '../components/page/Notice.svelte'
  import Pill from '../components/page/Pill.svelte'
  import TabBar from '../components/page/TabBar.svelte'
  import PaneHandle from '../components/PaneHandle.svelte'
  import Select from '../components/Select.svelte'
  import TargetMenu from '../components/TargetMenu.svelte'
  import TextField from '../components/TextField.svelte'
  import Tooltip from '../components/Tooltip.svelte'
  import { toast } from '../components/toast.svelte'
  import { buttonClass, cn, iconButtonClass, menuContentClass, menuItemClass, modalOpen } from '../components/ui'
  import { locale, t, type Label } from '../i18n/index.svelte'
  import { localeDir } from '../../shared/locales'
  import { ago, bridge, call, CallError, code, errorText, onChange, single, singleMode, when } from '../rpc'
  import { remember, remembered } from '../view-memory'
  import { nameOf } from './channels/names.svelte'
  import { display, watchDisplays, type Mode } from '../display.svelte'
  import { watchContent } from '../content-refresh'
  import { flushOnLeave } from '../checkpoint-writer'
  import { MailCheckpoint } from './email/checkpoint.svelte'
  import DisplayNotice from '../components/DisplayNotice.svelte'
  import ComposeEmail from './email/ComposeEmail.svelte'
  import PendingRows from './pending/PendingRows.svelte'
  import type { PendingRow } from './pending/pending'
  import MailThread, { type ThreadRow } from './email/MailThread.svelte'
  import {
    canArchive,
    canAutoMarkRead,
    canCategorize,
    canGuardFeedback,
    canMarkRead,
    canStar,
    canTrash,
    categorySenderKey,
    displayedEmailRows,
    effectiveCategoryOf,
    EMAIL_CATEGORY_ORDER,
    hasGuardPhishing,
    hasSecurityWarning,
    isRestoreFolder,
    isScreener,
    isSelectable,
    isSuspectedSpam,
    MAX_EMAIL_BATCH,
    nextSelectionAfterRemoval,
    rawCategoryOf,
    selectionRange,
    shouldShowCategoryBar,
    summarizeSelection,
    undoFolderFor,
    type EmailBatchReport,
    type EmailCategory,
    type EmailCategoryCount,
    type EmailCategoryFilter,
    type EmailFolder,
    type MailGuardReason
  } from './email/actions'
  import {
    dmsgMailRecipient,
    isAccountId,
    preferredMailRecipient,
    preferredMailRecipients,
    replyAllCcRecipients
  } from './email/recipients'

  type Folder = EmailFolder
  const PAGE = 100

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
  let category = $state<EmailCategoryFilter>((remembered('email.category') as EmailCategoryFilter) ?? 'all')
  let items = $state.raw<any[]>([])
  let hoveredRow = $state<string | null>(null)
  let focusedRow = $state<string | null>(null)
  let spamExpanded = $state(false)
  let listedQuery = $state('')
  let counts = $state({
    automation: undefined as { send: boolean; fold_suspected_spam?: boolean } | undefined,
    pending_marks: 0,
    conflicting_marks: 0,
    inbox: 0,
    inbox_unread: 0,
    screener: 0,
    sent: 0,
    archive: 0,
    trash: 0,
    categories_enabled: true as boolean | undefined,
    enabled_categories: undefined as EmailCategory[] | undefined,
    category_rules_count: 0 as number | undefined,
    inbox_categories: undefined as Record<string, EmailCategoryCount> | undefined
  })
  let screenerPool = $state<any>(null)
  let settings = $state<any>(null)
  let selectedId = $state<string | null>(remembered('email.selected') ?? null)
  let detail = $state<any>(null)
  let thread = $state.raw<{ anchor: string; rows: ThreadRow[] } | null>(null)
  let threadError = $state.raw<{ anchor: string; cause: unknown } | null>(null)
  let member = $state<string | null>(null)
  const threadRows = $derived(thread && thread.anchor === selectedId ? thread.rows : [])
  const readingId = $derived(member && threadRows.some(row => row.email_id === member) ? member : selectedId)
  let threadSeq = 0
  let detailLoading = $state(false)
  let allowRemoteImages = $state(false)
  let query = $state('')
  let pageSize = $state(PAGE)
  let hasMore = $state(false)
  let subjectSpans = $state(new Map<string, HighlightSpan[]>())
  let width = $state(0)
  const compact = $derived(width > 0 && width < 740)
  let folderSpace = $state(0)
  let tabsWidth = $state(0)
  const useFolderPicker = $derived(compact || tabsWidth > folderSpace)
  let categorySpace = $state(0)
  let categoryPillsWidth = $state(0)
  const useCategoryPicker = $derived(compact || categoryPillsWidth > categorySpace)
  let reading = $state(false)
  let detailError = $state.raw<unknown>(null)
  let syncError = $state.raw<unknown>(null)
  let readingPane = $state<HTMLElement>()
  let explicitRead: string | null = null
  let openingLink = ''
  const dark = new MediaQuery('(prefers-color-scheme: dark)')
  let previousSearch = ''
  let previousFolder: Folder | null = null
  let previousCategory: EmailCategoryFilter | null = null
  let savingAttachment = $state(false)
  let returnFromCompose: HTMLElement | null = null
  let composeFrom = $state('')
  let decision = $state<{id: string; sender: string; action: 'block' | 'delete'} | null>(null)
  let loading = $state(false)
  let syncing = $state(false)
  let busy = $state(false)
  let batchBusy = $state(false)
  let selectMode = $state(false)
  let chosen = $state(new Set<string>())
  let selectionAnchor = $state<string | null>(null)
  let confirmBatchDelete = $state(false)
  let error = $state.raw<unknown>(null)
  let composeOpen = $state(false)
  let checkpoint = $state<MailCheckpoint>()
  onMount(() => flushOnLeave(() => checkpoint?.writer))
  let checkpointError = $state('')
  let queued = $state<PendingRow[]>([])
  let returnedDraft = $state(0)
  let queueRequest = 0

  async function loadQueue() {
    if (!status?.draft_checkpoints) return
    const session = status.session
    const request = ++queueRequest
    try {
      const rows = await call<PendingRow[]>('pending/list', { session })
      if (alive && session === status.session && request === queueRequest) queued = rows.filter(row => row.kind === 'mail' || row.kind === 'mark')
    } catch (e) { if (alive) syncError = e }
  }

  async function restoreEditor() {
    const store = new MailCheckpoint(status.session)
    try {
      const context = await store.restore()
      if (!alive || store.session !== status.session) return
      checkpoint = store
      checkpointError = ''
      if (!composeOpen && context) startCompose(context)
    } catch (e) { if (alive) checkpointError = errorText(e) }
  }

  async function editQueued(id: string) {
    const session = status.session
    if (!checkpoint) return
    const context = await checkpoint.returnToDraft(id)
    if (!alive || session !== status.session) return
    returnedDraft++
    startCompose(context)
  }

  // The daemon carries out the decision and announces what came of it.
  function queueChanged() {
    void loadQueue()
    void reloadLocal()
    void refreshCounts()
  }

  let composeTo = $state('')
  let composeAccount = $state('')
  let composeCc = $state('')
  let composeSubject = $state('')
  let composeInReplyTo = $state('')
  let composeThreadId = $state('')
  let confirmEmptyTrash = $state(false)
  let confirmBccReplyAll = $state(false)
  let forgetPinAddress = $state<string | null>(null)
  let handledQueryTo = ''
  let handledQueryOpen = ''

  let alive = true
  let detailSeq = 0
  let replySeq = 0
  let sessionSeq = 0
  let contactHandles = $state<Record<string, string>>({})
  let handleSeq = 0
  let dmsgContactCache: { stamp: string; handles: Map<string, string> } | null = null

  async function loadDmsgHandleMap(stamp: string): Promise<Map<string, string> | null> {
    if (dmsgContactCache && dmsgContactCache.stamp === stamp) return dmsgContactCache.handles
    try {
      const hits = await call<any[]>('contacts/search', { query: '', filter: 'dmsg', limit: 2000 })
      const handles = new Map<string, string>()
      for (const hit of hits ?? []) {
        const dmsg = hit?.entry?.record?.dmsg
        if (typeof dmsg?.account_id === 'string') {
          const recipient = dmsgMailRecipient(dmsg.account_id, dmsg.pinned_handle, dmsg.display_handle)
          if (recipient !== dmsg.account_id) handles.set(dmsg.account_id.toLowerCase(), recipient)
        }
      }
      if (alive && sessionStamp() === stamp) dmsgContactCache = { stamp, handles }
      return handles
    } catch {
      // Reader stays available when contacts search is unavailable.
      return null
    }
  }

  async function resolveContactHandles(message: any) {
    const seq = ++handleSeq
    const stamp = sessionStamp()
    const emailId = message?.summary?.email_id
    const accounts = [...new Set(
      [
        message?.summary?.sender_account,
        ...(message?.summary?.to ?? []),
        ...(message?.cc ?? []),
        ...(message?.bcc ?? [])
      ].filter((value): value is string => typeof value === 'string' && isAccountId(value))
        .map((value) => value.trim())
    )]
    if (!accounts.length) {
      contactHandles = {}
      return
    }
    const handles = await loadDmsgHandleMap(stamp)
    const resolved: Record<string, string> = {}
    if (handles) {
      for (const account of accounts) {
        const found = handles.get(account.toLowerCase())
        if (found) resolved[account.toLowerCase()] = found
      }
    }
    if (alive && unlocked && seq === handleSeq && detail?.summary?.email_id === emailId) {
      contactHandles = resolved
    }
  }


  const unlocked = $derived(status?.state === 'unlocked')
  const routeParams = $derived(new URLSearchParams(route.split('?')[1] ?? ''))
  const wantedTo = $derived(routeParams.get('to') ?? '')
  const wantedOpen = $derived(routeParams.get('open') ?? '')

  const folderLabels: Record<Folder, Label> = {
    inbox: 'emailFolderInbox', screener: 'emailFolderScreener', sent: 'emailFolderSent',
    archive: 'emailFolderArchive', trash: 'emailFolderTrash'
  }
  const categoryLabels: Record<EmailCategoryFilter, Label> = {
    all: 'emailCategoryAll',
    primary: 'emailCategoryPrimary',
    updates: 'emailCategoryUpdates',
    purchases: 'emailCategoryPurchases',
    promotions: 'emailCategoryPromotions',
    social: 'emailCategorySocial',
    forums: 'emailCategoryForums'
  }
  const categoryIcons: Record<EmailCategoryFilter, Glyph> = {
    all: 'inbox',
    primary: 'mail',
    updates: 'bell',
    purchases: 'purchases',
    promotions: 'promotions',
    social: 'members',
    forums: 'channels'
  }
  const folders = $derived(Object.entries(folderLabels).map(([value, label]) => ({
    value, label: t(label), count: value === 'inbox' ? counts.inbox_unread : value === 'screener' ? counts.screener : 0
  })))
  const selecting = $derived(selectMode || chosen.size > 0)
  const enabledCategories = $derived<EmailCategory[]>(
    counts.enabled_categories?.length
      ? EMAIL_CATEGORY_ORDER.filter((cat) => counts.enabled_categories!.includes(cat))
      : [...EMAIL_CATEGORY_ORDER]
  )
  // Search spans the whole folder. Keep the chosen category for when search closes.
  const hasCategories = $derived(folder === 'inbox' && !query.trim() && shouldShowCategoryBar(counts))
  // Selecting or reading hides the bar; the list keeps the category it shows.
  const showCategoryBar = $derived(hasCategories && !selecting && !(compact && reading))
  const activeCategory = $derived<EmailCategoryFilter>(
    hasCategories && category !== 'all' && enabledCategories.includes(category) ? category : 'all'
  )
  const categoryOptions = $derived(
    (['all', ...enabledCategories] as EmailCategoryFilter[]).map((value) => {
      const unread = value === 'all' ? 0 : (counts.inbox_categories?.[value]?.unread ?? 0)
      return {
        value,
        label: t(categoryLabels[value]),
        icon: categoryIcons[value],
        unread
      }
    })
  )

  // Keep rows in place while typing, but never act on a previous search.
  const staleList = $derived(listedQuery !== query.trim())
  const foldSpamActive = $derived(
    !listedQuery &&
      (folder === 'screener' || folder === 'inbox') &&
      counts.automation?.fold_suspected_spam !== false
  )
  const partitionedRows = $derived(
    displayedEmailRows(items, foldSpamActive, spamExpanded, selectedId, chosen)
  )
  const primaryItems = $derived(partitionedRows.primary)
  const foldedSpamItems = $derived(partitionedRows.folded)
  const displayedItems = $derived(partitionedRows.displayed)
  const focusRow = $derived(
    displayedItems.some(row => row.email_id === selectedId)
      ? selectedId
      : (primaryItems[0] ?? foldedSpamItems[0])?.email_id
  )
  $effect(() => {
    void folder
    void activeCategory
    spamExpanded = false
  })
  const selectableItems = $derived(displayedItems.filter(isSelectable))
  const allSelectableChosen = $derived(
    selectableItems.length > 0 &&
      selectableItems.slice(0, MAX_EMAIL_BATCH).every(row => chosen.has(row.email_id))
  )
  const selection = $derived(summarizeSelection(items, chosen))
  const batchIds = $derived(selection.items.map(row => row.email_id))
  const batchRestore = $derived(selection.canRestore && !selection.canArchive)
  const batchReadLabel = $derived(selection.preferMarkRead ? t('markRead') : t('emailMarkUnread'))
  const batchFilingLabel = $derived(batchRestore ? t(folder === 'trash' && selection.items.every(r => r.source === 'sent') ? 'restore' : 'emailMoveToInbox') : t('archive'))
  const batchStarLabel = $derived(selection.preferStar ? t('star') : t('unstar'))
  const anyWorking = $derived(busy || batchBusy)

  const screenerPercent = $derived(
    screenerPool && screenerPool.max_bytes > 0
      ? Math.min(100, Math.round((screenerPool.used_bytes / screenerPool.max_bytes) * 100))
      : 0
  )

  const sanitizedHtml = $derived(detail?.sanitized_html)
  const htmlBody = $derived(sanitizedHtml ? emailHtmlContent(sanitizedHtml) : null)
  onMount(() => window.dmsg.onMailLink(fragment => {
    if (!unlocked || selecting || (compact && !reading) || modalOpen() || detail?.summary.email_id !== readingId) return
    const link = htmlBody?.links.get(fragment)
    if (link) followLink(link.url)
  }))
  const formatMiB = (bytes: number) => `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
  const formatBytes = (bytes: number) =>
    bytes >= 1024 * 1024
      ? `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
      : bytes >= 1024
        ? `${Math.max(1, Math.round(bytes / 1024))} KiB`
        : `${bytes} B`

  function extractEmailAddress(raw: string | null | undefined): string {
    const trimmed = (raw ?? '').trim()
    if (!trimmed) return ''
    const match = trimmed.match(/<([^<>\s]+@[^<>\s]+)>/)
    if (match) return match[1].trim()
    return /^[^\s@<>]+@[^\s@<>]+\.[^\s@<>]+$/.test(trimmed) ? trimmed : ''
  }

  async function doForgetPqmailPin() {
    const addr = forgetPinAddress
    if (!addr || busy) return
    busy = true
    try {
      await call('email/pqmail_forget_pin', { address: addr })
      if (!alive) return
      forgetPinAddress = null
      toast(() => t('emailPqmailForgetKeyDone'))
      if (readingId) await loadDetail(readingId, allowRemoteImages)
    } catch (e) {
      if (alive) toast(() => errorText(e))
    } finally {
      if (alive) busy = false
    }
  }

  function displayPeer(item: any): string {
    if (item.folder === 'sent' || item.source === 'sent') {
      const target = item.to?.[0] ?? ''
      return target ? (!target.includes('@') && nameOf(target)) || target : t('emailNoRecipient')
    }
    if (item.sender_account && !hasSecurityWarning(item)) {
      return nameOf(item.sender_account) || item.from || item.sender_account
    }
    if (hasSecurityWarning(item)) {
      const addr = extractEmailAddress(item.from) || extractEmailAddress(item.mail_from)
      if (addr) return addr
    }
    return item.from || item.mail_from || t('emailUnknownSender')
  }

  function guardReasonText(reason: MailGuardReason): string {
    const p0 = reason.params?.[0] || '—'
    const p1 = reason.params?.[1] || '—'
    switch (reason.code) {
      case 'link_text_mismatch':
        return t('emailGuardLinkMismatch', { shown: p0, target: p1 })
      case 'lookalike_correspondent_domain':
        return t('emailGuardLookalikeContact', { sender: p0, known: p1 })
      case 'brand_impersonation':
        return t('emailGuardBrandImpersonation', { brand: p0, domain: p1 })
      case 'html_password_form':
        return t('emailGuardPasswordForm')
      case 'double_extension_attachment':
      case 'risky_executable_attachment':
      case 'html_attachment':
        return t('emailGuardRiskyAttachment', { filename: p0 })
      case 'alias_unexpected_domain':
        return t('emailGuardAliasUnexpected', { alias: p0, domain: p1 })
      case 'known_name_other_address':
        return t('emailGuardKnownName', { known: p0 })
      case 'poses_as_mail_provider':
        return t('emailGuardMailProvider', { domain: p0 })
      case 'payment_request':
        return t('emailGuardPayment')
      case 'disguised_word':
        return t('emailGuardDisguisedWord', { word: p0 })
      case 'link_stored_page':
        return t('emailGuardStoredPage', { host: p0 })
      default:
        return t('emailGuardPhishingBanner')
    }
  }

  async function setGuardFeedback(emailId: string, verdict: 'spam' | 'not_spam') {
    if (!emailId || busy) return
    busy = true
    try {
      const updated = await call<any>('email/guard_feedback', { email_id: emailId, verdict })
      if (!alive) return
      if (detail?.summary?.email_id === emailId) {
        detail = { ...detail, summary: { ...detail.summary, mail_guard: updated } }
      }
      await reloadLocal()
      if (readingId === emailId) await loadDetail(readingId, allowRemoteImages)
    } catch (e) {
      if (alive) toast(() => errorText(e))
    } finally {
      if (alive) busy = false
    }
  }

  function categorySourceLabel(item: any): string {
    if (item?.category_source === 'manual') return t('emailCategorySourceManual')
    if (item?.category_source === 'sender_rule') return t('emailCategorySourceRule')
    const bps = item?.mail_guard?.category?.confidence_bps
    if (typeof bps === 'number' && bps > 0) return `${t('emailCategorySourceModel')} · ${Math.round(bps / 100)}%`
    return t('emailCategorySourceModel')
  }

  async function setSenderCategoryRule(sender: string, targetCategory: EmailCategory, stamp: string) {
    // The notice outlives a lock or an account switch.
    if (!alive || !unlocked || busy || sessionStamp() !== stamp) return
    busy = true
    try {
      await call('email/category_rules', { action: 'set', sender, category: targetCategory })
      if (!alive || sessionStamp() !== stamp) return
      await Promise.all([reloadLocal(), refreshCounts()])
      if (readingId) await loadDetail(readingId, allowRemoteImages)
      toast(() => t('emailCategoryRuleSaved', { category: t(categoryLabels[targetCategory]) }))
    } catch (e) {
      if (alive) toast(() => errorText(e))
    } finally {
      if (alive) busy = false
    }
  }

  async function setItemCategory(item: any, nextCategory: EmailCategory | null) {
    const id = item?.email_id
    if (!id || busy) return
    const cat = activeCategory
    const nextFocus = nextSelectionAfterRemoval(displayedItems, new Set([id]), selectedId)
    const stamp = sessionStamp()
    busy = true
    try {
      const updated = await call<any>('email/category_set', { email_id: id, category: nextCategory })
      if (!alive || sessionStamp() !== stamp) return
      // Resetting to automatic can also move the message out of the current category.
      const leaving = cat !== 'all' && activeCategory === cat && effectiveCategoryOf(updated) !== cat
      if (leaving && selectedId === id) {
        resetThread()
        selectedId = nextFocus
        if (!nextFocus) {
          detail = null
          reading = false
        }
      } else if (detail?.summary?.email_id === id && updated) {
        detail = { ...detail, summary: updated }
      }
      await Promise.all([reloadLocal(), refreshCounts()])
      if (readingId === id && !leaving) await loadDetail(id, allowRemoteImages)
      if (nextCategory) {
        const senderKey = hasSecurityWarning(item) ? null : categorySenderKey(item)
        toast(() => t('emailCategoryMoved', { category: t(categoryLabels[nextCategory]) }), {
          ms: 6500,
          action: senderKey
            ? {
                label: t('emailCategoryAlwaysSender'),
                run: () => { void setSenderCategoryRule(senderKey, nextCategory, stamp) }
              }
            : undefined
        })
      } else {
        toast(() => t('emailCategoryResetAuto'))
      }
    } catch (e) {
      if (alive) toast(() => errorText(e))
    } finally {
      if (alive) busy = false
    }
  }

  async function runBatchCategory(ids: string[], nextCategory: EmailCategory | null) {
    if (!ids.length || anyWorking) return
    const box = folder, cat = activeCategory, term = query
    const targetSet = new Set(ids)
    const leaving = box === 'inbox' && cat !== 'all' && nextCategory !== null && nextCategory !== cat
    const nextFocus = leaving ? nextSelectionAfterRemoval(displayedItems, targetSet, selectedId) : selectedId
    batchBusy = true
    try {
      const report = await call<EmailBatchReport>('email/category_set_batch', {
        email_ids: ids,
        category: nextCategory
      })
      if (!alive) return
      if (box !== folder || cat !== activeCategory || term !== query) {
        await Promise.all([reloadLocal(), refreshCounts()])
        notifyBatchOutcome(report)
        return
      }
      const succeededSet = new Set(report.succeeded)
      if (leaving && selectedId && succeededSet.has(selectedId)) {
        resetThread()
        selectedId = nextFocus
        if (!nextFocus) {
          detail = null
          reading = false
        }
      }
      if (report.failed.length > 0) {
        chosen = new Set(report.failed.map(f => f.email_id))
        selectMode = true
      } else {
        clearSelection()
      }
      await Promise.all([reloadLocal(), refreshCounts()])
      if (readingId && succeededSet.has(readingId) && !leaving) {
        await loadDetail(readingId, allowRemoteImages)
      }
      notifyBatchOutcome(report, {
        singleLabel: nextCategory
          ? t('emailCategoryMoved', { category: t(categoryLabels[nextCategory]) })
          : t('emailCategoryResetAuto')
      })
    } catch (e) {
      if (alive) toast(() => errorText(e))
    } finally {
      if (alive) batchBusy = false
    }
  }

  function selectCategory(next: EmailCategoryFilter) {
    if (category === next && !query && !openingLink) return
    clearSelection()
    resetThread()
    const same = activeCategory === next
    openingLink = ''
    reading = false
    explicitRead = null
    query = ''
    category = next
    remember('email.category', next)
    selectedId = null
    detail = null
    if (same) void reloadLocal()
  }

  function onCategoryKey(event: KeyboardEvent, index: number) {
    const rtl = localeDir(locale()) === 'rtl'
    let next = -1
    if (event.key === 'ArrowRight') next = (index + (rtl ? -1 : 1) + categoryOptions.length) % categoryOptions.length
    else if (event.key === 'ArrowLeft') next = (index + (rtl ? 1 : -1) + categoryOptions.length) % categoryOptions.length
    else if (event.key === 'Home') next = 0
    else if (event.key === 'End') next = categoryOptions.length - 1
    if (next < 0) return
    event.preventDefault()
    const picked = categoryOptions[next]
    if (!picked) return
    selectCategory(picked.value)
    void tick().then(() => document.getElementById(`email-cat-tab-${picked.value}`)?.focus())
  }

  function displaySender(item: any): string {
    const name = displayPeer(item)
    return (item.folder === 'sent' || item.source === 'sent') && item.to?.[0] ? `${t('emailToPrefix')} ${name}` : name
  }

  function securityMeta(tier: string): {
    tone: 'ok' | 'warn' | 'neutral'
    icon: 'lock' | 'warning' | 'key' | 'website' | 'inbox'
    labelKey: Label
  } {
    switch (tier) {
      case 'pqmail_e2ee_verified':
        return { tone: 'ok', icon: 'lock', labelKey: 'emailSecurityPqmailVerified' }
      case 'pqmail_e2ee_tofu':
        return { tone: 'warn', icon: 'key', labelKey: 'emailSecurityPqmailTofu' }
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

  function spoofWarningText(warning: any, auth: any): string {
    if (warning?.kind === 'dmarc_failed' && auth?.dmarc === 'none') return t('emailSpoofNoDmarc')
    if (warning?.kind === 'outer_from_mismatch') {
      return t('emailSpoofOuterFromMismatch', {
        outer: warning.outer_from || '—',
        signed: warning.signed_from || '—'
      })
    }
    if (warning?.kind === 'resealed_forward_detected') {
      return t('emailSpoofResealedForward')
    }
    return t('emailSpoofWarningBanner')
  }

  function partlyDelivered(recipients: string[]): string {
    return t('emailPartlyDelivered', { recipients: new Intl.ListFormat(locale(), { type: 'conjunction' }).format(recipients) })
  }

  function decodeStructuredPreview(dataB64?: string): string | null {
    if (!dataB64) return null
    try {
      const normalized = dataB64.replace(/-/g, '+').replace(/_/g, '/')
      const bin = atob(normalized)
      const bytes = Uint8Array.from(bin, (ch) => ch.charCodeAt(0))
      const text = new TextDecoder('utf-8', { fatal: false }).decode(bytes)
      return text.length > 4096 ? `${text.slice(0, 4096)}…` : text
    } catch {
      return null
    }
  }

  const reloadLocal = single(async () => {
    if (!alive || !unlocked) return
    const box = folder, cat = activeCategory, term = query.trim(), limit = pageSize, selected = selectedId
    const current = () => alive && unlocked && folder === box && activeCategory === cat && query.trim() === term
    loading = true
    error = null
    try {
      const hits = term ? await call<any[]>('email/search', { query: term, folder: box, limit: limit + 1 }) : null
      // A reminder can open mail older than this page. Keep its header until it moves or is deleted.
      const rows = hits
        ? hits.map(hit => hit.summary)
        : await call<any[]>('email/list', {
            folder: box,
            ...(box === 'inbox' && cat !== 'all' ? { category: cat } : {}),
            limit: limit + 1,
            selected: selected ?? undefined
          })
      if (!current()) return
      subjectSpans = new Map(hits?.map(hit => [hit.summary.email_id, hit.subject_spans ?? []]))
      hasMore = rows.length > limit
      listedQuery = term
      items = rows.slice(0, limit)
      if (chosen.size > 0) {
        const present = new Set(items.filter(isSelectable).map(row => row.email_id))
        const kept = [...chosen].filter(id => present.has(id))
        if (kept.length !== chosen.size) chosen = new Set(kept)
      }
      const currentRow = rows.find(row => row.email_id === detail?.summary.email_id)
      if (currentRow && detail) detail = { ...detail, summary: currentRow }
      if (!openingLink && selectedId === selected && !rows.some(row => row.email_id === selectedId)) {
        resetThread()
        selectedId = displayedItems[0]?.email_id ?? null
        reading = false
        explicitRead = null
      }
    } catch (e) {
      if (current()) {
        if (staleList) items = []
        error = e
      }
    } finally {
      if (current()) loading = false
    }
  })

  const refreshCounts = single(async () => {
    try {
      const next = await call<typeof counts>('email/counts')
      if (alive && unlocked) counts = next
    } catch { /* The local message list remains available. */ }
  })

  const refreshSettings = singleMode(async (mode: Mode = 'swr') => {
    try {
      const next = await display('email/settings_get', {}, mode)
      if (alive && unlocked) settings = next
    } catch { /* The composer keeps any explicitly selected identity. */ }
  })

  const syncRemote = single(async () => {
    if (!alive || !unlocked) return
    syncing = true
    syncError = null
    try {
      // What arrives is announced page by page, and the views reload on that.
      await call('email/sync')
    } catch (e) {
      if (alive && unlocked) syncError = e
    } finally {
      if (alive) syncing = false
    }
  })

  async function loadThread(anchor: string) {
    const seq = ++threadSeq
    const current = () => alive && unlocked && seq === threadSeq && selectedId === anchor
    try {
      const rows = await call<ThreadRow[]>('email/thread', { email_id: anchor })
      if (!current()) return
      threadError = null
      thread = { anchor, rows }
      if (member && !rows.some(row => row.email_id === member)) {
        member = null
        allowRemoteImages = false
      }
    } catch (cause) {
      if (current()) threadError = { anchor, cause }
    }
  }

  function resetThread() {
    // “Show once” ends here, including when a filing or category change opens the next row.
    allowRemoteImages = false
    threadSeq++
    member = null
    thread = null
    threadError = null
  }

  function openMember(id: string) {
    if (id === readingId || !threadRows.some(row => row.email_id === id)) return
    explicitRead = id
    allowRemoteImages = false
    member = id === selectedId ? null : id
  }

  async function loadDetail(id: string | null, remoteImgs = false) {
    const seq = ++detailSeq
    detailError = null
    if (detail?.summary.email_id !== id) {
      detail = null
      contactHandles = {}
      handleSeq++
      readingPane?.scrollTo({ top: 0 })
    }
    detailLoading = !!id
    if (!id) return
    try {
      const res = await call<any>('email/get', { email_id: id, allow_remote_images: remoteImgs, use_contact_image_rule: true })
      if (!alive || seq !== detailSeq || readingId !== id || !unlocked) return
      if (!res?.summary) throw new CallError('NOT_FOUND')
      detail = res
      void resolveContactHandles(res)
      if (openingLink === id) {
        openingLink = ''
        folder = res.summary.folder
        remember('email.folder', folder)
        if (folder === 'inbox' && category !== 'all' && effectiveCategoryOf(res.summary) !== category) {
          category = 'all'
          remember('email.category', category)
        }
      }
      // A thread lookup scans the mailbox. Navigating within the loaded thread
      // only needs the chosen body. Mailbox events refresh the headers.
      if (selectedId && thread?.anchor !== selectedId && !id.startsWith('legacy') && ['inbox', 'sent', 'archive'].includes(res.summary.folder)) {
        void loadThread(selectedId)
      }
      if (explicitRead === id && document.hasFocus() && !document.querySelector('[aria-modal="true"]') && canAutoMarkRead(res.summary)) {
        explicitRead = null
        void call('email/mark', { email_id: id, read: true })
          .then(() => {
            if (!alive || !unlocked) return
            if (detail?.summary.email_id === id) detail = { ...detail, summary: { ...detail.summary, read: true } }
            void reloadLocal()
            void refreshCounts()
          })
          .catch(e => { if (alive) toast(() => errorText(e)) })
      }
    } catch (e) {
      if (alive && seq === detailSeq && readingId === id) {
        detail = null
        detailError = e
      }
    } finally {
      if (alive && seq === detailSeq) detailLoading = false
    }
  }

  async function decideScreener(action: 'allow' | 'block' | 'delete', allowSender = false, id = detail?.summary.email_id) {
    if (!id || busy) return
    busy = true
    try {
      await call('email/screener_decide', { email_id: id, decision: action, allow_sender: allowSender })
      if (!alive) return
      toast(() => t(action === 'allow' ? 'emailScreenerAllowed' : action === 'block' ? 'emailScreenerBlocked' : 'emailScreenerDeleted'))
      await Promise.all([reloadLocal(), refreshCounts()])
    } catch (e) {
      if (action !== 'allow') throw e
      if (alive) toast(() => errorText(e))
    } finally { busy = false }
  }

  function clearSelection() {
    selectMode = false
    chosen = new Set()
    selectionAnchor = null
  }

  function toggleSelectMode() {
    if (selecting) clearSelection()
    else selectMode = true
  }

  function setChosen(ids: Iterable<string>) {
    const allowed = new Set(selectableItems.map(row => row.email_id))
    const next = [...ids].filter(id => allowed.has(id)).slice(0, MAX_EMAIL_BATCH)
    chosen = new Set(next)
  }

  function toggleChoose(id: string) {
    const row = items.find(item => item.email_id === id)
    if (!row || !isSelectable(row)) return
    const next = new Set(chosen)
    if (next.has(id)) next.delete(id)
    else if (next.size < MAX_EMAIL_BATCH) next.add(id)
    chosen = next
    selectionAnchor = id
    if (next.size > 0) selectMode = true
  }

  function toggleSelectAll() {
    if (allSelectableChosen) {
      chosen = new Set()
      selectionAnchor = null
    } else {
      setChosen(selectableItems.map(row => row.email_id))
      selectMode = true
    }
  }

  function filingLabelFor(item: any): string {
    const restore = isRestoreFolder(item)
    return restore ? t(item.source === 'sent' ? 'restore' : 'emailMoveToInbox') : t('archive')
  }

  function replyMessage(message: any) {
    const summary = message.summary
    const outgoing = summary.source === 'sent' || summary.folder === 'sent'
    const subj = summary.subject?.toLowerCase().startsWith('re:') ? summary.subject : `Re: ${summary.subject || ''}`.trim()
    startCompose({
      to: preferredMailRecipients(message.reply_to.join(', '), contactHandles),
      from: outgoing ? summary.from : summary.rcpt_to,
      subject: subj,
      inReplyTo: message.message_id || summary.email_id,
      threadId: summary.thread_id || summary.email_id
    })
  }

  function sessionStamp(): string {
    return `${status?.session ?? ''}:${status?.account ?? ''}:${sessionSeq}`
  }

  async function replyToRow(entry: any) {
    const id = entry?.email_id
    if (!id) return
    if (detail?.summary.email_id === id) return replyCurrent()
    const seq = ++replySeq
    const stamp = sessionStamp()
    const current = () => alive && unlocked && !composeOpen && seq === replySeq && sessionStamp() === stamp
    try {
      const message = await call<any>('email/get', { email_id: id, allow_remote_images: false })
      if (current() && message?.summary?.email_id === id) {
        replyMessage(message)
      }
    } catch (e) {
      if (!current()) return
      // Offline, a row still names its dMsg sender or the recipients of a sent copy. An
      // external message may ask for replies elsewhere, which only its header tells.
      const known = entry.source === 'sent' ? entry.to : entry.sender_account ? [entry.sender_account] : []
      if (known?.length && ['UNAVAILABLE', 'NETWORK_UNAVAILABLE', 'DAEMON_DISCONNECTED'].includes(code(e))) replyMessage({ summary: entry, reply_to: known })
      else toast(() => errorText(e))
    }
  }

  async function undoBatch(
    ids: string[],
    patch: { folder?: string; read?: boolean; starred?: boolean },
    stamp: string
  ) {
    if (!alive || !unlocked || !ids.length || sessionStamp() !== stamp) return
    try {
      const report = await call<EmailBatchReport>('email/mark_batch', { email_ids: ids, ...patch })
      if (!alive || sessionStamp() !== stamp) return
      await Promise.all([reloadLocal(), refreshCounts()])
      if (readingId && ids.includes(readingId)) await loadDetail(readingId, allowRemoteImages)
      if (report.failed.length || report.skipped.length) notifyBatchOutcome(report)
      else toast(() => t('restored'))
    } catch (e) {
      if (alive && sessionStamp() === stamp) toast(() => errorText(e))
    }
  }

  function notifyBatchOutcome(
    report: EmailBatchReport,
    opts?: {
      singleLabel?: string
      undoPatch?: { folder?: string; read?: boolean; starred?: boolean }
      undoIds?: string[]
    }
  ) {
    const succeeded = report.succeeded.length
    const skipped = report.skipped.length
    const failed = report.failed.length
    if (failed > 0) {
      toast(() => t('emailBatchPartial', { n: succeeded, failed }))
      return
    }
    if (skipped > 0) {
      toast(() => t('emailBatchSkipped', { n: succeeded, skipped }))
      return
    }
    if (succeeded === 0) return
    const undoIds = opts?.undoIds ?? report.succeeded
    const label = succeeded === 1 && opts?.singleLabel ? opts.singleLabel : t('emailBatchUpdated', { n: succeeded })
    if (opts?.undoPatch && undoIds.length > 0) {
      const stamp = sessionStamp()
      toast(() => label, {
        ms: 6500,
        action: { label: t('undo'), run: () => { void undoBatch(undoIds, opts.undoPatch!, stamp) } }
      })
    } else {
      toast(() => label)
    }
  }

  async function markItem(
    item: any,
    patch: { folder?: string; starred?: boolean; read?: boolean },
    opts?: { showUndo?: boolean }
  ) {
    const id = item?.email_id
    if (!id) return
    if (patch.read !== undefined) explicitRead = null
    const previousFolder = undoFolderFor(item.folder)
    const movingOut = patch.folder !== undefined && patch.folder !== item.folder
    const nextFocus = movingOut ? nextSelectionAfterRemoval(displayedItems, new Set([id]), selectedId) : selectedId
    try {
      await call('email/mark', { email_id: id, ...patch })
      if (!alive) return
      if (movingOut && selectedId === id) {
        resetThread()
        selectedId = nextFocus
        if (!nextFocus) {
          detail = null
          reading = false
        }
      }
      await Promise.all([reloadLocal(), refreshCounts()])
      if (movingOut && selectedId && member === id) await loadThread(selectedId)
      // The list already refreshed the headers of a message it shows.
      if (readingId === id && !items.some(row => row.email_id === id)) await loadDetail(id, allowRemoteImages)
      if (opts?.showUndo && movingOut && previousFolder) {
        const label = patch.folder === 'trash' ? t('movedToTrash') : patch.folder === 'archive' ? t('archived') : t('restored')
        const stamp = sessionStamp()
        toast(() => label, {
          ms: 6500,
          action: { label: t('undo'), run: () => { void undoBatch([id], { folder: previousFolder }, stamp) } }
        })
      }
    } catch (e) {
      if (alive) toast(() => errorText(e))
    }
  }

  async function markCurrent(patch: { folder?: string; starred?: boolean; read?: boolean }) {
    if (!detail?.summary) return
    await markItem(detail.summary, patch, { showUndo: patch.folder !== undefined })
  }

  async function runBatchMark(ids: string[], patch: { folder?: string; read?: boolean; starred?: boolean }) {
    if (!ids.length || anyWorking) return
    const previousFolder = undoFolderFor(folder)
    const movingOut = patch.folder !== undefined
    const box = folder, term = query
    const targetSet = new Set(ids)
    const snapshotItems = items.filter(row => targetSet.has(row.email_id))
    const changedReadIds = patch.read !== undefined
      ? snapshotItems.filter(row => canMarkRead(row) && row.read !== patch.read).map(row => row.email_id)
      : []
    const nextFocus = movingOut ? nextSelectionAfterRemoval(displayedItems, targetSet, selectedId) : selectedId
    batchBusy = true
    try {
      const report = await call<EmailBatchReport>('email/mark_batch', { email_ids: ids, ...patch })
      if (!alive) return
      if (box !== folder || term !== query) {
        await Promise.all([reloadLocal(), refreshCounts()])
        notifyBatchOutcome(report)
        return
      }
      const succeededSet = new Set(report.succeeded)
      if (movingOut && selectedId && succeededSet.has(selectedId)) {
        resetThread()
        selectedId = nextFocus
        if (!nextFocus) {
          detail = null
          reading = false
        }
      }
      if (report.failed.length > 0) {
        chosen = new Set(report.failed.map(f => f.email_id))
        selectMode = true
      } else {
        clearSelection()
      }
      await Promise.all([reloadLocal(), refreshCounts()])
      if (readingId && succeededSet.has(readingId) && !movingOut) {
        await loadDetail(readingId, allowRemoteImages)
      }
      const undoPatch = movingOut && previousFolder
        ? { folder: previousFolder }
        : patch.read !== undefined
          ? { read: !patch.read }
          : undefined
      const undoIds = patch.read !== undefined
        ? changedReadIds.filter(id => succeededSet.has(id))
        : report.succeeded
      const singleLabel = patch.folder === 'trash'
        ? t('movedToTrash')
        : patch.folder === 'archive'
          ? t('archived')
          : patch.folder === 'inbox'
            ? t('restored')
            : undefined
      notifyBatchOutcome(report, { singleLabel, undoPatch, undoIds })
    } catch (e) {
      if (alive) toast(() => errorText(e))
    } finally {
      if (alive) batchBusy = false
    }
  }

  async function runBatchScreener(ids: string[], action: 'allow' | 'delete') {
    if (!ids.length || anyWorking) return
    const box = folder, term = query
    const targetSet = new Set(ids)
    const nextFocus = nextSelectionAfterRemoval(displayedItems, targetSet, selectedId)
    batchBusy = true
    try {
      const report = await call<EmailBatchReport>('email/screener_decide_batch', {
        email_ids: ids,
        decision: action,
        allow_sender: false
      })
      if (!alive) return
      if (box !== folder || term !== query) {
        await Promise.all([reloadLocal(), refreshCounts()])
        notifyBatchOutcome(report)
        return
      }
      const succeededSet = new Set(report.succeeded)
      if (selectedId && succeededSet.has(selectedId)) {
        resetThread()
        selectedId = nextFocus
        if (!nextFocus) {
          detail = null
          reading = false
        }
      }
      if (report.failed.length > 0) {
        chosen = new Set(report.failed.map(f => f.email_id))
        selectMode = true
      } else {
        clearSelection()
      }
      await Promise.all([reloadLocal(), refreshCounts()])
      notifyBatchOutcome(report, {
        singleLabel: t(action === 'allow' ? 'emailScreenerAllowed' : 'emailScreenerDeleted')
      })
    } catch (e) {
      if (action === 'delete') throw e
      if (alive) toast(() => errorText(e))
    } finally {
      if (alive) batchBusy = false
    }
  }

  function rowAt(element: Element) {
    const id = element.closest('[data-id]')?.getAttribute('data-id')
    const entry = id ? items.find(row => row.email_id === id) : null
    if (!entry) return null
    if (chosen.size > 0 && !chosen.has(entry.email_id)) {
      clearSelection()
    }
    return entry
  }

  function onRowClick(item: any, event: MouseEvent) {
    const modKey = mod === '⌘' ? event.metaKey : event.ctrlKey
    if (event.shiftKey && isSelectable(item)) {
      const anchor = selectionAnchor ?? selectedId ?? item.email_id
      const rangeIds = selectionRange(displayedItems, anchor, item.email_id)
      if (rangeIds.length > 0) {
        setChosen(modKey ? new Set([...chosen, ...rangeIds]) : rangeIds)
        selectionAnchor = anchor
        selectMode = true
      }
      return
    }
    if (modKey && isSelectable(item)) {
      const base = new Set(chosen)
      if (base.size === 0 && selectedId && selectedId !== item.email_id) {
        const current = items.find(row => row.email_id === selectedId)
        if (current && isSelectable(current)) base.add(current.email_id)
      }
      if (base.has(item.email_id)) base.delete(item.email_id)
      else if (base.size < MAX_EMAIL_BATCH) base.add(item.email_id)
      chosen = base
      selectionAnchor = item.email_id
      selectMode = base.size > 0
      return
    }
    if (selecting) {
      if (isSelectable(item)) toggleChoose(item.email_id)
      return
    }
    selectionAnchor = item.email_id
    selectEmail(item.email_id)
  }

  function onRowKey(item: any, event: KeyboardEvent) {
    if (event.isComposing || event.defaultPrevented || modalOpen()) return
    const held = mod === '⌘' ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey
    if (event.key === 'Escape' && selecting) {
      event.preventDefault()
      event.stopPropagation()
      clearSelection()
      return
    }
    if (held && event.key.toLowerCase() === 'a') {
      event.preventDefault()
      setChosen(selectableItems.map(row => row.email_id))
      selectMode = true
      return
    }
    if ((event.key === 'ArrowDown' || event.key === 'ArrowUp') && event.shiftKey) {
      event.preventDefault()
      const step = event.key === 'ArrowDown' ? 1 : -1
      const idx = displayedItems.findIndex(row => row.email_id === item.email_id)
      const next = displayedItems[Math.max(0, Math.min(displayedItems.length - 1, idx + step))]
      if (!next) return
      const anchor = selectionAnchor ?? item.email_id
      selectionAnchor = anchor
      const rangeIds = selectionRange(displayedItems, anchor, next.email_id)
      if (rangeIds.length > 0) {
        setChosen(rangeIds)
        selectMode = true
      }
      void tick().then(() => document.getElementById(`mail-row-${next.email_id}`)?.focus())
      return
    }
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp' || event.key === 'Home' || event.key === 'End') {
      if (!selecting) selectionAnchor = null
      focusListRow(event)
      return
    }
    const targetIds = selecting ? [...chosen] : [item.email_id]
    const targetSummary = summarizeSelection(items, new Set(targetIds))
    const apply = (patch: { folder?: string; read?: boolean; starred?: boolean }) => {
      if (selecting) void runBatchMark(targetIds, patch)
      else void markItem(item, patch, { showUndo: patch.folder !== undefined })
    }
    const plain = !event.metaKey && !event.ctrlKey && !event.altKey
    if (plain && event.key.toLowerCase() === 'e' && !event.shiftKey) {
      if (targetSummary.canArchive || targetSummary.canRestore) {
        event.preventDefault()
        const nextFolder = targetSummary.canArchive ? 'archive' : 'inbox'
        apply({ folder: nextFolder })
      }
    } else if ((event.key === 'Delete' || (event.key === 'Backspace' && held)) && targetSummary.canTrash) {
      event.preventDefault()
      apply({ folder: 'trash' })
    } else if (plain && event.shiftKey && event.key.toLowerCase() === 'u' && (targetSummary.canRead || targetSummary.canUnread)) {
      event.preventDefault()
      const nextRead = targetSummary.preferMarkRead
      apply({ read: nextRead })
    } else if (plain && !event.shiftKey && event.key.toLowerCase() === 's' && targetSummary.canStar) {
      event.preventDefault()
      const nextStar = targetSummary.preferStar
      apply({ starred: nextStar })
    }
  }

  async function saveAttachment(id: string, index: number, digest: string) {
    if (savingAttachment) return
    savingAttachment = true
    try {
      const saved = await bridge(() => window.dmsg.saveEmailAttachment(id, index, digest))
      if (saved && alive) toast(() => t('emailAttachmentSaved'))
    } catch (e) { if (alive) toast(() => errorText(e)) }
    finally { savingAttachment = false }
  }

  async function doEmptyTrash() {
    await call('email/empty_trash')
    if (!alive) return
    toast(() => t('emailTrashEmptied'))
    await Promise.all([reloadLocal(), refreshCounts()])
  }

  function startCompose(opts?: { to?: string; account?: string; cc?: string; subject?: string; inReplyTo?: string; threadId?: string; from?: string }) {
    returnFromCompose = document.activeElement instanceof HTMLElement ? document.activeElement : null
    composeFrom = opts?.from ?? ''
    composeTo = opts?.to ?? ''
    composeAccount = opts?.account ?? ''
    composeCc = opts?.cc ?? ''
    composeSubject = opts?.subject ?? ''
    composeInReplyTo = opts?.inReplyTo ?? ''
    composeThreadId = opts?.threadId ?? ''
    composeOpen = true
  }

  function replyCurrent() {
    if (!detail?.summary) return
    replyMessage(detail)
  }

  function openReplyAll() {
    if (!detail?.summary) return
    const s = detail.summary
    const outgoing = s.source === 'sent' || s.folder === 'sent'
    const primaryRaw = detail.reply_to.join(', ')
    const primaryTarget = preferredMailRecipients(primaryRaw, contactHandles)
    const selfAddr = (s.rcpt_to || '').toLowerCase()
    const uniqueCc = replyAllCcRecipients(
      [...(outgoing ? [] : (s.to ?? [])), ...(detail.cc ?? [])],
      selfAddr,
      primaryRaw,
      contactHandles
    )
    const subj = s.subject?.toLowerCase().startsWith('re:') ? s.subject : `Re: ${s.subject || ''}`.trim()
    startCompose({
      to: primaryTarget,
      cc: uniqueCc.join(', '),
      from: outgoing ? s.from : s.rcpt_to,
      subject: subj,
      inReplyTo: detail.message_id || s.email_id,
      threadId: s.thread_id || s.email_id
    })
  }

  function replyAllCurrent() {
    if (!detail?.summary) return
    if (detail.summary.is_bcc_copy) {
      confirmBccReplyAll = true
      return
    }
    openReplyAll()
  }

  function mailShortcut(event: KeyboardEvent) {
    if (!unlocked || event.defaultPrevented || event.isComposing || event.repeat || modalOpen()) return
    if (event.key === 'Escape' && selecting) {
      event.preventDefault()
      clearSelection()
      return
    }
    if (!(mod === '⌘' ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey) || event.shiftKey || event.altKey) return
    if (event.key.toLowerCase() === 'n') {
      event.preventDefault()
      startCompose()
    } else if (event.key.toLowerCase() === 'r' && detail && !selecting && (!compact || reading)) {
      event.preventDefault()
      replyCurrent()
    }
  }

  function selectFolder(next: Folder) {
    if (folder === next && !query && !openingLink && !reading) return
    clearSelection()
    resetThread()
    const sameFolder = folder === next
    openingLink = ''
    reading = false
    explicitRead = null
    query = ''
    folder = next
    remember('email.folder', next)
    selectedId = null
    detail = null
    if (sameFolder) void reloadLocal()
  }

  function selectEmail(id: string, focus = true) {
    openingLink = ''
    explicitRead = id
    reading = true
    if (id === readingId && !allowRemoteImages) void loadDetail(id)
    if (selectedId !== id) resetThread()
    else member = null
    selectedId = id
    remember('email.selected', id)
    allowRemoteImages = false
    if (focus && compact) void tick().then(() => readingPane?.focus())
  }

  async function backToList() {
    reading = false
    await tick()
    const row = document.getElementById(`mail-row-${selectedId}`)
    if (row) row.focus()
    else document.getElementById('email-search')?.focus()
  }

  function sandboxSrcdoc(sanitizedHtml: string): string {
    void dark.current
    void locale()
    const theme = getComputedStyle(document.documentElement)
    return emailHtmlDocument(sanitizedHtml, {
      allowRemoteImages: allowRemoteImages || detail?.contact_images_allowed === true,
      dir: document.documentElement.dir,
      ink: theme.getPropertyValue('--ink'),
      muted: theme.getPropertyValue('--muted'),
      paper: theme.getPropertyValue('--paper'),
      surface2: theme.getPropertyValue('--surface-2'),
      line: theme.getPropertyValue('--line'),
      forest: theme.getPropertyValue('--forest')
    })
  }

  $effect(() => {
    void unlocked
    void status?.account
    void status?.session
    untrack(() => {
      sessionSeq++
      replySeq++
    })
  })

  $effect(() => {
    if (!unlocked) {
      previousFolder = null
      previousCategory = null
      return
    }
    const currentFolder = folder
    const currentCategory = activeCategory
    const currentQuery = query
    let timer: ReturnType<typeof setTimeout> | undefined
    untrack(() => {
      const trimmedQuery = currentQuery.trim()
      const searchChanged = trimmedQuery !== previousSearch
      // Switching folders also clears the search: the old folder's rows never stay on screen.
      const folderChanged = currentFolder !== previousFolder
      const categoryChanged = currentCategory !== previousCategory
      const returning = previousFolder === null && !trimmedQuery
      previousFolder = currentFolder
      previousCategory = currentCategory
      if (!searchChanged && !folderChanged && !categoryChanged) return
      // Coming back to the view keeps the folder and the message that were open.
      if (returning) return void reloadLocal()
      pageSize = PAGE
      hasMore = false
      error = null
      if (!searchChanged || folderChanged || categoryChanged) items = []
      if (searchChanged) {
        previousSearch = trimmedQuery
        clearSelection()
        resetThread()
        openingLink = ''
        detail = null
        selectedId = null
        explicitRead = null
        reading = false
        if (trimmedQuery && !folderChanged) {
          timer = setTimeout(() => { if (alive && unlocked && folder === currentFolder && query.trim() === trimmedQuery) void reloadLocal() }, 150)
          return
        }
      }
      void reloadLocal()
    })
    return () => clearTimeout(timer)
  })

  $effect(() => {
    const id = readingId, remote = allowRemoteImages
    if (unlocked && (!compact || reading)) untrack(() => void loadDetail(id, remote))
    else { detailSeq++; handleSeq++; detail = null; contactHandles = {}; detailLoading = false }
  })

  $effect(() => {
    const account = routeParams.get('account') ?? ''
    const key = wantedTo && route
    if (key && key !== handledQueryTo && unlocked) startCompose({ to: wantedTo, account })
    handledQueryTo = key
  })

  $effect(() => {
    if (wantedOpen && wantedOpen !== handledQueryOpen && unlocked) {
      previousSearch = ''
      query = ''
      selectEmail(wantedOpen, false)
      openingLink = wantedOpen
    }
    handledQueryOpen = wantedOpen
  })

  onMount(() => {
    if (!unlocked) return
    void refreshCounts()
    void refreshSettings()
    if (status.draft_checkpoints) void restoreEditor()
    void loadQueue()
    if (status.automatic_sync !== false) void syncRemote()
    const pool = (mode: Mode = 'swr') => display('email/screener_status', {}, mode).then(v => { if (alive) screenerPool = v }).catch(() => {})
    void pool()
    // Category choices made on another device arrive with the content sync.
    const offList = onChange(['email/changed', 'inbox/changed', 'sync/changed'], () => {
      void loadQueue()
      void reloadLocal()
      void refreshCounts()
      if (selectedId && thread?.anchor === selectedId) void loadThread(selectedId)
      if (folder === 'screener') void pool()
    })
    const offSettings = onChange(['email/settings_changed'], refreshSettings)
    const offContacts = onChange(['contacts/changed'], () => {
      dmsgContactCache = null
      if (detail) void resolveContactHandles(detail)
    })
    const stop = watchContent('email', () => unlocked && status.automatic_sync !== false ? 'email' : null, syncRemote)
    const stopSettings = watchDisplays(['email-settings'], refreshSettings)
    const stopPool = watchDisplays(['email-screener'], pool)
    return () => { offList(); offSettings(); offContacts(); stop(); stopSettings(); stopPool() }
  })

  onDestroy(() => {
    alive = false
  })
</script>

<svelte:window onkeydown={mailShortcut} />

{#if !unlocked}
  <Locked {status} />
{:else}
  <div class="flex h-full min-h-0 flex-col bg-paper" bind:clientWidth={width} data-testid="email-view">
    <header class="flex min-h-11 shrink-0 items-center gap-2 border-b border-line bg-paper px-3">
      {#if compact && reading && !selecting}
        <button class={buttonClass('subtle', 'sm', 'min-w-0 shrink')} onclick={backToList} data-testid="email-back"><Icon name="back" class="rtl:rotate-180" /><span class="truncate">{t(folderLabels[folder])}</span></button>
      {:else}
        <div class="relative min-w-0 flex-1" bind:clientWidth={folderSpace}>
          <!-- Keep the translated tabs measurable as the available actions and counts change. -->
          <div class={useFolderPicker ? 'invisible absolute inset-0 overflow-clip' : undefined} inert={useFolderPicker}>
            <div class="w-max" bind:clientWidth={tabsWidth}>
              <TabBar embedded value={folder} items={folders} label={t('emailFolders')}
                onPick={v => selectFolder(v as Folder)} testid="email-folder" />
            </div>
          </div>
          {#if useFolderPicker}
            <Select value={folder} options={folders.map(f => ({ value: f.value, label: f.count ? `${f.label} (${f.count})` : f.label }))}
              label={t('emailFolders')} onChange={v => selectFolder(v as Folder)} testid="email-folder-select" />
          {/if}
        </div>
      {/if}
      <div class="ms-auto flex shrink-0 items-center gap-1.5">
        {#if detail && !selecting && (!compact || reading)}
          {@const s = detail.summary}
          <div class="flex items-center gap-0.5 border-e border-line pe-2" role="group" aria-label={t('moreActions')} data-testid="email-message-actions">
            <button type="button" class={iconButtonClass()} aria-label={t('reply')} title={`${t('reply')} · ${mod}R`} onclick={replyCurrent} data-testid="email-reply-btn">
              <Icon name="reply" />
            </button>
            {#if (detail.cc?.length ?? 0) > 0 || (s.to?.length ?? 0) > 1 || s.is_bcc_copy}
              <button type="button" class={buttonClass('ghost', 'xs')} onclick={replyAllCurrent} data-testid="email-reply-all-btn">
                {t('emailReplyAll')}
              </button>
            {/if}
            {#if canStar(s)}
              <button
                type="button"
                class={iconButtonClass()}
                aria-label={t('emailStar')} title={s.starred ? t('unstar') : t('star')} aria-pressed={s.starred}
                onclick={() => markCurrent({ starred: !s.starred })}
              >
                <Icon name={s.starred ? 'starred' : 'star'} class={s.starred ? 'text-gem' : ''} />
              </button>
            {/if}
            {#if canMarkRead(s)}
              <button type="button" class={iconButtonClass(s.read ? 'ghost' : 'subtle')}
                aria-pressed={!s.read} aria-label={t('unread')} title={s.read ? t('emailMarkUnread') : t('markRead')}
                onclick={() => markCurrent({ read: !s.read })} data-testid="email-read-btn"><Icon name="mail" /></button>
            {/if}
            {#if canArchive(s)}
              {@const restore = isRestoreFolder(s)}
              {@const moveLabel = filingLabelFor(s)}
              <button type="button" class={iconButtonClass()} title={moveLabel} aria-label={moveLabel}
                onclick={() => markCurrent({ folder: restore ? 'inbox' : 'archive' })} data-testid="email-archive-btn">
                <Icon name={restore ? 'unarchive' : 'archive'} />
              </button>
            {/if}
            {#if canTrash(s)}
              <button type="button" class={iconButtonClass()}
                title={t('moveToTrash')} aria-label={t('moveToTrash')} onclick={() => markCurrent({ folder: 'trash' })} data-testid="email-trash-btn">
                <Icon name="trash" />
              </button>
            {/if}
          </div>
        {/if}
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
          title={`${t('emailWrite')} · ${mod}N`}
          data-testid="email-compose-btn"
        >
          <Icon name="edit" />
          {t('emailWrite')}
        </button>
      </div>
    </header>

    {#if showCategoryBar}
      <div class="flex min-h-9 shrink-0 items-center border-b border-line bg-paper-dim/60 px-3 py-1" data-testid="email-category-bar">
        <div class="relative min-w-0 flex-1" bind:clientWidth={categorySpace}>
          <div class={useCategoryPicker ? 'invisible absolute inset-0 overflow-clip' : undefined} inert={useCategoryPicker}>
            <div class="flex w-max items-center gap-1" role="tablist" aria-label={t('emailCategoriesTitle')} bind:clientWidth={categoryPillsWidth}>
              {#each categoryOptions as opt, idx (opt.value)}
                {@const selected = activeCategory === opt.value}
                <button
                  type="button"
                  id={`email-cat-tab-${opt.value}`}
                  role="tab"
                  aria-selected={selected}
                  tabindex={selected ? 0 : -1}
                  class={cn(
                    'inline-flex h-7 shrink-0 items-center gap-1.5 rounded-full px-2.5 text-callout outline-none transition-colors duration-150 focus-visible:ring-3 focus-visible:ring-focus/35',
                    selected ? 'bg-pale font-medium text-forest' : 'text-muted hover:bg-wash hover:text-ink'
                  )}
                  onclick={() => selectCategory(opt.value)}
                  onkeydown={(e) => onCategoryKey(e, idx)}
                  data-testid={`email-category-${opt.value}`}
                >
                  <Icon name={opt.icon} class={cn('size-3.5 shrink-0', selected ? 'text-forest' : 'text-faint')} />
                  <span>{opt.label}</span>
                  {#if opt.unread > 0}
                    <span class="rounded-full bg-forest px-1.5 text-caption leading-4 text-on-forest tabular-nums"><Count value={opt.unread} /></span>
                  {/if}
                </button>
              {/each}
            </div>
          </div>
          {#if useCategoryPicker}
            <Select
              value={activeCategory}
              options={categoryOptions.map(opt => ({
                value: opt.value,
                label: opt.unread > 0 ? `${opt.label} (${opt.unread})` : opt.label
              }))}
              label={t('emailCategoriesTitle')}
              onChange={v => selectCategory(v as EmailCategoryFilter)}
              testid="email-category-select"
            />
          {/if}
        </div>
      </div>
    {/if}

    {#if checkpointError}
      <Notice tone="danger">{checkpointError}
        {#snippet action()}<button class={buttonClass('subtle','xs')} onclick={restoreEditor}>{t('retry')}</button>{/snippet}
      </Notice>
    {/if}
    {#if folder === 'screener'}<DisplayNotice methods={['email/screener_status']} />{/if}
    {#if counts.pending_marks > counts.conflicting_marks}
      <Notice>
        {t('mailQueued')} · {counts.pending_marks - counts.conflicting_marks}
        {#snippet action()}<button class={buttonClass('subtle','xs')} disabled={syncing} onclick={syncRemote}>{t('retry')}</button>{/snippet}
      </Notice>
    {/if}
    {#if queued.length && !query && (folder === 'inbox' || folder === 'sent')}
      <div class="grid max-h-44 shrink-0 gap-2 overflow-y-auto px-3 py-2" data-testid="mail-queue">
        <PendingRows rows={queued} session={status.session} canEdit={!!checkpoint} onEdit={editQueued} onChanged={queueChanged} onFailed={cause => { if (alive) syncError = cause }} />
      </div>
    {/if}
    {#if syncError}
      <Notice tone="warn" testid="email-sync-error">{code(syncError) === 'RECOVERY_INCOMPLETE' ? t('syncInboxKeyMissing') : errorText(syncError)}{#snippet action()}<button class={buttonClass('subtle','xs')} onclick={syncRemote}>{t('retry')}</button>{/snippet}</Notice>
    {/if}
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
      <aside class={cn('min-w-0 flex-col bg-paper-dim', compact ? (reading && !selecting ? 'hidden' : 'flex flex-1') : 'flex w-[min(var(--pane,300px),42%)] shrink-0 border-e border-line')} data-testid="email-list-pane">
        <div class="flex items-center gap-1.5 border-b border-line px-3 py-2">
          <TextField id="email-search" type="search" class="min-w-0 flex-1" bind:value={query} placeholder={t('emailSearchPlaceholder')} label={t('emailSearchPlaceholder')} hideLabel data-testid="email-search-input" />
          <Tooltip content={selecting ? t('done') : t('emailSelectMode')}>
            {#snippet children(props)}
              <button
                {...props}
                type="button"
                class={iconButtonClass(selecting ? 'subtle' : 'ghost', 'md')}
                disabled={staleList || (!selecting && selectableItems.length === 0)}
                aria-pressed={selecting}
                aria-label={selecting ? t('done') : t('emailSelectMode')}
                onclick={toggleSelectMode}
                data-testid="email-select-toggle"
              >
                <Icon name="select" />
              </button>
            {/snippet}
          </Tooltip>
        </div>
        {#if selecting}
          <div class="grid gap-1.5 border-b border-line bg-surface-2 px-3 py-2 text-callout" data-testid="email-batch-bar">
            <div class="flex items-center gap-2">
              <Checkbox
                checked={allSelectableChosen}
                disabled={selectableItems.length === 0 || anyWorking}
                label={t('selectAll')}
                onCheckedChange={toggleSelectAll}
                testid="email-select-all"
              >
                <span class="font-medium text-ink tabular-nums">{t('nSelected', { n: selection.count })}</span>
              </Checkbox>
              <span class="min-w-0 flex-1"></span>
              <button type="button" class={buttonClass('ghost', 'xs')} disabled={anyWorking} onclick={clearSelection} data-testid="email-batch-done">{t('done')}</button>
            </div>
            {#if selection.count > 0}
              <div class="flex flex-wrap items-center gap-1" role="group" aria-label={t('moreActions')}>
                {#if folder === 'screener'}
                  <button
                    type="button"
                    class={buttonClass('subtle', 'xs')}
                    disabled={anyWorking || !selection.canScreenerAllow}
                    onclick={() => runBatchScreener(batchIds, 'allow')}
                    data-testid="email-batch-screener-allow"
                  >
                    <Icon name="check" />
                    {t('emailScreenerAllowOnce')}
                  </button>
                  <button
                    type="button"
                    class={buttonClass('danger', 'xs')}
                    disabled={anyWorking || !selection.canScreenerDelete}
                    onclick={() => (confirmBatchDelete = true)}
                    data-testid="email-batch-screener-delete"
                  >
                    <Icon name="trash" />
                    {t('remove')}
                  </button>
                {:else}
                  <Tooltip content={batchReadLabel}>
                    {#snippet children(props)}
                      <button
                        {...props}
                        type="button"
                        class={iconButtonClass('secondary', 'md')}
                        disabled={anyWorking || (!selection.canRead && !selection.canUnread)}
                        aria-label={batchReadLabel}
                        onclick={() => runBatchMark(batchIds, { read: selection.preferMarkRead })}
                        data-testid="email-batch-read"
                      >
                        <Icon name="mail" />
                      </button>
                    {/snippet}
                  </Tooltip>
                  <Tooltip content={batchFilingLabel}>
                    {#snippet children(props)}
                      <button
                        {...props}
                        type="button"
                        class={iconButtonClass('secondary', 'md')}
                        disabled={anyWorking || (!selection.canArchive && !selection.canRestore)}
                        aria-label={batchFilingLabel}
                        onclick={() => runBatchMark(batchIds, { folder: batchRestore ? 'inbox' : 'archive' })}
                        data-testid="email-batch-archive"
                      >
                        <Icon name={batchRestore ? 'unarchive' : 'archive'} />
                      </button>
                    {/snippet}
                  </Tooltip>
                  <Tooltip content={batchStarLabel}>
                    {#snippet children(props)}
                      <button
                        {...props}
                        type="button"
                        class={iconButtonClass('secondary', 'md')}
                        disabled={anyWorking || !selection.canStar}
                        aria-label={batchStarLabel}
                        onclick={() => runBatchMark(batchIds, { starred: selection.preferStar })}
                        data-testid="email-batch-star"
                      >
                        <Icon name={selection.preferStar ? 'star' : 'starred'} class={!selection.preferStar && selection.canStar ? 'text-gem' : ''} />
                      </button>
                    {/snippet}
                  </Tooltip>
                  {#if folder === 'inbox' && counts.categories_enabled !== false && selection.canCategorize}
                    <DropdownMenu.Root dir={localeDir(locale())}>
                      <DropdownMenu.Trigger
                        class={buttonClass('secondary', 'xs')}
                        disabled={anyWorking}
                        data-testid="email-batch-category"
                      >
                        <Icon name="filter" />
                        {t('emailCategoryLabel')}
                        <Icon name="chevron-down" />
                      </DropdownMenu.Trigger>
                      <DropdownMenu.Portal>
                        <DropdownMenu.Content class={menuContentClass}>
                          {#each enabledCategories as cat (cat)}
                            <DropdownMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => runBatchCategory(batchIds, cat)}>
                              <span class="flex items-center gap-2"><Icon name={categoryIcons[cat]} class="text-faint" />{t(categoryLabels[cat])}</span>
                            </DropdownMenu.Item>
                          {/each}
                        </DropdownMenu.Content>
                      </DropdownMenu.Portal>
                    </DropdownMenu.Root>
                  {/if}
                  {#if folder !== 'trash'}
                    <Tooltip content={t('moveToTrash')}>
                      {#snippet children(props)}
                        <button
                          {...props}
                          type="button"
                          class={iconButtonClass('secondary', 'md', 'text-danger')}
                          disabled={anyWorking || !selection.canTrash}
                          aria-label={t('moveToTrash')}
                          onclick={() => runBatchMark(batchIds, { folder: 'trash' })}
                          data-testid="email-batch-trash"
                        >
                          <Icon name="trash" />
                        </button>
                      {/snippet}
                    </Tooltip>
                  {/if}
                {/if}
              </div>
            {/if}
          </div>
        {/if}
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

        {#if folder === 'trash' && !staleList && items.length > 0}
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
            <Notice tone="danger" testid="email-list-error">
              {errorText(error)}
              {#snippet action()}
                <button class={buttonClass('subtle', 'xs')} onclick={() => reloadLocal()}>{t('retry')}</button>
              {/snippet}
            </Notice>
          </div>
        {/if}

        {#snippet emailRowMenu(entry: any)}
          {#if chosen.size > 1 && chosen.has(entry.email_id)}
            {#if folder === 'screener'}
              <ContextMenu.Item class={menuItemClass} disabled={anyWorking || !selection.canScreenerAllow} onSelect={() => runBatchScreener(batchIds, 'allow')}>
                <span class="flex items-center gap-2"><Icon name="check" class="text-faint" />{t('emailScreenerAllowOnce')}</span>
              </ContextMenu.Item>
              <ContextMenu.Separator class="my-1 h-px bg-line" />
              <ContextMenu.Item class={cn(menuItemClass, 'text-danger')} disabled={anyWorking || !selection.canScreenerDelete} onSelect={() => (confirmBatchDelete = true)}>
                <span class="flex items-center gap-2"><Icon name="trash" />{t('remove')}</span>
              </ContextMenu.Item>
            {:else}
              {#if selection.canRead}
                <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => runBatchMark(batchIds, { read: true })}>
                  <span class="flex items-center gap-2"><Icon name="mail" class="text-faint" />{t('markRead')}</span>
                </ContextMenu.Item>
              {/if}
              {#if selection.canUnread}
                <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => runBatchMark(batchIds, { read: false })}>
                  <span class="flex items-center gap-2"><Icon name="mail" class="text-faint" />{t('emailMarkUnread')}</span>
                </ContextMenu.Item>
              {/if}
              {#if selection.canStar}
                <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => runBatchMark(batchIds, { starred: selection.preferStar })}>
                  <span class="flex items-center gap-2"><Icon name={selection.preferStar ? 'star' : 'starred'} class="text-faint" />{batchStarLabel}</span>
                </ContextMenu.Item>
              {/if}
              {#if selection.canArchive}
                <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => runBatchMark(batchIds, { folder: 'archive' })}>
                  <span class="flex items-center gap-2"><Icon name="archive" class="text-faint" />{t('archive')}</span>
                </ContextMenu.Item>
              {/if}
              {#if selection.canRestore}
                <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => runBatchMark(batchIds, { folder: 'inbox' })}>
                  <span class="flex items-center gap-2"><Icon name="unarchive" class="text-faint" />{t('emailMoveToInbox')}</span>
                </ContextMenu.Item>
              {/if}
              {#if folder === 'inbox' && counts.categories_enabled !== false && selection.canCategorize}
                <ContextMenu.Sub>
                  <ContextMenu.SubTrigger class={menuItemClass} disabled={anyWorking}>
                    <span class="flex flex-1 items-center gap-2"><Icon name="filter" class="text-faint" />{t('emailCategoryChange')}</span>
                    <Icon name="chevron-end" class="size-3.5 text-faint" />
                  </ContextMenu.SubTrigger>
                  <ContextMenu.SubContent class={cn(menuContentClass, 'min-w-44')} sideOffset={4}>
                    {#each enabledCategories as cat (cat)}
                      <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => runBatchCategory(batchIds, cat)}>
                        <span class="flex items-center gap-2"><Icon name={categoryIcons[cat]} class="text-faint" />{t(categoryLabels[cat])}</span>
                      </ContextMenu.Item>
                    {/each}
                  </ContextMenu.SubContent>
                </ContextMenu.Sub>
              {/if}
              {#if selection.canTrash}
                <ContextMenu.Separator class="my-1 h-px bg-line" />
                <ContextMenu.Item class={cn(menuItemClass, 'text-danger')} disabled={anyWorking} onSelect={() => runBatchMark(batchIds, { folder: 'trash' })}>
                  <span class="flex items-center gap-2"><Icon name="trash" />{t('moveToTrash')}</span>
                </ContextMenu.Item>
              {/if}
            {/if}
          {:else if isScreener(entry)}
            <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => decideScreener('allow', false, entry.email_id)}>
              <span class="flex items-center gap-2"><Icon name="check" class="text-faint" />{t('emailScreenerAllowOnce')}</span>
            </ContextMenu.Item>
            <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => decideScreener('allow', true, entry.email_id)}>
              <span class="flex items-center gap-2"><Icon name="check" class="text-faint" />{t('emailScreenerAllowAdd')}</span>
            </ContextMenu.Item>
            {#if canCategorize(entry) && counts.categories_enabled !== false}
              {@const currentCat = effectiveCategoryOf(entry)}
              <ContextMenu.Sub>
                <ContextMenu.SubTrigger class={menuItemClass} disabled={anyWorking} data-testid={`email-menu-category-${entry.email_id}`}>
                  <span class="flex flex-1 items-center gap-2"><Icon name={categoryIcons[currentCat]} class="text-faint" />{t('emailCategoryChange')}</span>
                  <Icon name="chevron-end" class="size-3.5 text-faint" />
                </ContextMenu.SubTrigger>
                <ContextMenu.SubContent class={cn(menuContentClass, 'min-w-44')} sideOffset={4}>
                  {#each enabledCategories as cat (cat)}
                    <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => setItemCategory(entry, cat)}>
                      <span class="flex flex-1 items-center gap-2"><Icon name={categoryIcons[cat]} class="text-faint" />{t(categoryLabels[cat])}</span>
                      {#if currentCat === cat}<Icon name="check" class="size-3.5 text-forest" />{/if}
                    </ContextMenu.Item>
                  {/each}
                  {#if entry.category_source === 'manual'}
                    <ContextMenu.Separator class="my-1 h-px bg-line" />
                    <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => setItemCategory(entry, null)}>
                      <span class="flex items-center gap-2"><Icon name="restore" class="text-faint" />{t('emailCategoryResetAuto')}</span>
                    </ContextMenu.Item>
                  {/if}
                </ContextMenu.SubContent>
              </ContextMenu.Sub>
            {/if}
            {#if canGuardFeedback(entry)}
              {@const clearWarn = isSuspectedSpam(entry) || hasGuardPhishing(entry)}
              <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => setGuardFeedback(entry.email_id, clearWarn ? 'not_spam' : 'spam')}>
                <span class="flex items-center gap-2"><Icon name={clearWarn ? 'check' : 'warning'} class="text-faint" />{t(clearWarn ? 'emailGuardNotSpam' : 'emailGuardMarkSpam')}</span>
              </ContextMenu.Item>
            {/if}
            <ContextMenu.Separator class="my-1 h-px bg-line" />
            <ContextMenu.Item class={cn(menuItemClass, 'text-danger')} disabled={anyWorking} onSelect={() => (decision = { id: entry.email_id, sender: displaySender(entry), action: 'block' })}>
              <span class="flex items-center gap-2"><Icon name="warning" />{t('emailScreenerBlock')}</span>
            </ContextMenu.Item>
            <ContextMenu.Item class={cn(menuItemClass, 'text-danger')} disabled={anyWorking} onSelect={() => (decision = { id: entry.email_id, sender: displaySender(entry), action: 'delete' })}>
              <span class="flex items-center gap-2"><Icon name="trash" />{t('remove')}</span>
            </ContextMenu.Item>
          {:else}
            {#if canMarkRead(entry)}
              <ContextMenu.Item class={menuItemClass} onSelect={() => markItem(entry, { read: !entry.read })}>
                <span class="flex items-center gap-2"><Icon name="mail" class="text-faint" />{entry.read ? t('emailMarkUnread') : t('markRead')}</span>
              </ContextMenu.Item>
            {/if}
            {#if canStar(entry)}
              <ContextMenu.Item class={menuItemClass} onSelect={() => markItem(entry, { starred: !entry.starred })}>
                <span class="flex items-center gap-2"><Icon name={entry.starred ? 'starred' : 'star'} class="text-faint" />{entry.starred ? t('unstar') : t('star')}</span>
              </ContextMenu.Item>
            {/if}
            {#if canArchive(entry)}
              {@const restore = isRestoreFolder(entry)}
              <ContextMenu.Item class={menuItemClass} onSelect={() => markItem(entry, { folder: restore ? 'inbox' : 'archive' }, { showUndo: true })}>
                <span class="flex items-center gap-2"><Icon name={restore ? 'unarchive' : 'archive'} class="text-faint" />{filingLabelFor(entry)}</span>
              </ContextMenu.Item>
            {/if}
            <ContextMenu.Item class={menuItemClass} onSelect={() => replyToRow(entry)}>
              <span class="flex items-center gap-2"><Icon name="reply" class="text-faint" />{t('reply')}</span>
            </ContextMenu.Item>
            {#if canCategorize(entry) && counts.categories_enabled !== false}
              {@const currentCat = effectiveCategoryOf(entry)}
              <ContextMenu.Sub>
                <ContextMenu.SubTrigger class={menuItemClass} disabled={anyWorking} data-testid={`email-menu-category-${entry.email_id}`}>
                  <span class="flex flex-1 items-center gap-2"><Icon name={categoryIcons[currentCat]} class="text-faint" />{t('emailCategoryChange')}</span>
                  <Icon name="chevron-end" class="size-3.5 text-faint" />
                </ContextMenu.SubTrigger>
                <ContextMenu.SubContent class={cn(menuContentClass, 'min-w-44')} sideOffset={4}>
                  {#each enabledCategories as cat (cat)}
                    <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => setItemCategory(entry, cat)}>
                      <span class="flex flex-1 items-center gap-2"><Icon name={categoryIcons[cat]} class="text-faint" />{t(categoryLabels[cat])}</span>
                      {#if currentCat === cat}<Icon name="check" class="size-3.5 text-forest" />{/if}
                    </ContextMenu.Item>
                  {/each}
                  {#if entry.category_source === 'manual'}
                    <ContextMenu.Separator class="my-1 h-px bg-line" />
                    <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => setItemCategory(entry, null)}>
                      <span class="flex items-center gap-2"><Icon name="restore" class="text-faint" />{t('emailCategoryResetAuto')}</span>
                    </ContextMenu.Item>
                  {/if}
                </ContextMenu.SubContent>
              </ContextMenu.Sub>
            {/if}
            {#if canGuardFeedback(entry)}
              {@const clearWarn = isSuspectedSpam(entry) || hasGuardPhishing(entry)}
              <ContextMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => setGuardFeedback(entry.email_id, clearWarn ? 'not_spam' : 'spam')}>
                <span class="flex items-center gap-2"><Icon name={clearWarn ? 'check' : 'warning'} class="text-faint" />{t(clearWarn ? 'emailGuardNotSpam' : 'emailGuardMarkSpam')}</span>
              </ContextMenu.Item>
            {/if}
            {#if canTrash(entry)}
              <ContextMenu.Separator class="my-1 h-px bg-line" />
              <ContextMenu.Item class={cn(menuItemClass, 'text-danger')} onSelect={() => markItem(entry, { folder: 'trash' }, { showUndo: true })}>
                <span class="flex items-center gap-2"><Icon name="trash" />{t('moveToTrash')}</span>
              </ContextMenu.Item>
            {/if}
          {/if}
        {/snippet}

        {#snippet emailListRow(item: any, rowIndex: number)}
          {@const isSelected = !selecting && selectedId === item.email_id}
          {@const isChosen = chosen.has(item.email_id)}
          {@const selectable = isSelectable(item)}
          {@const restore = isRestoreFolder(item)}
          {@const hasQuick = isScreener(item) || canMarkRead(item) || canArchive(item) || canTrash(item)}
          {@const spans = subjectSpans.get(item.email_id) ?? []}
          <li
            class="group relative"
            data-id={item.email_id}
            style={rowIndex >= 16 ? 'content-visibility: auto; contain-intrinsic-size: auto 76px; overflow-clip-margin: 4px;' : undefined}
            onpointerenter={() => (hoveredRow = item.email_id)}
            onpointerleave={() => { if (hoveredRow === item.email_id) hoveredRow = null }}
            onfocusin={() => (focusedRow = item.email_id)}
            onfocusout={(event) => {
              if (focusedRow === item.email_id && !(event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget))) focusedRow = null
            }}
          >
            <div
              class={cn(
                'flex w-full min-w-0 items-start rounded-lg transition-colors',
                isSelected || isChosen ? 'bg-select' : 'hover:bg-wash'
              )}
              data-chosen={isChosen || (!selecting && isSelected) ? 'true' : undefined}
            >
              {#if selecting}
                <div class="flex shrink-0 items-center ps-2.5 pt-3">
                  <Checkbox
                    checked={isChosen}
                    disabled={!selectable || anyWorking}
                    label={displaySender(item)}
                    onCheckedChange={() => toggleChoose(item.email_id)}
                    testid={`email-check-${item.email_id}`}
                  />
                </div>
              {/if}
              <button
                type="button"
                class={cn(
                  'relative grid min-w-0 flex-1 grid-cols-[minmax(0,1fr)] gap-0.5 rounded-lg py-2.5 pe-2.5 text-start outline-none focus-visible:ring-3 focus-visible:ring-focus/35',
                  selecting ? 'ps-2' : 'ps-5'
                )}
                data-row
                data-id={item.email_id}
                aria-current={!selecting && isSelected ? 'true' : undefined}
                onkeydown={(event) => onRowKey(item, event)}
                tabindex={focusRow === item.email_id ? 0 : -1}
                id={`mail-row-${item.email_id}`}
                onclick={(event) => onRowClick(item, event)}
                data-testid={`email-row-${item.email_id}`}
              >
                <div class="flex items-center gap-2">
                  <span class={cn('min-w-0 flex-1 truncate text-body', !item.read ? 'font-bold text-ink' : 'font-semibold text-ink')}>
                    {displaySender(item)}
                  </span>
                  {#if !item.read && !selecting}
                    <span class="absolute start-2 size-1.5 rounded-full bg-forest" aria-label={t('unread')}></span>
                  {/if}
                  <span class="shrink-0 text-caption tabular-nums text-faint">{ago(item.date_ms)}</span>
                </div>

                <div class="flex items-center gap-1.5">
                  <span class={cn('min-w-0 flex-1 truncate text-callout', !item.read ? 'font-medium text-ink' : 'text-ink-2')}>
                    {#if spans.length > 0}
                      <HighlightText text={item.subject || t('emailNoSubject')} {spans} />
                    {:else}
                      {item.subject || (item.security_tier === 'legacy_letter' ? t('emailSecurityLegacy') : t('emailNoSubject'))}
                    {/if}
                  </span>
                  {#if item.security_tier === 'legacy_letter'}
                    <Pill tone="neutral">{t('emailLegacyBadge')}</Pill>
                  {:else if folder === 'inbox' && counts.categories_enabled !== false && (activeCategory === 'all' || !!listedQuery) && canCategorize(item) && effectiveCategoryOf(item) !== 'primary'}
                    <Pill tone="neutral">{t(categoryLabels[effectiveCategoryOf(item)])}</Pill>
                  {/if}
                </div>

                <div class="flex items-center gap-1.5">
                  <span class="min-w-0 flex-1 line-clamp-2 text-callout leading-snug text-muted [line-clamp:2]">
                    {item.legacy_body_unrecoverable ? t('emailLegacyUnrecoverableShort') : item.snippet}
                  </span>
                  {#if hasGuardPhishing(item)}
                    <span role="img" class="shrink-0 text-danger" aria-label={t('emailGuardPhishingBanner')} title={t('emailGuardPhishingBanner')}><Icon name="warning" class="size-3" /></span>
                  {/if}
                  {#if item.bounced?.length}
                    <span role="img" class="shrink-0 text-warn" aria-label={partlyDelivered(item.bounced)} title={partlyDelivered(item.bounced)}><Icon name="warning" class="size-3" /></span>
                  {/if}
                  {#if item.has_attachments}
                    <Icon name="attach" class="size-3 shrink-0 text-faint" />
                  {/if}
                  {#if item.starred}
                    <Icon name="starred" class="size-3 shrink-0 text-gem" />
                  {/if}
                  {#if item.security_tier === 'external_plain'}
                    <Pill tone="warn">{t('emailSecurityPlain')}</Pill>
                  {:else if item.security_tier === 'pqmail_e2ee_tofu'}
                    <Icon name="key" class="size-3 shrink-0 text-warn" />
                  {:else if item.security_tier === 'external_tls' || item.security_tier === 'external_tls_pq' || item.security_tier === 'dmsg_e2ee_classic'}
                    <Icon
                      name={item.security_tier === 'dmsg_e2ee_classic' ? 'warning' : 'website'}
                      class={cn('size-3 shrink-0', item.security_tier === 'dmsg_e2ee_classic' ? 'text-warn' : 'text-faint')}
                    />
                  {/if}
                </div>
              </button>
            </div>

            {#if !selecting && hasQuick && (hoveredRow === item.email_id || focusedRow === item.email_id)}
              <div
                role="group"
                aria-label={t('moreActions')}
                class="pointer-events-none absolute top-1.5 end-1.5 hidden items-center gap-0.5 rounded-lg border border-line bg-surface/95 p-0.5 text-ink-2 shadow-pop group-hover:pointer-events-auto group-hover:flex group-focus-within:pointer-events-auto group-focus-within:flex"
                data-testid={`email-quick-${item.email_id}`}
              >
                {#if isScreener(item)}
                  <button
                    type="button"
                    class={iconButtonClass('ghost', 'md', 'size-7')}
                    disabled={anyWorking}
                    aria-label={t('emailScreenerAllowOnce')}
                    title={t('emailScreenerAllowOnce')}
                    onclick={(event) => { event.stopPropagation(); void decideScreener('allow', false, item.email_id) }}
                    data-testid={`email-quick-allow-${item.email_id}`}
                  >
                    <Icon name="check" />
                  </button>
                  <button
                    type="button"
                    class={iconButtonClass('ghost', 'md', 'size-7 text-danger')}
                    disabled={anyWorking}
                    aria-label={t('remove')}
                    title={t('remove')}
                    onclick={(event) => { event.stopPropagation(); decision = { id: item.email_id, sender: displaySender(item), action: 'delete' } }}
                    data-testid={`email-quick-delete-${item.email_id}`}
                  >
                    <Icon name="trash" />
                  </button>
                {:else}
                  {#if canMarkRead(item)}
                    {@const readLabel = item.read ? t('emailMarkUnread') : t('markRead')}
                    <button
                      type="button"
                      class={iconButtonClass(item.read ? 'ghost' : 'subtle', 'md', 'size-7')}
                      aria-label={readLabel}
                      title={readLabel}
                      onclick={(event) => { event.stopPropagation(); void markItem(item, { read: !item.read }) }}
                      data-testid={`email-quick-read-${item.email_id}`}
                    >
                      <Icon name="mail" />
                    </button>
                  {/if}
                  {#if canArchive(item)}
                    {@const moveLabel = filingLabelFor(item)}
                    <button
                      type="button"
                      class={iconButtonClass('ghost', 'md', 'size-7')}
                      aria-label={moveLabel}
                      title={moveLabel}
                      onclick={(event) => { event.stopPropagation(); void markItem(item, { folder: restore ? 'inbox' : 'archive' }, { showUndo: true }) }}
                      data-testid={`email-quick-archive-${item.email_id}`}
                    >
                      <Icon name={restore ? 'unarchive' : 'archive'} />
                    </button>
                  {/if}
                  {#if canTrash(item)}
                    <button
                      type="button"
                      class={iconButtonClass('ghost', 'md', 'size-7 text-danger')}
                      aria-label={t('moveToTrash')}
                      title={t('moveToTrash')}
                      onclick={(event) => { event.stopPropagation(); void markItem(item, { folder: 'trash' }, { showUndo: true }) }}
                      data-testid={`email-quick-trash-${item.email_id}`}
                    >
                      <Icon name="trash" />
                    </button>
                  {/if}
                {/if}
              </div>
            {/if}
          </li>
        {/snippet}

        <TargetMenu find={element => staleList ? null : rowAt(element)} resolve={entry => staleList ? null : items.find(row => row.email_id === entry.email_id) ?? null} testid="email-row-menu">
          {#snippet menu(entry)}{@render emailRowMenu(entry)}{/snippet}
        <ul data-list inert={staleList && items.length > 0} aria-busy={loading} class="min-h-0 flex-1 overflow-y-auto overscroll-contain px-2 py-1" aria-label={t('emailTitle')} data-testid="email-list">
          {#if (loading || (!error && staleList)) && items.length === 0}
            <li class="p-4 text-callout text-muted">{t('loading')}</li>
          {:else if !error && query.trim() && !items.length}
            <li><Empty icon="search" title={t('noResults')}>{#snippet actions()}<button class={buttonClass('secondary','sm')} onclick={() => { query = ''; document.getElementById('email-search')?.focus() }}>{t('clearSearch')}</button>{/snippet}</Empty></li>
          {:else if !error && items.length === 0}
            <li class="p-6">
              <Empty icon="mail" title={t('emailEmptyFolder')} description={folder === 'inbox' ? t('emailEmptyFolderBody') : undefined} />
            </li>
          {:else}
            {#each primaryItems as item, rowIndex (item.email_id)}
              {@render emailListRow(item, rowIndex)}
            {/each}
            {#if foldedSpamItems.length > 0}
              {#if primaryItems.length === 0}
                {#each foldedSpamItems as item, rowIndex (item.email_id)}
                  {@render emailListRow(item, rowIndex)}
                {/each}
              {:else}
                <li class="mt-1 border-t border-line pt-1.5" data-testid="email-suspected-spam-section">
                  <Collapsible bind:open={spamExpanded} class="px-2 py-1 text-callout text-muted" testid="email-suspected-spam-group">
                    {#snippet title()}
                      <span class="inline-flex items-center gap-1.5 tabular-nums">
                        <span>{t('emailGuardSuspectedSpam')}</span>
                        <span>·</span>
                        <span>{foldedSpamItems.length}</span>
                      </span>
                    {/snippet}
                    <ul class="mt-1 grid gap-0.5">
                      {#each foldedSpamItems as item, rowIndex (item.email_id)}
                        {@render emailListRow(item, primaryItems.length + rowIndex)}
                      {/each}
                    </ul>
                  </Collapsible>
                </li>
              {/if}
            {/if}
            {#if hasMore}<li><button class={buttonClass('subtle','sm','m-2')} disabled={loading} onclick={() => { pageSize += PAGE; void reloadLocal() }}>{t('more')}</button></li>{/if}
          {/if}
        </ul>
        </TargetMenu>
      </aside>

      {#if !compact}<PaneHandle name="email-list" />{/if}

      <!-- Detail Reading Pane -->
      <section bind:this={readingPane} tabindex="-1" aria-label={t('emailTitle')} class={cn('min-w-0 flex-1 flex-col overflow-y-auto bg-paper px-5 py-4 outline-none', compact && (!reading || selecting) ? 'hidden' : 'flex')} data-testid="email-detail-pane">

        {#if selecting}
          <div class="m-auto grid max-w-md justify-items-center gap-4 text-center" data-testid="email-batch-pane">
            <Icon name="select" class="size-10 text-forest" />
            <p class="text-title-3 font-semibold text-ink tabular-nums">{t('nSelected', { n: selection.count })}</p>
            <div class="flex flex-wrap justify-center gap-2">
              {#if selection.count > 0}
                {#if folder === 'screener'}
                  <button type="button" class={buttonClass('primary', 'sm')} disabled={anyWorking || !selection.canScreenerAllow} onclick={() => runBatchScreener(batchIds, 'allow')}>
                    <Icon name="check" />{t('emailScreenerAllowOnce')}
                  </button>
                  <button type="button" class={buttonClass('danger', 'sm')} disabled={anyWorking || !selection.canScreenerDelete} onclick={() => (confirmBatchDelete = true)}>
                    <Icon name="trash" />{t('remove')}
                  </button>
                {:else}
                  {#if selection.canRead || selection.canUnread}
                    <button type="button" class={buttonClass('secondary', 'sm')} disabled={anyWorking} onclick={() => runBatchMark(batchIds, { read: selection.preferMarkRead })}>
                      <Icon name="mail" />{batchReadLabel}
                    </button>
                  {/if}
                  {#if selection.canArchive || selection.canRestore}
                    <button type="button" class={buttonClass('secondary', 'sm')} disabled={anyWorking} onclick={() => runBatchMark(batchIds, { folder: batchRestore ? 'inbox' : 'archive' })}>
                      <Icon name={batchRestore ? 'unarchive' : 'archive'} />{batchFilingLabel}
                    </button>
                  {/if}
                  {#if selection.canStar}
                    <button type="button" class={buttonClass('secondary', 'sm')} disabled={anyWorking} onclick={() => runBatchMark(batchIds, { starred: selection.preferStar })}>
                      <Icon name={selection.preferStar ? 'star' : 'starred'} />{batchStarLabel}
                    </button>
                  {/if}
                  {#if folder === 'inbox' && counts.categories_enabled !== false && selection.canCategorize}
                    <DropdownMenu.Root dir={localeDir(locale())}>
                      <DropdownMenu.Trigger class={buttonClass('secondary', 'sm')} disabled={anyWorking}>
                        <Icon name="filter" />{t('emailCategoryChange')}<Icon name="chevron-down" />
                      </DropdownMenu.Trigger>
                      <DropdownMenu.Portal>
                        <DropdownMenu.Content class={menuContentClass}>
                          {#each enabledCategories as cat (cat)}
                            <DropdownMenu.Item class={menuItemClass} disabled={anyWorking} onSelect={() => runBatchCategory(batchIds, cat)}>
                              <span class="flex items-center gap-2"><Icon name={categoryIcons[cat]} class="text-faint" />{t(categoryLabels[cat])}</span>
                            </DropdownMenu.Item>
                          {/each}
                        </DropdownMenu.Content>
                      </DropdownMenu.Portal>
                    </DropdownMenu.Root>
                  {/if}
                  {#if selection.canTrash}
                    <button type="button" class={buttonClass('danger', 'sm')} disabled={anyWorking} onclick={() => runBatchMark(batchIds, { folder: 'trash' })}>
                      <Icon name="trash" />{t('moveToTrash')}
                    </button>
                  {/if}
                {/if}
                <button type="button" class={buttonClass('ghost', 'sm')} disabled={anyWorking} onclick={clearSelection}>{t('clearSelection')}</button>
              {:else}
                <button type="button" class={buttonClass('ghost', 'sm')} disabled={anyWorking} onclick={clearSelection}>{t('done')}</button>
              {/if}
            </div>
          </div>
        {:else}
        {#key selectedId}
          {#if threadRows.length > 1 && readingId}
            <MailThread rows={threadRows} current={readingId} {displayPeer} onOpen={openMember} />
          {/if}
          {#if threadError && threadError.anchor === selectedId}
            <Notice tone="warn">{t('emailThread')} · {errorText(threadError.cause)}
              {#snippet action()}<button class={buttonClass('subtle', 'sm')} onclick={() => selectedId && loadThread(selectedId)}>{t('retry')}</button>{/snippet}
            </Notice>
          {/if}
        {/key}
        {#if detailLoading && !detail}
          <p class="text-callout text-muted">{t('loading')}</p>
        {:else if detailError}
          <Notice tone="danger">{errorText(detailError)}{#snippet action()}<button class={buttonClass('subtle','sm')} onclick={() => loadDetail(readingId, allowRemoteImages)}>{t('retry')}</button>{/snippet}</Notice>
        {:else if !detail}
          <div class="m-auto max-w-sm">
            <Empty icon="mail" title={t('emailSelectPrompt')} description={t('emailSelectPromptBody')} />
          </div>
        {:else}
          {@const s = detail.summary}
          {@const sec = securityMeta(s.security_tier)}
          {@const author = s.source === 'sent' || s.folder === 'sent' ? s.from || t('emailFromPrimary') : displaySender(s)}
          {@const rawTo = s.to?.length ? s.to : s.rcpt_to ? [s.rcpt_to] : []}
          {@const recipients = [
            { label: t('emailToLabel'), values: rawTo.map((value: string) => preferredMailRecipient(value, contactHandles)) },
            { label: t('emailCcLabel'), values: (detail.cc ?? []).map((value: string) => preferredMailRecipient(value, contactHandles)) },
            { label: t('emailBccLabel'), values: (detail.bcc ?? []).map((value: string) => preferredMailRecipient(value, contactHandles)) },
            { label: `${t('recipient')} · SMTP`, values: s.rcpt_to && s.to?.length && !s.to.includes(s.rcpt_to) ? [s.rcpt_to] : [] }
          ].filter(row => row.values?.length)}
          {#key s.email_id}
          <article class="mx-auto grid w-full max-w-3xl min-w-0 grid-cols-[minmax(0,1fr)] gap-4 [overflow-wrap:anywhere]">
            <header class="flex min-w-0 items-start gap-3 border-b border-line pb-3">
              <Avatar id={s.sender_account ?? s.from ?? s.email_id} name={author} size="lg" person />
              <div class="grid min-w-0 flex-1 gap-1">
                <div class="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-0.5">
                  <span class="select-text text-title-3 font-semibold text-ink" dir="auto">{author}</span>
                  <time class="text-caption tabular-nums text-muted">{when(s.date_ms)}</time>
                </div>
                <h2 data-testid="email-reader-heading" class="select-text text-body font-medium text-ink">
                  <bdi>{s.subject || (s.security_tier === 'legacy_letter' ? t('emailSecurityLegacy') : t('emailNoSubject'))}</bdi>
                </h2>
                {#if s.mail_from && s.mail_from !== author}<bdi dir="ltr" class="select-text text-callout text-muted">{s.mail_from}</bdi>{/if}
                {#if recipients.length}
                  {@const first = recipients[0]}
                  <Collapsible class="text-callout text-muted" testid="email-recipients">
                    {#snippet title()}
                      <span class="flex min-w-0 items-center gap-2">
                        <span>{first.label}</span><bdi class="truncate">{first.values[0]}</bdi>
                        {#if first.values.length > 1}<span>+{first.values.length - 1}</span>{/if}
                      </span>
                    {/snippet}
                    <dl class="mt-2 grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1">
                      {#each recipients as row}
                        <dt>{row.label}</dt>
                        <dd class="select-text">{#each row.values as value, i}{i ? ', ' : ''}<bdi>{value}</bdi>{/each}</dd>
                      {/each}
                    </dl>
                  </Collapsible>
                {/if}
              </div>
            </header>

            <!-- Single-line Security Status Bar + Category Picker + Collapsible Technical Details (EMAIL-D02 & PQMail/1) -->
            <div class="flex min-w-0 items-start justify-between gap-2" data-testid="email-security-bar">
              <div class="min-w-0 flex-1">
              <Collapsible>
                {#snippet title()}
                  <span class="inline-flex flex-wrap items-center gap-2 text-callout">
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
                    {#if detail.ai_attribution?.subject_kind === 'delegated_agent'}
                      <span data-testid="email-ai-attribution"><Pill tone="neutral">{t('emailAiAttributionDelegated')}</Pill></span>
                    {:else if detail.ai_attribution?.subject_kind === 'automated'}
                      <span data-testid="email-ai-attribution"><Pill tone="neutral">{t('emailAiAttributionAutomated')}</Pill></span>
                    {/if}
                  </span>
                {/snippet}
                <div class="mt-2 grid gap-1 border-t border-line pt-2 text-caption text-muted">
                  <div>{t('emailDetailSignature')}: {s.signature_verified ? (s.post_quantum_signed ? 'Ed25519 + ML-DSA-65' : 'Ed25519') : t('emailDetailUnverified')}</div>
                  {#if canCategorize(s)}
                    <div>
                      {t('emailCategoryLabel')}: {t(categoryLabels[rawCategoryOf(s)])} ({categorySourceLabel(s)})
                    </div>
                  {/if}
                  {#if s.wire_format}
                    <div>Format: <span class="font-mono">{s.wire_format}</span></div>
                  {/if}
                  {#if detail.ai_attribution?.delegation_ref_hex}
                    <div>Delegation: <span class="font-mono">{detail.ai_attribution.delegation_ref_hex.slice(0, 16)}…</span></div>
                  {/if}
                  {#if detail.email_key_gen}
                    <div>EmailKey Gen: <span class="font-mono">#{detail.email_key_gen}</span></div>
                  {/if}
                  {#if s.dmarc_pass !== null && s.dmarc_pass !== undefined}
                    <div>DMARC: {detail.auth_results?.dmarc ?? (s.dmarc_pass ? 'pass' : 'fail')}</div>
                  {/if}
                  {#if detail.auth_results}
                    <div class="font-mono text-code break-all">{JSON.stringify(detail.auth_results)}</div>
                  {/if}
                  {#if detail.pqmail_sender_pinned}
                    {@const pinnedAddr = extractEmailAddress(s.from) || extractEmailAddress(s.mail_from)}
                    {#if pinnedAddr}
                      <div class="pt-1">
                        <button
                          type="button"
                          class={buttonClass('subtle', 'xs')}
                          disabled={busy}
                          onclick={() => (forgetPinAddress = pinnedAddr)}
                          data-testid="email-pqmail-forget-key"
                        >
                          {t('emailPqmailForgetKey')}
                        </button>
                      </div>
                    {/if}
                  {/if}
                </div>
              </Collapsible>
              </div>
              {#if canCategorize(s) && counts.categories_enabled !== false}
                {@const detailCat = effectiveCategoryOf(s)}
                <DropdownMenu.Root dir={localeDir(locale())}>
                  <DropdownMenu.Trigger
                    class={buttonClass('subtle', 'xs', 'shrink-0')}
                    disabled={busy}
                    aria-label={t('emailCategoryChange')}
                    data-testid="email-detail-category"
                  >
                    <Icon name={categoryIcons[detailCat]} class="size-3.5" />
                    <span>{t(categoryLabels[detailCat])}</span>
                    <Icon name="chevron-down" class="size-3.5 text-faint" />
                  </DropdownMenu.Trigger>
                  <DropdownMenu.Portal>
                    <DropdownMenu.Content class={cn(menuContentClass, 'min-w-44')}>
                      {#each enabledCategories as cat (cat)}
                        <DropdownMenu.Item class={menuItemClass} disabled={busy} onSelect={() => setItemCategory(s, cat)}>
                          <span class="flex flex-1 items-center gap-2"><Icon name={categoryIcons[cat]} class="text-faint" />{t(categoryLabels[cat])}</span>
                          {#if detailCat === cat}<Icon name="check" class="size-3.5 text-forest" />{/if}
                        </DropdownMenu.Item>
                      {/each}
                      {#if s.category_source === 'manual'}
                        <DropdownMenu.Separator class="my-1 h-px bg-line" />
                        <DropdownMenu.Item class={menuItemClass} disabled={busy} onSelect={() => setItemCategory(s, null)}>
                          <span class="flex items-center gap-2"><Icon name="restore" class="text-faint" />{t('emailCategoryResetAuto')}</span>
                        </DropdownMenu.Item>
                      {/if}
                    </DropdownMenu.Content>
                  </DropdownMenu.Portal>
                </DropdownMenu.Root>
              {/if}
            </div>

            <!-- Spoof / Phishing / PQMail Integrity Warnings -->
            {#if s.spoof_warnings?.length > 0}
              <div class="grid gap-2" data-testid="email-spoof-warning">
                {#each s.spoof_warnings as warning, idx (idx)}
                  <Notice tone="danger">
                    {spoofWarningText(warning, detail.auth_results)}
                  </Notice>
                {/each}
              </div>
            {/if}

            {#if hasGuardPhishing(s)}
              {@const guardBanner = t('emailGuardPhishingBanner')}
              {@const rawReasons = s.mail_guard?.phishing?.reasons ?? []}
              {@const guardReasons = [...new Set(rawReasons.map(guardReasonText))].filter(line => line !== guardBanner)}
              {#if rawReasons.length > 0 || !(s.spoof_warnings?.length > 0)}
                <Notice
                  tone={s.mail_guard?.phishing?.level === 'high' ? 'danger' : 'warn'}
                  testid="email-guard-warning"
                >
                  <div class="grid gap-1">
                    <span>{guardBanner}</span>
                    {#each guardReasons as line, idx (idx)}
                      <span class="text-caption">{line}</span>
                    {/each}
                  </div>
                  {#snippet action()}
                    {#if canGuardFeedback(s)}
                      <button
                        type="button"
                        class={buttonClass('subtle', 'xs')}
                        disabled={busy}
                        onclick={() => setGuardFeedback(s.email_id, 'not_spam')}
                        data-testid="email-guard-not-spam"
                      >
                        {t('emailGuardNotSpam')}
                      </button>
                    {/if}
                  {/snippet}
                </Notice>
              {/if}
            {:else if isSuspectedSpam(s)}
              <Notice tone="warn" testid="email-guard-spam-warning">
                {t('emailGuardSuspectedSpam')}
                {#snippet action()}
                  {#if canGuardFeedback(s)}
                    <button
                      type="button"
                      class={buttonClass('subtle', 'xs')}
                      disabled={busy}
                      onclick={() => setGuardFeedback(s.email_id, 'not_spam')}
                      data-testid="email-guard-not-spam"
                    >
                      {t('emailGuardNotSpam')}
                    </button>
                  {/if}
                {/snippet}
              </Notice>
            {/if}

            {#if s.bounced?.length}
              <Notice tone="warn" testid="email-bounced">{partlyDelivered(s.bounced)}</Notice>
            {/if}

            <!-- Screener Decision Card -->
            {#if s.folder === 'screener'}
              <div class="rounded-xl border border-line bg-pale p-4" data-testid="email-screener-card">
                <p class="text-callout font-medium text-ink">{t(s.source === 'dmsg_internal' ? 'emailFolderScreener' : 'emailScreenerDecisionTitle')}</p>
                <p class="mt-0.5 text-caption text-muted">{t('emailScreenerDecisionHint')}{#if s.expires_at} · {t('expires')} {when(s.expires_at)}{/if}</p>
                <div class="mt-3 flex flex-wrap gap-2">
                  <button
                    type="button"
                    class={buttonClass('primary', 'sm')}
                    disabled={busy}
                    onclick={() => decideScreener('allow', false)}
                    data-testid="email-screener-allow-once"
                  >
                    {t('emailScreenerAllowOnce')}
                  </button>
                  <button
                    type="button"
                    class={buttonClass('secondary', 'sm')}
                    disabled={busy}
                    onclick={() => decideScreener('allow', true)}
                    data-testid="email-screener-allow-contact"
                  >
                    <Icon name="check" />
                    {t('emailScreenerAllowAdd')}
                  </button>
                  <button
                    type="button"
                    class={buttonClass('danger', 'sm')}
                    disabled={busy}
                    onclick={() => decision = { id: s.email_id, sender: displaySender(s), action: 'block' }}
                    data-testid="email-screener-block"
                  >
                    {t('emailScreenerBlock')}
                  </button>
                  <button
                    type="button"
                    class={buttonClass('subtle', 'sm')}
                    disabled={busy}
                    onclick={() => decision = { id: s.email_id, sender: displaySender(s), action: 'delete' }}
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
            <div class="min-w-0 pb-4">
              {#if s.legacy_body_unrecoverable}
                <Empty
                  icon="inbox"
                  title={t('emailLegacyUnrecoverableTitle')}
                  description={t('emailLegacyUnrecoverableBody')}
                />
              {:else if htmlBody}
                <div class="relative">
                  <div aria-hidden="true" inert class="invisible max-h-[400vh] overflow-hidden" use:sizeEmail={htmlBody.sizing}></div>
                  <iframe
                    title={s.subject || t('emailTitle')}
                    sandbox=""
                    referrerpolicy="no-referrer"
                    srcdoc={sandboxSrcdoc(htmlBody.html)}
                    class="absolute inset-0 h-full w-full border-0"
                    data-testid="email-html-frame"
                  ></iframe>
                </div>
              {:else}
                <div class="whitespace-pre-wrap select-text text-body leading-relaxed text-ink" dir="auto" data-testid="email-text-body">
                  <LinkedText text={detail.text || '—'} />
                </div>
              {/if}
            </div>

            <!-- Isolated PQMail-AI/1 Structured Parts (Never merged into human body) -->
            {#if detail.structured_parts?.length > 0}
              <div class="grid min-w-0 gap-2 rounded-xl border border-line bg-surface-2/60 p-3" data-testid="email-structured-parts">
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <span class="text-callout font-medium text-ink">{t('emailStructuredPartsTitle')}</span>
                  <Pill tone="neutral">{detail.structured_parts.length}</Pill>
                </div>
                <p class="text-caption text-muted">{t('emailStructuredPartsUntrusted')}</p>
                <div class="grid gap-2">
                  {#each detail.structured_parts as part, index (index)}
                    {@const preview = decodeStructuredPreview(part.data_b64)}
                    <div class="grid gap-1 rounded-lg border border-line bg-paper p-2.5 text-caption">
                      <div class="flex flex-wrap items-center justify-between gap-2">
                        <span class="font-mono text-code text-ink break-all">{part.schema_uri}</span>
                        <span class="tabular-nums text-muted">{formatBytes(part.size)}</span>
                      </div>
                      <div class="flex flex-wrap items-center gap-2 text-muted">
                        <span class="font-mono">{part.content_type}</span>
                        <span>·</span>
                        <span class="font-mono">{part.origin_class}</span>
                        {#if part.intent_hint}
                          <span>·</span>
                          <span>{part.intent_hint}</span>
                        {/if}
                      </div>
                      {#if preview}
                        <Collapsible>
                          {#snippet title()}<span class="text-caption text-muted">{t('preview')}</span>{/snippet}
                          <pre class="mt-1 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded-md bg-surface-2 p-2 font-mono text-code text-ink">{preview}</pre>
                        </Collapsible>
                      {/if}
                    </div>
                  {/each}
                </div>
              </div>
            {/if}

            <!-- Native & ShareDO Cloud Attachments -->
            {#if detail.attachments?.length > 0 || detail.cloud_attachments?.length > 0}
              <div class="grid min-w-0 gap-2 border-t border-line pt-3" data-testid="email-attachments">
                <span class="text-caption font-medium text-muted">{t('emailAttachmentsTitle')}</span>
                <div class="flex flex-wrap gap-2">
                  {#each detail.attachments ?? [] as att, index (index)}
                    <div class="inline-flex max-w-full flex-wrap items-center gap-2 rounded-lg border border-line bg-surface-2 px-3 py-1.5 text-callout">
                      <Icon name="file" class="size-4 text-forest" />
                      <span class="font-medium text-ink">{att.filename}</span>
                      <span class="text-caption tabular-nums text-muted">{formatBytes(att.size)}</span>
                      {#if typeof att.data_b64 === 'string'}<button type="button" class={iconButtonClass('ghost')} aria-label={t('save') + ' · ' + att.filename} title={t('save')} disabled={savingAttachment} onclick={() => saveAttachment(s.email_id, index, att.sha256)} data-testid="email-save-attachment"><Icon name="download" /></button>{/if}
                    </div>
                  {/each}
                  {#each detail.cloud_attachments ?? [] as cloud, index (index)}
                    {@const link = webDestination(cloud.share_url)}
                    <button type="button" disabled={!link?.url} onclick={() => link?.url && followLink(link.url)} class="inline-flex max-w-full flex-wrap items-center gap-2 rounded-lg border border-forest/30 bg-pale px-3 py-1.5 text-callout">
                      <Icon name="link" class="size-4 text-forest" />
                      <span class="font-medium text-ink">{cloud.filename}</span>
                      <span class="text-caption tabular-nums text-muted">{formatBytes(cloud.size)}</span>
                      <Pill tone="ok">{t('emailCloudAttachmentBadge')}</Pill>
                    </button>
                  {/each}
                </div>
              </div>
            {/if}
          </article>
          {/key}
        {/if}
        {/if}
      </section>
    </div>
  </div>

  {#if !status.draft_checkpoints || checkpoint}
  {#key returnedDraft + ':' + (composeInReplyTo || composeAccount || composeTo || composeCc || 'compose')}
  <ComposeEmail
    {checkpoint}
    allowQueue={counts.automation?.send === true}
    bind:open={composeOpen}
    to={composeTo}
    account={composeAccount}
    cc={composeCc}
    replyFrom={composeFrom}
    subjectInit={composeSubject}
    inReplyTo={composeInReplyTo}
    threadId={composeThreadId}
    {mod}
    {settings}
    onReview={() => { selectFolder('sent'); reading = false; void reloadLocal() }}
    returnFocus={() => { if (returnFromCompose?.isConnected) returnFromCompose.focus() }}
    openContacts={() => go?.('/contacts')}
    onSent={() => { void loadQueue(); void reloadLocal(); void refreshCounts(); if (status.automatic_sync !== false) void syncRemote() }}
  />
  {/key}
  {/if}

  <Confirm
    focusCancel
    testid="email-bcc-reply-all-confirm"
    bind:open={confirmBccReplyAll}
    title={t('emailBccReplyAllConfirmTitle')}
    description={t('emailBccReplyAllConfirmBody')}
    confirm={t('emailReplyAll')}
    tone="danger"
    onConfirm={async () => { confirmBccReplyAll = false; openReplyAll() }}
    onReview={reloadLocal}
  />

  <Confirm
    bind:open={() => decision !== null, open => { if (!open) decision = null }}
    title={decision?.action === 'block' ? t('contactsBlockConfirmTitle') : t('remove')}
    description={decision?.action === 'block' ? t('contactsBlockConfirmBody') : undefined}
    confirm={decision?.action === 'block' ? t('emailScreenerBlock') : t('remove')} focusCancel
    testid="email-screener-confirm" onConfirm={() => decideScreener(decision!.action, false, decision!.id)} onReview={reloadLocal}>
    {#snippet body()}<p class="break-all text-body">{decision?.sender}</p>{/snippet}
  </Confirm>
  <Confirm focusCancel testid="email-empty-confirm"
    bind:open={confirmEmptyTrash}
    title={t('emailEmptyTrashConfirmTitle')}
    description={t('emailEmptyTrashConfirmBody')}
    confirm={t('emailEmptyTrash')}
    tone="danger"
    onConfirm={doEmptyTrash}
    onReview={reloadLocal}
  />
  <Confirm
    focusCancel
    testid="email-batch-delete-confirm"
    bind:open={confirmBatchDelete}
    title={t('emailBatchDeleteConfirmTitle', { n: selection.count })}
    description={t('emailBatchDeleteConfirmBody')}
    confirm={t('remove')}
    tone="danger"
    onConfirm={() => runBatchScreener(selection.items.map(row => row.email_id), 'delete')}
    onReview={reloadLocal}
  />
  <Confirm
    focusCancel
    testid="email-pqmail-forget-key-confirm"
    bind:open={() => forgetPinAddress !== null, (open) => { if (!open) forgetPinAddress = null }}
    title={t('emailPqmailForgetKeyConfirmTitle')}
    description={t('emailPqmailForgetKeyConfirmBody', { address: forgetPinAddress ?? '' })}
    confirm={t('emailPqmailForgetKey')}
    tone="danger"
    onConfirm={doForgetPqmailPin}
    onReview={reloadLocal}
  />
{/if}
