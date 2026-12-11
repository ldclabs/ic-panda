import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushSync, mount, unmount } from 'svelte'
import { setLocale } from '$lib/i18n'
import HeroEveryday from './HeroEveryday.svelte'

let target: HTMLDivElement
let component: ReturnType<typeof mount> | undefined

beforeEach(async () => {
  await setLocale('en', false)
  vi.stubGlobal(
    'IntersectionObserver',
    class {
      observe() {}
      disconnect() {}
    }
  )
  vi.stubGlobal(
    'matchMedia',
    vi.fn(() => ({
      matches: true,
      addEventListener() {},
      removeEventListener() {}
    }))
  )
  target = document.createElement('div')
  document.body.append(target)
})

afterEach(async () => {
  if (component) await unmount(component)
  component = undefined
  target.remove()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('HeroEveryday interactive preview', () => {
  it('mounts without effect loops, switches tabs by click and keyboard, and handles vault/AI actions', () => {
    component = mount(HeroEveryday, { target })
    flushSync()

    const tabs = target.querySelectorAll<HTMLButtonElement>('[role="tab"]')
    expect(tabs).toHaveLength(3)
    expect(tabs[0]).toHaveAttribute('aria-selected', 'true')
    expect(tabs[0]).not.toHaveAttribute('aria-controls')

    // Toggle vault autofill without mislabeling password field as "Approved"
    const autofillBtn =
      target.querySelector<HTMLButtonElement>('.ev-action-btn')!
    expect(autofillBtn).toHaveAttribute('aria-pressed', 'false')
    autofillBtn.click()
    flushSync()
    expect(autofillBtn).toHaveAttribute('aria-pressed', 'true')
    expect(target.querySelector('.ev-mask-pill')).toHaveTextContent('••••••••')
    expect(target.querySelector('.ev-mask-pill')).not.toHaveTextContent(
      'Approved'
    )

    // Keyboard ArrowRight switches to share tab
    tabs[0]!.dispatchEvent(
      new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })
    )
    flushSync()
    expect(tabs[1]).toHaveAttribute('aria-selected', 'true')
    expect(target.querySelector('.ev-url-ribbon')).toHaveTextContent(
      '#local-key'
    )

    // Click AI tab and reject the sample request
    tabs[2]!.click()
    flushSync()
    expect(tabs[2]).toHaveAttribute('aria-selected', 'true')
    const rejectBtn = target.querySelector<HTMLButtonElement>('.ticket-reject')!
    rejectBtn.click()
    flushSync()
    expect(target.querySelector('.window-outcome')).toHaveTextContent(
      'Rejected'
    )
  })
})
