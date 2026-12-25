<script lang="ts">
  import { daemonBlocked } from '../connection-gate'
  import CopyButton from '../components/CopyButton.svelte'
  import SecretInput from '../components/SecretInput.svelte'
  import Checkbox from '../components/Checkbox.svelte'
  import { display, watchDisplays, type Mode } from '../display.svelte'
  import { ContextMenu, DropdownMenu } from 'bits-ui'
  import { onMount, tick, untrack } from 'svelte'
  import { localeDir } from '../../shared/locales'
  import Dialog from '../components/Dialog.svelte'
  import type { PreviewItem } from '../components/preview'
  import Icon from '../components/Icon.svelte'
  import Locked from '../components/page/Locked.svelte'
  import Empty from '../components/page/Empty.svelte'
  import Placeholder from '../components/Placeholder.svelte'
  import Notice from '../components/page/Notice.svelte'
  import PaneHandle from '../components/PaneHandle.svelte'
  import Progress from '../components/Progress.svelte'
  import Select from '../components/Select.svelte'
  import TargetMenu from '../components/TargetMenu.svelte'
  import TextField from '../components/TextField.svelte'
  import { toast } from '../components/toast.svelte'
  import Tooltip from '../components/Tooltip.svelte'
  import { iconButtonClass, buttonClass, cn, menuContentClass, menuItemClass } from '../components/ui'
  import { arrive, land } from '../components/motion'
  import { locale, t } from '../i18n/index.svelte'
  import { bridge, call, closed, code, errorText, onChange, planAction, single, singleMode, size, storageSize } from '../rpc'
  import { passwordShort } from '../password'
  import { remember, remembered, rememberedPlain, rememberPlain } from '../view-memory'
  import { added, backups, downloads, scopeJobs, dismiss, failed, forget, jobs, picked, progress, type Job } from './files/adding.svelte'
  import { storageRoom } from './cloud-storage'
  import Cloud from './files/Cloud.svelte'
  import Links from './files/Links.svelte'
  import Requests from './files/Requests.svelte'
  import Detail from './files/Detail.svelte'
  import { ancestorsOf, foldersByParent, folderSubtree, isSort, matchesFile, ordered, ROOT, runsAsProgram, sortKeys, statusOf, validFileName, type Sort, type SortKey } from './files/files'
  import FolderDetail from './files/FolderDetail.svelte'
  import SearchStatus from './files/SearchStatus.svelte'
  import { searchLibrary } from './files/search.svelte'
  import { focus } from './files/focus.svelte'
  import FolderPicker from './files/FolderPicker.svelte'
  import GrantDialog from './files/GrantDialog.svelte'
  import Jobs from './files/Jobs.svelte'
  import OpenCopies from './files/OpenCopies.svelte'
  import Row from './files/Row.svelte'
  import Trash from './files/Trash.svelte'
  import Tree from './files/Tree.svelte'
  import type { NearbyFileRef } from './nearby'

  /**
   * The file library: the folders, tags and places on the left, the current
   * folder in the middle, the selected file or folder on the right. Files
   * come in by the system dialog or a drop and are encrypted on this device;
   * backing up, sharing and deleting a cloud copy are explicit actions, each
   * confirmed, and no deletion on either side reaches the other. Each change
   * comes back through the daemon's `files/changed`.
   */
  let { status, mod, route, go }: { status: any; mod: string; route: string; go: (path: string) => void } = $props()

  /** Rows rendered at first and added each time the list's end comes into view. */
  const PAGE = 300
  const SORT_KEY = 'dmsg.files.sort'

  /** A folder ID, or `starred`, `tag:<tag>`, `cloud`, `trash`. */
  let scope = $state<string>(rememberedPlain<string>('files.tag') ?? remembered('files.scope') ?? ROOT)
  let folders = $state<any[]>([])
  let tags = $state<{ tag: string; files: number }[]>([])
  let listing = $state<{ folder: any; folders: any[]; files: any[] } | null>(null)
  let trashListing = $state<{ folders: any[]; files: any[] } | null>(null)
  let cloud = $state<any[]>([])
  let cloudLoaded = $state(false)
  let cloudUsage = $state<any>(null)
  let breakdownRevision = $state(0)
  let usage = $state<any>(null)
  let query = $state('')
  let selected = $state<string[]>(remembered('files.selected') ?? [])
  let landing = $state<string | null>(null)
  let placesOpen = $state(false)
  let program = $state<{ id: string; version: string | null; name: string } | null>(null)
  /** Where a shift-extended selection starts. */
  let anchor = $state<string | null>(null)
  let details = $state<any>(null)
  let lightboxOpen = $state(false)
  let lightboxKey = $state<string | null>(null)
  let versionPreview = $state<PreviewItem | null>(null)
  let error = $state('')
  let loaded = $state(false)
  let busy = $state(false)
  let dragging = $state(0)
  let limit = $state(PAGE)
  let sort = $state<Sort>(readSort())
  let region = $state<HTMLDivElement | null>(null)
  let list = $state<HTMLElement | null>(null)
  let sentinel = $state<HTMLElement | null>(null)
  /** Dialogs: each holds what it acts on. */
  let naming = $state<{ parent: string } | null>(null)
  let renaming = $state<{ id: string; name: string } | null>(null)
  let moving = $state<string[] | null>(null)
  let fetching = $state<string | null>(null)
  let granting = $state<any>(null)
  let purging = $state<string[] | 'all' | null>(null)
  let copiesOpen = $state(false)
  let nearby = $state<{ mode: 'receive' | 'send-files'; files: NearbyFileRef[]; folder: string } | null>(null)
  let sharing = $state<{ id: string; version: string | null; name: string; channel: string; text: string; channels: any[] } | null>(null)
  type BackupPlan = { ids: string[]; allVersions: boolean; count: number; bytes: number; usage: any }
  type Backup = { kind: 'idle' | 'preparing' } | { kind: 'ready' | 'submitting'; plan: BackupPlan }
  let backupState = $state.raw<Backup>({ kind: 'idle' })
  const backing = $derived('plan' in backupState ? backupState.plan : null)
  let deletingCloud = $state<string[] | null>(null)
  let changedCopy = $state<any | null>(null)
  /** The trashed file shown beside the trash, and its details. */
  let trashOpened = $state<string | null>(null)
  let trashDetails = $state<any>(null)
  /** `files/mount_status`: whether the library is a disk right now, and whether it may be. */
  let mount = $state<any>(null)
  let mounting = $state(false)
  /** `files/share_links`: the links this device made, for the detail's list. */
  let links = $state<any[]>([])
  type LinkSubmission =
    | { kind: 'editing'; error: string }
    | { kind: 'creating'; progress: { stage: string; done: number; total: number } | null }
    | { kind: 'created'; result: any }
  let linking = $state<{ id: string; version: string | null; name: string; upload: string | null; remote: boolean; days: number; maxDownloads: number; password: string; showProfile: boolean; submission: LinkSubmission } | null>(null)
  const linkPasswordShort = $derived(!!linking?.password && passwordShort(linking.password))
  const linkResult = $derived(linking?.submission.kind === 'created' ? linking.submission.result : null)
  const linkError = $derived(linking?.submission.kind === 'editing' ? linking.submission.error : '')
  type Quote = { kind: 'idle' | 'loading' } | { kind: 'ready'; value: any } | { kind: 'failed'; error: string }
  let quoteState = $state.raw<Quote>({ kind: 'idle' })
  const quote = $derived(quoteState.kind === 'ready' ? quoteState.value : null)
  const quoteError = $derived(quoteState.kind === 'failed' ? quoteState.error : '')
  const quoting = $derived(quoteState.kind === 'loading')
  let draft = $state('')
  let nameError = $state('')
  const nameFeedback = $derived(draft && !validFileName(draft) ? t('fileNameRule') : nameError)
  /** The names of files a backup card names by ID, read once each. */
  let resolved = $state<Record<string, string>>({})
  let cancelling = false
  let alive = true

  $effect(() => scopeJobs(status?.account ?? null))

  const standalone = $derived(status?.account_kind === 'local')
  const unlocked = $derived(status?.state === 'unlocked')
  const tag = $derived(scope.startsWith('tag:') ? scope.slice(4) : null)
  const folderScope = $derived(scope !== 'starred' && scope !== 'cloud' && scope !== 'trash' && scope !== 'links' && scope !== 'requests' && !tag)
  // A fresh listing also refreshes the search after a file is changed or imported.
  const searchableScope = $derived(folderScope || scope === 'starred' || !!tag)
  const searchResults = searchLibrary(
    () => (unlocked && searchableScope && listing ? query.trim() || null : null),
    120,
    undefined,
    () => ({
      folder: folderScope ? scope : undefined,
      starred: scope === 'starred',
      tag
    })
  )
  const expectedSearchKey = $derived(`${folderScope ? scope : ''}|${scope === 'starred'}|${tag ?? ''}|false`)
  const readySearch = $derived(
    searchResults.result.kind === 'ready' && searchResults.result.query === query.trim() && searchResults.result.scopeKey === expectedSearchKey
      ? searchResults.result
      : null
  )
  const found = $derived(readySearch?.files ?? null)
  const names = $derived(Object.fromEntries((listing?.files ?? []).concat(found ?? []).map((f: any) => [f.id, f.name])))
  const cloudNames = $derived(Object.fromEntries(cloud.map((e) => [e.upload_id, e.name])))
  /** Rows from across the library show where they lie. */
  const spread = $derived(!!query.trim() || !folderScope)
  const folderIndex = $derived(foldersByParent(folders))
  const rows = $derived.by(() => {
    if (!listing) return []
    if (query.trim() && readySearch) {
      return [
        ...readySearch.folders.map((f) => ({ ...f, kind: 'folder' })),
        ...readySearch.files.map((f) => ({ ...f, kind: 'file' }))
      ]
    }
    const files = found ?? listing.files.filter((f) => matchesFile(f, query))
    let subfolders = listing.folders
    if (folderScope && query.trim()) {
      const subtree = scope === ROOT ? null : folderSubtree(folderIndex, [scope])
      subfolders = folders.filter(f => f.id !== scope && (!subtree || subtree.has(f.id)) && matchesFile(f, query))
    }
    return ordered(subfolders.map(f => ({ ...f, kind: 'folder' })), files.map(f => ({ ...f, kind: 'file' })), locale(), sort)
  })
  const shown = $derived(rows.slice(0, limit))
  const currentRow = $derived(selected.length === 1 ? (rows.find((r) => r.id === selected[0]) ?? null) : null)
  const current = $derived(currentRow?.kind === 'file' ? currentRow : null)
  const currentFolder = $derived(currentRow?.kind === 'folder' ? (folders.find((f) => f.id === currentRow.id) ?? currentRow) : null)
  /** The details follow the selected file's ID, not each new row object a reload or search makes. */
  const currentId = $derived<string | null>(current?.id ?? null)
  const ancestors = $derived(ancestorsOf(folders, folderScope ? scope : ROOT))
  /** The selection as a set: a folder of thousands, all selected, stays cheap. */
  const chosen = $derived(new Set(selected))
  const tabRow = $derived(shown.findLast(row => chosen.has(row.id))?.id ?? shown[0]?.id)
  const chosenFiles = $derived(rows.filter((r) => chosen.has(r.id) && r.kind === 'file'))
  const previewDateFormat = $derived(new Intl.DateTimeFormat(locale(), { dateStyle: 'medium', timeStyle: 'short' }))
  const previewItems = $derived<PreviewItem[]>(
    rows
      .filter((r) => r.kind === 'file')
      .map((f) => ({
        key: f.id,
        source: { source: 'library', id: f.id, version: f.current },
        name: f.name,
        mime: f.mime ?? '',
        size: f.size ?? 0,
        updatedAt: f.updated_at,
        sha256: f.sha256,
        status: statusOf(f.status)
      }))
  )
  const lightboxItems = $derived<PreviewItem[]>(versionPreview ? [versionPreview] : previewItems)

  function openPreview(fileId: string, version?: { id: string; created_at: number; size: number; mime?: string; sha256?: string; local?: boolean } | null) {
    if (version) {
      const file = details?.file?.id === fileId ? details.file : rows.find((r) => r.id === fileId)
      const item: PreviewItem = {
        key: `${fileId}@${version.id}`,
        source: { source: 'library', id: fileId, version: version.id },
        name: file?.name ?? '',
        mime: version.mime ?? '',
        size: version.size ?? file?.size ?? 0,
        updatedAt: version.created_at,
        sha256: version.sha256,
        status: version.local === false ? 'cloud_only' : 'local',
        versionLabel: previewDateFormat.format(version.created_at)
      }
      versionPreview = item
      lightboxKey = item.key
      lightboxOpen = true
      return
    }
    versionPreview = null
    lightboxKey = fileId
    lightboxOpen = true
  }
  /** What an export can write: a file only in the cloud has no bytes here. */
  const exportable = $derived(chosenFiles.filter((f) => statusOf(f.status) !== 'cloud_only'))
  const moveSource = $derived.by(() => {
    const parents = moving?.map(id => rows.find(row => row.id === id)?.folder ?? folders.find(folder => folder.id === id)?.parent)
    return parents?.length && parents.every(parent => parent === parents[0]) ? parents[0] : undefined
  })

  function readSort(): Sort {
    try {
      const stored = JSON.parse(localStorage.getItem(SORT_KEY) ?? 'null')
      if (isSort(stored)) return stored
    } catch {
      /* none kept */
    }
    return { key: 'name', descending: false }
  }

  function setSort(next: Sort) {
    sort = next
    try {
      localStorage.setItem(SORT_KEY, JSON.stringify(next))
    } catch {
      /* kept for this window only */
    }
  }

  /** A failure for people; a name taken in the folder says so. */
  const failure = (e: unknown) => (code(e) === 'IDEMPOTENCY_CONFLICT' ? t('nameTaken') : errorText(e))
  const fail = (e: unknown) => toast(() => failure(e), planAction(e))

  async function attempt(work: () => Promise<unknown>, done?: string | (() => string), onError = fail) {
    busy = true
    try {
      await work()
      if (done) toast(typeof done === 'function' ? done : () => done)
    } catch (e) {
      onError(e)
    } finally {
      busy = false
    }
  }

  $effect(() => {
    const tagged = scope.startsWith('tag:')
    rememberPlain('files.tag', tagged ? scope : null)
    if (!tagged) remember('files.scope', scope)
    remember('files.selected', selected)
  })

  // The route names the place; the place changes the route.
  $effect(() => {
    const next = route.startsWith('/files/links') ? 'links' : route.startsWith('/files/requests') ? 'requests' : route.startsWith('/files/cloud') ? 'cloud' : route.startsWith('/files/trash') ? 'trash' : null
    if (standalone && ['cloud', 'links', 'requests'].includes(next ?? scope)) { scope = ROOT; return }
    if (next && next !== scope) scope = next
    if (!next && ['cloud', 'trash', 'links', 'requests'].includes(scope)) scope = ROOT
  })

  function pick(next: string) {
    scope = next
    query = ''
    selected = []
    anchor = null
    trashOpened = null
    if (next === 'links' || next === 'requests') go(`/files/${next}`)
    else if (next === 'cloud') go('/files/cloud')
    else if (next === 'trash') go('/files/trash')
    else if (route !== '/files') go('/files')
  }

  function changeQuery(value: string) {
    if (query === value) return
    query = value
    selected = []
    anchor = null
    list?.scrollTo({ top: 0 })
  }

  // A vault item's attachment or global search hit opens here: its folder, with the file selected.
  $effect(() => {
    const targetFolder = focus.folder
    if (targetFolder && loaded) {
      focus.folder = null
      pick(targetFolder)
      return
    }
    const id = focus.id
    if (!id || !loaded) return
    focus.id = null
    void call('files/show', { id })
      .then((details: any) => {
        if (!alive) return
        pick(details.file.folder)
        selected = [id]
        anchor = id
        landing = id
      })
      .catch((e) => { if (alive) toast(() => errorText(e)) })
  })

  $effect(() => {
    const id = landing
    if (!id) return
    if (selected.length !== 1 || selected[0] !== id) { landing = null; return }
    const at = rows.findIndex((row) => row.id === id)
    if (at < 0) return
    if (at >= limit) {
      limit = at + PAGE
    } else if (land(list, id)) {
      landing = null
    }
  })

  async function showDetails(id: string | null) {
    const next = id ? await call('files/show', { id }).catch(() => null) : null
    if (currentId === id) details = next
  }

  async function showTrashed(id: string | null) {
    const next = id ? await call('files/show', { id }).catch(() => null) : null
    if (trashOpened === id) trashDetails = next
  }

  /** Cloud accounting is ancillary; an offline relay must not hold up local navigation. */
  const refreshCloudUsage = singleMode(async (mode: Mode = 'swr') => {
    const account = status?.account
    const current = () => alive && unlocked && status?.account === account && scope === 'cloud'
    if (!current()) return
    try {
      const next = await display('files/cloud_usage', {}, mode)
      if (current() && next) cloudUsage = next
    } catch (e) {
      if (current() && mode === 'fresh') error = errorText(e)
    }
  })

  let metadataDirty = true
  let metadataAccount = ''
  const reloadMetadata = single(async () => {
    const account = status?.account
    const [local, disk, shares, tagList] = await Promise.all([
      call('files/usage').catch(() => null),
      call('files/mount_status').catch(() => null),
      standalone ? [] : call('files/share_links').catch(() => null),
      call('files/tags').catch(() => null)
    ])
    if (!alive || !unlocked || status?.account !== account) return
    metadataAccount = account ?? ''
    // Keep the last good values and retry incomplete reads on the next listing.
    if (!local || !disk || !shares || !tagList) metadataDirty = true
    if (local) usage = local
    if (disk) mount = disk
    if (shares) links = shares
    if (tagList) tags = tagList
  })

  // Events and polling share one reader. A slow usage read must never replay older job states.
  const reloadTransfers = single(async () => {
    const account = status?.account
    if (!alive || !unlocked || standalone) return
    const [running, fetchingJobs] = await Promise.all([
      call<any[]>('files/backup_status').catch(() => null),
      call<any[]>('files/download_status').catch(() => null)
    ])
    if (!alive || !unlocked || status?.account !== account) return
    if (!running || !fetchingJobs) metadataDirty = true
    if (running) backups(running)
    if (fetchingJobs) downloads(fetchingJobs)
  })

  /** Show the selected place before loading ancillary counts and cloud quota. */
  const reload = single(async () => {
    const place = scope
    const account = status?.account
    const current = () => scope === place && status?.account === account
    try {
      const [tree, shown, trashed, cloudList, cloudStatus] = await Promise.all([
        call('files/tree'),
        folderScope ? call('files/list', { folder: place }) : place === 'starred' ? call<any[]>('files/search', { query: '', starred: true }) : tag ? call<any[]>('files/search', { query: '', tag }) : null,
        place === 'trash' ? call('files/list', { trash: true }) : null,
        place === 'cloud' ? call('files/cloud_list') : null,
        place === 'cloud' ? call<any>('files/cloud_status') : null
      ])
      if (!alive || !current() || !unlocked) return
      folders = tree
      listing = Array.isArray(shown) ? { folder: null, folders: [], files: shown } : shown
      if (trashed) trashListing = trashed
      if (cloudList) {
        cloud = cloudList
        cloudLoaded = cloudList.length > 0 || cloudStatus?.complete === true
        // A batch can stop after removing some copies. Retry only those still listed.
        if (deletingCloud) {
          const present = new Set(cloud.map(entry => entry.upload_id))
          const remaining = deletingCloud.filter(id => present.has(id))
          deletingCloud = remaining.length ? remaining : null
        }
        void refreshCloudUsage()
      }
      error = ''
      // Cleared only when read: a superseded or failed reload leaves it for the next.
      if (metadataDirty || metadataAccount !== (account ?? '')) {
        metadataDirty = false
        void reloadMetadata()
        void reloadTransfers()
      }
    } catch (e) {
      if (!current()) return
      if (code(e) === 'NOT_FOUND' && folderScope && place !== ROOT) {
        loaded = true
        return pick(ROOT)
      }
      listing = null
      folders = []
      error = closed(e, status) ? 'LOCKED' : errorText(e)
    }
    loaded = true
    const present = new Set(rows.map((r) => r.id))
    selected = selected.filter((id) => present.has(id))
    if (trashOpened && !trashListing?.files.some((f) => f.id === trashOpened)) trashOpened = null
    await Promise.all([showDetails(currentId), showTrashed(trashOpened)])
  })

  // Read untracked: the reload's own reads are not this effect's to follow.
  $effect(() => {
    void scope
    untrack(() => { void reload(); if (scope === 'cloud') void refreshInventory() })
  })

  // A new place or search starts at the top of its rows.
  $effect(() => {
    void scope
    void query
    limit = PAGE
  })

  // More rows once the list's end comes into view.
  $effect(() => {
    if (!sentinel || !list) return
    const observer = new IntersectionObserver((entries) => entries.some((e) => e.isIntersecting) && (limit += PAGE), { root: list })
    observer.observe(sentinel)
    return () => observer.disconnect()
  })

  $effect(() => void showDetails(currentId))
  $effect(() => void showTrashed(trashOpened))

  // A backup card names its file once the file's name is read.
  $effect(() => {
    for (const job of jobs) {
      if (job.kind !== 'backup' || names[job.name] || job.name in untrack(() => resolved)) continue
      const id = job.name
      resolved[id] = ''
      void call<any>('files/show', { id })
        .then((d) => (resolved[id] = d.file.name))
        .catch(() => {})
    }
  })

  const nameOf = (job: Job) =>
    job.kind === 'add' ? job.name : job.kind === 'backup' ? names[job.name] || resolved[job.name] || `${job.name.slice(0, 12)}…` : cloudNames[job.name] || `${job.name.slice(0, 12)}…`

  function select(id: string, event?: MouseEvent) {
    // A right-click inside the selection keeps it, for the row's menu to act on.
    if (event?.type === 'contextmenu') {
      if (!chosen.has(id)) {
        selected = [id]
        anchor = id
      }
      return
    }
    if (event && (event.metaKey || event.ctrlKey)) selected = chosen.has(id) ? selected.filter((s) => s !== id) : [...selected, id]
    else if (event?.shiftKey && anchor) selected = range(anchor, id)
    else selected = [id]
    if (!event?.shiftKey) anchor = id
  }

  function range(from: string, to: string): string[] {
    const ids = rows.map((r) => r.id)
    const [a, b] = [ids.indexOf(from), ids.indexOf(to)].sort((x, y) => x - y)
    return a < 0 ? [to] : ids.slice(a, b + 1)
  }

  /** Arrows move the selection, with Shift they extend it; the rows load as far as it goes. */
  function onListKey(event: KeyboardEvent) {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return
    event.preventDefault()
    const lead = (event.target as HTMLElement)?.closest<HTMLElement>('[data-id]')?.dataset.id ?? selected.at(-1)
    const at = rows.findIndex((r) => r.id === lead)
    const next = rows[Math.max(0, Math.min(rows.length - 1, at + (event.key === 'ArrowDown' ? 1 : -1)))]
    if (!next) return
    if (event.shiftKey && lead) {
      anchor ??= lead
      selected = [...range(anchor, next.id).filter((id) => id !== next.id), next.id]
    }
    else {
      selected = [next.id]
      anchor = next.id
    }
    if (rows.indexOf(next) >= limit) limit = rows.indexOf(next) + PAGE
    void tick().then(() => list?.querySelector<HTMLElement>(`[data-id="${next.id}"]`)?.focus())
  }

  const parentOf = (id: string) => folders.find((f) => f.id === id)?.parent ?? ROOT

  /**
   * ⌘F focuses the search, ⌘N makes a folder, ⌘A selects every row, ⌘↑
   * goes up a folder and ⌘⌫ trashes the selection (Ctrl elsewhere). In the
   * list, Enter opens, F2 renames, Delete trashes and Escape clears the
   * selection; typing in a field or a dialog keeps its keys.
   */
  function onKey(event: KeyboardEvent) {
    if (event.isComposing || event.defaultPrevented || document.querySelector('[role="dialog"], [role="alertdialog"], [role="menu"]')) return
    const target = event.target instanceof HTMLElement ? event.target : null
    const typing = !!target && (target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName))
    const inList = !target || target === document.body || !!target.closest('[data-testid="files-list"]')
    const held = mod === '⌘' ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey
    const key = event.key.length === 1 ? event.key.toLowerCase() : event.key
    if (held && !event.altKey && !event.shiftKey) {
      if (key === 'f') {
        const field = region?.querySelector<HTMLInputElement>('input[type="search"]')
        if (field) { event.preventDefault(); field.focus(); field.select() }
      } else if (key === 'n' && unlocked && folderScope) {
        event.preventDefault()
        newFolderIn(scope)
      } else if (key === 'a' && inList && !typing && rows.length) {
        event.preventDefault()
        selected = rows.map((r) => r.id)
      } else if (key === 'ArrowUp' && folderScope && scope !== ROOT && !typing) {
        event.preventDefault()
        pick(parentOf(scope))
      } else if (key === 'Backspace' && inList && !typing && selected.length && unlocked && scope !== 'trash' && scope !== 'cloud') {
        event.preventDefault()
        trash(selected)
      }
      return
    }
    if (typing || held || event.altKey || !inList || !unlocked || scope === 'cloud' || scope === 'trash') return
    if (key === 'Delete' && selected.length) {
      event.preventDefault()
      trash(selected)
    } else if (key === 'Enter' && (currentRow || target?.closest('[data-id]'))) {
      event.preventDefault()
      const id = target?.closest<HTMLElement>('[data-id]')?.dataset.id
      const row = rows.find(row => row.id === id) ?? currentRow
      if (row?.kind === 'folder') pick(row.id)
      else if (row && statusOf(row.status) !== 'cloud_only') open(row.id, null)
    } else if (key === ' ' && current) {
      event.preventDefault()
      openPreview(current.id)
    } else if (key === 'F2' && currentRow) {
      event.preventDefault()
      renameItem(currentRow)
    } else if (key === 'Escape' && selected.length) {
      selected = []
    }
  }

  /**
   * Files reach the daemon through the main process: a dialog, or the paths
   * of what was dropped, into the folder shown or the one dropped on. The
   * main process asks first when a name is taken there.
   */
  async function add(dropped?: File[], directory = false, target?: string) {
    const folder = target ?? (folderScope ? scope : ROOT)
    try {
      const result: any = await bridge(() => window.dmsg.filesAdd(folder, dropped, directory))
      if (!result && dropped) forget(dropped.map((f) => f.name))
      if (result) {
        added(result.names, result.files, { duplicate: (n) => t('duplicateOf', { n }), version: t('addedAsVersion'), files: (n) => t('filesAddedCount', { n }) })
        if (scope !== folder || !result.files.length) return
        changeQuery('')
        // A single file opens once the list holds it.
        if (!target && result.files.length === 1 && result.files[0].file && result.names.includes(result.files[0].file.name)) {
          await reload()
          if (scope === folder) selected = [result.files[0].file.id]
        }
      }
    } catch (e) {
      failed(code(e), cancelling)
    } finally {
      cancelling = false
    }
  }

  /** The import under way stops at its next chunk; what it added so far stays. */
  async function cancelImport() {
    cancelling = true
    for (const job of jobs) if (job.kind === 'add' && job.stage === 'running' && job.cancellable) job.cancelling = true
    await call('files/import_cancel').catch(fail)
  }

  const isFiles = (event: DragEvent) => !!event.dataTransfer?.types.includes('Files')
  function onDragEnter(event: DragEvent) {
    if (!isFiles(event) || !unlocked || !folderScope) return
    event.preventDefault()
    dragging++
  }
  function onDragOver(event: DragEvent) {
    if (!isFiles(event) || !unlocked || !folderScope) return
    event.preventDefault()
    event.dataTransfer!.dropEffect = 'copy'
  }
  function onDrop(event: DragEvent) {
    if (!isFiles(event)) return
    event.preventDefault()
    dragging = 0
    if (!unlocked || !folderScope) return
    dropFiles(Array.from(event.dataTransfer?.files ?? []))
  }
  /** Files dropped on the view, or on a folder of the list or the tree. */
  function dropFiles(dropped: File[], target?: string) {
    dragging = 0
    if (!dropped.length) return
    // Named here too: a drop the preload refuses never reaches the main process's `files/adding`.
    picked(dropped.map((f) => f.name))
    void add(dropped, false, target)
  }

  const launch = (id: string, version: string | null) => attempt(() => bridge(() => window.dmsg.filesOpen(id, version)))
  function open(id: string, version: string | null) {
    const name = rows.find((row) => row.id === id)?.name ?? current?.name ?? ''
    if (runsAsProgram(name)) program = { id, version, name }
    else void launch(id, version)
  }
  const exportFile = (id: string, version: string | null, name: string) => attempt(() => bridge(() => window.dmsg.filesExport(id, version, name)))
  const exportMany = (items: any[]) =>
    attempt(async () => {
      const result: any = await bridge(() => window.dmsg.filesExportMany(items.map((f) => ({ id: f.id, name: f.name }))))
      if (result) toast(() => t('exported', { n: result.count, dir: result.dir }))
    })
  const star = (file: any) => attempt(() => call('files/update', { id: file.id, starred: !file.starred }))
  const starMany = (files: any[]) =>
    attempt(async () => {
      const starred = !files.every((f) => f.starred)
      await Promise.all(files.map((file) => call('files/update', { id: file.id, starred })))
    })
  const restore = (ids: string[]) => attempt(() => call('files/restore', { ids }), t('restored'))
  /** To the trash, with a way back while the notice shows. */
  const trash = (ids: string[]) =>
    attempt(async () => {
      await call('files/trash', { ids })
      if (ids.includes(scope)) pick(parentOf(scope))
      toast(() => t('movedToTrash'), { ms: 6000, action: { label: t('undo'), run: () => restore(ids) }, testid: 'files-trashed' })
    })
  const purge = () =>
    attempt(async () => {
      if (!purging) return
      await call('files/purge', purging === 'all' ? {} : { ids: purging })
      purging = null
    })
  const move = (ids: string[], folder: string) => attempt(() => call('files/move', { ids, folder }), t('moved'))
  const reveal = (file: any) => {
    pick(file.folder)
    selected = [file.id]
    anchor = file.id
  }
  const newFolderIn = (parent: string) => {
    naming = { parent }
    nameError = ''
    draft = ''
  }
  const renameItem = (item: any) => {
    renaming = { id: item.id, name: item.name }
    nameError = ''
    draft = item.name
  }
  function folderAction(action: 'rename' | 'backup' | 'grant' | 'move' | 'trash', folder: any) {
    if (action === 'rename') renameItem(folder)
    else if (action === 'backup') void askBackup([folder.id], false)
    else if (action === 'grant') granting = folder
    else if (action === 'move') moving = [folder.id]
    else trash([folder.id])
  }

  function createFolder() {
    const name = draft.trim(), dialog = naming
    if (busy || !validFileName(name) || !dialog) return
    return attempt(async () => {
      const folder = await call<{ id: string }>('files/mkdir', { parent: dialog.parent, name })
      if (scope === dialog.parent) {
        changeQuery('')
        await reload()
        if (scope === dialog.parent) selected = [folder.id]
      }
      if (naming === dialog) naming = null
    }, undefined, e => { nameError = failure(e) })
  }

  function rename() {
    const name = draft.trim(), dialog = renaming
    if (busy || !validFileName(name) || !dialog || name === dialog.name) return
    return attempt(async () => {
      await call('files/rename', { id: dialog.id, name })
      if (renaming === dialog) renaming = null
    }, undefined, e => { nameError = failure(e) })
  }

  /**
   * Backing up shows what goes and the cloud's room first; nothing is
   * uploaded before the confirmation. A folder counts the files under it
   * not yet in the cloud; `known` gives a single file's versions.
   */
  async function askBackup(ids: string[], allVersions: boolean, known?: { count: number; bytes: number }) {
    ids = [...ids]
    const preparing: Backup = { kind: 'preparing' }
    backupState = preparing
    let count = known?.count ?? 0
    let bytes = known?.bytes ?? 0
    if (!known) {
      const wanted = new Set(ids)
      const inside = await Promise.all(folders.filter((f) => wanted.has(f.id)).map((f) => call<any[]>('files/search', { query: '', folder: f.id }).catch(() => [])))
      const all = new Map([...rows.filter((r) => wanted.has(r.id) && r.kind === 'file'), ...inside.flat()].map((f) => [f.id, f]))
      const pending = [...all.values()].filter((f) => ['local', 'failed'].includes(statusOf(f.status)))
      count = pending.length
      bytes = pending.reduce((n, f) => n + (f.size ?? 0), 0)
    }
    if (!alive || backupState !== preparing) return
    if (!count) { backupState = { kind: 'idle' }; return toast(() => t('nothingToBackUp')) }
    const usage = await call('files/cloud_usage').catch(() => null)
    if (alive && backupState === preparing) backupState = { kind: 'ready', plan: { ids, allVersions, count, bytes, usage } }
  }
  const backup = () =>
    attempt(async () => {
      if (backupState.kind !== 'ready') return
      const accepted = backupState
      const submitting: Backup = { kind: 'submitting', plan: accepted.plan }
      backupState = submitting
      try {
        const request: any = await call('files/backup', { ids: accepted.plan.ids, all_versions: accepted.plan.allVersions })
        if (!alive || backupState !== submitting) return
        backupState = { kind: 'idle' }
        if (request.skipped?.length) toast(() => t('backupSkipped', { n: request.skipped.length }))
      } finally {
        if (backupState === submitting) backupState = accepted
      }
    }, () => t('backupStarted'))

  async function askShare(id: string, version: string | null, name: string) {
    const channels: any[] = await call('channel/list').catch(() => [])
    const open = channels.filter((c) => c.ledger?.status === 'active')
    sharing = { id, version, name, channel: open[0]?.id ?? '', text: '', channels: open }
  }
  $effect(() => {
    const item = sharing ?? linking
    const channel = sharing?.channel
    const upload = sharing ? null : linking?.upload
    quoteState = { kind: 'idle' }
    if (!item) return
    const loading: Quote = { kind: 'loading' }
    quoteState = loading
    call('files/share_quote', upload ? { upload_id: upload } : { id: item.id, version: item.version, channel: channel || null })
      .then((value) => { if (alive && quoteState === loading) quoteState = { kind: 'ready', value } })
      .catch((e) => { if (alive && quoteState === loading) quoteState = { kind: 'failed', error: errorText(e) } })
  })
  $effect(() => {
    if (!unlocked) { placesOpen = false; program = null; sharing = null; linking = null; nearby = null; lightboxOpen = false; versionPreview = null; quoteState = { kind: 'idle' }; backupState = { kind: 'idle' } }
  })
  const openNearbyReceive = () => {
    nearby = { mode: 'receive', files: [], folder: folderScope ? scope : ROOT }
  }
  const openNearbySend = (items: NearbyFileRef[]) => {
    if (!items.length) return
    nearby = { mode: 'send-files', files: items, folder: ROOT }
  }
  $effect(() => {
    if (!lightboxOpen) versionPreview = null
  })
  const share = () =>
    attempt(async () => {
      if (!sharing?.channel) return
      await call('files/share_channel', { channel: sharing.channel, id: sharing.id, version: sharing.version, text: sharing.text })
      sharing = null
    }, t('savedVerified'))

  /** `remote` says the chunks must come down from a backup first; `upload` shares that backup instead of a library version. */
  const askLink = (id: string, version: string | null, name: string, remote: boolean, upload: string | null = null) =>
    (linking = { id, version, name, upload, remote, days: 7, maxDownloads: 0, password: '', showProfile: false, submission: { kind: 'editing', error: '' } })
  async function createLink() {
    if (!linking || busy || linking.submission.kind !== 'editing') return
    const draft = linking
    draft.submission = { kind: 'creating', progress: null }
    const creating = draft.submission
    busy = true
    try {
      const result = await call('files/share_link', {
        ...(draft.upload ? { upload_id: draft.upload } : { id: draft.id, version: draft.version }),
        expires_in_ms: draft.days * 86_400_000, max_downloads: draft.maxDownloads, password: draft.password || null, show_profile: draft.showProfile
      })
      if (alive && linking === draft && draft.submission === creating) { draft.submission = { kind: 'created', result }; draft.password = '' }
    } catch (e) {
      if (alive && linking === draft && draft.submission === creating) draft.submission = { kind: 'editing', error: failure(e) }
    } finally { busy = false }
  }
  const revokeLink = (shareId: string) => attempt(() => call('files/share_revoke', { share_id: shareId }), t('linkRevoked'))
  const refreshLinks = () => attempt(async () => (links = await call('files/share_links', { refresh: true })))

  const mountDisk = () =>
    attempt(async () => {
      mount = await call('files/mount', { name: t('filesVolumeName') })
      mounting = false
    }, t('diskMounted'))
  const unmountDisk = () => attempt(async () => (mount = await call('files/unmount')), t('diskUnmounted'))
  /** The whole library: every chunk file, then every local version through its key. */
  const verifyAll = () =>
    attempt(async () => {
      const report: any = await call('files/verify')
      const bad = report.versions.filter((v: any) => !v.ok).length + report.blobs_bad.length
      const counts = { versions: report.versions.length, blobs: report.blobs_checked, n: bad }
      toast(() => t(bad ? 'verifyAllBad' : 'verifyAllDone', counts), { ms: 8000, testid: 'files-verified' })
    })
  const refreshInventory = single(async () => {
    if (scope !== 'cloud' || !unlocked || document.visibilityState !== 'visible' || daemonBlocked()) return
    try { await call('files/cloud_refresh', { force: false }) }
    catch (e) { if (scope === 'cloud') { const failure = errorText(e); await reload(); if (scope === 'cloud') error = failure } }
  })

  const refreshCloud = () => attempt(async () => {
    await call('files/cloud_refresh')
    if (scope === 'cloud') await reload()
    // An explicit refresh asks the relay for the account's space too, past the display cache.
    if (scope === 'cloud') {
      breakdownRevision += 1
      await refreshCloudUsage('fresh')
    }
  }, undefined, e => { if (scope === 'cloud') error = errorText(e) })
  const fetchBackup = (upload: string, folder: string | null) => attempt(() => call('files/cloud_fetch', { upload_id: upload, folder, background: true }), () => t('transferQueued'))
  const verifyBackup = (upload: string) =>
    attempt(async () => {
      await call('files/cloud_verify', { upload_id: upload, background: true })
      toast(() => t('transferQueued'))
    })
  const deleteCloud = () =>
    attempt(async () => {
      if (!deletingCloud) return
      try {
        await call('files/cloud_delete', { upload_ids: deletingCloud })
        deletingCloud = null
      } finally {
        // A later refusal in a batch leaves earlier deletions in effect.
        breakdownRevision += 1
        void refreshCloudUsage()
      }
    }, t('cloudDeleted'))
  /** A cancelled backup leaves its card at once; the daemon keeps the version on this device. */
  const cancelBackup = (job: Job) =>
    attempt(async () => {
      if (job.kind === 'backup') await call('files/backup_cancel', { id: job.name, version: job.version })
      else await call('files/download_cancel', { upload_id: job.upload ?? job.name })
      dismiss(job.key)
    })

  const retryTransfer = (job: Job) => attempt(() => call(job.kind === 'backup' ? 'files/backup_retry' : 'files/download_retry', { id: job.name, version: job.version, upload_id: job.upload ?? job.name }))

  /** A copy another program changed: kept as a new version, or let go; the copy is removed either way. */
  const settleCopy = (save: boolean) =>
    attempt(async () => {
      if (!changedCopy) return
      await call('files/open_cleanup', { nonce: changedCopy.nonce, save })
      changedCopy = null
    })

  const hasActiveTransfer = $derived(unlocked && !standalone && jobs.some((j) => j.kind !== 'add' && j.stage !== 'done'))
  $effect(() => {
    if (!hasActiveTransfer) return
    const transferTimer = setInterval(() => void reloadTransfers(), 1000)
    return () => clearInterval(transferTimer)
  })

  const menuRow = (id?: string) => unlocked && id ? shown.find((row) => row.id === id) ?? null : null

  onMount(() => {
    const inventoryTimer = setInterval(() => void refreshInventory(), 60_000)
    const stop = watchDisplays(['usage'], (mode) => refreshCloudUsage(mode))
    const offChange = onChange(['files/changed', 'session/changed'], () => { metadataDirty = true; void reload() })
    const offWork = window.dmsg.onEvent((event) => {
      const data = (event.data ?? {}) as any
      if (event.type === 'files/adding') picked(Array.isArray(data.names) ? data.names : [], Array.isArray(data.folders) ? data.folders : [])
      else if (event.type === 'files/progress' && data.job === 'share') { if (linking?.submission.kind === 'creating') linking.submission.progress = { stage: data.stage, done: data.done, total: data.total } }
      else if (event.type === 'files/progress') progress(data)
      else if (event.type === 'files/open_changed') changedCopy = data
      // A mount or unmount names only its method; the daemon's own announcement carries the status.
      else if (event.type === 'files/mount_changed') void call('files/mount_status').then((next) => (mount = next)).catch(() => {})
    })
    return () => {
      alive = false
      offChange()
      clearInterval(inventoryTimer)
      stop()
      offWork()
    }
  })
</script>

<svelte:window onkeydown={onKey} />

{#snippet sortMenu()}
  <DropdownMenu.Root dir={localeDir(locale())}>
    <Tooltip content={t('sortBy')}>
      {#snippet children(props)}
        <DropdownMenu.Trigger {...props} class={buttonClass('ghost', 'xs', 'ms-auto h-6 shrink-0 gap-1 px-1.5 text-faint')} aria-label={t('sortBy')} data-testid="files-sort">
          <Icon name="arrows" />{t(sort.key === 'name' ? 'name' : sort.key === 'modified' ? 'modified' : sort.key === 'size' ? 'sortSize' : 'fileType')}
        </DropdownMenu.Trigger>
      {/snippet}
    </Tooltip>
    <DropdownMenu.Portal>
      <DropdownMenu.Content align="end" sideOffset={6} class={cn(menuContentClass, 'min-w-44')} data-testid="files-sort-menu">
        {#each sortKeys as key (key)}
          <DropdownMenu.Item class={menuItemClass} onSelect={() => setSort({ key: key as SortKey, descending: sort.descending })}>
            <span>{t(key === 'name' ? 'name' : key === 'modified' ? 'modified' : key === 'size' ? 'sortSize' : 'fileType')}</span>
            {#if sort.key === key}<Icon name="check" class="size-3.5 text-forest" />{/if}
          </DropdownMenu.Item>
        {/each}
        <DropdownMenu.Separator class="my-1 h-px bg-line" />
        {#each [false, true] as descending (descending)}
          <DropdownMenu.Item class={menuItemClass} onSelect={() => setSort({ key: sort.key, descending })}>
            <span>{descending ? t('descending') : t('ascending')}</span>
            {#if sort.descending === descending}<Icon name="check" class="size-3.5 text-forest" />{/if}
          </DropdownMenu.Item>
        {/each}
      </DropdownMenu.Content>
    </DropdownMenu.Portal>
  </DropdownMenu.Root>
{/snippet}

{#snippet readFailure()}
  <Notice tone="warn" class="m-3" testid="files-list-error">
    <p>{error}</p>
    <button class={buttonClass('subtle', 'xs', 'mt-2')} onclick={() => attempt(reload)} disabled={busy}>{t('retry')}</button>
  </Notice>
{/snippet}

{#snippet places()}
      <Tree {standalone} {folders} {tags} {scope} {unlocked} onPick={(next) => { placesOpen = false; pick(next) }} onDropMove={move} onDropFiles={dropFiles} onNewFolder={newFolderIn} onFolderAction={folderAction} onNearbyReceive={() => { placesOpen = false; openNearbyReceive() }} />
      {#if usage}
        <div class="border-t border-line px-3.5 py-2 text-caption text-faint">
          <p>{t('localUsage', { files: usage.files, versions: usage.versions, bytes: size(usage.blob_bytes) })}</p>
          {#if unlocked}
            <button class="mt-0.5 text-forest hover:underline disabled:opacity-50" disabled={busy} onclick={verifyAll} data-testid="files-verify-all">{t('verifyAll')}</button>
          {/if}
        </div>
        {#if usage.last_check && usage.last_check.blobs_bad.length + usage.last_check.versions_bad.length > 0}
          <p class="flex items-start gap-1.5 px-3.5 pb-2 text-caption text-warn" data-testid="files-check-warning"><Icon name="warning" class="mt-px size-3.5 shrink-0" />{t('selfCheckDamage', { n: usage.last_check.blobs_bad.length + usage.last_check.versions_bad.length })}</p>
        {/if}
        {#if usage.open_copies > 0 && unlocked}
          <button class="flex items-center gap-1.5 border-t border-line px-3.5 py-2 text-start text-caption text-warn hover:underline" onclick={() => (copiesOpen = true)} data-testid="files-open-copies-open">
            <Icon name="external" class="size-3.5 shrink-0" />{t('openCopies', { n: usage.open_copies })}
          </button>
        {/if}
      {/if}
      {#if mount?.supported}
        <div class="border-t border-line px-3.5 py-2 text-caption text-faint" data-testid="files-mount">
          {#if mount.mounted}
            <p class="truncate" title={mount.mount_point ?? mount.url}>{t('mountedAt', { point: mount.mount_point ?? mount.url })}</p>
            <button class="mt-1 text-forest hover:underline disabled:opacity-50" disabled={busy} onclick={unmountDisk} data-testid="files-unmount">{t('unmountDisk')}</button>
          {:else if mount.enabled}
            <button class="flex items-center gap-1.5 text-forest hover:underline disabled:opacity-50" disabled={busy || !unlocked} onclick={() => (mounting = true)} data-testid="files-mount-open">
              <Icon name="drive" class="size-3.5" />{t('mountDisk')}
            </button>
          {:else}
            <p>{t('mountOff')} <button class="text-forest hover:underline" onclick={() => go('/settings/files')} data-testid="files-mount-settings">{t('mountTurnOn')}</button></p>
          {/if}
        </div>
      {/if}
{/snippet}

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  bind:this={region}
  class="@container relative flex h-full min-h-0 flex-col"
  ondragenter={onDragEnter}
  ondragover={onDragOver}
  ondragleave={(event) => isFiles(event) && (dragging = Math.max(0, dragging - 1))}
  ondrop={onDrop}
  data-testid="files"
>
  {#if !unlocked || error === 'LOCKED'}
    <div class="flex flex-1 flex-col items-center justify-center gap-3"><Locked {status} testid="files-locked" /><p class="max-w-lg px-6 text-center text-callout text-muted">{t(status?.background_online ? 'transferLockOnline' : 'transferLockPauses')}</p></div>
  {:else}
    <div class="border-b border-line px-3 py-2 @min-[800px]:hidden">
      <button class={buttonClass('ghost', 'sm')} onclick={() => (placesOpen = true)} data-testid="files-places-open"><Icon name="folder" />{t('files')}</button>
    </div>
    <div class="flex min-h-0 min-w-0 flex-1">
    <aside class="hidden w-[220px] shrink-0 flex-col border-e border-line bg-paper-dim @min-[800px]:flex">
      {@render places()}
    </aside>

    {#if scope === 'links'}
      <div class="min-w-0 flex-1">{#key status?.account}<Links {unlocked} />{/key}</div>
    {:else if scope === 'requests'}
      <div class="min-w-0 flex-1">{#key status?.account}<Requests {unlocked} {folders} onShowFile={(id) => { focus.id = id; go('/files') }} onPlans={() => go('/plan')} />{/key}</div>
    {:else if scope === 'cloud'}
      <div class="relative min-w-0 flex-1">
        <Cloud
          entries={cloud}
          usage={cloudUsage}
          account={status?.account}
          {breakdownRevision}
          {unlocked}
          {busy}
          loaded={cloudLoaded}
          {error}
          onRefresh={refreshCloud}
          onFetch={(upload) => fetchBackup(upload, null)}
          onFetchTo={(upload) => (fetching = upload)}
          onVerify={verifyBackup}
          onDelete={(uploads) => (deletingCloud = uploads)}
          onLink={(entry) => askLink(entry.file_id, entry.version_id, entry.name, !entry.local, entry.upload_id)}
        />
        <Jobs {nameOf} onCancel={cancelBackup} onRetry={retryTransfer} onCancelImport={cancelImport} />
      </div>
    {:else if scope === 'trash'}
      <div class="min-w-0 flex-1">
        {#if error}
          {@render readFailure()}
        {:else}
        <Trash
          listing={trashListing}
          days={usage?.trash_days ?? 30}
          {unlocked}
          {busy}
          opened={trashOpened}
          onOpen={(id) => (trashOpened = id)}
          onRestore={restore}
          onPurge={(ids) => (purging = ids)}
          onEmpty={() => (purging = 'all')}
        />
        {/if}
      </div>
      {#if trashOpened && trashDetails?.file?.id === trashOpened}
        <div class="w-[380px] shrink-0 border-s border-line">
          {#key trashOpened}
            <Detail {standalone}
              file={trashDetails.file}
              versions={trashDetails.versions}
              trash={true}
              {unlocked}
              device={status?.device_id ?? ''}
              onOpen={() => {}}
              onExport={() => {}}
              onBackup={() => {}}
              onShare={() => {}}
              links={[]}
              onLink={() => {}}
              onRevokeLink={() => {}}
              onRefreshLinks={() => {}}
              onMove={() => {}}
              onRename={() => {}}
              onReveal={() => {}}
              onDiscard={() => restore([trashDetails.file.id])}
              onDeleteCloud={() => {}}
            />
          {/key}
        </div>
      {/if}
    {:else}
      <section class="relative flex w-[var(--pane,248px)] shrink-0 flex-col border-e border-line @min-[800px]:w-[var(--pane,280px)] @min-[980px]:w-[var(--pane,320px)]">
        <div class="grid gap-2 p-3 pb-2">
          <div class="flex items-center gap-1.5">
            <label class="relative min-w-0 flex-1">
              <Icon name="search" class="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-faint" />
              <input bind:value={() => query, changeQuery} type="search" class="ps-8" placeholder={t('searchFiles')} aria-label={t('search')} data-testid="files-search" />
            </label>
            {#if unlocked}
              <Tooltip content={t('nearbyReceive')}>
                {#snippet children(props)}
                  <button {...props} class={iconButtonClass('ghost', 'md')} aria-label={t('nearbyReceive')} onclick={openNearbyReceive} data-testid="files-nearby-receive">
                    <Icon name="pair" />
                  </button>
                {/snippet}
              </Tooltip>
            {/if}
            {#if unlocked && folderScope}
              <DropdownMenu.Root dir={localeDir(locale())}>
                <Tooltip content={t('addMenu')}>
                  {#snippet children(props)}
                    <DropdownMenu.Trigger {...props} class={iconButtonClass('primary', 'md')} aria-label={t('addMenu')} data-testid="files-add-menu">
                      <Icon name="add" />
                    </DropdownMenu.Trigger>
                  {/snippet}
                </Tooltip>
                <DropdownMenu.Portal>
                  <DropdownMenu.Content align="end" sideOffset={6} class={cn(menuContentClass, 'min-w-48')}>
                    <DropdownMenu.Item class={menuItemClass} onSelect={() => add()} data-testid="files-add">
                      <span class="flex items-center gap-2"><Icon name="file" class="text-faint" />{t('addFiles')}</span>
                    </DropdownMenu.Item>
                    <DropdownMenu.Item class={menuItemClass} onSelect={() => add(undefined, true)} data-testid="files-add-folder">
                      <span class="flex items-center gap-2"><Icon name="folder" class="text-faint" />{t('addFolder')}</span>
                    </DropdownMenu.Item>
                    <DropdownMenu.Separator class="my-1 h-px bg-line" />
                    <DropdownMenu.Item class={menuItemClass} onSelect={() => newFolderIn(scope)} data-testid="files-new-folder-menu">
                      <span class="flex items-center gap-2"><Icon name="folder-add" class="text-faint" />{t('newFolder')}</span>
                      <kbd class="font-sans text-caption text-faint">{mod}N</kbd>
                    </DropdownMenu.Item>
                    <DropdownMenu.Separator class="my-1 h-px bg-line" />
                    <DropdownMenu.Item class={menuItemClass} onSelect={openNearbyReceive} data-testid="files-add-nearby-receive">
                      <span class="flex items-center gap-2"><Icon name="pair" class="text-faint" />{t('nearbyReceive')}</span>
                    </DropdownMenu.Item>
                  </DropdownMenu.Content>
                </DropdownMenu.Portal>
              </DropdownMenu.Root>
            {/if}
          </div>
          <div class="flex min-w-0 items-center gap-1 px-0.5 text-caption text-faint" data-testid="files-path">
            <button class="shrink-0 truncate hover:text-ink" onclick={() => pick(ROOT)}>{t('library')}</button>
            {#if folderScope}
              {#each ancestors as folder, i (folder.id)}
                <span>/</span>
                {#if i === ancestors.length - 1}
                  <span class="truncate text-ink">{folder.name}</span>
                {:else}
                  <button class="truncate hover:text-ink" onclick={() => pick(folder.id)}>{folder.name}</button>
                {/if}
              {/each}
            {:else if scope === 'starred'}
              <span>/</span><span class="truncate text-ink">{t('starred')}</span>
            {:else if tag}
              <span>/</span><span class="truncate text-ink">#{tag}</span>
            {/if}
            {@render sortMenu()}
          </div>
        </div>

        {#if selected.length > 1 && unlocked}
          <div class="mx-3 mb-2 flex flex-wrap items-center gap-1.5 rounded-xl border border-line bg-surface-2 px-2.5 py-1.5 text-callout text-ink-2" data-testid="files-selection">
            <span class="basis-full font-medium">{t('selectedCount', { n: selected.length })}</span>
            {#if !standalone}<Tooltip content={t('backUp')}>
              {#snippet children(props)}
                <button {...props} class={iconButtonClass('secondary', 'md')} aria-label={t('backUp')} onclick={() => askBackup(selected, false)}><Icon name="cloud-up" /></button>
              {/snippet}
            </Tooltip>{/if}
            <Tooltip content={t('moveTo')}>
              {#snippet children(props)}
                <button {...props} class={iconButtonClass('secondary', 'md')} aria-label={t('moveTo')} onclick={() => (moving = selected)}><Icon name="folder" /></button>
              {/snippet}
            </Tooltip>
            <Tooltip content={t('exportFile')}>
              {#snippet children(props)}
                <button {...props} class={iconButtonClass('secondary', 'md')} aria-label={t('exportFile')} disabled={!exportable.length} onclick={() => exportMany(exportable)} data-testid="files-export-many"><Icon name="download" /></button>
              {/snippet}
            </Tooltip>
            <Tooltip content={t('nearbyShare')}>
              {#snippet children(props)}
                <button {...props} class={iconButtonClass('secondary', 'md')} aria-label={t('nearbyShare')} disabled={!exportable.length} onclick={() => openNearbySend(exportable.map((f) => ({ file_id: f.id, version_id: null, name: f.name, size: f.size })))} data-testid="files-nearby-share-many"><Icon name="transfer" /></button>
              {/snippet}
            </Tooltip>
            <Tooltip content={chosenFiles.every((f) => f.starred) ? t('unstar') : t('star')}>
              {#snippet children(props)}
                <button {...props} class={iconButtonClass('secondary', 'md')} aria-label={t(chosenFiles.every(f => f.starred) ? 'unstar' : 'star')} disabled={!chosenFiles.length} onclick={() => starMany(chosenFiles)}><Icon name="star" /></button>
              {/snippet}
            </Tooltip>
            <Tooltip content={t('moveToTrash')}>
              {#snippet children(props)}
                <button {...props} class={iconButtonClass('ghost', 'md', 'text-danger')} aria-label={t('moveToTrash')} onclick={() => trash(selected)}><Icon name="trash" /></button>
              {/snippet}
            </Tooltip>
            <Tooltip content={t('clearSelection')}>
              {#snippet children(props)}
                <button {...props} class={iconButtonClass('ghost', 'md')} aria-label={t('clearSelection')} onclick={() => (selected = [])} data-testid="files-selection-clear"><Icon name="close" /></button>
              {/snippet}
            </Tooltip>
          </div>
        {/if}

        <TargetMenu find={element => menuRow(element.closest<HTMLElement>('[data-id]')?.dataset.id)} resolve={row => menuRow(row.id)} testid="files-row-menu">
          {#snippet menu(row)}
            {@const isFolder = row.kind === 'folder'}
            {@const rowStatus = statusOf(row.status)}
            {#if isFolder}
              <ContextMenu.Item class={menuItemClass} onSelect={() => pick(row.id)}>
                <span class="flex items-center gap-2"><Icon name="folder-open" class="text-faint" />{t('open')}</span>
              </ContextMenu.Item>
              <ContextMenu.Item class={menuItemClass} onSelect={() => newFolderIn(row.id)}>
                <span class="flex items-center gap-2"><Icon name="folder-add" class="text-faint" />{t('newSubfolder')}</span>
              </ContextMenu.Item>
              {#if !standalone}<ContextMenu.Item class={menuItemClass} onSelect={() => (granting = folders.find((f) => f.id === row.id) ?? row)} data-testid="files-grant">
                <span class="flex items-center gap-2"><Icon name="agents" class="text-faint" />{t('grantAgent')}</span>
              </ContextMenu.Item>{/if}
            {:else}
              <ContextMenu.Item class={menuItemClass} onSelect={() => openPreview(row.id)}>
                <span class="flex items-center gap-2"><Icon name="eye" class="text-faint" />{t('preview')}</span>
              </ContextMenu.Item>
              <ContextMenu.Item class={menuItemClass} onSelect={() => open(row.id, null)} disabled={rowStatus === 'cloud_only'}>
                <span class="flex items-center gap-2"><Icon name="external" class="text-faint" />{t('openFile')}</span>
              </ContextMenu.Item>
              <ContextMenu.Item class={menuItemClass} onSelect={() => exportFile(row.id, null, row.name)} disabled={rowStatus === 'cloud_only'}>
                <span class="flex items-center gap-2"><Icon name="download" class="text-faint" />{t('exportFile')}</span>
              </ContextMenu.Item>
              <ContextMenu.Item class={menuItemClass} onSelect={() => {
                const items = chosen.has(row.id) && selected.length > 1 ? exportable : [row]
                openNearbySend(items.filter((f) => statusOf(f.status) !== 'cloud_only').map((f) => ({ file_id: f.id, version_id: null, name: f.name, size: f.size })))
              }} disabled={rowStatus === 'cloud_only'} data-testid="files-row-nearby-share">
                <span class="flex items-center gap-2"><Icon name="transfer" class="text-faint" />{t('nearbyShare')}</span>
              </ContextMenu.Item>
              {#if !standalone}<ContextMenu.Item class={menuItemClass} onSelect={() => askLink(row.id, null, row.name, rowStatus === 'cloud_only')} disabled={row.size > 100 * 1024 * 1024} data-testid="files-row-share-link">
                <span class="flex items-center gap-2"><Icon name="link" class="text-faint" />{t('shareByLink')}</span>
              </ContextMenu.Item>{/if}
              {#if !standalone}<ContextMenu.Item class={menuItemClass} onSelect={() => askShare(row.id, null, row.name)} disabled={rowStatus === 'cloud_only' || row.size > 100 * 1024 * 1024}>
                <span class="flex items-center gap-2"><Icon name="send" class="text-faint rtl:-scale-x-100" />{t('shareToChannel')}</span>
              </ContextMenu.Item>{/if}
              <ContextMenu.Item class={menuItemClass} onSelect={() => star(row)}>
                <span class="flex items-center gap-2"><Icon name={row.starred ? 'starred' : 'star'} class="text-faint" />{row.starred ? t('unstar') : t('star')}</span>
              </ContextMenu.Item>
            {/if}
            {#if !standalone}<ContextMenu.Item class={menuItemClass} onSelect={() => askBackup(chosen.has(row.id) && selected.length > 1 ? selected : [row.id], false)} disabled={!isFolder && (rowStatus === 'backed_up' || rowStatus === 'backing_up' || rowStatus === 'cloud_only' || rowStatus === 'too_large')}>
              <span class="flex items-center gap-2"><Icon name="cloud-up" class="text-faint" />{t('backUp')}</span>
            </ContextMenu.Item>{/if}
            <ContextMenu.Separator class="my-1 h-px bg-line" />
            <ContextMenu.Item class={menuItemClass} onSelect={() => renameItem(row)}>
              <span class="flex items-center gap-2"><Icon name="edit" class="text-faint" />{t('renameFile')}</span>
            </ContextMenu.Item>
            <ContextMenu.Item class={menuItemClass} onSelect={() => (moving = chosen.has(row.id) && selected.length > 1 ? selected : [row.id])}>
              <span class="flex items-center gap-2"><Icon name="folder" class="text-faint" />{t('moveTo')}</span>
            </ContextMenu.Item>
            <ContextMenu.Separator class="my-1 h-px bg-line" />
            <ContextMenu.Item class={cn(menuItemClass, 'text-danger')} onSelect={() => trash(chosen.has(row.id) && selected.length > 1 ? selected : [row.id])}>
              <span class="flex items-center gap-2"><Icon name="trash" />{t('moveToTrash')}</span>
            </ContextMenu.Item>
          {/snippet}
          <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
          <ul data-list bind:this={list} class="min-h-0 flex-1 overflow-y-auto px-2 pb-24" aria-label={t('files')} onkeydown={onListKey} data-testid="files-list">
            {#each shown as row (row.id)}
              <Row
                entry={row}
                focusable={tabRow === row.id}
                folder={row.kind === 'folder'}
                selected={chosen.has(row.id)}
                {unlocked}
                showPath={spread}
                onSelect={(event) => select(row.id, event)}
                onActivate={() => (row.kind === 'folder' ? pick(row.id) : openPreview(row.id))}
                onDropMove={(ids) => move(ids, row.id)}
                onDropFiles={(dropped) => dropFiles(dropped, row.id)}
                dragIds={() => (chosen.has(row.id) ? selected : [row.id])}
              />
            {:else}
              {#if error}
                <li>{@render readFailure()}</li>
              {:else if loaded}
                <li class="grid gap-2 px-4 py-10 text-center" data-testid={searchResults.result.kind === 'failed' || searchResults.result.kind === 'loading' ? undefined : 'files-empty'}>
                  {#if query.trim()}
                    <SearchStatus search={searchResults} empty={t('noFilesMatch', { query })} />
                  {:else if !folderScope}
                    <p class="text-body text-muted">{t('noItems')}</p>
                  {:else}
                    <Empty icon="folder-open" title={scope === ROOT && !folders.length ? t('emptyLibrary') : t('emptyFolder')} description={t('emptyFolderHint')} class="py-2" />
                  {/if}
                </li>
              {:else}
                <!-- The daemon may answer late, busy with other work: never an empty library before it does. -->
                <Placeholder testid="files-loading" />
              {/if}
            {/each}
            {#if shown.length && (searchResults.result.kind === 'failed' || searchResults.result.kind === 'loading')}
              <li class="px-3 py-2"><SearchStatus search={searchResults} empty="" /></li>
            {/if}
            {#if rows.length > shown.length}
              <li bind:this={sentinel} class="py-3 text-center text-caption text-faint" data-testid="files-more-rows">{t('moreRows', { n: rows.length - shown.length })}</li>
            {/if}
          </ul>
        </TargetMenu>
        <Jobs {nameOf} onCancel={cancelBackup} onRetry={retryTransfer} onCancelImport={cancelImport} />
      </section>
      <PaneHandle name="files" />

      <div class="min-w-0 flex-1" use:arrive={current?.id}>
        {#if current && details?.file?.id === current.id}
          {#key current.id}
            <Detail {standalone}
              file={details.file}
              versions={details.versions}
              trash={false}
              {unlocked}
              device={status?.device_id ?? ''}
              onFullscreen={(version) => openPreview(current.id, version ?? null)}
              onOpen={(version) => open(current.id, version)}
              onExport={(version) => exportFile(current.id, version, current.name)}
              onBackup={(all) => {
                const local = details.versions.filter((v: any) => v.status === 'local')
                void askBackup([current.id], all, all ? { count: local.length, bytes: local.reduce((n: number, v: any) => n + v.size, 0) } : undefined)
              }}
              onShare={(version) => askShare(current.id, version, current.name)}
              onNearbyShare={(version) => {
                const matched = version ? details.versions.find((v: any) => v.id === version) : null
                openNearbySend([{ file_id: current.id, version_id: version, name: current.name, size: matched?.size ?? current.size }])
              }}
              links={links.filter((l) => l.file === current.id)}
              onLink={(version, remote) => askLink(current.id, version, current.name, remote)}
              onRevokeLink={revokeLink}
              onRefreshLinks={refreshLinks}
              onMove={() => (moving = [current.id])}
              onRename={() => renameItem(current)}
              onReveal={() => reveal(details.file)}
              onDiscard={() => trash([current.id])}
              onDeleteCloud={(uploads) => (deletingCloud = uploads)}
            />
          {/key}
        {:else if currentFolder}
          <FolderDetail {standalone}
            folder={currentFolder}
            {folders}
            {unlocked}
            onOpen={() => pick(currentFolder.id)}
            onBackup={() => askBackup([currentFolder.id], false)}
            onGrant={() => (granting = currentFolder)}
            onRename={() => renameItem(currentFolder)}
            onMove={() => (moving = [currentFolder.id])}
            onDiscard={() => trash([currentFolder.id])}
          />
        {:else if loaded}
          <div class="grid h-full place-items-center p-8 text-center text-body text-faint">
            <p>{selected.length > 1 ? t('selectedCount', { n: selected.length }) : rows.length ? t('selectFile') : ''}</p>
          </div>
        {/if}
      </div>
    {/if}
    </div>
  {/if}

  {#if dragging}
    <div class="pointer-events-none absolute inset-2 z-20 grid place-items-center rounded-2xl border-2 border-dashed border-forest/60 bg-pale/85 text-forest backdrop-blur-[1px] animate-in fade-in-0">
      <div class="grid justify-items-center gap-2">
        <Icon name="add" class="size-7" />
        <b class="text-title-3 font-semibold">{t('dropToAdd')}</b>
        <span class="text-callout text-muted">{t('dropFilesDetail')}</span>
      </div>
    </div>
  {/if}
</div>

<Dialog bind:open={() => !!program, (next) => !next && (program = null)} title={t('openProgramTitle')} description={program?.name} icon="warning" tone="warn" testid="files-open-program">
  <p class="text-body text-muted">{t('openProgramHint')}</p>
  {#snippet footer()}
    <span class="flex-1"></span>
    <button class={buttonClass('ghost')} onclick={() => (program = null)}>{t('cancel')}</button>
    <button
      class={buttonClass('danger')}
      onclick={() => {
        const chosen = program
        program = null
        if (chosen) void launch(chosen.id, chosen.version)
      }}
      data-testid="files-open-program-yes">{t('openProgramAnyway')}</button
    >
  {/snippet}
</Dialog>
<Dialog bind:open={placesOpen} title={t('files')} icon="folder" testid="files-places-dialog">
  <div class="flex min-h-0 max-h-[65vh] flex-col">{@render places()}</div>
</Dialog>

<Dialog bind:open={() => !!naming, (next) => !next && (naming = null)} title={t('newFolder')} icon="folder-add" testid="files-new-folder-dialog">
  <TextField label={t('folderName')} bind:value={draft} error={nameFeedback} oninput={() => nameError = ''} disabled={busy} onkeydown={(e) => !e.isComposing && e.key === 'Enter' && createFolder()} data-testid="files-folder-name" />
  {#snippet footer()}
    <span class="flex-1"></span>
    <button class={buttonClass('ghost')} onclick={() => (naming = null)}>{t('cancel')}</button>
    <button class={buttonClass('primary')} disabled={busy || !validFileName(draft)} onclick={createFolder} data-testid="files-folder-create">{t('add')}</button>
  {/snippet}
</Dialog>

<Dialog bind:open={() => !!renaming, (next) => !next && (renaming = null)} title={t('renameFile')} description={renaming?.name} icon="edit" testid="files-rename-dialog">
  <TextField label={t('newName')} bind:value={draft} error={nameFeedback} oninput={() => nameError = ''} disabled={busy} onkeydown={(e) => !e.isComposing && e.key === 'Enter' && rename()} data-testid="files-rename-input" />
  {#snippet footer()}
    <span class="flex-1"></span>
    <button class={buttonClass('ghost')} onclick={() => (renaming = null)}>{t('cancel')}</button>
    <button class={buttonClass('primary')} disabled={busy || !validFileName(draft) || draft.trim() === renaming?.name} onclick={rename} data-testid="files-rename-save">{t('save')}</button>
  {/snippet}
</Dialog>

<FolderPicker bind:open={() => !!moving, (next) => !next && (moving = null)} {folders} title={t('moveTo')} action={t('moveHere')} exclude={moving ?? []} unchanged={moveSource} onPick={async (folder) => {
  if (moving) { await call('files/move', { ids: moving, folder }); toast(() => t('moved')) }
}} />

<FolderPicker bind:open={() => !!fetching, (next) => !next && (fetching = null)} {folders} title={t('fetchTo')} action={t('fetchHere')} onPick={async (folder) => {
  if (fetching) { await call('files/cloud_fetch', { upload_id: fetching, folder, background: true }); toast(() => t('transferQueued')) }
}} />

<GrantDialog bind:folder={granting} {go} />

<OpenCopies bind:open={copiesOpen} />

<Dialog
  bind:open={() => !!purging, (next) => !next && (purging = null)}
  title={purging === 'all' ? t('purgeAllTitle') : t('purgeTitle', { n: purging?.length ?? 0 })}
  icon="trash"
  tone="danger"
  testid="files-purge-dialog"
>
  <p class="text-body leading-relaxed">{t('purgeHint')}</p>
  {#snippet footer()}
    <span class="flex-1"></span>
    <button class={buttonClass('ghost')} onclick={() => (purging = null)}>{t('cancel')}</button>
    <button class={buttonClass('danger')} disabled={busy} onclick={purge} data-testid="files-purge-confirm"><Icon name="trash" />{t('deleteForever')}</button>
  {/snippet}
</Dialog>

<Dialog bind:open={() => !!backing, (next) => !next && (backupState = { kind: 'idle' })} title={t('backupTitle')} icon="cloud-up" testid="files-backup-dialog">
  {#if backing}
    {@const room = storageRoom(backing.usage)}
    <p class="text-body leading-relaxed">{t('backupHint', { n: backing.count, size: size(backing.bytes) })} {t(status?.background_online ? 'transferLockOnline' : 'transferLockPauses')}</p>
    <Notice tone={room.limit && room.used + backing.bytes > room.limit ? 'warn' : 'info'} class="mt-3" icon="sync">
      {room.limit ? t('cloudRoom', { used: storageSize(room.used), limit: storageSize(room.limit) }) : t('cloudRoomUnknown')}
    </Notice>
  {/if}
  {#snippet footer()}
    <span class="flex-1"></span>
    <button class={buttonClass('ghost')} onclick={() => (backupState = { kind: 'idle' })}>{t('cancel')}</button>
    <button class={buttonClass('primary')} disabled={busy} onclick={backup} data-testid="files-backup-confirm"><Icon name="cloud-up" />{t('backUp')}</button>
  {/snippet}
</Dialog>

{#snippet costQuote()}
  {#if quoteError}<Notice failure={quoteError} tone="danger">{quoteError}</Notice>{/if}
  {#if quoting}<p class="text-callout text-muted">{t('loading')}</p>{:else if quote}
    <Notice tone="info">{t('storageQuote',{bytes:storageSize(quote.estimated_bytes),payer:quote.payer === status?.account ? t('storageMe') : quote.payer})}</Notice>
    {#if quote.existing?.length}<p class="mt-2 text-callout text-muted">{t('storageExisting',{n:quote.existing.length})}</p>{/if}
  {/if}
{/snippet}

<Dialog bind:open={() => !!linking, (next) => !next && (linking = null)} title={t('linkTitle')} description={linking?.name} icon="link" testid="files-link-dialog">
  {#if linkResult}
    <div class="grid gap-3">
      <p class="text-body leading-relaxed">{t('linkReady')}</p>
      <div class="flex min-w-0 items-start gap-2 rounded-xl border border-line bg-surface-2 px-3 py-2">
        <code class="min-w-0 flex-1 whitespace-normal font-mono text-code leading-relaxed text-ink [overflow-wrap:anywhere]" data-testid="files-link-url">{linkResult.url}</code>
        <CopyButton class={buttonClass('subtle', 'xs')} value={() => linkResult.url} testid="files-link-copy" label={t('linkCopy')} />
      </div>
      <Notice tone="info">{linkResult.password ? t('linkPasswordSent') : t('linkSendHint')}</Notice>
    </div>
  {:else if linking}
    <div class="grid gap-3">
      {#if linking.submission.kind === 'creating'}
        {@const moving = linking.submission.progress}
        <Progress value={moving?.total ? moving.done : null} max={moving?.total || 100} label={t(moving?.stage === 'downloading' ? 'linkDownloading' : moving?.stage === 'uploading' ? 'linkUploading' : 'linkPreparing')} testid="files-link-progress" />
      {/if}
      <Notice tone="info">{t('linkHint')}</Notice>
      {#if linking.remote}<Notice tone="info" icon="cloud-down" testid="files-link-remote">{t('linkFromCloud')}</Notice>{/if}
      {@render costQuote()}
      <fieldset disabled={busy} class="grid min-w-0 gap-3">
      <div class="grid gap-1 text-callout text-muted">
        {t('linkDays')}
        <Select bind:value={() => String(linking?.days ?? 7), (next) => linking && (linking.days = Number(next))} options={[{ value: '1', label: t('days1') }, { value: '7', label: t('days7') }, { value: '30', label: t('days30') }]} label={t('linkDays')} testid="files-link-days" class="w-full" />
      </div>
      <label class="grid gap-1 text-callout text-muted">
        {t('linkMaxDownloads')}
        <input type="number" min="0" max="1000000" bind:value={linking.maxDownloads} class="text-body text-ink" data-testid="files-link-max" />
      </label>
      <SecretInput disabled={busy} label={t('linkPassword')} hint={t(linkPasswordShort ? 'localPasswordLength' : 'linkPasswordHint')} bind:value={linking.password} testid="files-link-password" />
      <div class="grid gap-1.5">
        <Checkbox bind:checked={linking.showProfile} disabled={busy} descriptionId="files-link-profile-hint" testid="files-link-profile">{t('linkShowProfile')}</Checkbox>
        <p id="files-link-profile-hint" class="text-callout text-muted">{t('linkShowProfileHint')}</p>
      </div>
      </fieldset>
      {#if linkError}<Notice tone="danger">{linkError}</Notice>{/if}
    </div>
  {/if}
  {#snippet footer()}
    <span class="flex-1"></span>
    {#if linkResult}
      <button class={buttonClass('primary')} onclick={() => (linking = null)}>{t('done')}</button>
    {:else}
      <button class={buttonClass('ghost')} onclick={() => (linking = null)}>{t('cancel')}</button>
      <button class={buttonClass('primary')} disabled={busy || quoting || !quote || linkPasswordShort} onclick={createLink} data-testid="files-link-create"><Icon name="link" />{t('createLink')}</button>
    {/if}
  {/snippet}
</Dialog>

<Dialog bind:open={mounting} title={t('mountTitle')} icon="drive" testid="files-mount-dialog">
  <p class="text-body leading-relaxed">{t('mountHint')}</p>
  {#if mount?.os === 'macos' || mount?.os === 'windows' || mount?.os === 'linux'}
    <Notice tone="warn" class="mt-3">{t(mount.os === 'macos' ? 'mountNoteMacos' : mount.os === 'windows' ? 'mountNoteWindows' : 'mountNoteLinux')}</Notice>
  {/if}
  {#snippet footer()}
    <span class="flex-1"></span>
    <button class={buttonClass('ghost')} onclick={() => (mounting = false)}>{t('cancel')}</button>
    <button class={buttonClass('primary')} disabled={busy} onclick={mountDisk} data-testid="files-mount-confirm"><Icon name="drive" />{t('mountDisk')}</button>
  {/snippet}
</Dialog>

<Dialog bind:open={() => !!sharing, (next) => !next && (sharing = null)} title={t('shareToChannel')} description={sharing?.name} icon="send" testid="files-share-dialog">
  {#if sharing}
    <div class="grid gap-3">
      <Notice tone="info">{t('shareHint')}</Notice>
      {@render costQuote()}
      <div class="grid gap-1 text-callout text-muted">
        {t('chooseChannel')}
        <Select bind:value={sharing.channel} options={sharing.channels.map((c) => ({ value: c.id, label: c.name }))} placeholder={t('pickChannel')} label={t('chooseChannel')} testid="files-share-channel" class="w-full" />
      </div>
      <label class="grid gap-1 text-callout text-muted">{t('body')}<textarea bind:value={sharing.text} rows="3" class="text-body text-ink"></textarea></label>
    </div>
  {/if}
  {#snippet footer()}
    <span class="flex-1"></span>
    <button class={buttonClass('ghost')} onclick={() => (sharing = null)}>{t('cancel')}</button>
    <button class={buttonClass('primary')} disabled={busy || quoting || !quote || !sharing?.channel} onclick={share} data-testid="files-share-send"><Icon name="send" class="rtl:-scale-x-100" />{t('share')}</button>
  {/snippet}
</Dialog>

<Dialog bind:open={() => !!deletingCloud, (next) => !next && (deletingCloud = null)} title={t('deleteCloudTitle', { n: deletingCloud?.length ?? 0 })} icon="cloud-off" tone="danger" testid="files-cloud-delete-dialog">
  <p class="text-body leading-relaxed">{t('storageConfirmHint')}</p>
  {#snippet footer()}
    <span class="flex-1"></span>
    <button class={buttonClass('ghost')} onclick={() => (deletingCloud = null)}>{t('cancel')}</button>
    <button class={buttonClass('danger')} disabled={busy} onclick={deleteCloud} data-testid="files-cloud-delete-confirm"><Icon name="cloud-off" />{t('deleteForever')}</button>
  {/snippet}
</Dialog>

<Dialog bind:open={() => !!changedCopy, (next) => !next && (changedCopy = null)} title={t('copyChanged', { name: changedCopy?.name ?? '' })} description={t('copyChangedHint')} icon="edit" tone="warn" testid="files-copy-changed">
  <p class="truncate font-mono text-code text-faint" dir="ltr">{changedCopy?.path}</p>
  {#snippet footer()}
    <span class="flex-1"></span>
    <button class={buttonClass('ghost')} disabled={busy} onclick={() => settleCopy(false)}>{t('discardChange')}</button>
    <button class={buttonClass('primary')} disabled={busy} onclick={() => settleCopy(true)} data-testid="files-copy-save"><Icon name="history" />{t('saveAsVersion')}</button>
  {/snippet}
</Dialog>

{#if lightboxOpen}
  {#await import('../components/FileLightbox.svelte') then { default: FileLightbox }}
    <FileLightbox
      bind:open={lightboxOpen}
      items={lightboxItems}
      bind:activeKey={lightboxKey}
      showFilter={!versionPreview}
      onActiveChange={(item) => {
        if (!versionPreview && item.source.source === 'library' && (selected.length !== 1 || selected[0] !== item.source.id)) {
          selected = [item.source.id]
          anchor = item.source.id
        }
      }}
      onDownload={(item) => {
        if (item.source.source === 'library') void exportFile(item.source.id, item.source.version ?? null, item.name)
      }}
      onOpen={(item) => {
        if (item.source.source === 'library') open(item.source.id, item.source.version ?? null)
      }}
      onNearbyShare={(item) => {
        if (item.source.source === 'library') {
          lightboxOpen = false
          openNearbySend([{ file_id: item.source.id, version_id: item.source.version ?? null, name: item.name, size: item.size }])
        }
      }}
      onShareLink={standalone ? undefined : (item) => {
        if (item.source.source === 'library') {
          lightboxOpen = false
          askLink(item.source.id, item.source.version ?? null, item.name, item.status === 'cloud_only')
        }
      }}
    />
  {/await}
{/if}

{#if nearby}
  {#await import('./NearbyShare.svelte') then { default: NearbyShare }}
    <NearbyShare
      workspace={status?.account && status?.device_id ? `${status.account}.${status.device_id}` : undefined}
      bind:open={() => !!nearby, (next) => !next && (nearby = null)}
      mode={nearby?.mode ?? 'receive'}
      files={nearby?.files ?? []}
      initialFolder={nearby?.folder ?? ROOT}
    />
  {/await}
{/if}
