<script lang="ts">
  import { locale, t } from '$lib/i18n'
  import Reveal from '$lib/components/ui/Reveal.svelte'
  import {
    DMSG_CAPABILITIES,
    DMSG_LIMITS,
    DMSG_PLATFORMS,
    LINKS
  } from '$lib/site'
  import { inView } from '$lib/ui/in-view'
  import DmsgDataMap from './DmsgDataMap.svelte'
  import LinkOut from './LinkOut.svelte'
</script>

<Reveal>
  <article
    id="dmsg"
    class="border-ink/15 mt-6 mb-16 scroll-mt-24 overflow-hidden rounded-xl border bg-white md:mb-24"
    aria-labelledby="dmsg-title"
  >
    <header class="border-ink/10 border-b p-6 md:p-10">
      <div class="flex flex-wrap items-center justify-between gap-4">
        <p class="eyebrow">
          <!-- The name keeps its own capitals inside the uppercase label. -->
          <span class="normal-case">{$t('dMsg')}</span> · {$t(
            'Post-quantum private workspace'
          )}
        </p>
        <span
          class="border-ink/20 text-ink-70 rounded-md border px-3 py-1.5 font-mono text-xs"
          dir="ltr"
        >
          {DMSG_PLATFORMS}
        </span>
      </div>
      <h3
        id="dmsg-title"
        class="display mt-6 max-w-3xl text-[clamp(2rem,4.5vw,3.25rem)]"
      >
        {$t('Private content.')}<br />{$t('Public rules.')}
      </h3>
      <p class="text-ink-70 mt-6 max-w-2xl leading-relaxed text-pretty">
        {$t(
          'dMsg is a post-quantum encrypted workspace for passwords, files and email. Passwords and codes sync between the devices you approve. People you send a file to open it in a browser, without an account.'
        )}
      </p>
    </header>

    <div
      class="stagger bg-ink/10 grid grid-cols-1 gap-px md:grid-cols-2"
      use:inView
    >
      {#each DMSG_CAPABILITIES as capability (capability.index)}
        <div class="bg-white p-6 md:p-8">
          <p class="text-ink-70 font-mono text-xs tabular-nums">
            {capability.index}
          </p>
          <h4 class="mt-5 font-mono text-lg font-semibold tracking-tight">
            {$t(capability.name)}
          </h4>
          <p class="text-ink-70 mt-4 text-sm leading-relaxed text-pretty">
            {$t(capability.body)}
          </p>
        </div>
      {/each}
    </div>

    <DmsgDataMap />

    <div class="border-ink/10 border-t p-6 md:px-10 md:py-8">
      <h4 class="font-mono text-sm font-semibold">
        {$t('What to know before you start')}
      </h4>
      <ul
        class="text-ink-70 mt-4 grid grid-cols-1 gap-3 text-sm leading-relaxed text-pretty md:grid-cols-3 md:gap-8"
      >
        {#each DMSG_LIMITS as limit (limit)}
          <li class="border-ink/20 border-s ps-4">{$t(limit)}</li>
        {/each}
      </ul>
    </div>

    <footer
      class="border-ink/10 flex flex-col gap-6 border-t p-6 md:flex-row md:items-center md:justify-between md:p-10"
    >
      <div>
        <p class="display-sm max-w-md text-xl md:text-2xl">
          {$t('Start on your own.')}<br />{$t('Share when you are ready.')}
        </p>
        <p class="text-ink-70 mt-3 text-sm">
          {$t('Free to start. No card or token needed.')}
        </p>
      </div>
      <div class="flex flex-wrap items-center gap-x-8 gap-y-4">
        <LinkOut
          href={$locale === 'zh' ? LINKS.dmsgOverviewZh : LINKS.dmsgOverview}
          label={$t('Read the overview')}
        />
        <LinkOut
          href={LINKS.dmsg}
          label={$t('Get dMsg')}
          variant="ink"
          class="tracking-normal normal-case"
        />
      </div>
    </footer>
  </article>
</Reveal>
