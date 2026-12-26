import { createSubscriber } from 'svelte/reactivity'

/** A file or folder to show in the library; the Files view clears it once shown. */
export const fileFocus = $state<{ id: string | null; folder: string | null }>({ id: null, folder: null })

/** An item to open in the vault, set by the command palette; the vault clears it once open. */
export const vaultFocus = $state<{ id: string | null }>({ id: null })

/** One connection notice per window; no account data or request parameters. */
export const network = $state<{ state: 'idle' | 'recovering' | 'offline' }>({ state: 'idle' })

export function openVault(id?: string) {
  vaultFocus.id = id ?? null
  location.hash = '/vault'
}

export function openFile(id?: string) {
  fileFocus.id = id ?? null
  location.hash = '/files'
}

let clockNow = Date.now()
const subscribeSecond = createSubscriber((update) => {
  clockNow = Date.now()
  const timer = setInterval(() => {
    clockNow = Date.now()
    update()
  }, 1000)
  return () => clearInterval(timer)
})

/** Demand-driven shared 1-second reactive clock; ticks only while at least one view reads it. */
export function nowSecond(): number {
  subscribeSecond()
  return clockNow
}
