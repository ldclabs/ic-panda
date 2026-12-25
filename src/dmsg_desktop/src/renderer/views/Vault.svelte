<script lang="ts">
  import { onMount, tick, untrack } from 'svelte'
  import { ContextMenu, DropdownMenu } from 'bits-ui'
  import { copyText } from '../components/clipboard'
  import Dialog from '../components/Dialog.svelte'
  import Icon from '../components/Icon.svelte'
  import Locked from '../components/page/Locked.svelte'
  import Notice from '../components/page/Notice.svelte'
  import Page from '../components/page/Page.svelte'
  import Empty from '../components/page/Empty.svelte'
  import Placeholder from '../components/Placeholder.svelte'
  import TabBar from '../components/page/TabBar.svelte'
  import PaneHandle from '../components/PaneHandle.svelte'
  import Select from '../components/Select.svelte'
  import TagInput from '../components/TagInput.svelte'
  import TargetMenu from '../components/TargetMenu.svelte'
  import { toast } from '../components/toast.svelte'
  import Tooltip from '../components/Tooltip.svelte'
  import { iconButtonClass, buttonClass, cn, menuContentClass, menuItemClass, modalOpen } from '../components/ui'
  import { arrive, land } from '../components/motion'
  import { t } from '../i18n/index.svelte'
  import { bridge, call, closed, errorText, onChange, single } from '../rpc'
  import { remember, remembered, rememberedPlain, rememberPlain } from '../view-memory'
  import { workflowText } from './secrets/workflow-text'
  import AgentAccess from './agents/AgentAccess.svelte'
  import Filters from './vault/Filters.svelte'
  import { focus } from './vault/focus.svelte'
  import { flushOnLeave } from '../checkpoint-writer'
  import { VaultCheckpoint } from './vault/checkpoint.svelte'
  import Inspector from './vault/Inspector.svelte'
  import NewItem from './vault/NewItem.svelte'
  import Row from './vault/Row.svelte'
  import type { NearbyVaultSelection } from './nearby'
  import {
    facets as count,
    findingsByItem,
    healthKey,
    inScope,
    isManaged,
    matches,
    otpField,
    sorted,
    sorts,
    summaryToEntry,
    typeLabel,
    types,
    valueOf,
    vaultWorkflows,
    workflowIcon,
    type Scope,
    type Sort,
    type Templates,
    type VaultSearchMeta
  } from './vault/vault'

  /**
   * The vault: filters, the list and the open item side by side, or the part
   * of what secrets are used for that the route names. New items, imports and
   * conflict copies open in dialogs; ⌘-click and Shift-click choose many items
   * to act on together. Files have their own library and items only name them.
   * Each change reaches the list through the daemon's `vault/changed`.
   */
  let { status, mod, route = '/vault', go, cancelTravel }: {
    status: any; mod: string; route?: string; go: (path: string) => void; cancelTravel: () => void
  } = $props()

  const SORT_KEY = 'dmsg.vault.sort'
  /** Rows rendered at first and added each time the list's end comes into view. */
  const PAGE = 200

  let entries = $state.raw<any[]>([])
  let trashed = $state.raw<any[]>([])
  let conflicts = $state.raw<any[]>([])
  let findings = $state.raw<any[]>([])
  let browseSupported: boolean | null = null
  const MAX_DETAIL_CACHE = 64
  const detailCache = new Map<string, any>()
  let loadedDetail = $state.raw<any>(null)
  let detailSeq = 0
  let templates = $state<Templates | null>(null)
  let scope = $state<Scope>(rememberedPlain<Scope>('vault.tag') ?? remembered<Scope>('vault.scope') ?? 'all')
  /** The tag whose Agent access is open. */
  let accessTag = $state<string | null>(null)
  let query = $state('')
  let sort = $state<Sort>(readSort())
  let searchSortOverride = $state<Sort | 'relevance'>('relevance')
  let searchResult = $state<{ key: string; hits: Map<string, VaultSearchMeta> } | null>(null)
  let searchSeq = 0
  let searchVersion = $state(0)
  let selected = $state<string | null>(remembered('vault.selected') ?? null)
  let editing = $state(false)
  let dirty = $state(false)
  let leaving = $state<(() => void) | null>(null)
  let keepEditButton = $state<HTMLButtonElement | null>(null)
  let lastEditField: HTMLElement | null = null
  let savingEdit = $state(false)
  let trashing = $state(false)
  let error = $state('')
  let loaded = $state(false)
  let trashLoaded = $state(false)
  let trashError = $state('')
  let templateError = $state('')
  let healthStatus = $state<'loading' | 'ready' | 'error'>('loading')
  let creating = $state(false)
  let importing = $state(false)
  let backingUp = $state(false)
  let comparing = $state(false)
  let nearby = $state<{ mode: 'receive' } | { mode: 'send-vault'; selection: NearbyVaultSelection } | null>(null)
  let compareFrom = $state(0)
  let chosen = $state<Set<string>>(new Set())
  let limit = $state(PAGE)
  let sentinel = $state<HTMLElement | null>(null)
  /** Where Shift+arrow has extended the choice to. */
  let cursor = $state<string | null>(null)
  let tagging = $state<'add' | 'remove' | null>(null)
  let applyingTags = $state(false)
  let batchTags = $state<string[]>([])
  let generation = 0
  let alive = true
  let contentKey = ''
  let checkedKey = ''
  let search = $state<HTMLInputElement | null>(null)
  let list = $state<HTMLElement | null>(null)

  const unlocked = $derived(status?.state === 'unlocked')
  let checkpoint = $state<VaultCheckpoint>()
  onMount(() => flushOnLeave(() => checkpoint?.writer))

  async function newItem() {
    const at = generation
    try {
      if (checkpoint && !await checkpoint.open(null)) return
      if (valid(at)) creating = true
    } catch (e) { if (valid(at)) toast(() => errorText(e)) }
  }
  let restoreAttempt = $state(0)
  const sessionKey = $derived(`${status?.account ?? ''}:${status?.state ?? ''}:${status?.session ?? ''}`)
  const trash = $derived(scope === 'trash')
  const facets = $derived(count(entries))
  const conflicted = $derived(new Set(conflicts.map((c) => c.copy.id)))
  const issues = $derived(findingsByItem(findings))
  const flagged = $derived(new Set(issues.keys()))
  const trimmedQuery = $derived(query.trim())
  const searchKey = $derived(trimmedQuery ? `${sessionKey}:${trash}:${scope}:${searchSortOverride}:${trimmedQuery}` : '')
  const activeHits = $derived(searchResult && searchResult.key === searchKey ? searchResult.hits : null)
  let previousShown: any[] = []
  const shown = $derived.by(() => {
    const base = trash ? trashed : entries
    if (trimmedQuery) {
      if (activeHits) {
        const matched = base.filter((entry) => (editing && entry.id === selected) || (activeHits.has(entry.id) && (scope !== 'health' || flagged.has(entry.id))))
        const next =
          searchSortOverride === 'relevance'
            ? matched.sort((a, b) => (activeHits.get(a.id)?.rank ?? 1e9) - (activeHits.get(b.id)?.rank ?? 1e9))
            : sorted(matched, searchSortOverride, trash)
        previousShown = next
        return next
      }
      // Keep the current list steady while the debounced daemon browse runs; only fall back to
      // synchronous client scan on mock daemons that do not implement `vault/browse`.
      if (browseSupported !== false) return previousShown
      const fallback = sorted(
        base.filter((entry) => (editing && entry.id === selected) || (inScope(entry, scope, flagged) && matches(entry.item, query))),
        sort,
        trash
      )
      previousShown = fallback
      return fallback
    }
    const next = sorted(
      base.filter((entry) => (editing && entry.id === selected) || inScope(entry, scope, flagged)),
      sort,
      trash
    )
    previousShown = next
    return next
  })
  const listed = $derived(shown.slice(0, limit))
  const selectedRow = $derived(shown.find((entry) => entry.id === selected) ?? null)
  const current = $derived.by(() => {
    if (!selectedRow) return null
    if (!selectedRow.summaryOnly) return selectedRow
    if (loadedDetail && loadedDetail.id === selectedRow.id && loadedDetail.revision === selectedRow.revision) return loadedDetail
    return detailCache.get(`${selectedRow.id}:${selectedRow.revision}`) ?? null
  })
  const nearbyVaultEntry = $derived.by(() => {
    const active = nearby
    if (active?.mode !== 'send-vault') return null
    const id = active.selection.item_id
    if (loadedDetail?.id === id) return loadedDetail
    return entries.find((e) => e.id === id)
  })
  const nearbyVaultConflict = $derived(
    nearby?.mode === 'send-vault' ? conflicted.has(nearby.selection.item_id) : false
  )
  const workflows = $derived(vaultWorkflows(status?.account_kind === 'local'))
  const workflow = $derived.by(() => {
    const part = route.split('?')[0].split('/')[2]
    return workflows.includes(part) ? part : null
  })
  /** The part of credential use opened last, where the filters' entry returns. */
  let lastWorkflow = $state<string | null>(null)
  $effect(() => {
    if (workflow) lastWorkflow = workflow
  })
  /** What the actions on many reach: dMsg's own items stay out of them. */
  const picked = $derived(shown.filter((e) => chosen.has(e.id) && !isManaged(e.item)).map((e) => e.id))
  const focusRow = $derived(picked.length > 1 ? (cursor && chosen.has(cursor) ? cursor : picked[0]) : selected)
  const scopes = $derived([
    { value: 'all', label: t('allItems') },
    { value: 'starred', label: t('starred') },
    { value: 'health', label: t('securityCheck') },
    ...types.filter((type) => facets.types[type]).map((type) => ({ value: `type:${type}`, label: t(typeLabel[type]) })),
    ...facets.tags.map(([tag]) => ({ value: `tag:${tag}`, label: `#${tag}` })),
    ...workflows.map((name) => ({ value: `workflow:${name}`, label: workflowText(name) })),
    { value: 'trash', label: t('trash') }
  ])

  function readSort(): Sort {
    try {
      const kept = localStorage.getItem(SORT_KEY)
      if (kept && sorts.some((s) => s.value === kept)) return kept as Sort
    } catch {
      /* none kept */
    }
    return 'updated'
  }

  function setSort(next: Sort) {
    sort = next
    try {
      localStorage.setItem(SORT_KEY, next)
    } catch {
      /* kept for this window only */
    }
  }

  const valid = (at: number) => alive && at === generation && unlocked

  // Security checks depend on content and the day, not sync ACKs. They
  // never delay the list or the selection of a newly saved item.
  const checkHealth = single(async () => {
    const at = generation
    const key = contentKey
    if (!valid(at) || !key || key === checkedKey) return
    healthStatus = 'loading'
    try {
      const next = await call('vault/health')
      if (valid(at) && key === contentKey) {
        findings = next
        checkedKey = key
        healthStatus = 'ready'
      }
    } catch (e) {
      if (valid(at) && key === contentKey) {
        healthStatus = 'error'
        if (!closed(e, status)) toast(() => errorText(e))
      }
    }
  })

  const loadConflicts = single(async () => {
    const at = generation
    if (!valid(at)) return
    try {
      const next = await call('vault/conflicts')
      if (valid(at)) conflicts = next
    } catch (e) {
      if (valid(at) && !closed(e, status)) toast(() => errorText(e))
    }
  })

  async function fetchVaultEntries(inTrash: boolean): Promise<any[]> {
    if (browseSupported !== false) {
      const browsed = await call<{ items?: any[] } | null>('vault/browse', {
        trash: inTrash,
        sort: 'updated',
        offset: 0,
        limit: 10_000
      }).catch((e) => {
        if (closed(e, status)) throw e
        return null
      })
      if (browsed && Array.isArray(browsed.items)) {
        browseSupported = true
        return browsed.items.map(summaryToEntry)
      }
      browseSupported = false
    }
    return call('vault/list', inTrash ? { trash: true } : undefined)
  }

  function rememberDetail(full: any) {
    if (!full?.id || !full?.revision) return
    const key = `${full.id}:${full.revision}`
    detailCache.delete(key)
    detailCache.set(key, full)
    while (detailCache.size > MAX_DETAIL_CACHE) {
      const oldest = detailCache.keys().next().value
      if (!oldest) break
      detailCache.delete(oldest)
    }
    loadedDetail = full
  }

  const loadTrash = single(async () => {
    const at = generation
    if (!valid(at) || !trash) return
    try {
      const next = await fetchVaultEntries(true)
      if (valid(at)) {
        trashed = next
        searchVersion += 1
        trashLoaded = true
        trashError = ''
      }
    } catch (e) {
      if (valid(at) && !closed(e, status)) trashError = errorText(e)
    }
  })

  const reload = single(async () => {
    const at = generation
    if (!valid(at)) return
    try {
      const next = await fetchVaultEntries(false)
      if (!valid(at)) return
      entries = next
      searchVersion += 1
      loaded = true
      error = ''
      contentKey = healthKey(entries)
      void checkHealth()
      void loadConflicts()
      void loadTrash()
    } catch (e) {
      if (!valid(at)) return
      error = closed(e, status) ? 'LOCKED' : errorText(e)
      if (error === 'LOCKED') entries = trashed = conflicts = findings = []
      loaded = true
    }
  })

  // Neither an old read nor a saved selection crosses a lock/account switch.
  $effect(() => {
    void sessionKey
    void restoreAttempt
    untrack(() => {
      generation += 1
      entries = trashed = conflicts = findings = []
      previousShown = []
      detailCache.clear()
      loadedDetail = null
      detailSeq += 1
      contentKey = checkedKey = ''
      editing = dirty = savingEdit = trashing = applyingTags = creating = importing = backingUp = comparing = false
      nearby = null
      chosen = new Set()
      lastEditField = null
      leaving = tagging = accessTag = null
      loaded = false
      trashLoaded = false
      trashError = ''
      healthStatus = 'loading'
      error = unlocked ? '' : 'LOCKED'
      checkpoint = undefined
      if (unlocked && status?.draft_checkpoints) {
        const at = generation
        const editor = new VaultCheckpoint(status.session)
        void editor.restore().then(async draft => {
          if (!valid(at)) return
          checkpoint = editor
          await reload()
          if (!valid(at) || !draft) return
          if (draft.item_id) {
            if (!entries.some(row => row.id === draft.item_id && !isManaged(row.item))) return
            scope = 'all'
            query = ''
            selected = draft.item_id
            editing = true
          } else creating = true
        }).catch(e => { if (valid(at)) { error = errorText(e); loaded = true } })
      } else if (unlocked) void reload()
    })
  })

  // Clear cached search hits across lock/account changes and re-run vault/browse when searching.
  $effect(() => {
    const q = trimmedQuery
    const key = searchKey
    const at = generation
    void searchVersion
    if (!q || !unlocked || browseSupported === false) {
      searchResult = null
      if (!q) searchSortOverride = 'relevance'
      return
    }
    const req = ++searchSeq
    const currentTrash = trash
    const currentScope = scope
    const currentSort = searchSortOverride
    let cancelled = false
    const timer = setTimeout(async () => {
      try {
        const res = await call<{ items: any[] } | null>('vault/browse', {
          trash: currentTrash,
          query: q,
          kind: currentScope.startsWith('type:') ? currentScope.slice(5) : null,
          favorites: currentScope === 'starred',
          tag: currentScope.startsWith('tag:') ? currentScope.slice(4) : null,
          sort: currentSort,
          offset: 0,
          // Every match: the list below shows only the items this page ranks.
          limit: 10_000
        })
        if (cancelled || !valid(at) || req !== searchSeq) return
        if (!res || !Array.isArray(res.items)) {
          browseSupported = false
          searchResult = null
          return
        }
        browseSupported = true
        const hits = new Map<string, VaultSearchMeta>()
        for (let i = 0; i < res.items.length; i++) {
          const item = res.items[i]
          hits.set(item.id, {
            rank: i,
            titleSpans: item.titleSpans,
            subtitleSpans: item.subtitleSpans,
            matchField: item.matchField,
            matchValue: item.matchValue
          })
        }
        searchResult = { key, hits }
      } catch {
        // Fallback to local matches() if daemon browse fails transiently.
      }
    }, 60)
    return () => {
      cancelled = true
      clearTimeout(timer)
    }
  })

  // Load full item detail on demand when the selected list row holds only a lightweight summary.
  $effect(() => {
    const row = selectedRow
    const at = generation
    if (!row || !unlocked || !row.summaryOnly) return
    const key = `${row.id}:${row.revision}`
    const cached = detailCache.get(key)
    if (cached) {
      loadedDetail = cached
      return
    }
    const req = ++detailSeq
    void call('vault/show', { id: row.id })
      .then((full: any) => {
        if (valid(at) && req === detailSeq && full?.id === row.id) rememberDetail(full)
      })
      .catch((e) => {
        if (valid(at) && req === detailSeq && !closed(e, status)) toast(() => errorText(e))
      })
  })

  // Also ensure nearby share vault sends fetch full entry if summary-only.
  $effect(() => {
    const active = nearby
    const at = generation
    if (!unlocked || active?.mode !== 'send-vault') return
    const id = active.selection.item_id
    const row = entries.find((e) => e.id === id)
    if (!row?.summaryOnly || loadedDetail?.id === id) return
    void call('vault/show', { id }).then((full: any) => {
      if (valid(at) && full?.id === id) rememberDetail(full)
    }).catch(() => {})
  })

  // A filter that no longer has items falls back to everything.
  $effect(() => {
    if (loaded && (scope.startsWith('tag:') || scope.startsWith('type:')))
      if (!scopes.some((option) => option.value === scope)) scope = 'all'
  })

  // The trash is read when it is opened.
  $effect(() => {
    if (trash) void loadTrash()
  })

  $effect(() => {
    const tagged = scope.startsWith('tag:')
    rememberPlain('vault.tag', tagged ? scope : null)
    if (!tagged) remember('vault.scope', scope)
    remember('vault.selected', selected)
  })

  $effect(() => { if (!tagging) batchTags = [] })

  // Another filter or search starts over, at the top of its rows and with nothing chosen.
  $effect(() => {
    void scope
    void query
    void sort
    limit = PAGE
    chosen = new Set()
    cursor = null
    untrack(() => list?.scrollTo({ top: 0 }))
  })

  // The open item is always among the rows, however far down it lies.
  $effect(() => {
    const at = selected ? shown.findIndex((entry) => entry.id === selected) : -1
    if (at >= limit) limit = at + PAGE
  })

  // More rows once the list's end comes into view.
  $effect(() => {
    if (!sentinel || !list) return
    const observer = new IntersectionObserver((seen) => seen.some((e) => e.isIntersecting) && (limit += PAGE), { root: list })
    observer.observe(sentinel)
    return () => observer.disconnect()
  })

  // Keep an item open: the first one when the open one left the list.
  $effect(() => {
    if (!selectedRow && shown.length && !editing) selected = shown[0].id
  })

  // An item that changed under an edit's form, or a lock, ends nothing: the save names its version.
  $effect(() => {
    if (!unlocked) editing = false
  })

  // The command palette opens an item here.
  $effect(() => {
    const id = focus.id
    if (!id || !loaded) return
    focus.id = null
    finishEditing(() => {
      scope = 'all'; query = ''; selected = id
      void tick().then(() => { if (selected === id) land(list, id) })
    })
  })

  function finishEditing(next: () => void) {
    if (savingEdit) return
    if (editing && dirty) {
      const active = document.activeElement
      lastEditField = active instanceof HTMLElement && active.closest('[data-testid="vault-inspector"]') ? active : null
      leaving = next
      return
    }
    if (editing && checkpoint?.draft) {
      leaving = next
      void leave()
      return
    }
    editing = false
    next()
  }

  function select(id: string, move = false) {
    const open = () => {
      selected = id
      if (move) void tick().then(() => list?.querySelector<HTMLElement>(`[data-id="${id}"]`)?.focus())
    }
    if (id === selected) open()
    else finishEditing(open)
  }

  async function leave() {
    try { await checkpoint?.discard() }
    catch (e) { toast(() => errorText(e)); return }
    const next = leaving
    leaving = null
    editing = false
    dirty = false
    next?.()
  }

  function keepEditing() {
    leaving = null
    cancelTravel()
  }

  function range(from: string, to: string): string[] {
    const ids = shown.map((entry) => entry.id)
    const [a, b] = [ids.indexOf(from), ids.indexOf(to)].sort((x, y) => x - y)
    return a < 0 ? [to] : ids.slice(a, b + 1)
  }

  function choose(ids: Iterable<string>) {
    const allowed = new Set(shown.filter(entry => !isManaged(entry.item)).map(entry => entry.id))
    const next = [...ids].filter(id => allowed.has(id))
    if (next.length === 1) selected = next[0]
    chosen = next.length > 1 ? new Set(next) : new Set()
  }

  /** A click opens the item; ⌘ adds it to what is chosen and Shift chooses up to it. */
  function onRowClick(entry: any, event: MouseEvent) {
    if (!editing && !trash && unlocked && selected && !isManaged(entry.item) && (event.metaKey || event.ctrlKey)) {
      const next = new Set(chosen.size ? chosen : [selected])
      if (next.has(entry.id)) next.delete(entry.id)
      else next.add(entry.id)
      choose(next)
    } else if (!editing && !trash && unlocked && selected && event.shiftKey) {
      choose(range(selected, entry.id))
    } else {
      chosen = new Set()
      cursor = null
      void select(entry.id)
    }
  }

  /** The row under a right-click: one outside what is chosen becomes the open item. */
  function rowAt(element: Element) {
    const id = element.closest('[data-id]')?.getAttribute('data-id')
    const entry = id ? shown.find((e) => e.id === id) : null
    if (!entry || editing) return null
    if (!chosen.has(entry.id)) {
      chosen = new Set()
      void select(entry.id)
    }
    return unlocked && !isManaged(entry.item) ? entry : null
  }

  function onListKey(event: KeyboardEvent) {
    const held = mod === '⌘' ? event.metaKey : event.ctrlKey
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault()
      const step = event.key === 'ArrowDown' ? 1 : -1
      const from = event.shiftKey ? (cursor ?? selected) : selected
      const at = shown.findIndex((entry) => entry.id === from)
      const next = shown[Math.max(0, Math.min(shown.length - 1, at + step))]
      if (!next) return
      if (event.shiftKey && selected && !trash && unlocked && !editing) {
        if (shown.indexOf(next) >= limit) limit = shown.indexOf(next) + PAGE
        cursor = next.id
        choose(range(selected, next.id))
        void tick().then(() => list?.querySelector<HTMLElement>(`[data-id="${next.id}"]`)?.focus())
      } else {
        chosen = new Set()
        cursor = null
        void select(next.id, true)
      }
    } else if (trash || !unlocked || editing) {
      return
    } else if (event.key === 'a' && held) {
      event.preventDefault()
      choose(shown.map(e => e.id))
    } else if (event.key === 'Delete' || (event.key === 'Backspace' && held)) {
      event.preventDefault()
      if (chosen.size) {
        if (picked.length) void trashChosen()
      } else if (selectedRow && !isManaged(selectedRow.item)) void discard(selectedRow)
    } else if (event.key === 'Enter' && selectedRow) {
      event.preventDefault()
      document.querySelector<HTMLElement>('[data-testid="vault-inspector"] button')?.focus()
    } else if (event.key === 'Escape' && chosen.size) {
      event.stopPropagation()
      chosen = new Set()
      cursor = null
    }
  }

  function pickScope(next: string) {
    if (next === scope && !workflow) return
    finishEditing(() => {
      if (next.startsWith('workflow:')) return go(`/vault/${next.slice('workflow:'.length)}`)
      scope = next as Scope
      if (workflow) go('/vault')
    })
  }

  const openApproval = (id: string) => bridge(() => window.dmsg.openApproval(id)).catch((e) => toast(() => errorText(e)))

  function onSearchKey(event: KeyboardEvent) {
    if (event.isComposing) return
    if (event.key === 'ArrowDown' && shown.length) {
      event.preventDefault()
      void select(selectedRow?.id ?? shown[0].id, true)
    } else if (event.key === 'Escape' && query) {
      event.stopPropagation()
      query = ''
    }
  }

  async function copyField(field: string | undefined) {
    if (!current || !field || !valueOf(current.item, field)) return
    try {
      const { clear_after_ms } = await bridge<{ clear_after_ms: number }>(() => window.dmsg.copySecret(current.id, field, null))
      toast((seconds) => t('copied', { seconds }), { ms: clear_after_ms, countdown: true, testid: 'secret-copied' })
    } catch (e) {
      toast(() => errorText(e))
    }
  }

  /**
   * ⌘N opens a new item, ⌘F the search; ⌘⇧C copies the open item's
   * secret, ⌘⇧U its user name and ⌘⇧O its one-time code (Ctrl elsewhere).
   */
  function onKey(event: KeyboardEvent) {
    if (event.isComposing || event.defaultPrevented || modalOpen()) return
    const held = mod === '⌘' ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey
    if (!held || event.altKey || creating || comparing || importing) return
    const key = event.key.toLowerCase()
    if (event.shiftKey) {
      if (!unlocked || !current || isManaged(current.item) || trash || editing || workflow || picked.length > 1) return
      if (key === 'c') {
        event.preventDefault()
        const primary = templates?.[current.item.type]?.secret
        const secret = primary && valueOf(current.item, primary) ? primary : current.item.fields.find((f: any) => f.type === 'concealed' && f.value)?.id
        void copyField(secret)
      } else if (key === 'u') {
        event.preventDefault()
        const name = valueOf(current.item, 'username')
        if (name) void copyText(name)
      } else if (key === 'o') {
        event.preventDefault()
        void copyField(otpField(current.item)?.id)
      }
      return
    }
    if (key === 'n' && unlocked && (!status.draft_checkpoints || checkpoint)) {
      event.preventDefault()
      finishEditing(() => { if (trash) scope = 'all'; void newItem() })
    } else if (key === 'f' && search && !workflow) {
      event.preventDefault()
      search?.focus()
      search?.select()
    }
  }

  async function act(work: () => Promise<unknown>, done?: string) {
    try {
      await work()
      if (done) toast(() => done)
    } catch (e) {
      toast(() => errorText(e))
    }
  }

  const star = (entry: any) => act(() => call('vault/edit', { id: entry.id, base: entry.revision, changes: { favorite: !entry.item.favorite } }))
  function moveToTrash(ids: string[]) {
    if (!ids.length || trashing) return
    const at = generation
    trashing = true
    return act(async () => {
      await call('vault/delete', ids.length === 1 ? { id: ids[0] } : { ids })
      if (!valid(at)) return
      chosen = new Set()
      toast(() => t('movedToTrash'), { ms: 6500, testid: 'vault-trashed', action: { label: t('undo'), run: () => {
        if (valid(at)) void act(async () => {
          for (const id of ids) { if (!valid(at)) return; await call('vault/restore', { id }) }
          if (valid(at)) toast(() => t('restored'))
        })
      } } })
    }).finally(() => { if (valid(at)) trashing = false })
  }
  const discard = (entry: any) => trash ? act(() => call('vault/restore', { id: entry.id }), t('restored')) : moveToTrash([entry.id])
  const duplicate = (entry: any) =>
    act(async () => {
      const copy: any = await call('vault/duplicate', { id: entry.id, title: t('copyTitle', { title: entry.item.title }) })
      await saved(copy.id)
    }, t('duplicated'))

  const trashChosen = () => moveToTrash([...picked])
  function retag() {
    if (!tagging || !batchTags.length || applyingTags) return
    const at = generation
    applyingTags = true
    return act(async () => {
      await call('vault/tags', { ids: picked, [tagging === 'add' ? 'add' : 'remove']: batchTags })
      if (!valid(at)) return
      tagging = null
      toast(() => t('saved'))
    }).finally(() => { if (valid(at)) applyingTags = false })
  }

  /** A new item opens once the list holds it. */
  async function saved(id: string) {
    const at = generation
    await reload()
    if (!valid(at)) return
    editing = false
    if (!shown.some(entry => entry.id === id)) {
      scope = 'all'
      query = ''
    }
    chosen = new Set()
    selected = id
    if (workflow) go('/vault')
  }

  function compare(id?: string) {
    compareFrom = Math.max(0, id ? conflicts.findIndex((c) => c.copy.id === id) : 0)
    comparing = true
  }

  function loadTemplates() {
    templateError = ''
    return call('vault/templates').then((answer: any) => {
      if (alive) templates = answer.templates
    }).catch((e) => {
      if (alive) templateError = errorText(e)
    })
  }

  onMount(() => {
    void loadTemplates()
    const navigate = (event: NavigateEvent) => {
      if (!event.hashChange || !event.cancelable || !editing || !dirty && !savingEdit) return
      event.preventDefault()
      if (savingEdit) { cancelTravel(); return }
      const { key, url } = event.destination
      finishEditing(() => {
        if (event.navigationType === 'traverse' && key) void window.navigation.traverseTo(key)
        else go(new URL(url).hash.slice(1))
      })
    }
    window.navigation?.addEventListener('navigate', navigate)
    const off = onChange(['vault/changed', 'session/changed', 'sync/changed'], reload)
    return () => {
      alive = false
      generation += 1
      window.navigation?.removeEventListener('navigate', navigate)
      off()
    }
  })
</script>

<svelte:window onkeydown={onKey} />

{#snippet rowMenu(entry: any)}
  {#if trash}
    <ContextMenu.Item class={menuItemClass} onSelect={() => discard(entry)}>
      <span class="flex items-center gap-2"><Icon name="restore" class="text-faint" />{t('restore')}</span>
    </ContextMenu.Item>
  {:else if picked.length > 1 && chosen.has(entry.id)}
    <ContextMenu.Item class={menuItemClass} onSelect={() => (tagging = 'add')}>
      <span class="flex items-center gap-2"><Icon name="tag" class="text-faint" />{t('addTags')}</span>
    </ContextMenu.Item>
    <ContextMenu.Item class={menuItemClass} onSelect={() => (tagging = 'remove')}>
      <span class="flex items-center gap-2"><Icon name="tag" class="text-faint" />{t('removeTags')}</span>
    </ContextMenu.Item>
    <ContextMenu.Separator class="my-1 h-px bg-line" />
    <ContextMenu.Item class={cn(menuItemClass, 'text-danger')} onSelect={trashChosen}>
      <span class="flex items-center gap-2"><Icon name="trash" />{t('moveToTrash')}</span>
    </ContextMenu.Item>
  {:else}
    <ContextMenu.Item class={menuItemClass} onSelect={() => star(entry)}>
      <span class="flex items-center gap-2"><Icon name={entry.item.favorite ? 'starred' : 'star'} class="text-faint" />{entry.item.favorite ? t('unstar') : t('star')}</span>
    </ContextMenu.Item>
    <ContextMenu.Item class={menuItemClass} onSelect={() => duplicate(entry)}>
      <span class="flex items-center gap-2"><Icon name="duplicate" class="text-faint" />{t('duplicate')}</span>
    </ContextMenu.Item>
    <ContextMenu.Item class={menuItemClass} disabled={conflicted.has(entry.id)} onSelect={() => finishEditing(() => go(`/vault/sharing?item=${entry.id}&mode=nearby`))} data-testid="vault-row-nearby-share">
      <span class="flex items-center gap-2"><Icon name="transfer" class="text-faint" />{t('nearbyShare')}</span>
    </ContextMenu.Item>
    {#if status?.account_kind !== 'local'}
      <ContextMenu.Item class={menuItemClass} disabled={conflicted.has(entry.id)} onSelect={() => finishEditing(() => go(`/vault/sharing?item=${entry.id}`))} data-testid="vault-row-share">
        <span class="flex items-center gap-2"><Icon name="send" class="text-faint" />{t('share')}</span>
      </ContextMenu.Item>
    {/if}
    <ContextMenu.Separator class="my-1 h-px bg-line" />
    <ContextMenu.Item class={cn(menuItemClass, 'text-danger')} onSelect={() => discard(entry)}>
      <span class="flex items-center gap-2"><Icon name="trash" />{t('moveToTrash')}</span>
    </ContextMenu.Item>
  {/if}
{/snippet}

<div class="@container relative flex h-full min-h-0" data-testid="vault">
  {#if error === 'LOCKED'}
    <Locked {status} testid="vault-locked" />
  {:else if status?.draft_checkpoints && !checkpoint}
    {#if error}
      <Notice tone="danger">{error}
        {#snippet action()}<button class={buttonClass('subtle','sm')} onclick={() => restoreAttempt++}>{t('retry')}</button>{/snippet}
      </Notice>
    {:else}<span role="status" class="p-4 text-body text-muted">{t('loading')}</span>{/if}
  {:else}
    <aside class="hidden w-[184px] shrink-0 flex-col border-e border-line bg-paper-dim @min-[860px]:flex">
      <Filters {workflows} {scope} {workflow} onScope={pickScope} onWorkflow={() => pickScope('workflow:' + (lastWorkflow && workflows.includes(lastWorkflow) ? lastWorkflow : workflows[0]))} {facets} flagged={flagged.size} onAccess={status?.account_kind === 'local' ? undefined : (tag) => (accessTag = tag)} onNearbyReceive={unlocked ? () => finishEditing(() => { nearby = { mode: 'receive' } }) : undefined} />
    </aside>

    {#if workflow}
      <div class="flex min-w-0 flex-1 flex-col">
        <div class="border-b border-line p-3 @min-[860px]:hidden">
          <Select bind:value={() => `workflow:${workflow}`, pickScope} options={scopes} label={t('vaultFilters')} testid="vault-scope" />
        </div>
        <div class="hidden @min-[860px]:block">
          <TabBar value={workflow} items={workflows.map((name) => ({ value: name, label: workflowText(name), icon: workflowIcon[name] }))} label={t('secretUses')} testid="workflow-tab" onPick={(name) => pickScope('workflow:' + name)} />
        </div>
        <div class="min-h-0 flex-1">
          {#if unlocked}
            {#key sessionKey}<Page>{#await import('./secrets/Workflows.svelte') then { default: Workflows }}<Workflows open={openApproval} tab={workflow} {route} {go} account={status.account} standalone={status?.account_kind === 'local'} onNearbyReceive={() => finishEditing(() => { nearby = { mode: 'receive' } })} onNearbySend={(selection) => { nearby = { mode: 'send-vault', selection } }} />{/await}</Page>{/key}
          {:else}<Locked {status} testid="vault-locked" />{/if}
        </div>
      </div>
    {:else}
    <section class="relative flex w-[var(--pane,264px)] shrink-0 flex-col border-e border-line @min-[860px]:w-[var(--pane,296px)]">
      <div class="grid min-w-0 grid-cols-1 gap-2 p-3 pb-2">
        <div class="flex items-center gap-1.5">
          <label class="relative min-w-0 flex-1">
            <Icon name="search" class="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-faint" />
            <input
              bind:this={search}
              bind:value={query}
              type="search"
              class="ps-8"
              placeholder={t('searchItems', { n: trash ? trashed.length : facets.all })}
              aria-label={t('search')}
              onkeydown={onSearchKey}
              data-testid="vault-search"
            />
          </label>
          {#if unlocked}
            <Tooltip content={t('nearbyReceive')}>
              {#snippet children(props)}
                <button {...props} class={iconButtonClass('ghost', 'md')} aria-label={t('nearbyReceive')} onclick={() => finishEditing(() => { nearby = { mode: 'receive' } })} data-testid="vault-nearby-receive">
                  <Icon name="pair" />
                </button>
              {/snippet}
            </Tooltip>
          {/if}
          {#if unlocked && !trash}
            <Tooltip content={`${t('add')} · ${mod}N`}>
              {#snippet children(props)}
                <button {...props} class={iconButtonClass('primary', 'md')} aria-label={t('add')} onclick={() => finishEditing(newItem)} data-testid="vault-new">
                  <Icon name="add" />
                </button>
              {/snippet}
            </Tooltip>
          {/if}
        </div>
        <div class="flex items-center gap-1.5">
          <Select bind:value={() => scope, pickScope} options={scopes} label={t('vaultFilters')} class="min-w-0 flex-1 @min-[860px]:hidden" testid="vault-scope" />
          {#if !trash}
            <Select
              bind:value={() => (trimmedQuery ? searchSortOverride : sort), (next) => {
                if (trimmedQuery) searchSortOverride = next as Sort | 'relevance'
                else setSort(next as Sort)
              }}
              options={[
                ...(trimmedQuery ? [{ value: 'relevance', label: t('sortRelevance') }] : []),
                ...sorts.map((s) => ({ value: s.value, label: t(s.label) }))
              ]}
              label={t('sortBy')}
              class="min-w-0 flex-1"
              testid="vault-sort"
            />
          {/if}
          {#if unlocked && !trash}
            <DropdownMenu.Root>
              <DropdownMenu.Trigger class={iconButtonClass('ghost','md')} aria-label={t('vaultToolsLabel')} title={t('vaultToolsLabel')} data-testid="vault-tools-menu"><Icon name="more"/></DropdownMenu.Trigger>
              <DropdownMenu.Portal><DropdownMenu.Content class={menuContentClass} align="end">
                <DropdownMenu.Item class={menuItemClass} onSelect={() => finishEditing(() => { nearby = { mode: 'receive' } })} data-testid="vault-tools-nearby-receive">
                  <span class="flex items-center gap-2"><Icon name="pair" class="text-faint" />{t('nearbyReceive')}</span>
                </DropdownMenu.Item>
                <DropdownMenu.Separator class="my-1 h-px bg-line" />
                <DropdownMenu.Item class={menuItemClass} onSelect={()=>backingUp=true} data-testid="vault-backup-open">{t('vaultBackupTitle')}</DropdownMenu.Item>
                <DropdownMenu.Item class={menuItemClass} onSelect={()=>importing=true} data-testid="vault-import-open">{t('importTitle')}</DropdownMenu.Item>
              </DropdownMenu.Content></DropdownMenu.Portal>
            </DropdownMenu.Root>
          {/if}
        </div>
      </div>

      {#if conflicts.length && !trash}
        <div class="mx-3 mb-2 flex items-center gap-2 rounded-xl border border-warn/35 bg-warn-pale px-2.5 py-2 text-callout text-ink-2" data-testid="vault-conflicts">
          <Icon name="conflict" class="shrink-0 text-warn" />
          <span class="min-w-0 flex-1">{t('conflictBanner', { n: conflicts.length })}</span>
          <button class={buttonClass('subtle', 'xs')} onclick={() => compare()} data-testid="vault-conflicts-review">{t('review')}</button>
        </div>
      {/if}

      <TargetMenu find={rowAt} resolve={(entry) => editing ? null : shown.find((e) => e.id === entry.id) ?? null} testid="vault-row-menu">
        {#snippet menu(entry)}{@render rowMenu(entry)}{/snippet}
      <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
      <ul data-list bind:this={list} class="min-h-0 flex-1 overflow-y-auto px-2 pb-24" aria-label={t('vault')} onkeydown={onListKey} data-testid="vault-list">
        {#if (trash ? trashError : error) || scope === 'health' && healthStatus === 'error'}
          <li class="py-2"><Notice tone="warn" testid="vault-list-error">
            <p>{(trash ? trashError : error) || t('loadFailed')}</p>
            <button class={buttonClass('subtle', 'xs', 'mt-2')} onclick={() => trash ? loadTrash() : error ? reload() : checkHealth()}>{t('retry')}</button>
          </Notice></li>
        {/if}
        {#each listed as entry (entry.id)}
          <Row
            {entry}
            selected={entry.id === selected && picked.length < 2}
            focusable={entry.id === focusRow}
            multi={picked.length > 1}
            conflict={conflicted.has(entry.id)}
            flagged={flagged.has(entry.id)}
            {trash}
            chosen={chosen.has(entry.id)}
            searchMeta={activeHits?.get(entry.id)}
            onClick={(event) => onRowClick(entry, event)}
          />
        {:else}
          {#if !(trash ? trashError : error) && !(scope === 'health' && healthStatus === 'error')}
          {#if loaded && (!trash || trashLoaded)}
            <li class="grid justify-items-center gap-2 px-4 py-10 text-center" data-testid="vault-empty">
              {#if status?.account_kind !== 'local' && status?.sync_initialized === false && unlocked && !trash}
                <Icon name="sync" class="text-faint" />
                <b class="text-body font-semibold" data-testid="vault-initial-sync">{t(status?.syncing ? 'syncInitial' : 'syncInitialWaiting')}</b>
                <p class="text-callout text-muted">{t('syncInitialHint')}</p>
              {:else if query}
                <p class="text-body text-muted [overflow-wrap:anywhere]">{t('noMatch', { query })}</p>
                <button class={buttonClass('secondary', 'sm')} onclick={() => { query = ''; search?.focus() }}>{t('clearSearch')}</button>
              {:else if trash}
                <p class="text-body text-muted">{t('emptyTrash')}</p>
              {:else if scope === 'health'}
                <p class="text-body text-muted">{t(healthStatus === 'ready' ? 'healthClear' : healthStatus === 'error' ? 'error' : 'loading')}</p>
              {:else if scope === 'all'}
                <Empty icon="vault" title={t('emptyVault')} description={status?.account_kind !== 'local' ? t('emptyVaultHint') : undefined} class="py-2">
                  {#snippet actions()}
                    {#if unlocked}
                      <button class={buttonClass('primary', 'sm')} onclick={newItem}>{t('add')}</button>
                      <button class={buttonClass('secondary', 'sm')} onclick={() => (backingUp = true)}>{t('vaultBackupImport')}</button>
                      <button class={buttonClass('secondary', 'sm')} onclick={() => (importing = true)}><Icon name="import" />{t('importTitle')}</button>
                    {/if}
                  {/snippet}
                </Empty>
              {:else}
                <p class="text-body text-muted">{t('noItems')}</p>
              {/if}
            </li>
          {:else}
            <Placeholder testid="vault-loading" />
          {/if}
          {/if}
        {/each}
        {#if listed.length < shown.length}<li bind:this={sentinel} class="h-px" aria-hidden="true"></li>{/if}
      </ul>
      </TargetMenu>

      {#if picked.length > 1}
        <div class="absolute inset-x-2 bottom-2 grid gap-1.5 rounded-xl border border-line bg-surface p-2 shadow-pop" data-testid="vault-batch">
          <div class="flex items-center gap-1.5 text-callout">
            <span class="min-w-0 flex-1 text-muted">{t('nSelected', { n: picked.length })}</span>
            <button class={buttonClass('ghost', 'xs')} onclick={() => choose(shown.map(e => e.id))}>{t('selectAll')}</button>
            <button class={buttonClass('ghost', 'xs')} onclick={() => (chosen = new Set())} data-testid="vault-batch-done">{t('done')}</button>
          </div>
          <div class="flex flex-wrap gap-1">
            <button class={buttonClass('subtle', 'xs')} onclick={() => (tagging = 'add')} data-testid="vault-batch-tag"><Icon name="tag" />{t('addTags')}</button>
            <button class={buttonClass('subtle', 'xs')} onclick={() => (tagging = 'remove')}><Icon name="tag" />{t('removeTags')}</button>
            <button class={buttonClass('danger', 'xs')} onclick={trashChosen} data-testid="vault-batch-trash"><Icon name="trash" />{t('moveToTrash')}</button>
          </div>
        </div>
      {/if}
    </section>
    <PaneHandle name="vault" />

    <div class="min-w-0 flex-1" use:arrive={selectedRow?.id}>
      {#if picked.length > 1}
        <div class="grid h-full place-items-center p-8 text-body text-muted">{t('nSelected', { n: picked.length })}</div>
      {:else if current}
        {#key current.id}
          <Inspector
            {checkpoint}
            entry={current}
            canShare={status?.account_kind !== 'local'}
            conflict={conflicted.has(current.id)}
            {trash}
            {unlocked}
            {mod}
            {go}
            device={status?.device_id ?? null}
            issues={issues.get(current.id)}
            bind:editing
            bind:dirty
            bind:busy={savingEdit}
            onCancelEdit={() => finishEditing(() => {})}
            onTrash={() => discard(current)}
            onCompare={() => compare(current.id)}
            onDuplicated={saved}
          />
        {/key}
      {:else if selectedRow}
        <Placeholder />
      {:else if loaded}
        <div class="grid h-full place-items-center p-8 text-center text-body text-faint">
          <p>{shown.length ? t('selectItem') : ''}</p>
        </div>
      {/if}
    </div>
    {/if}
  {/if}
</div>

<NewItem {checkpoint} bind:open={creating} {mod} {templates} {templateError} {scope} retryTemplates={loadTemplates} onSaved={saved} />
{#if importing}
  {#await import('./vault/Import.svelte') then { default: Import }}<Import bind:open={importing} />{/await}
{/if}
{#if backingUp}
  {#await import('./vault/Backup.svelte') then { default: Backup }}<Backup bind:open={backingUp} account={status?.account ?? ''} />{/await}
{/if}
{#if comparing}
  {#await import('./vault/Conflict.svelte') then { default: Conflict }}<Conflict bind:open={comparing} {conflicts} start={compareFrom} />{/await}
{/if}
{#if nearby}
  {#await import('./NearbyShare.svelte') then { default: NearbyShare }}
    <NearbyShare
      workspace={status?.account && status?.device_id ? `${status.account}.${status.device_id}` : undefined}
      bind:open={() => !!nearby, (next) => !next && (nearby = null)}
      mode={nearby?.mode ?? 'receive'}
      vaultEntry={nearbyVaultEntry}
      vaultConflict={nearbyVaultConflict}
      presetVaultSelection={nearby?.mode === 'send-vault' ? nearby.selection : null}
    />
  {/await}
{/if}

<Dialog bind:open={() => leaving !== null, (next) => { if (!next) keepEditing() }} title={t('unsavedTitle')} description={current?.item.title} icon="edit" tone="warn" testid="vault-unsaved"
  onOpenAutoFocus={(event) => { if (keepEditButton) { event.preventDefault(); keepEditButton.focus() } }}
  onCloseAutoFocus={(event) => { if (editing) { event.preventDefault(); (lastEditField?.isConnected ? lastEditField : document.querySelector<HTMLElement>('[data-testid="vault-title"]'))?.focus() } lastEditField = null }}>
  <p class="text-body text-muted">{t('unsavedBody')}</p>
  {#snippet footer()}
    <span class="min-w-0 flex-1"></span>
    <button bind:this={keepEditButton} class={buttonClass('secondary')} onclick={keepEditing}>{t('keepEditing')}</button>
    <button class={buttonClass('danger')} onclick={leave} data-testid="vault-unsaved-discard">{t('discard')}</button>
  {/snippet}
</Dialog>

<Dialog
  bind:open={() => tagging !== null, (next) => !next && ((tagging = null), (batchTags = []))}
  title={tagging === 'remove' ? t('removeTags') : t('addTags')}
  description={t('nSelected', { n: picked.length })}
  icon="tag"
  testid="vault-batch-tags"
  dismissible={!applyingTags}
>
  <fieldset disabled={applyingTags} class="min-w-0 border-0 p-0"><TagInput bind:tags={batchTags} placeholder={t('tagsAdd')} maxLength={40} testid="vault-batch-tags-input" /></fieldset>
  {#snippet footer()}
    <span class="min-w-0 flex-1"></span>
    <button class={buttonClass('ghost')} disabled={applyingTags} onclick={() => (tagging = null)}>{t('cancel')}</button>
    <button class={buttonClass('primary')} disabled={applyingTags || !batchTags.length} onclick={retag} data-testid="vault-batch-tags-save">{t('save')}</button>
  {/snippet}
</Dialog>

<AgentAccess
  bind:open={() => !!accessTag, (open) => !open && (accessTag = null)}
  title={t('vaultAgentAccess', { tag: accessTag ?? '' })}
  description={t('vaultAgentAccessHint')}
  testid="vault-access"
  choices={[
    { capability: `vault.read:${accessTag}`, label: t('canRead') },
    { capability: `vault.write:${accessTag}`, label: t('canWrite') }
  ]}
/>
