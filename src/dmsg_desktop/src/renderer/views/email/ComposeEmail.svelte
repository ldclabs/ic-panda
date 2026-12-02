<script lang="ts">
  import { onDestroy, untrack } from 'svelte'
  import Checkbox from '../../components/Checkbox.svelte'
  import ContactPicker from '../../components/ContactPicker.svelte'
  import Dialog from '../../components/Dialog.svelte'
  import Icon from '../../components/Icon.svelte'
  import Notice from '../../components/page/Notice.svelte'
  import Pill from '../../components/page/Pill.svelte'
  import Select, { type Option } from '../../components/Select.svelte'
  import TextArea from '../../components/TextArea.svelte'
  import TextField from '../../components/TextField.svelte'
  import { toast } from '../../components/toast.svelte'
  import { buttonClass } from '../../components/ui'
  import { locale, t } from '../../i18n/index.svelte'
  import { call, code, errorText } from '../../rpc'
  import { rememberedPlain, rememberPlain } from '../../view-memory'

  let {
    open = $bindable(false),
    to = '',
    subjectInit = '',
    inReplyTo = '',
    threadId = '',
    mod,
    settings = null,
    onSent
  }: {
    open?: boolean
    to?: string
    subjectInit?: string
    inReplyTo?: string
    threadId?: string
    mod: string
    settings?: any
    onSent?: () => void
  } = $props()

  const initialTo = untrack(() => to)
  const initialSubject = untrack(() => subjectInit)
  const draftKey = initialTo ? `email.reply.${initialTo}` : 'email.compose'
  const saved = rememberedPlain<{
    toText: string
    ccText: string
    bccText: string
    subject: string
    body: string
  }>(draftKey)

  let fromIdentity = $state('primary')
  let toText = $state(initialTo || (saved?.toText ?? ''))
  let ccText = $state(saved?.ccText ?? '')
  let bccText = $state(saved?.bccText ?? '')
  let showCcBcc = $state(false)
  let subject = $state(initialSubject || (saved?.subject ?? ''))
  let body = $state(saved?.body ?? '')
  let confirmSafety = $state(false)
  let pickerOpen = $state(false)
  let pickerTarget = $state<'to' | 'cc' | 'bcc'>('to')
  let busy = $state(false)
  let error = $state('')
  let generation = 0

  const splitList = (raw: string) =>
    raw
      .split(/[,;\n]+/)
      .map((s) => s.trim())
      .filter(Boolean)

  const toList = $derived(splitList(toText))
  const ccList = $derived(splitList(ccText))
  const bccList = $derived(splitList(bccText))
  const allRecipients = $derived([...toList, ...ccList, ...bccList])
  const tooManyRecipients = $derived(allRecipients.length > 20)
  const externalCount = $derived(
    allRecipients.filter((r) => r.includes('@') && !r.toLowerCase().endsWith('@dmsg.net')).length
  )
  const canSend = $derived(
    !busy && toList.length > 0 && !tooManyRecipients && (!!subject.trim() || !!body.trim())
  )

  const fromOptions = $derived.by<Option[]>(() => {
    const opts: Option[] = [{ value: 'primary', label: t('emailFromPrimary') }]
    const aliases: any[] = settings?.aliases ?? []
    for (const a of aliases) {
      if (a.status === 'active') {
        opts.push({
          value: `alias:${a.alias_norm}`,
          label: `${a.alias_norm}@dmsg.net${a.outbound_enabled ? '' : ` (${t('emailInboundOnly')})`}`,
          mono: true
        })
      }
    }
    const domains: any[] = settings?.domains ?? []
    for (const d of domains) {
      if (d.status === 'active_full' || d.status === 'active_inbound_only') {
        const senders: string[] = d.senders?.length ? d.senders : ['me']
        for (const s of senders) {
          opts.push({
            value: `domain:${s}@${d.domain_norm}`,
            label: `${s}@${d.domain_norm}${d.outbound_enabled ? '' : ` (${t('emailInboundOnly')})`}`,
            mono: true
          })
        }
      }
    }
    return opts
  })

  const usingPrivacyAlias = $derived(fromIdentity.startsWith('alias:'))

  $effect(() => {
    if (to && open) toText = to
  })

  $effect(() => {
    if (subjectInit && open) subject = subjectInit
  })

  $effect(() => {
    if (!open) {
      generation += 1
      error = ''
    }
  })

  $effect(() => {
    void toText
    void ccText
    void bccText
    void subject
    void body
    error = ''
    rememberPlain(draftKey, { toText, ccText, bccText, subject, body })
  })

  onDestroy(() => {
    generation += 1
  })

  function openPicker(target: 'to' | 'cc' | 'bcc') {
    pickerTarget = target
    pickerOpen = true
  }

  function handlePicked(picked: {
    contactId: string
    label: string
    accountId?: string
    email?: string
  }) {
    const value = picked.accountId || picked.email || picked.label
    if (!value) return
    const append = (cur: string) => {
      const existing = splitList(cur)
      if (existing.includes(value)) return cur
      return [...existing, value].join(', ')
    }
    if (pickerTarget === 'to') toText = append(toText)
    else if (pickerTarget === 'cc') ccText = append(ccText)
    else bccText = append(bccText)
  }

  const resolvedFromAddress = $derived.by<string | undefined>(() => {
    if (fromIdentity.startsWith('alias:')) return `${fromIdentity.slice('alias:'.length)}@dmsg.net`
    if (fromIdentity.startsWith('domain:')) return fromIdentity.slice('domain:'.length)
    return undefined
  })

  async function send() {
    if (!canSend) return
    const at = generation
    busy = true
    error = ''
    try {
      const result = await call<{ undelivered?: { recipient: string; name?: string }[] }>('email/send', {
        input: {
          from_address: resolvedFromAddress,
          to: toList,
          cc: ccList,
          bcc: bccList,
          subject: subject.trim(),
          text: body,
          in_reply_to: inReplyTo || undefined,
          thread_id: threadId || undefined,
          confirm_safety_warnings: confirmSafety
        }
      })
      if (at !== generation) return
      // The mail went out and sits in Sent; name the dMsg recipients who refused it.
      const missed = (result?.undelivered ?? []).map((r) => r.name || r.recipient)
      if (missed.length) {
        const recipients = new Intl.ListFormat(locale(), { type: 'conjunction' }).format(missed)
        toast(() => t('emailPartlyDelivered', { recipients }), { ms: 10000, testid: 'email-partly-delivered-toast' })
      } else {
        toast(() => t('emailSentToast'), { testid: 'email-sent-toast' })
      }
      toText = ''
      ccText = ''
      bccText = ''
      subject = ''
      body = ''
      confirmSafety = false
      open = false
      onSent?.()
    } catch (e) {
      if (at === generation && open) {
        error =
          code(e) === 'FORBIDDEN'
            ? t('emailSafetyOrPolicyBlocked')
            : code(e) === 'REKEY_REQUIRED'
              ? t('letterRecipientKeyStale')
              : code(e) === 'NOT_FOUND'
                ? t('emailRecipientKeyMissing')
                : errorText(e)
      }
    } finally {
      if (at === generation) busy = false
    }
  }

  function onKeydown(e: KeyboardEvent) {
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter' && canSend) {
      e.preventDefault()
      void send()
    }
  }
</script>

<Dialog bind:open title={t('emailComposeTitle')} wide testid="email-compose-dialog">
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="grid gap-3" onkeydown={onKeydown}>
    {#if error}
      <Notice tone="danger" testid="email-compose-error">
        {error}
        {#snippet action()}
          <button class={buttonClass('subtle', 'xs')} disabled={busy} onclick={send}>
            {t('retry')}
          </button>
        {/snippet}
      </Notice>
    {/if}

    {#if usingPrivacyAlias}
      <Notice tone="info" testid="email-alias-isolation-notice">
        {t('emailPrivacyAliasReplyHint')}
      </Notice>
    {/if}

    {#if fromOptions.length > 1}
      <div class="grid gap-1">
        <span class="text-caption text-muted">{t('emailFromLabel')}</span>
        <Select
          bind:value={fromIdentity}
          options={fromOptions}
          label={t('emailFromLabel')}
          testid="email-from-select"
        />
      </div>
    {/if}

    <div class="grid gap-1.5">
      <div class="flex items-end gap-2">
        <div class="min-w-0 flex-1">
          <TextField
            id="email-compose-to"
            bind:value={toText}
            label={t('emailToLabel')}
            placeholder={t('emailToPlaceholder')}
            disabled={busy}
            data-testid="email-compose-to"
          />
        </div>
        <button
          type="button"
          class={buttonClass('secondary', 'sm')}
          disabled={busy}
          onclick={() => openPicker('to')}
          data-testid="email-pick-to"
        >
          <Icon name="profile" />
          {t('contactsPickButton')}
        </button>
        <button
          type="button"
          class={buttonClass('ghost', 'sm')}
          onclick={() => (showCcBcc = !showCcBcc)}
        >
          {t('emailCcBcc')}
        </button>
      </div>

      {#if showCcBcc}
        <div class="grid gap-2 sm:grid-cols-2">
          <div class="flex items-end gap-1.5">
            <div class="min-w-0 flex-1">
              <TextField
                id="email-compose-cc"
                bind:value={ccText}
                label={t('emailCcLabel')}
                disabled={busy}
                data-testid="email-compose-cc"
              />
            </div>
            <button
              type="button"
              class={buttonClass('subtle', 'sm')}
              disabled={busy}
              onclick={() => openPicker('cc')}
            >
              <Icon name="profile" />
            </button>
          </div>
          <div class="flex items-end gap-1.5">
            <div class="min-w-0 flex-1">
              <TextField
                id="email-compose-bcc"
                bind:value={bccText}
                label={t('emailBccLabel')}
                disabled={busy}
                data-testid="email-compose-bcc"
              />
            </div>
            <button
              type="button"
              class={buttonClass('subtle', 'sm')}
              disabled={busy}
              onclick={() => openPicker('bcc')}
            >
              <Icon name="profile" />
            </button>
          </div>
        </div>
      {/if}
    </div>

    {#if tooManyRecipients}
      <Notice tone="danger">{t('emailMaxRecipientsNotice')}</Notice>
    {:else if allRecipients.length > 0}
      {#if externalCount > 0}
        <Notice tone="warn" testid="email-mixed-security-notice">
          {t('emailMixedRecipientsNotice', { n: externalCount })}
        </Notice>
      {:else}
        <div class="flex items-center gap-2 rounded-lg border border-line bg-ok-pale/40 px-3 py-1.5 text-callout text-ok" data-testid="email-pq-preview">
          <Icon name="lock" class="size-3.5 shrink-0" />
          <span>{t('emailSecurityPqActive')}</span>
          <Pill tone="ok" class="ms-auto">{allRecipients.length}</Pill>
        </div>
      {/if}
    {/if}

    <TextField
      id="email-compose-subject"
      bind:value={subject}
      label={t('emailSubjectLabel')}
      placeholder={t('emailSubjectPlaceholder')}
      disabled={busy}
      data-testid="email-compose-subject"
    />

    <TextArea
      id="email-compose-body"
      bind:value={body}
      label={t('emailBodyLabel')}
      placeholder={t('emailBodyPlaceholder')}
      rows={9}
      disabled={busy}
      data-testid="email-compose-body"
    />

    {#if error && error === t('emailSafetyOrPolicyBlocked')}
      <Checkbox bind:checked={confirmSafety} testid="email-confirm-safety">
        {t('emailConfirmSafetyWarnings')}
      </Checkbox>
    {/if}

    <div class="flex flex-wrap items-center justify-between gap-2 pt-1">
      <span class="text-caption text-faint">{t('emailAttachmentLimitHint')}</span>
      <div class="flex items-center gap-2">
        <button type="button" class={buttonClass('ghost', 'sm')} disabled={busy} onclick={() => (open = false)}>
          {t('cancel')}
        </button>
        <button
          type="button"
          class={buttonClass('primary', 'sm')}
          disabled={!canSend}
          aria-busy={busy}
          onclick={send}
          data-testid="email-compose-send"
        >
          <Icon name={busy ? 'pending' : 'send'} class={busy ? 'motion-safe:animate-spin' : ''} />
          {busy ? t('sending') : `${t('send')} (${mod}↵)`}
        </button>
      </div>
    </div>
  </div>
</Dialog>

<ContactPicker bind:open={pickerOpen} mode="all" onPick={handlePicked} />
