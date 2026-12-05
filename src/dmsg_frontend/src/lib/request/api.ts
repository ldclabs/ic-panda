// The relay's public file request routes. The token shows the whole link was
// opened; the relay's cookie, limited to this link, recognizes this browser on
// a return visit. No route gives bytes back.

import { API_ORIGIN } from '$lib/constants'
import { hexBytes } from '$lib/share/decrypt'

export type LinkStatus = 'open' | 'full' | 'paused' | 'expired' | 'revoked'
export type LinkView = {
  status: LinkStatus
  descriptor?: string
  expires_at?: number
  max_file_bytes?: number | null
}
export type MineEntry = {
  upload_id: string
  status: 'uploading' | 'delivered' | 'saved' | 'withdrawn' | 'removed'
  stored_at: number
  bytes: number
  receipt: string | null
}
export type Mine = { persistent: boolean; entries: MineEntry[] }
export type UploadPlan = {
  upload_id: string
  object_id: string
  version_id: string
  root_generation: 0
  epoch: 0
  control_head: null
  kind: string
  chunks: { digest: string; size: number }[]
  manifest_digest: string
  manifest_size: number
  expires_at: number
}

export type UploadSlot = {
  url: string
  size: number
  digest: string
  signed_headers: Record<string, string>
}
export type UploadGrant = {
  upload_id: string
  expires_at: number
  manifest: UploadSlot
  chunks: UploadSlot[]
}

function bytesBase64(bytes: Uint8Array): string {
  let binary = ''
  for (let i = 0; i < bytes.length; i++)
    binary += String.fromCharCode(bytes[i]!)
  return btoa(binary)
}

function checkUploadSlot(
  apiBase: string,
  slot: UploadSlot,
  expected: { size: number; digest: string }
) {
  if (
    !slot ||
    !Number.isSafeInteger(slot.size) ||
    slot.size < 1 ||
    slot.size !== expected.size ||
    slot.digest !== expected.digest ||
    !slot.signed_headers
  )
    throw new RequestApiError(422, 'INTEGRITY_FAILED', 'upload slot', false)
  const checksum = bytesBase64(hexBytes(expected.digest))
  const keys = Object.keys(slot.signed_headers)
  if (
    keys.length !== 3 ||
    slot.signed_headers['content-length'] !== String(expected.size) ||
    slot.signed_headers['if-none-match'] !== '*' ||
    slot.signed_headers['x-amz-checksum-sha256'] !== checksum
  )
    throw new RequestApiError(422, 'INTEGRITY_FAILED', 'upload headers', false)
  let url: URL
  try {
    url = new URL(slot.url)
  } catch {
    throw new RequestApiError(422, 'INTEGRITY_FAILED', 'upload URL', false)
  }
  const s3 =
    url.protocol === 'https:' &&
    !url.port &&
    /^[0-9a-f]{32}(?:\.eu|\.fedramp)?\.r2\.cloudflarestorage\.com$/.test(
      url.hostname
    )
  const api = new URL(apiBase)
  const local =
    api.protocol === 'http:' &&
    ['localhost', '127.0.0.1', '[::1]'].includes(api.hostname) &&
    url.origin === api.origin &&
    url.pathname.startsWith('/__r2/')
  if (url.username || url.password || url.hash || !(s3 || local))
    throw new RequestApiError(422, 'INTEGRITY_FAILED', 'upload URL', false)
}

export class RequestApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly retryable: boolean
  ) {
    super(message)
    this.name = 'RequestApiError'
  }
}

export class RequestApi {
  constructor(
    private readonly base: string,
    private readonly token: string | null,
    private readonly send: typeof fetch = (...args) => fetch(...args)
  ) {}

  static forLink(account: string, requestId: string, token: string | null) {
    return new RequestApi(
      `${API_ORIGIN}/public/requests/${account}/${requestId}`,
      token
    )
  }

  private async call<T>(path: string, init: RequestInit = {}): Promise<T> {
    const headers: Record<string, string> = {}
    if (this.token) headers['X-Dmsg-Request-Token'] = this.token
    if (typeof init.body === 'string')
      headers['Content-Type'] = 'application/json'
    const response = await this.send(`${this.base}${path}`, {
      ...init,
      headers,
      credentials: 'include',
      referrerPolicy: 'no-referrer',
      cache: 'no-store'
    })
    const body = (await response.json().catch(() => null)) as {
      data?: T
      error?: { code: string; message: string; retryable: boolean }
    } | null
    if (response.ok && body && 'data' in body) return body.data as T
    throw new RequestApiError(
      response.status,
      body?.error?.code ?? 'UNAVAILABLE',
      body?.error?.message ?? `${response.status}`,
      // A limit in front of the relay answers without a body of ours.
      body?.error?.retryable ??
        (response.status >= 500 || response.status === 429)
    )
  }

  status(): Promise<LinkView> {
    return this.call('')
  }
  mine(): Promise<Mine> {
    return this.call('/mine')
  }
  reserve(
    plan: UploadPlan,
    receipt: string,
    signal: AbortSignal | null = null
  ) {
    return this.call<{ upload_id: string; status: string }>('/uploads', {
      method: 'POST',
      signal,
      body: JSON.stringify({ plan, receipt })
    })
  }
  uploadUrls(
    upload: string,
    signal: AbortSignal | null = null
  ): Promise<UploadGrant> {
    return this.call<UploadGrant>(`/uploads/${upload}/upload-urls`, {
      method: 'POST',
      signal
    })
  }
  async putDirect(
    slot: UploadSlot,
    bytes: Uint8Array,
    expected: { size: number; digest: string },
    signal: AbortSignal | null = null
  ): Promise<void> {
    if (bytes.byteLength !== expected.size)
      throw new RequestApiError(422, 'INTEGRITY_FAILED', 'upload size', false)
    checkUploadSlot(this.base, slot, expected)
    let response: Response
    try {
      // Omit `content-length` because browsers treat it as a forbidden header and
      // supply the exact Uint8Array byte length automatically on the wire.
      response = await this.send(slot.url, {
        method: 'PUT',
        headers: {
          'if-none-match': '*',
          'x-amz-checksum-sha256': slot.signed_headers['x-amz-checksum-sha256']!
        },
        body: bytes as BodyInit,
        credentials: 'omit',
        redirect: 'error',
        referrerPolicy: 'no-referrer',
        cache: 'no-store',
        signal
      })
    } catch (error) {
      if (error instanceof DOMException && error.name === 'AbortError')
        throw error
      // Network errors may embed the presigned URL; never expose it to callers.
      throw new RequestApiError(
        0,
        'UNAVAILABLE',
        'File upload unavailable',
        true
      )
    }
    await response.body?.cancel().catch(() => {})
    if (
      response.status === 200 ||
      response.status === 204 ||
      response.status === 412
    )
      return
    if (response.status === 403)
      throw new RequestApiError(
        403,
        'AUTH_REQUIRED',
        'Upload authorization expired',
        false
      )
    if (response.status === 400 || response.status === 422)
      throw new RequestApiError(
        response.status,
        'INTEGRITY_FAILED',
        `File upload: ${response.status}`,
        false
      )
    throw new RequestApiError(
      response.status,
      'UNAVAILABLE',
      `File upload: ${response.status}`,
      response.status === 429 || response.status >= 500
    )
  }
  put(
    upload: string,
    chunk: number | 'manifest',
    bytes: Uint8Array,
    signal: AbortSignal | null = null
  ) {
    return this.call(`/uploads/${upload}/chunks/${chunk}`, {
      method: 'PUT',
      signal,
      body: bytes as BodyInit
    })
  }
  finalize(upload: string, signal: AbortSignal | null = null) {
    return this.call(`/uploads/${upload}/finalize`, { method: 'POST', signal })
  }
  withdraw(upload: string) {
    return this.call(`/uploads/${upload}/withdraw`, { method: 'POST' })
  }
  forget() {
    return this.call('/forget', { method: 'POST' })
  }
}
