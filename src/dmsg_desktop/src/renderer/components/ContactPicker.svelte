<script lang="ts">
  import Avatar from './Avatar.svelte'
  import Dialog from './Dialog.svelte'
  import HighlightText from './HighlightText.svelte'
  import type { HighlightSpan } from './highlight'
  import Notice from './page/Notice.svelte'
  import Pill from './page/Pill.svelte'
  import TextField from './TextField.svelte'
  import { buttonClass, cn } from './ui'
  import { t } from '../i18n/index.svelte'
  import { call, errorText } from '../rpc'
  import { visibleDmsgHandle } from '../views/email/recipients'

  export interface ContactPickerHit {
    entry: {
      id: string
      record: {
        nickname: string
        display_name?: string | null
        groups: string[]
        blocked: boolean
        dmsg?: { account_id: string; pinned_handle?: string | null; display_handle?: string | null; verified_at?: number | null } | null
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
  let opener: HTMLElement | null = null
  let error = $state('')
  let seq = 0
  const uid = $props.id()
  const options = $derived(hits.flatMap(hit => {
    const rec = hit.entry.record
    const destinations: {hit: ContactPickerHit; value: string; address: string; external: boolean}[] = []
    const handle = visibleDmsgHandle(rec.dmsg?.pinned_handle, rec.dmsg?.display_handle)
    if (mode !== 'external' && rec.dmsg) destinations.push({ hit, value: rec.dmsg.account_id, address: handle ? `@${handle}` : rec.dmsg.account_id, external: false })
    if (mode !== 'dmsg') for (const { address } of rec.external_emails) destinations.push({ hit, value: address, address, external: true })
    const matched = hit.match_field === 'email' ? hit.match_value?.toLowerCase() : undefined
    if (matched) destinations.sort((left, right) => Number(right.value.toLowerCase() === matched) - Number(left.value.toLowerCase() === matched))
    return destinations
  }))

  function effectiveName(rec: ContactPickerHit['entry']['record']): string {
    if (rec.nickname.trim()) return rec.nickname.trim()
    if (rec.display_name?.trim()) return rec.display_name.trim()
    const handle = visibleDmsgHandle(rec.dmsg?.pinned_handle, rec.dmsg?.display_handle)
    if (handle) return `@${handle}`
    if (rec.external_emails[0]?.address) return rec.external_emails[0].address
    return rec.dmsg?.account_id ?? ''
  }

  async function search(term: string) {
    const mySeq = ++seq
    busy = true
    error = ''
    hits = []
    try {
      const res = await call<ContactPickerHit[]>('contacts/search', {
        query: term,
        filter: mode,
        limit: 50
      })
      if (mySeq !== seq) return
      hits = res.filter((h) => !h.entry.record.blocked)
      activeIndex = 0
    } catch (e) {
      if (mySeq === seq) error = errorText(e)
    } finally {
      if (mySeq === seq) busy = false
    }
  }

  $effect(() => {
    if (!open) {
      query = ''
      hits = []
      return
    }
    if (!opener) opener = document.activeElement instanceof HTMLElement ? document.activeElement : null
    void search(query)
    return () => { seq++ }
  })

  function choose(option: typeof options[number]) {
    const rec = option.hit.entry.record
    onPick({
      contactId: option.hit.entry.id, label: effectiveName(rec),
      accountId: option.external ? undefined : option.value,
      handle: option.external ? undefined : visibleDmsgHandle(rec.dmsg?.pinned_handle, rec.dmsg?.display_handle),
      email: option.external ? option.value : undefined
    })
    open = false
  }

  function onKeydown(event: KeyboardEvent) {
    if (event.isComposing || busy || !options.length) return
    if (event.key === 'Enter') {
      event.preventDefault()
      choose(options[activeIndex])
      return
    }
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return
    event.preventDefault()
    activeIndex = (activeIndex + (event.key === 'ArrowDown' ? 1 : -1) + options.length) % options.length
    document.getElementById(`${uid}-${activeIndex}`)?.scrollIntoView({block: 'nearest'})
  }
</script>

<Dialog bind:open title={t('contactsPickerLabel')} icon="profile" testid="contact-picker-dialog"
  onCloseAutoFocus={event => { if (opener?.isConnected) { event.preventDefault(); opener.focus() }; opener = null }}
  onOpenAutoFocus={event => { event.preventDefault(); document.getElementById(uid)?.focus() }}>
  <div class="grid gap-3">
    <TextField id={uid} bind:value={query} label={t('contactsPickerLabel')} hideLabel
      role="combobox" aria-autocomplete="list" aria-expanded="true" aria-controls={`${uid}-list`}
      aria-activedescendant={options.length ? `${uid}-${activeIndex}` : undefined}
      placeholder={t('contactsPickerPlaceholder')} data-testid="contact-picker-search" onkeydown={onKeydown} />
    {#if error}
      <Notice tone="danger">{error}{#snippet action()}<button class={buttonClass('subtle','sm')} onclick={() => search(query)}>{t('retry')}</button>{/snippet}</Notice>
    {:else if busy || !options.length}
      <p role="status" class="px-4 py-5 text-center text-callout text-muted">{busy ? t('loading') : t('contactsPickerEmpty')}</p>
    {/if}
    <div id={`${uid}-list`} class="max-h-72 overflow-y-auto divide-y divide-line" role="listbox" aria-label={t('contacts')} aria-busy={busy}>
      {#each options as option, idx (option.hit.entry.id + ':' + option.value)}
        {@const rec = option.hit.entry.record}
        {@const name = effectiveName(rec)}
        <button id={`${uid}-${idx}`} type="button" role="option" tabindex="-1"
          aria-selected={idx === activeIndex} onclick={() => choose(option)}
          class={cn('flex w-full items-center gap-2.5 rounded-md px-3 py-2 text-start', idx === activeIndex ? 'bg-pale text-ink' : 'hover:bg-wash text-ink-2')}>
          <Avatar id={rec.dmsg?.account_id ?? option.hit.entry.id} {name} size="sm" person />
          <span class="min-w-0 flex-1">
            <span class="block truncate text-body font-medium"><HighlightText text={name} spans={option.hit.name_spans} /></span>
            <bdi dir="ltr" class="block truncate text-caption text-muted">{option.address}</bdi>
          </span>
          <Pill tone={option.external ? 'neutral' : 'ok'}>{option.external ? t('contactsTabExternal') : 'dMsg'}</Pill>
        </button>
      {/each}
    </div>
  </div>
  {#snippet footer()}<button type="button" class={buttonClass('secondary', 'md', 'ms-auto')} onclick={() => (open = false)}>{t('cancel')}</button>{/snippet}
</Dialog>
