<script lang="ts">
  import Confirm from '../../components/Confirm.svelte'
  import Notice from '../../components/page/Notice.svelte'
  import { buttonClass } from '../../components/ui'
  import { t, type Label } from '../../i18n/index.svelte'
  import { call, CallError, errorText } from '../../rpc'
  import type { PendingRow } from './pending'

  /**
   * What has not left this device or needs the person. Mail shows its own rows
   * above the list; the to-do page shows those that need the person.
   */
  let {
    rows,
    session,
    canEdit = false,
    onEdit,
    onChanged,
    onFailed,
    go
  }: {
    rows: PendingRow[]
    session: string
    canEdit?: boolean
    /** Returns a queued message to the composer; without it, Mail opens. */
    onEdit?: (id: string) => Promise<void>
    onChanged: () => unknown
    onFailed: (cause: unknown) => void
    go?: (path: string) => void
  } = $props()

  let showPaused = $state(false)
  let busy = $state(false)
  let dismissing = $state<PendingRow | null>(null)
  const paused = $derived(rows.some(row => row.state === 'paused'))
  const shown = $derived(rows.filter(row => showPaused || row.state !== 'paused'))
  const folders: Record<string, Label> = {
    inbox: 'emailFolderInbox', sent: 'emailFolderSent', archive: 'emailFolderArchive', trash: 'emailFolderTrash'
  }

  function reason(row: PendingRow): string {
    if (row.error === 'VERSION_CONFLICT' && row.kind === 'mark') return t('conflict')
    if (row.error === 'INTEGRITY_FAILED' && row.kind === 'mail') return t('mailDamaged')
    if (row.error === 'EXECUTION_UNKNOWN' && row.kind === 'mail') return t('emailSendUnconfirmed')
    if (row.error === 'AUTH_REQUIRED') return `${t('authLogin')} · ${t('mailQueued')}`
    if (row.error) return errorText(new CallError(row.error))
    return row.state === 'paused' ? '' : t('mailQueued')
  }

  async function act(run: () => Promise<unknown>) {
    if (busy) return
    busy = true
    try {
      await run()
      onChanged()
    } catch (cause) { onFailed(cause) }
    finally { busy = false }
  }
  const job = (row: PendingRow, action: string) => act(() => call('email/job_action', { session, id: row.id, action }))
</script>

{#snippet button(label: string, run: () => unknown, testid?: string, disabled = false)}
  <button class={buttonClass('subtle', 'xs')} disabled={busy || disabled} data-testid={testid} onclick={run}>{label}</button>
{/snippet}

{#if paused}
  <button class={buttonClass('subtle', 'xs')} data-testid="mail-show-paused" aria-expanded={showPaused} onclick={() => showPaused = !showPaused}>{t(showPaused ? 'hidePaused' : 'show')} · {t('mailPaused')}</button>
{/if}
{#each shown as row (row.kind + row.id)}
  <Notice tone={row.attention ? 'warn' : 'info'} testid={`pending-${row.kind}`}>
    {[row.state === 'paused' ? t('mailPaused') : '', row.kind === 'contacts' ? t('contactsProjectionPending', { count: row.count ?? 1 }) : '', reason(row)].filter(Boolean).join(' · ')}
    {#if row.subject}· <bdi>{row.subject}</bdi>{/if}
    {#if row.kind === 'mark' && row.folder && row.remote_folder}
      · {t(folders[row.remote_folder]!)} <span class="inline-block rtl:-scale-x-100">→</span> {t(folders[row.folder]!)}
    {/if}
    {#snippet action()}
      {#if row.kind === 'mark'}
        {@render button(t('keepRemoteMail'), () => job(row, 'keep_remote'), 'mail-keep-remote')}
        {@render button(t('retry'), () => job(row, 'retry_change'))}
      {:else if row.kind === 'channel'}
        {#if go}{@render button(t('open'), () => go(`/channels?open=${row.channel}`), 'pending-open-channel')}{/if}
      {:else if row.kind === 'contacts'}
        {@render button(t('contactsProjectionRetry'), () => act(() => call('contacts/sync_projection')))}
      {:else}
        {#if row.can_edit}
          {#if onEdit}{@render button(t('edit'), () => act(() => onEdit(row.id)), 'mail-edit', !canEdit)}
          {:else if go}{@render button(t('open'), () => go('/email'), 'pending-open-mail')}{/if}
        {/if}
        {#if row.can_resume}{@render button(t('resume'), () => job(row, 'resume'), 'mail-resume')}{/if}
        {#if row.can_pause}{@render button(t('pause'), () => job(row, 'pause'), 'mail-pause')}{/if}
        {#if row.can_settle}{@render button(t('mailSettleSent'), () => job(row, 'sent'), 'mail-settle')}{/if}
        {#if row.can_cancel}{@render button(t('cancel'), () => act(() => call('email/cancel_queued', { session, id: row.id })))}
        {:else if row.can_dismiss}{@render button(t('mailDismiss'), () => { dismissing = row }, 'mail-dismiss')}{/if}
      {/if}
    {/snippet}
  </Notice>
{/each}

<Confirm
  bind:open={() => dismissing !== null, open => { if (!open) dismissing = null }}
  title={t('mailDismiss')}
  description={t(dismissing?.error === 'INTEGRITY_FAILED' ? 'mailDamaged' : 'mailDismissBody')}
  confirm={t('mailDismiss')}
  focusCancel
  testid="mail-dismiss-confirm"
  onConfirm={async () => {
    await call('email/job_action', { session, id: dismissing!.id, action: 'dismiss' })
    dismissing = null
    onChanged()
  }}
  onReview={onChanged}
/>
