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
  import { buttonClass, iconButtonClass } from '../../components/ui'
  import { locale, t } from '../../i18n/index.svelte'
  import { bridge, call, CallError, code, errorText } from '../../rpc'
  import { rememberedPlain, rememberPlain } from '../../view-memory'
  import {
    classifyComposeAttachments,
    EMAIL_CLOUD_MAX_BYTES,
    formatAttachmentBytes,
    type ComposeAttachmentItem
  } from './attachments'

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
  let attachments = $state<ComposeAttachmentItem[]>([])
  let cloudExpiryDays = $state('7')
  let attaching = $state(false)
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
  const attachmentPlan = $derived(
    classifyComposeAttachments(attachments, subject.length + body.length, externalCount > 0)
  )
  const cloudExpiryOptions = $derived<Option[]>([
    { value: '1', label: t('days1') },
    { value: '7', label: t('days7') },
    { value: '14', label: t('daysN', { n: 14 }) },
    { value: '30', label: t('days30') }
  ])
  const canSend = $derived(
    !busy &&
      !attaching &&
      toList.length > 0 &&
      !tooManyRecipients &&
      attachmentPlan.oversized.length === 0 &&
      (!!subject.trim() || !!body.trim() || attachments.length > 0)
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

  async function pickAttachments() {
    if (busy || attaching) return
    const at = generation
    attaching = true
    error = ''
    try {
      const result: any = await bridge(() => window.dmsg.filesAdd('root', undefined, false, true))
      if (at !== generation || !open || !result) return
      const imported: ComposeAttachmentItem[] = (result.files ?? [])
        .map((r: any) => r.file)
        .filter(Boolean)
        .map((f: any) => ({
          file: String(f.id),
          version: String(f.current),
          name: String(f.name),
          size: Number(f.size ?? 0),
          mime: String(f.mime || 'application/octet-stream')
        }))
      const tooBig = imported.filter((f) => f.size > EMAIL_CLOUD_MAX_BYTES)
      const accepted = imported.filter(
        (f) => f.size <= EMAIL_CLOUD_MAX_BYTES && !attachments.some((old) => old.file === f.file && old.version === f.version)
      )
      if (accepted.length) attachments = [...attachments, ...accepted]
      if (tooBig.length) error = errorText(new CallError('QUOTA_EXCEEDED'))
    } catch (e) {
      if (at === generation && open) error = errorText(e)
    } finally {
      if (at === generation) attaching = false
    }
  }

  function removeAttachment(file: string, version: string) {
    attachments = attachments.filter((a) => !(a.file === file && a.version === version))
    error = ''
  }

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
          library_attachments: attachments.map((a) => ({ file: a.file, version: a.version })),
          cloud_attachment_expires_in_ms:
            attachmentPlan.cloudCount > 0 ? Number(cloudExpiryDays) * 86_400_000 : undefined,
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
      attachments = []
      cloudExpiryDays = '7'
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

    {#if attachments.length > 0}
      <div class="grid gap-2" data-testid="email-compose-attachments">
        <div class="flex flex-wrap gap-2">
          {#each attachments as att, idx (`${att.file}:${att.version}`)}
            <div
              class={attachmentPlan.modes[idx] === 'cloud'
                ? 'inline-flex items-center gap-2 rounded-lg border border-forest/30 bg-pale px-2.5 py-1 text-callout'
                : 'inline-flex items-center gap-2 rounded-lg border border-line bg-surface-2 px-2.5 py-1 text-callout'}
              data-testid={attachmentPlan.modes[idx] === 'cloud' ? 'email-compose-cloud-attachment' : 'email-compose-native-attachment'}
            >
              <Icon name={attachmentPlan.modes[idx] === 'cloud' ? 'link' : 'file'} class="size-3.5 shrink-0 text-forest" />
              <span class="max-w-52 truncate font-medium text-ink">{att.name}</span>
              <span class="text-caption tabular-nums text-muted">{formatAttachmentBytes(att.size)}</span>
              {#if attachmentPlan.modes[idx] === 'cloud'}
                <Pill tone="ok">{t('emailCloudAttachmentBadge')}</Pill>
              {/if}
              <button
                type="button"
                class={iconButtonClass('ghost')}
                disabled={busy}
                aria-label={t('removeCopy')}
                onclick={() => removeAttachment(att.file, att.version)}
              >
                <Icon name="close" class="size-3.5" />
              </button>
            </div>
          {/each}
        </div>
        {#if attachmentPlan.cloudCount > 0}
          <Notice tone="info" testid="email-cloud-attachment-notice">
            <div class="flex flex-wrap items-center justify-between gap-2">
              <span>{t('emailAttachmentLimitHint')}</span>
              <div class="flex items-center gap-2">
                <span class="text-caption text-muted">{t('expires')}</span>
                <Select
                  bind:value={cloudExpiryDays}
                  options={cloudExpiryOptions}
                  label={t('expires')}
                  testid="email-cloud-expiry-select"
                />
              </div>
            </div>
          </Notice>
        {/if}
      </div>
    {/if}

    {#if error && error === t('emailSafetyOrPolicyBlocked')}
      <Checkbox bind:checked={confirmSafety} testid="email-confirm-safety">
        {t('emailConfirmSafetyWarnings')}
      </Checkbox>
    {/if}

    <div class="flex flex-wrap items-center justify-between gap-2 pt-1">
      <div class="flex flex-wrap items-center gap-2">
        <button
          type="button"
          class={buttonClass('secondary', 'sm')}
          disabled={busy || attaching}
          onclick={pickAttachments}
          data-testid="email-compose-attach"
        >
          <Icon name={attaching ? 'pending' : 'file'} class={attaching ? 'motion-safe:animate-spin' : ''} />
          {t('attachFile')}
        </button>
        <span class="text-caption text-faint">{t('emailAttachmentLimitHint')}</span>
      </div>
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
