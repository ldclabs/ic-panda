<script lang="ts">
  import LocaleSwitcher from '$lib/i18n/LocaleSwitcher.svelte'
  import { t } from '$lib/i18n'
  import { page } from '$app/state'
  import MoreMenuPopup from '$lib/components/core/MoreMenuPopup.svelte'
  import Brand from '$lib/components/landing/Brand.svelte'
  import { authStore } from '$lib/stores/auth'
  import type { Snippet } from 'svelte'
  import '$lib/components/landing/site.css'
  import '$lib/components/legacy/legacy.css'

  let { children }: { children?: Snippet } = $props()
</script>

<div class="dmsg-site legacy-app">
  <header class="archive-header">
    <Brand />
    <LocaleSwitcher />
    <a href="/legacy" class="archive-label"
      >{$t('legacyArchive')} <span>{$t('legacyReadOnly')}</span></a
    >
    <nav aria-label={$t('legacyArchiveNavigation')}>
      <a
        href="/_/messages"
        aria-current={!page.url.pathname.startsWith('/legacy/profile')
          ? 'page'
          : undefined}>{$t('commonMessages')}</a
      >
      <a
        href="/legacy/profile"
        aria-current={page.url.pathname.startsWith('/legacy/profile')
          ? 'page'
          : undefined}>{$t('commonProfile')}</a
      >
      <MoreMenuPopup triggerClass="text-link"
        >{#snippet trigger()}{$t('commonAccount')}{/snippet}</MoreMenuPopup
      >
    </nav>
  </header>
  <div class="archive-content">
    {#key $authStore.identity
      .getPrincipal()
      .toText()}{@render children?.()}{/key}
  </div>
</div>
