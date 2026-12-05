import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { get } from 'svelte/store'
import { mockStorage } from './test-storage'
beforeEach(() => mockStorage())

afterEach(() => {
  vi.restoreAllMocks()
  vi.resetModules()
  vi.unstubAllGlobals()
})

describe('catalog download failures', () => {
  it.each([
    ['network failure', () => Promise.reject(new Error('offline'))],
    [
      'HTML fallback',
      () =>
        Promise.resolve(
          new Response('<!doctype html>', {
            headers: { 'Content-Type': 'text/html' }
          })
        )
    ]
  ])('keeps the last language and retries after %s', async (_, failedFetch) => {
    vi.resetModules()
    const fetcher = vi
      .spyOn(globalThis, 'fetch')
      .mockImplementationOnce(failedFetch)
    const { setLocale, locale, t } = await import('./index')
    await setLocale('en')
    await expect(setLocale('fr')).rejects.toThrow()
    expect(get(locale)).toBe('en')
    expect(get(t)('commonLanguage')).toBe('Language')
    await setLocale('fr')
    expect(fetcher).toHaveBeenCalledTimes(2)
    expect(get(locale)).toBe('fr')
    expect(get(t)('commonLanguage')).toBe('Langue')
  })

  it('renders English when the preferred catalog cannot load without erasing the preference', async () => {
    vi.resetModules()
    vi.spyOn(globalThis, 'fetch').mockRejectedValueOnce(new Error('offline'))
    const { initLocale, locale, LOCALE_STORAGE_KEY } = await import('./index')
    localStorage.setItem(LOCALE_STORAGE_KEY, 'fr')
    await expect(initLocale()).resolves.toBeUndefined()
    expect(get(locale)).toBe('en')
    expect(document.documentElement.lang).toBe('en')
    expect(localStorage.getItem(LOCALE_STORAGE_KEY)).toBe('fr')
  })
})

// Control when the download settles; a warm catalog does not exercise this race.
it('ignores a late startup failure after a newer language was selected', async () => {
  vi.resetModules()
  let rejectDownload!: (reason: Error) => void
  let started!: () => void
  const loading = new Promise<void>((resolve) => {
    started = resolve
  })
  vi.spyOn(globalThis, 'fetch').mockImplementationOnce(() => {
    started()
    return new Promise((_, reject) => {
      rejectDownload = reject
    })
  })
  const { initLocale, setLocale, locale, LOCALE_STORAGE_KEY } =
    await import('./index')
  localStorage.setItem(LOCALE_STORAGE_KEY, 'fr')
  const initial = initLocale()
  await loading
  await setLocale('zh')
  rejectDownload(new Error('late network failure'))
  await initial
  expect(get(locale)).toBe('zh')
  expect(document.documentElement.dir).toBe('ltr')
  expect(localStorage.getItem(LOCALE_STORAGE_KEY)).toBe('zh')
})

it('ignores a slow successful download after a newer language was selected', async () => {
  vi.resetModules()
  const catalog = await fetch('/src/lib/i18n/messages/locale-fr.json')
  let finish!: (value: Response) => void
  let started!: () => void
  const loading = new Promise<void>((resolve) => {
    started = resolve
  })
  vi.spyOn(globalThis, 'fetch').mockImplementationOnce(() => {
    started()
    return new Promise<Response>((resolve) => {
      finish = resolve
    })
  })
  const { setLocale, locale, LOCALE_STORAGE_KEY } = await import('./index')
  const old = setLocale('fr')
  await loading
  await setLocale('ar')
  finish(catalog)
  await old
  expect(get(locale)).toBe('ar')
  expect(document.documentElement.dir).toBe('rtl')
  expect(localStorage.getItem(LOCALE_STORAGE_KEY)).toBe('ar')
})
