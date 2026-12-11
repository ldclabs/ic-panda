<script lang="ts">
  import Dialog from './Dialog.svelte'
  import Tooltip from './Tooltip.svelte'
  import { buttonClass, cn } from './ui'
  import { t } from '../i18n/index.svelte'

  /**
   * A scannable QR image that enlarges in a high-contrast dialog when clicked
   * or activated from the keyboard, so dense post-quantum payloads remain easy
   * to scan on any screen size and in dark mode.
   */
  let {
    src,
    alt,
    title,
    size = 200,
    testid,
    class: className,
    imgClass
  }: {
    src: string
    alt: string
    title?: string
    size?: number
    testid?: string
    class?: string
    imgClass?: string
  } = $props()

  let zoomed = $state(false)
</script>

<Tooltip content={t('enlargeQr')}>
  {#snippet children(props)}
    <button
      {...props}
      type="button"
      class={cn(
        'group inline-flex max-w-full cursor-zoom-in rounded-xl border border-line bg-white p-2 shadow-control outline-none transition-[border-color,box-shadow] duration-150 hover:border-edge focus-visible:ring-3 focus-visible:ring-focus/35',
        className
      )}
      aria-label={`${alt} · ${t('enlargeQr')}`}
      onclick={() => (zoomed = true)}
      data-testid={testid ? `${testid}-trigger` : 'qr-trigger'}
    >
      <img
        {src}
        {alt}
        width={size}
        height={size}
        class={cn('block aspect-square max-w-full [image-rendering:pixelated]', imgClass)}
        data-testid={testid}
      />
    </button>
  {/snippet}
</Tooltip>

<Dialog bind:open={zoomed} title={title || alt} icon="pair" wide testid="qr-zoom-dialog">
  <div class="grid justify-items-center py-1">
    <div class="rounded-2xl border border-line bg-white p-4 shadow-control">
      <img
        {src}
        {alt}
        class="block aspect-square size-[min(520px,calc(100vw-120px),calc(100vh-220px))] max-w-full [image-rendering:pixelated]"
        data-testid="qr-zoom-image"
      />
    </div>
  </div>
  {#snippet footer()}
    <span class="flex-1"></span>
    <button type="button" class={buttonClass('secondary', 'sm')} onclick={() => (zoomed = false)}>{t('close')}</button>
  {/snippet}
</Dialog>
