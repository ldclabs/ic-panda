import * as matchers from '@testing-library/jest-dom/matchers'
import 'cross-fetch/polyfill'
import { readFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { expect } from 'vitest'

expect.extend(matchers)

// Serve Vite's catalog asset URLs from disk inside jsdom.
const fetchNetwork = globalThis.fetch
globalThis.fetch = async (input, init) => {
  const path = typeof input === 'string' ? input.split('?', 1)[0] : undefined
  if (
    path &&
    /^\/src\/lib\/i18n\/messages\/locale-[\w-]+\.json$/.test(path)
  ) {
    const json = await readFile(resolve(`.${path}`), 'utf8')
    return new Response(json, {
      headers: { 'Content-Type': 'application/json' }
    })
  }
  return fetchNetwork(input, init)
}
