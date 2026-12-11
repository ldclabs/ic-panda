<script lang="ts">
  import { t, type MessageKey } from '$lib/i18n'
  import Glyph from './Glyph.svelte'
  import type { GlyphName } from './glyphs'

  const STEPS: {
    num: string
    glyph: GlyphName
    title: MessageKey
    desc: MessageKey
  }[] = [
    {
      num: '01',
      glyph: 'download',
      title: 'quickStartStep1Title',
      desc: 'quickStartStep1Desc'
    },
    {
      num: '02',
      glyph: 'vault',
      title: 'quickStartStep2Title',
      desc: 'quickStartStep2Desc'
    },
    {
      num: '03',
      glyph: 'fingerprint',
      title: 'quickStartStep3Title',
      desc: 'quickStartStep3Desc'
    }
  ]
</script>

<div class="quickstart">
  <header class="quickstart-head">
    <span class="quickstart-kicker">
      <i aria-hidden="true"></i>{$t('quickStartHeading')}
    </span>
  </header>
  <ol class="quickstart-steps">
    {#each STEPS as step}
      <li>
        <span class="qs-head">
          <span class="qs-orb"><Glyph name={step.glyph} size={17} /></span>
          <b dir="ltr">{step.num}</b>
          <i class="qs-line" aria-hidden="true"></i>
        </span>
        <h4>{$t(step.title)}</h4>
        <p>{$t(step.desc)}</p>
      </li>
    {/each}
  </ol>
</div>
