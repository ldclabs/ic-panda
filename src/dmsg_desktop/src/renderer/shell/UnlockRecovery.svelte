<script module lang="ts">
  import { writable } from 'svelte/store'
  import { bridge, code, errorText } from '../rpc'

  const failedSession = writable<string | null>(null)

  export function showUnlockRecovery(error: unknown, session?: string) {
    if (!session) return false
    if (code(error) !== 'KEYCHAIN_UNAVAILABLE') {
      failedSession.update(previous => previous === session ? null : previous)
      return false
    }
    failedSession.set(session)
    return true
  }
</script>

<script lang="ts">
  import Notice from '../components/page/Notice.svelte'
  import { buttonClass } from '../components/ui'
  import { t } from '../i18n/index.svelte'

  const description = $props.id()
  let { session }: { session: string } = $props()
  let pending = $state(false)
  let failure = $state<unknown>(null)

  async function restart() {
    if (pending) return
    pending = true
    failure = null
    try {
      await bridge(() => window.dmsg.restartLockedService(session))
      // Keep the button disabled until the new daemon reports its session.
    } catch (error) {
      failure = error
      pending = false
    }
  }
</script>

{#if session && $failedSession === session}
  <Notice tone="warn" class="mx-3 mt-2 text-start" testid="unlock-recovery">
    <p id={description}>{t('keychainUnavailable')}</p>
    {#if failure}<p class="mt-1" role="alert">{errorText(failure)}</p>{/if}
    <button class={buttonClass('secondary', 'sm', 'mt-2')} onclick={restart} disabled={pending} aria-busy={pending} aria-describedby={description} data-testid="restart-local-service">{t('restartLocalService')}</button>
  </Notice>
{/if}
