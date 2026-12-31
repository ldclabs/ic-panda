<script lang="ts">
  import { display, watchDisplays, type Mode } from '../display.svelte'
  import { onDestroy, untrack } from 'svelte'
  import DisplayNotice from '../components/DisplayNotice.svelte'
  import Checkbox from '../components/Checkbox.svelte'
  import Confirm from '../components/Confirm.svelte'
  import ContactPicker from '../components/ContactPicker.svelte'
  import CopyButton from '../components/CopyButton.svelte'
  import Dialog from '../components/Dialog.svelte'
  import Icon from '../components/Icon.svelte'
  import Id from '../components/page/Id.svelte'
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
  import MailAutomation from './email/MailAutomation.svelte'
  import { OPTIONAL_EMAIL_CATEGORIES, type EmailCategory, type EmailCategoryConfig } from './email/actions'
  import { t, type Label } from '../i18n/index.svelte'
  import { call, errorText, singleMode } from '../rpc'

  let { status }: { status: any; go?: (path: string) => void } = $props()

  let settings = $state<any>(null)
  let categoryConfig = $state<EmailCategoryConfig | null>(null)
  let guardConfig = $state<{ fold_suspected_spam: boolean; learned_spam: number; learned_ham: number } | null>(null)
  let resetGuardOpen = $state(false)
  let busy = $state(false)
  let categoryBusy = $state(false)
  let guardBusy = $state(false)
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

  // Domain member delegation & shared binding state.
  let assignDomain = $state<string | null>(null)
  let assignMemberInput = $state('')
  let assignPrefixesInput = $state('')
  let contactPickerOpen = $state(false)
  let revokeTarget = $state<{ domain: string; localPart: string; memberAccount: string } | null>(null)
  let leaveTarget = $state<string | null>(null)

  // Downgrade self-selection dialog state.
  let selectOutboundOpen = $state(false)
  let pickedAliases = $state<string[]>([])
  let pickedDomains = $state<string[]>([])

  const unlocked = $derived(status?.state === 'unlocked')
  const myAccount = $derived<string>(status?.account ?? '')
  const liveAliases = $derived(
    (settings?.aliases ?? []).filter((a: any) => a.status !== 'tombstoned')
  )
  const domains = $derived(settings?.domains ?? [])
  const domainBindings = $derived<any[]>(settings?.domain_bindings ?? [])
  const domainMemberLimit = $derived<number>(settings?.domain_member_limit ?? 1)
  const domainPrefixLimit = $derived<number>(settings?.domain_prefix_limit ?? 10)
  const externalPolicy = $derived(settings?.external_policy ?? 'external_screener')

  function domainMemberRows(d: any): Array<{ local_part: string; member_account: string; status: string }> {
    if (Array.isArray(d?.members) && d.members.length > 0) return d.members
    const senders: string[] = Array.isArray(d?.senders) ? d.senders : []
    return senders.map((local_part) => ({
      local_part,
      member_account: myAccount,
      status: 'active'
    }))
  }

  function domainOtherMembers(d: any): string[] {
    const accounts = new Set<string>()
    for (const row of domainMemberRows(d)) {
      if (row.member_account && row.member_account !== myAccount) accounts.add(row.member_account)
    }
    return [...accounts]
  }

  function domainDistinctAccountCount(d: any): number {
    const accounts = new Set<string>()
    if (myAccount) accounts.add(myAccount)
    for (const row of domainMemberRows(d)) {
      if (row.member_account) accounts.add(row.member_account)
    }
    return Math.max(1, accounts.size)
  }

  const unbindTargetEntry = $derived(domains.find((d: any) => d.domain_norm === unbindTarget) ?? null)
  const unbindOtherMemberCount = $derived(unbindTargetEntry ? domainOtherMembers(unbindTargetEntry).length : 0)

  function generateRandomAlias(): string {
    const words = ['moss', 'fern', 'pine', 'sage', 'reed', 'cove', 'vale', 'mist', 'oak', 'dew']
    const bytes = crypto.getRandomValues(new Uint8Array(5))
    const word = words[bytes[0]! % words.length]
    const suffix = Array.from(bytes.slice(1), (b) => (b % 36).toString(36)).join('')
    return `${word}-${suffix}`
  }

  const categoryLabels: Record<EmailCategory, Label> = {
    primary: 'emailCategoryPrimary',
    updates: 'emailCategoryUpdates',
    purchases: 'emailCategoryPurchases',
    promotions: 'emailCategoryPromotions',
    social: 'emailCategorySocial',
    forums: 'emailCategoryForums'
  }
  const categoryHints: Record<EmailCategory, Label> = {
    primary: 'emailCategoryPrimaryHint',
    updates: 'emailCategoryUpdatesHint',
    purchases: 'emailCategoryPurchasesHint',
    promotions: 'emailCategoryPromotionsHint',
    social: 'emailCategorySocialHint',
    forums: 'emailCategoryForumsHint'
  }

  async function loadLocalMailPrefs() {
    if (!unlocked) return
    try {
      const [cat, guard] = await Promise.all([
        call<EmailCategoryConfig>('email/category_config'),
        call<{ fold_suspected_spam: boolean; learned_spam: number; learned_ham: number }>('email/guard_config')
      ])
      if (alive && unlocked) {
        categoryConfig = cat
        guardConfig = guard
      }
    } catch { /* Keep remote settings usable even if local prefs fail to read. */ }
  }

  async function toggleCategoriesEnabled(enabled: boolean) {
    if (categoryBusy) return
    categoryBusy = true
    try {
      const next = await call<EmailCategoryConfig>('email/category_config', { enabled })
      if (alive) categoryConfig = next
    } catch (e) {
      if (alive) toast(() => errorText(e))
    } finally {
      if (alive) categoryBusy = false
    }
  }

  async function toggleOptionalCategory(cat: EmailCategory, enabled: boolean) {
    if (!categoryConfig || categoryBusy) return
    const current = new Set(categoryConfig.enabled_categories)
    if (enabled) current.add(cat)
    else current.delete(cat)
    current.add('primary')
    categoryBusy = true
    try {
      const next = await call<EmailCategoryConfig>('email/category_config', {
        enabled_categories: [...current]
      })
      if (alive) categoryConfig = next
    } catch (e) {
      if (alive) toast(() => errorText(e))
    } finally {
      if (alive) categoryBusy = false
    }
  }

  async function removeCategoryRule(sender: string) {
    if (categoryBusy) return
    categoryBusy = true
    try {
      const next = await call<EmailCategoryConfig>('email/category_rules', { action: 'remove', sender })
      if (alive) {
        categoryConfig = next
        toast(() => t('emailCategoryRuleRemoved'))
      }
    } catch (e) {
      if (alive) toast(() => errorText(e))
    } finally {
      if (alive) categoryBusy = false
    }
  }

  async function toggleFoldSpam(enabled: boolean) {
    if (guardBusy) return
    guardBusy = true
    try {
      const next = await call<{ fold_suspected_spam: boolean; learned_spam: number; learned_ham: number }>('email/guard_config', {
        fold_suspected_spam: enabled
      })
      if (alive) guardConfig = next
    } catch (e) {
      if (alive) toast(() => errorText(e))
    } finally {
      if (alive) guardBusy = false
    }
  }

  async function confirmResetGuard() {
    guardBusy = true
    try {
      const next = await call<{ fold_suspected_spam: boolean; learned_spam: number; learned_ham: number }>('email/guard_config', {
        reset_learned: true
      })
      if (alive) {
        guardConfig = next
        toast(() => t('emailGuardResetDone'))
      }
    } finally {
      if (alive) guardBusy = false
    }
  }

  const refreshSettings = singleMode(async (mode: Mode = 'swr') => {
    if (!unlocked) return
    error = ''
    void loadLocalMailPrefs()
    try {
      const result = await display('email/settings_get', {}, mode)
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
      const target = unbindTarget
      const force = unbindOtherMemberCount > 0 ? true : undefined
      await call('email/domain', { action: 'unbind', domain: target, ...(force ? { force } : {}) })
      claimedRecords.delete(target)
      toast(() => t('emailDomainUnboundToast'))
      await refreshSettings()
    } finally {
      busy = false
    }
  }

  function openAssignDialog(domainName: string) {
    dialogError = ''
    assignMemberInput = ''
    assignPrefixesInput = ''
    assignDomain = domainName
  }

  async function assignMemberPrefixes() {
    if (!assignDomain || !assignMemberInput.trim() || !assignPrefixesInput.trim() || busy) return
    const prefixes = assignPrefixesInput
      .split(/[,;\s]+/)
      .map((s) => s.trim().toLowerCase())
      .filter(Boolean)
    if (prefixes.length === 0) return
    busy = true
    dialogError = ''
    try {
      const targetMember = assignMemberInput.trim()
      await call('email/domain_member', {
        action: 'assign',
        domain: assignDomain,
        member_account: targetMember,
        prefixes
      })
      if (!alive) return
      assignDomain = null
      toast(() => (targetMember === myAccount ? t('updated') : t('emailDomainMemberAssignedToast')))
      await refreshSettings()
    } catch (e) {
      if (alive) dialogError = errorText(e)
    } finally {
      busy = false
    }
  }

  async function confirmRevokePrefix() {
    if (!revokeTarget) return
    busy = true
    try {
      await call('email/domain_member', {
        action: 'revoke',
        domain: revokeTarget.domain,
        prefixes: [revokeTarget.localPart]
      })
      toast(() => t('emailDomainMemberRevokedToast'))
      await refreshSettings()
    } finally {
      busy = false
    }
  }

  async function respondSharedDomain(domainName: string, action: 'accept' | 'decline' | 'leave') {
    if (busy) return
    busy = true
    error = ''
    try {
      await call('email/domain_member', { action, domain: domainName })
      if (!alive) return
      toast(() =>
        action === 'accept'
          ? t('emailSharedDomainAcceptedToast')
          : action === 'decline'
            ? t('emailSharedDomainDeclinedToast')
            : t('emailSharedDomainLeftToast')
      )
      await refreshSettings()
    } catch (e) {
      if (alive) {
        if (action === 'leave') throw e
        toast(() => errorText(e))
      }
    } finally {
      busy = false
    }
  }

  async function confirmLeaveDomain() {
    if (!leaveTarget) return
    await respondSharedDomain(leaveTarget, 'leave')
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
    void [assignMemberInput, assignPrefixesInput]
    if (assignDomain) dialogError = ''
  })

  $effect(() => {
    if (unlocked) {
      untrack(() => void refreshSettings())
      return watchDisplays(['email-settings'], (mode) => refreshSettings(mode))
    }
    else claimedRecords.clear()
  })
  onDestroy(() => { alive = false })
</script>

{#if !unlocked}
  <Locked {status} />
{:else}
  <div class="grid min-w-0 gap-8" bind:clientWidth={width} data-testid="email-settings-view">
    {#if error}
      <Notice tone="danger">{error}{#snippet action()}<button class={buttonClass('subtle','sm')} onclick={() => refreshSettings('fresh')}>{t('retry')}</button>{/snippet}</Notice>
    {/if}

    {#if settings}<DisplayNotice methods={['email/settings_get']} />{/if}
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
              {@const memberRows = domainMemberRows(d)}
              {@const ownerRows = memberRows.filter((row) => row.member_account === myAccount)}
              {@const accountCount = domainDistinctAccountCount(d)}
              <div class="grid gap-2 rounded-xl border border-line bg-surface-2/60 p-3.5">
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <bdi dir="ltr" class="min-w-0 break-all font-mono text-body font-medium text-ink">{d.domain_norm}</bdi>
                  <div class="flex flex-wrap items-center gap-2">
                    <Pill
                      tone={d.reputation_suspended
                        ? 'danger'
                        : d.status === 'active_full'
                          ? 'ok'
                          : d.status === 'suspended_dns' || d.status === 'suspended_reputation'
                            ? 'danger'
                            : 'warn'}
                    >
                      {d.reputation_suspended || d.status === 'suspended_reputation'
                        ? t('emailDomainStatusReputation')
                        : d.status === 'active_full'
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
                {#if d.status !== 'pending_verify' || memberRows.length > 0}
                  <div class="mt-1 grid gap-2 border-t border-line/70 pt-2.5">
                    <div class="flex flex-wrap items-center justify-between gap-2">
                      <div class="flex flex-wrap items-center gap-2">
                        <span class="text-callout font-medium text-ink">{t('emailDomainMembersHeading')}</span>
                        <Pill tone="neutral">
                          {t('emailDomainMembersQuota', { used: accountCount, max: domainMemberLimit })}
                        </Pill>
                        <Pill tone="neutral">
                          {t('emailDomainPrefixesQuota', { used: memberRows.length, max: domainPrefixLimit })}
                        </Pill>
                      </div>
                      <button
                        type="button"
                        class={buttonClass('secondary', 'xs')}
                        disabled={busy || d.status === 'pending_verify' || domainMemberLimit <= 1}
                        onclick={() => openAssignDialog(d.domain_norm)}
                        data-testid={`email-domain-assign-btn-${d.domain_norm}`}
                      >
                        <Icon name="add" />
                        {t('emailDomainAssignMember')}
                      </button>
                    </div>
                    {#if domainMemberLimit <= 1}
                      <p class="text-caption text-muted">{t('emailDomainMemberUpgradeHint')}</p>
                    {/if}
                    {#if memberRows.length > 0}
                      <div class="grid gap-1.5">
                        {#each memberRows as row (`${row.local_part}:${row.member_account}`)}
                          {@const isSelf = row.member_account === myAccount}
                          <div class="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line/60 bg-surface-1/70 px-2.5 py-1.5">
                            <div class="flex min-w-0 flex-wrap items-center gap-2">
                              <bdi dir="ltr" class="min-w-0 break-all font-mono text-code text-ink">{row.local_part}@{d.domain_norm}</bdi>
                              <CopyButton class={buttonClass('ghost', 'xs')} value={`${row.local_part}@${d.domain_norm}`} label={t('copy')} />
                              {#if isSelf}
                                <Pill tone="neutral">{t('emailDomainOwnerSelf')}</Pill>
                              {:else}
                                <Id id={row.member_account} />
                              {/if}
                            </div>
                            <div class="flex flex-wrap items-center gap-2">
                              <Pill tone={row.status === 'active' ? 'ok' : 'warn'}>
                                {row.status === 'active' ? t('emailDomainMemberActive') : t('emailDomainMemberPending')}
                              </Pill>
                              {#if !isSelf || ownerRows.length > 1}
                                <button
                                  type="button"
                                  class={buttonClass('danger', 'xs')}
                                  disabled={busy}
                                  onclick={() => (revokeTarget = { domain: d.domain_norm, localPart: row.local_part, memberAccount: row.member_account })}
                                >
                                  {t('emailDomainRevokePrefix')}
                                </button>
                              {/if}
                            </div>
                          </div>
                        {/each}
                      </div>
                    {/if}
                  </div>
                {/if}
              </div>
            {/each}
          </div>
        {/if}
      </Section>

      {#if domainBindings.length > 0}
        <Section title={t('emailSharedDomainsTitle')} description={t('emailSharedDomainsHint')} icon="members" testid="email-shared-domains-section">
          <div class="grid gap-2.5">
            {#each domainBindings as b (b.domain_norm)}
              {@const pendingPrefixes = (b.prefixes ?? []).filter((p: any) => p.status === 'pending_accept')}
              {@const activePrefixes = (b.prefixes ?? []).filter((p: any) => p.status === 'active')}
              <div class="grid gap-2.5 rounded-xl border border-line bg-surface-2/60 p-3.5" data-testid={`email-shared-domain-${b.domain_norm}`}>
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <bdi dir="ltr" class="min-w-0 break-all font-mono text-body font-medium text-ink">{b.domain_norm}</bdi>
                  <div class="flex flex-wrap items-center gap-2">
                    <Pill
                      tone={b.reputation_suspended || b.domain_status === 'suspended_dns'
                        ? 'danger'
                        : b.outbound_enabled
                          ? 'ok'
                          : 'neutral'}
                    >
                      {b.reputation_suspended
                        ? t('emailDomainStatusReputation')
                        : b.domain_status === 'suspended_dns'
                          ? t('emailDomainStatusDnsError')
                          : b.outbound_enabled
                            ? t('emailDomainStatusFull')
                            : t('emailInboundOnly')}
                    </Pill>
                    {#if activePrefixes.length > 0}
                      <button
                        type="button"
                        class={buttonClass('danger', 'xs')}
                        disabled={busy}
                        onclick={() => (leaveTarget = b.domain_norm)}
                      >
                        {t('emailSharedDomainLeave')}
                      </button>
                    {/if}
                  </div>
                </div>
                <div class="flex flex-wrap items-center gap-2 text-caption text-muted">
                  <span>{t('emailSharedDomainOwner')}</span>
                  <Id id={b.owner_account} />
                </div>
                {#if pendingPrefixes.length > 0}
                  <Notice tone="info">
                    {t('emailSharedDomainPendingNotice', {
                      prefixes: pendingPrefixes.map((p: any) => `${p.local_part}@${b.domain_norm}`).join(', ')
                    })}
                    {#snippet action()}
                      <div class="flex flex-wrap gap-2">
                        <button
                          type="button"
                          class={buttonClass('primary', 'xs')}
                          disabled={busy}
                          onclick={() => respondSharedDomain(b.domain_norm, 'accept')}
                        >
                          {t('emailSharedDomainAccept')}
                        </button>
                        <button
                          type="button"
                          class={buttonClass('ghost', 'xs')}
                          disabled={busy}
                          onclick={() => respondSharedDomain(b.domain_norm, 'decline')}
                        >
                          {t('emailSharedDomainDecline')}
                        </button>
                      </div>
                    {/snippet}
                  </Notice>
                {/if}
                {#if activePrefixes.length > 0}
                  <div class="grid gap-1.5">
                    {#each activePrefixes as p (p.local_part)}
                      <div class="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line/60 bg-surface-1/70 px-2.5 py-1.5">
                        <div class="flex min-w-0 flex-wrap items-center gap-2">
                          <bdi dir="ltr" class="min-w-0 break-all font-mono text-code text-ink">{p.local_part}@{b.domain_norm}</bdi>
                          <CopyButton class={buttonClass('ghost', 'xs')} value={`${p.local_part}@${b.domain_norm}`} label={t('copy')} />
                        </div>
                        <Pill tone="ok">{t('emailDomainMemberActive')}</Pill>
                      </div>
                    {/each}
                  </div>
                {/if}
              </div>
            {/each}
          </div>
        </Section>
      {/if}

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

    {#if categoryConfig}
      <Section title={t('emailCategoriesTitle')} description={t('emailCategoriesHint')} icon="filter" testid="email-categories-section">
        <div class="grid gap-4">
          <Switch
            disabled={categoryBusy}
            bind:checked={() => categoryConfig!.enabled, v => void toggleCategoriesEnabled(v)}
            testid="email-categories-enable"
          >
            {t('emailCategoriesEnable')}
          </Switch>

          {#if categoryConfig.enabled}
            <div class="grid gap-2.5 border-t border-line pt-3">
              <div class="grid gap-0.5">
                <Checkbox checked={true} disabled={true} testid="email-category-opt-primary">
                  <span class="font-medium text-ink">{t('emailCategoryPrimary')}</span>
                </Checkbox>
                <p class="ps-6 text-caption text-muted">{t('emailCategoryPrimaryHint')}</p>
              </div>
              {#each OPTIONAL_EMAIL_CATEGORIES as cat (cat)}
                {@const isChecked = categoryConfig.enabled_categories.includes(cat)}
                <div class="grid gap-0.5">
                  <Checkbox
                    checked={isChecked}
                    disabled={categoryBusy}
                    onCheckedChange={(checked) => void toggleOptionalCategory(cat, checked)}
                    testid={`email-category-opt-${cat}`}
                  >
                    <span class="font-medium text-ink">{t(categoryLabels[cat])}</span>
                  </Checkbox>
                  <p class="ps-6 text-caption text-muted">{t(categoryHints[cat])}</p>
                </div>
              {/each}
            </div>

            <div class="grid gap-2 border-t border-line pt-3" data-testid="email-category-rules">
              <p class="text-callout font-medium text-ink">{t('emailCategoryRulesTitle')}</p>
              {#if categoryConfig.rules.length === 0}
                <p class="text-caption text-muted">{t('emailCategoryRulesEmpty')}</p>
              {:else}
                <div class="grid gap-1.5">
                  {#each categoryConfig.rules as rule (rule.sender)}
                    <div class="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line/60 bg-surface-2/60 px-3 py-1.5">
                      <div class="flex min-w-0 flex-wrap items-center gap-2">
                        <bdi dir="ltr" class="min-w-0 break-all font-mono text-code text-ink">{rule.sender}</bdi>
                        <Pill tone="neutral">{t(categoryLabels[rule.category])}</Pill>
                      </div>
                      <button
                        type="button"
                        class={buttonClass('subtle', 'xs')}
                        disabled={categoryBusy}
                        onclick={() => removeCategoryRule(rule.sender)}
                        data-testid={`email-category-rule-remove-${rule.sender}`}
                      >
                        {t('remove')}
                      </button>
                    </div>
                  {/each}
                </div>
              {/if}
            </div>
          {/if}
        </div>
      </Section>
    {/if}

    {#if guardConfig}
      <Section title={t('emailGuardSectionTitle')} description={t('emailGuardFoldSpamHint')} icon="security" testid="email-guard-section">
        <div class="grid gap-3">
          <Switch
            disabled={guardBusy}
            bind:checked={() => guardConfig!.fold_suspected_spam, v => void toggleFoldSpam(v)}
            testid="email-guard-fold-spam"
          >
            {t('emailGuardFoldSpam')}
          </Switch>
          <div class="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
            <span class="text-caption tabular-nums text-muted">
              {t('emailGuardLearnedStats', { spam: guardConfig.learned_spam, ham: guardConfig.learned_ham })}
            </span>
            <button
              type="button"
              class={buttonClass('secondary', 'xs')}
              disabled={guardBusy || (guardConfig.learned_spam === 0 && guardConfig.learned_ham === 0)}
              onclick={() => (resetGuardOpen = true)}
              data-testid="email-guard-reset-btn"
            >
              {t('emailGuardResetLearned')}
            </button>
          </div>
        </div>
      </Section>
    {/if}

    {#if status.account_kind !== 'local'}{#key status.session}<MailAutomation {status} />{/key}{/if}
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

  <!-- Assign Domain Member Prefix Dialog -->
  <Dialog
    dismissible={!busy}
    bind:open={() => assignDomain !== null, (open) => { if (!open) assignDomain = null }}
    title={t('emailDomainAssignDialogTitle')}
    testid="email-domain-assign-dialog"
  >
    <div class="grid gap-3">
      {#if assignDomain}
        <bdi dir="ltr" class="font-mono text-callout text-muted">@{assignDomain}</bdi>
      {/if}
      {#if dialogError}<Notice tone="danger">{dialogError}</Notice>{/if}
      <div class="flex items-end gap-2">
        <div class="min-w-0 flex-1">
          <TextField
            id="email-domain-member-account"
            bind:value={assignMemberInput}
            label={t('emailDomainMemberAccountLabel')}
            placeholder={t('emailDomainMemberAccountPlaceholder')}
            disabled={busy}
            data-testid="email-domain-member-account"
          />
        </div>
        <button
          type="button"
          class={buttonClass('secondary', 'sm')}
          disabled={busy}
          onclick={() => (contactPickerOpen = true)}
        >
          {t('emailDomainPickContact')}
        </button>
      </div>
      <TextField
        id="email-domain-member-prefixes"
        bind:value={assignPrefixesInput}
        label={t('emailDomainMemberPrefixesLabel')}
        placeholder={t('emailDomainMemberPrefixesPlaceholder')}
        disabled={busy}
        data-testid="email-domain-member-prefixes"
      />
      <div class="flex justify-end gap-2">
        <button type="button" class={buttonClass('ghost', 'sm')} disabled={busy} onclick={() => (assignDomain = null)}>{t('cancel')}</button>
        <button
          type="button"
          class={buttonClass('primary', 'sm')}
          disabled={busy || !assignMemberInput.trim() || !assignPrefixesInput.trim()}
          onclick={assignMemberPrefixes}
          data-testid="email-domain-assign-submit"
        >
          {t('emailDomainAssignMember')}
        </button>
      </div>
    </div>
  </Dialog>

  <ContactPicker
    bind:open={contactPickerOpen}
    mode="dmsg"
    onPick={(picked) => {
      if (picked.accountId) assignMemberInput = picked.accountId
      else if (picked.handle) assignMemberInput = `@${picked.handle}`
    }}
  />

  <Confirm
    bind:open={() => unbindTarget !== null, (open) => { if (!open) unbindTarget = null }}
    focusCancel
    title={t('emailUnbindDomain')}
    description={unbindOtherMemberCount > 0
      ? t('emailDomainUnbindForceConfirm', { count: unbindOtherMemberCount })
      : t('emailUnbindDomainConfirm')}
    confirm={t('emailUnbindDomain')}
    tone="danger"
    onConfirm={confirmUnbindDomain}
    onReview={refreshSettings}
  >{#snippet body()}<bdi dir="ltr" class="select-text break-all font-mono text-body">{unbindTarget}</bdi>{/snippet}</Confirm>

  <Confirm
    bind:open={() => revokeTarget !== null, (open) => { if (!open) revokeTarget = null }}
    focusCancel
    title={t('emailDomainRevokePrefix')}
    description={t('emailDomainRevokeConfirm')}
    confirm={t('emailDomainRevokePrefix')}
    tone="danger"
    onConfirm={confirmRevokePrefix}
    onReview={refreshSettings}
  >{#snippet body()}{#if revokeTarget}<bdi dir="ltr" class="select-text break-all font-mono text-body">{revokeTarget.localPart}@{revokeTarget.domain}</bdi>{/if}{/snippet}</Confirm>

  <Confirm
    bind:open={() => leaveTarget !== null, (open) => { if (!open) leaveTarget = null }}
    focusCancel
    title={t('emailSharedDomainLeave')}
    description={t('emailSharedDomainLeaveConfirm')}
    confirm={t('emailSharedDomainLeave')}
    tone="danger"
    onConfirm={confirmLeaveDomain}
    onReview={refreshSettings}
  >{#snippet body()}<bdi dir="ltr" class="select-text break-all font-mono text-body">{leaveTarget}</bdi>{/snippet}</Confirm>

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
  <Confirm bind:open={resetGuardOpen} title={t('emailGuardResetConfirmTitle')} description={t('emailGuardResetConfirmBody')} confirm={t('emailGuardResetLearned')} focusCancel tone="danger"
    onConfirm={confirmResetGuard} onReview={loadLocalMailPrefs} />
{/if}
