<script lang="ts">
  import { inView } from '$lib/ui/in-view'
  import type { Snippet } from 'svelte'

  interface Props {
    /** Stagger in ms, applied as a transition-delay. */
    delay?: number
    class?: string
    children?: Snippet
  }

  let { delay = 0, class: klass = '', children }: Props = $props()
</script>

<div
  use:inView
  class="reveal {klass}"
  style:transition-delay={delay ? `${delay}ms` : undefined}
>
  {@render children?.()}
</div>
