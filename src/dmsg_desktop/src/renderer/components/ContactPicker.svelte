<script lang="ts">
  import Avatar from './Avatar.svelte'
  import Dialog from './Dialog.svelte'
  import HighlightText from './HighlightText.svelte'
  import type { HighlightSpan } from './highlight'
  import Icon from './Icon.svelte'
  import Pill from './page/Pill.svelte'
  import TextField from './TextField.svelte'
  import { buttonClass, cn } from './ui'
  import { t } from '../i18n/index.svelte'
  import { call } from '../rpc'

  export interface ContactPickerHit {
    entry: {
      id: string
      record: {
        nickname: string
        display_name?: string | null
        groups: string[]
        blocked: boolean
        dmsg?: { account_id: string; pinned_handle?: string | null; verified_at?: number | null } | null
        external_emails: { address: string }[]
      }
    }
    name_spans?: HighlightSpan[]
    match_field?: string | null
    match_value?: string | null
  }

  let {
    open = $bindable(false),
    mode = 'dmsg',
    onPick
  }: {
    open?: boolean
    mode?: 'all' | 'dmsg' | 'external'
    onPick: (picked: {
      contactId: string
      label: string
      accountId?: string
      handle?: string
      email?: string
    }) => void
  } = $props()

  let query = $state('')
  let hits = $state<ContactPickerHit[]>([])
  let busy = $state(false)
  let activeIndex = $state(0)
  let seq = 0

  function effectiveName(rec: ContactPickerHit['entry']['record']): string {
    if (rec.nickname.trim()) return rec.nickname.trim()
    if (rec.display_name?.trim()) return rec.display_name.trim()
    if (rec.dmsg?.pinned_handle) return `@${rec.dmsg.pinned_handle}`
    if (rec.external_emails[0]?.address) return rec.external_emails[0].address
    return rec.dmsg?.account_id ?? ''
  }

  async function search(term: string) {
    const mySeq = ++seq
    busy = true
    try {
      const filter = mode === 'dmsg' ? 'dmsg' : mode === 'external' ? 'external' : 'all'
      const res = await call<ContactPickerHit[]>('contacts/search', {
        query: term,
        filter,
        limit: 50
      })
      if (mySeq !== seq) return
      hits = res.filter((h) => !h.entry.record.blocked)
      activeIndex = 0
    } catch {
      if (mySeq === seq) hits = []
    } finally {
      if (mySeq === seq) busy = false
    }
  }

  $effect(() => {
    if (!open) return
    void search(query)
  })

  function choose(hit: ContactPickerHit) {
    const rec = hit.entry.record
    onPick({
      contactId: hit.entry.id,
      label: effectiveName(rec),
      accountId: rec.dmsg?.account_id,
      handle: rec.dmsg?.pinned_handle ?? undefined,
      email: rec.external_emails[0]?.address
    })
    open = false
  }

  function onKeydown(event: KeyboardEvent) {
    if (!hits.length) return
    if (event.key === 'ArrowDown') {
      event.preventDefault()
      activeIndex = (activeIndex + 1) % hits.length
    } else if (event.key === 'ArrowUp') {
      event.preventDefault()
      activeIndex = (activeIndex - 1 + hits.length) % hits.length
    } else if (event.key === 'Enter' && hits[activeIndex]) {
      event.preventDefault()
      choose(hits[activeIndex])
    }
  }
</script>

<Dialog bind:open title={t('contactsPickerLabel')} icon="profile" testid="contact-picker-dialog">
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="grid gap-3" onkeydown={onKeydown}>
    <TextField
      bind:value={query}
      label={t('contactsPickerLabel')}
      hideLabel
      placeholder={t('contactsPickerPlaceholder')}
      data-testid="contact-picker-search"
    />

    <div class="max-h-72 overflow-y-auto rounded-lg border border-line bg-surface divide-y divide-line" role="listbox">
      {#if hits.length === 0 && !busy}
        <p class="px-4 py-8 text-center text-callout text-muted">{t('contactsPickerEmpty')}</p>
      {:else}
        {#each hits as hit, idx (hit.entry.id)}
          {@const rec = hit.entry.record}
          {@const name = effectiveName(rec)}
          {@const sub = rec.dmsg?.pinned_handle ? `@${rec.dmsg.pinned_handle}` : (rec.external_emails[0]?.address ?? rec.dmsg?.account_id ?? '')}
          <button
            type="button"
            role="option"
            aria-selected={idx === activeIndex}
            class={cn(
              'flex w-full items-center gap-2.5 px-3 py-2 text-start outline-none transition-colors duration-100',
              idx === activeIndex ? 'bg-pale text-ink' : 'hover:bg-wash text-ink-2'
            )}
            onclick={() => choose(hit)}
          >
            <Avatar id={rec.dmsg?.account_id ?? hit.entry.id} {name} size="sm" person />
            <span class="min-w-0 flex-1">
              <span class="block truncate text-body font-medium text-ink">
                <HighlightText text={name} spans={hit.name_spans} />
              </span>
              <span class="block truncate text-caption text-muted" dir="ltr">{sub}</span>
            </span>
            {#if rec.dmsg}
              <Pill tone="ok">dMsg</Pill>
            {/if}
            {#if rec.external_emails.length > 0}
              <Pill tone="neutral">{t('contactsTabExternal')}</Pill>
            {/if}
            {#if rec.dmsg?.verified_at}
              <Icon name="check" class="size-3.5 shrink-0 text-ok" />
            {/if}
          </button>
        {/each}
      {/if}
    </div>
  </div>
  {#snippet footer()}
    <button type="button" class={buttonClass('secondary')} onclick={() => (open = false)}>
      {t('cancel')}
    </button>
  {/snippet}
</Dialog>
