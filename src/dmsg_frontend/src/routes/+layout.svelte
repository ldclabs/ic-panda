<script lang="ts">
  import { browser } from '$app/environment'
  import { onMount } from 'svelte'
  import { initLocale, t, locale } from '$lib/i18n'
  import '$lib/i18n/locale.css'

  export let data: { prerendered?: boolean } = {}

  // Clean up any legacy static overview nodes or deep-link hiding class once
  // the client layout mounts.
  onMount(() => {
    document.documentElement.classList.remove('dmsg-deep-link')
    document.getElementById('dmsg-public-content')?.remove()
    document.getElementById('dmsg-reading-style')?.remove()
    // A prerendered page hydrated in English; now show the reader's locale.
    if (data.prerendered) void initLocale()
  })

  // Localize the SPA fallback metadata in place, without duplicate tags.
  $: if (browser) {
    // Shared links show the brand and promise; the tab title names the product.
    const title = `${$t('dMsg')} — ${$t('Keep what matters private.')} ${$t('Choose who gets access.')}`
    const description = $t(
      'Post-quantum end-to-end encrypted workspace for passwords, keys, files, and email. Verify recipient keys on ICP, share or collect files without sign-up, and approve AI agent actions locally.'
    )
    const image = `https://dmsg.net/_assets/dmsg/og-image${$locale === 'en' ? '' : `-${$locale}`}.png`
    const metadata = {
      'meta[name="description"]': description,
      'meta[property="og:site_name"]': $t('dMsg'),
      'meta[property="og:title"]': title,
      'meta[property="og:description"]': description,
      'meta[property="og:image:alt"]': title,
      'meta[property="og:image"]': image,
      'meta[name="twitter:image"]': image,
      'meta[name="twitter:title"]': title,
      'meta[name="twitter:description"]': description,
      'meta[name="twitter:image:alt"]': title
    }
    for (const [selector, content] of Object.entries(metadata)) {
      document.querySelector(selector)?.setAttribute('content', content)
    }
  }
</script>

<svelte:head>
  <title
    >{$t(
      'dMsg — Post-Quantum Encrypted Vault, Email, File Sharing & AI Permissions'
    )}</title
  >
</svelte:head>

<slot />
