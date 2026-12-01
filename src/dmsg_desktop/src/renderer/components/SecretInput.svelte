<script lang="ts">
  import { localeDir } from '../../shared/locales'
  import { locale, t } from '../i18n/index.svelte'
  import Generator from '../views/vault/Generator.svelte'
  import Icon from './Icon.svelte'
  import Tooltip from './Tooltip.svelte'
  import { develop } from './motion'
  import { buttonClass, cn } from './ui'

  /**
   * A field for a secret being typed: dots until the eye is pressed. It
   * keeps every line of what is typed or pasted, such as a PEM or SSH key
   * or a recovery phrase (a single-line input would drop the line breaks);
   * Enter adds a line only when `multiline`. With `generate`, the password
   * generator fills it.
   */
  let {
    label,
    hideLabel = false,
    hint,
    error,
    disabled = false,
    value = $bindable(''),
    placeholder = '',
    generate = false,
    pin = false,
    multiline = false,
    testid
  }: { label: string; hideLabel?: boolean; hint?: string; error?: string; disabled?: boolean; value?: string; placeholder?: string; generate?: boolean; pin?: boolean; multiline?: boolean; testid?: string } = $props()

  const id = $props.id()
  let shown = $state(false)
  const rows = $derived(Math.min(12, Math.max(multiline ? 3 : 1, value.split('\n').length)))

  function onKey(event: KeyboardEvent) {
    if (event.isComposing) return
    if (event.key === 'Enter' && !multiline && !event.metaKey && !event.ctrlKey) event.preventDefault()
  }
</script>

<div class="grid min-w-0 gap-1.5">
<label for={id} class={hideLabel ? 'sr-only' : 'text-callout text-muted'}>{label}</label>
<div class="relative flex items-start">
  <textarea
    {id}
    {disabled}
    aria-invalid={error ? true : undefined}
    aria-describedby={error ? `${id}-error` : hint ? `${id}-hint` : undefined}
    bind:value
    {placeholder}
    {rows}
    autocomplete="off"
    autocapitalize="off"
    spellcheck="false"
    wrap="soft"
    class={cn(
      'min-h-8 resize-none py-[5px] font-mono text-code leading-[1.55] [overflow-wrap:anywhere] placeholder:font-sans placeholder:text-body',
      !shown && 'concealed',
      localeDir(locale()) === 'rtl' ? (generate ? 'ps-[112px] pe-2.5' : 'ps-9 pe-2.5') : (generate ? 'pe-[112px]' : 'pe-9')
    )}
    onkeydown={onKey}
    data-testid={testid}
    data-shown={shown}
    use:develop={shown}
  ></textarea>
  <div class="absolute end-1 top-1 flex items-center gap-0.5 rounded-md bg-surface">
    {#if generate}
      <Generator {pin} onUse={(secret) => ((value = secret), (shown = true))} testid={testid ? `${testid}-generate` : undefined} />
    {/if}
    <Tooltip content={shown ? t('hideSecret') : t('showTyped')}>
      {#snippet children(props)}
        <button {...props} {disabled} type="button" class={buttonClass('ghost', 'xs', 'size-6 px-0')} aria-label={shown ? t('hideSecret') : t('showTyped')} onclick={() => (shown = !shown)}>
          <Icon name={shown ? 'eye-off' : 'eye'} />
        </button>
      {/snippet}
    </Tooltip>
  </div>
</div>
{#if error}<p id={`${id}-error`} class="text-callout text-danger" role="alert">{error}</p>{:else if hint}<p id={`${id}-hint`} class="text-caption text-faint">{hint}</p>{/if}
</div>

<style>
  /* Dots over every line; the value itself keeps its line breaks. */
  .concealed {
    -webkit-text-security: disc;
  }
</style>
