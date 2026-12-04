<script lang="ts">
  import type { Snippet } from 'svelte'

  /** One fact in a definition list: alignment and spacing group its name and value. */
  let { label, testid, compact = false, children }: { label: string; testid?: string; compact?: boolean; children: Snippet } = $props()
</script>

<div class={`grid gap-x-4 gap-y-1 py-2 ${compact ? '@min-[22rem]:grid-cols-[9rem_minmax(0,1fr)] @min-[22rem]:items-center' : 'sm:grid-cols-[144px_1fr] sm:items-center'}`}>
  <dt class="text-callout text-muted">{label}</dt>
  <dd class="flex min-w-0 flex-wrap items-center gap-1.5 text-body [overflow-wrap:anywhere]" data-testid={testid}>{@render children()}</dd>
</div>
