<script lang="ts">
  import { onDestroy, untrack } from 'svelte'
  import Checkbox from '../components/Checkbox.svelte'
  import Confirm from '../components/Confirm.svelte'
  import CopyButton from '../components/CopyButton.svelte'
  import Dialog from '../components/Dialog.svelte'
  import Icon from '../components/Icon.svelte'
  import Locked from '../components/page/Locked.svelte'
  import Notice from '../components/page/Notice.svelte'
  import Pill from '../components/page/Pill.svelte'
  import Section from '../components/page/Section.svelte'
  import Select from '../components/Select.svelte'
  import Segmented from '../components/Segmented.svelte'
  import Switch from '../components/Switch.svelte'
  import TextField from '../components/TextField.svelte'
  import { toast } from '../components/toast.svelte'
  import { buttonClass } from '../components/ui'
  import { t } from '../i18n/index.svelte'
  import { call, errorText, single } from '../rpc'

  let { status }: { status: any; go?: (path: string) => void } = $props()

  let settings = $state<any>(null)
  let busy = $state(false)
  let width = $state(0)
  let dialogError = $state('')
  let rotateOpen = $state(false)
  let alive = true
  const compact = $derived(width > 0 && width < 540)
  const policies = $derived([
    { value: 'external_off', label: t('emailExternalOff') },
    { value: 'external_screener', label: t('emailExternalScreener') },
    { value: 'external_open', label: t('emailExternalOpen') }
  ])
  let error = $state('')

  // Add BYOD domain wizard state.
  let domainDialogOpen = $state(false)
  let domainStep = $state<1 | 2 | 3>(1)
  let domainInput = $state('')
  let domainCatchAll = $state(true)
  let domainSenders = $state('me')
  let claimedDomain = $state<any>(null)
  let verifiedResult = $state<{ status?: string; dkim_verified_at?: number | null } | null>(null)
  let unbindTarget = $state<string | null>(null)
  const claimedRecords = new Map<string, { verify_token?: string; dns_records: any }>()

  // Add privacy alias dialog state.
  let aliasDialogOpen = $state(false)
  let aliasMode = $state<'random' | 'custom'>('random')
  let aliasInput = $state('')
  let destroyAliasTarget = $state<string | null>(null)

  // Downgrade self-selection dialog state.
  let selectOutboundOpen = $state(false)
  let pickedAliases = $state<string[]>([])
  let pickedDomains = $state<string[]>([])

  const unlocked = $derived(status?.state === 'unlocked')
  const liveAliases = $derived(
    (settings?.aliases ?? []).filter((a: any) => a.status !== 'tombstoned')
  )
  const domains = $derived(settings?.domains ?? [])
  const externalPolicy = $derived(settings?.external_policy ?? 'external_screener')

  function generateRandomAlias(): string {
    const words = ['moss', 'fern', 'pine', 'sage', 'reed', 'cove', 'vale', 'mist', 'oak', 'dew']
    const bytes = crypto.getRandomValues(new Uint8Array(5))
    const word = words[bytes[0]! % words.length]
    const suffix = Array.from(bytes.slice(1), (b) => (b % 36).toString(36)).join('')
    return `${word}-${suffix}`
  }

  const refreshSettings = single(async () => {
    if (!unlocked) return
    error = ''
    try {
      const result = await call<any>('email/settings_get', {})
      if (alive && unlocked) settings = result
    } catch (e) {
      error = errorText(e)
    }
  })

  function openNewDomainWizard() {
    dialogError = ''
    domainInput = ''
    domainCatchAll = true
    domainSenders = 'me'
    claimedDomain = null
    verifiedResult = null
    domainStep = 1
    domainDialogOpen = true
  }

  function domainDnsRecords(domain: any) {
    if (domain.dns_records) return domain.dns_records
    const saved = claimedRecords.get(domain.domain_norm)
    if (saved && saved.verify_token === domain.verify_token) return saved.dns_records
    return null
  }

  function showDomainRecords(domain: any, records: any, keepOutcome = false) {
    dialogError = ''
    if (!keepOutcome) verifiedResult = null
    claimedDomain = { ...domain, dns_records: records }
    domainStep = 2
    domainDialogOpen = true
  }

  function openOrVerifyDomain(domain: any) {
    const records = domainDnsRecords(domain)
    if (domain.status === 'active_inbound_only') {
      if (records?.dkim?.length) {
        verifiedResult = { status: domain.status, dkim_verified_at: domain.dkim_verified_at }
        showDomainRecords(domain, records, true)
        return
      }
      void verifyDomain(domain.domain_norm)
      return
    }
    if (records) {
      showDomainRecords(domain, records)
      return
    }
    void verifyDomain(domain.domain_norm)
  }

  function verificationOutcome(result: { status?: string; dkim_verified_at?: number | null } | null) {
    if (result?.status === 'active_inbound_only') {
      if (settings?.outbound_allowed && result.dkim_verified_at == null) {
        return { tone: 'warn' as const, text: () => t('emailDomainInboundDkimHint') }
      }
      return { tone: 'info' as const, text: () => t('emailInboundOnly') }
    }
    return { tone: 'ok' as const, text: () => t('emailDomainVerifiedToast') }
  }

  async function claimDomain() {
    if (!domainInput.trim() || busy) return
    busy = true
    dialogError = ''
    try {
      const senders = domainSenders
        .split(/[,;\s]+/)
        .map((s) => s.trim())
        .filter(Boolean)
      const claimed = await call<any>('email/domain', {
        action: 'claim',
        domain: domainInput.trim(),
        catch_all: domainCatchAll,
        senders
      })
      if (!alive) return
      claimedDomain = claimed
      verifiedResult = null
      if (claimed?.dns_records) {
        claimedRecords.set(claimed.domain_norm, {
          verify_token: claimed.verify_token,
          dns_records: claimed.dns_records
        })
      }
      domainStep = 2
      await refreshSettings()
    } catch (e) {
      if (alive) dialogError = errorText(e)
    } finally {
      busy = false
    }
  }

  async function verifyDomain(domainName: string) {
    busy = true
    dialogError = ''
    error = ''
    try {
      const hadDkim = Boolean(
        claimedDomain?.domain_norm === domainName && claimedDomain?.dns_records?.dkim?.length
      )
      const result = await call<any>('email/domain', { action: 'verify', domain: domainName })
      if (!alive) return
      verifiedResult = result ?? null
      if (result?.status === 'active_full') {
        claimedRecords.delete(domainName)
      } else if (result?.dns_records) {
        claimedRecords.set(domainName, {
          verify_token: result.verify_token,
          dns_records: result.dns_records
        })
      }
      const outcome = verificationOutcome(verifiedResult)
      toast(outcome.text)
      const returnedDkim = result?.dns_records?.dkim
      const pendingDkim =
        result?.status === 'active_inbound_only' &&
        settings?.outbound_allowed &&
        result.dkim_verified_at == null &&
        Array.isArray(returnedDkim) &&
        returnedDkim.length > 0
      if (pendingDkim && (!domainDialogOpen || !hadDkim)) {
        claimedDomain = { ...result, dns_records: result.dns_records }
        domainStep = 2
        domainDialogOpen = true
      } else if (domainDialogOpen) {
        if (result?.dns_records) {
          claimedDomain = { ...claimedDomain, ...result, dns_records: result.dns_records }
        }
        domainStep = 3
      }
      await refreshSettings()
    } catch (e) {
      if (domainDialogOpen) dialogError = errorText(e)
      else error = errorText(e)
    } finally {
      busy = false
    }
  }

  async function toggleDomainCatchAll(domainName: string, next: boolean) {
    busy = true
    try {
      await call('email/domain', { action: 'update', domain: domainName, catch_all: next })
      await refreshSettings()
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      busy = false
    }
  }

  async function confirmUnbindDomain() {
    if (!unbindTarget) return
    busy = true
    try {
      await call('email/domain', { action: 'unbind', domain: unbindTarget })
      claimedRecords.delete(unbindTarget)
      toast(() => t('emailDomainUnboundToast'))
      await refreshSettings()
    } finally {
      busy = false
    }
  }

  function openNewAliasDialog() {
    dialogError = ''
    aliasMode = 'random'
    aliasInput = generateRandomAlias()
    aliasDialogOpen = true
  }

  async function createAlias() {
    if (!aliasInput.trim() || busy) return
    busy = true
    dialogError = ''
    try {
      await call('email/alias', { action: 'create', alias: aliasInput.trim() })
      if (!alive) return
      toast(() => t('emailAliasCreatedToast'))
      aliasDialogOpen = false
      await refreshSettings()
    } catch (e) {
      if (alive) dialogError = errorText(e)
    } finally {
      busy = false
    }
  }

  async function toggleAliasPause(alias: string, active: boolean) {
    busy = true
    try {
      await call('email/alias', { action: active ? 'resume' : 'pause', alias })
      await refreshSettings()
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      busy = false
    }
  }

  async function confirmDestroyAlias() {
    if (!destroyAliasTarget) return
    busy = true
    try {
      await call('email/alias', { action: 'destroy', alias: destroyAliasTarget })
      toast(() => t('emailAliasDestroyedToast'))
      await refreshSettings()
    } finally {
      busy = false
    }
  }

  async function updatePolicy(nextPolicy: string) {
    busy = true
    try {
      await call('email/settings_update', { external_policy: nextPolicy })
      await refreshSettings()
      toast(() => t('updated'))
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      busy = false
    }
  }

  async function publishEmailKey(rotate: boolean) {
    busy = true
    try {
      await call('email/publish_key', { rotate })
      toast(() => t('emailKeyPublishedToast'))
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      busy = false
    }
  }

  function openOutboundSelector() {
    dialogError = ''
    pickedAliases = liveAliases.filter((a: any) => a.outbound_enabled).map((a: any) => a.alias_norm)
    pickedDomains = domains.filter((d: any) => d.outbound_enabled).map((d: any) => d.domain_norm)
    selectOutboundOpen = true
  }

  async function saveOutboundSelection() {
    busy = true
    try {
      await call('email/settings_update', {
        outbound_aliases: pickedAliases,
        outbound_domains: pickedDomains
      })
      selectOutboundOpen = false
      await refreshSettings()
      toast(() => t('updated'))
    } catch (e) {
      if (alive) dialogError = errorText(e)
    } finally {
      busy = false
    }
  }

  $effect(() => {
    if (unlocked) untrack(() => void refreshSettings())
    else claimedRecords.clear()
  })
  onDestroy(() => { alive = false })
</script>

{#if !unlocked}
  <Locked {status} />
{:else}
  <div class="grid min-w-0 gap-8" bind:clientWidth={width} data-testid="email-settings-view">
    {#if error}
      <Notice tone="danger">{error}{#snippet action()}<button class={buttonClass('subtle','sm')} onclick={refreshSettings}>{t('retry')}</button>{/snippet}</Notice>
    {/if}

    {#if settings && (settings.excess_aliases > 0 || settings.excess_domains > 0)}
      <Notice tone="warn" testid="email-settings-downgrade-notice">
        {settings.outbound_allowed ? t('emailDowngradePaidNotice') : t('emailDowngradeFreeNotice')}
        {#snippet action()}
          {#if settings.outbound_allowed}
            <button type="button" class={buttonClass('subtle', 'xs')} onclick={openOutboundSelector}>
              {t('emailSelectOutboundBtn')}
            </button>
          {/if}
        {/snippet}
      </Notice>
    {/if}

    {#if !settings}
      {#if !error}<p role="status" class="text-callout text-muted">{t('loading')}</p>{/if}
    {:else}
      <Section title={t('emailTabDomains')} description={t('emailDomainsHint')} icon="website">
        <div class="mb-3 flex flex-wrap items-center justify-between gap-2">
          <Pill tone="neutral">
            {t('emailQuotaCount', {
              used: domains.length,
              max: settings?.domain_limit ?? 1
            })}
          </Pill>
          <button
            type="button"
            class={buttonClass('primary', 'sm')}
            disabled={busy || domains.length >= (settings?.domain_limit ?? 1)}
            onclick={openNewDomainWizard}
            data-testid="email-add-domain-btn"
          >
            <Icon name="add" />
            {t('emailAddDomain')}
          </button>
        </div>

        {#if domains.length === 0}
          <p class="text-callout text-muted">{t('emailNoDomainsYet')}</p>
        {:else}
          <div class="grid gap-2.5">
            {#each domains as d (d.domain_norm)}
              {@const needsDkim = d.status === 'active_inbound_only' && settings.outbound_allowed && d.dkim_verified_at == null}
              <div class="grid gap-2 rounded-xl border border-line bg-surface-2/60 p-3.5">
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <bdi dir="ltr" class="min-w-0 break-all font-mono text-body font-medium text-ink">{d.domain_norm}</bdi>
                  <div class="flex flex-wrap items-center gap-2">
                    <Pill
                      tone={d.status === 'active_full'
                        ? 'ok'
                        : d.status === 'suspended_dns' || d.status === 'suspended_reputation'
                          ? 'danger'
                          : 'warn'}
                    >
                      {d.status === 'active_full'
                        ? t('emailDomainStatusFull')
                        : d.status === 'active_inbound_only'
                          ? t('emailInboundOnly')
                          : d.status === 'pending_verify'
                            ? t('emailDomainStatusPending')
                            : t('emailDomainStatusDnsError')}
                    </Pill>
                    {#if d.status === 'pending_verify' || d.status === 'suspended_dns' || needsDkim}
                      <button
                        type="button"
                        class={buttonClass('secondary', 'xs')}
                        disabled={busy}
                        onclick={() => openOrVerifyDomain(d)}
                      >
                        {t('emailVerifyDns')}
                      </button>
                    {/if}
                    <button
                      type="button"
                      class={buttonClass('danger', 'xs')}
                      disabled={busy}
                      onclick={() => (unbindTarget = d.domain_norm)}
                    >
                      {t('emailUnbindDomain')}
                    </button>
                  </div>
                </div>
                {#if needsDkim}
                  <p class="text-caption text-muted">{t('emailDomainInboundDkimHint')}</p>
                {/if}
                <Switch
                  bind:checked={() => d.catch_all, v => toggleDomainCatchAll(d.domain_norm, v)}
                  disabled={busy}
                >
                  {t('emailDomainCatchAll')}
                </Switch>
              </div>
            {/each}
          </div>
        {/if}
      </Section>

      <Section title={t('emailTabAliases')} description={t('emailAliasesHint')} icon="key">
        <div class="mb-3 flex flex-wrap items-center justify-between gap-2">
          <div class="flex flex-wrap items-center gap-2">
            <Pill tone="neutral">
              {t('emailQuotaCount', {
                used: liveAliases.length,
                max: settings?.alias_limit ?? 1
              })}
            </Pill>
            <Pill tone="neutral">
              {t('emailAliasAnnualCap', {
                used: settings?.alias_annual_used ?? 0,
                max: settings?.alias_annual_cap ?? 2
              })}
            </Pill>
          </div>
          <button
            type="button"
            class={buttonClass('primary', 'sm')}
            disabled={busy || liveAliases.length >= settings.alias_limit || settings.alias_annual_used >= settings.alias_annual_cap}
            onclick={openNewAliasDialog}
            data-testid="email-add-alias-btn"
          >
            <Icon name="add" />
            {t('emailCreateAlias')}
          </button>
        </div>

        {#if liveAliases.length === 0}
          <p class="text-callout text-muted">{t('emailNoAliasesYet')}</p>
        {:else}
          <div class="grid gap-2">
            {#each liveAliases as a (a.alias_norm)}
              <div class="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-line bg-surface-2/60 px-3.5 py-2.5">
                <div class="flex min-w-0 flex-wrap items-center gap-2">
                  <bdi dir="ltr" class="min-w-0 break-all font-mono text-body text-ink">{a.alias_norm}@dmsg.net</bdi>
                  <CopyButton class={buttonClass('ghost', 'xs')} value={`${a.alias_norm}@dmsg.net`} label={t('copy')} />
                  {#if !a.outbound_enabled}
                    <Pill tone="neutral">{t('emailInboundOnly')}</Pill>
                  {/if}
                </div>
                <div class="flex items-center gap-3">
                  <Switch
                    bind:checked={() => a.status === 'active', v => toggleAliasPause(a.alias_norm, v)}
                    disabled={busy}
                  >
                    {a.status === 'active' ? t('emailAliasActive') : t('emailAliasPaused')}
                  </Switch>
                  <button
                    type="button"
                    class={buttonClass('danger', 'xs')}
                    disabled={busy}
                    onclick={() => (destroyAliasTarget = a.alias_norm)}
                  >
                    {t('emailDestroyAlias')}
                  </button>
                </div>
              </div>
            {/each}
          </div>
        {/if}
      </Section>

      <Section title={t('emailTabPolicy')} description={t('emailPolicyHint')} icon="security" testid="email-policy-section">
        <div class="grid gap-4">
          <div class="grid gap-1.5">
            <span class="text-callout font-medium text-ink">{t('emailExternalReceivePolicy')}</span>
            {#if compact}
              <Select value={externalPolicy} onChange={updatePolicy} options={policies} disabled={busy} label={t('emailExternalReceivePolicy')} testid="email-external-policy-select" />
            {:else}
              <Segmented bind:value={() => externalPolicy, next => { if (next && next !== externalPolicy) void updatePolicy(next) }} options={policies} disabled={busy} label={t('emailExternalReceivePolicy')} testid="email-external-policy" />
            {/if}
          </div>

          <div class="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
            <div>
              <p class="text-callout font-medium text-ink">{t('emailKeyDescriptorTitle')}</p>
              <p class="text-caption text-muted">{t('emailKeyDescriptorHint')}</p>
            </div>
            <div class="flex gap-2">
              <button type="button" class={buttonClass('secondary', 'sm')} disabled={busy} onclick={() => publishEmailKey(false)}>
                {t('emailPublishKey')}
              </button>
              <button type="button" class={buttonClass('subtle', 'sm')} disabled={busy} onclick={() => rotateOpen = true}>
                {t('emailRotateKey')}
              </button>
            </div>
          </div>
        </div>
      </Section>
    {/if}
  </div>

  <!-- 3-Step BYOD Domain Wizard Dialog -->
  <Dialog dismissible={!busy} bind:open={domainDialogOpen} title={t('emailAddDomain')} wide testid="email-domain-wizard">
    <div class="grid gap-3">
      {#if dialogError}<Notice tone="danger">{dialogError}</Notice>{/if}
      {#if domainStep === 1}
        <TextField
          id="email-domain-input"
          bind:value={domainInput}
          label={t('emailDomainNameLabel')}
          placeholder="yourdomain.com"
          disabled={busy}
          data-testid="email-domain-input"
        />
        <Checkbox bind:checked={domainCatchAll} disabled={busy}>{t('emailDomainCatchAll')}</Checkbox>
        <TextField
          id="email-domain-senders"
          bind:value={domainSenders}
          label={t('emailDomainSendersLabel')}
          placeholder="me, hi, support"
          disabled={busy}
        />
        <div class="flex justify-end gap-2">
          <button type="button" class={buttonClass('ghost', 'sm')} disabled={busy} onclick={() => (domainDialogOpen = false)}>{t('cancel')}</button>
          <button type="button" class={buttonClass('primary', 'sm')} disabled={busy || !domainInput.trim()} onclick={claimDomain}>
            {t('emailDomainContinueDns')}
          </button>
        </div>
      {:else if domainStep === 2 && claimedDomain}
        {#if verifiedResult?.status === 'active_inbound_only'}
          {@const outcome = verificationOutcome(verifiedResult)}
          <Notice tone={outcome.tone}>{outcome.text()}</Notice>
        {/if}
        <p class="text-callout text-muted">{t('emailDomainDnsInstructions')}</p>
        <div class="grid gap-2 rounded-xl border border-line bg-surface-2 p-3">
          <div class="flex items-center justify-between gap-2">
            <bdi dir="ltr" class="min-w-0 break-all font-mono text-code text-ink">TXT · {claimedDomain.dns_records?.verify_txt?.host}</bdi>
            <CopyButton class={buttonClass('ghost', 'xs')} value={claimedDomain.dns_records?.verify_txt?.value ?? ''} label={t('copy')} />
          </div>
          <bdi dir="ltr" class="break-all font-mono text-code text-muted">{claimedDomain.dns_records?.verify_txt?.value}</bdi>
          {#each claimedDomain.dns_records?.mx ?? [] as mx}
            <div class="flex items-center justify-between gap-2">
              <bdi dir="ltr" class="min-w-0 break-all font-mono text-code text-ink">MX {mx.priority} · {mx.host}</bdi>
              <CopyButton class={buttonClass('ghost', 'xs')} value={mx.host} label={t('copy')} />
            </div>
          {/each}
          {#if (claimedDomain.dns_records?.dkim ?? []).length > 0}
            <p class="mt-1 border-t border-line pt-2 text-caption font-medium text-muted">
              {t('emailDomainDkimRecordsHeading')}
            </p>
            {#each claimedDomain.dns_records.dkim as rec (rec.host)}
              <div class="grid gap-1 border-t border-line/60 pt-1.5">
                <div class="flex items-center justify-between gap-2">
                  <bdi dir="ltr" class="min-w-0 break-all font-mono text-code text-ink">CNAME · {rec.host}</bdi>
                  <CopyButton class={buttonClass('ghost', 'xs')} value={rec.host} label={t('copy')} />
                </div>
                <div class="flex items-center justify-between gap-2">
                  <bdi dir="ltr" class="min-w-0 break-all font-mono text-code text-muted">{rec.value}</bdi>
                  <CopyButton class={buttonClass('ghost', 'xs')} value={rec.value} label={t('copy')} />
                </div>
              </div>
            {/each}
          {/if}
        </div>
        <div class="flex justify-end gap-2">
          <button type="button" class={buttonClass('ghost', 'sm')} disabled={busy} onclick={() => (domainDialogOpen = false)}>{t('close')}</button>
          <button type="button" class={buttonClass('primary', 'sm')} disabled={busy} onclick={() => verifyDomain(claimedDomain.domain_norm)}>
            {t('emailVerifyDns')}
          </button>
        </div>
      {:else}
        {@const outcome = verificationOutcome(verifiedResult)}
        <Notice tone={outcome.tone}>{outcome.text()}</Notice>
        <div class="flex justify-end gap-2">
          {#if verifiedResult?.status === 'active_inbound_only' && claimedDomain?.dns_records?.dkim?.length}
            <button type="button" class={buttonClass('secondary', 'sm')} disabled={busy} onclick={() => (domainStep = 2)}>
              {t('emailDomainContinueDns')}
            </button>
          {/if}
          <button type="button" class={buttonClass('primary', 'sm')} disabled={busy} onclick={() => (domainDialogOpen = false)}>{t('done')}</button>
        </div>
      {/if}
    </div>
  </Dialog>

  <!-- Privacy Alias Creation Dialog -->
  <Dialog dismissible={!busy} bind:open={aliasDialogOpen} title={t('emailCreateAlias')} testid="email-alias-dialog">
    <div class="grid gap-3">
      {#if dialogError}<Notice tone="danger">{dialogError}</Notice>{/if}
      <Segmented
        bind:value={aliasMode} disabled={busy}
        label={t('emailAliasModeLabel')}
        options={[
          { value: 'random', label: t('emailAliasRandom') },
          { value: 'custom', label: t('emailAliasCustom') }
        ]}
      />
      <div class="flex items-end gap-2">
        <div class="min-w-0 flex-1">
          <TextField
            id="email-alias-input"
            bind:value={aliasInput}
            label={t('emailAliasAddressLabel')}
            placeholder="moss-9k4x"
            disabled={busy || aliasMode === 'random'}
          />
        </div>
        {#if aliasMode === 'random'}
          <button type="button" class={buttonClass('secondary', 'sm')} aria-label={t('generate')} title={t('generate')} disabled={busy} onclick={() => (aliasInput = generateRandomAlias())}>
            <Icon name="generate" />
          </button>
        {/if}
      </div>
      <Notice tone="info">{t('emailAliasTombstoneWarning')}</Notice>
      <div class="flex justify-end gap-2">
        <button type="button" class={buttonClass('ghost', 'sm')} disabled={busy} onclick={() => (aliasDialogOpen = false)}>{t('cancel')}</button>
        <button type="button" class={buttonClass('primary', 'sm')} disabled={busy || !aliasInput.trim()} onclick={createAlias}>
          {t('emailCreateAlias')}
        </button>
      </div>
    </div>
  </Dialog>

  <!-- Downgrade Outbound Self-Selection Dialog -->
  <Dialog dismissible={!busy} bind:open={selectOutboundOpen} title={t('emailSelectOutboundBtn')} testid="email-outbound-dialog">
    <div class="grid gap-3">
      {#if dialogError}<Notice tone="danger">{dialogError}</Notice>{/if}
      {#if liveAliases.length > 0}
        <p class="text-callout font-medium text-ink">
          {t('emailTabAliases')} ({pickedAliases.length} / {settings?.alias_limit ?? 1})
        </p>
        {#each liveAliases as a (a.alias_norm)}
          <Checkbox
            disabled={busy || (!pickedAliases.includes(a.alias_norm) && pickedAliases.length >= settings.alias_limit)}
            checked={pickedAliases.includes(a.alias_norm)}
            onCheckedChange={(checked) => {
              if (checked) {
                if (pickedAliases.length < (settings?.alias_limit ?? 1)) {
                  pickedAliases = [...pickedAliases, a.alias_norm]
                }
              } else {
                pickedAliases = pickedAliases.filter((x) => x !== a.alias_norm)
              }
            }}
          >
            <bdi dir="ltr" class="font-mono">{a.alias_norm}@dmsg.net</bdi>
          </Checkbox>
        {/each}
      {/if}

      {#if domains.length > 0}
        <p class="text-callout font-medium text-ink">
          {t('emailTabDomains')} ({pickedDomains.length} / {settings?.domain_limit ?? 1})
        </p>
        {#each domains as d (d.domain_norm)}
          <Checkbox
            disabled={busy || (!pickedDomains.includes(d.domain_norm) && pickedDomains.length >= settings.domain_limit)}
            checked={pickedDomains.includes(d.domain_norm)}
            onCheckedChange={(checked) => {
              if (checked) {
                if (pickedDomains.length < (settings?.domain_limit ?? 1)) {
                  pickedDomains = [...pickedDomains, d.domain_norm]
                }
              } else {
                pickedDomains = pickedDomains.filter((x) => x !== d.domain_norm)
              }
            }}
          >
            <bdi dir="ltr" class="font-mono">{d.domain_norm}</bdi>
          </Checkbox>
        {/each}
      {/if}

      <div class="flex justify-end gap-2">
        <button type="button" class={buttonClass('ghost', 'sm')} disabled={busy} onclick={() => (selectOutboundOpen = false)}>{t('cancel')}</button>
        <button type="button" class={buttonClass('primary', 'sm')} disabled={busy} onclick={saveOutboundSelection}>{t('save')}</button>
      </div>
    </div>
  </Dialog>

  <Confirm
    bind:open={() => unbindTarget !== null, (open) => { if (!open) unbindTarget = null }}
    focusCancel
    title={t('emailUnbindDomain')}
    description={t('emailUnbindDomainConfirm')}
    confirm={t('emailUnbindDomain')}
    tone="danger"
    onConfirm={confirmUnbindDomain}
    onReview={refreshSettings}
  >{#snippet body()}<bdi dir="ltr" class="select-text break-all font-mono text-body">{unbindTarget}</bdi>{/snippet}</Confirm>

  <Confirm
    bind:open={() => destroyAliasTarget !== null, (open) => { if (!open) destroyAliasTarget = null }}
    focusCancel
    title={t('emailDestroyAlias')}
    description={t('emailDestroyAliasConfirm')}
    confirm={t('emailDestroyAlias')}
    tone="danger"
    onConfirm={confirmDestroyAlias}
    onReview={refreshSettings}
  >{#snippet body()}<bdi dir="ltr" class="select-text break-all font-mono text-body">{destroyAliasTarget + '@dmsg.net'}</bdi>{/snippet}</Confirm>
  <Confirm bind:open={rotateOpen} title={t('emailRotateKey')} description={t('emailKeyDescriptorHint')} confirm={t('emailRotateKey')} focusCancel tone="warn"
    onConfirm={async () => { await call('email/publish_key', {rotate: true}); if (alive) toast(() => t('emailKeyPublishedToast')) }} onReview={refreshSettings} />
{/if}
