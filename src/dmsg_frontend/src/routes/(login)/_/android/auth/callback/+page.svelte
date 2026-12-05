<script lang="ts">
  import { t } from '$lib/i18n'
  import { onMount } from 'svelte'
  // A browser fallback never forwards or persists the delegation fragment.
  onMount(() => history.replaceState(null, '', location.pathname))
</script>

<svelte:head>
  <title>dMsg</title>
  <meta name="referrer" content="no-referrer" />
</svelte:head>
<main class="mx-auto max-w-lg p-8">
  <h1>{$t('loginReturnDmsgAndroid2')}</h1>
  <p>
    {$t(
      'loginSignMust'
    )}
  </p>
</main>
