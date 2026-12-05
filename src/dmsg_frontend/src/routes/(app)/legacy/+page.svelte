<script lang="ts">
  import LocaleSwitcher from '$lib/i18n/LocaleSwitcher.svelte'
  import { errorText, t } from '$lib/i18n'
  import { goto } from '$app/navigation'
  import SignInModal from '$lib/components/core/SignInModal.svelte'
  import MoreMenuPopup from '$lib/components/core/MoreMenuPopup.svelte'
  import Brand from '$lib/components/landing/Brand.svelte'
  import Migration from '$lib/legacy/Migration.svelte'
  import Icon from '$lib/components/landing/Icon.svelte'
  import { MyMessageState } from '$lib/stores/message'
  import { authStore } from '$lib/stores/auth'
  import { getModalStore } from '$lib/ui/stores'
  import '$lib/components/landing/site.css'

  const modalStore = getModalStore()
  let loading = $state(false)
  let error = $state('')
  let noAccount = $state(false)

  async function openArchive() {
    if ($authStore.identity.getPrincipal().isAnonymous()) {
      modalStore.trigger({
        type: 'component',
        title: 'legacySignInArchive',
        component: { ref: SignInModal, props: { onCompleted: openArchive } }
      })
      return
    }
    loading = true
    error = ''
    noAccount = false
    try {
      const state = await MyMessageState.load()
      if (!state.api.myInfo) {
        noAccount = true
      } else {
        await goto('/_/messages')
      }
    } catch (cause) {
      error =
        cause instanceof Error
          ? cause.message
          : 'legacyCouldNotLoad'
    } finally {
      loading = false
    }
  }
</script>

<svelte:head
  ><title>{$t('legacyDmsgLegacyArchive')}</title><meta
    name="robots"
    content="noindex"
  /></svelte:head
>
<div class="dmsg-site legacy-entry">
  <header class="site-header"
    ><div class="wrap nav-wrap"
      ><Brand />
      <LocaleSwitcher /><a class="text-link" href="/" data-sveltekit-reload
        >{$t('commonBackToDmsg')}<Icon name="arrow-right" /></a
      ></div
    ></header
  >
  <main class="wrap legacy-main">
    <section class="section legacy-intro">
      <div class="eyebrow section-label">{$t('legacyAppRead')}</div>
      <h1>{$t('legacyYourHistory')}<br />{$t('legacyStillIn')}</h1>
      <p class="lead"
        >{$t(
          'legacyReadExisting'
        )}</p
      >
      <p
        >{$t(
          'legacyNewMessages'
        )}</p
      >
      <div class="hero-actions"
        ><button class="button primary" onclick={openArchive} disabled={loading}
          >{loading
            ? $t('legacyOpeningArchive')
            : $authStore.identity.getPrincipal().isAnonymous()
              ? $t('commonSignRead')
              : $t('legacyOpenMessage')}<Icon name="arrow-right" /></button
        >{#if !$authStore.identity.getPrincipal().isAnonymous()}<MoreMenuPopup
            triggerClass="text-link"
            >{#snippet trigger()}{$t(
                'legacyAccountOptions'
              )}{/snippet}</MoreMenuPopup
          >{/if}</div
      >
      {#if error}<p class="entry-error" role="alert">{$errorText(error)}</p><button
          class="text-link"
          onclick={openArchive}>{$t('commonTryAgain')}</button
        >{/if}
      {#if noAccount}<div class="entry-error" role="status"
          ><strong>{$t('legacyNoLegacy')}</strong><p
            >{$t(
              'legacyUseOriginal'
            )}</p
          ><button class="text-link" onclick={() => authStore.logout('/legacy')}
            >{$t('legacySignOut')}</button
          ></div
        >{/if}
    </section>
    <Migration />
    <section class="legacy-guidance rule"
      ><div
        ><span class="step-number">{$t('legacy01Keep')}</span><h2
          >{$t('legacyStartKeys')}</h2
        ><p
          >{$t(
            'legacyUsedLocal'
          )}</p
        ></div
      ><div
        ><span class="step-number">{$t('legacy02Use')}</span
        ><h2>{$t('legacySignBefore')}</h2><p
          >{$t(
            'legacyOriginalInternet'
          )}</p
        ></div
      ><div
        ><span class="step-number">{$t('legacy03Read')}</span><h2
          >{$t('legacyKeepAccessible')}</h2
        ><p
          >{$t(
            'legacyOpenOld'
          )}</p
        ></div
      ></section
    >
  </main>
</div>

<style>
  .legacy-main {
    max-width: 1040px;
  }
  .legacy-intro {
    max-width: 760px;
    padding-block: 40px 36px;
  }
  .legacy-intro h1 {
    font-size: clamp(30px, 4.4vw, 44px);
    font-weight: 650;
    margin-bottom: 20px;
  }
  .legacy-intro .lead {
    font-size: 17px;
    max-width: 580px;
  }
  .legacy-intro > p {
    max-width: 620px;
  }
  .hero-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 12px 24px;
    margin-top: 24px;
  }
  .legacy-entry :global(.migration) {
    padding-block: 32px;
  }
  .legacy-entry :global(.migration h2) {
    font-size: 24px;
    line-height: 1.4;
  }
  .legacy-entry :global(.migration > div > p) {
    font-size: 14px;
  }
  .legacy-guidance {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 28px;
    padding: 40px 0 80px;
  }
  .legacy-guidance h2 {
    font-size: 20px;
    margin-bottom: 16px;
  }
  .legacy-guidance p {
    font-size: 14px;
  }
  .entry-error {
    margin-top: 24px !important;
    padding: 20px;
    background: #edf1ea;
    border-radius: 8px;
  }
  .entry-error p {
    margin-top: 8px;
  }
  .legacy-entry button:disabled {
    opacity: 0.65;
    cursor: wait;
  }
  @media (max-width: 760px) {
    .legacy-guidance {
      grid-template-columns: 1fr;
      gap: 24px;
    }
    .legacy-intro .lead {
      font-size: 16px;
    }
  }
  @media (max-width: 600px) {
    .legacy-entry .site-header {
      height: auto;
    }
    .legacy-entry .nav-wrap {
      display: grid;
      grid-template-columns: minmax(0, 1fr) auto;
      gap: 8px;
      padding-block: 12px;
    }
    .nav-wrap > .text-link {
      grid-column: 1 / -1;
      justify-self: start;
    }
  }
</style>
