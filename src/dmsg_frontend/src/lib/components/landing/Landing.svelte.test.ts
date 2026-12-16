import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushSync, mount, unmount } from 'svelte'
import {
  ANDROID_APK,
  APP_STORE,
  GOOGLE_PLAY,
  MAC_APP,
  WINDOWS_APP
} from '$lib/downloads'
import { setLocale } from '$lib/i18n'
import Landing from './Landing.svelte'

vi.mock('$app/navigation', () => ({ replaceState: vi.fn() }))
vi.mock('$app/state', () => ({ page: { state: {} } }))

let target: HTMLDivElement
let component: ReturnType<typeof mount>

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
    'ResizeObserver',
    class {
      observe() {}
      disconnect() {}
    }
  )
  vi.stubGlobal('matchMedia', (query: string) => ({
    matches: query.includes('reduced-motion'),
    addEventListener() {},
    removeEventListener() {}
  }))
  target = document.createElement('div')
  document.body.append(target)
})

afterEach(async () => {
  await unmount(component)
  target.remove()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

function show(agent: string, touch = 0) {
  vi.stubGlobal('navigator', { userAgent: agent, maxTouchPoints: touch })
  component = mount(Landing, { target })
  flushSync()
}

describe('Landing', () => {
  it.each([
    ['Macintosh', 0, MAC_APP, 'Apple Silicon'],
    ['Windows', 0, WINDOWS_APP, 'x64'],
    ['Macintosh', 5, APP_STORE, 'App Store'],
    ['Android', 5, GOOGLE_PLAY, 'Google Play']
  ] as const)(
    'puts the matching package first on %s with %i touch points',
    (agent, touch, href, label) => {
      show(agent, touch)
      const first = target.querySelector('.release-apps li:first-child a')
      expect(first).toHaveAttribute('href', href)
      expect(first).toHaveTextContent(label)
      for (const link of target.querySelectorAll('.smart-cta-btn')) {
        expect(link).toHaveAttribute('href', href)
        expect(link).toHaveTextContent(label)
      }
      if (href === GOOGLE_PLAY) {
        const directApk = target.querySelector('.release-apps li:first-child .release-alt-link')
        expect(directApk).toHaveAttribute('href', ANDROID_APK)
        expect(directApk).toHaveTextContent('Direct APK')
      }
    }
  )

  it('keeps the platform list for Linux and selects the shell installer', () => {
    show('Linux')
    expect(target.querySelector('.smart-cta-btn')).toHaveAttribute(
      'href',
      '/#release'
    )
    expect(target.querySelector('.release-apps .preferred')).toBeNull()
    expect(
      target.querySelector('.install-tabs [aria-pressed=true]')
    ).toHaveTextContent('Linux')
  })

  it('preserves the visible section through a language change', async () => {
    show('Macintosh')
    const scroll = vi.spyOn(window, 'scrollBy').mockImplementation(() => {})
    const section = target.querySelector('#release')!
    vi.spyOn(section, 'getBoundingClientRect').mockImplementation(() => {
      const top = section.textContent.includes('免费下载') ? 590 : 88
      return new DOMRect(0, top, 375, 1600)
    })
    await setLocale('zh', false)
    await new Promise(requestAnimationFrame)
    expect(scroll).toHaveBeenCalledWith({ top: 502, behavior: 'instant' })
  })

  it('describes the available developer demos in both languages', async () => {
    show('Macintosh')
    const band = target.querySelector('.dev-band')!
    expect(band.querySelector('#wallets')).toBeNull()
    expect(band).not.toHaveTextContent(/multisig|shared funds/i)
    await setLocale('zh', false)
    flushSync()
    expect(band.querySelector('h2')).toHaveTextContent('网页签名')
    expect(band).not.toHaveTextContent(/多签|共同管理资金/)
  })

  it('keeps the developer band heading outside summary and expands for deep links', async () => {
    const scrollIntoView = vi.fn()
    const origScrollIntoView = HTMLElement.prototype.scrollIntoView
    HTMLElement.prototype.scrollIntoView = scrollIntoView
    location.hash = '#terminal'
    try {
      show('Macintosh')
      const heading = target.querySelector('#dev-band-title')!
      expect(heading.tagName).toBe('H2')
      expect(heading.closest('summary')).toBeNull()
      const toggle = heading.querySelector<HTMLButtonElement>('button')!
      await vi.waitFor(() => {
        expect(toggle).toHaveAttribute('aria-expanded', 'true')
        expect(scrollIntoView).toHaveBeenCalled()
      })
      expect(target.querySelector('#dev-band-demos')).not.toHaveAttribute(
        'hidden'
      )
      toggle.click()
      flushSync()
      expect(toggle).toHaveAttribute('aria-expanded', 'false')
      expect(target.querySelector('#dev-band-demos')).toHaveAttribute(
        'hidden',
        'until-found'
      )
    } finally {
      HTMLElement.prototype.scrollIntoView = origScrollIntoView
      location.hash = ''
    }
  })
})
