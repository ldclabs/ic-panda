import { test } from 'node:test'
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { IDL } from '@icp-sdk/core/candid'
import { prunePass } from './cose-prune.mjs'

const cursor = (n) => [Uint8Array.of(n)]

test('CLI uses the selected icp identity and decodes the Candid reply', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'cose-prune-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const cursorType = IDL.Opt(IDL.Vec(IDL.Nat8))
  const pageType = IDL.Record({
    next_after: cursorType,
    homes_scanned: IDL.Nat32,
    results_removed: IDL.Nat32
  })
  const reply = IDL.encode([pageType], [{ next_after: [], homes_scanned: 1, results_removed: 3 }])
  writeFileSync(
    join(dir, 'icp'),
    [
      '#!/usr/bin/env node',
      "require('node:fs').writeFileSync(process.env.ICP_ARGS_LOG, JSON.stringify(process.argv.slice(2)))",
      `console.log('${Buffer.from(reply).toString('hex')}')`
    ].join('\n'),
    { mode: 0o755 }
  )
  const argsLog = join(dir, 'args.json')
  const afterHex = '0102030405060708090a0b0c'
  const output = execFileSync(
    process.execPath,
    [
      join(import.meta.dirname, 'cose-prune.mjs'),
      '--canister',
      'aaaaa-aa',
      '--host',
      'http://127.0.0.1:8000',
      '--identity',
      'controller',
      '--after',
      afterHex
    ],
    {
      encoding: 'utf8',
      env: { ...process.env, PATH: `${dir}:${process.env.PATH}`, ICP_ARGS_LOG: argsLog }
    }
  )
  const args = JSON.parse(readFileSync(argsLog, 'utf8'))
  assert.deepEqual(args.slice(0, 4), ['canister', 'call', 'aaaaa-aa', 'prune_executions'])
  assert.deepEqual(IDL.decode([cursorType], Uint8Array.from(Buffer.from(args[4], 'hex'))), [
    [Uint8Array.from(Buffer.from(afterHex, 'hex'))]
  ])
  assert.equal(args[args.indexOf('--identity') + 1], 'controller')
  assert.equal(args[args.indexOf('--root-key') + 1], 'fetch')
  assert.match(output, /removed 3 expired results/)
})

test('CLI rejects --after cursors that are not 12-byte hex account IDs', () => {
  assert.throws(
    () =>
      execFileSync(
        process.execPath,
        [join(import.meta.dirname, 'cose-prune.mjs'), '--canister', 'aaaaa-aa', '--after', 'ab'],
        { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }
      ),
    /24 hex characters/
  )
})

test('follows next_after until a short page ends the pass', async () => {
  const calls = []
  const pages = [
    { next_after: cursor(1), homes_scanned: 64, results_removed: 5 },
    { next_after: cursor(2), homes_scanned: 64, results_removed: 0 },
    { next_after: [], homes_scanned: 3, results_removed: 2 }
  ]
  const cose = { prune_executions: async (after) => (calls.push(after), pages.shift()) }
  const logged = []
  assert.deepEqual(await prunePass(cose, [], (page) => logged.push(page.next_after)), {
    pages: 3,
    removed: 7
  })
  assert.deepEqual(calls, [[], cursor(1), cursor(2)])
  // main prints each logged cursor so an interrupted pass can resume there.
  assert.deepEqual(logged, [cursor(1), cursor(2), []])
})

test('names the cursor to resume from when a page fails', async () => {
  let first = true
  const cose = {
    prune_executions: async () => {
      if (first) {
        first = false
        return { next_after: cursor(0xab), homes_scanned: 64, results_removed: 0 }
      }
      throw new Error('boundary node timeout')
    }
  }
  await assert.rejects(prunePass(cose), /\(resume with --after ab\)$/)
})
