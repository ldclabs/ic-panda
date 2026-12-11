<script lang="ts">
  import { onMount } from 'svelte'
  import {
    APP_STORE,
    GOOGLE_PLAY,
    installFor,
    MAC_APP,
    WINDOWS_APP
  } from '$lib/downloads'
  import { t, type MessageKey } from '$lib/i18n'
  import Glyph from './Glyph.svelte'
  import type { GlyphName } from './glyphs'

  let href = $state('#release')
  let label = $state<MessageKey>('downloadDmsg')
  let glyph = $state<GlyphName>('arrow-right')
  let direct = $state(false)

  onMount(() => {
    const detected = installFor(navigator.userAgent, navigator.maxTouchPoints)
    if (detected.href === APP_STORE) {
      href = APP_STORE
      label = 'downloadAppStore'
      glyph = 'apple'
      direct = true
    } else if (detected.href === GOOGLE_PLAY) {
      href = GOOGLE_PLAY
      label = 'downloadGooglePlay'
      glyph = 'google-play'
      direct = true
    } else if (detected.href === MAC_APP) {
      href = MAC_APP
      label = 'downloadMac'
      glyph = 'apple'
      direct = true
    } else if (detected.href === WINDOWS_APP) {
      href = WINDOWS_APP
      label = 'landingDownloadWindows'
      glyph = 'windows'
      direct = true
    }
  })
</script>

<a class="button primary smart-cta-btn" {href}>
  {#if direct}<Glyph name={glyph} size={18} />{/if}
  <span>{$t(label)}</span>
  {#if !direct}<Glyph name="arrow-right" size={18} />{/if}
</a>
