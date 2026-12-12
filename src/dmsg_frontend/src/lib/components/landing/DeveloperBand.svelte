<script lang="ts">
  import { onMount } from 'svelte'
  import { t } from '$lib/i18n'
  import Demo from './Demo.svelte'
  import Glyph from './Glyph.svelte'

  let group: HTMLDetailsElement
  onMount(() => {
    const showTarget = () => {
      const target = document.getElementById(location.hash.slice(1))
      if (target && group.contains(target)) group.open = true
    }
    showTarget()
    addEventListener('hashchange', showTarget)
    return () => removeEventListener('hashchange', showTarget)
  })
</script>

<section class="section dev-band" aria-labelledby="dev-band-title">
  <div class="wrap">
    <p class="kicker">{$t('devBandKicker')}</p>
    <details class="deep-dive dev-demos" bind:this={group}>
      <summary>
        <h2 id="dev-band-title" class="dev-band-heading"
          >{$t('devBandTitle')}</h2
        >
        <Glyph name="arrow-right" size={18} />
      </summary>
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
    </details>
  </div>
</section>
