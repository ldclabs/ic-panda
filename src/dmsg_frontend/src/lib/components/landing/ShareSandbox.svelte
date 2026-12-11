<script lang="ts">
  import { onMount } from 'svelte'
  import { locale, t } from '$lib/i18n'
  import { packageFieldName } from '$lib/share/package'
  import {
    openSandboxShare,
    sealSandboxDocument,
    sealSandboxSnapshot,
    tamperSandboxFragment,
    type OpenedSandboxResult,
    type SealedSandboxBundle
  } from '$lib/share/sandbox-seal'
  import Glyph from './Glyph.svelte'
  import SmartDownloadCTA from './SmartDownloadCTA.svelte'
  import { prefersReducedMotion } from './motion'

  type Preset = 'wifi' | 'contract' | 'custom'
  type ViewMode = 'decrypted' | 'server' | 'tamper'
  type DocLine = { kind: 'h' | 'li' | 'p'; text: string }

  const SAMPLE_NETWORK = 'Studio-5G'
  const SAMPLE_ROOM_NOTE = 'Friday-Design-Room'
  const MASKED_DOTS = '••••••••'
  const FALLBACK_URL = 'dmsg.net/s/demo8f2a…'
  const FALLBACK_FRAG = '#local-key…'
  const WIRE_TAG = 'COSE_Encrypt0 · AES-256-GCM'
  const ALPHABET =
    'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_'
  const HEX_ALPHABET = '0123456789abcdef'

  const id = $props.id()
  let preset = $state<Preset>('contract')
  let viewMode = $state<ViewMode>('decrypted')
  let customEdited = $state<string | null>(null)
  let revealed = $state(false)
  let mounted = $state(false)
  let sealingPulse = $state(false)

  let bundle = $state.raw<SealedSandboxBundle | null>(null)
  let openedState = $state.raw<{
    preset: Preset
    result: OpenedSandboxResult
  } | null>(null)
  let scrambledFrag = $state(FALLBACK_FRAG)
  let scrambledHex = $state('')
  let tamperedKey = $state('')
  let tamperRejected = $state(false)

  let runToken = 0
  let scrambleFrame = 0
  let pulseTimer: ReturnType<typeof setTimeout> | undefined

  const customText = $derived(customEdited ?? $t('sandboxCustomDefault'))
  const opened = $derived(
    openedState && openedState.preset === preset ? openedState.result : null
  )

  function parseDocLines(raw: string): DocLine[] {
    return raw
      .split('\n')
      .map((line) => line.trim())
      .filter(Boolean)
      .map((line) => {
        if (line.startsWith('# '))
          return { kind: 'h' as const, text: line.slice(2) }
        if (line.startsWith('- '))
          return { kind: 'li' as const, text: line.slice(2) }
        return { kind: 'p' as const, text: line }
      })
  }

  const senderContractLines = $derived(parseDocLines($t('sandboxContractBody')))
  const recipientDocLines = $derived(
    parseDocLines(
      opened?.textContent ??
        (preset === 'contract' ? $t('sandboxContractBody') : customText)
    )
  )

  function animateScramble(targetFrag: string, targetHex: string) {
    if (typeof cancelAnimationFrame !== 'undefined') {
      cancelAnimationFrame(scrambleFrame)
    }
    if (
      typeof requestAnimationFrame === 'undefined' ||
      typeof document === 'undefined' ||
      prefersReducedMotion() ||
      document.visibilityState === 'hidden'
    ) {
      scrambledFrag = targetFrag
      scrambledHex = targetHex
      return
    }
    const start = performance.now()
    const step = (now: number) => {
      const done = Math.min((now - start) / 360, 1)
      let fOut = '#'
      for (let i = 1; i < targetFrag.length; i++) {
        const ch = targetFrag[i]!
        if (ch === '…' || Math.random() < done) fOut += ch
        else fOut += ALPHABET[(Math.random() * ALPHABET.length) | 0]
      }
      let hOut = ''
      for (let i = 0; i < targetHex.length; i++) {
        const ch = targetHex[i]!
        if (Math.random() < done) hOut += ch
        else hOut += HEX_ALPHABET[(Math.random() * 16) | 0]
      }
      scrambledFrag = fOut
      scrambledHex = hOut
      if (done < 1) scrambleFrame = requestAnimationFrame(step)
    }
    scrambleFrame = requestAnimationFrame(step)
  }

  function fireConduitPulse() {
    clearTimeout(pulseTimer)
    sealingPulse = true
    pulseTimer = setTimeout(() => {
      sealingPulse = false
    }, 620)
  }

  async function runSeal(
    currentPreset: Preset,
    noteText: string,
    mode: ViewMode
  ) {
    const token = ++runToken
    try {
      let nextBundle: SealedSandboxBundle
      if (currentPreset === 'wifi') {
        nextBundle = await sealSandboxSnapshot({
          type: 'note',
          title: $t('sandboxWifiTitle'),
          fields: [
            {
              id: 'f0_network',
              type: 'text',
              label: $t('vaultFieldNetwork'),
              section: '',
              value: SAMPLE_NETWORK
            },
            {
              id: 'f1_password',
              type: 'concealed',
              label: $t('commonPassword'),
              section: '',
              value: SAMPLE_ROOM_NOTE
            }
          ],
          notes: $t('sandboxWifiNotes')
        })
      } else if (currentPreset === 'contract') {
        nextBundle = await sealSandboxDocument(
          $t('sandboxContractName'),
          $t('sandboxContractBody')
        )
      } else {
        nextBundle = await sealSandboxDocument(
          $t('sandboxCustomName'),
          noteText
        )
      }
      if (token !== runToken) return
      bundle = nextBundle
      fireConduitPulse()
      animateScramble(
        `${nextBundle.fragment.slice(0, 16)}…`,
        nextBundle.cipherHexPreview
      )

      if (mode === 'tamper') {
        const bad = tamperSandboxFragment(nextBundle.fragment)
        tamperedKey = `${bad.slice(0, 12)}…`
        try {
          await openSandboxShare(nextBundle, bad)
          if (token === runToken) tamperRejected = false
        } catch {
          if (token === runToken) {
            tamperRejected = true
            openedState = null
          }
        }
      } else {
        tamperRejected = false
        const result = await openSandboxShare(nextBundle)
        if (token === runToken) openedState = { preset: currentPreset, result }
      }
    } catch {
      // Non-WebCrypto test realms keep deterministic fallback view active.
    }
  }

  async function selectView(next: ViewMode) {
    viewMode = next
    fireConduitPulse()
    if (!bundle) {
      if (next === 'tamper') {
        tamperedKey = '#tampered-key…'
        tamperRejected = true
      }
      return
    }
    const token = ++runToken
    const activePreset = preset
    if (next === 'tamper') {
      const bad = tamperSandboxFragment(bundle.fragment)
      tamperedKey = `${bad.slice(0, 12)}…`
      try {
        await openSandboxShare(bundle, bad)
        if (token === runToken) tamperRejected = false
      } catch {
        if (token === runToken) {
          tamperRejected = true
          openedState = null
        }
      }
    } else {
      tamperRejected = false
      try {
        const result = await openSandboxShare(bundle)
        if (token === runToken) openedState = { preset: activePreset, result }
      } catch {
        // Ignore in restricted realms.
      }
    }
  }

  function pickPreset(next: Preset) {
    preset = next
    revealed = false
    if (viewMode === 'tamper') {
      viewMode = 'decrypted'
      tamperRejected = false
    }
  }

  $effect(() => {
    const activeLocale = $locale
    const activePreset = preset
    const note = customText
    if (!mounted || !activeLocale) return
    const delay = activePreset === 'custom' ? 90 : 0
    const timer = setTimeout(() => {
      void runSeal(activePreset, note, viewMode)
    }, delay)
    return () => clearTimeout(timer)
  })

  onMount(() => {
    mounted = true
    return () => {
      if (typeof cancelAnimationFrame !== 'undefined') {
        cancelAnimationFrame(scrambleFrame)
      }
      clearTimeout(pulseTimer)
    }
  })
</script>

<div class="share-sandbox crop-frame" data-testid="share-sandbox">
  <header class="sb-workbench-bar">
    <span class="sb-protocol-tag" dir="ltr">
      <i aria-hidden="true"></i>{WIRE_TAG}
    </span>
    <span class="sb-local-notice">
      <Glyph name="shield" size={14} />
      <span>{$t('commonInteractive')}</span>
    </span>
  </header>

  <div class="sb-grid">
    <div class="sb-pane sb-sender">
      <header class="sb-pane-head">
        <span class="sb-step">
          <span class="sb-step-orb"><Glyph name="lock" size={15} /></span>
          <h3 class="sb-step-heading">{$t('sandboxSenderHead')}</h3>
        </span>
      </header>

      <div
        class="sb-presets"
        role="group"
        aria-label={$t('sandboxPresetLabel')}
      >
        <button
          type="button"
          class="chip-btn"
          aria-pressed={preset === 'contract'}
          onclick={() => pickPreset('contract')}
        >
          <Glyph name="file" size={15} />
          <span>{$t('sandboxPresetContract')}</span>
        </button>
        <button
          type="button"
          class="chip-btn"
          aria-pressed={preset === 'wifi'}
          onclick={() => pickPreset('wifi')}
        >
          <Glyph name="key" size={15} />
          <span>{$t('sandboxPresetWifi')}</span>
        </button>
        <button
          type="button"
          class="chip-btn"
          aria-pressed={preset === 'custom'}
          onclick={() => pickPreset('custom')}
        >
          <Glyph name="pen" size={15} />
          <span>{$t('sandboxPresetCustom')}</span>
        </button>
      </div>

      <div class="sb-preview-input">
        {#key preset}
          <div class="ev-enter">
            {#if preset === 'wifi'}
              <div class="sb-sample-card">
                <div class="sb-sample-title">
                  <span class="vi-icon"><Glyph name="vault" size={16} /></span>
                  <strong>{$t('sandboxWifiTitle')}</strong>
                </div>
                <dl class="sb-sample-dl">
                  <div>
                    <dt>{$t('vaultFieldNetwork')}</dt>
                    <dd dir="ltr">{SAMPLE_NETWORK}</dd>
                  </div>
                  <div>
                    <dt>{$t('commonPassword')}</dt>
                    <dd dir="ltr">{MASKED_DOTS}</dd>
                  </div>
                </dl>
                <p class="sb-sample-note">{$t('sandboxWifiNotes')}</p>
              </div>
            {:else if preset === 'contract'}
              <div class="sb-sample-card">
                <div class="sb-sample-title">
                  <span class="vi-icon"><Glyph name="file" size={16} /></span>
                  <strong dir="ltr">{$t('sandboxContractName')}</strong>
                </div>
                <div class="sb-doc-render">
                  {#each senderContractLines as item}
                    {#if item.kind === 'h'}
                      <p class="sb-doc-heading">{item.text}</p>
                    {:else if item.kind === 'li'}
                      <p class="sb-doc-bullet">
                        <i aria-hidden="true"></i><span>{item.text}</span>
                      </p>
                    {:else}
                      <p>{item.text}</p>
                    {/if}
                  {/each}
                </div>
              </div>
            {:else}
              <div class="sb-custom-wrap">
                <label class="sb-custom-label" for="{id}-custom">
                  {$t('sandboxCustomLabel')}
                </label>
                <textarea
                  id="{id}-custom"
                  class="sb-textarea"
                  rows="4"
                  maxlength="280"
                  value={customText}
                  oninput={(e) => (customEdited = e.currentTarget.value)}
                ></textarea>
              </div>
            {/if}
          </div>
        {/key}
      </div>

      <div class="sb-rules">
        <span class="tp-chip">
          <Glyph name="time" size={13} />
          <span>{$t('sandboxLimit24h')}</span>
        </span>
        <span class="tp-chip">
          <Glyph name="eye" size={13} />
          <span>{$t('sandboxLimitOneOpen')}</span>
        </span>
      </div>

      <div class="sb-sender-foot">
        <button
          type="button"
          class="button secondary sb-reseal"
          onclick={() => void runSeal(preset, customText, viewMode)}
        >
          <Glyph name="refresh" size={16} />
          <span>{$t('sandboxResealBtn')}</span>
        </button>
        {#if bundle}
          <small class="sb-size">
            {$t('sandboxSealedSize', { bytes: bundle.totalCipherBytes })}
          </small>
        {/if}
      </div>
    </div>

    <div
      class="sb-conduit"
      class:pulsing={sealingPulse}
      aria-hidden="true"
    >
      <span class="sb-conduit-line"></span>
      <span class="sb-conduit-seal">
        <Glyph name="lock" size={18} />
      </span>
    </div>

    <div class="sb-pane sb-recipient">
      <header class="sb-pane-head">
        <span class="sb-step">
          <span class="sb-step-orb"><Glyph name="globe" size={15} /></span>
          <h3 class="sb-step-heading">{$t('sandboxRecipientHead')}</h3>
        </span>
      </header>

      <div class="sb-browser-window">
        <div class="sb-browser-chrome" dir="ltr">
          <span class="lights" aria-hidden="true"><i></i><i></i><i></i></span>
          <div class="sb-omnibox">
            <Glyph name="lock" size={12} />
            <code class="sb-url">
              <span>{bundle ? bundle.shortUrl : FALLBACK_URL}</span><b
                class="sb-frag"
                class:tampered={viewMode === 'tamper'}
                >{viewMode === 'tamper' && tamperedKey
                  ? tamperedKey
                  : scrambledFrag}</b
              >
            </code>
          </div>
        </div>

        <div class="sb-browser-toolbar">
          <div
            class="sb-mode-switch"
            role="group"
            aria-label={$t('commonPreview')}
          >
            <button
              type="button"
              class="chip-btn"
              aria-pressed={viewMode === 'decrypted'}
              onclick={() => void selectView('decrypted')}
            >
              <Glyph name="check" size={14} />
              <span>{$t('sandboxViewDecrypted')}</span>
            </button>
            <button
              type="button"
              class="chip-btn"
              aria-pressed={viewMode === 'server'}
              onclick={() => void selectView('server')}
            >
              <Glyph name="cloud" size={14} />
              <span>{$t('sandboxViewServer')}</span>
            </button>
            <button
              type="button"
              class="chip-btn"
              class:armed={viewMode === 'tamper'}
              aria-pressed={viewMode === 'tamper'}
              onclick={() => void selectView('tamper')}
            >
              <Glyph name="forbid" size={14} />
              <span>{$t('sandboxViewTamper')}</span>
            </button>
          </div>
        </div>

        <div class="sb-viewer">
          {#key `${viewMode}-${preset}`}
            <div class="sb-viewer-stage ev-enter">
              {#if viewMode === 'server'}
                <div class="sb-server-view" data-testid="sandbox-server-view">
                  <div class="sb-server-chips">
                    <span dir="ltr">{WIRE_TAG}</span>
                    {#if bundle}
                      <span class="sb-server-bytes"
                        >{$t('cipherBytes', {
                          bytes: bundle.totalCipherBytes
                        })}</span
                      >
                    {/if}
                  </div>
                  <code class="sb-cipher-dump" dir="ltr">
                    {bundle
                      ? `${bundle.descriptor.share_id.slice(0, 20)}… : ${scrambledHex || bundle.cipherHexPreview}…`
                      : FALLBACK_FRAG}
                  </code>
                  <p>{$t('sandboxServerExplain')}</p>
                </div>
              {:else if viewMode === 'tamper'}
                {#if tamperRejected}
                  <div
                    class="sb-tamper-alert"
                    role="alert"
                    data-testid="sandbox-tamper-alert"
                  >
                    <span class="sb-alert-icon">
                      <Glyph name="forbid" size={20} />
                    </span>
                    <p>
                      {$t('sandboxTamperExplain', { fragment: tamperedKey })}
                    </p>
                  </div>
                {:else}
                  <p class="sb-sample-note">{$t('commonProcessing')}</p>
                {/if}
              {:else if opened?.secretPackage}
                <div class="sb-opened-card" data-testid="sandbox-decrypted-view">
                  <p class="sb-verified">
                    <Glyph name="check" size={15} />
                    <span>{$t('sandboxVerifiedBadge')}</span>
                  </p>
                  <h4>{opened.secretPackage.item.title}</h4>
                  <dl class="sb-sample-dl">
                    {#each opened.secretPackage.item.fields as field}
                      <div>
                        <dt>
                          {packageFieldName(
                            opened.secretPackage.item.type,
                            field,
                            $t
                          )}
                        </dt>
                        <dd dir="ltr">
                          {#if field.type === 'concealed'}
                            <code class:revealed
                              >{revealed ? field.value : MASKED_DOTS}</code
                            >
                            <button
                              type="button"
                              class="sb-reveal-btn"
                              aria-pressed={revealed}
                              onclick={() => (revealed = !revealed)}
                            >
                              {revealed ? $t('commonHide') : $t('commonReveal')}
                            </button>
                          {:else}
                            <code>{field.value}</code>
                          {/if}
                        </dd>
                      </div>
                    {/each}
                  </dl>
                  {#if opened.secretPackage.item.notes}
                    <p class="sb-sample-note">
                      {opened.secretPackage.item.notes}
                    </p>
                  {/if}
                </div>
              {:else if preset === 'wifi'}
                <div class="sb-opened-card" data-testid="sandbox-decrypted-view">
                  <p class="sb-verified">
                    <Glyph name="check" size={15} />
                    <span>{$t('sandboxVerifiedBadge')}</span>
                  </p>
                  <h4>{$t('sandboxWifiTitle')}</h4>
                  <dl class="sb-sample-dl">
                    <div>
                      <dt>{$t('vaultFieldNetwork')}</dt>
                      <dd dir="ltr"><code>{SAMPLE_NETWORK}</code></dd>
                    </div>
                    <div>
                      <dt>{$t('commonPassword')}</dt>
                      <dd dir="ltr">
                        <code class:revealed
                          >{revealed ? SAMPLE_ROOM_NOTE : MASKED_DOTS}</code
                        >
                        <button
                          type="button"
                          class="sb-reveal-btn"
                          aria-pressed={revealed}
                          onclick={() => (revealed = !revealed)}
                        >
                          {revealed ? $t('commonHide') : $t('commonReveal')}
                        </button>
                      </dd>
                    </div>
                  </dl>
                  <p class="sb-sample-note">{$t('sandboxWifiNotes')}</p>
                </div>
              {:else}
                <div class="sb-opened-card" data-testid="sandbox-decrypted-view">
                  <p class="sb-verified">
                    <Glyph name="check" size={15} />
                    <span>{$t('sandboxVerifiedBadge')}</span>
                  </p>
                  <h4>
                    <bdi>
                      {opened
                        ? opened.file.name
                        : preset === 'contract'
                          ? $t('sandboxContractName')
                          : $t('sandboxCustomName')}
                    </bdi>
                  </h4>
                  <div class="sb-doc-render">
                    {#each recipientDocLines as item}
                      {#if item.kind === 'h'}
                        <p class="sb-doc-heading">{item.text}</p>
                      {:else if item.kind === 'li'}
                        <p class="sb-doc-bullet">
                          <i aria-hidden="true"></i><span>{item.text}</span>
                        </p>
                      {:else}
                        <p>{item.text}</p>
                      {/if}
                    {/each}
                  </div>
                </div>
              {/if}
            </div>
          {/key}
        </div>
      </div>

      <p class="sb-frag-hint">{$t('sandboxKeyFragmentNote')}</p>
    </div>
  </div>

  <footer class="sb-cta-bar">
    <p>{$t('sandboxCtaPrompt')}</p>
    <SmartDownloadCTA />
  </footer>
</div>
