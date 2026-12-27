import { flushSync, mount, unmount } from 'svelte'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { setLocale } from '$lib/i18n'
import { mockStorage } from '$lib/i18n/test-storage'

const mockPage = {
  url: new URL('https://panda.fans/')
}

vi.mock('$app/environment', () => ({
  browser: true
}))

vi.mock('$app/state', () => ({
  get page() {
    return mockPage
  }
}))

import DomainSunsetBanner from './DomainSunsetBanner.svelte'

describe('DomainSunsetBanner', () => {
  let target: HTMLDivElement

  beforeEach(async () => {
    mockStorage()
    await setLocale('en', false)
    mockPage.url = new URL('https://panda.fans/')
    target = document.createElement('div')
    document.body.appendChild(target)
  })

  afterEach(() => {
    target.remove()
    vi.restoreAllMocks()
  })

  it('renders nothing on pandadao.org', () => {
    const component = mount(DomainSunsetBanner, {
      target,
      props: { hostname: 'pandadao.org' }
    })
    flushSync()
    expect(target.querySelector('aside')).toBeNull()
    unmount(component)
  })

  it('renders a collapsed migration checklist on panda.fans homepage', () => {
    mockPage.url = new URL('https://panda.fans/#projects')
    const component = mount(DomainSunsetBanner, {
      target,
      props: { hostname: 'panda.fans' }
    })
    flushSync()

    const aside = target.querySelector('aside')
    expect(aside).not.toBeNull()
    expect(aside?.getAttribute('aria-label')).toBe('Domain migration notice')

    const primaryLink = aside?.querySelector('a[href^="https://pandadao.org"]')
    expect(primaryLink?.getAttribute('href')).toBe(
      'https://pandadao.org/#projects'
    )

    const details = aside?.querySelector('details')
    expect(details?.open).toBe(false)
    expect(aside?.querySelector('a[href="/_/airdrop"]')).not.toBeNull()

    unmount(component)
  })

  it('expands the migration checklist on panda.fans/_/airdrop and links root', () => {
    mockPage.url = new URL('https://panda.fans/_/airdrop')
    const component = mount(DomainSunsetBanner, {
      target,
      props: { hostname: 'panda.fans' }
    })
    flushSync()

    const aside = target.querySelector('aside')
    const details = aside?.querySelector('details')
    expect(details?.open).toBe(true)

    const primaryLink = aside?.querySelector('a[href^="https://pandadao.org"]')
    expect(primaryLink?.getAttribute('href')).toBe('https://pandadao.org/')
    expect(aside?.querySelector('a[href="/_/airdrop"]')).toBeNull()

    unmount(component)
  })

  it('localizes copy in Chinese and Arabic RTL', async () => {
    const component = mount(DomainSunsetBanner, {
      target,
      props: { hostname: 'panda.fans' }
    })
    flushSync()

    await setLocale('zh', false)
    flushSync()
    expect(target.textContent).toContain('2027 年 2 月 17 日')
    expect(target.textContent).toContain('前往 pandadao.org')

    await setLocale('ar', false)
    flushSync()
    expect(document.documentElement.dir).toBe('rtl')
    expect(target.textContent).toContain('17 فبراير 2027')
    expect(target.textContent).toContain('افتح pandadao.org')

    unmount(component)
  })
})
