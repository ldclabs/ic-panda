import { constants } from 'node:fs'
import { open } from 'node:fs/promises'
import { DaemonError } from './error.ts'

/** Read a local regular file with a strict byte bound; rejects directories, FIFOs, sockets, and device nodes without blocking. */
export async function readRegularFile(path: string, maxBytes: number, quotaMessage = 'File exceeds size limit'): Promise<Buffer> {
  const flags = constants.O_RDONLY | ('O_NONBLOCK' in constants ? constants.O_NONBLOCK : 0)
  const handle = await open(path, flags)
  try {
    const info = await handle.stat()
    if (!info.isFile()) throw new DaemonError('INVALID_INPUT', 'Not a regular file')
    if (info.size > maxBytes) throw new DaemonError('QUOTA_EXCEEDED', quotaMessage)
    const chunks: Buffer[] = []
    let total = 0
    const scratch = Buffer.allocUnsafe(Math.min(65_536, Math.max(4096, maxBytes + 1)))
    while (true) {
      const limit = Math.min(scratch.length, maxBytes + 1 - total)
      const { bytesRead } = await handle.read(scratch, 0, limit, null)
      if (bytesRead === 0) break
      total += bytesRead
      if (total > maxBytes) throw new DaemonError('QUOTA_EXCEEDED', quotaMessage)
      chunks.push(Buffer.from(scratch.subarray(0, bytesRead)))
    }
    return chunks.length === 1 ? chunks[0] : Buffer.concat(chunks, total)
  } finally {
    await handle.close().catch(() => {})
  }
}

export async function readRegularText(path: string, maxBytes: number, quotaMessage?: string): Promise<string> {
  return (await readRegularFile(path, maxBytes, quotaMessage)).toString('utf8')
}
