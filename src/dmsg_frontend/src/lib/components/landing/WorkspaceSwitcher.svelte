<script lang="ts">
  import { onMount } from 'svelte'
  import { t } from '$lib/i18n'
  import DesktopTour from './DesktopTour.svelte'
  import Glyph from './Glyph.svelte'
  import MobileTourPane from './MobileTourPane.svelte'
  import QuickStartSteps from './QuickStartSteps.svelte'

  type FormFactor = 'desktop' | 'mobile'

  let mode = $state<FormFactor>('desktop')

  onMount(() => {
    const mobileVisitor =
      /iPhone|iPad|iPod|Android/i.test(navigator.userAgent) ||
      matchMedia('(max-width: 680px)').matches
    if (mobileVisitor) mode = 'mobile'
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
