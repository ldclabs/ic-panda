<script lang="ts">
  import { onMount, tick } from 'svelte'
  import { t } from '$lib/i18n'
  import Demo from './Demo.svelte'
  import Glyph from './Glyph.svelte'

  let open = $state(false)
  let panel: HTMLDivElement

  onMount(() => {
    const showTarget = async () => {
      const id = location.hash.slice(1)
      if (!id) return
      const target = document.getElementById(id)
      if (!target || !panel.contains(target)) return
      if (!open) {
        open = true
        await tick()
        target.scrollIntoView?.({ behavior: 'instant', block: 'start' })
      }
    }
    void showTarget()
    const onHash = () => void showTarget()
    const onBeforeMatch = () => {
      open = true
    }
    addEventListener('hashchange', onHash)
    panel.addEventListener('beforematch', onBeforeMatch)
    return () => {
      removeEventListener('hashchange', onHash)
      panel.removeEventListener('beforematch', onBeforeMatch)
    }
  })
</script>

<section class="section dev-band" aria-labelledby="dev-band-title">
  <div class="wrap">
    <p class="kicker">{$t('devBandKicker')}</p>
    <h2 id="dev-band-title" class="dev-band-heading">
      <button
        type="button"
        class="dev-band-toggle"
        aria-expanded={open}
        aria-controls="dev-band-demos"
        onclick={() => (open = !open)}
      >
        <span>{$t('devBandTitle')}</span>
        <Glyph name="arrow-right" size={18} />
      </button>
    </h2>
    <div
      id="dev-band-demos"
      bind:this={panel}
      hidden={open ? undefined : ('until-found' as unknown as boolean)}
    >
      <div class="dev-demos">
        <p class="demo-intro">{$t('devBandLead')}</p>
        <Demo
          id="terminal"
          title={$t('landingTryDesktop')}
          loadFigure={() => import('./DeviceDuo.svelte')}
        >
          <p class="demo-intro">{$t('landingScriptWorkflows')}</p>
        </Demo>

        <Demo
          id="connect"
          title={$t('landingApproveWebsite')}
          label={$t('landingInteractive')}
          loadFigure={() => import('./ConnectFlow.svelte')}
        >
          <p class="demo-intro">{$t('landingWebApplications')}</p>
          {#snippet afterFigure()}
            <p class="small">{$t('landingBridgePage')}</p>
          {/snippet}
        </Demo>

        <!-- HeroArt captions itself as an interactive example. -->
        <Demo
          id="gatehouse"
          title={$t('devBandHeroArtTitle')}
          label=""
          loadFigure={() => import('./HeroArt.svelte')}
        >
          <p class="demo-intro">{$t('heroTeammateAgent')}</p>
        </Demo>

        <Demo
          id="story"
          title={$t('landingWalkThroughFive')}
          loadFigure={() => import('./CollaborationStory.svelte')}
        >
          <p class="demo-intro">{$t('landingWalkThrough')}</p>
        </Demo>

        <Demo
          id="network"
          title={$t('landingCompareAgent')}
          loadFigure={() => import('./AgentNetwork.svelte')}
        >
          <p class="demo-intro">{$t('landingAutonomous')}</p>
        </Demo>

        <Demo
          id="wallets"
          title={$t('landingCoordinate')}
          label={$t('landingWallet')}
          loadFigure={() => import('./TeamWallet.svelte')}
        >
          <p class="demo-intro">{$t('landingConfigure')}</p>
        </Demo>
      </div>
    </div>
  </div>
</section>
