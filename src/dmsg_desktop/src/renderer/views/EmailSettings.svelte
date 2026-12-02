<script lang="ts">
  import { onMount } from 'svelte'
  import Checkbox from '../components/Checkbox.svelte'
  import Confirm from '../components/Confirm.svelte'
  import CopyButton from '../components/CopyButton.svelte'
  import Dialog from '../components/Dialog.svelte'
  import Icon from '../components/Icon.svelte'
  import Locked from '../components/page/Locked.svelte'
  import Notice from '../components/page/Notice.svelte'
  import Pill from '../components/page/Pill.svelte'
  import Section from '../components/page/Section.svelte'
  import Segmented from '../components/Segmented.svelte'
  import Switch from '../components/Switch.svelte'
  import TextField from '../components/TextField.svelte'
  import { toast } from '../components/toast.svelte'
  import { buttonClass } from '../components/ui'
  import { t } from '../i18n/index.svelte'
  import { call, errorText } from '../rpc'

  let { status }: { status: any; go?: (path: string) => void } = $props()

  type Tab = 'domains' | 'aliases' | 'policy'

  let tab = $state<Tab>('domains')
  let settings = $state<any>(null)
  let loading = $state(false)
  let busy = $state(false)
  let error = $state('')

  // Add BYOD domain wizard state.
  let domainDialogOpen = $state(false)
  let domainStep = $state<1 | 2 | 3>(1)
  let domainInput = $state('')
  let domainCatchAll = $state(true)
  let domainSenders = $state('me')
  let claimedDomain = $state<any>(null)
  let unbindTarget = $state<string | null>(null)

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

  async function refreshSettings() {
    if (!unlocked) return
    loading = true
    error = ''
    try {
      settings = await call<any>('email/settings_get', {})
    } catch (e) {
      error = errorText(e)
    } finally {
      loading = false
    }
  }

  function openNewDomainWizard() {
    domainInput = ''
    domainCatchAll = true
    domainSenders = 'me'
    claimedDomain = null
    domainStep = 1
    domainDialogOpen = true
  }

  async function claimDomain() {
    if (!domainInput.trim() || busy) return
    busy = true
    error = ''
    try {
      const senders = domainSenders
        .split(/[,;\s]+/)
        .map((s) => s.trim())
        .filter(Boolean)
      claimedDomain = await call<any>('email/domain', {
        action: 'claim',
        domain: domainInput.trim(),
        catch_all: domainCatchAll,
        senders
      })
      domainStep = 2
      await refreshSettings()
    } catch (e) {
      error = errorText(e)
    } finally {
      busy = false
    }
  }

  async function verifyDomain(domainName: string) {
    busy = true
    error = ''
    try {
      await call('email/domain', { action: 'verify', domain: domainName })
      toast(() => t('emailDomainVerifiedToast'))
      domainStep = 3
      await refreshSettings()
    } catch (e) {
      error = errorText(e)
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
      toast(() => t('emailDomainUnboundToast'))
      unbindTarget = null
      await refreshSettings()
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      busy = false
    }
  }

  function openNewAliasDialog() {
    aliasMode = 'random'
    aliasInput = generateRandomAlias()
    aliasDialogOpen = true
  }

  async function createAlias() {
    if (!aliasInput.trim() || busy) return
    busy = true
    error = ''
    try {
      await call('email/alias', { action: 'create', alias: aliasInput.trim() })
      toast(() => t('emailAliasCreatedToast'))
      aliasDialogOpen = false
      await refreshSettings()
    } catch (e) {
      error = errorText(e)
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
      destroyAliasTarget = null
      await refreshSettings()
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      busy = false
    }
  }

  async function updatePolicy(nextPolicy: string) {
    busy = true
    try {
      await call('email/settings_update', { external_policy: nextPolicy })
      await refreshSettings()
      toast(() => t('saved'))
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
      toast(() => t('saved'))
    } catch (e) {
      toast(() => errorText(e))
    } finally {
      busy = false
    }
  }

  onMount(() => {
    void refreshSettings()
  })
</script>

{#if !unlocked}
  <Locked {status} />
{:else}
  <div class="grid gap-4" data-testid="email-settings-view">
    {#if error}
      <Notice tone="danger">{error}</Notice>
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

    <Segmented
      bind:value={tab}
      label={t('emailAndDomains')}
      options={[
        { value: 'domains', label: t('emailTabDomains') },
        { value: 'aliases', label: t('emailTabAliases') },
        { value: 'policy', label: t('emailTabPolicy') }
      ]}
      testid="email-settings-tabs"
    />

    {#if loading && !settings}
      <p class="text-callout text-muted">{t('loading')}</p>
    {:else if tab === 'domains'}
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
              <div class="grid gap-2 rounded-xl border border-line bg-surface-2/60 p-3.5">
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <bdi dir="ltr" class="font-mono text-body font-medium text-ink">{d.domain_norm}</bdi>
                  <div class="flex items-center gap-2">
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
                    {#if d.status === 'pending_verify' || d.status === 'suspended_dns'}
                      <button
                        type="button"
                        class={buttonClass('secondary', 'xs')}
                        disabled={busy}
                        onclick={() => verifyDomain(d.domain_norm)}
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
                <Switch
                  checked={d.catch_all}
                  disabled={busy}
                  onCheckedChange={(v) => toggleDomainCatchAll(d.domain_norm, v)}
                >
                  {t('emailDomainCatchAll')}
                </Switch>
              </div>
            {/each}
          </div>
        {/if}
      </Section>
    {:else if tab === 'aliases'}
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
            disabled={busy || liveAliases.length >= (settings?.alias_limit ?? 1)}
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
                <div class="flex items-center gap-2">
                  <bdi dir="ltr" class="font-mono text-body text-ink">{a.alias_norm}@dmsg.net</bdi>
                  <CopyButton value={`${a.alias_norm}@dmsg.net`} label={t('copy')} />
                  {#if !a.outbound_enabled}
                    <Pill tone="neutral">{t('emailInboundOnly')}</Pill>
                  {/if}
                </div>
                <div class="flex items-center gap-3">
                  <Switch
                    checked={a.status === 'active'}
                    disabled={busy}
                    onCheckedChange={(v) => toggleAliasPause(a.alias_norm, v)}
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
    {:else}
      <Section title={t('emailTabPolicy')} description={t('emailPolicyHint')} icon="security">
        <div class="grid gap-4">
          <div class="grid gap-1.5">
            <span class="text-callout font-medium text-ink">{t('emailExternalReceivePolicy')}</span>
            <Segmented
              bind:value={() => externalPolicy, (next) => { if (next && next !== externalPolicy) void updatePolicy(next) }}
              disabled={busy}
              label={t('emailExternalReceivePolicy')}
              options={[
                { value: 'external_off', label: t('emailExternalOff') },
                { value: 'external_screener', label: t('emailExternalScreener') },
                { value: 'external_open', label: t('emailExternalOpen') }
              ]}
              testid="email-external-policy"
            />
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
              <button type="button" class={buttonClass('subtle', 'sm')} disabled={busy} onclick={() => publishEmailKey(true)}>
                {t('emailRotateKey')}
              </button>
            </div>
          </div>
        </div>
      </Section>
    {/if}
  </div>

  <!-- 3-Step BYOD Domain Wizard Dialog -->
  <Dialog bind:open={domainDialogOpen} title={t('emailAddDomain')} wide testid="email-domain-wizard">
    <div class="grid gap-3">
      {#if domainStep === 1}
        <TextField
          id="email-domain-input"
          bind:value={domainInput}
          label={t('emailDomainNameLabel')}
          placeholder="yourdomain.com"
          disabled={busy}
          data-testid="email-domain-input"
        />
        <Switch bind:checked={domainCatchAll}>{t('emailDomainCatchAll')}</Switch>
        <TextField
          id="email-domain-senders"
          bind:value={domainSenders}
          label={t('emailDomainSendersLabel')}
          placeholder="me, hi, support"
          disabled={busy}
        />
        <div class="flex justify-end gap-2">
          <button type="button" class={buttonClass('ghost', 'sm')} onclick={() => (domainDialogOpen = false)}>{t('cancel')}</button>
          <button type="button" class={buttonClass('primary', 'sm')} disabled={busy || !domainInput.trim()} onclick={claimDomain}>
            {t('emailDomainContinueDns')}
          </button>
        </div>
      {:else if domainStep === 2 && claimedDomain}
        <p class="text-callout text-muted">{t('emailDomainDnsInstructions')}</p>
        <div class="grid gap-2 rounded-xl border border-line bg-surface-2 p-3 font-mono text-code">
          <div class="flex items-center justify-between gap-2">
            <span>TXT · {claimedDomain.dns_records?.verify_txt?.host}</span>
            <CopyButton value={claimedDomain.dns_records?.verify_txt?.value ?? ''} label={t('copy')} />
          </div>
          <div class="break-all text-muted">{claimedDomain.dns_records?.verify_txt?.value}</div>
          <div class="flex items-center justify-between gap-2 border-t border-line pt-2">
            <span>MX 10 · mx1.dmsg.net</span>
            <CopyButton value="mx1.dmsg.net" label={t('copy')} />
          </div>
          <div class="flex items-center justify-between gap-2">
            <span>MX 20 · mx2.dmsg.net</span>
            <CopyButton value="mx2.dmsg.net" label={t('copy')} />
          </div>
        </div>
        <div class="flex justify-end gap-2">
          <button type="button" class={buttonClass('ghost', 'sm')} onclick={() => (domainDialogOpen = false)}>{t('close')}</button>
          <button type="button" class={buttonClass('primary', 'sm')} disabled={busy} onclick={() => verifyDomain(claimedDomain.domain_norm)}>
            {t('emailVerifyDns')}
          </button>
        </div>
      {:else}
        <Notice tone="ok">{t('emailDomainVerifiedToast')}</Notice>
        <div class="flex justify-end">
          <button type="button" class={buttonClass('primary', 'sm')} onclick={() => (domainDialogOpen = false)}>{t('done')}</button>
        </div>
      {/if}
    </div>
  </Dialog>

  <!-- Privacy Alias Creation Dialog -->
  <Dialog bind:open={aliasDialogOpen} title={t('emailCreateAlias')} testid="email-alias-dialog">
    <div class="grid gap-3">
      <Segmented
        bind:value={aliasMode}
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
          <button type="button" class={buttonClass('secondary', 'sm')} onclick={() => (aliasInput = generateRandomAlias())}>
            <Icon name="generate" />
          </button>
        {/if}
      </div>
      <Notice tone="info">{t('emailAliasTombstoneWarning')}</Notice>
      <div class="flex justify-end gap-2">
        <button type="button" class={buttonClass('ghost', 'sm')} onclick={() => (aliasDialogOpen = false)}>{t('cancel')}</button>
        <button type="button" class={buttonClass('primary', 'sm')} disabled={busy || !aliasInput.trim()} onclick={createAlias}>
          {t('emailCreateAlias')}
        </button>
      </div>
    </div>
  </Dialog>

  <!-- Downgrade Outbound Self-Selection Dialog -->
  <Dialog bind:open={selectOutboundOpen} title={t('emailSelectOutboundBtn')} testid="email-outbound-dialog">
    <div class="grid gap-3">
      {#if liveAliases.length > 0}
        <p class="text-callout font-medium text-ink">
          {t('emailTabAliases')} ({pickedAliases.length} / {settings?.alias_limit ?? 1})
        </p>
        {#each liveAliases as a (a.alias_norm)}
          <Checkbox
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
        <button type="button" class={buttonClass('ghost', 'sm')} onclick={() => (selectOutboundOpen = false)}>{t('cancel')}</button>
        <button type="button" class={buttonClass('primary', 'sm')} disabled={busy} onclick={saveOutboundSelection}>{t('save')}</button>
      </div>
    </div>
  </Dialog>

  <Confirm
    bind:open={() => unbindTarget !== null, (open) => { if (!open) unbindTarget = null }}
    title={t('emailUnbindDomain')}
    description={t('emailUnbindDomainConfirm')}
    confirm={t('emailUnbindDomain')}
    tone="danger"
    onConfirm={confirmUnbindDomain}
    onReview={refreshSettings}
  />

  <Confirm
    bind:open={() => destroyAliasTarget !== null, (open) => { if (!open) destroyAliasTarget = null }}
    title={t('emailDestroyAlias')}
    description={t('emailDestroyAliasConfirm')}
    confirm={t('emailDestroyAlias')}
    tone="danger"
    onConfirm={confirmDestroyAlias}
    onReview={refreshSettings}
  />
{/if}
