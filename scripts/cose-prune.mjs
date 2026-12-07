// Controller/governance maintenance helper for dmsg_cose: page through
// prune_executions until the pass ends. Routine cleanup runs automatically via
// an on-demand timer and piggyback pruning; manual calls require a controller
// or SNS governance identity (e.g. via `icp canister call dmsg_cose prune_executions '(null)'`).
import { IDL } from '@icp-sdk/core/candid'
import { execFileSync } from 'node:child_process'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { parseArgs } from 'node:util'

// The one method used, as in src/dmsg_cose/dmsg_cose.did.
const cursorType = IDL.Opt(IDL.Vec(IDL.Nat8))
const pageType = IDL.Record({
  next_after: cursorType,
  homes_scanned: IDL.Nat32,
  results_removed: IDL.Nat32
})

const hex = (bytes) => Buffer.from(bytes).toString('hex')

const parseCursor = (value) => {
  if (!/^[0-9a-fA-F]{24}$/.test(value)) {
    throw new Error('--after must be 24 hex characters (12-byte account ID)')
  }
  return Uint8Array.from(Buffer.from(value, 'hex'))
}

/**
 * Run one cleanup pass to its end. `dmsg_cose` tracks its internal cursors,
 * so re-running after an interruption continues automatically; `after` is
 * forwarded for interface compatibility.
 */
export async function prunePass(cose, after = [], log = () => {}) {
  let pages = 0
  let removed = 0
  do {
    let page
    try {
      page = await cose.prune_executions(after)
    } catch (error) {
      // Resume from the last finished page with --after.
      error.message += after.length ? ` (resume with --after ${hex(after[0])})` : ''
      throw error
    }
    pages += 1
    removed += page.results_removed
    log(page)
    after = page.next_after
  } while (after.length > 0)
  return { pages, removed }
}

async function main() {
  const { values } = parseArgs({
    options: {
      canister: { type: 'string' },
      host: { type: 'string', default: 'https://icp-api.io' },
      identity: { type: 'string' },
      after: { type: 'string' }
    }
  })
  if (!values.canister)
    throw new Error(
      'Usage: node scripts/cose-prune.mjs --canister <dmsg_cose ID> [--identity NAME] [--host URL] [--after HEX]'
    )
  const url = new URL(values.host)
  const local = ['localhost', '127.0.0.1'].includes(url.hostname)
  if (url.protocol !== 'https:' && !local) throw new Error('HTTPS host required')
  // icp signs with the selected controller identity, including keychain-backed identities.
  const cose = {
    prune_executions(after) {
      const reply = execFileSync(
        'icp',
        [
          'canister',
          'call',
          values.canister,
          'prune_executions',
          hex(IDL.encode([cursorType], [after])),
          '--args-format',
          'hex',
          '--output',
          'hex',
          '--candid',
          resolve(import.meta.dirname, '../src/dmsg_cose/dmsg_cose.did'),
          '--network',
          url.origin,
          '--root-key',
          local ? 'fetch' : 'mainnet',
          ...(values.identity ? ['--identity', values.identity] : [])
        ],
        { encoding: 'utf8', stdio: ['inherit', 'pipe', 'inherit'] }
      )
      return IDL.decode([pageType], Uint8Array.from(Buffer.from(reply.trim(), 'hex')))[0]
    }
  }
  const after = values.after ? [parseCursor(values.after)] : []
  // Log progress after every full page; COSE tracks remaining work internally.
  const { pages, removed } = await prunePass(cose, after, (page) => {
    if (page.next_after.length) console.error(`Done up to ${hex(page.next_after[0])}`)
  })
  console.log(`Scanned ${pages} pages and removed ${removed} expired results.`)
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href)
  main().catch((error) => {
    console.error(error.message)
    process.exitCode = 1
  })
