<script lang="ts">
  import { onDestroy, tick, untrack } from 'svelte'
  import { MediaQuery } from 'svelte/reactivity'
  import DisplayNotice from '../../components/DisplayNotice.svelte'
  import Confirm from '../../components/Confirm.svelte'
  import ContactPicker from '../../components/ContactPicker.svelte'
  import Dialog from '../../components/Dialog.svelte'
  import type { Glyph } from '../../components/glyphs'
  import Icon from '../../components/Icon.svelte'
  import Notice from '../../components/page/Notice.svelte'
  import Pill from '../../components/page/Pill.svelte'
  import Segmented from '../../components/Segmented.svelte'
  import Select, { type Option } from '../../components/Select.svelte'
  import TextArea from '../../components/TextArea.svelte'
  import TextField from '../../components/TextField.svelte'
  import Tooltip from '../../components/Tooltip.svelte'
  import { toast } from '../../components/toast.svelte'
  import { buttonClass, iconButtonClass } from '../../components/ui'
  import { locale, t, type Label } from '../../i18n/index.svelte'
  import { bridge, call, code, errorText } from '../../rpc'
  import type { MailCheckpoint } from './checkpoint.svelte'
  import { isAccountId } from './recipients'
  import { rememberedPlain, rememberPlain } from '../../view-memory'
  import {
    classifyComposeAttachments,
    EMAIL_CLOUD_MAX_BYTES,
    formatAttachmentBytes,
    type ComposeAttachmentItem
  } from './attachments'
  import { applyMarkdownFormat, emailHtmlDocument, type FormatAction } from './format'
  import { appendMailRecipient, dmsgMailRecipient, isValidMailRecipient, splitMailRecipients } from './recipients'

  let {
    open = $bindable(false),
    to = '',
    account = '',
    cc = '',
    subjectInit = '',
    replyFrom = '',
    inReplyTo = '',
    threadId = '',
    mod,
    settings = null,
    checkpoint,
    allowQueue = false,
    onSent,
    onReview,
    openContacts,
    returnFocus
  }: {
    open?: boolean
    to?: string
    account?: string
    cc?: string
    subjectInit?: string
    replyFrom?: string
    inReplyTo?: string
    threadId?: string
    mod: string
    settings?: any
    checkpoint?: MailCheckpoint
    allowQueue?: boolean
    onSent?: () => void
    onReview: () => void
    openContacts: () => void
    returnFocus: () => void
  } = $props()

  const initialTo = untrack(() => to)
  const initialCc = untrack(() => cc)
  const initialSubject = untrack(() => subjectInit)
  const draftKey = untrack(() => inReplyTo ? `email.reply.${inReplyTo}` : initialTo ? `email.to.${account || initialTo}` : 'email.compose')
  const initialFrom = untrack(() => {
    const address = replyFrom.toLowerCase()
    if (!address.includes('@')) return 'primary'
    const [local, host] = address.split('@')
    if (host === 'dmsg.net') {
      const base = local.split('+')[0]
      return /[-.]/.test(base) ? `alias:${base}` : `address:${address}`
    }
    return `domain:${address}`
  })
  const saved = untrack(() => checkpoint?.state.drafts[draftKey]?.input) ?? rememberedPlain<{
    toText: string
    ccText: string
    bccText: string
    subject: string
    body: string
    bodyFormat?: 'plain' | 'markdown'
    fromIdentity: string
    attachments: ComposeAttachmentItem[]
    cloudExpiryDays: string
    uncertain?: boolean
  }>(draftKey)

  let fromIdentity = $state(saved?.fromIdentity ?? initialFrom)
  let toText = $state(saved?.toText ?? initialTo)
  let ccText = $state(saved?.ccText ?? initialCc)
  let bccText = $state(saved?.bccText ?? '')
  let showCcBcc = $state(!!(saved?.ccText || initialCc || saved?.bccText))
  let subject = $state(saved?.subject ?? initialSubject)
  let body = $state(saved?.body ?? '')
  let bodyFormat = $state<'plain' | 'markdown'>(saved?.bodyFormat === 'markdown' ? 'markdown' : 'plain')
  let previewMode = $state<'write' | 'preview'>('write')
  let previewHtml = $state('')
  let previewLoading = $state(false)
  let previewError = $state('')
  let renderedSource = $state<string | null>(null)
  let renderedHtmlBytes = $state(0)
  let previewRetry = $state(0)
  const dark = new MediaQuery('(prefers-color-scheme: dark)')
  let attachments = $state<ComposeAttachmentItem[]>(saved?.attachments ?? [])
  let cloudExpiryDays = $state(saved?.cloudExpiryDays ?? '7')
  let attaching = $state(false)
  let uncertain = $state(saved?.uncertain ?? false)
  let pickerOpen = $state(false)
  let pickerTarget = $state<'to' | 'cc' | 'bcc'>('to')
  let discarding = $state(false)
  let wasOpen = false
  let plaintextConfirmOpen = $state(false)
  let pendingPlaintextRecipients = $state<string[]>([])
  let deliveryPlanId = $state<string>()
  let expiredConfirmOpen = $state(false)
  let pendingExpiredRecipients = $state<string[]>([])
  let conflictedRecipients = $state<string[]>([])
  let conflictForgetConfirmOpen = $state(false)
  // The expired-key dialog only covers its own recipients; others still need the plaintext one.
  let expiredKeysForgotten = $state(false)
  let busy = $state(false)
  let error = $state('')
  let generation = 0

  const toList = $derived(splitMailRecipients(toText))
  const ccList = $derived(splitMailRecipients(ccText))
  const bccList = $derived(splitMailRecipients(bccText))
  const allRecipients = $derived([...toList, ...ccList, ...bccList])
  const tooManyRecipients = $derived(allRecipients.length > 20)
  const invalidAddress = $derived(allRecipients.some((r) => !isValidMailRecipient(r)))
  const hasDraft = $derived(!!(body || bodyFormat !== 'plain' || attachments.length || ccText || bccText || toText !== initialTo || subject !== initialSubject || fromIdentity !== initialFrom))
  const usingPrivacyAlias = $derived(fromIdentity.startsWith('alias:'))
  const externalCount = $derived(allRecipients.filter(recipient => {
    const [local, host] = recipient.toLowerCase().split('@')
    if (!local || !host?.includes('.')) return false
    return usingPrivacyAlias || host !== 'dmsg.net' || /[-.]/.test(local.split('+')[0])
  }).length)
  const incompatibleAlias = $derived(usingPrivacyAlias && externalCount < allRecipients.length)
  const externalBlockedByPlan = $derived(settings?.outbound_allowed === false && externalCount > 0)
  const attachmentPlan = $derived.by(() => {
    const baseBytes = new TextEncoder().encode(subject + body).length
    const markdownBytes = bodyFormat === 'markdown'
      ? (renderedSource === body
        ? new TextEncoder().encode(previewHtml).length
        : renderedHtmlBytes || new TextEncoder().encode(body).length)
      : 0
    return classifyComposeAttachments(attachments, baseBytes + markdownBytes, externalCount > 0)
  })
  const formatActions: { action: FormatAction; icon: Glyph; label: Label; testid: string }[] = [
    { action: 'bold', icon: 'bold', label: 'emailFormatBold', testid: 'email-format-bold' },
    { action: 'italic', icon: 'italic', label: 'emailFormatItalic', testid: 'email-format-italic' },
    { action: 'strike', icon: 'strike', label: 'emailFormatStrike', testid: 'email-format-strike' },
    { action: 'heading', icon: 'heading', label: 'emailFormatHeading', testid: 'email-format-heading' },
    { action: 'ul', icon: 'list-ul', label: 'emailFormatBulletList', testid: 'email-format-ul' },
    { action: 'ol', icon: 'list-ol', label: 'emailFormatNumberedList', testid: 'email-format-ol' },
    { action: 'quote', icon: 'quote', label: 'emailFormatQuote', testid: 'email-format-quote' },
    { action: 'code', icon: 'code', label: 'emailFormatCode', testid: 'email-format-code' },
    { action: 'link', icon: 'link', label: 'emailFormatLink', testid: 'email-format-link' }
  ]
  const modeOptions = $derived([
    { value: 'write', label: t('emailWriteMode') },
    { value: 'preview', label: t('emailPreviewMode') }
  ])
  const cloudExpiryOptions = $derived<Option[]>([
    { value: '1', label: t('days1') },
    { value: '7', label: t('days7') },
    { value: '14', label: t('daysN', { n: 14 }) },
    { value: '30', label: t('days30') }
  ])
  const fromOptions = $derived.by<Option[]>(() => {
    const opts: Option[] = [{ value: 'primary', label: t('emailFromPrimary') }]
    if (initialFrom.startsWith('address:')) opts.push({ value: initialFrom, label: initialFrom.slice(8), mono: true })
    const aliases: any[] = settings?.aliases ?? []
    for (const a of aliases) {
      if (a.status === 'active' && a.outbound_enabled) {
        opts.push({
          value: `alias:${a.alias_norm}`,
          label: `${a.alias_norm}@dmsg.net`,
          mono: true
        })
      }
    }
    const domains: any[] = settings?.domains ?? []
    const seenDomainFrom = new Set<string>()
    for (const d of domains) {
      if (d.status === 'active_full' && d.outbound_enabled && !d.reputation_suspended) {
        const senders: string[] = d.senders?.length ? d.senders : ['me']
        for (const s of senders) {
          const val = `domain:${s}@${d.domain_norm}`
          if (seenDomainFrom.has(val)) continue
          seenDomainFrom.add(val)
          opts.push({
            value: val,
            label: `${s}@${d.domain_norm}`,
            mono: true
          })
        }
      }
    }
    const bindings: any[] = settings?.domain_bindings ?? []
    for (const b of bindings) {
      if (b.outbound_enabled && !b.reputation_suspended) {
        for (const p of b.prefixes ?? []) {
          if (p.status !== 'active' || !p.local_part) continue
          const addr = `${p.local_part}@${b.domain_norm}`
          const val = `domain:${addr}`
          if (seenDomainFrom.has(val)) continue
          seenDomainFrom.add(val)
          opts.push({
            value: val,
            label: addr,
            mono: true
          })
        }
      }
    }
    return opts
  })

  const availableFrom = $derived(fromOptions.some(option => option.value === fromIdentity))
  const canSend = $derived(
    !busy &&
      !previewError &&
      !attaching && !uncertain && !invalidAddress && !incompatibleAlias && !externalBlockedByPlan && availableFrom &&
      toList.length > 0 &&
      !tooManyRecipients &&
      attachmentPlan.oversized.length === 0 &&
      (!!subject.trim() || !!body.trim() || attachments.length > 0)
  )

  const shownFrom = $derived(availableFrom ? fromOptions : [...fromOptions, {
    value: fromIdentity, label: fromIdentity.startsWith('alias:') ? `${fromIdentity.slice(6)}@dmsg.net` : fromIdentity.slice(7), mono: true
  }])

  $effect(() => {
    if (!open) {
      generation += 1
      attaching = false
      error = ''
      previewLoading = false
      previewError = ''
      conflictedRecipients = []
      conflictForgetConfirmOpen = false
    }
  })

  function snapshot() {
    return { toText, ccText, bccText, subject, body, bodyFormat, fromIdentity, attachments: $state.snapshot(attachments), cloudExpiryDays, uncertain }
  }

  const context = untrack(() => ({ to, account, cc, subject: subjectInit, inReplyTo, threadId, from: replyFrom }))
  $effect(() => {
    const draft = snapshot()
    if (!checkpoint) rememberPlain(draftKey, draft)
    else if (!busy && (open || wasOpen) && (hasDraft || checkpoint.state.drafts[draftKey])) {
      const active = open
      untrack(() => checkpoint?.change(draftKey, context, draft, active))
    }
    wasOpen = open
  })

  $effect(() => {
    void [toText, ccText, bccText, subject, body, bodyFormat, fromIdentity]
    deliveryPlanId = undefined
    error = ''
    plaintextConfirmOpen = false
    pendingPlaintextRecipients = []
    expiredConfirmOpen = false
    expiredKeysForgotten = false
    conflictedRecipients = []
    conflictForgetConfirmOpen = false
  })

  function markdownFailureText(e: unknown): string {
    return code(e) === 'QUOTA_EXCEEDED' ? t('emailBodyTooLong') : errorText(e)
  }

  $effect(() => {
    void previewRetry
    if (bodyFormat !== 'markdown') {
      previewMode = 'write'
      renderedHtmlBytes = 0
    }
    const needsHtml = open && bodyFormat === 'markdown' && (previewMode === 'preview' || attachments.length > 0)
    const text = body
    renderedSource = null
    previewHtml = ''
    previewLoading = false
    previewError = ''
    if (!needsHtml) return
    if (!text.trim()) {
      renderedSource = text
      renderedHtmlBytes = 0
      return
    }

    let active = true
    previewLoading = true
    const timer = setTimeout(async () => {
      try {
        const res = await call<{ html: string }>('email/render_markdown', { text })
        if (active) {
          previewHtml = res.html
          renderedSource = text
          renderedHtmlBytes = new TextEncoder().encode(res.html).length
        }
      } catch (e) {
        if (active) previewError = markdownFailureText(e)
      } finally {
        if (active) previewLoading = false
      }
    }, previewMode === 'preview' ? 0 : 150)
    return () => { active = false; clearTimeout(timer) }
  })

  onDestroy(() => { generation += 1 })

  function previewSrcdoc(html: string): string {
    void dark.current
    void locale()
    const theme = getComputedStyle(document.documentElement)
    return emailHtmlDocument(html, {
      allowRemoteImages: false,
      dir: document.documentElement.dir,
      ink: theme.getPropertyValue('--ink'),
      muted: theme.getPropertyValue('--muted'),
      paper: theme.getPropertyValue('--paper'),
      surface2: theme.getPropertyValue('--surface-2'),
      line: theme.getPropertyValue('--line'),
      forest: theme.getPropertyValue('--forest')
    })
  }

  function toggleRichText() {
    if (busy) return
    bodyFormat = bodyFormat === 'markdown' ? 'plain' : 'markdown'
    if (bodyFormat === 'plain') previewMode = 'write'
  }

  async function applyFormat(action: FormatAction) {
    if (busy) return
    if (bodyFormat !== 'markdown') bodyFormat = 'markdown'
    if (previewMode !== 'write') {
      previewMode = 'write'
      await tick()
    }
    const el = document.getElementById('email-compose-body') as HTMLTextAreaElement | null
    const start = el?.selectionStart ?? body.length
    const end = el?.selectionEnd ?? body.length
    const next = applyMarkdownFormat(body, start, end, action)
    body = next.value
    await tick()
    const target = document.getElementById('email-compose-body') as HTMLTextAreaElement | null
    target?.focus()
    target?.setSelectionRange(next.selectionStart, next.selectionEnd)
  }

  function openPicker(target: 'to' | 'cc' | 'bcc') {
    pickerTarget = target
    pickerOpen = true
  }

  function handlePicked(picked: {
    contactId: string
    label: string
    accountId?: string
    handle?: string
    email?: string
  }) {
    const value = dmsgMailRecipient(picked.accountId || picked.email || picked.label, picked.handle)
    if (!value) return
    const append = (cur: string) => appendMailRecipient(cur, value, picked.accountId)
    if (pickerTarget === 'to') toText = append(toText)
    else if (pickerTarget === 'cc') ccText = append(ccText)
    else bccText = append(bccText)
  }

  const resolvedFromAddress = $derived.by<string | undefined>(() => {
    if (fromIdentity.startsWith('alias:')) return `${fromIdentity.slice('alias:'.length)}@dmsg.net`
    if (fromIdentity.startsWith('address:')) return fromIdentity.slice(8)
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
          version: String(f.current ?? ''),
          name: String(f.name),
          size: Number(f.size ?? 0),
          mime: String(f.mime || 'application/octet-stream')
        }))
      const tooBig = imported.filter((f) => f.size > EMAIL_CLOUD_MAX_BYTES)
      const accepted = imported.filter(
        (f) => f.size <= EMAIL_CLOUD_MAX_BYTES && !attachments.some((old) => old.file === f.file && old.version === f.version)
      )
      if (accepted.length) attachments = [...attachments, ...accepted]
      if (tooBig.length) error = t('emailAttachmentTooLarge', { names: tooBig.map(f => f.name).join(', ') })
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

  async function forgetConflictedKeys() {
    if (busy || !conflictedRecipients.length) return
    const at = generation
    const targets = [...conflictedRecipients]
    conflictForgetConfirmOpen = false
    busy = true
    try {
      for (const address of targets) {
        await call('email/pqmail_forget_pin', { address })
        if (at !== generation) return
      }
      conflictedRecipients = []
      error = ''
      toast(() => t('emailPqmailForgetKeyDone'), { testid: 'email-pqmail-key-forgotten-toast' })
    } catch (e) {
      if (at === generation && open) error = errorText(e)
    } finally {
      if (at === generation) busy = false
    }
  }

  function resetComposer() {
    toText = initialTo
    ccText = initialCc
    bccText = ''
    subject = initialSubject
    body = ''
    bodyFormat = 'plain'
    previewMode = 'write'
    previewHtml = ''
    renderedSource = null
    renderedHtmlBytes = 0
    attachments = []
    cloudExpiryDays = '7'
    fromIdentity = initialFrom
    showCcBcc = !!initialCc
    uncertain = false
    wasOpen = false
    open = false
  }

  async function discard() {
    if (!checkpoint || busy) return
    busy = true
    try {
      await checkpoint.finish(draftKey)
      resetComposer()
      discarding = false
    } finally { busy = false }
  }

  async function send(confirmPlaintext = false, resetExpiredPqmail = false) {
    if (!canSend) return
    const at = generation
    let submittingOnline = false
    let acceptedOnline = false
    busy = true
    error = ''
    conflictedRecipients = []
    conflictForgetConfirmOpen = false
    const payload = {
      from_address: resolvedFromAddress,
      to: toList,
      cc: ccList,
      bcc: bccList,
      subject: subject.trim(),
      text: body,
      body_format: bodyFormat,
      library_attachments: attachments.map((a) => ({ file: a.file, version: a.version || undefined })),
      cloud_attachment_expires_in_ms:
        attachmentPlan.cloudCount > 0 ? Number(cloudExpiryDays) * 86_400_000 : undefined,
      in_reply_to: inReplyTo || undefined,
      thread_id: threadId || undefined,
      confirm_safety_warnings: false,
      delivery_plan_id: deliveryPlanId,
      confirm_plaintext_recipients: confirmPlaintext,
      reset_expired_pqmail_pins: resetExpiredPqmail
    }
    try {
      if (bodyFormat === 'markdown' && attachments.length > 0 && renderedSource !== body && body.trim()) {
        const res = await call<{ html: string }>('email/render_markdown', { text: body })
        if (at !== generation) return
        const htmlBytes = new TextEncoder().encode(res.html).length
        previewHtml = res.html
        renderedSource = body
        renderedHtmlBytes = htmlBytes
        const exactPlan = classifyComposeAttachments(
          attachments,
          new TextEncoder().encode(subject + body).length + htmlBytes,
          externalCount > 0
        )
        payload.cloud_attachment_expires_in_ms =
          exactPlan.cloudCount > 0 ? Number(cloudExpiryDays) * 86_400_000 : undefined
      }
      if (!confirmPlaintext && !resetExpiredPqmail) {
        expiredKeysForgotten = false
        const plan = await call<{
          delivery_plan_id: string
          plaintext_smtp?: string[]
          expired_pqmail?: string[]
          conflicted_pqmail?: string[]
          requires_plaintext_confirmation?: boolean
        }>('email/plan_send', { input: payload })
        if (at !== generation) return
        if (!plan?.delivery_plan_id) throw { code: 'UNSUPPORTED_PROTOCOL' }
        deliveryPlanId = plan.delivery_plan_id
        payload.delivery_plan_id = deliveryPlanId
        if ((plan?.conflicted_pqmail?.length ?? 0) > 0) {
          conflictedRecipients = plan.conflicted_pqmail ?? []
          error = t('emailPqmailKeyConflict', { recipients: conflictedRecipients.join(', ') })
          return
        }
        if ((plan?.expired_pqmail?.length ?? 0) > 0) {
          pendingExpiredRecipients = plan.expired_pqmail ?? []
          pendingPlaintextRecipients = plan.requires_plaintext_confirmation ? (plan.plaintext_smtp ?? []) : []
          expiredConfirmOpen = true
          return
        }
        if (plan?.requires_plaintext_confirmation && (plan.plaintext_smtp?.length ?? 0) > 0) {
          pendingPlaintextRecipients = plan.plaintext_smtp ?? []
          plaintextConfirmOpen = true
          return
        }
      }
      const queue = allowQueue && !!checkpoint && fromIdentity === 'primary' && allRecipients.length === 1 &&
        isAccountId(toList[0]?.replace(/@dmsg\.net$/i, '') ?? '') && !payload.cloud_attachment_expires_in_ms && !resetExpiredPqmail &&
        !confirmPlaintext && !payload.confirm_safety_warnings && attachments.every(a => !!a.version) &&
        await call<boolean>('email/can_queue', { session: checkpoint.session, input: payload })
      if (at !== generation) return
      checkpoint?.change(draftKey, context, { ...snapshot(), uncertain: !queue }, true)
      await checkpoint?.flush()
      if (at !== generation) return
      let result: { undelivered?: { recipient: string; name?: string }[] } | undefined
      if (queue) await checkpoint!.finish(draftKey, payload)
      else {
        submittingOnline = true
        result = await call('email/send', { input: payload })
        acceptedOnline = true
        // Delivery is final. Failure to retire the local uncertain checkpoint
        // must not put the submitted text back behind an enabled Send button.
        try { await checkpoint?.finish(draftKey) }
        catch (e) {
          if (at === generation) toast(() => t('emailSentToast') + ' · ' + errorText(e), { ms: 10000, testid: 'email-sent-checkpoint-error' })
        }
      }
      if (at !== generation) return
      // The mail went out and sits in Sent; name the dMsg recipients who refused it.
      const missed = (result?.undelivered ?? []).map((r) => r.name || r.recipient)
      if (missed.length) {
        const recipients = new Intl.ListFormat(locale(), { type: 'conjunction' }).format(missed)
        toast(() => t('emailPartlyDelivered', { recipients }), { ms: 10000, testid: 'email-partly-delivered-toast' })
      } else {
        toast(() => t(queue ? 'mailQueued' : 'emailSentToast'), { testid: 'email-sent-toast' })
      }
      resetComposer()
      onSent?.()
    } catch (e) {
      if (at === generation && open) {
        uncertain = acceptedOnline || ['EXECUTION_UNKNOWN', 'RESULT_EXPIRED', 'PENDING'].includes(code(e)) ||
          (submittingOnline && code(e) === 'DAEMON_DISCONNECTED')
        error =
          code(e) === 'FORBIDDEN'
            ? t('emailSafetyOrPolicyBlocked')
            : code(e) === 'REKEY_REQUIRED'
              ? t('letterRecipientKeyStale')
              : code(e) === 'POLICY_STALE'
                ? t('letterPolicyStale')
                : code(e) === 'EMAIL_RECIPIENT_KEY_MISSING'
                  ? t('emailRecipientKeyMissing')
                  : code(e) === 'EMAIL_OUTBOUND_PLAN_REQUIRED'
                    ? t('emailOutboundPlanRequired')
                    : code(e) === 'EMAIL_SENDER_REQUIRED'
                      ? t('emailSenderRequired')
                      : code(e) === 'EMAIL_RECIPIENT_INVALID'
                        ? t('emailRecipientInvalid')
                        : code(e) === 'EMAIL_RECIPIENT_NOT_FOUND'
                          ? t('emailRecipientNotFound')
                          : code(e) === 'INVALID_INPUT'
                            ? t('emailSendInvalidInput')
                            : code(e) === 'QUOTA_EXCEEDED'
                              ? t('emailBodyTooLong')
                              : errorText(e)
      }
    } finally {
      if (at === generation) busy = false
    }
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.isComposing || e.repeat) return
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter' && canSend) {
      e.preventDefault()
      void send()
      return
    }
    if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && (e.target as HTMLElement | null)?.id === 'email-compose-body') {
      const key = e.key.toLowerCase()
      if (key === 'b') {
        e.preventDefault()
        void applyFormat('bold')
      } else if (key === 'i') {
        e.preventDefault()
        void applyFormat('italic')
      } else if (key === 'k') {
        e.preventDefault()
        void applyFormat('link')
      }
    }
  }
</script>

<Dialog bind:open dismissible={!busy} onCloseAutoFocus={e => { e.preventDefault(); returnFocus() }} onOpenAutoFocus={e => {
  e.preventDefault()
  document.getElementById(toText ? 'email-compose-body' : 'email-compose-to')?.focus()
}} title={t('emailComposeTitle')} wide testid="email-compose-dialog">
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="grid gap-3" onkeydown={onKeydown}>
    <DisplayNotice methods={['email/settings_get']} />
    {#if checkpoint?.error}
      <Notice tone="danger">{checkpoint.error}
        {#snippet action()}<button class={buttonClass('subtle','xs')} onclick={() => checkpoint?.flush().catch(() => {})}>{t('retry')}</button>{/snippet}
      </Notice>
    {:else if checkpoint && hasDraft && !busy}
      <span role="status" class="text-caption text-muted">{checkpoint.saving ? t('waiting') : t('savedOnDevice')}</span>
    {/if}
    {#if uncertain}
      <Notice tone="warn" testid="email-compose-uncertain">{t('emailSendUnconfirmed')}
        {#snippet action()}<button class={buttonClass('secondary', 'sm')} onclick={() => { uncertain = false; open = false; onReview() }}>{t('confirmCheckStatus')}</button>{/snippet}
      </Notice>
    {:else if error}
      <Notice tone="danger" testid="email-compose-error">{error}
        {#snippet action()}
          {#if conflictedRecipients.length > 0}
            <button
              type="button"
              class={buttonClass('subtle', 'sm')}
              disabled={busy}
              onclick={() => (conflictForgetConfirmOpen = true)}
              data-testid="email-compose-forget-conflict-key"
            >{t('emailPqmailForgetKey')}</button>
          {:else if error === t('emailSafetyOrPolicyBlocked')}
            <button type="button" class={buttonClass('subtle','sm')} onclick={() => { open = false; openContacts() }}>{t('contacts')}</button>
          {/if}
        {/snippet}
      </Notice>
    {/if}

    {#if usingPrivacyAlias}
      <Notice tone="info" testid="email-alias-isolation-notice">
        {t('emailPrivacyAliasReplyHint')}
      </Notice>
    {/if}

    {#if !availableFrom}<Notice tone="warn">{t('emailChooseSender')}</Notice>{/if}
    <div class="editor-fields divide-y divide-line border-y border-line">
      <div class="flex items-center gap-1">
        <TextField inline class="flex-1" id="email-compose-to" dir={toText ? 'ltr' : undefined} bind:value={toText} label={t('emailToLabel')}
          placeholder={t('emailToPlaceholder')} disabled={busy} data-testid="email-compose-to" />
        <button type="button" class={iconButtonClass()} disabled={busy} aria-label={t('contactsPickerLabel')} title={t('contactsPickerLabel')}
          onclick={() => openPicker('to')} data-testid="email-pick-to"><Icon name="profile" /></button>
        <button type="button" class={buttonClass('ghost', 'sm')} aria-expanded={showCcBcc} disabled={busy}
          onclick={() => (showCcBcc = !showCcBcc)}>
          {t('emailCcBcc')}{!showCcBcc && ccList.length + bccList.length ? ` (${ccList.length + bccList.length})` : ''}
        </button>
      </div>
      {#if showCcBcc}
        {#each ['cc', 'bcc'] as field}
          {@const isCc = field === 'cc'}
          {@const label = t(isCc ? 'emailCcLabel' : 'emailBccLabel')}
          <div class="flex items-center gap-1">
            <TextField inline class="flex-1" id={`email-compose-${field}`} dir={(isCc ? ccText : bccText) ? 'ltr' : undefined} {label} disabled={busy}
              bind:value={() => isCc ? ccText : bccText, v => { if (isCc) ccText = v; else bccText = v }}
              data-testid={`email-compose-${field}`} />
            <button type="button" class={iconButtonClass()} disabled={busy} aria-label={t('contactsPickerLabel') + ' · ' + label}
              title={t('contactsPickerLabel')} onclick={() => openPicker(isCc ? 'cc' : 'bcc')}><Icon name="profile" /></button>
          </div>
        {/each}
      {/if}
      <TextField inline id="email-compose-subject" bind:value={subject} label={t('emailSubjectLabel')}
        disabled={busy} data-testid="email-compose-subject" />
      {#if shownFrom.length > 1}
        <div class="editor-row">
          <label for="email-compose-from">{t('emailFromLabel')}</label>
          <Select id="email-compose-from" bind:value={fromIdentity} options={shownFrom} disabled={busy}
            label={t('emailFromLabel')} testid="email-from-select" />
        </div>
      {/if}
    </div>

    {#if tooManyRecipients}
      <Notice tone="danger">{t('emailMaxRecipientsNotice')}</Notice>
    {:else if invalidAddress}
      <Notice tone="danger" testid="email-invalid-recipient">{t('emailRecipientInvalid')}</Notice>
    {:else if allRecipients.length > 0}
      {#if incompatibleAlias}
        <Notice tone="warn">{t('emailAliasNeedsAddress')}</Notice>
      {:else if externalBlockedByPlan}
        <Notice tone="warn" testid="email-outbound-plan-notice">{t('emailOutboundPlanRequired')}</Notice>
      {:else}
        <div class="flex items-center gap-2 text-callout text-muted" data-testid="email-recipient-preview">
          <Icon name={externalCount ? 'info' : 'lock'} class="size-3.5 shrink-0" />
          <span>{t('emailProtectionOnSend')}</span>
          <Pill tone="neutral" class="ms-auto">{allRecipients.length}</Pill>
        </div>
      {/if}
    {/if}

    <div class="grid gap-2">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="flex flex-wrap items-center gap-1">
          <button
            type="button"
            class={buttonClass(bodyFormat === 'markdown' ? 'subtle' : 'ghost', 'xs')}
            disabled={busy}
            aria-pressed={bodyFormat === 'markdown'}
            onclick={toggleRichText}
            data-testid="email-compose-format-toggle"
          >
            <Icon name="text-format" />
            {t('emailRichText')}
          </button>
          {#if bodyFormat === 'markdown'}
            <span class="mx-0.5 h-4 w-px bg-line" aria-hidden="true"></span>
            <div class="flex flex-wrap items-center gap-0.5" role="toolbar" aria-label={t('emailRichText')} data-testid="email-format-toolbar">
              {#each formatActions as item (item.action)}
                <Tooltip content={t(item.label)}>
                  {#snippet children(props)}
                    <button
                      {...props}
                      type="button"
                      class={iconButtonClass('ghost', 'md', 'size-7')}
                      disabled={busy || previewMode === 'preview'}
                      aria-label={t(item.label)}
                      onclick={() => void applyFormat(item.action)}
                      data-testid={item.testid}
                    >
                      <Icon name={item.icon} class="size-4" />
                    </button>
                  {/snippet}
                </Tooltip>
              {/each}
            </div>
          {/if}
        </div>
        {#if bodyFormat === 'markdown'}
          <Segmented
            bind:value={previewMode}
            options={modeOptions}
            label={t('emailRichText')}
            disabled={busy}
            testid="email-compose-mode"
          />
        {/if}
      </div>

      {#if previewError}
        <Notice id="email-compose-preview-error" tone="danger" testid="email-compose-preview-error">
          {previewError}
          {#snippet action()}
            <button
              type="button"
              class={buttonClass('subtle', 'sm')}
              disabled={busy}
              onclick={() => (previewRetry += 1)}
              data-testid="email-compose-preview-retry"
            >{t('retry')}</button>
          {/snippet}
        </Notice>
      {/if}
      {#if bodyFormat === 'markdown' && previewMode === 'preview'}
        {#if !previewError}
          <div class="grid min-h-52 content-start gap-2 rounded-xl border border-line bg-paper p-3" data-testid="email-compose-preview">
            {#if !body.trim()}
              <p class="text-callout text-muted">{t('emailPreviewEmpty')}</p>
            {:else if previewLoading}
              <p class="text-callout text-muted">{t('loading')}</p>
            {:else if renderedSource === body}
              <iframe
                title={t('emailPreviewMode')}
                sandbox=""
                srcdoc={previewSrcdoc(previewHtml)}
                class="min-h-48 w-full border-0"
                data-testid="email-compose-preview-frame"
              ></iframe>
            {/if}
          </div>
        {/if}
      {:else}
        <TextArea
          id="email-compose-body"
          aria-describedby={previewError ? 'email-compose-preview-error' : undefined}
          bind:value={body}
          label={t('emailBodyLabel')}
          class="editor-writing"
          rows={9}
          disabled={busy}
          data-testid="email-compose-body"
        />
      {/if}
    </div>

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
                aria-label={t('remove') + ' · ' + att.name}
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

  </div>
  {#snippet footer()}
    <div class="flex w-full flex-wrap items-center justify-between gap-2">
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
        {#if hasDraft && checkpoint}
          <button class={buttonClass('ghost', 'sm')} disabled={busy || attaching} onclick={() => discarding = true}>{t('discard')}</button>
        {:else if hasDraft}<span class="text-caption text-muted">{t('emailDraftSession')}</span>{/if}

      </div>
      <div class="flex items-center gap-2">
        <button type="button" class={buttonClass('ghost', 'sm')} disabled={busy} onclick={() => (open = false)}>
          {t('close')}
        </button>
        <button
          type="button"
          class={buttonClass('primary', 'sm')}
          disabled={!canSend}
          aria-busy={busy}
          onclick={() => void send(false)}
          data-testid="email-compose-send"
        >
          <Icon name={busy ? 'pending' : 'send'} class={busy ? 'motion-safe:animate-spin' : ''} />
          {busy ? t('sending') : `${t('send')} (${mod}↵)`}
        </button>
      </div>
    </div>
  {/snippet}
</Dialog>

<Confirm focusCancel bind:open={discarding} title={t('unsavedTitle')} description={t('unsavedBody')}
  confirm={t('discard')} tone="danger" onConfirm={discard} onReview={() => checkpoint?.restore()} />

<ContactPicker bind:open={pickerOpen} mode="all" onPick={handlePicked} />

<Confirm
  focusCancel
  testid="email-plaintext-group-confirm"
  bind:open={plaintextConfirmOpen}
  title={t('emailPlaintextGroupConfirmTitle')}
  description={t('emailPlaintextGroupConfirmBody', { recipients: pendingPlaintextRecipients.join(', ') })}
  confirm={t('emailPlaintextGroupConfirmAction')}
  tone="danger"
  onConfirm={async () => {
    plaintextConfirmOpen = false
    await send(true, expiredKeysForgotten)
  }}
  {onReview}
/>

<Confirm
  focusCancel
  testid="email-expired-pqmail-confirm"
  bind:open={expiredConfirmOpen}
  title={t('emailPqmailExpiredTitle')}
  description={t('emailPqmailExpiredBody', { recipients: pendingExpiredRecipients.join(', ') })}
  confirm={t('emailPqmailExpiredAction')}
  tone="danger"
  onConfirm={async () => {
    expiredConfirmOpen = false
    if (pendingPlaintextRecipients.length > 0) {
      expiredKeysForgotten = true
      plaintextConfirmOpen = true
    } else {
      await send(true, true)
    }
  }}
  {onReview}
/>

<Confirm
  focusCancel
  testid="email-conflict-pqmail-forget-confirm"
  bind:open={conflictForgetConfirmOpen}
  title={t('emailPqmailConflictForgetTitle')}
  description={t('emailPqmailConflictForgetBody', { recipients: conflictedRecipients.join(', ') })}
  confirm={t('emailPqmailForgetKey')}
  tone="danger"
  onConfirm={forgetConflictedKeys}
  {onReview}
/>
