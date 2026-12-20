<script lang="ts">
  import { Progress } from 'bits-ui'
  import { progressValue } from './form-values'
  import { cn } from './ui'
  let {
    value = null,
    max = 100,
    label,
    compact = false,
    tone = 'forest',
    class: trackClass,
    testid
  }: {
    value?: number | null
    max?: number
    label: string
    /** A surrounding row already displays the label and amount. */
    compact?: boolean
    tone?: 'forest' | 'warn' | 'danger'
    class?: string
    testid?: string
  } = $props()
  const state = $derived(progressValue(value, max))
</script>

<div class="grid gap-1.5" data-testid={testid}>
  {#if !compact}
    <div class="flex justify-between gap-3 text-callout text-muted">
      <span>{label}</span>
      {#if state.value !== null}<span class="tabular-nums">{Math.round(state.percent)}%</span>{/if}
    </div>
  {/if}
  <Progress.Root
    value={state.value}
    max={state.max}
    aria-label={label}
    class={cn('h-1.5 overflow-hidden rounded-full bg-edge-soft', trackClass)}
  >
    {#if state.value === null}
      <span class="progress-run block h-full rounded-full bg-forest"></span>
    {:else}
      <span
        class={cn(
          'block h-full rounded-full transition-[width] duration-200 motion-reduce:transition-none',
          compact && state.value > 0 && 'min-w-px',
          tone === 'danger' ? 'bg-danger' : tone === 'warn' ? 'bg-warn' : 'bg-forest'
        )}
        style:width={`${state.percent}%`}
      ></span>
    {/if}
  </Progress.Root>
</div>
