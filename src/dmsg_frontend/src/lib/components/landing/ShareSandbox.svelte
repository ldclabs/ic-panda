<script lang="ts">
  import { onDestroy, tick } from 'svelte'
  import { ShareError } from '$lib/share/decrypt'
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

  type Preset = 'wifi' | 'contract' | 'custom'
  type ViewMode = 'decrypted' | 'server' | 'tamper'
  type DocLine = { kind: 'h' | 'li' | 'p'; text: string }
  type Run =
    | { status: 'idle' | 'pending' | 'failed' }
    | {
        status: 'ready'
        bundle: SealedSandboxBundle
        result: OpenedSandboxResult
        tamperedKey: string
      }

  const SAMPLE_NETWORK = 'Studio-5G'
  const SAMPLE_ROOM_NOTE = 'Friday-Design-Room'
  const MASKED_DOTS = '••••••••'
  const WIRE_TAG = 'COSE_Encrypt0 · AES-256-GCM'

  const id = $props.id()
  let preset = $state<Preset>('contract')
  let viewMode = $state<ViewMode>('server')
  let customEdited = $state<string | null>(null)
  let revealed = $state(false)
  let run = $state.raw<Run>({ status: 'idle' })
  let firstView = $state<HTMLButtonElement>()
  let customInput = $state<HTMLTextAreaElement>()
  let presetButtons: Partial<Record<Preset, HTMLButtonElement | undefined>> =
    $state({})
  let editor: HTMLButtonElement
  let revision = 0

  const customText = $derived(customEdited ?? $t('sandboxCustomDefault'))
  const empty = $derived(preset === 'custom' && !customText.trim())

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

  function reset() {
    revision++
    run = { status: 'idle' }
    viewMode = 'server'
    revealed = false
  }

  // Presets are translated. Keep any typed draft but never reuse a seal for new input.
  $effect.pre(() => {
    $locale
    reset()
  })

  onDestroy(() => {
    revision++
  })

  function pickPreset(next: Preset) {
    if (preset === next) return
    preset = next
    reset()
  }

  function seal(currentPreset: Preset, noteText: string) {
    if (currentPreset === 'wifi')
      return sealSandboxSnapshot({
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
    if (currentPreset === 'contract')
      return sealSandboxDocument(
        $t('sandboxContractName'),
        $t('sandboxContractBody')
      )
    return sealSandboxDocument($t('sandboxCustomName'), noteText)
  }

  async function runSeal() {
    if (empty || run.status === 'pending') return
    reset()
    const current = revision
    run = { status: 'pending' }
    try {
      const bundle = await seal(preset, customText)
      const result = await openSandboxShare(bundle)
      const bad = tamperSandboxFragment(bundle.fragment)
      const rejected = await openSandboxShare(bundle, bad).then(
        () => false,
        (error: unknown) =>
          error instanceof ShareError &&
          error.code === 'INTEGRITY_FAILED' &&
          error.message === 'aead'
      )
      if (!rejected) throw new Error('Wrong-key check inconclusive')
      if (current !== revision) return
      run = {
        status: 'ready',
        bundle,
        result,
        tamperedKey: bad.slice(0, 12) + '…'
      }
    } catch {
      if (current === revision) run = { status: 'failed' }
      return
    }
    await tick()
    if (current === revision && firstView && !editor.offsetWidth)
      firstView.focus()
  }

  async function edit() {
    reset()
    await tick()
    if (preset === 'custom' && customInput) customInput.focus()
    else (presetButtons[preset] ?? editor).focus()
  }
</script>

{#snippet documentPreview(text: string)}
  <div class="sb-doc-render">
    {#each parseDocLines(text) as item}
      {#if item.kind === 'h'}
        <p class="sb-doc-heading">{item.text}</p>
      {:else if item.kind === 'li'}
        <p class="sb-doc-bullet"
          ><i aria-hidden="true"></i><span>{item.text}</span></p
        >
      {:else}
        <p>{item.text}</p>
      {/if}
    {/each}
  </div>
{/snippet}

<div
  class="share-sandbox crop-frame"
  class:has-result={run.status === 'ready'}
  data-testid="share-sandbox"
>
  <div class="sr-only" role="status">
    {#if run.status === 'pending'}{$t('commonProcessing')}
    {:else if run.status === 'ready'}{$t('sandboxVerifiedBadge')}{/if}
  </div>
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
          bind:this={presetButtons.contract}
          type="button"
          class="chip-btn"
          aria-pressed={preset === 'contract'}
          onclick={() => pickPreset('contract')}
        >
          <Glyph name="file" size={15} />
          <span>{$t('sandboxPresetContract')}</span>
        </button>
        <button
          bind:this={presetButtons.wifi}
          type="button"
          class="chip-btn"
          aria-pressed={preset === 'wifi'}
          onclick={() => pickPreset('wifi')}
        >
          <Glyph name="key" size={15} />
          <span>{$t('sandboxPresetWifi')}</span>
        </button>
        <button
          bind:this={presetButtons.custom}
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
                {@render documentPreview($t('sandboxContractBody'))}
              </div>
            {:else}
              <div class="sb-custom-wrap">
                <label class="sb-custom-label" for="{id}-custom">
                  {$t('sandboxCustomLabel')}
                </label>
                <textarea
                  bind:this={customInput}
                  id="{id}-custom"
                  class="sb-textarea"
                  rows="4"
                  maxlength="280"
                  value={customText}
                  aria-describedby="{id}-notice"
                  oninput={(e) => {
                    customEdited = e.currentTarget.value
                    reset()
                  }}></textarea>
              </div>
            {/if}
          </div>
        {/key}
      </div>

      <p class="sb-local-notice" id="{id}-notice">
        <Glyph name="shield" size={16} />{$t('sandboxLead')}
      </p>
      {#if run.status === 'failed'}
        <div role="alert" class="sb-tamper-alert">
          <span class="sb-alert-icon"><Glyph name="forbid" size={18} /></span>
          <p>{$t('sandboxFailed')}</p>
        </div>
      {/if}
      <div class="sb-sender-foot">
        <button
          type="button"
          bind:this={editor}
          class="button primary sb-encrypt"
          disabled={empty || run.status === 'pending'}
          onclick={runSeal}
        >
          <Glyph name="lock" size={16} />
          {#if run.status === 'pending'}{$t('commonProcessing')}
          {:else if run.status === 'failed'}{$t('commonTryAgain')}
          {:else}{$t('sandboxEncrypt')}{/if}
        </button>
        {#if empty}<small role="status">{$t('shareFileEmpty')}</small>{/if}
      </div>
    </div>

    <div class="sb-conduit" aria-hidden="true">
      <span class="sb-conduit-line"></span>
      <span class="sb-conduit-seal"><Glyph name="lock" size={18} /></span>
    </div>

    <div class="sb-pane sb-recipient">
      <header class="sb-pane-head">
        <span class="sb-step">
          <span class="sb-step-orb"><Glyph name="globe" size={15} /></span>
          <h3 class="sb-step-heading">{$t('sandboxRecipientHead')}</h3>
        </span>
        <button type="button" class="button secondary sb-edit" onclick={edit}
          >{$t('commonEdit')}</button
        >
      </header>
      {#if run.status === 'ready'}
        {@const { bundle, result: opened, tamperedKey } = run}
        <div class="sb-browser-window">
          <div class="sb-browser-chrome" dir="ltr">
            <span class="lights" aria-hidden="true"><i></i><i></i><i></i></span>
            <div class="sb-omnibox">
              <Glyph name="lock" size={12} />
              <code class="sb-url"
                ><span>{bundle.shortUrl}</span><b
                  class="sb-frag"
                  class:tampered={viewMode === 'tamper'}
                  >{viewMode === 'tamper'
                    ? tamperedKey
                    : bundle.fragment.slice(0, 16) + '…'}</b
                ></code
              >
            </div>
          </div>
          <div class="sb-browser-toolbar">
            <div
              class="sb-mode-switch"
              role="group"
              aria-label={$t('commonPreview')}
            >
              <button
                bind:this={firstView}
                type="button"
                class="chip-btn"
                aria-pressed={viewMode === 'server'}
                onclick={() => (viewMode = 'server')}
              >
                <Glyph name="cloud" size={15} />{$t('sandboxViewServer')}
              </button>
              <button
                type="button"
                class="chip-btn"
                aria-pressed={viewMode === 'decrypted'}
                onclick={() => (viewMode = 'decrypted')}
              >
                <Glyph name="check" size={14} />{$t('sandboxViewDecrypted')}
              </button>
              <button
                type="button"
                class="chip-btn"
                class:armed={viewMode === 'tamper'}
                aria-pressed={viewMode === 'tamper'}
                onclick={() => (viewMode = 'tamper')}
              >
                <Glyph name="forbid" size={14} />{$t('sandboxViewTamper')}
              </button>
            </div>
          </div>
          <div class="sb-viewer">
            {#key viewMode}
              <div class="ev-enter">
                {#if viewMode === 'server'}
                  <div class="sb-server-view" data-testid="sandbox-server-view">
                    <code class="sb-cipher-dump" dir="ltr"
                      >{bundle.cipherHexPreview.slice(0, 48)}…</code
                    >
                    <p>{$t('sandboxServerExplain')}</p>
                  </div>
                {:else if viewMode === 'tamper'}
                  <div
                    class="sb-tamper-alert"
                    role="alert"
                    data-testid="sandbox-tamper-alert"
                  >
                    <span class="sb-alert-icon"
                      ><Glyph name="forbid" size={20} /></span
                    >
                    <p
                      >{$t('sandboxTamperExplain', {
                        fragment: tamperedKey
                      })}</p
                    >
                  </div>
                {:else}
                  <div
                    class="sb-opened-card"
                    data-testid="sandbox-decrypted-view"
                  >
                    <p class="sb-verified" role="status">
                      <Glyph name="check" size={15} />{$t(
                        'sandboxVerifiedBadge'
                      )}
                    </p>
                    {#if opened.secretPackage}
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
                                  {revealed
                                    ? $t('commonHide')
                                    : $t('commonReveal')}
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
                    {:else}
                      <h4><bdi>{opened.file.name}</bdi></h4>
                      {#if preset === 'contract'}
                        {@render documentPreview(opened.textContent ?? '')}
                      {:else}
                        <p class="sb-note" dir="auto">{opened.textContent}</p>
                      {/if}
                    {/if}
                  </div>
                {/if}
              </div>
            {/key}
          </div>
        </div>
        <details class="sb-details">
          <summary>{$t('commonVerification')}</summary>
          <code dir="ltr">{WIRE_TAG}</code>
          <p>{$t('sandboxSealedSize', { bytes: bundle.totalCipherBytes })}</p>
          <p>{$t('sandboxKeyFragmentNote')}</p>
          <p>{$t('sandboxRevokeLimit')}</p>
        </details>
      {:else}
        <div class="sb-waiting">
          <Glyph name="lock" size={32} />
          <p>{$t('sandboxWaiting')}</p>
        </div>
      {/if}
    </div>
  </div>
  {#if run.status === 'ready'}
    <footer class="sb-cta-bar">
      <p>{$t('sandboxCtaPrompt')}</p>
      <a href="#release" class="button primary"
        >{$t('sandboxSendFiles')}<Glyph name="arrow-right" size={16} /></a
      >
    </footer>
  {/if}
</div>
