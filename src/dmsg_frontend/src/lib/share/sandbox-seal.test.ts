// @vitest-environment node
import { describe, expect, it } from 'vitest'
import {
  openSandboxShare,
  sealSandboxDocument,
  sealSandboxSnapshot,
  tamperSandboxFragment
} from './sandbox-seal'

describe('sandbox-seal real COSE_Encrypt0 round-trip', () => {
  it('seals and opens a dmsg-secret-package/1 vault snapshot with AEAD verification', async () => {
    const bundle = await sealSandboxSnapshot({
      type: 'login',
      title: 'Studio Wi-Fi & NAS',
      fields: [
        {
          id: 'f0_username',
          type: 'text',
          label: '',
          section: '',
          value: 'guest-studio'
        },
        {
          id: 'f1_password',
          type: 'concealed',
          label: '',
          section: '',
          value: ' Jade-Forest-9281! '
        }
      ],
      notes: 'Valid for Friday review session.'
    })

    expect(bundle.fragment).toMatch(/^#[A-Za-z0-9_-]{43}$/)
    expect(JSON.stringify(bundle.descriptor)).not.toContain('Studio Wi-Fi')
    expect(JSON.stringify(bundle.descriptor)).not.toContain('Jade-Forest-9281!')

    const opened = await openSandboxShare(bundle)
    expect(opened.secretPackage?.item.title).toBe('Studio Wi-Fi & NAS')
    expect(opened.secretPackage?.item.fields[1]?.value).toBe(
      ' Jade-Forest-9281! '
    )

    const tampered = tamperSandboxFragment(bundle.fragment)
    expect(tampered).not.toBe(bundle.fragment)
    await expect(openSandboxShare(bundle, tampered)).rejects.toMatchObject({
      code: 'INTEGRITY_FAILED'
    })
  })

  it('seals and opens a Markdown document and rejects tampered ciphertext', async () => {
    const markdown = '# Contract Summary\n\nClause 4 approved for Q1.'
    const bundle = await sealSandboxDocument('contract-summary.md', markdown, {
      maxDownloads: 1,
      expiresHours: 24
    })

    const opened = await openSandboxShare(bundle)
    expect(opened.file.name).toBe('contract-summary.md')
    expect(opened.textContent).toBe(markdown)

    const corrupted = bundle.sealedChunks[0]!.slice()
    const lastIdx = corrupted.length - 1
    corrupted[lastIdx] = (corrupted[lastIdx] ?? 0) ^ 1
    await expect(
      openSandboxShare({ ...bundle, sealedChunks: [corrupted] })
    ).rejects.toMatchObject({
      code: 'INTEGRITY_FAILED'
    })

    const tiny = await sealSandboxDocument('tiny.md', 'a')
    expect(tiny.cipherHexPreview).toMatch(/^[0-9a-f]{96}$/)
    expect(tiny.cipherHexPreview).not.toContain('644d736700000000')
  })
})
