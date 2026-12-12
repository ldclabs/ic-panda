<script lang="ts">
  import { onDestroy, onMount } from 'svelte'
  import { call, errorText, size } from '../rpc'
  import { t } from '../i18n/index.svelte'
  import { buttonClass } from '../components/ui'
  import Section from '../components/page/Section.svelte'
  import Notice from '../components/page/Notice.svelte'
  import Switch from '../components/Switch.svelte'

  let { status }: { status: any } = $props()
  type Flags = { send: boolean; replay: boolean; evict: boolean }
  let automation = $state<Flags>()
  let clearable = $state(0)
  let cleared = $state<number>()

  let alive = true
  onDestroy(() => { alive = false })
  let bytes = $state<number | null>(null)
  let mailBytes = $state(0)
  let error = $state('')
  let busy = $state(false)

  async function load() {
    if (!alive || busy) return
    busy = true
    try {
      const result: any = await call('cache/status')
      if (!alive) return
      bytes = result.domains.reduce((n: number, d: any) => n + d.sealed_bytes, 0)
      clearable = result.domains.reduce((n: number, d: any) => n + (d.clearable_bytes ?? d.sealed_bytes), 0)
      mailBytes = result.domains.find((d: any) => d.kind === 'email-bodies')?.sealed_bytes ?? 0
      automation = result.automation
      error = ''
    } catch (e) { if (alive) error = errorText(e) }
    finally { if (alive) busy = false }
  }

  async function setFlag(feature: keyof Flags, enabled: boolean) {
    if (busy) return
    busy = true
    try {
      const next = await call<Flags>('email/automation', { session: status.session, feature, enabled })
      if (alive) automation = next
    } catch (e) { if (alive) error = errorText(e) }
    finally { if (alive) busy = false }
  }

  async function clear() {
    if (busy || !bytes || !clearable || error) return
    const before = bytes
    cleared = undefined
    busy = true
    try {
      await call('cache/clear')
      if (!alive) return
      bytes = null
      error = ''
    } catch (e) { if (alive) error = errorText(e) }
    finally { if (alive) busy = false }
    if (alive && !error) {
      await load()
      if (!error && bytes !== null) cleared = Math.max(0, before - bytes)
    }
  }

  onMount(() => { void load() })
</script>
<Section title={t('displayCache')} description={t('displayCacheHint')} icon="folder">
  <div class="flex flex-wrap items-center justify-between gap-3">
    <div class="text-body text-muted" role="status">
      {#if bytes === null}{error ? '—' : t('loading')}
      {:else}
        <div>{t('cacheTotal')} {size(bytes)}{#if mailBytes} · {t('mail')} {size(mailBytes)}{/if}</div>
        <div>{t('cacheClearable')} {size(clearable)} · {t('cacheProtected')} {size(Math.max(0, bytes - clearable))}</div>
        {#if cleared !== undefined}<div>{t('cacheCleared')} {size(cleared)}</div>{/if}
      {/if}
    </div>
    <button class={buttonClass('secondary', 'sm')} disabled={busy || !clearable || !!error} onclick={clear} data-testid="cache-clear">{t('clearDisplayCache')}</button>
  </div>
  {#if automation && status.account_kind !== 'local'}
    <div class="mt-3 grid gap-3">
      <Switch disabled={busy || !!error} bind:checked={() => automation!.send, v => void setFlag('send', v)} testid="mail-auto-send">{t('autoSendMail')}</Switch>
      <Switch disabled={busy || !!error} bind:checked={() => automation!.replay, v => void setFlag('replay', v)} testid="mail-auto-replay">{t('autoReplayMail')}</Switch>
      <Switch disabled={busy || !!error} bind:checked={() => automation!.evict, v => void setFlag('evict', v)} testid="mail-auto-evict">{t('autoEvictMail')}</Switch>
    </div>
  {/if}
  {#if error}<Notice failure={error} tone="danger">{error}
    {#snippet action()}<button class={buttonClass('subtle', 'xs')} disabled={busy} onclick={load}>{t('retry')}</button>{/snippet}
  </Notice>{/if}
</Section>
