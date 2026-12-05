<script lang="ts">
  import { t } from '$lib/i18n'
  import {
    type ChannelInfo,
    type UpdateChannelInput
  } from '$lib/canisters/messagechannel'
  import IconCircleSpin from '$lib/components/icons/IconCircleSpin.svelte'
  import ModalCard from '$lib/components/ui/ModalCard.svelte'
  import TextArea from '$lib/components/ui/TextAreaAutosize.svelte'
  import { getModalStore } from '$lib/ui/stores'
  import { untrack, type SvelteComponent } from 'svelte'

  // Props

  interface Props {
    /** Exposes parent props to this component. */
    parent: SvelteComponent
    channel: ChannelInfo
    onSave: (input: UpdateChannelInput) => Promise<void>
  }

  let { parent, channel, onSave }: Props = $props()

  const modalStore = getModalStore()

  let validating = $state(false)
  let submitting = $state(false)

  // Seed this dialog's draft once; refreshes must not overwrite user edits.
  const initialDraft = untrack(() => ({
    name: channel.name,
    description: channel.description
  }))
  let nameInput = $state(initialDraft.name)
  let descriptionInput = $state(initialDraft.description)

  function checkInput() {
    const name = nameInput.trim()
    if (!name) {
      nameInput = ''
    }
    return ''
  }

  function onClickSave(e: Event) {
    submitting = true
    const input: UpdateChannelInput = {
      id: channel.id,
      name: [],
      description: [],
      image: []
    }
    const name = nameInput.trim()
    if (name && name !== channel.name) {
      input.name = [name]
    }
    const desc = descriptionInput.trim()
    if (desc && desc !== channel.description) {
      input.description = [desc]
    }

    if (input.name.length || input.description.length) {
      onSave(input)
        .then(() => {
          modalStore.close()
        })
        .catch((e) => {
          console.error(e)
          submitting = false
        })
    } else {
      modalStore.close()
    }
  }

  function onFormChange(e: Event) {
    e.stopPropagation()
    e.preventDefault()

    const form = e.currentTarget as HTMLFormElement
    checkInput()
    validating = form.checkValidity()
  }
</script>

<ModalCard {parent}>
  <div class="!mt-0 text-center text-xl font-bold">{$t('chatEditChannel')}</div>

  <form
    class="m-auto !mt-4 flex flex-col content-center"
    oninput={onFormChange}
  >
    <div class="relative">
      <input
        class="border-gray/10 input invalid:input-warning truncate rounded-xl bg-white/20"
        type="text"
        name="nameInput"
        minlength="1"
        maxlength="32"
        data-1p-ignore
        bind:value={nameInput}
        disabled={submitting}
        placeholder={$t('chatChannelName')}
        required
      />
    </div>
    <div class="relative mt-4">
      <TextArea
        bind:value={descriptionInput}
        minHeight="60"
        maxHeight="120"
        class="border-gray/10 textarea rounded-xl bg-white/20"
        name="descriptionInput"
        placeholder={$t('chatChannelDescription2')}
      />
    </div>
  </form>
  <footer class="m-auto !mt-6">
    <button
      class="variant-filled-primary btn w-full text-white"
      disabled={submitting || !validating}
      onclick={onClickSave}
    >
      {#if submitting}
        <span class=""><IconCircleSpin /></span>
        <span>{$t('commonProcessing')}</span>
      {:else}
        <span>{$t('commonSave')}</span>
      {/if}
    </button>
  </footer>
</ModalCard>
