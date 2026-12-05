<script lang="ts">
  import { t } from '$lib/i18n'
  import IconCircleSpin from '$lib/components/icons/IconCircleSpin.svelte'
  import ModalCard from '$lib/components/ui/ModalCard.svelte'
  import { type SvelteComponent } from 'svelte'

  interface Props {
    parent: SvelteComponent
    username: string
    onConfirm: () => Promise<void>
  }

  let { parent, username, onConfirm }: Props = $props()

  let submitting = $state(false)
  async function onConfirmHandler() {
    submitting = true
    await onConfirm()
    parent && parent['onClose']()
  }
</script>

<ModalCard {parent}>
  <div class="text-surface-900-50-token !mt-0 text-center text-xl font-bold"
    >{$t('tokenLeaveUsername')}</div
  >
  <div class="!mt-4 space-y-2 rounded-xl">
    <p>
      {$t('tokenSureWish', { name: username })}
    </p>
  </div>

  <footer class="m-auto !mt-6">
    <button
      class="variant-filled-primary btn w-full"
      disabled={submitting}
      onclick={onConfirmHandler}
    >
      {#if submitting}
        <span class=""><IconCircleSpin /></span>
        <span>{$t('commonProcessing')}</span>
      {:else}
        <span>{$t('commonConfirm')}</span>
      {/if}
    </button>
  </footer>
</ModalCard>
