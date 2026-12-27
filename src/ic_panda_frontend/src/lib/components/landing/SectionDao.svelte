<script lang="ts">
  import { t } from '$lib/i18n'
  import IconArrowRightUp from '$lib/components/icons/IconArrowRightUp.svelte'
  import Reveal from '$lib/components/ui/Reveal.svelte'
  import { DAO_ENTRIES } from '$lib/site'
  import { inView } from '$lib/ui/in-view'
  import SectionShell from './SectionShell.svelte'
</script>

<SectionShell id="dao" index="04" label={$t('Community Governance')}>
  <div class="grid grid-cols-1 gap-10 py-14 lg:grid-cols-12 lg:gap-12 lg:py-20">
    <div class="lg:col-span-6">
      <Reveal>
        <h2 class="display text-[clamp(2.25rem,5vw,3.5rem)]">
          {$t('Built in the open.')}<br />{$t('Governed on-chain.')}
        </h2>
      </Reveal>
    </div>
    <div class="lg:col-span-6 lg:pt-3">
      <Reveal delay={80}>
        <p class="text-ink-70 text-lg leading-relaxed text-pretty">
          {$t(
            "ICPanda DAO is governed through the Internet Computer's Service Nervous System. PANDA holders can lock tokens in neurons, vote on proposals, participate in governance, and collectively direct DAO-controlled resources."
          )}
        </p>
        <p class="text-ink mt-6 font-mono text-sm leading-relaxed">
          {$t('No private governance dashboard.')}<br />
          {$t('No off-chain substitute for the source of truth.')}
        </p>
      </Reveal>
    </div>
  </div>

  <Reveal>
    <div
      use:inView
      class="stagger border-ink/15 bg-ink/15 mb-16 grid grid-cols-1 gap-px overflow-hidden rounded-xl border md:mb-24 md:grid-cols-2 lg:grid-cols-4"
    >
      {#each DAO_ENTRIES as entry (entry.name)}
        <a
          class="group hover:bg-paper flex h-full flex-col justify-between bg-white p-6 transition-colors duration-200 md:p-8"
          href={entry.href}
          target="_blank"
          rel="noreferrer"
        >
          <div>
            <h3 class="display-sm text-2xl">{$t(entry.name)}</h3>
            <p class="text-ink-70 mt-3 text-sm leading-relaxed"
              >{$t(entry.body)}</p
            >
          </div>
          <p
            class="mt-10 flex items-center gap-1.5 font-mono text-xs font-medium"
          >
            <span
              class="group-hover:border-ink border-b border-transparent transition-colors"
              >{$t(entry.cta)}</span
            >
            <span class="nudge *:size-4" aria-hidden="true"
              ><IconArrowRightUp /></span
            >
          </p>
        </a>
      {/each}
    </div>
  </Reveal>
</SectionShell>
