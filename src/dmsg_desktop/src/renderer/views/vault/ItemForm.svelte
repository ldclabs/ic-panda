<script lang="ts">
  import DateInput from '../../components/DateInput.svelte'
  import TextField from '../../components/TextField.svelte'
  import { validDateText, type TextInputType } from '../../components/form-values'
  import { DropdownMenu } from 'bits-ui'
  import type { VaultCheckpoint } from './checkpoint.svelte'
  import Notice from '../../components/page/Notice.svelte'
  import { tick, untrack } from 'svelte'
  import { localeDir } from '../../../shared/locales'
  import Icon from '../../components/Icon.svelte'
  import SecretInput from '../../components/SecretInput.svelte'
  import TagInput from '../../components/TagInput.svelte'
  import { toast } from '../../components/toast.svelte'
  import Tooltip from '../../components/Tooltip.svelte'
  import { iconButtonClass, buttonClass, cn, menuContentClass, menuItemClass } from '../../components/ui'
  import { locale, t } from '../../i18n/index.svelte'
  import { bridge, call, code, errorText, size } from '../../rpc'
  import FilePicker from './FilePicker.svelte'
  import {
    drafts as toDrafts,
    fieldChanges,
    fieldLabel,
    fieldName,
    fieldTypeIcon,
    fieldTypeLabel,
    fieldTypes,
    generates,
    isHidden,
    isMultiline,
    type Draft,
    type Field,
    type FieldType,
    type ItemType
  } from './vault'

  /**
   * An item's form, new or edited: the title, its fields in order (each
   * with a label, a section and a value fit for its type), notes, tags and
   * attached library files. In an edit a hidden value already saved stays
   * in the daemon: it is kept, replaced or cleared, never loaded here.
   * `dirty` tells the view whether leaving would lose something.
   */
  let {
    kind,
    checkpoint,
    target = null,
    base = null,
    initial,
    edit = false,
    busy = false,
    dirty = $bindable(false),
    valid = $bindable(false),
    onSubmit,
    onCancel
  }: {
    kind: ItemType
    checkpoint?: VaultCheckpoint
    target?: string | null
    base?: string | null
    initial: { title: string; tags: string[]; notes: string; fields: Field[]; files: string[] }
    edit?: boolean
    busy?: boolean
    dirty?: boolean
    valid?: boolean
    onSubmit: (changes: Record<string, unknown>) => void
    onCancel?: () => void
  } = $props()

  // The form starts from `initial` once; later changes of it are the view's.
  const start = untrack(() => ({ ...initial, edit }))
  const restored = untrack(() => checkpoint?.draft?.item_id === target ? checkpoint.form : null)
  const values = restored ? JSON.parse(restored.input) : {
    ...start, tags: [...start.tags], files: [...start.files], fields: start.edit ? toDrafts(start.fields) : start.fields.map(f => ({ ...f }))
  }
  let title = $state<string>(values.title)
  let tags = $state<string[]>(values.tags)
  let notes = $state<string>(values.notes)
  let files = $state<string[]>(values.files)
  let fields = $state<Draft[]>(values.fields)
  let sectionOpen = $state<Set<number>>(new Set(start.fields.flatMap((f, i) => (f.section ? [i] : []))))
  let names = $state<Record<string, string>>({})
  let picking = $state(false)
  let list = $state<HTMLElement | null>(null)
  let titleInput: HTMLInputElement

  export function focusTitle() {
    titleInput?.focus()
  }

  const snapshot = (value: unknown) => JSON.stringify(value)
  const first = restored?.initial ?? snapshot({ title: start.title, tags: start.tags, notes: start.notes, files: start.files, fields: start.edit ? toDrafts(start.fields) : start.fields })
  $effect(() => {
    const input = snapshot({ title, tags, notes, files, fields })
    dirty = input !== first
    untrack(() => checkpoint?.update(kind, input, first, target, base))
  })

  // Attached files by name, each asked for once; one no longer in the library says so.
  const asked = new Set<string>()
  $effect(() => {
    for (const id of files)
      if (!asked.has(id)) {
        asked.add(id)
        void call('files/show', { id })
          .then((details: any) => (names = { ...names, [id]: `${details.file.name} · ${size(details.file.size)}` }))
          .catch(() => (names = { ...names, [id]: t('fileMissing') }))
      }
  })

  export function submit() {
    if (!title.trim() || busy || !datesValid || edit && !dirty) return
    onSubmit({ title: title.trim(), tags, notes, files, fields: fieldChanges(fields) })
  }

  async function add(type: FieldType) {
    fields = [...fields, { id: '', type, label: '', section: '', value: '' }]
    await tick()
    list?.querySelector<HTMLInputElement>(`[data-index="${fields.length - 1}"] input[data-label]`)?.focus()
  }

  // An open section input follows its field when fields move or go.
  function move(i: number, by: number) {
    const j = i + by
    if (j < 0 || j >= fields.length) return
    const next = [...fields]
    ;[next[i], next[j]] = [next[j], next[i]]
    fields = next
    sectionOpen = new Set([...sectionOpen].map((k) => (k === i ? j : k === j ? i : k)))
  }

  function remove(i: number) {
    fields = fields.filter((_, k) => k !== i)
    sectionOpen = new Set([...sectionOpen].filter((k) => k !== i).map((k) => (k > i ? k - 1 : k)))
  }

  function set(i: number, patch: Partial<Draft>) {
    fields = fields.map((f, k) => (k === i ? { ...f, ...patch } : f))
  }

  async function scan(i: number, source: 'file' | 'clipboard') {
    try {
      const found = await bridge<{ uri: string } | null>(() => window.dmsg.vaultOtpScan(source))
      if (found) set(i, { value: found.uri, hiddenState: 'change' })
    } catch (e) {
      toast(() => (code(e) === 'NOT_FOUND' ? t('noQrFound') : errorText(e)))
    }
  }

  async function keygen() {
    try {
      const key: any = await call('vault/ssh_keygen', { comment: title.trim() })
      for (const [id, value] of [
        ['private_key', key.private_key],
        ['public_key', key.public_key],
        ['fingerprint', key.fingerprint]
      ]) {
        const at = fields.findIndex((f) => f.id === id)
        if (at >= 0) set(at, { value, hiddenState: isHidden(fields[at]) ? 'change' : undefined })
      }
    } catch (e) {
      toast(() => errorText(e))
    }
  }

  export function onKey(event: KeyboardEvent) {
    if (event.isComposing) return
    if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
      event.preventDefault()
      submit()
    // Modal forms let Dialog manage the topmost popover; inline editing closes here.
    } else if (event.key === 'Escape' && onCancel && !picking && !event.defaultPrevented) {
      event.stopPropagation()
      onCancel()
    }
  }

  const inputType: Partial<Record<FieldType, TextInputType>> = { url: 'url', email: 'email', phone: 'tel' }
  const datesValid = $derived(fields.every((field) => !field.value || !['date', 'month'].includes(field.type) || validDateText(field.value, field.type as 'date' | 'month')))
  $effect(() => { valid = !!title.trim() && datesValid })
  const placeholder = (field: Draft) => (fieldLabel[field.id] ? t(fieldLabel[field.id]) : t('fieldLabelHint'))
</script>

{#snippet value(field: Draft, i: number)}
  {@const name = fieldName(field, t) || t(fieldTypeLabel[field.type])}
  {#if isHidden(field) && field.hiddenState === 'keep'}
    <div class="flex items-center gap-1.5 rounded-lg border border-dashed border-edge-soft px-2.5 py-1">
      <span class="min-w-0 flex-1 font-mono text-code tracking-[0.18em] text-faint">••••••••</span>
      <span class="text-caption text-faint">{t('savedValue')}</span>
      <button type="button" class={buttonClass('ghost', 'xs')} onclick={() => set(i, { hiddenState: 'change' })} data-testid="field-change">{t('change')}</button>
      <button type="button" class={buttonClass('ghost', 'xs', 'text-danger')} onclick={() => set(i, { hiddenState: 'clear' })} data-testid="field-clear">{t('clearValue')}</button>
    </div>
  {:else if isHidden(field) && field.hiddenState === 'clear'}
    <div class="flex items-center gap-1.5 rounded-lg border border-dashed border-danger/40 bg-danger-pale px-2.5 py-1 text-callout text-danger">
      <span class="min-w-0 flex-1">{t('willClear')}</span>
      <button type="button" class={buttonClass('ghost', 'xs')} onclick={() => set(i, { hiddenState: 'keep' })}>{t('undo')}</button>
    </div>
  {:else if field.type === 'otp'}
    <div class="grid gap-1.5">
      <SecretInput label={name} hideLabel bind:value={() => field.value, (next) => set(i, { value: next })} placeholder={t('otpHint')} testid={`field-${field.id || i}`} />
      <div class="flex flex-wrap gap-1">
        <button type="button" class={buttonClass('ghost', 'xs')} onclick={() => scan(i, 'file')} data-testid="otp-scan-file"><Icon name="scan" />{t('scanQrImage')}</button>
        <button type="button" class={buttonClass('ghost', 'xs')} onclick={() => scan(i, 'clipboard')} data-testid="otp-scan-clipboard"><Icon name="paste" />{t('scanQrClipboard')}</button>
      </div>
    </div>
  {:else if field.type === 'concealed'}
    <SecretInput
      label={name}
      hideLabel
      bind:value={() => field.value, (next) => set(i, { value: next })}
      placeholder={field.hiddenState === 'change' ? t('newSecretValue') : ''}
      generate={generates(field)}
      pin={field.id === 'pin'}
      multiline={isMultiline(field)}
      testid={`field-${field.id || i}`}
    />
  {:else if field.type === 'text' && isMultiline(field)}
    <textarea
      aria-label={name}
      value={field.value}
      oninput={(e) => set(i, { value: e.currentTarget.value })}
      rows={Math.min(10, Math.max(2, field.value.split('\n').length))}
      spellcheck="false"
      class={cn('text-body text-ink', ['public_key', 'fingerprint'].includes(field.id) && 'font-mono text-code')}
      data-testid={`field-${field.id || i}`}
    ></textarea>
  {:else if field.type === 'date' || field.type === 'month'}
    <DateInput label={name} mode={field.type} value={field.value} onChange={(value) => set(i, { value })} hideLabel testid={`field-${field.id || i}`} />
  {:else}
    <TextField hideLabel mono={['fingerprint', 'port'].includes(field.id)} label={name} type={inputType[field.type] ?? 'text'} value={field.value}
      oninput={(e) => set(i, { value: e.currentTarget.value })} spellcheck="false"
      dir={field.type === 'url' || field.type === 'email' ? 'ltr' : undefined}
      placeholder={field.type === 'url' ? 'https://' : ''} data-testid={`field-${field.id || i}`} />
  {/if}
{/snippet}

{#if checkpoint?.error}
  <Notice tone="danger">{checkpoint.error}
    {#snippet action()}<button class={buttonClass('subtle', 'xs')} onclick={() => checkpoint?.persist()}>{t('retry')}</button>{/snippet}
  </Notice>
{:else if checkpoint?.draft}
  <span role="status" class="text-caption text-muted">{checkpoint.saving ? t('waiting') : t('savedOnDevice')}</span>
{/if}
<!-- svelte-ignore a11y_no_noninteractive_element_interactions (Shortcuts bubble from the form controls.) -->
<fieldset class="m-0 grid min-w-0 gap-3 border-0 p-0" disabled={busy} onkeydown={onKey} data-testid="vault-form">
  <label class="grid gap-1 text-callout text-muted">
    {t('title')}
    <input bind:this={titleInput} bind:value={title} class="text-body text-ink" data-testid="vault-title" />
  </label>

  {#if kind === 'ssh'}
    <div class="flex items-center gap-2 rounded-xl border border-line bg-surface-2 px-3 py-2 text-callout text-muted">
      <Icon name="ssh" class="shrink-0" />
      <span class="min-w-0 flex-1">{t('sshKeygenHint')}</span>
      <button type="button" class={buttonClass('secondary', 'sm')} onclick={keygen} data-testid="ssh-keygen"><Icon name="generate" />{t('sshKeygen')}</button>
    </div>
  {/if}

  <!-- The fields are one group: a rule between them instead of a frame around each. -->
  <div bind:this={list} class="divide-y divide-line rounded-xl border border-line bg-surface" data-testid="vault-form-fields">
    {#each fields as field, i (i)}
      <div class="grid gap-1 px-2.5 py-2.5" data-index={i} data-field={field.id} data-type={field.type}>
        <div class="flex items-center gap-1.5">
          <input
            value={field.label}
            oninput={(e) => set(i, { label: e.currentTarget.value })}
            placeholder={placeholder(field)}
            aria-label={t('fieldLabel')}
            class="h-6 min-w-0 flex-1 border-transparent bg-transparent px-1 text-callout font-medium text-ink-2 shadow-none placeholder:text-ink-2 hover:border-edge-soft focus:border-forest"
            data-label
          />
          <span class="shrink-0 text-caption text-faint">{t(fieldTypeLabel[field.type])}</span>
          <DropdownMenu.Root dir={localeDir(locale())}>
            <DropdownMenu.Trigger class={iconButtonClass('ghost', 'md')} aria-label={t('moreActions') + ' · ' + (fieldName(field, t) || t(fieldTypeLabel[field.type]))} data-testid="field-menu">
              <Icon name="more" />
            </DropdownMenu.Trigger>
            <DropdownMenu.Portal>
              <DropdownMenu.Content align="end" sideOffset={4} class={cn(menuContentClass, 'min-w-44')}>
                <DropdownMenu.Item class={menuItemClass} disabled={i === 0} onSelect={() => move(i, -1)}>{t('moveUp')}</DropdownMenu.Item>
                <DropdownMenu.Item class={menuItemClass} disabled={i === fields.length - 1} onSelect={() => move(i, 1)}>{t('moveDown')}</DropdownMenu.Item>
                <DropdownMenu.Item class={menuItemClass} onSelect={() => (sectionOpen = new Set([...sectionOpen, i]))}>{t('setSection')}</DropdownMenu.Item>
                <DropdownMenu.Separator class="my-1 h-px bg-line" />
                <DropdownMenu.Item class={cn(menuItemClass, 'text-danger')} onSelect={() => remove(i)} data-testid="field-remove">{t('removeField')}</DropdownMenu.Item>
              </DropdownMenu.Content>
            </DropdownMenu.Portal>
          </DropdownMenu.Root>
        </div>
        {@render value(field, i)}
        {#if sectionOpen.has(i)}
          <label class="flex items-center gap-2 text-caption text-faint">
            {t('section')}
            <input value={field.section} oninput={(e) => set(i, { section: e.currentTarget.value })} class="h-6 min-w-0 flex-1 text-callout text-ink" />
          </label>
        {/if}
      </div>
    {/each}
  </div>

  <DropdownMenu.Root dir={localeDir(locale())}>
    <DropdownMenu.Trigger class={buttonClass('ghost', 'sm', 'justify-self-start text-forest')} data-testid="field-add">
      <Icon name="add" />{t('addField')}
    </DropdownMenu.Trigger>
    <DropdownMenu.Portal>
      <DropdownMenu.Content align="start" sideOffset={4} class={cn(menuContentClass, 'min-w-48')} data-testid="field-add-menu">
        {#each fieldTypes as type (type)}
          <DropdownMenu.Item class={menuItemClass} onSelect={() => add(type)} data-value={type}>
            <span class="flex items-center gap-2"><Icon name={fieldTypeIcon[type]} class="text-faint" />{t(fieldTypeLabel[type])}</span>
          </DropdownMenu.Item>
        {/each}
      </DropdownMenu.Content>
    </DropdownMenu.Portal>
  </DropdownMenu.Root>

  <label class="grid gap-1 text-callout text-muted">
    {t('notes')}
    <textarea bind:value={notes} rows={kind === 'note' ? 8 : 3} class="text-body text-ink" data-testid="vault-notes"></textarea>
  </label>
  <div class="grid gap-1 text-callout text-muted">{t('tags')}<TagInput bind:tags placeholder={t('tagsAdd')} maxLength={40} testid="vault-item-tags" /></div>

  <div class="grid gap-1.5 text-callout text-muted">
    {t('attachments')}
    {#each files as id (id)}
      <div class="flex items-center gap-2 rounded-lg border border-line bg-surface px-2.5 py-1.5 text-callout text-ink">
        <Icon name="attach" class="shrink-0 text-faint" />
        <span class="min-w-0 flex-1 truncate">{names[id] ?? '…'}</span>
        <Tooltip content={t('remove')}>
          {#snippet children(props)}
            <button {...props} type="button" class={iconButtonClass('ghost', 'md')} aria-label={t('remove')} onclick={() => (files = files.filter((f) => f !== id))}>
              <Icon name="close" />
            </button>
          {/snippet}
        </Tooltip>
      </div>
    {/each}
    {#if files.length < 20}
      <button type="button" class={buttonClass('ghost', 'sm', 'justify-self-start text-forest')} onclick={() => (picking = true)} data-testid="attach-file">
        <Icon name="attach" />{t('attachFile')}
      </button>
    {/if}
  </div>
</fieldset>

<FilePicker bind:open={picking} taken={files} onPick={(id) => (files = [...files, id])} />
