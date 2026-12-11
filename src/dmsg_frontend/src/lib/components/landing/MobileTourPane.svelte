<script lang="ts">
  import { t, type MessageKey } from '$lib/i18n'
  import Glyph from './Glyph.svelte'
  import type { GlyphName } from './glyphs'

  type MobileScene = 'autofill' | 'nearby' | 'approve'

  const SCENES: {
    num: string
    id: MobileScene
    glyph: GlyphName
    title: MessageKey
    desc: MessageKey
  }[] = [
    {
      num: '01',
      id: 'autofill',
      glyph: 'fingerprint',
      title: 'mobileSceneAutofill',
      desc: 'mobileSceneAutofillDesc'
    },
    {
      num: '02',
      id: 'nearby',
      glyph: 'link',
      title: 'mobileSceneNearby',
      desc: 'mobileSceneNearbyDesc'
    },
    {
      num: '03',
      id: 'approve',
      glyph: 'shield',
      title: 'mobileSceneApprove',
      desc: 'mobileSceneApproveDesc'
    }
  ]

  const SAMPLE_CLOCK = '09:41'
  const SAMPLE_SITE = 'workspace.example.com'
  const SAMPLE_USER = 'alex'
  const SAMPLE_OTP = '482 913'
  const SAMPLE_MASK = '••••••••'
  const SAMPLE_DEVICE_CODE = 'DEV-8F2A · 491-038'

  let active = $state<MobileScene>('autofill')
  let filled = $state(false)
  let beamed = $state(false)
  let paired = $state(false)

  function pick(next: MobileScene) {
    active = next
  }
</script>

<figure class="mobile-tour">
  <div class="mt-layout crop-frame">
    <div class="mt-choices" role="group" aria-label={$t('switcherMobile')}>
      {#each SCENES as item}
        <button
          type="button"
          class="mt-choice"
          aria-pressed={active === item.id}
          onclick={() => pick(item.id)}
        >
          <span class="mt-choice-icon">
            <Glyph name={item.glyph} size={19} />
          </span>
          <span class="mt-choice-copy">
            <span class="mt-choice-head">
              <strong>{$t(item.title)}</strong>
              <b class="mt-num" dir="ltr">{item.num}</b>
            </span>
            <small>{$t(item.desc)}</small>
          </span>
        </button>
      {/each}
    </div>

    <div class="mt-stage-well">
      <div class="mt-phone-bezel">
        <div class="mt-phone">
          <header class="mt-status-bar" dir="ltr">
            <time>{SAMPLE_CLOCK}</time>
            <span class="mt-island" aria-hidden="true"><i></i></span>
            <Glyph name="lock" size={13} />
          </header>

          <div class="mt-screen">
            {#key active}
              <div class="mt-screen-inner ev-enter">
                {#if active === 'autofill'}
                  <div class="mt-card">
                    <p class="mt-url" dir="ltr">
                      <Glyph name="globe" size={13} />
                      <span>{SAMPLE_SITE}</span>
                    </p>
                    <dl class="mt-fields">
                      <div class:populated={filled}>
                        <dt>{$t('commonUsername')}</dt>
                        <dd dir="ltr">{filled ? SAMPLE_USER : SAMPLE_MASK}</dd>
                      </div>
                      <div class:populated={filled}>
                        <dt>{$t('vaultTypeOtp')}</dt>
                        <dd dir="ltr" class="mt-otp-val">
                          <span>{filled ? SAMPLE_OTP : SAMPLE_MASK}</span>
                          {#if filled}
                            <svg
                              class="tp-otp"
                              viewBox="0 0 16 16"
                              aria-hidden="true"
                            >
                              <circle cx="8" cy="8" r="6" />
                              <circle
                                class="run"
                                cx="8"
                                cy="8"
                                r="6"
                                pathLength="1"
                              />
                            </svg>
                          {/if}
                        </dd>
                      </div>
                    </dl>
                  </div>

                  <div class="mt-sheet" class:done={filled}>
                    <span class="mt-sheet-grabber" aria-hidden="true"></span>
                    <div class="mt-bio-header">
                      <span class="mt-bio-orb" class:done={filled}>
                        <Glyph
                          name={filled ? 'check' : 'fingerprint'}
                          size={18}
                        />
                      </span>
                      <strong>{$t('mobileAutofillPrompt')}</strong>
                    </div>
                    <button
                      type="button"
                      class="button primary mt-action"
                      aria-pressed={filled}
                      onclick={() => (filled = !filled)}
                    >
                      <Glyph name={filled ? 'check' : 'key'} size={16} />
                      <span>
                        {filled
                          ? $t('mobileAutofillDone')
                          : $t('mobileAutofillTap')}
                      </span>
                    </button>
                  </div>
                {:else if active === 'nearby'}
                  <div class="mt-radar-card">
                    <div
                      class="mt-radar-rings"
                      class:beaming={beamed}
                      aria-hidden="true"
                    >
                      <i></i><i></i>
                      <span class="mt-radar-core">
                        <Glyph
                          name={beamed ? 'check' : 'laptop'}
                          size={20}
                        />
                      </span>
                    </div>
                    <strong class="mt-radar-peer"
                      >{$t('mobileNearbyPeer')}</strong
                    >
                    <span class="tp-chip">
                      <Glyph name="lock" size={12} />
                      <span>{$t('tourPostQuantum')}</span>
                    </span>
                  </div>

                  <div class="mt-sheet" class:done={beamed}>
                    <button
                      type="button"
                      class="button primary mt-action"
                      aria-pressed={beamed}
                      onclick={() => (beamed = !beamed)}
                    >
                      <Glyph
                        name={beamed ? 'check' : 'arrow-up-right'}
                        size={16}
                      />
                      <span>
                        {beamed
                          ? $t('mobileNearbySent')
                          : $t('mobileNearbySend')}
                      </span>
                    </button>
                  </div>
                {:else}
                  <div class="mt-card mt-scan-card">
                    <p class="mt-peer">
                      <Glyph name="shield" size={16} />
                      <strong>{$t('mobilePairHeading')}</strong>
                    </p>
                    <div class="mt-viewfinder" class:locked={paired}>
                      <span class="mt-vf-beam" aria-hidden="true"></span>
                      <code class="mt-pair-code" dir="ltr"
                        >{SAMPLE_DEVICE_CODE}</code
                      >
                    </div>
                  </div>

                  <div class="mt-sheet" class:done={paired}>
                    <button
                      type="button"
                      class="button primary mt-action"
                      aria-pressed={paired}
                      onclick={() => (paired = !paired)}
                    >
                      <Glyph name="check" size={16} />
                      <span>
                        {paired
                          ? $t('mobilePairGranted')
                          : $t('mobilePairGrant')}
                      </span>
                    </button>
                  </div>
                {/if}
              </div>
            {/key}
          </div>

          <span class="mt-home-bar" aria-hidden="true"></span>
        </div>
      </div>
    </div>
  </div>
  <figcaption class="mt-caption">
    <small>{$t('commonInteractive')}</small>
  </figcaption>
</figure>
