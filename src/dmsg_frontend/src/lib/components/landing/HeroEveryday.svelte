<script lang="ts">
  import { onMount } from 'svelte'
  import { locale, localeDir, t, type MessageKey } from '$lib/i18n'
  import Glyph from './Glyph.svelte'
  import { glyphs, type GlyphName } from './glyphs'
  import { MARK } from './hero-art.js'

  type Scene = 'share' | 'vault' | 'mail' | 'ai'
  type RequestItem = {
    kind: MessageKey
    via: string
    title: MessageKey
    effect: MessageKey
    approved: MessageKey
    rejected: MessageKey
  }
  type StageNode = {
    glyph: GlyphName
    title: string
    sub: string
    tone?: 'default' | 'ink' | 'amber' | 'dashed'
  }

  const SCENES: { id: Scene; glyph: GlyphName; label: MessageKey }[] = [
    { id: 'share', glyph: 'link', label: 'navShare' },
    { id: 'vault', glyph: 'vault', label: 'commonVault' },
    { id: 'mail', glyph: 'mail', label: 'commonEmail' },
    { id: 'ai', glyph: 'robot', label: 'navAiGuard' }
  ]

  const REQUESTS: RequestItem[] = [
    {
      kind: 'commonSignature',
      via: 'agent:project-assistant',
      title: 'heroSignStatement',
      effect: 'heroApprovingGenerates',
      approved: 'heroApprovedExample',
      rejected: 'commonRejectedNothing'
    },
    {
      kind: 'duoApproval',
      via: 'cli',
      title: 'connectSignFile',
      effect: 'heroApprovingGenerates',
      approved: 'duoApprovedSignature',
      rejected: 'commonRejectedNothing'
    }
  ]

  const SAMPLE_OTP = '482 913'
  const SAMPLE_HIDDEN = '••••••••'
  const SAMPLE_CIPHER_SHORT = '0x9f3a…d804'
  const SAMPLE_ALG = 'X-Wing · AES-256'
  const SAMPLE_PHONES = 'iOS · Android'
  const SAMPLE_DESKTOPS = 'Mac · Windows'
  const SAMPLE_MCP_TOOL = 'dmsg_vault_read'
  const SAMPLE_MAIL = 'ada@dmsg.net'
  const SAMPLE_AGENT = 'Claude · MCP'
  const SAMPLE_AGENT_SUB = 'Agent ID'
  const SAMPLE_DELAY_TAG = '1.2s'
  const SAMPLE_FILE_META = '1.4 MiB · PDF'
  const APPROVE_DELAY = 1200

  // Center SVG Gatehouse conduit coordinates (viewBox 220 x 184)
  const ROUTE_LEFT_TOP = 'M 4 46 C 46 46, 56 92, 92 92'
  const ROUTE_LEFT_BOT = 'M 4 138 C 46 138, 56 92, 92 92'
  const ROUTE_RIGHT_TOP = 'M 118 92 C 160 92, 174 46, 216 46'
  const ROUTE_RIGHT_BOT = 'M 118 92 C 160 92, 174 138, 216 138'

  const id = $props.id()
  const prefix = `ev-${id}`.replace(/[^a-zA-Z0-9-]/g, '')
  let root: HTMLElement
  let svgEl = $state<SVGSVGElement>()
  let tabButtons: (HTMLButtonElement | undefined)[] = $state([])

  let scene = $state<Scene>('share')
  let vertical = $state(false)
  let enabled = $state(true)
  let visible = $state(false)
  let foreground = $state(true)
  let reduced = $state(true)

  let autofilled = $state(false)
  let pulseActive = $state(false)
  let requestIdx = $state(0)
  let ready = $state(false)
  let outcome = $state<{ text: MessageKey; tone: 'ok' | 'no' } | null>(null)
  let readyTimer: ReturnType<typeof setTimeout> | undefined
  let nextTimer: ReturnType<typeof setTimeout> | undefined
  let pulseTimer: ReturnType<typeof setTimeout> | undefined

  const PKT1_OFF = { x: 4, y: 46, on: false, amber: false } as const
  const PKT2_OFF = { x: 118, y: 92, on: false, amber: false } as const

  let pkt1 = $state.raw<{ x: number; y: number; on: boolean; amber: boolean }>(
    PKT1_OFF
  )
  let pkt2 = $state.raw<{ x: number; y: number; on: boolean; amber: boolean }>(
    PKT2_OFF
  )

  const currentRequest = $derived(REQUESTS[requestIdx % REQUESTS.length]!)
  const playing = $derived(
    enabled && visible && foreground && !reduced && !vertical
  )
  const usesBothInputs = $derived(scene === 'mail' || scene === 'vault')

  const leftNodes = $derived.by<StageNode[]>(() => {
    if (scene === 'mail') {
      return [
        { glyph: 'mail', title: SAMPLE_MAIL, sub: $t('commonEmail') },
        { glyph: 'key', title: 'ICP', sub: $t('landingPublicKey') }
      ]
    }
    if (scene === 'vault') {
      return [
        {
          glyph: 'fingerprint',
          title: SAMPLE_PHONES,
          sub: $t('roleVaultTitle')
        },
        { glyph: 'laptop', title: SAMPLE_DESKTOPS, sub: $t('commonVault') }
      ]
    }
    if (scene === 'share') {
      return [
        {
          glyph: 'lock',
          title: $t('heroYourDevice'),
          sub: $t('stageShareLocalEncrypt')
        },
        {
          glyph: 'time',
          title: $t('sandboxLimit24h'),
          sub: $t('sandboxLimitOneOpen'),
          tone: 'dashed'
        }
      ]
    }
    return [
      {
        glyph: 'eye',
        title: SAMPLE_MCP_TOOL,
        sub: SAMPLE_HIDDEN,
        tone: 'dashed'
      },
      {
        glyph: 'robot',
        title: SAMPLE_AGENT,
        sub: SAMPLE_AGENT_SUB,
        tone: 'ink'
      }
    ]
  })

  const rightNodes = $derived.by<StageNode[]>(() => {
    if (scene === 'mail') {
      return [
        {
          glyph: 'cloud',
          title: $t('sandboxViewServer'),
          sub: $t('cipherCiphertext')
        },
        { glyph: 'lock', title: $t('commonInbox'), sub: $t('tourPostQuantum') }
      ]
    }
    if (scene === 'vault') {
      return [
        { glyph: 'key', title: SAMPLE_OTP, sub: $t('vaultTypeOtp') },
        {
          glyph: 'cloud',
          title: SAMPLE_CIPHER_SHORT,
          sub: SAMPLE_ALG,
          tone: 'dashed'
        }
      ]
    }
    if (scene === 'share') {
      return [
        {
          glyph: 'cloud',
          title: $t('sandboxViewServer'),
          sub: $t('cipherCiphertext'),
          tone: 'dashed'
        },
        {
          glyph: 'globe',
          title: $t('sandboxViewDecrypted'),
          sub: $t('shareNoAccount'),
          tone: 'amber'
        }
      ]
    }
    return [
      { glyph: 'shield', title: SAMPLE_HIDDEN, sub: $t('vaultTypeHidden') },
      {
        glyph: outcome?.tone === 'ok' ? 'check' : 'lock',
        title: $t('duoApproval'),
        sub: SAMPLE_DELAY_TAG,
        tone: outcome ? 'default' : 'amber'
      }
    ]
  })

  function triggerPulse() {
    clearTimeout(pulseTimer)
    pulseActive = true
    pulseTimer = setTimeout(() => {
      pulseActive = false
    }, 680)
  }

  function armApproval() {
    clearTimeout(readyTimer)
    ready = reduced
    if (!reduced) {
      readyTimer = setTimeout(() => {
        ready = true
      }, APPROVE_DELAY)
    }
  }

  function selectScene(next: Scene, focusIdx?: number) {
    scene = next
    triggerPulse()
    if (next === 'ai' && !outcome) armApproval()
    else clearTimeout(readyTimer)
    if (focusIdx !== undefined) tabButtons[focusIdx]?.focus()
  }

  function onTabKeydown(event: KeyboardEvent, index: number) {
    const rtl = localeDir($locale) === 'rtl'
    const nextKey = vertical ? 'ArrowDown' : rtl ? 'ArrowLeft' : 'ArrowRight'
    const prevKey = vertical ? 'ArrowUp' : rtl ? 'ArrowRight' : 'ArrowLeft'
    let target = -1
    if (event.key === nextKey) target = (index + 1) % SCENES.length
    else if (event.key === prevKey)
      target = (index - 1 + SCENES.length) % SCENES.length
    else if (event.key === 'Home') target = 0
    else if (event.key === 'End') target = SCENES.length - 1
    if (target >= 0) {
      event.preventDefault()
      selectScene(SCENES[target]!.id, target)
    }
  }

  function decide(choice: 'approve' | 'reject') {
    clearTimeout(readyTimer)
    clearTimeout(nextTimer)
    triggerPulse()
    const req = currentRequest
    outcome = {
      text: choice === 'approve' ? req.approved : req.rejected,
      tone: choice === 'approve' ? 'ok' : 'no'
    }
    nextTimer = setTimeout(() => {
      outcome = null
      requestIdx = (requestIdx + 1) % REQUESTS.length
      if (scene === 'ai') armApproval()
    }, 2200)
  }

  function toggleAutofill() {
    autofilled = !autofilled
    triggerPulse()
  }

  $effect(() => {
    if (!playing || !svgEl) {
      pkt1 = PKT1_OFF
      pkt2 = PKT2_OFF
      return
    }
    const activeScene = scene
    let raf = 0
    const start = performance.now()

    const sample = (pathId: string, tVal: number, reverse = false) => {
      const el = svgEl?.querySelector<SVGPathElement>(`#${pathId}`)
      if (!el || typeof el.getTotalLength !== 'function')
        return { x: 93, y: 92 }
      const len = el.getTotalLength()
      const p = reverse ? 1 - tVal : tVal
      const pt = el.getPointAtLength(Math.max(0, Math.min(1, p)) * len)
      return { x: pt.x, y: pt.y }
    }

    const ease = (p: number) =>
      p < 0.5 ? 2 * p * p : 1 - Math.pow(-2 * p + 2, 2) / 2

    const loop = (now: number) => {
      const cycle = ((now - start) % 3200) / 3200
      if (activeScene === 'vault' || activeScene === 'mail') {
        if (cycle < 0.45) {
          const p = ease(cycle / 0.45)
          const pt = sample(`${prefix}-lt`, p)
          pkt1 = { x: pt.x, y: pt.y, on: true, amber: false }
          const ptB = sample(`${prefix}-lb`, p)
          pkt2 = { x: ptB.x, y: ptB.y, on: true, amber: false }
        } else if (cycle < 0.9) {
          const p = ease((cycle - 0.45) / 0.45)
          const pt = sample(`${prefix}-rt`, p)
          pkt1 = { x: pt.x, y: pt.y, on: true, amber: false }
          const ptB = sample(`${prefix}-rb`, p)
          pkt2 = { x: ptB.x, y: ptB.y, on: true, amber: false }
        } else {
          pkt1 = PKT1_OFF
          pkt2 = PKT2_OFF
        }
      } else if (activeScene === 'share') {
        if (cycle < 0.42) {
          const p = ease(cycle / 0.42)
          const pt = sample(`${prefix}-lt`, p)
          pkt1 = { x: pt.x, y: pt.y, on: true, amber: false }
          pkt2 = PKT2_OFF
        } else if (cycle < 0.9) {
          const p = ease((cycle - 0.42) / 0.48)
          const upper = sample(`${prefix}-rt`, p)
          const lower = sample(`${prefix}-rb`, p)
          pkt1 = { x: upper.x, y: upper.y, on: true, amber: false }
          pkt2 = { x: lower.x, y: lower.y, on: true, amber: true }
        } else {
          pkt1 = PKT1_OFF
          pkt2 = PKT2_OFF
        }
      } else {
        if (outcome?.tone === 'ok') {
          const p = ease(Math.min(1, (cycle * 1.8) % 1))
          const pt = sample(`${prefix}-lb`, p, true)
          pkt1 = { x: pt.x, y: pt.y, on: true, amber: false }
          pkt2 = PKT2_OFF
        } else if (cycle < 0.52) {
          const p = ease(cycle / 0.52)
          const pt = sample(`${prefix}-lb`, p)
          pkt1 = { x: pt.x, y: pt.y, on: true, amber: true }
          pkt2 = PKT2_OFF
        } else {
          pkt1 = { x: 93, y: 92, on: true, amber: true }
          pkt2 = PKT2_OFF
        }
      }
      raf = requestAnimationFrame(loop)
    }

    raf = requestAnimationFrame(loop)
    return () => cancelAnimationFrame(raf)
  })

  onMount(() => {
    const narrow =
      typeof matchMedia === 'function' ? matchMedia('(max-width: 760px)') : null
    const syncOrientation = () => {
      vertical = narrow?.matches ?? false
    }
    syncOrientation()
    narrow?.addEventListener('change', syncOrientation)
    const motion =
      typeof matchMedia === 'function'
        ? matchMedia('(prefers-reduced-motion: reduce)')
        : null
    const syncMotion = () => {
      reduced = motion?.matches ?? false
      if (reduced) ready = true
    }
    const syncVis = () => {
      foreground = !document.hidden
    }
    syncMotion()
    syncVis()
    motion?.addEventListener('change', syncMotion)
    document.addEventListener('visibilitychange', syncVis)
    const observer =
      typeof IntersectionObserver === 'function'
        ? new IntersectionObserver(
            ([entry]) => {
              visible = entry?.isIntersecting ?? false
            },
            { threshold: 0.2 }
          )
        : null
    observer?.observe(root)
    return () => {
      narrow?.removeEventListener('change', syncOrientation)
      observer?.disconnect()
      motion?.removeEventListener('change', syncMotion)
      document.removeEventListener('visibilitychange', syncVis)
      clearTimeout(readyTimer)
      clearTimeout(nextTimer)
      clearTimeout(pulseTimer)
    }
  })
</script>

<figure
  class="hero-art hero-everyday"
  bind:this={root}
  aria-label={$t('stageTabsLabel')}
>
  <div class="everyday-frame crop-frame">
    <div
      class="everyday-tabs"
      role="tablist"
      aria-orientation={vertical ? 'vertical' : 'horizontal'}
      aria-label={$t('stageTabsLabel')}
    >
      {#each SCENES as item, idx}
        <button
          bind:this={tabButtons[idx]}
          type="button"
          role="tab"
          id="{id}-tab-{item.id}"
          aria-selected={scene === item.id}
          tabindex={scene === item.id ? 0 : -1}
          onclick={() => selectScene(item.id)}
          onkeydown={(e) => onTabKeydown(e, idx)}
        >
          <span class="ev-tab-icon"><Glyph name={item.glyph} size={15} /></span>
          <span class="ev-tab-label">{$t(item.label)}</span>
        </button>
      {/each}
    </div>

    <!-- Hybrid HTML + SVG Stage: diagram stays LTR in all locales so conduit
         packets always travel from inputs through The Gate to outputs. -->
    <div class="ev-stage-grid" dir="ltr" aria-hidden="true">
      <div class="ev-node-col">
        {#each leftNodes as node}
          <div class="ev-html-node {node.tone ?? 'default'}">
            <span class="ev-html-tile">
              <Glyph name={node.glyph} size={16} />
            </span>
            <span class="ev-html-copy">
              <strong dir="auto">{node.title}</strong>
              <small dir="auto">{node.sub}</small>
            </span>
          </div>
        {/each}
      </div>

      <div class="ev-gate-core">
        <svg
          bind:this={svgEl}
          viewBox="0 0 220 184"
          class="ev-svg"
          direction="ltr"
          focusable="false"
        >
          <defs>
            <mask
              id="{prefix}-gem-cut"
              maskUnits="userSpaceOnUse"
              x="0"
              y="0"
              width="42"
              height="48"
            >
              <rect width="42" height="48" fill="#fff" />
              <path
                d={MARK.gem}
                stroke="#000"
                stroke-width="5"
                stroke-linejoin="round"
              />
            </mask>
          </defs>

          <path
            id="{prefix}-lt"
            d={ROUTE_LEFT_TOP}
            class="ev-route"
            class:active={scene !== 'ai'}
          />
          <path
            id="{prefix}-lb"
            d={ROUTE_LEFT_BOT}
            class="ev-route"
            class:active={usesBothInputs || scene === 'ai'}
            class:amber={scene === 'ai' && outcome?.tone !== 'ok'}
          />
          <path
            id="{prefix}-rt"
            d={ROUTE_RIGHT_TOP}
            class="ev-route dashed"
            class:active={scene !== 'ai'}
          />
          <path
            id="{prefix}-rb"
            d={ROUTE_RIGHT_BOT}
            class="ev-route"
            class:active={scene !== 'ai'}
            class:amber={scene === 'share'}
          />

          <g transform="translate(63 32) scale(2.5)">
            <g mask="url(#{prefix}-gem-cut)" class="ev-gate-body">
              <path d={MARK.post} />
              <path d={MARK.dome} />
            </g>
            <path d={MARK.gem} class="ev-gate-gem" />
          </g>

          <circle
            cx="93"
            cy="92"
            r="27"
            class="ev-gem-halo"
            class:on={scene === 'ai' && !outcome}
          />
          <circle
            cx="93"
            cy="92"
            r="20"
            class="ev-gem-burst"
            class:burst={pulseActive}
          />

          <g
            transform="translate(124 52)"
            class="ev-dome-room"
            class:lit={scene === 'vault'}
          >
            <rect width="24" height="24" rx="6" />
            <path transform="translate(4 4) scale(0.66)" d={glyphs.vault} />
          </g>
          <g
            transform="translate(133 80)"
            class="ev-dome-room"
            class:lit={scene === 'share' || scene === 'mail'}
          >
            <rect width="24" height="24" rx="6" />
            <path
              transform="translate(4 4) scale(0.66)"
              d={scene === 'mail' ? glyphs.mail : glyphs.link}
            />
          </g>
          <g
            transform="translate(124 108)"
            class="ev-dome-room"
            class:lit={scene === 'ai'}
          >
            <rect width="24" height="24" rx="6" />
            <path transform="translate(4 4) scale(0.66)" d={glyphs.pen} />
          </g>

          {#if pkt1.on}
            <g transform="translate({pkt1.x} {pkt1.y})">
              <circle
                r="9.5"
                class={pkt1.amber ? 'ev-pkt-halo amber' : 'ev-pkt-halo'}
              />
              {#if pkt1.amber}
                <path d="M0 -5.2 5.2 0 0 5.2 -5.2 0Z" class="ev-pkt-diamond" />
              {:else}
                <circle r="4" class="ev-pkt-dot" />
              {/if}
            </g>
          {/if}
          {#if pkt2.on}
            <g transform="translate({pkt2.x} {pkt2.y})">
              <circle
                r="9.5"
                class={pkt2.amber ? 'ev-pkt-halo amber' : 'ev-pkt-halo'}
              />
              {#if pkt2.amber}
                <path d="M0 -5.2 5.2 0 0 5.2 -5.2 0Z" class="ev-pkt-diamond" />
              {:else}
                <circle r="4" class="ev-pkt-dot" />
              {/if}
            </g>
          {/if}
        </svg>
      </div>

      <div class="ev-node-col">
        {#each rightNodes as node}
          <div class="ev-html-node {node.tone ?? 'default'}">
            <span class="ev-html-tile">
              <Glyph name={node.glyph} size={16} />
            </span>
            <span class="ev-html-copy">
              <strong dir="auto">{node.title}</strong>
              <small dir="auto">{node.sub}</small>
            </span>
          </div>
        {/each}
      </div>
    </div>

    <div class="everyday-hud">
      {#key scene}
        <div class="ev-hud-inner ev-enter">
          {#if scene === 'vault'}
            <div
              role="tabpanel"
              id="{id}-panel-vault"
              aria-labelledby="{id}-tab-vault"
              class="ev-hud-vault"
            >
              <div class="ev-hud-top">
                <div class="ev-vault-site">
                  <span class="vi-icon"><Glyph name="vault" size={16} /></span>
                  <div>
                    <strong>{$t('duoServerLogin')}</strong>
                    <small>{SAMPLE_PHONES} · {$t('stageVaultReady')}</small>
                  </div>
                </div>
                <div class="ev-vault-fields" dir="ltr">
                  <span class="ev-mask-pill" class:filled={autofilled}>
                    {#if autofilled}<Glyph name="check" size={13} />{/if}
                    <span>{SAMPLE_HIDDEN}</span>
                  </span>
                  <span class="ev-otp">
                    {SAMPLE_OTP}
                    <svg class="tp-otp" viewBox="0 0 16 16" aria-hidden="true">
                      <circle cx="8" cy="8" r="6" />
                      <circle class="run" cx="8" cy="8" r="6" pathLength="1" />
                    </svg>
                  </span>
                </div>
              </div>
              <div class="ev-hud-bottom">
                <a class="text-link" href="#space"
                  >{$t('landingWorkspace')}<Glyph
                    name="arrow-right"
                    size={16}
                  /></a
                >
                <button
                  type="button"
                  class="button primary ev-action-btn"
                  class:done={autofilled}
                  aria-pressed={autofilled}
                  onclick={toggleAutofill}
                >
                  <Glyph
                    name={autofilled ? 'check' : 'fingerprint'}
                    size={16}
                  />
                  <span>
                    {autofilled
                      ? $t('mobileAutofillDone')
                      : $t('stageVaultAutofill')}
                  </span>
                </button>
              </div>
            </div>
          {:else if scene === 'mail'}
            <div
              role="tabpanel"
              id="{id}-panel-mail"
              aria-labelledby="{id}-tab-mail"
              class="ev-hud-mail"
            >
              <div class="ev-file-pill">
                <span class="vi-icon"><Glyph name="mail" size={16} /></span>
                <div>
                  <strong>{$t('tourAuditNotes')}</strong>
                  <small dir="ltr">{SAMPLE_MAIL}</small>
                </div>
              </div>
              <p class="ev-verified"
                ><Glyph name="lock" size={15} />{$t('landingPostQuantumEnd')}</p
              >
              <a class="text-link" href="#mail"
                >{$t('roleMailDesc')}<Glyph name="arrow-right" size={16} /></a
              >
            </div>
          {:else if scene === 'share'}
            <div
              role="tabpanel"
              id="{id}-panel-share"
              aria-labelledby="{id}-tab-share"
              class="ev-hud-share"
            >
              <div class="ev-hud-top">
                <div class="ev-file-pill">
                  <span class="vi-icon"><Glyph name="file" size={16} /></span>
                  <div>
                    <strong>{$t('stageShareFile')}</strong>
                    <small
                      >{$t('sandboxLimit24h')} · {$t(
                        'sandboxLimitOneOpen'
                      )}</small
                    >
                  </div>
                </div>
                <code class="ev-meta-tag" dir="ltr">{SAMPLE_FILE_META}</code>
              </div>
              <a class="text-link ev-verified" href="#collaboration">
                <Glyph name="check" size={15} />
                <span>{$t('stageShareRecipient')}</span>
                <Glyph name="arrow-right" size={16} />
              </a>
            </div>
          {:else}
            <div
              role="tabpanel"
              id="{id}-panel-ai"
              aria-labelledby="{id}-tab-ai"
              class="ev-hud-ai"
            >
              <section
                class="hero-window ev-approval-win"
                class:awaiting={!outcome}
                aria-labelledby="{id}-approval-head"
              >
                <header>
                  <span class="lights" aria-hidden="true"
                    ><i></i><i></i><i></i></span
                  >
                  <p id="{id}-approval-head">{$t('heroApprovalHeader')}</p>
                </header>
                <div class="window-body">
                  {#if !outcome}
                    <div class="window-ticket shown">
                      <p class="ticket-head">
                        <span class="ticket-kind">
                          <i></i>{$t(currentRequest.kind)}
                        </span>
                        <code dir="ltr">{currentRequest.via}</code>
                      </p>
                      <p class="ticket-title">{$t(currentRequest.title)}</p>
                      <p class="ticket-effect">{$t(currentRequest.effect)}</p>
                      <div class="ticket-actions">
                        <button
                          type="button"
                          class="ticket-reject"
                          onclick={() => decide('reject')}
                        >
                          {$t('storyRejectExample')}
                        </button>
                        <button
                          type="button"
                          class="ticket-approve"
                          class:ready
                          aria-disabled={!ready}
                          onclick={() => ready && decide('approve')}
                        >
                          <i aria-hidden="true"></i>
                          <span>{$t('storyApproveExample')}</span>
                        </button>
                      </div>
                    </div>
                  {:else}
                    <p
                      class="window-outcome shown {outcome.tone}"
                      role="status"
                    >
                      <Glyph
                        name={outcome.tone === 'ok' ? 'check' : 'close'}
                        size={20}
                      />
                      <span>{$t(outcome.text)}</span>
                    </p>
                  {/if}
                </div>
              </section>
              <a class="text-link" href="#agents"
                >{$t('landingAiPermissionsLocal')}<Glyph
                  name="arrow-right"
                  size={16}
                /></a
              >
            </div>
          {/if}
        </div>
      {/key}
    </div>
  </div>

  <figcaption>
    <span class="art-caption">
      <i aria-hidden="true"></i>{$t('commonInteractive')}
    </span>
    {#if !reduced && !vertical}
      <button
        type="button"
        class="art-motion"
        aria-label={enabled
          ? $t('heroPauseAnimation')
          : $t('heroPlayAnimation')}
        onclick={() => (enabled = !enabled)}
      >
        <Glyph name={enabled ? 'pause' : 'play'} size={16} />
      </button>
    {/if}
  </figcaption>
</figure>
