<script lang="ts">
  import { onMount } from 'svelte'
  import {
    APP_STORE,
    GOOGLE_PLAY,
    MAC_APP,
    WINDOWS_APP,
    installFor,
    type Install
  } from '$lib/downloads'
  import { t } from '$lib/i18n'
  import Glyph from './Glyph.svelte'

  let install = $state<Install>({ href: '#release', label: 'downloadDmsg' })

  onMount(() => {
    install = installFor(navigator.userAgent, navigator.maxTouchPoints)
  })
</script>

<a class="button primary smart-cta-btn" href={install.href}>
  {#if install.href === APP_STORE || install.href === MAC_APP}
    <Glyph name="apple" size={18} />
  {:else if install.href === GOOGLE_PLAY}
    <Glyph name="google-play" size={18} />
  {:else if install.href === WINDOWS_APP}
    <Glyph name="windows" size={18} />
  {/if}
  <span>{$t(install.label)}</span>
  {#if install.label === 'downloadDmsg'}<Glyph
      name="arrow-right"
      size={18}
    />{/if}
</a>
