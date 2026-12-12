// Browser-local COSE_Encrypt0 sealer and verifier for the zero-install
// landing-page share sandbox. Uses the exact production wire formats from
// decrypt.ts (dmsg-share-file/1) and package.ts (dmsg-secret-package/1) so
// visitors exercise real AES-256-GCM AEAD opening and tamper rejection locally
// without contacting any relay.

import { encode } from 'cborg'
import {
  assemble,
  bytesHex,
  chunkAad,
  chunkNonce,
  keyFromFragment,
  manifestAad,
  openChunk,
  openManifest,
  SHARE_FORMAT,
  sha256Hex,
  type Descriptor,
  type ShareFile,
  type ShareManifest
} from './decrypt'
import {
  isSecretPackage,
  PACKAGE_MIME,
  parseSecretPackage,
  type PackageField,
  type SecretPackage
} from './package'

const PROTECTED = new Uint8Array([0xa1, 0x01, 0x03])
const encoder = new TextEncoder()
const decoder = new TextDecoder('utf-8', { fatal: true })

export type SandboxSnapshotInput = {
  type: 'login' | 'api' | 'note' | 'server'
  title: string
  fields: PackageField[]
  notes?: string
}

export type SealedSandboxBundle = {
  descriptor: Descriptor
  sealedManifest: Uint8Array
  sealedChunks: Uint8Array[]
  fragment: string
  shortUrl: string
  totalCipherBytes: number
  cipherHexPreview: string
}

export type OpenedSandboxResult = {
  file: ShareFile
  sha256: string
  secretPackage: SecretPackage | null
  textContent: string | null
}

export function base64url(bytes: Uint8Array): string {
  let binary = ''
  for (const byte of bytes) binary += String.fromCharCode(byte)
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')
}

function randomBytes(length: number): Uint8Array {
  return crypto.getRandomValues(new Uint8Array(length))
}

function encStructure(aad: Uint8Array): Uint8Array {
  return encode(['Encrypt0', PROTECTED, aad])
}

async function sealEncrypt0(
  key: Uint8Array,
  plaintext: Uint8Array,
  aad: Uint8Array,
  iv: Uint8Array
): Promise<{ sealed: Uint8Array; ciphertext: Uint8Array }> {
  const cryptoKey = await crypto.subtle.importKey(
    'raw',
    key as BufferSource,
    'AES-GCM',
    false,
    ['encrypt']
  )
  const ciphertext = new Uint8Array(
    await crypto.subtle.encrypt(
      {
        name: 'AES-GCM',
        iv: iv as BufferSource,
        additionalData: encStructure(aad) as BufferSource
      },
      cryptoKey,
      plaintext as BufferSource
    )
  )
  return {
    sealed: encode([PROTECTED, new Map([[5, iv]]), ciphertext]),
    ciphertext
  }
}

export function encodeSecretPackage(input: SandboxSnapshotInput): Uint8Array {
  const snapshotId = bytesHex(randomBytes(32))
  const json = JSON.stringify({
    format: 'dmsg-secret-package/1',
    snapshot_id: snapshotId,
    created_at: Date.now(),
    item: {
      type: input.type,
      title: input.title.trim() || 'Shared item',
      fields: input.fields,
      ...(input.notes !== undefined ? { notes: input.notes } : {})
    },
    attachments: []
  })
  const jsonBytes = encoder.encode(json)
  const out = new Uint8Array(4 + jsonBytes.length)
  new DataView(out.buffer).setUint32(0, jsonBytes.length)
  out.set(jsonBytes, 4)
  return out
}

export async function sealSandboxShare(options: {
  name: string
  mime: string
  plainBytes: Uint8Array
  maxDownloads?: number
  expiresHours?: number
}): Promise<SealedSandboxBundle> {
  const plain =
    options.plainBytes.length > 0
      ? options.plainBytes
      : encoder.encode(' ')
  const key = randomBytes(32)
  const fragment = `#${base64url(key)}`
  const shareId = bytesHex(randomBytes(32))
  const uploadId = bytesHex(randomBytes(32))
  const objectId = shareId
  const versionId = bytesHex(randomBytes(32))

  const { sealed: sealedChunk, ciphertext: chunkCiphertext } =
    await sealEncrypt0(
      key,
      plain,
      chunkAad(objectId, versionId, 0, 1, plain.length),
      chunkNonce(0)
    )
  const chunkDigest = await sha256Hex(sealedChunk)
  const plainDigest = await sha256Hex(plain)

  const manifest: ShareManifest = {
    format: SHARE_FORMAT,
    share_id: shareId,
    file: {
      id: objectId,
      version: versionId,
      name: options.name,
      mime: options.mime,
      size: plain.length,
      sha256: plainDigest,
      chunks: [
        {
          id: `${objectId}:${versionId}:0`,
          size: plain.length,
          digest: chunkDigest
        }
      ],
      key: ''
    }
  }

  const { sealed: sealedManifest, ciphertext: manifestCiphertext } =
    await sealEncrypt0(
      key,
      encode(manifest),
      manifestAad(shareId, uploadId, objectId, versionId),
      randomBytes(12)
    )
  const manifestDigest = await sha256Hex(sealedManifest)
  const now = Date.now()
  const descriptor: Descriptor = {
    status: 'available',
    share_id: shareId,
    upload_id: uploadId,
    object_id: objectId,
    version_id: versionId,
    chunks: [{ digest: chunkDigest, size: sealedChunk.length }],
    manifest: { digest: manifestDigest, size: sealedManifest.length },
    expires_at: now + (options.expiresHours ?? 24) * 3_600_000,
    max_downloads: options.maxDownloads ?? 1,
    downloads: 0,
    password: false,
    key_wrap: null,
    created_at: now
  }

  const preview = new Uint8Array(48)
  const chunkSlice = chunkCiphertext.subarray(0, 48)
  preview.set(chunkSlice, 0)
  if (chunkSlice.length < 48) {
    preview.set(
      manifestCiphertext.subarray(0, 48 - chunkSlice.length),
      chunkSlice.length
    )
  }
  const combinedPreview = bytesHex(preview)
  return {
    descriptor,
    sealedManifest,
    sealedChunks: [sealedChunk],
    fragment,
    shortUrl: `dmsg.net/s/${shareId.slice(0, 10)}…`,
    totalCipherBytes: sealedManifest.length + sealedChunk.length,
    cipherHexPreview: combinedPreview
  }
}

export async function sealSandboxSnapshot(
  input: SandboxSnapshotInput,
  limits?: { maxDownloads?: number; expiresHours?: number }
): Promise<SealedSandboxBundle> {
  return sealSandboxShare({
    name: 'snapshot.dmsg-package',
    mime: PACKAGE_MIME,
    plainBytes: encodeSecretPackage(input),
    ...limits
  })
}

export async function sealSandboxDocument(
  name: string,
  content: string,
  limits?: { maxDownloads?: number; expiresHours?: number }
): Promise<SealedSandboxBundle> {
  return sealSandboxShare({
    name,
    mime: 'text/markdown',
    plainBytes: encoder.encode(content),
    ...limits
  })
}

export async function openSandboxShare(
  bundle: SealedSandboxBundle,
  fragmentOverride?: string
): Promise<OpenedSandboxResult> {
  const key = keyFromFragment(fragmentOverride ?? bundle.fragment)
  const file = await openManifest(
    key,
    bundle.descriptor,
    bundle.descriptor.upload_id,
    bundle.sealedManifest
  )
  const openedChunks: Uint8Array[] = []
  for (let i = 0; i < bundle.sealedChunks.length; i++) {
    openedChunks.push(
      await openChunk(key, file, i, bundle.sealedChunks[i]!)
    )
  }
  const whole = await assemble(file, openedChunks)
  if (file.mime === PACKAGE_MIME || isSecretPackage(whole)) {
    return {
      file,
      sha256: file.sha256,
      secretPackage: await parseSecretPackage(whole),
      textContent: null
    }
  }
  return {
    file,
    sha256: file.sha256,
    secretPackage: null,
    textContent: decoder.decode(whole)
  }
}

/** Flip a middle character of the #base64url key so AEAD authentication fails. */
export function tamperSandboxFragment(fragment: string): string {
  const raw = fragment.replace(/^#/, '')
  if (raw.length < 4) return `#${'A'.repeat(43)}`
  const target = raw[2] === 'A' ? 'B' : 'A'
  return `#${raw.slice(0, 2)}${target}${raw.slice(3)}`
}
