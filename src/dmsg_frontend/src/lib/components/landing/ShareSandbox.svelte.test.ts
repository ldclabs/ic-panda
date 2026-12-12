import { webcrypto } from 'node:crypto'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flushSync, mount, unmount } from 'svelte'
import { setLocale } from '$lib/i18n'
import * as sandbox from '$lib/share/sandbox-seal'
import ShareSandbox from './ShareSandbox.svelte'

let target: HTMLDivElement
let component: ReturnType<typeof mount>

beforeEach(async () => {
  await setLocale('en', false)
  vi.stubGlobal('crypto', webcrypto)
  target = document.createElement('div')
  document.body.append(target)
  component = mount(ShareSandbox, { target })
  flushSync()
})

afterEach(async () => {
  await unmount(component)
  target.remove()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

function click(selector: string, index = 0) {
  target.querySelectorAll<HTMLButtonElement>(selector)[index]!.click()
  flushSync()
}

function typeNote(text: string) {
  const input = target.querySelector('textarea')!
  input.value = text
  input.dispatchEvent(new Event('input', { bubbles: true }))
  flushSync()
}

async function encrypt() {
  click('.sb-encrypt')
  await vi.waitFor(() =>
    expect(target.querySelector('.sb-server-view')).not.toBeNull()
  )
}

function expectNoResult() {
  expect(
    target.querySelector(
      '.sb-url, .sb-verified, .sb-mode-switch, .sb-cta-bar, .sb-tamper-alert[data-testid]'
    )
  ).toBeNull()
}

describe('ShareSandbox', () => {
  it('requires a click and compares three views of one real encryption', async () => {
    expectNoResult()
    await encrypt()
    const id = target.querySelector('.sb-url')!.textContent
    const server = target.querySelector('.sb-server-view')!
    expect(server.querySelector('.sb-cipher-dump')?.textContent).toMatch(
      /^[0-9a-f]{48}…$/
    )
    expect(server).not.toHaveTextContent('Q1 Partnership Summary')
    expect(target.querySelector('.sb-cta-bar a')).toHaveAttribute(
      'href',
      '#release'
    )

    click('.sb-mode-switch button', 1)
    expect(target.querySelector('.sb-opened-card')).toHaveTextContent(
      'Q1 Partnership Summary'
    )
    expect(target.querySelector('.sb-verified')).toHaveTextContent(
      'Decrypted and verified'
    )
    click('.sb-mode-switch button', 2)
    expect(
      target.querySelector('[data-testid="sandbox-tamper-alert"]')
    ).toHaveAttribute('role', 'alert')
    expect(target.querySelector('.sb-url')!.textContent).not.toBe(id)
    expect(target.querySelector('.sb-opened-card')).toBeNull()
    click('.sb-mode-switch button', 1)
    expect(target.querySelector('.sb-url')!.textContent).toBe(id)
  })

  it('reveals concealed fields only on request and hides them on a new seal', async () => {
    click('.sb-presets button', 1)
    await encrypt()
    click('.sb-mode-switch button', 1)
    const view = target.querySelector('.sb-opened-card')!
    expect(view).toHaveTextContent('Studio-5G')
    expect(view).not.toHaveTextContent('Friday-Design-Room')
    click('.sb-reveal-btn')
    expect(view).toHaveTextContent('Friday-Design-Room')
    await encrypt()
    click('.sb-mode-switch button', 1)
    expect(target.querySelector('.sb-reveal-btn')).toHaveAttribute(
      'aria-pressed',
      'false'
    )
    expect(target.querySelector('.sb-opened-card')).not.toHaveTextContent(
      'Friday-Design-Room'
    )
  })

  it('does not report success or tamper rejection without WebCrypto', async () => {
    vi.stubGlobal('crypto', undefined)
    click('.sb-encrypt')
    await vi.waitFor(() =>
      expect(target.querySelector('[role=alert]')).not.toBeNull()
    )
    expectNoResult()
  })

  it('drops the old result on edit and retains the draft for retry', async () => {
    click('.sb-presets button', 2)
    typeNote('   ')
    expect(target.querySelector('.sb-encrypt')).toBeDisabled()
    typeNote('First message')
    await encrypt()
    click('.sb-mode-switch button', 1)
    expect(target.querySelector('.sb-opened-card')).toHaveTextContent(
      'First message'
    )
    typeNote('New message')
    expectNoResult()
    vi.spyOn(sandbox, 'sealSandboxDocument').mockRejectedValueOnce(
      new Error('unavailable')
    )
    click('.sb-encrypt')
    await vi.waitFor(() =>
      expect(target.querySelector('[role=alert]')).not.toBeNull()
    )
    expectNoResult()
    expect(target.querySelector('textarea')).toHaveValue('New message')
    await encrypt()
    click('.sb-mode-switch button', 1)
    expect(target.querySelector('.sb-opened-card')).toHaveTextContent(
      'New message'
    )
    click('.sb-edit')
    await vi.waitFor(() =>
      expect(target.querySelector('textarea')).toHaveFocus()
    )
    expectNoResult()
    expect(target.querySelector('textarea')).toHaveValue('New message')
  })

  it('returns focus to the active preset button when editing a non-custom sample', async () => {
    click('.sb-presets button', 1)
    await encrypt()
    click('.sb-edit')
    await vi.waitFor(() =>
      expect(target.querySelectorAll('.sb-presets button')[1]).toHaveFocus()
    )
    expectNoResult()
  })

  it('ignores late results after switching presets and clears localized results', async () => {
    const previous = await sandbox.sealSandboxDocument('stale.md', 'Old text')
    let finish!: (bundle: typeof previous) => void
    vi.spyOn(sandbox, 'sealSandboxDocument').mockReturnValueOnce(
      new Promise((resolve) => {
        finish = resolve
      })
    )
    click('.sb-encrypt')
    expect(target.querySelector('.sb-encrypt')).toBeDisabled()
    click('.sb-presets button', 1)
    finish(previous)
    await encrypt()
    click('.sb-mode-switch button', 1)
    expect(target.querySelector('.sb-opened-card')).toHaveTextContent(
      'Studio-5G'
    )
    await setLocale('zh', false)
    flushSync()
    expectNoResult()
  })

  it('reports unexpected errors during the wrong-key test instead of claiming rejection', async () => {
    const open = sandbox.openSandboxShare
    vi.spyOn(sandbox, 'openSandboxShare')
      .mockImplementationOnce(open)
      .mockRejectedValueOnce(new Error('unavailable'))
    click('.sb-encrypt')
    await vi.waitFor(() =>
      expect(target.querySelector('[role=alert]')).not.toBeNull()
    )
    expectNoResult()
  })
})
