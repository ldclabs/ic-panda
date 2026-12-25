import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { readRegularFile, readRegularText } from '../src/main/local-file.ts'

test('readRegularFile reads bounded regular files and rejects directories, oversized files and FIFOs', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'dmsg-local-file-'))
  try {
    const ok = join(dir, 'sample.txt')
    writeFileSync(ok, 'hello world')
    assert.equal(await readRegularText(ok, 64), 'hello world')
    assert.equal((await readRegularFile(ok, 11)).length, 11)
    await assert.rejects(readRegularFile(ok, 5, 'Too large'), { code: 'QUOTA_EXCEEDED', message: 'Too large' })

    const sub = join(dir, 'nested')
    mkdirSync(sub)
    await assert.rejects(readRegularFile(sub, 64), (error: any) => error.code === 'INVALID_INPUT' || error.code === 'EISDIR')

    if (process.platform !== 'win32') {
      const fifo = join(dir, 'pipe.fifo')
      execFileSync('mkfifo', [fifo])
      await assert.rejects(readRegularFile(fifo, 64), { code: 'INVALID_INPUT' })
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
