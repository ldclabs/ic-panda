<script lang="ts">
  import { t } from '$lib/i18n'
  import Demo from './Demo.svelte'
  import { reveal } from './motion'
</script>

<section class="section dev-band" aria-labelledby="dev-band-title">
  <div class="wrap">
    <header class="sub-head dev-band-head" use:reveal>
      <p class="kicker">{$t('devBandKicker')}</p>
      <h2 id="dev-band-title" class="dev-band-h2">{$t('devBandTitle')}</h2>
      <p>{$t('devBandLead')}</p>
    </header>

    <div class="walkthrough-group dev-demos" use:reveal>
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
</section>
