// Controller/governance maintenance helper for dmsg_cose: page through
// prune_executions until the pass ends. Routine cleanup runs automatically via
// an on-demand timer and piggyback pruning; manual calls require a controller
// or SNS governance identity (e.g. via `icp canister call dmsg_cose prune_executions '(null)'`).
import { Actor, AnonymousIdentity, HttpAgent } from '@icp-sdk/core/agent'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { parseArgs } from 'node:util'

// The one method used, as in src/dmsg_cose/dmsg_cose.did.
const idlFactory = ({ IDL }) =>
  IDL.Service({
    prune_executions: IDL.Func(
      [IDL.Opt(IDL.Vec(IDL.Nat8))],
      [
        IDL.Record({
          next_after: IDL.Opt(IDL.Vec(IDL.Nat8)),
          homes_scanned: IDL.Nat32,
          results_removed: IDL.Nat32
        })
      ],
      []
    )
  })

const hex = (bytes) => Buffer.from(bytes).toString('hex')

/** Run one cleanup pass from `after` (an `opt blob` cursor) to its end. */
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
      after: { type: 'string' }
    }
  })
  if (!values.canister)
    throw new Error(
      'Usage: node scripts/cose-prune.mjs --canister <dmsg_cose ID> [--host URL] [--after HEX]'
    )
  const url = new URL(values.host)
  const local = ['localhost', '127.0.0.1'].includes(url.hostname)
  if (url.protocol !== 'https:' && !local) throw new Error('HTTPS host required')
  const agent = await HttpAgent.create({
    host: url.origin,
    identity: new AnonymousIdentity(),
    // Only a local replica has a root key of its own.
    shouldFetchRootKey: local
  })
  const cose = Actor.createActor(idlFactory, { agent, canisterId: values.canister })
  const after = values.after ? [Uint8Array.from(Buffer.from(values.after, 'hex'))] : []
  // Name the cursor after every full page, so an interrupted pass can resume.
  const { pages, removed } = await prunePass(cose, after, (page) => {
    if (page.next_after.length) console.error(`Done up to --after ${hex(page.next_after[0])}`)
  })
  console.log(`Scanned ${pages} pages and removed ${removed} expired results.`)
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href)
  main().catch((error) => {
    console.error(error.message)
    process.exitCode = 1
  })
