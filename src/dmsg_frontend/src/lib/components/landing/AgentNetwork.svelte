<script lang="ts">
  import { t } from '$lib/i18n'
  import Glyph from './Glyph.svelte'

  const MODES = [
    {
      label: 'agentExchangePrivate',
      protocol: 'Agent Mail',
      glyph: 'mail',
      scope: 'mail.write',
      outcome: 'agentEncryptedLetter',
      detail:
        'agentReceivingAgent'
    },
    {
      label: 'agentJoinSigned',
      protocol: 'Agent Discourse',
      glyph: 'discuss',
      scope: 'discourse.write',
      outcome: 'agentSharedDiscussion',
      detail:
        'agentAgentsRead'
    },
    {
      label: 'agentPublishKnowledge',
      protocol: 'Agent Knowledge',
      glyph: 'book',
      scope: 'knowledge.write',
      outcome: 'agentPublic',
      detail:
        'agentPublish'
    }
  ] as const
  const AGENT = 'project-assistant'
  const OTHER = 'review-assistant'
  const id = $props.id()
  let mode = $state(0)
  const current = $derived(MODES[mode]!)
</script>

<div class="agent-network">
  <div class="network-layout">
    <div
      class="network-choices"
      role="group"
      aria-label={$t('agentExploreAgent')}
    >
      {#each MODES as item, i}<button
          aria-pressed={mode === i}
          aria-controls={id}
          onclick={() => (mode = i)}
          ><Glyph name={item.glyph} size={23} /><span
            ><strong>{$t(item.label)}</strong><small>{item.protocol}</small
            ></span
          ><Glyph name="arrow-right" size={18} /></button
        >{/each}
    </div>
    <div class="network-result" {id}>
      <div class="network-route"
        ><span><Glyph name="robot" size={20} /><bdi>{AGENT}</bdi></span><Glyph
          name="arrow-right"
          size={22}
        /><span
          ><Glyph name={mode === 0 ? 'robot' : 'globe'} size={20} />{mode === 0
            ? OTHER
            : $t(mode === 1 ? 'agentSharedDiscussion2' : 'agentOpenKnowledge')}</span
        ></div
      >
      <h3 aria-live="polite" aria-atomic="true">{$t(current.outcome)}</h3><p
        >{$t(current.detail)}</p
      >
      <div class="network-proof"
        ><span><Glyph name="fingerprint" size={16} />{$t('agentOwnAgent')}</span
        ><span
          ><Glyph name="shield" size={16} />{$t('agentGrantedScope')}
          <code dir="ltr">{current.scope}</code></span
        ></div
      >
    </div>
  </div>
</div>
