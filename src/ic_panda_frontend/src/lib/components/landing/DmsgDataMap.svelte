<script lang="ts">
  import { t } from '$lib/i18n'
  import { DMSG_CRYPTO, DMSG_SAMPLE, LINKS, SNS_ROOT } from '$lib/site'
  import { inView } from '$lib/ui/in-view'
  import { onDestroy } from 'svelte'
  import LinkOut from './LinkOut.svelte'

  const HEX = '0123456789abcdef'
  /** Matches the packet's trip along the rail in the styles below. */
  const TRIP = 1000
  const SETTLE = 700

  let ciphertext: string = $state(DMSG_SAMPLE.ciphertext)
  let frame = 0

  /** Nothing in the cloud until the packet arrives; then it settles digit by digit. */
  function seal() {
    if (
      typeof window === 'undefined' ||
      typeof window.matchMedia !== 'function' ||
      window.matchMedia('(prefers-reduced-motion: reduce)').matches
    ) {
      return
    }
    const hasRail = window.matchMedia('(min-width: 768px)').matches
    const arrival = performance.now() + (hasRail ? TRIP : 0)
    const step = (now: number) => {
      const done = (now - arrival) / SETTLE
      const settled = done * DMSG_SAMPLE.ciphertext.length
      ciphertext = Array.from(DMSG_SAMPLE.ciphertext, (ch, i) => {
        if (ch === ' ' || i < settled) return ch
        return done < 0 ? '·' : HEX[Math.floor(Math.random() * HEX.length)]
      }).join('')
      if (done < 1) frame = requestAnimationFrame(step)
    }
    frame = requestAnimationFrame(step)
  }

  onDestroy(() => cancelAnimationFrame(frame))
</script>

<!--
  Who holds what: readable content on the device, ciphertext in the cloud, and
  the account rules on the Internet Computer.
-->
<figure
  class="draws bg-paper/60 border-ink/10 border-t p-6 md:p-10"
  aria-label={$t('What your device, the cloud and the blockchain each hold')}
  use:inView={seal}
>
  <figcaption class="eyebrow">{$t('fig.02 — where your data lives')}</figcaption
  >

  <ol class="map mt-8">
    <li>
      <span class="node node-solid" aria-hidden="true"></span>
      <div>
        <h4 class="font-mono text-sm font-semibold">{$t('Your device')}</h4>
        <p class="text-ink-70 mt-2 text-sm leading-relaxed text-pretty">
          {$t('Holds your keys and readable content. Encrypts before upload.')}
        </p>
      </div>
      <p class="sample bg-white" dir="ltr" aria-hidden="true"
        >{DMSG_SAMPLE.file}</p
      >
    </li>
    <li>
      <span class="node" aria-hidden="true"></span>
      <div>
        <h4 class="font-mono text-sm font-semibold">{$t('Cloud')}</h4>
        <p class="text-ink-70 mt-2 text-sm leading-relaxed text-pretty">
          {$t('Stores ciphertext and handles delivery.')}
        </p>
      </div>
      <p class="sample hatched" dir="ltr" aria-hidden="true">{ciphertext}</p>
    </li>
    <li>
      <span class="node node-chain" aria-hidden="true"></span>
      <div>
        <h4 class="font-mono text-sm font-semibold">Internet Computer</h4>
        <p class="text-ink-70 mt-2 text-sm leading-relaxed text-pretty">
          {$t(
            'Records the devices and public keys of each account. Code upgrades need a public ICPanda DAO vote.'
          )}
        </p>
      </div>
      <p title={SNS_ROOT}>
        <LinkOut href={LINKS.snsDashboard} label={$t('Verify on-chain')} />
      </p>
    </li>
    <li class="rail" aria-hidden="true">
      <span class="draw-x bg-ink/30 block h-px"></span>
      <span class="packet"></span>
    </li>
  </ol>

  <p class="text-ink-70 mt-8 font-mono text-xs leading-relaxed">
    <bdi dir="ltr">{DMSG_CRYPTO}</bdi>
  </p>
</figure>

<style>
  .map {
    position: relative;
    isolation: isolate;
    display: grid;
    gap: 28px;
  }

  .map > li:not(.rail) {
    position: relative;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 16px;
    min-width: 0;
    padding-inline-start: 26px;
  }

  /* Samples line up under descriptions of different lengths. */
  .map > li > :global(:last-child) {
    margin-top: auto;
  }

  .node {
    position: absolute;
    top: 5px;
    inset-inline-start: 0;
    width: 11px;
    height: 11px;
    border: 1px solid var(--ink);
    border-radius: 50%;
    background: var(--surface);
  }

  .node-solid {
    background: var(--ink);
  }

  .node-chain {
    border-color: var(--panda);
    border-radius: 2px;
    background: var(--panda);
    rotate: 45deg;
  }

  .sample {
    max-width: 100%;
    padding: 6px 10px;
    border: 1px solid rgb(11 11 11 / 18%);
    border-radius: 6px;
    font:
      500 12px/1.5 'IBM Plex Mono',
      ui-monospace,
      monospace;
    font-variant-numeric: tabular-nums;
  }

  .hatched {
    background: repeating-linear-gradient(
      45deg,
      rgb(11 11 11 / 7%) 0 1px,
      transparent 1px 5px
    );
  }

  .rail {
    display: none;
  }

  /* Side by side, the three sit on one rail and the packet runs along it. */
  @media (min-width: 768px) {
    .map {
      grid-template-columns: repeat(3, minmax(0, 1fr));
      gap: 32px;
      padding-top: 34px;
    }

    .map > li:not(.rail) {
      padding-inline-start: 0;
    }

    .node {
      top: -34px;
    }

    .rail {
      position: absolute;
      top: 5px;
      display: block;
      inset-inline: 0 calc((100% - 64px) / 3 - 11px);
      z-index: -1;
    }

    .packet {
      position: absolute;
      top: -3px;
      inset-inline-start: 0;
      --trip: 100%;

      width: 50%;
      opacity: 0;
    }

    :global(html[dir='rtl']) .packet {
      --trip: -100%;
    }

    .packet::before {
      content: '';
      display: block;
      width: 14px;
      height: 7px;
      border-radius: 2px;
      background: var(--panda);
    }

    @media (prefers-reduced-motion: no-preference) {
      :global(.draws[data-inview]) .packet {
        animation: trip 0.8s cubic-bezier(0.45, 0, 0.3, 1) 0.3s;
      }
    }
  }

  @keyframes trip {
    0% {
      opacity: 0;
      transform: none;
    }

    15%,
    85% {
      opacity: 1;
    }

    100% {
      opacity: 0;
      transform: translateX(var(--trip));
    }
  }
</style>
