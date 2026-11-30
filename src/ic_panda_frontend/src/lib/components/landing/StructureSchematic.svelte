<script lang="ts">
  import { t } from '$lib/i18n'
  import { LINKS } from '$lib/site'
</script>

<!--
  The whole brand structure in one hairline schematic:
  DAO on top, product directions below, PANDA as the coordination bus underneath.
-->
<figure class="rule-box p-5 md:p-6" aria-label={$t('ICPanda DAO structure')}>
  <figcaption class="eyebrow mb-5 flex items-center justify-between">
    <span>{$t('fig.01 — structure')}</span>
    <span class="text-panda">●</span>
  </figcaption>

  <div class="border-ink rounded-lg border px-4 py-3 text-center">
    <span class="font-mono text-xs font-semibold tracking-[0.2em] uppercase">
      ICPanda DAO
    </span>
  </div>

  <div class="bg-ink/30 mx-auto h-5 w-px"></div>
  <div class="relative h-5">
    <span class="bg-ink/30 absolute top-0 right-1/4 left-1/4 h-px"></span>
    <span class="bg-ink/30 absolute top-0 left-1/4 h-5 w-px"></span>
    <span class="bg-ink/30 absolute top-0 right-1/4 h-5 w-px"></span>
  </div>

  <div class="grid grid-cols-2 gap-3">
    <a
      href={LINKS.anda}
      target="_blank"
      rel="noreferrer"
      class="group border-ink/20 bg-paper/60 hover:border-ink flex flex-col justify-between rounded-lg border p-3 transition-colors duration-200"
    >
      <div>
        <p class="font-mono text-xs leading-tight tracking-[0.1em] uppercase">
          {$t('Sovereign Minds')}
        </p>
        <p class="text-ink-70 mt-2 text-sm leading-snug">
          {$t('Persistent AI cognition')}
        </p>
      </div>
      <p class="mt-4 font-mono text-xs font-semibold">
        <span class="text-ink-30">→</span> Anda
      </p>
    </a>

    <a
      href={LINKS.tokenlist}
      target="_blank"
      rel="noreferrer"
      class="group border-ink/20 bg-paper/60 hover:border-ink flex flex-col justify-between rounded-lg border p-3 transition-colors duration-200"
    >
      <div>
        <p class="font-mono text-xs leading-tight tracking-[0.1em] uppercase">
          {$t('Sovereign Markets')}
        </p>
        <p class="text-ink-70 mt-2 text-sm leading-snug">
          {$t('Verifiable capital formation')}
        </p>
      </div>
      <p class="mt-4 font-mono text-xs font-semibold">
        <span class="text-ink-30">→</span> TokenList
      </p>
    </a>

    <a
      href="#dmsg"
      class="group border-ink/20 bg-paper/60 hover:border-ink col-span-2 rounded-lg border p-3 transition-colors duration-200"
    >
      <div class="flex flex-wrap items-center justify-between gap-2">
        <p class="font-mono text-xs leading-tight tracking-[0.1em] uppercase">
          {$t('Personal Control')}
        </p>
        <span class="text-ink-70 font-mono text-[0.625rem] uppercase">
          {$t('iOS · Desktop · CLI')}
        </span>
      </div>
      <p class="text-ink-70 mt-2 text-sm leading-snug">
        {$t('Encrypted vault · File sharing · AI approval')}
      </p>
      <p class="mt-3 font-mono text-xs font-semibold">
        <span class="text-ink-30">→</span> {$t('dMsg')}
      </p>
    </a>
  </div>

  <div class="relative h-5">
    <span class="bg-ink/30 absolute bottom-0 left-1/4 h-5 w-px"></span>
    <span class="bg-ink/30 absolute right-1/4 bottom-0 h-5 w-px"></span>
    <span class="bg-ink/30 absolute inset-x-4 bottom-0 h-px"></span>
  </div>

  <div
    class="border-ink bg-ink text-paper flex flex-wrap items-center justify-between gap-x-4 gap-y-1 rounded-lg border px-4 py-3"
  >
    <span class="font-mono text-xs font-semibold tracking-[0.2em]">PANDA</span>
    <span class="font-mono text-xs tracking-[0.1em] uppercase opacity-70">
      {$t('Governance · Coordination · Treasury')}
    </span>
  </div>
</figure>
