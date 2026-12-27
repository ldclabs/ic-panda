<script lang="ts">
  import { deviceCapabilities, deviceCapabilityName, deviceRoleName } from './security'
  import { onDestroy } from 'svelte'
  import Checkbox from '../components/Checkbox.svelte'
  import CopyButton from '../components/CopyButton.svelte'
  import Collapsible from '../components/Collapsible.svelte'
  import Dialog from '../components/Dialog.svelte'
  import Icon from '../components/Icon.svelte'
  import SecretInput from '../components/SecretInput.svelte'
  import Segmented from '../components/Segmented.svelte'
  import Select from '../components/Select.svelte'
  import QrCamera from '../components/QrCamera.svelte'
  import QrImage from '../components/QrImage.svelte'
  import Fact from '../components/page/Fact.svelte'
  import Pill from '../components/page/Pill.svelte'
  import Id from '../components/page/Id.svelte'
  import Notice from '../components/page/Notice.svelte'
  import { buttonClass } from '../components/ui'
  import { t } from '../i18n/index.svelte'
  import { bridge, call, code, errorText, when } from '../rpc'
  import { nowSecond } from '../window-state.svelte'

  let { disabled = false, enrollmentOnly = false, canInvite = true, account }: { account?: string; disabled?: boolean; enrollmentOnly?: boolean; canInvite?: boolean } = $props()
  type ReplaceableDevice = { device_id: string; role: string; label?: string | null; platform?: string | null; current?: boolean; is_last_admin?: boolean }
  type QuotaView = { plan?: string | null; device_count?: number; device_limit?: number | null; quota_full?: boolean; replaceable_devices?: ReplaceableDevice[] }
  type Candidate = {
    token: string
    device_id: string
    device_label?: string | null
    device_platform?: string | null
    principal?: string
    code?: string
    role?: string
    capabilities?: string[]
    flexible_role?: boolean
    replaces?: string | null
    expires_at?: number
    kind?: string
    route?: string
    approvers?: string[]
    can_enroll?: boolean
    key_id?: string
    qr?: string
    quota?: QuotaView
  }
  type Invitation = { id: string; token: string; qr: string; expires_at: number; candidate?: Candidate; replaces?: string | null; quota?: QuotaView }

  let alive = true
  let revision = 0
  let timer: ReturnType<typeof setTimeout> | undefined
  let open = $state(false)
  let manual = $state(false)
  let scanning = $state(false)
  let cameraTurn = 0
  let request = $state('')
  let candidate = $state<Candidate | null>(null)
  let invitation = $state<Invitation | null>(null)
  let quotaGate = $state<QuotaView | null>(null)
  let inviteReplaces = $state('')
  let chosenRole = $state('Administrator')
  let chosenCaps = $state<string[]>(['ContentSign', 'VaultUnlock', 'RootManage'])
  let chosenReplaces = $state('')
  let busy = $state('')
  let error = $state('')
  let preflightNotice = $state('')
  let loginApproval = $state('')
  let loginApproved = $state(false)
  let otherAdmins = $state<string[] | null>(null)
  let pending = $state('')
  let enrollment = $state<{ token: string; device_id: string; key_id: string; qr?: string } | null>(null)

  const now = $derived(open ? nowSecond() : Date.now())
  const wrongKind = $derived(enrollmentOnly && !!candidate && candidate.kind !== 'approval_key')
  const handoff = $derived(candidate?.route === 'handoff' && !wrongKind)
  const expired = $derived(!!candidate?.expires_at && candidate.expires_at <= Math.max(now, Date.now()))
  const candidateQuotaFull = $derived(candidate?.route === 'quota_full' && !chosenReplaces)
  /** This device only goes when the request says so: its successor then finishes the handover. */
  const replaceOptions = $derived((candidate?.quota?.replaceable_devices ?? []).filter(dev => !dev.current || dev.device_id === candidate?.replaces))
  const canApproveCandidate = $derived(
    !!candidate &&
    (!candidate.route || candidate.route === 'approve' || (candidate.route === 'quota_full' && !!chosenReplaces)) &&
    (!candidate.flexible_role || chosenCaps.length > 0) &&
    (!enrollmentOnly || candidate.kind === 'approval_key')
  )

  function applyCandidate(next: Candidate) {
    candidate = next
    preflightNotice = ''
    chosenRole = next.role ?? 'Administrator'
    chosenCaps = (next.capabilities ?? ['ContentSign', 'VaultUnlock', 'RootManage']).filter(c => deviceCapabilities.has(c))
    chosenReplaces = next.replaces ?? ''
  }

  function pickRole(nextRole: string) {
    if (nextRole !== 'Administrator' && nextRole !== 'Member') return
    chosenRole = nextRole
    pending = ''
    chosenCaps = nextRole === 'Administrator'
      ? ['ContentSign', 'VaultUnlock', 'RootManage']
      : ['ContentSign', 'VaultUnlock']
  }

  function cancelInvitation() {
    if (timer) clearTimeout(timer)
    const previous = invitation
    invitation = null
    if (previous) void call('device/pair_invite_cancel', { id: previous.id }).catch(() => {})
  }

  function setOpen(value: boolean) {
    open = value
    if (!value) {
      revision++; cancelInvitation(); scanning = false; busy = ''; candidate = null; enrollment = null
      quotaGate = null; inviteReplaces = ''; chosenReplaces = ''
      request = ''; pending = ''; loginApproval = ''; loginApproved = false; otherAdmins = null; error = ''; preflightNotice = ''
    }
  }

  onDestroy(() => { alive = false; revision++; cancelInvitation() })
  const current = (turn: number) => alive && open && revision === turn

  function setRequest(value: string) {
    revision++; request = value; candidate = null; enrollment = null; pending = ''; error = ''; preflightNotice = ''; busy = ''
  }

  function deviceOptionLabel(dev: ReplaceableDevice) {
    const base = dev.label || deviceRoleName(dev.role, t)
    const plat = dev.platform ? ` (${dev.platform})` : ''
    const here = dev.current ? ` · ${t('thisDevice')}` : ''
    return `${base}${plat}${here} · ${dev.device_id.slice(0, 8)}`
  }

  async function poll(turn: number, invite: Invitation) {
    try {
      const next: Invitation = await call('device/pair_invite_status', { id: invite.id })
      if (!current(turn)) return
      error = ''
      if (loginApproval) {
        const receipt = await call<{ state: string }>('approval/show', { id: loginApproval })
        if (!current(turn)) return
        if (['rejected', 'cancelled', 'failed', 'expired'].includes(receipt.state)) {
          loginApproval = ''; loginApproved = false; error = t('pairRefreshRequest'); cancelInvitation(); return
        }
        if (receipt.state === 'done') loginApproved = true
        if (receipt.state !== 'done' || next.candidate?.kind === 'login_binding' || !next.candidate) {
          timer = setTimeout(() => void poll(turn, invite), 1500); return
        }
      }
      if (next.candidate) {
        if (next.candidate.kind === 'login_binding') {
          request = next.candidate.token; applyCandidate(next.candidate); return
        }
        const token = next.candidate.token
        const preview = await call<Candidate>('device/pair_inspect', { token })
        if (!current(turn)) return
        loginApproval = ''; loginApproved = false
        request = token
        applyCandidate({ ...preview, token, code: next.candidate.code ?? preview.code })
        cancelInvitation()
      } else timer = setTimeout(() => void poll(turn, invite), 1500)
    } catch (e) {
      if (current(turn)) {
        error = requestError(e)
        if (['UNAVAILABLE', 'NETWORK_UNAVAILABLE', 'EXECUTION_UNKNOWN', 'POLICY_STALE'].includes(code(e)) && invite.expires_at > Date.now()) timer = setTimeout(() => void poll(turn, invite), 5000)
        else cancelInvitation()
      }
    }
  }

  async function invite(replacesDevice = inviteReplaces) {
    cancelInvitation()
    const turn = ++revision
    inviteReplaces = replacesDevice
    quotaGate = null
    loginApproval = ''; loginApproved = false; otherAdmins = null; manual = false; scanning = false
    candidate = null; enrollment = null; request = ''; pending = ''; error = ''; preflightNotice = ''; busy = 'invite'
    try {
      const next = await call<Invitation & { route?: string; approvers?: string[]; quota?: QuotaView }>('device/pair_invite', {
        with_login: true,
        single_enroll: true,
        ...(replacesDevice ? { replaces: replacesDevice } : {})
      })
      if (next.route === 'handoff') { if (current(turn)) otherAdmins = next.approvers ?? []; return }
      if (next.route === 'quota_full') { if (current(turn)) quotaGate = next.quota ?? { quota_full: true, replaceable_devices: [] }; return }
      if (!current(turn)) { if (next.id) void call('device/pair_invite_cancel', { id: next.id }).catch(() => {}); return }
      invitation = next
      void poll(turn, next)
    } catch (e) { if (current(turn)) error = errorText(e) }
    finally { if (current(turn)) busy = '' }
  }

  function begin() {
    if (disabled || !canInvite) return
    open = true
    void invite('')
  }

  function beginRequest() {
    if (disabled) return
    open = true
    paste()
  }

  function paste() {
    revision++; cancelInvitation(); scanning = false; candidate = null; enrollment = null; quotaGate = null
    inviteReplaces = ''; chosenReplaces = ''
    request = ''; pending = ''; loginApproval = ''; loginApproved = false; otherAdmins = null; busy = ''; error = ''; preflightNotice = ''; manual = true
  }

  function camera() {
    if (busy || pending) return
    cameraTurn = ++revision
    candidate = null; error = ''; scanning = true
  }

  async function readFrame(image: string) {
    const turn = cameraTurn
    const preview = await call<Candidate>('device/pair_scan', { image })
    if (!current(turn) || !scanning) return
    request = preview.token; applyCandidate(preview); scanning = false
  }

  async function scanImage(source: 'file' | 'clipboard') {
    if (busy || pending) return
    const turn = ++revision
    busy = 'scan'; error = ''; candidate = null
    try {
      const preview = await bridge<Candidate | null>(() => window.dmsg.deviceQrImage(source))
      if (current(turn) && preview) { request = preview.token; applyCandidate(preview) }
    } catch (e) { if (current(turn)) error = requestError(e) }
    finally { if (current(turn)) busy = '' }
  }

  function requestError(e: unknown) {
    return ['EXPIRED', 'VERSION_CONFLICT'].includes(code(e)) ? t('pairRefreshRequest') : errorText(e)
  }

  async function inspect() {
    if (!request.trim() || busy) return
    const turn = ++revision, token = request.trim()
    busy = 'inspect'; error = ''; candidate = null
    try {
      const preview = await call<Candidate>('device/pair_inspect', { token })
      if (current(turn)) applyCandidate({ ...preview, token })
    } catch (e) { if (current(turn)) error = requestError(e) }
    finally { if (current(turn)) busy = '' }
  }

  async function enrollHere() {
    if (!candidate?.can_enroll || busy) return
    const turn = revision
    busy = 'enroll'; error = ''
    try {
      const value = await call<NonNullable<typeof enrollment>>('device/key_request', { biometry_only: false })
      if (current(turn)) enrollment = value
    } catch (e) { if (current(turn)) error = errorText(e) }
    finally { if (current(turn)) busy = '' }
  }

  async function review() {
    if (!candidate || busy || expired || disabled || !canApproveCandidate || candidateQuotaFull) return
    const turn = revision
    busy = 'submit'; error = ''; preflightNotice = ''
    try {
      if (!pending) {
        let result: { id?: string; requests?: { id: string }[] }
        if (candidate.kind === 'login_binding') {
          result = await call<{ id: string }>('account/bind_approve', { token: candidate.token, principal: candidate.principal })
        } else if (candidate.kind === 'approval_key') {
          result = await call<{ id: string }>('device/key_approve', { token: candidate.token, device: candidate.device_id })
        } else if (candidate.kind === 'succession') {
          result = await call<{ id?: string; requests?: { id: string }[] }>('device/succession_approve', { token: candidate.token, device: candidate.device_id })
        } else {
          result = await call<{ id?: string; requests?: { id: string }[] }>('device/approve', {
            token: candidate.token,
            device: candidate.device_id,
            ...(candidate.flexible_role ? { role: chosenRole, capabilities: chosenCaps, replaces: chosenReplaces || null } : {})
          })
        }
        if (!current(turn)) return
        if (Array.isArray(result.requests) && result.requests.length) {
          preflightNotice = `${t('successionApprovals', { n: result.requests.length })} ${t('successionRefreshRequest')}`
          if (result.requests[0]?.id) await bridge(() => window.dmsg.openApproval(result.requests![0].id))
          return
        }
        if (!result.id) throw new Error('INTEGRITY_FAILED')
        pending = result.id
      }
      await bridge(() => window.dmsg.openApproval(pending))
      if (!current(turn)) return
      if (candidate?.kind === 'login_binding' && invitation) {
        loginApproval = pending; loginApproved = false; pending = ''; candidate = null
        void poll(turn, invitation)
      } else setOpen(false)
    } catch (e) {
      if (current(turn)) {
        if (!pending && candidate && code(e) === 'VERSION_CONFLICT') candidate = { ...candidate, route: 'refresh' }
        else error = requestError(e)
      }
    }
    finally { if (current(turn)) busy = '' }
  }
</script>

<div class="flex flex-wrap gap-2">
  {#if !enrollmentOnly}<button class={buttonClass('secondary', 'sm')} disabled={disabled || !canInvite} onclick={begin} data-testid="device-authorize"><Icon name="pair" />{t('authorizeDevice')}</button>{/if}
  <button class={buttonClass('ghost', 'sm')} {disabled} onclick={beginRequest} data-testid={enrollmentOnly ? "security-key-approve" : "device-pair-open-scan"}><Icon name="scan" />{t(enrollmentOnly ? 'approveKeyRequest' : 'scanDeviceRequest')}</button>
</div>

<Dialog
  bind:open={() => open, setOpen}
  title={t(handoff ? (enrollment ? 'pairEnableApprovals' : 'pairContinueElsewhere') : enrollmentOnly || candidate?.kind === 'approval_key' ? 'approveKeyRequest' : 'authorizeDevice')}
  description={otherAdmins ? t('pairContinueElsewhere') : handoff ? t('pairScanWithAdmin') : candidate?.code ? t('joinCompareHint') : manual ? t('scanDeviceRequestHint') : t('joinShowHint')}
  icon="pair"
  dismissible={busy !== 'submit' && !(loginApproval && invitation)}
  testid="device-authorization"
>
  <div class="grid gap-4">
    {#if error}<Notice failure={error} tone="danger" testid="device-authorization-error">{error}</Notice>{/if}
    {#if preflightNotice}<Notice>{preflightNotice}</Notice>{/if}
    {#if manual && !handoff}
      {#if scanning}
        <QrCamera onImage={readFrame} onCancel={() => { revision++; scanning = false }} />
      {:else}
        <div class="flex flex-wrap gap-2">
          <button class={buttonClass('secondary', 'sm')} disabled={!!busy || !!pending} onclick={camera} data-testid="device-pair-camera"><Icon name="scan" />{t('scanQrCamera')}</button>
          <button class={buttonClass('secondary', 'sm')} disabled={!!busy || !!pending} onclick={() => scanImage('file')} data-testid="device-pair-image">{t('scanQrImage')}</button>
          <button class={buttonClass('secondary', 'sm')} disabled={!!busy || !!pending} onclick={() => scanImage('clipboard')} data-testid="device-pair-clipboard">{t('scanQrClipboard')}</button>
        </div>
        <SecretInput label={t('pasteRequest')} bind:value={() => request, setRequest} multiline disabled={busy === 'submit' || !!pending} testid="device-pair-request" />
        <button class={buttonClass('secondary', 'sm', 'justify-self-start')} disabled={!!busy || !request.trim() || !!pending} onclick={inspect} data-testid="device-pair-inspect">{t('review')}</button>
      {/if}
    {:else if otherAdmins}
      <Notice>{t(otherAdmins.length ? 'pairContinueElsewhere' : 'pairNoApprover')}</Notice>
      {#each otherAdmins as id (id)}<Id {id} full wrap />{/each}
    {:else if quotaGate}
      <Notice tone="warn" testid="device-quota-full">
        {quotaGate.plan ? t('deviceQuotaFull', { plan: quotaGate.plan, limit: quotaGate.device_limit ?? 0 }) : t('deviceQuotaFullGeneric')}
      </Notice>
      {#if quotaGate.replaceable_devices?.length}
        <ul class="grid gap-1.5" data-testid="device-quota-replace-list">
          {#each quotaGate.replaceable_devices as dev (dev.device_id)}
            <li>
              <button
                type="button"
                disabled={!!busy}
                onclick={() => void invite(dev.device_id)}
                class="flex w-full flex-wrap items-center gap-2 rounded-lg border border-line bg-surface px-3 py-2.5 text-start transition-colors hover:bg-wash"
              >
                <span class="text-body font-medium">{dev.label || deviceRoleName(dev.role, t)}</span>
                {#if dev.label}<Pill>{deviceRoleName(dev.role, t)}</Pill>{/if}
                {#if dev.platform}<Pill>{dev.platform}</Pill>{/if}
                {#if dev.current}<Pill tone="forest">{t('thisDevice')}</Pill>{/if}
                <span class="ms-auto font-mono text-code text-muted">{dev.device_id.slice(0, 8)}…{dev.device_id.slice(-4)}</span>
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    {:else if loginApproval && invitation && !candidate}
      <div class="grid justify-items-start gap-2">
        <p role="status">{t(loginApproved ? 'joinWaitDevice' : 'joinWaitLogin')}</p>
        {#if !loginApproved}
          <button class={buttonClass('secondary', 'sm')} onclick={() => void bridge(() => window.dmsg.openApproval(loginApproval)).catch(e => { error = errorText(e) })} data-testid="device-pair-open-login-approval">{t('securityViewApproval')}</button>
        {/if}
      </div>
    {:else if invitation && !candidate && invitation.expires_at > now}
      <div class="grid justify-items-center gap-2" data-testid="device-invitation">
        {#if account}<Fact label={t('account')}><Id id={account} full wrap /></Fact>{/if}
        {#if inviteReplaces}<Fact label={t('deviceReplaceTarget')}><Id id={inviteReplaces} /></Fact>{/if}
        <QrImage
          src={invitation.qr}
          alt={t('authorizeDevice')}
          size={224}
          imgClass="size-[min(224px,calc(100vh-340px))] min-h-40 min-w-40"
          testid="device-invitation-qr"
        />
        <p class="text-center text-body text-muted" role="status">{t('pairInvitationWaiting')}</p>
        <p class="text-callout text-muted">{t('expires')}: {when(invitation.expires_at)}</p>
        <CopyButton class={buttonClass('subtle', 'xs')} value={() => invitation!.token} testid="device-invitation-copy" label={t('copy')} />
      </div>
    {:else if busy === 'invite'}
      <p class="py-12 text-center text-muted" role="status">{t('loading')}</p>
    {:else if !candidate}
      {#if invitation && invitation.expires_at <= now}<Notice tone="warn">{t('reasonExpired')}</Notice>{/if}
      <button class={buttonClass('secondary', 'sm', 'justify-self-start')} onclick={() => void invite()} data-testid="device-invitation-retry">{t('retry')}</button>
    {/if}
    {#if candidate}
      <div class="grid min-w-0 gap-3" data-testid="device-pair-preview">
        {#if candidate.code}<Fact label={t('joinCode')}><b class="font-mono text-code tabular-nums" dir="ltr">{candidate.code}</b></Fact>{/if}
        {#if !handoff}
          {#if candidate.device_label || candidate.device_platform}
            <Fact label={t('deviceName')}>
              {[candidate.device_label, candidate.device_platform].filter(Boolean).join(' · ')}
            </Fact>
          {/if}
          {#if candidate.principal}<Fact label={t('approveLogin')}><Id id={candidate.principal} full wrap /></Fact>{/if}
          {#if candidate.device_id}<div class="grid min-w-0 gap-1.5"><p class="text-callout text-muted">{t('deviceShown')}</p><Id id={candidate.device_id} full wrap /></div>{/if}
          {#if candidate.flexible_role && !wrongKind && candidate.route !== 'refresh'}
            <div class="grid gap-2.5 rounded-xl border border-line bg-surface p-3" data-testid="device-enroll-options">
              <div class="flex flex-wrap items-center justify-between gap-2">
                <span class="text-callout text-muted">{t('role')}</span>
                <Segmented
                  bind:value={() => chosenRole, pickRole}
                  options={[
                    { value: 'Administrator', label: deviceRoleName('Administrator', t) },
                    { value: 'Member', label: deviceRoleName('Member', t) }
                  ]}
                  label={t('role')}
                  disabled={!!busy}
                  testid="device-enroll-role"
                />
              </div>
              <div class="grid gap-1.5">
                <span class="text-callout text-muted">{t('capabilities')}</span>
                {#each deviceCapabilities as [capability, label] (capability)}
                  <Checkbox
                    checked={chosenCaps.includes(capability)}
                    disabled={!!busy || (chosenRole === 'Member' && capability === 'RootManage')}
                    onCheckedChange={(on) => {
                      pending = ''
                      chosenCaps = on ? [...chosenCaps, capability] : chosenCaps.filter(c => c !== capability)
                    }}
                  >
                    <span title={capability}>{t(label)}</span>
                  </Checkbox>
                {/each}
              </div>
              {#if replaceOptions.length && (candidate.quota?.quota_full || candidate.replaces || chosenReplaces)}
                <Select
                  value={chosenReplaces}
                  label={t('deviceReplaceTarget')}
                  placeholder={candidate.quota?.quota_full ? t('deviceReplacePick') : undefined}
                  options={[
                    ...(candidate.quota?.quota_full ? [] : [{ value: '', label: t('deviceReplaceNone') }]),
                    ...replaceOptions.map(dev => ({ value: dev.device_id, label: deviceOptionLabel(dev) }))
                  ]}
                  onChange={(next) => { pending = ''; chosenReplaces = next }}
                  disabled={!!busy}
                  testid="device-enroll-replaces"
                />
              {/if}
            </div>
          {:else}
            <dl>
              {#if candidate.key_id}<Fact label={t('approvalKey')}><Id id={candidate.key_id} full wrap /></Fact>{/if}
              {#if candidate.role}<Fact label={t('role')}>{deviceRoleName(candidate.role, t)}</Fact>{/if}
              {#if candidate.capabilities}<Fact label={t('capabilities')}>{#each candidate.capabilities as capability (capability)}<Pill>{deviceCapabilityName(capability, t)}</Pill>{/each}</Fact>{/if}
              {#if candidate.expires_at}<Fact label={t('expires')}>{when(candidate.expires_at)}</Fact>{/if}
            </dl>
          {/if}
        {/if}
        {#if wrongKind}
          <Notice tone="warn">{t('keyRequestHint')}</Notice>
        {:else if candidateQuotaFull}
          <Notice tone="warn">
            {candidate.quota?.plan ? t('deviceQuotaFull', { plan: candidate.quota.plan, limit: candidate.quota.device_limit ?? 0 }) : t('deviceQuotaFullGeneric')}
          </Notice>
        {:else if (expired && !enrollment) || candidate.route === 'refresh'}
          <Notice tone="warn">{t('pairRefreshRequest')}</Notice>
        {:else if candidate.route === 'done'}
          <Notice>{t('done')}</Notice>
        {:else if candidate.route === 'handoff'}
          {#if !enrollment}
            {#if candidate.qr}<QrImage src={candidate.qr} alt={t('requestToken')} size={200} class="justify-self-center" />{/if}
            {#if candidate.approvers?.length}
              <Fact label={t('devices')}>{#each candidate.approvers as id (id)}<Id {id} full wrap />{/each}</Fact>
            {:else}<Notice>{t('pairNoApprover')}</Notice>{/if}
            <Collapsible>
              {#snippet title()}{t(candidate?.principal ? 'principalShown' : 'deviceShown')}{/snippet}
              <Id id={candidate.principal ?? candidate.device_id} full wrap />
              {#if candidate.key_id}<Fact label={t('approvalKey')}><Id id={candidate.key_id} full wrap /></Fact>{/if}
            </Collapsible>
            <CopyButton class={buttonClass('secondary', 'sm', 'justify-self-start')} value={() => candidate!.token} label={`${t('copy')} · ${t('requestToken')}`} />
          {/if}
          {#if enrollment}
            <Fact label={t('thisDevice')}><Id id={enrollment.device_id} full wrap /></Fact>
            <Fact label={t('approvalKey')}><Id id={enrollment.key_id} full wrap /></Fact>
            {#if enrollment.qr}<QrImage src={enrollment.qr} alt={t('keyRequest')} size={200} class="justify-self-center" />{/if}
            <CopyButton class={buttonClass('secondary', 'sm', 'justify-self-start')} value={() => enrollment!.token} label={`${t('copy')} · ${t('keyRequest')}`} />
            {#if candidate.kind === 'device_pair' || candidate.kind === 'device_enroll'}<Notice testid="device-pair-refresh-after-enrollment">{t('pairAfterRegistration')}</Notice>{/if}
          {:else if candidate.can_enroll}
            <button class={buttonClass('secondary', 'sm', 'justify-self-start')} disabled={!!busy} onclick={enrollHere} data-testid="device-pair-enroll">{t('pairEnableApprovals')}</button>
          {/if}
        {:else}
          <Notice>{t('securityApprovalHint')}</Notice>
        {/if}
        {#if !manual && (expired || candidate.route === 'refresh')}<button class={buttonClass('secondary', 'sm', 'justify-self-start')} disabled={disabled || !canInvite || !!busy} onclick={() => void invite()}>{t('retry')}</button>{/if}
      </div>
    {/if}
  </div>
  {#snippet footer()}
    {#if handoff}<button class={buttonClass('ghost', 'sm')} disabled={!!busy} onclick={paste}>{t('scanDeviceRequest')}</button>{/if}
    {#if !candidate && !enrollmentOnly && canInvite}<button class={buttonClass('ghost', 'sm')} disabled={busy === 'submit'} onclick={() => manual ? invite() : paste()} data-testid="device-pair-mode">{manual ? t('authorizeDevice') : t('scanDeviceRequest')}</button>{/if}
    <span class="flex-1"></span>
    <button class={buttonClass('secondary')} disabled={busy === 'submit'} onclick={() => setOpen(false)}>{t('cancel')}</button>
    {#if canApproveCandidate && !candidateQuotaFull}<button class={buttonClass('primary')} disabled={!!busy || expired || disabled} onclick={review} data-testid="device-pair-review">{pending ? t('securityViewApproval') : t('review')}</button>{/if}
  {/snippet}
</Dialog>
