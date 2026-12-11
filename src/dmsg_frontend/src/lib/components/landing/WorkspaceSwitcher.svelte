<script lang="ts">
  import { onMount } from 'svelte'
  import { APP_STORE, GOOGLE_PLAY, installFor } from '$lib/downloads'
  import { t } from '$lib/i18n'
  import DesktopTour from './DesktopTour.svelte'
  import Glyph from './Glyph.svelte'
  import MobileTourPane from './MobileTourPane.svelte'
  import QuickStartSteps from './QuickStartSteps.svelte'

  type FormFactor = 'desktop' | 'mobile'

  let mode = $state<FormFactor>('desktop')

  onMount(() => {
    // Same detection as the download buttons, which tells iPadOS from a Mac.
    const { href } = installFor(navigator.userAgent, navigator.maxTouchPoints)
    if (
      href === APP_STORE ||
      href === GOOGLE_PLAY ||
      matchMedia('(max-width: 680px)').matches
    )
      mode = 'mobile'
  })
</script>

<div class="workspace-switcher">
  <div class="ws-bar">
    <div class="ws-toggle" role="group" aria-label={$t('switcherLabel')}>
      <button
        type="button"
        aria-pressed={mode === 'mobile'}
        onclick={() => (mode = 'mobile')}
      >
        <Glyph name="fingerprint" size={16} />
        <span>{$t('switcherMobile')}</span>
      </button>
      <button
        type="button"
        aria-pressed={mode === 'desktop'}
        onclick={() => (mode = 'desktop')}
      >
        <Glyph name="laptop" size={16} />
        <span>{$t('switcherDesktop')}</span>
      </button>
    </div>
  </div>

  {#if mode === 'mobile'}
    <MobileTourPane />
  {:else}
    <DesktopTour />
  {/if}

  <QuickStartSteps />
</div>
