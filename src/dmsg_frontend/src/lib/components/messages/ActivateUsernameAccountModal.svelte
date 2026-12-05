<script lang="ts">
  import { t } from '$lib/i18n'
  import IconCircleSpin from '$lib/components/icons/IconCircleSpin.svelte'
  import ModalCard from '$lib/components/ui/ModalCard.svelte'
  import { authStore } from '$lib/stores/auth'
  import { toastRun } from '$lib/stores/toast'
  import { shortId } from '$lib/utils/auth'
  import { getToastStore } from '$lib/ui/stores'
  import { onMount, type SvelteComponent } from 'svelte'

  // Props
  interface Props {
    /** Exposes parent props to this component. */
    parent: SvelteComponent
    username: string
  }

  let { parent, username }: Props = $props()

  const toastStore = getToastStore()

  let submitting = $state(false)
  let activated = $state(false)
  let usernameAccount = $state('')

  function onActivate() {
    submitting = true
    toastRun(async () => {
      if (activated) {
        await authStore.switch(username)
      } else {
        await authStore.nameIdentityAPI.activate_name(username)
        activated = true
      }
    }, toastStore).finally(() => {
      submitting = false
    })
  }

  onMount(async () => {
    usernameAccount = (
      await authStore.nameIdentityAPI.get_principal(username)
    ).toText()
  })
</script>

<ModalCard {parent}>
  <div class="text-surface-900-50-token !mt-0 text-center text-xl font-bold"
    >{$t('chatActivateUsername')}</div
  >
  {#if activated}
    <div class="!mt-4 space-y-2 rounded-xl">
      <p>
        <b>1.</b>
        {$t('chatPermanentAccount', {
          username,
          account: usernameAccount
        })}
      </p>
      <p>
        <b>2.</b>
        {$t(
          'chatShouldTransfer'
        )}
      </p>
    </div>
  {:else}
    <div class="!mt-4 space-y-2 rounded-xl">
      <p>
        <b>1.</b>
        {$t('chatPermanentAccount', {
          username,
          account: usernameAccount
        })}
      </p>
      <p>
        <b>2.</b>
        {$t(
          'chatAccountAllows'
        )}
      </p>
      <p>
        <b>3.</b>
        {$t(
          'chatOnceActivated'
        )}
      </p>
      <p>
        <b>4.</b>
        {$t(
          'chatAfterTransferring'
        )}
      </p>
    </div>
  {/if}
  <footer class="m-auto !mt-6">
    <button
      class="variant-filled-primary btn w-full"
      disabled={submitting}
      onclick={onActivate}
    >
      {#if submitting}
        <span class=""><IconCircleSpin /></span>
        <span>{$t('commonProcessing')}</span>
      {:else}
        <span
          >{activated
            ? $t('chatSwitchTo', { account: shortId(usernameAccount) })
            : $t('chatActivateNow')}</span
        >
      {/if}
    </button>
  </footer>
</ModalCard>
