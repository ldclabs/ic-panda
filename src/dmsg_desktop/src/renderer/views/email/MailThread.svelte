<script lang="ts" module>
  import type { EmailFolder } from './actions'

  export interface ThreadRow {
    email_id: string
    from: string
    subject: string
    snippet: string
    date_ms: number
    folder: EmailFolder
    source: string
    sender_account?: string
    to?: string[]
    has_attachments: boolean
  }
</script>

<script lang="ts">
  import Avatar from '../../components/Avatar.svelte'
  import Icon from '../../components/Icon.svelte'
  import Select from '../../components/Select.svelte'
  import { buttonClass } from '../../components/ui'
  import { locale, t } from '../../i18n/index.svelte'
  import { when } from '../../rpc'

  let { rows, current, displayPeer, onOpen }: {
    rows: ThreadRow[]
    current: string
    displayPeer: (row: ThreadRow) => string
    onOpen: (id: string) => void
  } = $props()

  // The daemon returns the conversation in chronological order, across folders.
  const triggerId = $props.id()
  const index = $derived(rows.findIndex(row => row.email_id === current))
  const position = $derived(`${index + 1} / ${rows.length}`)
  const options = $derived(rows.map(row => ({ value: row.email_id, label: row.from || row.subject })))
  const date = $derived(new Intl.DateTimeFormat(locale(), { dateStyle: 'short', timeStyle: 'short' }))

  function step(to: number) {
    if (!rows[to]) return
    // At either end the pressed button disappears or becomes disabled.
    if (to === 0 || to === rows.length - 1) document.getElementById(triggerId)?.focus({ preventScroll: true })
    onOpen(rows[to].email_id)
  }
</script>

{#if index >= 0}
  <nav aria-label={t('emailThread')} data-testid="email-thread"
    class="sticky -top-4 z-10 mx-auto -mt-4 mb-3 flex w-full max-w-3xl shrink-0 items-center gap-2 border-b border-line bg-paper py-1.5">
    <Select id={triggerId} value={current} {options} focusSelected onChange={onOpen} testid="email-thread-select"
      label={`${t('emailThread')} · ${position}`} class={buttonClass('ghost', 'sm', '-ms-2 min-w-0 shrink text-ink')}>
      {#snippet trigger()}
        <Icon name="history" class="text-muted" />
        <span class="truncate">{t('emailThread')}</span>
        <bdi dir="ltr" class="tabular-nums text-muted" aria-live="polite">{position}</bdi>
      {/snippet}
      {#snippet optionContent(option, i)}
        {@const row = rows[i]}
        {@const sent = row.folder === 'sent' || row.source === 'sent'}
        {@const peer = displayPeer(row)}
        <span class="flex w-90 min-w-0 items-center gap-2.5" data-testid={`email-thread-${option.value}`}>
          {#if sent}
            <span class="grid size-7 shrink-0 place-items-center rounded-full bg-paper-dim text-muted"><Icon name="send" class="rtl:-scale-x-100" /></span>
          {:else}
            <Avatar id={row.sender_account || row.from} name={peer} size="sm" class="size-7" person />
          {/if}
          <span class="flex min-w-0 flex-1 flex-col">
            <span class="flex min-w-0 items-center gap-1.5 leading-5">
              {#if sent}<span class="shrink-0 font-medium">{t('you')}</span><Icon name="forward" label={t('emailToLabel')} class="size-3.5 text-muted" />{/if}
              <bdi title={peer} class={sent ? 'min-w-0 flex-1 truncate text-callout text-muted' : 'min-w-0 flex-1 truncate font-medium'}>{peer}</bdi>
              {#if sent && row.to && row.to.length > 1}<bdi class="text-caption text-muted">+{row.to.length - 1}</bdi>{/if}
              {#if row.has_attachments}<Icon name="attach" class="size-3.5 text-muted" label={t('emailAttachmentsTitle')} />{/if}
              <time class="shrink-0 text-caption tabular-nums text-muted whitespace-nowrap" title={when(row.date_ms)}>{date.format(row.date_ms)}</time>
            </span>
            <bdi class="truncate text-callout leading-4.5 font-normal text-muted">{row.snippet || row.subject || t('emailNoSubject')}</bdi>
          </span>
        </span>
      {/snippet}
    </Select>

    <div class="@container flex min-w-0 flex-1 items-center justify-end">
      {#if index < rows.length - 1}
        <button class={buttonClass('ghost', 'xs', 'min-w-0 shrink text-forest')} onclick={() => step(rows.length - 1)}
          data-testid="email-thread-latest"><span class="truncate">{t('jumpToLatest')}</span></button>
      {/if}
      <button class={buttonClass('ghost', 'sm', 'px-2')} disabled={index === 0} title={t('emailPrevious')} aria-label={t('emailPrevious')}
        onclick={() => step(index - 1)} data-testid="email-thread-previous">
        <Icon name="chevron-down" class="rotate-180" /><span class="hidden @min-[420px]:inline">{t('emailPrevious')}</span>
      </button>
      <button class={buttonClass('ghost', 'sm', 'px-2')} disabled={index === rows.length - 1} title={t('emailNext')} aria-label={t('emailNext')}
        onclick={() => step(index + 1)} data-testid="email-thread-next">
        <Icon name="chevron-down" /><span class="hidden @min-[420px]:inline">{t('emailNext')}</span>
      </button>
    </div>
  </nav>
{/if}
