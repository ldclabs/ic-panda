<script lang="ts">
  import { browser } from '$app/environment'
  import { page } from '$app/state'
  import IconArrowRightUp from '$lib/components/icons/IconArrowRightUp.svelte'
  import { t } from '$lib/i18n'
  import {
    PRIMARY_DOMAIN,
    isRetiringHost,
    primaryDomainUrl
  } from '$lib/utils/domain'

  let {
    hostname = browser ? window.location.hostname : ''
  }: {
    hostname?: string
  } = $props()

  const retiring = $derived(isRetiringHost(hostname))
  const isAirdrop = $derived(page.url?.pathname.startsWith('/_/') ?? false)
  const targetHref = $derived(primaryDomainUrl(page.url ?? { pathname: '/' }))
</script>

{#if retiring}
  <aside
    class="px-3 pt-3 md:px-6 md:pt-4"
    aria-label={$t('Domain migration notice')}
  >
    <div
      class="sheet sheet-ink text-paper mx-auto w-full max-w-6xl px-4 py-3 md:px-6 md:py-3.5"
    >
      <div
        class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between"
      >
        <div class="flex min-w-0 items-start gap-2.5 sm:items-center">
          <span
            class="bg-gold mt-1.5 size-2 shrink-0 rounded-full sm:mt-0"
            aria-hidden="true"
          ></span>
          <p class="font-mono text-xs leading-relaxed text-pretty md:text-sm">
            {$t(
              'panda.fans retires on February 17, 2027. ICPanda DAO has moved to pandadao.org.'
            )}
          </p>
        </div>

        <a
          class="bg-paper text-ink hover:bg-panda focus-visible:outline-panda inline-flex min-h-9 shrink-0 items-center justify-center gap-1.5 self-start rounded-lg px-3.5 py-1.5 font-mono text-xs font-semibold transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 sm:self-center"
          href={targetHref}
        >
          <span>{$t('Open {domain}', { domain: PRIMARY_DOMAIN })}</span>
          <span class="*:size-4" aria-hidden="true">
            <IconArrowRightUp />
          </span>
        </a>
      </div>

      <details class="border-paper/15 mt-2.5 border-t pt-2.5" open={isAirdrop}>
        <summary
          class="text-gold hover:text-paper focus-visible:outline-panda inline-flex min-h-8 cursor-pointer list-none items-center gap-2 font-mono text-xs leading-relaxed transition-colors focus-visible:outline-2 focus-visible:outline-offset-2"
        >
          <span aria-hidden="true">▸</span>
          <span>
            {$t(
              'Using a panda.fans Internet Identity? Complete migration by February 10, 2027'
            )}
          </span>
        </summary>

        <ul
          class="text-paper/80 mt-2 list-disc space-y-1.5 ps-5 text-xs leading-relaxed text-pretty md:text-sm"
        >
          <li>
            {$t(
              'Withdraw remaining ICP/PANDA and unregister any old name on the legacy account page.'
            )}
            {#if !isAirdrop}
              <a
                class="text-panda hover:text-paper focus-visible:outline-panda ms-1.5 inline-flex min-h-7 items-center font-mono underline underline-offset-4 transition-colors focus-visible:outline-2 focus-visible:outline-offset-2"
                href="/_/airdrop"
              >
                {$t('Open legacy account')}
              </a>
            {/if}
          </li>
          <li>
            {$t(
              'In dMsg, bind a Passkey or dmsg.net Internet Identity login and save an offline PQ Recovery Kit.'
            )}
          </li>
          <li>
            {$t(
              'Claim any reserved legacy @handle in dMsg Desktop and export old dmsg.net/legacy archives.'
            )}
          </li>
          <li>
            {$t(
              'Replace any NNS or SNS neuron hotkey derived from panda.fans.'
            )}
          </li>
        </ul>
      </details>
    </div>
  </aside>
{/if}

<style>
  details summary::-webkit-details-marker {
    display: none;
  }

  details > summary > span:first-child {
    display: inline-block;
    transition: transform 0.15s ease;
  }

  :global(html[dir='rtl']) details:not([open]) > summary > span:first-child {
    transform: scaleX(-1);
  }

  details[open] > summary > span:first-child {
    transform: rotate(90deg);
  }

  @media (prefers-reduced-motion: reduce) {
    details > summary > span:first-child {
      transition: none;
    }
  }
</style>
