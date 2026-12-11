import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushSync, mount, unmount } from 'svelte'
import { setLocale } from '$lib/i18n'
import ShareSandbox from './ShareSandbox.svelte'

let target: HTMLDivElement
let component: ReturnType<typeof mount> | undefined

beforeEach(async () => {
  await setLocale('en', false)
  target = document.createElement('div')
  document.body.append(target)
})

afterEach(async () => {
  if (component) await unmount(component)
  component = undefined
  target.remove()
  vi.restoreAllMocks()
})

describe('ShareSandbox live in-browser share verification', () => {
  it('renders presets, reveals concealed fields, inspects server ciphertext, and flags tampered #key fragments', async () => {
    component = mount(ShareSandbox, { target })
    flushSync()

    await vi.waitFor(() => {
      flushSync()
      expect(
        target.querySelector('[data-testid="sandbox-decrypted-view"]')
      ).toHaveTextContent('Q1 Partnership Summary')
    })

    // Switch to Wi-Fi preset and toggle Reveal/Hide on concealed field
    const presetButtons =
      target.querySelectorAll<HTMLButtonElement>('.sb-presets button')
    expect(presetButtons).toHaveLength(3)

    presetButtons[1]!.click()
    flushSync()
    await vi.waitFor(() => {
      flushSync()
      const view = target.querySelector(
        '[data-testid="sandbox-decrypted-view"]'
      )
      expect(view).toHaveTextContent('Studio Wi-Fi & NAS')
      expect(view).toHaveTextContent('Studio-5G')
      expect(view).not.toHaveTextContent('Friday-Design-Room')
    })

    const revealBtn = target.querySelector<HTMLButtonElement>('.sb-reveal-btn')!
    expect(revealBtn).toHaveAttribute('aria-pressed', 'false')
    revealBtn.click()
    flushSync()
    expect(revealBtn).toHaveAttribute('aria-pressed', 'true')
    expect(
      target.querySelector('[data-testid="sandbox-decrypted-view"]')
    ).toHaveTextContent('Friday-Design-Room')

    // Switch to custom note preset and edit text
    presetButtons[2]!.click()
    flushSync()
    const textarea = target.querySelector<HTMLTextAreaElement>('.sb-textarea')!
    textarea.value = 'Meet at Gate B at 18:00'
    textarea.dispatchEvent(new Event('input', { bubbles: true }))
    flushSync()
    await vi.waitFor(() => {
      flushSync()
      expect(
        target.querySelector('[data-testid="sandbox-decrypted-view"]')
      ).toHaveTextContent('Meet at Gate B at 18:00')
    })

    // Inspect what the server sees without #key (never reveals plaintext)
    const modeButtons = target.querySelectorAll<HTMLButtonElement>(
      '.sb-mode-switch button'
    )
    expect(modeButtons).toHaveLength(3)

    modeButtons[1]!.click()
    flushSync()
    const serverView = target.querySelector(
      '[data-testid="sandbox-server-view"]'
    )
    expect(serverView).toHaveTextContent('AES-256-GCM')
    expect(serverView).not.toHaveTextContent('Meet at Gate B')

    // Test wrong #key tamper rejection
    modeButtons[2]!.click()
    flushSync()
    await vi.waitFor(() => {
      flushSync()
      expect(
        target.querySelector('[data-testid="sandbox-tamper-alert"]')
      ).not.toBeNull()
    })
    expect(
      target.querySelector('[data-testid="sandbox-decrypted-view"]')
    ).toBeNull()
  })
})
