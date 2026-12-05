<script lang="ts">
  import { onMount } from 'svelte'
  import { flip } from 'svelte/animate'
  import { fly } from 'svelte/transition'
  import { locale, localeDir, t, type MessageKey } from '$lib/i18n'
  import Glyph from './Glyph.svelte'
  import { glyphs, type GlyphName } from './glyphs'
  import { ASKERS, HOSTS, ROOMS, renderHeroArt } from './hero-art.js'

  // The gatehouse at work, with sample data: traffic passes the gap into the
  // rooms or out to the agent network, and requests stop at the gem until the
  // visitor decides in the approval window. Nothing here approves on its own.
  type Asker = (typeof ASKERS)[number]
  type Room = (typeof ROOMS)[number]
  type Kind = 'signature' | 'signin'
  type Decision = 'approve' | 'reject' | 'expire'
  type Request = {
    kind: Kind
    from: Asker
    via: string
    title: MessageKey
    params?: Record<string, string>
    effect: MessageKey
    approved: MessageKey
    rejected: MessageKey
  }
  type Entry = {
    id: number
    time: string
    glyph: GlyphName
    from?: Asker
    to?: MessageKey | undefined
    note: MessageKey
    tone?: 'ok' | 'no'
  }

  const AGENT = 'project-assistant'
  // A sample origin; example.com is reserved for examples.
  const SITE = 'example.com'
  const NAMES_KEY: Partial<Record<Asker, MessageKey>> = {
    you: 'heroYou',
    website: 'commonWebsite'
  }
  const NAMES_RAW: Partial<Record<Asker, string>> = {
    teammate: 'Mei',
    agent: AGENT
  }
  const HOST_NAMES: MessageKey[] = ['heroAgentMail', 'heroAgentDiscourse', 'heroAgentKnowledge']
  const HOST_GLYPHS: GlyphName[] = ['mail', 'discuss', 'book']
  const KIND_LABEL: Record<Kind, MessageKey> = {
    signature: 'commonSignature',
    signin: 'heroSignIn'
  }
  const REQUESTS: Request[] = [
    {
      kind: 'signature',
      from: 'agent',
      via: `agent:${AGENT}`,
      title: 'heroSignStatement',
      effect: 'heroApprovingGenerates',
      approved: 'heroApprovedExample',
      rejected: 'commonRejectedNothing'
    },
    {
      kind: 'signin',
      from: 'website',
      via: `connect:${SITE}`,
      title: 'tourSignIn',
      params: { site: SITE },
      effect: 'heroApprovingProves',
      approved: 'connectWebsiteReceived',
      rejected: 'heroSiteTold'
    }
  ]
  const EXPIRY = 15000
  const APPROVE_DELAY = 1200

  const id = $props.id()
  const prefix = `hero-${id}`.replace(/[^a-zA-Z0-9-]/g, '')
  let root: HTMLElement
  let stage: HTMLElement
  let enabled = $state(true)
  let visible = $state(false)
  let reduced = $state(true)
  let foreground = $state(true)
  let narrow = $state(false)
  const playing = $derived(enabled && visible && foreground && !reduced)

  let entries = $state<Entry[]>([])
  let request = $state.raw<Request | null>(null)
  let outcome = $state<{ text: MessageKey; tone: 'ok' | 'no' } | null>(null)
  let left = $state(1)
  let ready = $state(false)
  let waiting = $state(false)

  const artwork = $derived(
    renderHeroArt({
      prefix,
      labels: {
        people: $t('heroPeopleAgents'),
        space: $t('heroPrivateSpace'),
        network: $t('heroAgentNetwork'),
        you: $t('heroYou'),
        desktop: $t('heroYourDevice'),
        teammate: $t('heroTeammate'),
        agent: $t('heroYourAgent'),
        website: $t('commonWebsite')
      },
      icons: glyphs,
      rtl: localeDir($locale) === 'rtl',
      narrow,
      live: true
    })
  )
  const seconds = $derived(Math.ceil((left * EXPIRY) / 1000))

  // ——— A clock that runs only while the figure plays ———
  let clock = 0
  let timers: { at: number; run: () => void }[] = []
  let tweens: {
    start: number
    ms: number
    step: (p: number) => void
    stop: (() => boolean) | undefined
    done: () => void
  }[] = []

  function frame(now: number, last: number) {
    clock += last ? Math.min(now - last, 50) : 0
    for (const tween of [...tweens]) {
      const p = Math.min(1, (clock - tween.start) / tween.ms)
      tween.step(p)
      if (p === 1 || tween.stop?.()) {
        tweens.splice(tweens.indexOf(tween), 1)
        tween.done()
      }
    }
    for (const timer of timers.filter((timer) => timer.at <= clock)) {
      timers.splice(timers.indexOf(timer), 1)
      timer.run()
    }
  }

  $effect(() => {
    if (!playing) return
    let last = 0
    let handle = requestAnimationFrame(function loop(now) {
      frame(now, last)
      last = now
      handle = requestAnimationFrame(loop)
    })
    return () => cancelAnimationFrame(handle)
  })

  const wait = (ms: number) =>
    new Promise<void>((run) => timers.push({ at: clock + ms, run }))
  const tween = (ms: number, step: (p: number) => void, stop?: () => boolean) =>
    new Promise<void>((done) =>
      tweens.push({ start: clock, ms, step, stop, done })
    )
  const ease = (p: number) =>
    p < 0.5 ? 4 * p * p * p : 1 - Math.pow(-2 * p + 2, 3) / 2

  // ——— The scene inside {@html} ———
  const find = <T extends Element>(selector: string) =>
    stage.querySelector<T>(selector)!

  function mark(kind: string, value: string, name = 'on') {
    for (const el of stage.querySelectorAll<SVGElement>(`[data-${kind}]`))
      el.classList.toggle(name, el.dataset[kind] === value)
  }

  function clear() {
    for (const kind of ['asker', 'room', 'host']) {
      mark(kind, '')
      mark(kind, '', 'done')
    }
  }

  async function travel(
    route: string,
    layer: 'under' | 'over' | 'request',
    ms: number,
    reverse = false
  ) {
    const path = find<SVGPathElement>(`#${prefix}-${route}`)
    const length = path.getTotalLength()
    const dot = find<SVGGraphicsElement>(
      layer === 'request' ? '.art-request' : `[data-packet="${layer}"]`
    )
    const trail = reverse
      ? null
      : stage.querySelector<SVGPathElement>(`[data-trail="${route}"]`)
    dot.style.opacity = '1'
    if (trail) {
      trail.style.transition = 'none'
      trail.style.opacity = '1'
    }
    await tween(ms, (p) => {
      const e = ease(p)
      const point = path.getPointAtLength(length * (reverse ? 1 - e : e))
      dot.setAttribute('transform', `translate(${point.x} ${point.y})`)
      if (trail) trail.style.strokeDashoffset = String(1 - e)
    })
    dot.style.opacity = '0'
    if (trail) {
      trail.style.transition = ''
      trail.style.opacity = '0'
    }
  }

  function pass() {
    find<SVGCircleElement>('.art-pass').animate(
      [
        { opacity: 0.8, transform: 'scale(1)' },
        { opacity: 0, transform: 'scale(2.1)' }
      ],
      { duration: 700, easing: 'ease-out' }
    )
  }

  let minute = 39
  let serial = 0
  function record(entry: Omit<Entry, 'id' | 'time'>) {
    const time = `09:${String(minute++ % 60).padStart(2, '0')}`
    entries = [{ ...entry, id: serial++, time }, ...entries].slice(0, 3)
  }

  // ——— The story ———
  async function enter(
    from: Asker,
    room: Room,
    note: MessageKey,
    glyph: GlyphName
  ) {
    mark('asker', from)
    await travel(`ask-${ASKERS.indexOf(from)}`, 'under', 1500)
    pass()
    await travel(`room-${ROOMS.indexOf(room)}`, 'over', 600)
    mark('room', room)
    mark('asker', '')
    const roomTo: Record<Room, MessageKey | undefined> = {
      vault: 'commonVault',
      files: 'commonFiles',
      mail: 'commonEmail',
      channels: 'commonChannels',
      agent: undefined
    }
    const to = roomTo[room]
    record({ glyph, from, to, note })
    await wait(1500)
    mark('room', '')
  }

  async function post(host: number) {
    mark('asker', 'agent')
    await travel('ask-2', 'under', 1400)
    pass()
    await travel('room-4', 'over', 500)
    mark('asker', '')
    mark('room', 'agent')
    await wait(500)
    await travel('room-4', 'over', 500, true)
    mark('room', '')
    pass()
    await travel(`host-${host}`, 'under', 1700)
    mark('host', HOSTS[host]!)
    record({
      glyph: HOST_GLYPHS[host]!,
      from: 'agent',
      to: HOST_NAMES[host]!,
      note: 'heroSignedOwn'
    })
    await wait(1600)
    mark('host', '')
  }

  let settle: ((decision: Decision) => void) | null = null
  let readyTimer: ReturnType<typeof setTimeout> | undefined

  function open(next: Request) {
    request = next
    outcome = null
    left = 1
    ready = false
    clearTimeout(readyTimer)
    // As in the approval window: Approve waits a moment after a request appears.
    readyTimer = setTimeout(() => (ready = true), APPROVE_DELAY)
    waiting = true
  }

  function decide(decision: Decision) {
    settle?.(decision)
  }

  async function ask(next: Request) {
    mark('asker', next.from)
    await travel(`ask-${ASKERS.indexOf(next.from)}`, 'request', 1500)
    record({
      glyph: 'time',
      from: next.from,
      to: KIND_LABEL[next.kind],
      note: 'heroWaitingDecision'
    })
    open(next)
    let decided: Decision | null = null
    const decision = await Promise.race([
      new Promise<Decision>(
        (resolve) => (settle = (d) => resolve((decided = d)))
      ),
      tween(
        EXPIRY,
        (p) => setLeft(1 - p),
        () => decided !== null
      ).then(() => decided ?? ('expire' as const))
    ])
    settle = null
    await conclude(next, decision)
  }

  function setLeft(value: number) {
    left = value
    find<SVGCircleElement>('.art-timer').style.strokeDashoffset = String(
      1 - value
    )
  }

  async function conclude(next: Request, decision: Decision) {
    waiting = false
    clearTimeout(readyTimer)
    const text =
      decision === 'approve'
        ? next.approved
        : decision === 'reject'
          ? next.rejected
          : 'heroRequestExpired'
    const tone = decision === 'approve' ? 'ok' : 'no'
    outcome = { text, tone }
    record({ glyph: tone === 'ok' ? 'check' : 'close', note: text, tone })
    if (reduced) return
    mark('asker', '')
    if (decision === 'approve') {
      const index = ASKERS.indexOf(next.from)
      await travel(`ask-${index}`, 'under', 1300, true)
      mark('asker', next.from, 'done')
    }
    await wait(2400)
    clear()
    request = null
    outcome = null
  }

  async function story() {
    // Private keeping first, then chosen access, then a decision; the
    // agent network follows as the wider picture.
    for (let round = 0; ; round++) {
      await enter('you', 'vault', 'heroEncryptedBefore', 'vault')
      await wait(500)
      if (round % 2 === 0) {
        await enter(
          'teammate',
          'mail',
          'heroPostQuantum',
          'mail'
        )
      } else {
        await enter(
          'teammate',
          'channels',
          'heroEndEnd',
          'chat'
        )
      }
      await wait(500)
      await enter('agent', 'files', 'heroAccessSelected', 'folder')
      await wait(700)
      await ask(REQUESTS[round % REQUESTS.length]!)
      await wait(900)
      await post(round % 3)
      await wait(1200)
    }
  }

  // With reduced motion the scene stays still: a request waits, and each
  // decision brings the next one.
  let still = 0
  function stillRequest() {
    const next = REQUESTS[still++ % REQUESTS.length]!
    open(next)
    settle = (decision) => {
      settle = null
      void conclude(next, decision).then(() =>
        setTimeout(() => {
          outcome = null
          if (reduced) stillRequest()
        }, 2400)
      )
    }
  }

  onMount(() => {
    const motion = matchMedia('(prefers-reduced-motion: reduce)')
    const phone = matchMedia('(max-width: 560px)')
    const updateVisibility = () => (foreground = !document.hidden)
    const updateWidth = () => (narrow = phone.matches)
    reduced = motion.matches
    updateVisibility()
    updateWidth()
    document.addEventListener('visibilitychange', updateVisibility)
    phone.addEventListener('change', updateWidth)
    const observer = new IntersectionObserver(
      ([entry]) => (visible = entry?.isIntersecting ?? false)
    )
    observer.observe(root)
    record({
      glyph: 'vault',
      from: 'you',
      to: 'commonVault',
      note: 'heroEncryptedBefore'
    })
    record({
      glyph: 'folder',
      from: 'agent',
      to: 'commonFiles',
      note: 'heroAccessSelected'
    })
    if (reduced) stillRequest()
    else void story()
    return () => {
      observer.disconnect()
      document.removeEventListener('visibilitychange', updateVisibility)
      phone.removeEventListener('change', updateWidth)
      clearTimeout(readyTimer)
      timers = []
      tweens = []
    }
  })
</script>

<figure
  class="hero-art"
  class:playing
  class:waiting
  bind:this={root}
  aria-label={$t(
    'heroTeammateAgent'
  )}
>
  <div class="hero-stage" bind:this={stage}>{@html artwork}</div>
  <div class="hero-console">
    <ol class="hero-log" aria-hidden="true">
      {#each entries as entry (entry.id)}
        <li
          class={entry.tone}
          animate:flip={{ duration: reduced ? 0 : 300 }}
          in:fly={{ y: -10, duration: reduced ? 0 : 320 }}
          ><time>{entry.time}</time><Glyph name={entry.glyph} size={15} /><span
            >{#if entry.from}<b
                ><bdi
                  >{NAMES_KEY[entry.from]
                    ? $t(NAMES_KEY[entry.from]!)
                    : NAMES_RAW[entry.from]}</bdi
                ></b
              >{/if}{#if entry.to}<Glyph name="arrow-right" size={12} /><b
                >{$t(entry.to)}</b
              >{/if}<small>{$t(entry.note)}</small></span
          ></li
        >
      {/each}
    </ol>
    <section class="hero-window" aria-labelledby="{prefix}-window">
      <header
        ><span class="lights" aria-hidden="true"><i></i><i></i><i></i></span><p
          id="{prefix}-window">{$t('heroApprovalHeader')}</p
        ></header
      >
      <!-- Every state shares one cell, so the window keeps its height. -->
      <div class="window-body">
        <div class="window-idle" class:shown={!request}>
          <svg viewBox="0 0 20 20" width="22" height="22" aria-hidden="true"
            ><path d="M10 3 17 10 10 17 3 10Z" /></svg
          >
          <p
            ><strong>{$t('heroNoPending')}</strong><small
              >{$t(
                'heroRequestsAgents'
              )}</small
            ></p
          >
        </div>
        {#each REQUESTS as item}
          {@const shown = item === request && !outcome}
          <div class="window-ticket" class:shown inert={!shown}>
            <p class="ticket-head"
              ><span class="ticket-kind"
                ><i></i>{$t(KIND_LABEL[item.kind])}</span
              ><code dir="ltr">{item.via}</code>{#if !reduced}<time dir="ltr"
                  >0:{String(shown ? seconds : 15).padStart(2, '0')}</time
                >{/if}</p
            >
            <p class="ticket-title">{$t(item.title, item.params)}</p>
            <p class="ticket-effect">{$t(item.effect)}</p>
            {#if !reduced}<span class="ticket-expiry" aria-hidden="true"
                ><i style:transform="scaleX({shown ? left : 1})"></i></span
              >{/if}
            <div class="ticket-actions">
              <button
                type="button"
                class="ticket-reject"
                onclick={() => decide('reject')}
                >{$t('storyRejectExample')}</button
              >
              <button
                type="button"
                class="ticket-approve"
                class:ready
                aria-disabled={!ready}
                onclick={() => ready && decide('approve')}
                ><i aria-hidden="true"></i><span
                  >{$t('storyApproveExample')}</span
                ></button
              >
            </div>
          </div>
        {/each}
        <p
          class="window-outcome {outcome?.tone ?? ''}"
          class:shown={!!outcome}
          role="status"
        >
          {#if outcome}<Glyph
              name={outcome.tone === 'ok' ? 'check' : 'close'}
              size={20}
            /><span>{$t(outcome.text)}</span>{/if}
        </p>
      </div>
    </section>
  </div>
  <figcaption>
    <span class="art-caption"
      ><i aria-hidden="true"></i>{$t(
        'commonInteractive'
      )}</span
    >
    {#if !reduced}
      <button
        type="button"
        class="art-motion"
        aria-label={enabled ? $t('heroPauseAnimation') : $t('heroPlayAnimation')}
        onclick={() => (enabled = !enabled)}
        ><Glyph name={enabled ? 'pause' : 'play'} size={16} /></button
      >
    {/if}
  </figcaption>
</figure>
