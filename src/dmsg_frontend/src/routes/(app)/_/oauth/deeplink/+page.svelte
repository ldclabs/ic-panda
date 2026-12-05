<script lang="ts">
  import { t, type MessageKey, type Params } from '$lib/i18n'
  import IconUser from '$lib/components/icons/IconUser1.svelte'
  import { page } from '$app/state'
  import { authStore } from '$lib/stores/auth'
  import { shortId } from '$lib/utils/auth'
  import { onMount } from 'svelte'

  const os = page.url.searchParams.get('os')
  const action = page.url.searchParams.get('action')
  const nextUrl = page.url.searchParams.get('next_url')
  const payload = page.url.hash.substring(1)

  let origin = $state('unknown')
  let error = $state<{ key: MessageKey; params?: Params } | null>(null)
  let submitting = $state(false)

  let identity = $derived($authStore.identity)

  onMount(async () => {
    if (action != 'SignIn' || payload == '' || nextUrl == '' || os == '') {
      error = { key: 'oauthNecessary' }
      return
    }

    try {
      let url = new URL(nextUrl!)
      if (
        url.protocol == 'https:' ||
        (url.protocol == 'http:' &&
          (url.hostname == 'localhost' || url.hostname == '127.0.0.1'))
      ) {
        origin = url.origin
      } else {
        error = {
          key: 'oauthInvalidNextUrl',
          params: { url: String(nextUrl) }
        }
      }
    } catch (_) {
      error = { key: 'oauthInvalidNext', params: { url: String(nextUrl) } }
    }
  })

  async function handleDeepLinkSignIn() {
    if (!submitting) {
      submitting = true
      const res = await authStore.deepLinkSignIn(payload)

      let url = new URL(nextUrl!)
      url.searchParams.set('os', os!)
      url.searchParams.set('action', action!)
      url.hash = res
      window.location.assign(url)
    }
  }
</script>

<svelte:head><title>{`${$t('oauthChooseIdentity')} | dMsg`}</title></svelte:head>

<div class="utility-icon" aria-hidden="true"><IconUser /></div>
<h1>{$t('oauthChooseIdentity')}</h1>
{#if error}
  <p class="utility-status error" role="alert">{$t(error.key, error.params)}</p>
{:else}
  <p class="utility-lead">{$t('oauthToConnect')}</p>
  <p class="utility-domain"><bdi>{origin}</bdi></p>
  {#if identity.isAuthenticated}
    <button
      type="button"
      class="button primary utility-action"
      disabled={submitting}
      onclick={handleDeepLinkSignIn}
    >
      <bdi>{shortId(identity.getPrincipal().toText(), true)}</bdi>
      {#if identity.username}<span>({identity.username})</span>{/if}
    </button>
    {#if Date.now() >= identity.expiration - 1000 * 3600 * 48}
      <p class="utility-status warning"
        >{$t(
          'oauthIdentityExpire'
        )}</p
      >
    {/if}
  {/if}
  {#if !identity.isAuthenticated || Date.now() >= identity.expiration - 1000 * 3600 * 24}
    <button
      type="button"
      class="button primary utility-action"
      disabled={submitting}
      onclick={() => authStore.signIn2('https://id.ai/authorize')}
      >Internet Identity</button
    >
  {/if}
{/if}
