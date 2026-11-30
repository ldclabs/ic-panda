import { flushSync, mount, unmount } from 'svelte'
import { expect, it, vi } from 'vitest'
import AgentPlayground from './AgentPlayground.svelte'

it('reports the signature request that ran even if its grant changes afterward', async () => {
  vi.useFakeTimers()
  vi.stubGlobal('matchMedia', () => ({ matches: false }))
  const target = document.createElement('div')
  const component = mount(AgentPlayground, { target })
  try {
    flushSync()
    target.querySelector<HTMLButtonElement>('.lab-go')!.click()
    // Each of the five simulated calls takes 380 ms to start and 520 ms to finish.
    await vi.advanceTimersByTimeAsync(5 * (380 + 520))
    expect([...target.querySelectorAll('.lab-steps .call')].at(-1)).toHaveTextContent(
      'Waiting for your approval'
    )
    const grant = [...target.querySelectorAll('label')].find((label) =>
      label.textContent.includes('attest.request')
    )
    grant!.querySelector('input')!.click()
    await vi.runAllTimersAsync()
    flushSync()
    expect(target.querySelector('.lab-steps li:last-child')).toHaveTextContent(
      'submitted an approval request'
    )
  } finally {
    await unmount(component)
    vi.unstubAllGlobals()
    vi.useRealTimers()
  }
})
