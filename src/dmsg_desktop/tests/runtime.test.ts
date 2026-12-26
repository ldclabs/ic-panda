import assert from 'node:assert/strict'
import { test } from 'node:test'
import { requireRuntimeVersion, resolveRuntime } from '../src/main/runtime.ts'

test('a desktop beta cannot attach to an older stable daemon or an earlier beta', () => {
  assert.throws(() => requireRuntimeVersion('1.2.4', '1.3.0-beta.1'), /needs daemon/)
  assert.throws(() => requireRuntimeVersion('1.3.0-beta.2', '1.3.0-beta.10'), /needs daemon/)
  assert.throws(() => requireRuntimeVersion(undefined, '1.3.0'), /unknown/)
  requireRuntimeVersion('1.3.0-beta.10', '1.3.0-beta.2')
  requireRuntimeVersion('1.3.0', '1.3.0-beta.10')
  requireRuntimeVersion('1.3.0', '1.3.0')
})

test('every start runs dmsg install and passes on what it did', async () => {
  const reports = [
    { action: 'current', path: '/home/bin/dmsg', version: '2.2.8' },
    { action: 'homebrew', path: '/opt/homebrew/bin/dmsg', version: '2.2.9' }
  ]
  const calls: string[][] = []
  const runner = async (_file: string, args: string[]) => ({ stdout: `installing\n${JSON.stringify(reports[calls.push(args) - 1])}\n` })
  assert.deepEqual(await resolveRuntime(true, '/app', runner), { binary: '/home/bin/dmsg', action: 'current', version: '2.2.8' })
  // An unchanged app asks again: the signature check and who manages the binary are not remembered.
  assert.deepEqual(await resolveRuntime(true, '/app', runner), { binary: '/opt/homebrew/bin/dmsg', action: 'homebrew', version: '2.2.9' })
  assert.deepEqual(calls, [['--json', 'install'], ['--json', 'install']])
})
