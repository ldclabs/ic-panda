import type { Action } from 'svelte/action'

/**
 * Marks the node with `data-inview` the first time it enters the viewport and
 * then stops observing. The entrance itself lives in app.css (`.reveal`,
 * `.stagger`, `.draws`), so nothing remounts while scrolling.
 */
export const inView: Action<HTMLElement, (() => void) | undefined> = (
  node,
  onEnter
) => {
  const enter = () => {
    node.dataset['inview'] = ''
    onEnter?.()
  }

  if (typeof IntersectionObserver === 'undefined') {
    enter()
    return
  }

  const observer = new IntersectionObserver(
    (entries) => {
      if (!entries.some((entry) => entry.isIntersecting)) return
      observer.disconnect()
      enter()
    },
    { rootMargin: '0px 0px -8% 0px', threshold: 0.05 }
  )
  observer.observe(node)

  return { destroy: () => observer.disconnect() }
}
