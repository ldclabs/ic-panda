<script lang="ts">
  import { onDestroy, onMount } from 'svelte'
  import Notice from '../../components/page/Notice.svelte'
  import Section from '../../components/page/Section.svelte'
  import Switch from '../../components/Switch.svelte'
  import { buttonClass } from '../../components/ui'
  import { t } from '../../i18n/index.svelte'
  import { call, errorText } from '../../rpc'

  /** What this device sends by itself. A local setting, so it works offline. */
  let { status }: { status: any } = $props()
  type Flags = { send: boolean; replay: boolean }
  let flags = $state<Flags>()
  let error = $state('')
  let busy = $state(false)
  let alive = true
  onDestroy(() => { alive = false })

  async function run(read: () => Promise<Flags | undefined>) {
    if (busy) return
    busy = true
    try {
      const next = await read()
      if (alive) { flags = next; error = '' }
    } catch (e) { if (alive) error = errorText(e) }
    finally { if (alive) busy = false }
  }
  const load = () => run(async () => (await call<{ automation?: Flags }>('email/counts')).automation)
  const set = (feature: keyof Flags, enabled: boolean) =>
    run(() => call<Flags>('email/automation', { session: status.session, feature, enabled }))
  onMount(() => { void load() })
</script>

<Section title={t('mailAutomation')} description={t('mailAutomationHint')} icon="mail" testid="mail-automation">
  {#if flags}
    <div class="grid gap-3">
      <Switch disabled={busy} bind:checked={() => flags!.send, v => void set('send', v)} testid="mail-auto-send">{t('autoSendMail')}</Switch>
      <Switch disabled={busy} bind:checked={() => flags!.replay, v => void set('replay', v)} testid="mail-auto-replay">{t('autoReplayMail')}</Switch>
    </div>
  {/if}
  {#if error}<Notice failure={error} tone="danger">{error}
    {#snippet action()}<button class={buttonClass('subtle', 'xs')} disabled={busy} onclick={load}>{t('retry')}</button>{/snippet}
  </Notice>{/if}
</Section>
