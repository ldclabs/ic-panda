<script lang="ts">
  import { errorText, t } from '$lib/i18n'
  import { goto } from '$app/navigation'
  import { MyMessageState } from '$lib/stores/message'
  import ProfileDetail from '$lib/components/messages/ProfileDetail.svelte'
  import { onMount } from 'svelte'

  let myState: MyMessageState | undefined = $state()
  let error = $state('')
  async function load() {
    error = ''
    try {
      const state = await MyMessageState.load()
      if (state.principal.isAnonymous() || !state.api.myInfo)
        return goto('/legacy')
      myState = state
    } catch (cause) {
      error =
        cause instanceof Error
          ? cause.message
          : 'legacyCouldNot'
    }
  }
  onMount(() => {
    void load()
  })
</script>

<svelte:head
  ><title>{$t('legacyDmsgLegacy')}</title><meta
    name="robots"
    content="noindex"
  /></svelte:head
>
{#if myState}<div class="mx-auto max-w-3xl p-6"
    ><p class="archive-notice">{$t('commonLegacyProfile')}</p
    ><ProfileDetail {myState} userId={myState.principal} /></div
  >
{:else if error}<div class="archive-empty"
    ><p role="alert">{$errorText(error)}</p><button
      class="button secondary"
      onclick={load}>{$t('commonTryAgain')}</button
    ></div
  >
{:else}<p class="archive-empty" role="status">{$t('legacyLoadingLegacy')}</p
  >{/if}
