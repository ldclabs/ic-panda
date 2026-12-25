<script lang="ts">
  import { onDestroy, untrack } from 'svelte'
  import { DropdownMenu } from 'bits-ui'
  import { localeDir } from '../../../shared/locales'
  import ParticipantAvatar from './ParticipantAvatar.svelte'
  import CopyButton from '../../components/CopyButton.svelte'
  import ContactPicker from '../../components/ContactPicker.svelte'
  import Checkbox from '../../components/Checkbox.svelte'
  import { copyText } from '../../components/clipboard'
  import Dialog from '../../components/Dialog.svelte'
  import Icon from '../../components/Icon.svelte'
  import QrImage from '../../components/QrImage.svelte'
  import Segmented from '../../components/Segmented.svelte'
  import TextField from '../../components/TextField.svelte'
  import Tooltip from '../../components/Tooltip.svelte'
  import { iconButtonClass, buttonClass, cn, menuContentClass, menuItemClass } from '../../components/ui'
  import { locale, t } from '../../i18n/index.svelte'
  import { call, errorText, when } from '../../rpc'
  import { toast } from '../../components/toast.svelte'
  import { shortId } from '../../shell/session'
  import { invitationLink, mayRotate, ordered, roleLabel, roles } from './channels'
  import { label } from './names.svelte'

  /**
   * The members drawer: each member's name, role, the epoch they joined at
   * and the history granted to them. The owner changes roles and rotation;
   * the owner removes anyone else and admins remove members and publishers,
   * once confirmed. Managers invite by account ID or name, as a member or a
   * publisher; an invitation made while the epoch is active carries its key,
   * so the member reads it from its start, and rotating first keeps what was
   * written from them. Open invitations list with a link to hand over again
   * and a withdraw.
   */
  let {
    channel,
    ledger,
    me,
    owner,
    manages,
    rotates,
    busy,
    onControl,
    onHistory,
    onInvite,
    onClose
  }: {
    channel: any
    ledger: any
    me: string | undefined
    owner: boolean
    manages: boolean
    rotates: boolean
    busy: boolean
    onControl: (action: Record<string, unknown>) => void
    onHistory: (member: any) => void
    onInvite: (target: string, role: string, rekey: boolean) => Promise<any | null>
    onClose: () => void
  } = $props()

  let alive = true
  onDestroy(() => { alive = false })
  let target = $state('')
  let pickerOpen = $state(false)
  let role = $state('member')
  let rekey = $state(false)
  let inviting = $state(false)
  let invitation = $state.raw<any>(null)
  let invitationQr = $state<string | null>(null)
  let qrDialog = $state<{ link: string; qr: string | null; loading: boolean } | null>(null)
  let removing = $state<any>(null)
  let inviteGeneration = 0
  let qrGeneration = 0
  let lastChannelId = $state<string | undefined>(undefined)

  const members = $derived(ordered(ledger))
  const inviteBusy = $derived(busy || inviting)

  $effect(() => {
    const id = channel?.id
    if (id === untrack(() => lastChannelId)) return
    lastChannelId = id
    inviteGeneration++
    qrGeneration++
    inviting = false
    invitation = null
    invitationQr = null
    qrDialog = null
    target = ''
    rekey = false
  })
  /** Open invitations: those this device made carry their packet. */
  const open = $derived(
    Object.entries(ledger.invitations ?? {})
      .filter(([, i]: [string, any]) => i.expires_at > Date.now() && i.epoch === ledger.epoch)
      .map(([id, i]: [string, any]) => ({ id, ...i, packet: channel.invites?.[id] ?? null }))
  )

  async function loadInvitationQr(packet: any, run: number) {
    const link = invitationLink(packet)
    try {
      const res = await call<{ qr?: string }>('qr/png', { text: link })
      if (alive && run === inviteGeneration) {
        invitationQr = res?.qr ?? null
      }
    } catch {
      // Text link and copy actions remain available if QR rendering fails.
    }
  }

  async function openPacketQr(packet: any) {
    const link = invitationLink(packet)
    const run = ++qrGeneration
    qrDialog = { link, qr: null, loading: true }
    try {
      const res = await call<{ qr?: string }>('qr/png', { text: link })
      if (alive && run === qrGeneration && qrDialog) {
        qrDialog = { link, qr: res?.qr ?? null, loading: false }
      }
    } catch (e) {
      if (alive && run === qrGeneration) {
        qrDialog = null
        toast(() => errorText(e))
      }
    }
  }

  async function invite() {
    if (inviteBusy || !target.trim()) return
    const run = ++inviteGeneration
    inviting = true
    try {
      const made = await onInvite(target.trim(), role, rekey && ledger.status === 'active')
      if (!alive || run !== inviteGeneration) return
      if (made) {
        invitation = made
        invitationQr = null
        target = ''
        rekey = false
        void loadInvitationQr(made, run)
      }
    } finally {
      if (alive && run === inviteGeneration) inviting = false
    }
  }

  /** Who may remove a member: the owner anyone else, an admin members and publishers. */
  const removable = (member: any) => member.account !== me && member.role !== 'owner' && (owner || (manages && (member.role === 'member' || member.role === 'publisher')))
</script>

{#snippet handOver(packet: any)}
  <div class="grid gap-2 rounded-xl border border-line bg-surface p-2.5" data-testid="channel-invitation-box">
    <p class="text-caption text-muted">{t('invitationHint')}</p>
    {#if invitationQr}
      <QrImage src={invitationQr} alt={t('channelInvitationQr')} size={152} class="justify-self-center" testid="channel-invitation-qr" />
    {/if}
    <input readonly value={invitationLink(packet)} aria-label={t('copyLink')} class="font-mono text-code" data-testid="channel-invitation-link" />
    <textarea readonly aria-label={t('copyJson')} class="hidden" data-testid="channel-invitation">{JSON.stringify(packet)}</textarea>
    <div class="flex flex-wrap gap-1.5">
      <CopyButton class={buttonClass('secondary', 'sm')} value={() => invitationLink(packet)} testid="invitation-copy-link" icon="link" label={t('copyLink')} />
      <CopyButton class={buttonClass('ghost', 'sm')} value={() => JSON.stringify(packet)} label={t('copyJson')} />
    </div>
  </div>
{/snippet}

<div class="flex h-full min-h-0 flex-col" data-testid="channel-members">
  <header class="flex h-12 shrink-0 items-center gap-2 border-b border-line ps-4 pe-2">
    <Icon name="members" class="text-faint" />
    <b class="flex-1 text-body font-semibold">{t('members')} <span class="font-normal text-faint">{members.length}</span></b>
    <span class="inline-flex shrink-0 items-center gap-1 text-caption text-faint" data-testid="channel-epoch"><Icon name="epoch" class="size-3" />{t('epochN', { n: ledger.epoch })}</span>
    <button class={iconButtonClass('ghost', 'lg')} aria-label={t('close')} onclick={onClose}><Icon name="close" /></button>
  </header>
  <ul class="min-h-0 flex-1 overflow-y-auto p-2">
    {#each members as member (member.account)}
      {@const editable = member.account !== me && member.role !== 'owner' && (owner || removable(member) || (manages && member.joined_epoch > 1))}
      <li class="flex items-start gap-2.5 rounded-lg px-2 py-2 hover:bg-wash/60">
        <ParticipantAvatar account={member.account} />
        <div class="min-w-0 flex-1">
          <div class="flex min-w-0 items-center gap-1.5">
            <Tooltip content={member.account}>
              {#snippet children(props)}
                <button {...props} class="min-w-0 truncate text-body font-medium outline-none hover:text-forest focus-visible:underline" onclick={() => copyText(member.account)}>
                  <bdi>{label(member.account, false)}</bdi>
                </button>
              {/snippet}
            </Tooltip>
            {#if member.account === me}<span class="rounded bg-wash px-1 text-caption text-muted">{t('you')}</span>{/if}
          </div>
          <p class="mt-0.5 text-caption text-faint">
            <span class={cn(member.role === 'owner' && 'font-medium text-forest')}>{t(roleLabel[member.role] ?? 'roleMember')}</span>
            · {t('joinedEpoch', { epoch: member.joined_epoch })}
          </p>
          {#if mayRotate(ledger, member.account) || member.history.length}
            <div class="mt-1 flex flex-wrap gap-1">
              {#if mayRotate(ledger, member.account)}
                <span class="inline-flex items-center gap-1 rounded bg-wash px-1.5 text-caption leading-[18px] text-ink-2"><Icon name="epoch" class="size-3" />{t('canRotate')}</span>
              {/if}
              {#if member.history.length}
                <span class="rounded bg-wash px-1.5 text-caption leading-[18px] text-ink-2">
                  {t('history')} {member.history.map((h: number[]) => `${h[0]}–${h[1]}`).join(', ')}
                </span>
              {/if}
            </div>
          {/if}
        </div>
        {#if editable}
          <DropdownMenu.Root dir={localeDir(locale())}>
            <DropdownMenu.Trigger class={iconButtonClass('ghost', 'md')} aria-label={t('moreActions')} disabled={busy} data-testid="member-actions">
              <Icon name="more" />
            </DropdownMenu.Trigger>
            <DropdownMenu.Portal>
              <DropdownMenu.Content align="end" sideOffset={4} class={cn(menuContentClass, 'min-w-52')} data-testid="member-actions-menu">
                {#if owner}
                  <DropdownMenu.RadioGroup
                    value={member.role}
                    onValueChange={(role) => role !== member.role && onControl({ type: 'role', account: member.account, role, can_rotate: member.can_rotate })}
                  >
                    <DropdownMenu.GroupHeading class="px-2.5 pt-1.5 pb-1 text-caption font-medium text-faint">{t('role')}</DropdownMenu.GroupHeading>
                    {#each roles as role (role)}
                      <DropdownMenu.RadioItem value={role} class={menuItemClass} data-value={role}>
                        {#snippet children({ checked })}
                          {t(roleLabel[role])}
                          {#if checked}<Icon name="check" class="size-3.5" />{/if}
                        {/snippet}
                      </DropdownMenu.RadioItem>
                    {/each}
                  </DropdownMenu.RadioGroup>
                  {#if member.role !== 'admin'}
                    <DropdownMenu.CheckboxItem
                      checked={member.can_rotate}
                      onCheckedChange={(on) => onControl({ type: 'role', account: member.account, role: member.role, can_rotate: on })}
                      class={menuItemClass}
                    >
                      {#snippet children({ checked })}
                        {t('allowRotate')}
                        {#if checked}<Icon name="check" class="size-3.5" />{/if}
                      {/snippet}
                    </DropdownMenu.CheckboxItem>
                  {/if}
                  <DropdownMenu.Separator class="my-1 h-px bg-line" />
                {/if}
                {#if manages && member.joined_epoch > 1}
                  <DropdownMenu.Item class={menuItemClass} onSelect={() => onHistory(member)} data-testid="member-history">
                    <span class="flex items-center gap-2"><Icon name="legacy" class="text-faint" />{t('grantHistory')}…</span>
                  </DropdownMenu.Item>
                {/if}
                {#if removable(member)}
                  <DropdownMenu.Item class={cn(menuItemClass, 'text-danger')} onSelect={() => (removing = member)} data-testid="member-remove">
                    <span class="flex items-center gap-2"><Icon name="leave" />{t('removeMember')}…</span>
                  </DropdownMenu.Item>
                {/if}
              </DropdownMenu.Content>
            </DropdownMenu.Portal>
          </DropdownMenu.Root>
        {/if}
      </li>
    {/each}
    {#if open.length}
      <li class="px-2 pt-3 pb-1 text-caption font-medium text-faint">{t('openInvitations')}</li>
      {#each open as item (item.id)}
        <li class="flex items-center gap-2.5 rounded-lg px-2 py-1.5" data-testid="open-invitation">
          <ParticipantAvatar account={item.account} size="sm" />
          <div class="min-w-0 flex-1">
            <p class="truncate text-callout"><bdi>{label(item.account, false)}</bdi></p>
            <p class="text-caption text-faint">{t(roleLabel[item.role] ?? 'roleMember')} · {t('expires')} {when(item.expires_at)}</p>
          </div>
          <div class="flex shrink-0 items-center">
            {#if item.packet}
              <Tooltip content={t('showQr')}>
                {#snippet children(props)}
                  <button
                    {...props}
                    type="button"
                    class={iconButtonClass('ghost', 'md')}
                    aria-label={t('showQr')}
                    onclick={() => void openPacketQr(item.packet)}
                    data-testid="invitation-show-qr"
                  ><Icon name="pair" /></button>
                {/snippet}
              </Tooltip>
              <Tooltip content={t('copyLink')}>
                {#snippet children(props)}
                  <CopyButton {...props} class={iconButtonClass('ghost', 'md')} aria-label={t('copyLink')} value={() => invitationLink(item.packet)} icon="link" />
                {/snippet}
              </Tooltip>
            {/if}
            {#if manages}
              <Tooltip content={t('withdrawInvitation')}>
                {#snippet children(props)}
                  <button
                    {...props}
                    class={iconButtonClass('ghost', 'md')}
                    aria-label={t('withdrawInvitation')}
                    disabled={busy}
                    onclick={() => onControl({ type: 'revoke_invite', invitation_id: item.id })}
                    data-testid="invitation-revoke"><Icon name="close" /></button
                  >
                {/snippet}
              </Tooltip>
            {/if}
          </div>
        </li>
      {/each}
    {/if}
  </ul>
  {#if manages && ledger.status !== 'archived'}
    <div class="grid max-h-[70%] shrink-0 gap-2 overflow-y-auto border-t border-line p-3">
      <div class="flex gap-1.5">
        <TextField
          bind:value={target}
          disabled={inviteBusy}
          label={t('accountOrName')}
          hideLabel
          placeholder={t('accountOrName')}
          class="min-w-0 flex-1 [&_input::placeholder]:font-sans"
          mono
          spellcheck="false"
          onkeydown={(e) => { if (e.key === 'Enter' && !e.isComposing) { e.preventDefault(); void invite() } }}
          data-testid="invite-account"
        />
        <Tooltip content={t('contactsPickerLabel')}>
          {#snippet children(props)}
            <button
              {...props}
              type="button"
              class={iconButtonClass('secondary', 'md')}
              aria-label={t('contactsPickerLabel')}
              disabled={inviteBusy}
              onclick={() => (pickerOpen = true)}
              data-testid="invite-contact-picker"
            >
              <Icon name="profile" />
            </button>
          {/snippet}
        </Tooltip>
        <button type="button" class={buttonClass('secondary')} disabled={inviteBusy || !target.trim()} aria-busy={inviting} onclick={invite} data-testid="invite-submit">
          {#if inviting}<Icon name="pending" class="motion-safe:animate-spin" />{/if}
          {t(inviting ? 'inviting' : 'invite')}
        </button>
      </div>
      <Segmented
        bind:value={role}
        disabled={inviteBusy}
        options={[
          { value: 'member', label: t('roleMember') },
          { value: 'publisher', label: t('rolePublisher') }
        ]}
        label={t('role')}
        testid="invite-role"
      />
      {#if ledger.status === 'active'}
        <p class="text-caption text-faint" data-testid="invite-reads">{t('inviteReads', { epoch: rekey ? ledger.epoch + 1 : ledger.epoch })}</p>
        {#if rotates}<Checkbox bind:checked={rekey} disabled={inviteBusy} class="text-callout" testid="invite-rekey">{t('inviteRekey')}</Checkbox>{/if}
      {:else}
        <p class="text-caption text-faint" data-testid="invite-reads">{t('inviteNext')}</p>
      {/if}
      {#if invitation}{@render handOver(invitation)}{/if}
    </div>
  {/if}
</div>

{#if qrDialog}
  <Dialog
    bind:open={() => !!qrDialog, (open) => { if (!open) { qrGeneration++; qrDialog = null } }}
    title={t('channelInvitationQr')}
    description={t('invitationHint')}
    icon="pair"
    wide
    testid="qr-zoom-dialog"
  >
    <div class="grid justify-items-center gap-3 py-1">
      {#if qrDialog.loading}
        <p class="py-12 text-callout text-muted" role="status">{t('loading')}</p>
      {:else if qrDialog.qr}
        <div class="rounded-2xl border border-line bg-white p-4 shadow-control">
          <img
            src={qrDialog.qr}
            alt={t('channelInvitationQr')}
            class="block aspect-square size-[min(520px,calc(100vw-120px),calc(100vh-260px))] max-w-full [image-rendering:pixelated]"
            data-testid="qr-zoom-image"
          />
        </div>
      {/if}
      <CopyButton class={buttonClass('secondary', 'sm')} value={() => qrDialog?.link ?? ''} icon="link" label={t('copyLink')} />
    </div>
    {#snippet footer()}
      <span class="flex-1"></span>
      <button type="button" class={buttonClass('secondary', 'sm')} onclick={() => { qrGeneration++; qrDialog = null }}>{t('close')}</button>
    {/snippet}
  </Dialog>
{/if}

{#if removing}
  <Dialog
    bind:open={() => !!removing, (open) => !open && (removing = null)}
    title={t('removeTitle', { name: label(removing.account) })}
    description={t('removeHint')}
    icon="leave"
    tone="danger"
    testid="member-remove-dialog"
  >
    <p class="font-mono text-code text-faint">{shortId(removing.account)}</p>
    {#snippet footer()}
      <span class="flex-1"></span>
      <button class={buttonClass('ghost')} onclick={() => (removing = null)}>{t('cancel')}</button>
      <button
        class={buttonClass('danger')}
        disabled={busy}
        onclick={() => {
          onControl({ type: 'remove', account: removing.account })
          removing = null
        }}
        data-testid="member-remove-confirm">{t('removeMember')}</button
      >
    {/snippet}
  </Dialog>
{/if}

<ContactPicker
  bind:open={pickerOpen}
  mode="dmsg"
  onPick={(picked) => {
    target = picked.accountId ?? (picked.handle ? `@${picked.handle}` : '')
  }}
/>
