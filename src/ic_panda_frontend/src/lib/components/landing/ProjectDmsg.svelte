<script lang="ts">
  import { locale, t } from '$lib/i18n'
  import Reveal from '$lib/components/ui/Reveal.svelte'
  import { DMSG_CAPABILITIES, LINKS } from '$lib/site'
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
        <p class="eyebrow"
          >{$t('dMsg · Post-Quantum Workspace · Public On-Chain Rules')}</p
        >
        <span
          class="border-ink/20 text-ink-70 rounded-md border px-3 py-1.5 font-mono text-xs"
        >
          {$t('iOS · macOS · Windows · CLI')}
        </span>
      </div>
      <h3
        id="dmsg-title"
        class="display mt-6 max-w-3xl text-[clamp(2rem,4.5vw,3.25rem)]"
      >
        {$t('Encrypted on your device.')}<br />{$t('Governed in public.')}
      </h3>
      <p class="text-ink-70 mt-6 max-w-2xl leading-relaxed text-pretty">
        {$t(
          'A post-quantum end-to-end encrypted workspace for passwords, keys, files, and email. Verify recipient keys against ICP canisters, share or collect files by browser link with no sign-up, and gate AI agent actions and hybrid COSE signatures through local approval.'
        )}
      </p>
      <p class="text-ink-70 mt-4 max-w-2xl text-sm leading-relaxed">
        {$t(
          'Useful before you invite anyone. Connected when you choose to share.'
        )}
      </p>
    </header>

    <div class="bg-ink/10 grid grid-cols-1 gap-px md:grid-cols-2">
      {#each DMSG_CAPABILITIES as capability (capability.index)}
        <div class="bg-white p-6 md:p-8">
          <p class="eyebrow">{capability.index} / {$t('dMsg')}</p>
          <h4 class="mt-5 font-mono text-lg font-semibold tracking-tight">
            {$t(capability.name)}
          </h4>
          <p class="text-ink-70 mt-4 text-sm leading-relaxed text-pretty">
            {$t(capability.body)}
          </p>
        </div>
      {/each}
    </div>

    <div
      class="border-ink/10 bg-paper/60 grid grid-cols-1 gap-8 border-t p-6 md:grid-cols-2 md:p-10"
    >
      <div>
        <h4 class="font-mono text-sm font-semibold"
          >{$t('Encrypted on your device')}</h4
        >
        <p class="text-ink-70 mt-3 text-sm leading-relaxed text-pretty">
          {$t(
            'Native mobile, desktop, and CLI clients run hybrid post-quantum encryption (X-Wing + AES-256-GCM) and signing (Ed25519 + ML-DSA-65) locally. Cloud infrastructure stores ciphertext and runs delivery, while ICP canisters controlled by the ICPanda SNS Root certify account authority, email public keys, and settlement.'
          )}
        </p>
        <p class="text-ink-70 mt-3 text-sm leading-relaxed text-pretty">
          {$t(
            'Keep working with your local data, search on your device, and keep recovery in your hands with an offline PQ Recovery Kit (DMSG-PQK1) or portable .dmsgvault exports. Account recovery and content recovery remain distinct.'
          )}
        </p>
      </div>
      <div>
        <h4 class="font-mono text-sm font-semibold"
          >{$t('Connect with permission')}</h4
        >
        <p class="text-ink-70 mt-3 text-sm leading-relaxed text-pretty">
          {$t(
            'Connect MCP AI clients under dedicated Agent IDs with masked secrets, or review web signing requests via connect.dmsg.net without browser extensions. Formal signatures and supported local token actions always wait for your confirmation.'
          )}
        </p>
        <p class="text-ink-70 mt-3 text-sm leading-relaxed text-pretty">
          {$t(
            'Connecting an app does not give it your vault or private keys. Permissions stay tied to the identity, content, and action you approve.'
          )}
        </p>
      </div>
    </div>

    <footer
      class="border-ink/10 flex flex-col gap-6 border-t p-6 md:flex-row md:items-center md:justify-between md:p-10"
    >
      <p class="display-sm max-w-md text-xl md:text-2xl">
        {$t('Useful on your own.')}<br />{$t('Connected on your terms.')}
      </p>
      <div class="flex flex-wrap items-center gap-x-8 gap-y-4">
        <LinkOut
          href={$locale === 'zh' ? LINKS.dmsgOverviewZh : LINKS.dmsgOverview}
          label={$t('Read Architecture & Overview')}
        />
        <LinkOut href={LINKS.dmsg} label={$t('Get dMsg')} />
      </div>
    </footer>
  </article>
</Reveal>
