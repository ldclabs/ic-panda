/** Native email attachment ceiling (25 MiB) before auto-upgrading to encrypted ShareDO cloud links. */
export const EMAIL_NATIVE_LIMIT = 25 * 1024 * 1024
/** Hard ceiling per auto-converted encrypted ShareDO cloud attachment (100 MiB). */
export const EMAIL_CLOUD_MAX_BYTES = 100 * 1024 * 1024
/** Maximum encoded external SMTP MIME size inside the signed command. */
export const EMAIL_EXTERNAL_MIME_LIMIT = 128 * 1024

const PAYLOAD_HEADROOM = 16 * 1024
const PAYLOAD_BUDGET = EMAIL_NATIVE_LIMIT - PAYLOAD_HEADROOM

export type AttachmentDeliveryMode = 'native' | 'cloud'

export interface ComposeAttachmentItem {
  file: string
  version: string
  name: string
  size: number
  mime: string
}

export interface AttachmentPlan {
  modes: AttachmentDeliveryMode[]
  oversized: ComposeAttachmentItem[]
  cloudCount: number
  nativeBytes: number
}

/**
 * Mirror `dmsg_client::email::plan_attachment_modes` so the composer previews
 * which attachments travel inline (<= 25 MiB budget) vs automatically convert
 * into encrypted ShareDO cloud links (25–100 MiB or overflow).
 */
export function classifyComposeAttachments(
  items: readonly ComposeAttachmentItem[],
  basePayloadBytes: number,
  hasExternal: boolean
): AttachmentPlan {
  const modes: AttachmentDeliveryMode[] = []
  const oversized: ComposeAttachmentItem[] = []
  let nativeRaw = 0
  let estimatedPayload = Math.max(0, basePayloadBytes)
  const mimeBytes = (n: number) => {
    const encoded = 4 * Math.ceil(n / 3)
    return encoded + 2 * Math.ceil(encoded / 76)
  }
  let externalBytes = 4096 + mimeBytes(estimatedPayload)
  let cloudCount = 0

  for (const item of items) {
    const size = Math.max(0, item.size)
    if (size > EMAIL_CLOUD_MAX_BYTES) {
      oversized.push(item)
      modes.push('cloud')
      continue
    }
    if (size > EMAIL_NATIVE_LIMIT) {
      modes.push('cloud')
      cloudCount += 1
      continue
    }
    const encodedCost = Math.ceil((size * 4) / 3) + 512
    const fitsNative =
      nativeRaw + size <= EMAIL_NATIVE_LIMIT &&
      estimatedPayload + encodedCost <= PAYLOAD_BUDGET &&
      (!hasExternal || externalBytes + mimeBytes(size) + 512 <= EMAIL_EXTERNAL_MIME_LIMIT)
    if (fitsNative) {
      externalBytes += mimeBytes(size) + 512
      nativeRaw += size
      estimatedPayload += encodedCost
      modes.push('native')
    } else {
      modes.push('cloud')
      cloudCount += 1
    }
  }

  return { modes, oversized, cloudCount, nativeBytes: nativeRaw }
}

export function formatAttachmentBytes(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`
  if (bytes >= 1024) return `${Math.max(1, Math.round(bytes / 1024))} KiB`
  return `${bytes} B`
}
