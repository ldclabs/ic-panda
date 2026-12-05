<script lang="ts">
  import { onMount } from 'svelte'
  import { t, type MessageKey } from '$lib/i18n'
  import Glyph from './Glyph.svelte'

  const STEPS = [
    { title: 'storyEncryptBrief', icon: 'lock' },
    { title: 'storyInviteCollaborator', icon: 'members' },
    { title: 'storyGrantScoped', icon: 'robot' },
    { title: 'storyCoordinateOver', icon: 'mail' },
    { title: 'storyInspectApprove', icon: 'pen' }
  ] as const
  const ACTIONS: MessageKey[] = [
    'storyInvite',
    'storySetAgent',
    'storySendEncrypted',
    'storyReviewSignature'
  ]
  const DESCRIPTIONS: MessageKey[] = [
    'storySaveProject',
    'storyShareBrief',
    'storyProjectAssistant',
    'storyAgentExchanges',
    'storyReviewExact'
  ]
  const id = $props.id()
  const AGENT = 'project-assistant'
  const TEAMMATE = 'Mei'
  const OTHER = 'review-assistant'
  const FILE = 'project-brief.md'
  const NOTES = 'review-notes.md'
  let step = $state(0)
  let playing = $state(false)
  let decision = $state<'' | 'approved' | 'rejected'>('')

  function go(next: number) {
    playing = false
    step = next
    decision = ''
  }

  function play() {
    if (step === STEPS.length - 1) {
      step = 0
      decision = ''
    }
    playing = true
  }

  $effect(() => {
    if (!playing || step === STEPS.length - 1) return
    const timer = setTimeout(() => {
      step++
      if (step === STEPS.length - 1) playing = false
    }, 4500)
    return () => clearTimeout(timer)
  })

  onMount(() => {
    const pause = () => {
      if (document.hidden) playing = false
    }
    document.addEventListener('visibilitychange', pause)
    return () => document.removeEventListener('visibilitychange', pause)
  })
</script>

<div
  class="collab-story"
  role="group"
  aria-label={$t('storySeeFull')}
>
  <header class="story-header">
    <button
      type="button"
      class="chip-btn"
      onclick={() => (playing ? (playing = false) : play())}
      ><Glyph name={playing ? 'pause' : 'play'} size={16} />{playing
        ? $t('storyPauseDemo')
        : $t('storyStartDemo')}</button
    >
  </header>
  <ol class="story-steps" aria-label={$t('storyProjectSteps')}>
    {#each STEPS as item, i}
      <li
        ><button
          type="button"
          class:current={step === i}
          class:playing
          aria-pressed={step === i}
          aria-controls="{id}-scene"
          onclick={() => go(i)}
          ><span>{String(i + 1).padStart(2, '0')}</span>{$t(
            item.title
          )}{#if playing && step === i}<i
              class="story-progress"
              aria-hidden="true"
            ></i>{/if}</button
        ></li
      >
    {/each}
  </ol>
  <div class="story-scene" id="{id}-scene">
    {#key step}
      <div class="story-context">
        <span class="story-symbol"
          ><Glyph name={STEPS[step]!.icon} size={26} /></span
        >
        <h3>{$t(STEPS[step]!.title)}</h3>
        <p>{$t(DESCRIPTIONS[step]!)}</p>
        <div class="story-participants"
          ><span
            ><Glyph name="members" size={16} />{$t('heroYou')}{step > 0
              ? ' + ' + TEAMMATE
              : ''}</span
          >{#if step > 1}<span class="agent"
              ><Glyph name="robot" size={16} />{AGENT}</span
            >{/if}</div
        >
      </div>
    {/key}
    <div class="story-work">
      <div class="work-bar"
        ><span
          ><Glyph name={step < 2 ? 'lock' : 'robot'} size={16} />{step < 2
            ? $t('storyPrivateProject')
            : $t('storyProjectWorkspace')}</span
        ><span class="work-badge"
          >{$t(
            step === 0
              ? 'storyOnlyYou'
              : step === 1
                ? 'storyEncryptedChannel'
                : step === 2
                  ? 'storyScopedAccess'
                  : step === 3
                    ? 'storyEncryptedAgent'
                    : 'storyYourDecision'
          )}</span
        ></div
      >
      {#key step}
        <div class="story-body">
          {#if step === 0}
            <div class="story-document"
              ><span class="document-name"
                ><Glyph name="file" size={18} />{FILE}</span
              ><h4>{$t('storyProjectReady')}</h4><p
                >{$t(
                  'storyReviewBrief'
                )}</p
              ><ul class="document-checks"
                ><li
                  ><Glyph name="check" size={16} />{$t(
                    'storyBriefSaved'
                  )}</li
                ><li
                  ><Glyph name="lock" size={16} />{$t(
                    'storyNoCollaborators'
                  )}</li
                ></ul
              ></div
            >
          {:else if step === 1}
            <div class="story-conversation"
              ><p class="message-from"
                >{$t('heroYou')}<small>{$t('storyEncryptedChannel')}</small></p
              ><p class="message-text"
                >{$t('storyBriefReview')}</p
              ><span class="file-pill"
                ><Glyph name="file" size={16} />{FILE}</span
              ><p class="message-from"
                >{TEAMMATE}<small>{$t('storyInvitation')}</small></p
              ><p class="message-text"
                >{$t('storyIM')}</p
              ></div
            >
          {:else if step === 2}
            <div class="story-conversation"
              ><p class="message-from"
                ><Glyph name="robot" size={17} />{AGENT}<small
                  >{$t('agentOwnAgent')}</small
                ></p
              ><div class="grant-chips"
                ><span
                  ><Glyph name="folder" size={14} />{$t('storyProjectFolder')}</span
                ><span
                  ><Glyph name="chat" size={14} />{$t('storyProjectChannel')}</span
                ></div
              ><p class="message-text"
                >{$t(
                  'storyIPrepared'
                )}</p
              ><span class="file-pill"
                ><Glyph name="file" size={16} />{NOTES}<b>{$t('storyDraftReady')}</b
                ></span
              ></div
            >
          {:else if step === 3}
            <div class="story-conversation"
              ><p class="message-from"
                ><Glyph name="robot" size={17} />{AGENT}<Glyph
                  name="arrow-right"
                  size={16}
                />{OTHER}</p
              ><p class="message-text"
                >{$t('storyReviewNotes')}</p
              ><p class="message-from"
                ><Glyph name="robot" size={17} />{OTHER}<small>{TEAMMATE}</small
                ></p
              ><p class="message-text"
                >{$t(
                  'storyReviewComplete'
                )}</p
              ><p class="work-foot"
                ><Glyph name="lock" size={16} />{$t(
                  'storyAgentMail'
                )}</p
              ></div
            >
          {:else}
            <div class="story-document"
              ><span class="document-name"
                ><Glyph name="pen" size={18} />{$t('storyProjectStatement')}</span
              ><h4
                >{$t(
                  'storyProjectBrief'
                )}</h4
              ><p
                >{$t(
                  'storyRequestedProject'
                )}</p
              ><div class="story-decision" role="status">
                {#if decision}<p class:refused={decision === 'rejected'}
                    ><Glyph
                      name={decision === 'approved' ? 'check' : 'close'}
                      size={20}
                    />{$t(
                      decision === 'approved'
                        ? 'storyApprovedExample'
                        : 'storyRejectedExample'
                    )}</p
                  >{:else}<button
                    class="button secondary"
                    onclick={() => (decision = 'rejected')}
                    >{$t('storyRejectExample')}</button
                  ><button
                    class="button primary"
                    onclick={() => (decision = 'approved')}
                    >{$t('storyApproveExample')}</button
                  >{/if}
              </div></div
            >
          {/if}
        </div>
      {/key}
    </div>
  </div>
  <footer class="story-footer"
    ><p aria-live="polite" aria-atomic="true"
      >{$t('storyStepOf', {
        current: step + 1,
        total: STEPS.length
      })} · {$t(STEPS[step]!.title)}</p
    ><div
      >{#if step > 0}<button class="text-link" onclick={() => go(step - 1)}
          >{$t('storyPreviousStep')}</button
        >{/if}{#if step < STEPS.length - 1}<button
          class="chip-btn"
          onclick={() => go(step + 1)}
          >{$t(ACTIONS[step]!)}<Glyph name="arrow-right" size={16} /></button
        >{:else}<button class="chip-btn" onclick={() => go(0)}
          ><Glyph name="refresh" size={16} />{$t('storyStartOver')}</button
        >{/if}</div
    ></footer
  >
</div>
