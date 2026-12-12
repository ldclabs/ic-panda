import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushSync, mount, unmount } from 'svelte'
import { setLocale } from '$lib/i18n'
import HeroEveryday from './HeroEveryday.svelte'

let target: HTMLDivElement
let component: ReturnType<typeof mount>

beforeEach(async () => {
  await setLocale('en', false)
  target = document.createElement('div')
  document.body.append(target)
})

afterEach(async () => {
  await unmount(component)
  target.remove()
  vi.unstubAllGlobals()
})

function preview(narrow: boolean) {
  vi.stubGlobal('matchMedia', (query: string) => ({
    matches: query.includes('max-width') ? narrow : true,
    addEventListener() {},
    removeEventListener() {}
  }))
  component = mount(HeroEveryday, { target })
  flushSync()
  return target.querySelectorAll<HTMLButtonElement>('[role="tab"]')
}

function press(tab: HTMLButtonElement, key: string) {
  tab.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }))
  flushSync()
}

describe('HeroEveryday', () => {
  it('starts with sharing and connects each preview to its section', () => {
    const tabs = preview(false)
    expect(tabs).toHaveLength(4)
    expect(target.querySelector('[role="tablist"]')).toHaveAttribute(
      'aria-orientation',
      'horizontal'
    )
    expect(tabs[0]).toHaveAttribute('aria-selected', 'true')
    const href = () =>
      target.querySelector('[role="tabpanel"] a')?.getAttribute('href')
    expect(href()).toBe('#collaboration')
    expect(target.querySelector('.ev-hud-share')).toHaveTextContent('without an account')
    press(tabs[0]!, 'ArrowRight')
    expect(href()).toBe('#space')
    const fill = target.querySelector<HTMLButtonElement>('.ev-action-btn')!
    expect(fill).toHaveAttribute('aria-pressed', 'false')
    fill.click()
    flushSync()
    expect(fill).toHaveAttribute('aria-pressed', 'true')
    expect(target.querySelector('.ev-mask-pill')).toHaveTextContent('••••••••')
    tabs[2]!.click()
    flushSync()
    expect(href()).toBe('#mail')
    press(tabs[2]!, 'End')
    expect(href()).toBe('#agents')
    target.querySelector<HTMLButtonElement>('.ticket-reject')!.click()
    flushSync()
    expect(target.querySelector('.window-outcome')).toHaveTextContent(
      'Rejected'
    )
  })

  it('follows the vertical layout including wraparound and Home', () => {
    const tabs = preview(true)
    expect(target.querySelector('[role="tablist"]')).toHaveAttribute(
      'aria-orientation',
      'vertical'
    )
    press(tabs[0]!, 'ArrowDown')
    expect(tabs[1]).toHaveFocus()
    press(tabs[1]!, 'Home')
    press(tabs[0]!, 'ArrowUp')
    expect(tabs[3]).toHaveFocus()
    expect(tabs[3]).toHaveAttribute('aria-selected', 'true')
  })

  it('mirrors the horizontal keys in RTL', async () => {
    await setLocale('ar', false)
    const tabs = preview(false)
    press(tabs[0]!, 'ArrowLeft')
    expect(tabs[1]).toHaveFocus()
    press(tabs[1]!, 'ArrowRight')
    expect(tabs[0]).toHaveFocus()
  })
})
