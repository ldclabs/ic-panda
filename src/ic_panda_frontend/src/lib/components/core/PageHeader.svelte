<script lang="ts">
  import LocaleSwitcher from '$lib/i18n/LocaleSwitcher.svelte'
  import { t } from '$lib/i18n'
  import { page } from '$app/state'
  import AccountDetailModal from '$lib/components/core/AccountDetailModal.svelte'
  import IconArrowRightUp from '$lib/components/icons/IconArrowRightUp.svelte'
  import IconClose from '$lib/components/icons/IconClose.svelte'
  import IconGithub from '$lib/components/icons/IconGithub.svelte'
  import IconPanda from '$lib/components/icons/IconPanda.svelte'
  import IconUser0 from '$lib/components/icons/IconUser0.svelte'
  import IconUser1 from '$lib/components/icons/IconUser1.svelte'
  import IconX from '$lib/components/icons/IconX.svelte'
  import { signIn } from '$lib/services/auth'
  import { authStore } from '$lib/stores/auth'
  import { LINKS, NAV } from '$lib/site'
  import { getModalStore } from '$lib/ui/stores'
  import { tick } from 'svelte'

  const modalStore = getModalStore()

  let menuOpen = $state(false)

  const isApp = $derived(page.url?.pathname.startsWith('/_/') ?? false)
  const anonymous = $derived($authStore.identity.getPrincipal().isAnonymous())

  /** The section crossing the middle of the viewport, as a nav href. */
  let current = $state('')

  $effect(() => {
    if (
      page.url?.pathname !== '/' ||
      typeof IntersectionObserver === 'undefined'
    ) {
      return
    }

    let active = true
    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          const href = `/#${entry.target.id}`
          if (entry.isIntersecting) current = href
          else if (current === href) current = ''
        }
      },
      { rootMargin: '-45% 0px -50% 0px' }
    )
    // The sections mount in the same update as the header.
    void tick().then(() => {
      if (!active) return
      for (const { href } of NAV) {
        const section = document.getElementById(href.slice(2))
        if (section) observer.observe(section)
      }
    })

    return () => {
      active = false
      observer.disconnect()
      current = ''
    }
  })

  async function handleSignIn() {
    await signIn()
  }

  function showAccountDetail() {
    modalStore.trigger({
      type: 'component',
      component: { ref: AccountDetailModal }
    })
  }

  function goHome(ev: MouseEvent) {
    menuOpen = false
    window.document.getElementById('page')?.scrollTo(0, 0)
    if (ev.detail == 2) {
      window.location.reload() // double click reloads, for standalone windows
    }
  }
</script>

<div class="border-ink/15 bg-paper/85 border-b backdrop-blur-md">
  <div
    class="mx-auto flex h-14 w-full max-w-6xl items-center gap-4 px-5 md:h-16 md:px-10"
  >
    <!-- Wordmark -->
    <a
      class="group flex shrink-0 items-center gap-2.5"
      href="/"
      onclick={goHome}
      title="ICPanda DAO"
      aria-label="ICPanda DAO"
    >
      <span
        class="ring-panda shrink-0 overflow-hidden rounded-full ring-1 transition-transform duration-300 *:size-10 group-hover:rotate-[8deg]"
      >
        <IconPanda />
      </span>
      <span
        class="hidden font-mono text-xl font-semibold tracking-[0.02em] min-[480px]:inline"
      >
        ICPanda DAO
      </span>
    </a>

    <!-- Primary nav -->
    <nav class="ms-auto hidden items-center gap-7 md:flex">
      {#each NAV as item (item.href)}
        <a
          class="nav-link text-ink-70 hover:text-ink font-mono text-sm transition-colors duration-200"
          aria-current={current === item.href ? 'location' : undefined}
          href={item.href}
          onclick={() => (menuOpen = false)}>{$t(item.label)}</a
        >
      {/each}
    </nav>

    <div class="ms-auto flex items-center gap-1 md:ms-6 md:gap-2">
      <LocaleSwitcher />
      <a
        class="text-ink-70 hover:text-ink hidden size-9 items-center justify-center transition-colors md:flex"
        href={LINKS.github}
        target="_blank"
        rel="noreferrer"
        title="GitHub"
        aria-label="GitHub"><IconGithub /></a
      >
      <a
        class="text-ink-70 hover:text-ink hidden size-9 items-center justify-center transition-colors md:flex"
        href={LINKS.x}
        target="_blank"
        rel="noreferrer"
        title="X"
        aria-label="X"><IconX /></a
      >

      {#if isApp}
        {#if anonymous}
          <button
            type="button"
            class="border-ink text-ink hover:bg-ink hover:text-paper inline-flex items-center gap-2 rounded-lg border px-3 py-2 font-mono text-xs tracking-[0.08em] uppercase transition-colors"
            onclick={handleSignIn}
          >
            <span class="*:size-4 max-md:hidden"><IconUser0 /></span>
            <span>{$t('Login')}</span>
          </button>
        {:else}
          <button
            type="button"
            class="border-ink/20 hover:border-ink flex size-9 items-center justify-center rounded-lg border transition-colors"
            onclick={showAccountDetail}
            aria-label={$t('Account')}
          >
            <span class="*:size-5"><IconUser1 /></span>
          </button>
        {/if}
      {/if}

      <button
        type="button"
        class="text-ink flex size-9 items-center justify-center md:hidden"
        onclick={() => (menuOpen = !menuOpen)}
        aria-expanded={menuOpen}
        aria-label={$t('Menu')}
      >
        {#if menuOpen}
          <span class="*:size-6"><IconClose /></span>
        {:else}
          <span class="flex w-5 flex-col gap-[5px]" aria-hidden="true">
            <span class="bg-ink h-px w-full"></span>
            <span class="bg-ink h-px w-full"></span>
            <span class="bg-ink h-px w-3/5"></span>
          </span>
        {/if}
      </button>
    </div>
  </div>

  <!-- Mobile menu -->
  {#if menuOpen}
    <nav
      class="mobile-nav border-ink/15 bg-paper border-t px-5 pt-2 pb-4 md:hidden"
    >
      {#each NAV as item (item.href)}
        <a
          class="border-ink/10 block border-b py-3 font-mono text-sm"
          href={item.href}
          onclick={() => (menuOpen = false)}>{$t(item.label)}</a
        >
      {/each}
      <div class="flex items-center gap-6 pt-4">
        <a
          class="link-mark"
          href={LINKS.github}
          target="_blank"
          rel="noreferrer"
        >
          <span>GitHub</span>
          <span class="*:size-4"><IconArrowRightUp /></span>
        </a>
        <a class="link-mark" href={LINKS.x} target="_blank" rel="noreferrer">
          <span>X</span>
          <span class="*:size-4"><IconArrowRightUp /></span>
        </a>
      </div>
    </nav>
  {/if}
</div>

<style>
  .nav-link {
    position: relative;
  }

  .nav-link::after {
    content: '';
    position: absolute;
    inset: auto 0 -6px;
    height: 1px;
    background: var(--ink);
    transform: scaleX(0);
    transform-origin: left;
  }

  :global(html[dir='rtl']) .nav-link::after {
    transform-origin: right;
  }

  .nav-link[aria-current] {
    color: var(--ink);
  }

  .nav-link:hover::after,
  .nav-link[aria-current]::after {
    transform: none;
  }

  @media (prefers-reduced-motion: no-preference) {
    .nav-link::after {
      transition: transform 0.25s cubic-bezier(0.22, 1, 0.36, 1);
    }

    .mobile-nav {
      animation: menu-in 0.18s ease-out;
    }
  }

  @keyframes menu-in {
    from {
      opacity: 0;
      transform: translateY(-6px);
    }
  }
</style>
