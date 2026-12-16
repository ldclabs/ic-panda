<script lang="ts">
  import HighlightText from '../../components/HighlightText.svelte'
  import Icon from '../../components/Icon.svelte'
  import { cn } from '../../components/ui'
  import { t } from '../../i18n/index.svelte'
  import { ago, size } from '../../rpc'
  import { carries, DRAG_TYPE, draggedIds, fileIcon, statusIcon, statusLabel, statusOf, statusTone } from './files'

  /**
   * One row of a folder: a file with its status, or a folder. Click selects,
   * ⌘-click adds to the selection, double-click opens; right-click opens the
   * list's shared TargetMenu. Rows drag into folders, of the tree or of the
   * list, and a folder row takes files dropped from the system too.
   */
  let {
    entry,
    folder = false,
    selected,
    focusable,
    unlocked,
    showPath = false,
    onSelect,
    onActivate,
    onDropMove,
    onDropFiles,
    dragIds
  }: {
    entry: any
    folder?: boolean
    selected: boolean
    focusable: boolean
    unlocked: boolean
    showPath?: boolean
    onSelect: (event: MouseEvent) => void
    onActivate?: () => void
    onDropMove: (ids: string[]) => void
    onDropFiles: (files: File[]) => void
    dragIds: () => string[]
  } = $props()

  let over = $state(false)

  const status = $derived(statusOf(entry.status))
  const tones: Record<string, string> = { neutral: 'text-faint', forest: 'text-forest', gem: 'text-gem', warn: 'text-warn', danger: 'text-danger', ok: 'text-ok' }
  const where = $derived((entry.path ?? []).join(' / ') || t('library'))

  function onDragStart(event: DragEvent) {
    if (!unlocked) return event.preventDefault()
    event.dataTransfer?.setData(DRAG_TYPE, JSON.stringify(dragIds()))
    event.dataTransfer!.effectAllowed = 'move'
  }

  function onDragOver(event: DragEvent) {
    if (!folder || !unlocked || !carries(event)) return
    event.preventDefault()
    event.stopPropagation()
    event.dataTransfer!.dropEffect = event.dataTransfer!.types.includes('Files') ? 'copy' : 'move'
    over = true
  }

  /** Library rows move into the folder; system files are added to it. */
  function onDrop(event: DragEvent) {
    if (!folder || !unlocked || !carries(event)) return
    event.preventDefault()
    event.stopPropagation()
    over = false
    if (event.dataTransfer?.types.includes(DRAG_TYPE)) {
      const ids = draggedIds(event).filter((id) => id !== entry.id)
      if (ids.length) onDropMove(ids)
    } else {
      const files = Array.from(event.dataTransfer?.files ?? [])
      if (files.length) onDropFiles(files)
    }
  }
</script>

<li>
  <button
    type="button"
    onclick={onSelect}
    oncontextmenu={onSelect}
    ondblclick={onActivate}
    class={cn(
      'group grid w-full grid-cols-[auto_1fr_auto] items-center gap-2.5 rounded-lg px-2 py-1.5 text-start outline-none transition-colors duration-100 focus-visible:ring-3 focus-visible:ring-focus/35',
      selected ? 'bg-pale' : 'hover:bg-wash',
      over && 'ring-2 ring-forest/60'
    )}
    draggable={unlocked}
    ondragstart={onDragStart}
    ondragover={onDragOver}
    ondragleave={() => (over = false)}
    ondrop={onDrop}
    data-id={entry.id}
    data-kind={folder ? 'folder' : 'file'}
    aria-current={selected ? 'true' : undefined}
    tabindex={focusable ? 0 : -1}
  >
    <span class="grid size-8 shrink-0 place-items-center rounded-lg bg-forest/12 text-forest [&_svg]:size-[18px]">
      <Icon name={folder ? 'folder' : fileIcon(entry.mime)} />
    </span>
    <span class="min-w-0">
      <span class="block truncate text-body leading-snug font-medium text-ink">
        <HighlightText text={entry.name} spans={entry._nameSpans} />
      </span>
      <span class="block truncate text-callout leading-snug text-muted">
        {#if showPath}<bdi title={where}><HighlightText text={where} spans={entry._pathSpans} /></bdi> ·{/if}
        {#if entry._matchField === 'tag' && entry._matchValue}#{entry._matchValue} · {/if}
        {#if folder}
          {ago(entry.updated_at)}
        {:else}
          {size(entry.size)}{entry.versions > 1 ? ` · ${t('versionCount', { n: entry.versions })}` : ''} · {ago(entry.updated_at)}
        {/if}
      </span>
    </span>
    <span class="flex items-center gap-1.5 text-faint">
      {#if entry.starred}<Icon name="starred" class="size-3 text-gem" />{/if}
      {#if !folder}
        <span class={cn('grid size-6 place-items-center', tones[statusTone[status]])} title={t(statusLabel[status])} data-status={status}>
          <Icon name={statusIcon[status]} class={cn('size-4', status === 'backing_up' && 'animate-pulse')} />
          <span class="sr-only">{t(statusLabel[status])}</span>
        </span>
      {/if}
    </span>
  </button>
</li>
