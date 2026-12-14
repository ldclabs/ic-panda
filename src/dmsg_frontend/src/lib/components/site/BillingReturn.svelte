<script lang="ts">
  import { onMount } from 'svelte'
  import { t } from '$lib/i18n'
  import UtilityPage from '$lib/components/site/UtilityPage.svelte'

  let { kind }: { kind: 'success' | 'cancel' | 'return' } = $props()

  const deepLink = $derived(`dmsg://billing/${kind}`)
  onMount(() => {
    // Drop any provider query parameters (such as session_id) immediately.
    if (window.location.search || window.location.hash) {
      window.history.replaceState({}, '', window.location.pathname)
    }
  })
</script>

<svelte:head>
  <title>{$t('billingReturnTitle')}</title>
  <meta name="referrer" content="no-referrer" />
  <meta name="robots" content="noindex, nofollow" />
</svelte:head>

<UtilityPage>
  <h1>{$t('billingReturnTitle')}</h1>
  <p class="utility-lead">{$t('billingReturnLead')}</p>
  <div class="actions">
    <a class="button primary" rel="noreferrer" href={deepLink}>{$t('commonOpenDesktop')}</a>
  </div>
</UtilityPage>

<style>
  .actions {
    display: flex;
    align-items: center;
    gap: 0.75rem;
    flex-wrap: wrap;
    margin-top: 1.25rem;
  }
</style>
