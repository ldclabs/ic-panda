import { createHash } from 'node:crypto'
import { execFileSync } from 'node:child_process'
import {
  existsSync,
  mkdirSync,
  readFileSync,
  rmSync,
  writeFileSync
} from 'node:fs'
import { dirname, join, posix, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import MarkdownIt from 'markdown-it'
import { JSDOM } from 'jsdom'

const frontend = fileURLToPath(new URL('..', import.meta.url))
const repository = resolve(frontend, '../..')
const origin = 'https://dmsg.net'
const github = 'https://github.com/ldclabs/ic-panda'

// Explicit public files only. Never discover documents from sibling repositories,
// environment variables, arbitrary directories or the private design baseline.
export const sources = [
  [
    'architecture',
    'Technical architecture and trust domains',
    'docs/dmsg_architecture.md'
  ],
  [
    'encryption',
    'Post-quantum encryption design and boundaries',
    'docs/dmsg_encryption.md'
  ],
  [
    'email',
    'Post-quantum end-to-end encrypted email architecture',
    'docs/dmsg_email.md'
  ],
  [
    'pqmail',
    'PQMail/1 open post-quantum encrypted email standard',
    'docs/protocol/pqmail-v1.md'
  ],
  [
    'pqmail-ai',
    'PQMail-AI/1 structured payloads and delegated agent identity extension',
    'docs/protocol/pqmail-ai-v1.md'
  ],
  [
    'protocols',
    'Public protocols and signature formats',
    'docs/protocol/README.md'
  ],
  [
    'account',
    'Accounts, devices and recovery',
    'docs/protocol/account_root.md'
  ],
  ['cloud', 'Encrypted content, files and sharing', 'docs/protocol/cloud.md'],
  [
    'nearby',
    'Face-to-face encrypted nearby sharing',
    'docs/protocol/nearby_share.md'
  ],
  [
    'agents',
    'Agent connector, tools and capabilities',
    'src/dmsg_agent/README.md'
  ],
  [
    'agent-protocol',
    'Principal documents and Agent Delegation',
    'docs/protocol/agent.md'
  ],
  ['cli', 'CLI, installation and MCP configuration', 'src/dmsg_cli/README.md'],
  ['secrets', 'Approved credential use', 'docs/protocol/secrets.md'],
  ['wallet', 'Multisig wallets', 'docs/protocol/wallet.md'],
  ['sdk', 'Web application SDK', 'packages/dmsg-sdk/README.md'],
  ['connect', 'dmsg-connect/1', 'docs/protocol/connect-v1.md'],
  [
    'integration',
    'Authentication and application integration',
    'docs/protocol/integration.md'
  ],
  [
    'commerce',
    'Membership, checkout and entitlements',
    'docs/protocol/commerce.md'
  ]
].map(([id, title, path]) => ({
  id,
  title,
  path,
  url: `${origin}/_/docs/${id}.md`
}))

// Prerendered SvelteKit pages published at extensionless paths for the IC asset canister.
const prerenderedRoutes = [
  {
    path: '_/privacy',
    description:
      'How dMsg handles your content, metadata, payments and device data, and the choices you have.'
  },
  {
    path: '_/terms',
    // static/_/terms/v1.txt occupies the _/terms/ directory on disk; IC asset
    // canister aliasing (enable_aliasing: true) serves _/terms.html at /_/terms.
    outputPath: '_/terms.html',
    description:
      'The terms for using dMsg, including plans, payments and refunds, with the published digest of each version.'
  },
  {
    path: '_/support',
    description:
      'Where to get help with dMsg, what to include in a report and how to report a security issue.'
  },
  {
    path: '_/delete-account',
    description:
      'How to permanently delete your dMsg cloud service account and data, including after uninstalling the app.'
  },
  {
    path: '_/verify',
    // Svelte's SSR drops the <title> of a page that binds a component prop
    // (bind:file here), so name this page in the build.
    title: 'Verify a dMsg signature | dMsg',
    description:
      'Verify an exported dMsg signature bundle locally in your browser without uploading the original file.'
  },
  {
    path: '_/redeem',
    description:
      'Review a dMsg membership code and open dMsg Desktop or the CLI to confirm redemption.'
  }
]

// Client-only fixed routes served from the clean SPA shell instead of falling back to index.html.
const shellRoutes = [
  {
    path: '_/login',
    title: 'Sign in to dMsg',
    description:
      'Sign in to dMsg with Internet Identity or a passkey to authorize your local dMsg client.'
  },
  {
    path: 'legacy',
    title: 'dMsg — Legacy archive',
    description:
      'Read-only archive entry for migrating messages and channels from the previous dMsg web app.'
  }
]

const sha256 = (text) => createHash('sha256').update(text).digest('hex')
const read = (path) => readFileSync(resolve(repository, path), 'utf8')
const escape = (value) =>
  String(value).replace(
    /[&<>"']/g,
    (c) =>
      ({
        '&': '&amp;',
        '<': '&lt;',
        '>': '&gt;',
        '"': '&quot;',
        "'": '&#39;'
      })[c]
  )

export function rewriteLinks(markdown, sourcePath) {
  const link = (href) => {
    if (/^(?:[a-z][a-z\d+.-]*:|\/\/|#)/i.test(href)) return href
    const [, path, suffix = ''] = href.match(/^([^?#]*)(.*)$/)
    const target = posix.normalize(posix.join(posix.dirname(sourcePath), path))
    const local = sources.find((source) => source.path === target)
    return local
      ? local.url + suffix
      : new URL(href, `${github}/blob/main/${sourcePath}`).href
  }
  // Leave fenced examples unchanged, including examples of Markdown syntax.
  let fence
  return markdown
    .split('\n')
    .map((line) => {
      const match = line.match(/^\s{0,3}(`{3,}|~{3,})/)
      if (match) {
        if (!fence) fence = match[1]
        else if (match[1][0] === fence[0] && match[1].length >= fence.length)
          fence = undefined
        return line
      }
      if (fence) return line
      return line
        .replace(
          /(\]\()([^\s)]+)(\))/g,
          (_, before, href, after) => before + link(href) + after
        )
        .replace(
          /^(\s{0,3}\[[^\]]+\]:\s*)(\S+)/,
          (_, before, href) => before + link(href)
        )
    })
    .join('\n')
}

function membershipTable(membership, zh) {
  const heading = zh
    ? '| 会员 | USD / 年 | 加密云存储 | 云端备份单文件上限 | 活跃设备 | 托管的智能体 ID | 创建文件收集链接 | 对外主动发信 | 隐私邮件别名 | 自定义域名（BYOD） | 筛查缓冲池 | 活跃频道 | 正式签名 / 月 | 钱包名额 |'
    : '| Plan | USD / year | Encrypted cloud storage | Cloud backup file limit | Active devices | Hosted Agent IDs | Create file requests | Send external email | Privacy email aliases | Custom domains (BYOD) | Screener pool | Active channels | Formal signatures / month | Wallet slots |'
  const included = (value) => zh ? (value ? '包含' : '不包含') : (value ? 'Included' : 'Not included')
  const fmtEmail = (count, inboundOnly) =>
    inboundOnly
      ? zh
        ? `${count}（仅收信）`
        : `${count} (inbound only)`
      : String(count)
  return (
    `${zh ? '公开价格核对日期' : 'Public pricing checked'}: ${membership.checkedAt}\n\n${heading}\n| --- | ---: | --- | --- | ---: | ---: | --- | --- | ---: | ---: | --- | ---: | ---: | ---: |\n` +
    membership.plans
      .map(
        (plan) =>
          `| ${plan.name} | ${plan.usd} | ${plan.storage} ${plan.unit} | ${plan.backupFileMiB} MiB | ${plan.devices} | ${plan.agentIds} | ${included(plan.fileRequests)} | ${included(!plan.emailInboundOnly)} | ${fmtEmail(plan.emailAliases, plan.emailInboundOnly)} | ${fmtEmail(plan.customDomains, plan.emailInboundOnly)} | ${plan.screenerPoolMiB} MiB | ${plan.channels} | ${plan.signatures} | ${plan.wallets} |`
      )
      .join('\n')
  )
}

// The dated price line of the key facts, from the same figures as the table.
function priceFact(membership, zh) {
  const paid = membership.plans.filter((plan) => plan.usd > 0)
  const list = paid.map((plan) =>
    zh ? `${plan.name} 每年 US$${plan.usd}` : `${plan.name} at US$${plan.usd}`
  )
  return zh
    ? `可免费使用；${list.join('、')}。价格核对日期 ${membership.checkedAt}，以应用内显示为准。`
    : `Free to start, or ${list.slice(0, -1).join(', ')} and ${list.at(-1)} a year. Figures checked ${membership.checkedAt}; the app shows current terms.`
}

// Questions and answers from the guide's FAQ section, for answer engines.
// The same text stays visible in the page; this only labels it.
function faqEntries(markdown, heading) {
  const section = markdown.split(`\n## ${heading}\n`)[1]?.split('\n## ')[0]
  if (!section) throw new Error(`Missing FAQ section: ${heading}`)
  return section
    .split('\n### ')
    .slice(1)
    .map((block) => {
      const [question, ...answer] = block.split('\n')
      return {
        '@type': 'Question',
        name: plainText(question.trim()),
        acceptedAnswer: {
          '@type': 'Answer',
          text: plainText(answer.join(' ').replace(/\s+/g, ' ').trim())
        }
      }
    })
}

const md = new MarkdownIt({ html: false })
// Deterministic fragments let people and answer engines cite individual sections.
md.core.ruler.push('heading_ids', (state) => {
  const used = new Set()
  for (let i = 0; i < state.tokens.length; i++) {
    if (state.tokens[i].type !== 'heading_open') continue
    const base =
      state.tokens[i + 1].content
        .toLowerCase()
        .replace(/[^\p{L}\p{N}\s-]/gu, '')
        .trim()
        .replace(/\s+/g, '-') || 'section'
    let id = base
    for (let suffix = 2; used.has(id); suffix++) id = `${base}-${suffix}`
    used.add(id)
    state.tokens[i].attrSet('id', id)
  }
})
const plainText = (text) =>
  md
    .parseInline(text, {})[0]
    .children.map((token) => (token.type === 'softbreak' ? ' ' : token.content))
    .join('')
md.renderer.rules.link_open = (tokens, index, options, env, renderer) => {
  const token = tokens[index]
  const href = token.attrGet('href')
  if (href?.startsWith(origin + '/')) {
    const url = new URL(href)
    token.attrSet('href', url.pathname + url.search + url.hash)
  }
  return renderer.renderToken(tokens, index, options)
}
md.renderer.rules.table_open = () =>
  '<div class="reading-table" tabindex="0" role="region" aria-label="Membership / 会员"><table>\n'
md.renderer.rules.table_close = () => '</table></div>\n'

function deduplicateTitle(doc, overrideTitle) {
  const titles = [...doc.head.querySelectorAll('title')]
  if (overrideTitle) {
    for (const extra of titles.slice(1)) extra.remove()
    if (titles[0]) titles[0].textContent = overrideTitle
    else {
      const title = doc.createElement('title')
      title.textContent = overrideTitle
      doc.head.append(title)
    }
    return overrideTitle
  }
  // Keep the route-specific <svelte:head> title (last) and drop the app.html fallback.
  const keep = titles.at(-1)
  for (const title of titles.slice(0, -1)) title.remove()
  return keep?.textContent?.trim() ?? ''
}

function finalizeSubpageHtml(html, { path, title, description, noindex }) {
  const dom = new JSDOM(html)
  const doc = dom.window.document
  const resolvedTitle = deduplicateTitle(doc, title)
  const canonicalUrl = `${origin}/${path}`
  const canonical = doc.querySelector('link[rel="canonical"]')
  if (canonical) canonical.href = canonicalUrl
  const ogUrl = doc.querySelector('meta[property="og:url"]')
  if (ogUrl) ogUrl.content = canonicalUrl
  for (const meta of doc.querySelectorAll(
    'meta[property="og:title"], meta[name="twitter:title"]'
  ))
    meta.content = resolvedTitle
  for (const meta of doc.querySelectorAll(
    'meta[name="description"], meta[property="og:description"], meta[name="twitter:description"]'
  ))
    meta.content = description
  for (const link of doc.querySelectorAll(
    'link[rel="alternate"][type="text/markdown"]'
  ))
    link.remove()
  if (noindex) {
    const robots = doc.querySelector('meta[name="robots"]')
    if (robots) robots.content = 'noindex'
    else {
      const meta = doc.createElement('meta')
      meta.name = 'robots'
      meta.content = 'noindex'
      doc.head.append(meta)
    }
    doc.head.insertAdjacentHTML(
      'beforeend',
      '<style>html,body{margin:0;background:#f7f8f4}</style>'
    )
  }
  const output = dom.serialize()
  dom.window.close()
  return output
}

function finalizeIndexHtml(html, structuredData) {
  if (!html.includes('class="dmsg-site home"'))
    throw new Error('Expected prerendered Landing page in built dist/index.html')
  if (/(?:href=|import\()["']\.\.?\//.test(html))
    throw new Error(
      'Expected root-absolute asset paths in dist/index.html (set kit.paths.relative = false)'
    )

  // Drop the app.html fallback <title> when SvelteKit's <svelte:head> already rendered one.
  const titles = html.match(/<title>[\s\S]*?<\/title>/g) ?? []
  if (titles.length > 1) {
    html = html.replace(/<title>[\s\S]*?<\/title>/, '')
  }

  // The IC asset canister serves index.html as the fallback for dynamic deep
  // links (/s/*, /r/*, /<handle>). Hide the prerendered homepage before first
  // paint on non-root paths, then clear it and let SvelteKit navigate directly
  // instead of hydrating the homepage route.
  const deepLinkHead =
    `<style id="dmsg-deep-link-style">html.dmsg-deep-link,html.dmsg-deep-link body{margin:0;background:#f7f8f4}html.dmsg-deep-link #dmsg-app{display:none!important}</style>\n` +
    `    <script id="dmsg-deep-link-guard">if(location.pathname!=='/'&&location.pathname!=='/index.html')document.documentElement.classList.add('dmsg-deep-link')</script>`
  if (!html.includes('</script>'))
    throw new Error('Expected locale pre-paint script in dist/index.html')
  html = html.replace('</script>', `</script>\n    ${deepLinkHead}`)

  const hydratePattern = /kit\.start\(app,\s*element,\s*\{/
  if (!hydratePattern.test(html))
    throw new Error(
      'Expected prerendered SvelteKit hydration call in dist/index.html'
    )
  html = html.replace(
    hydratePattern,
    `const __dmsgDeepLink = document.documentElement.classList.contains('dmsg-deep-link');\n` +
      `\t\t\t\t\t\tif (__dmsgDeepLink) {\n` +
      `\t\t\t\t\t\t\telement.innerHTML = '';\n` +
      `\t\t\t\t\t\t\tdocument.documentElement.classList.remove('dmsg-deep-link');\n` +
      `\t\t\t\t\t\t\tdocument.getElementById('dmsg-deep-link-style')?.remove();\n` +
      `\t\t\t\t\t\t}\n` +
      `\t\t\t\t\t\tkit.start(app, element, __dmsgDeepLink ? undefined : {`
  )

  const jsonLd = structuredData
    .map(
      (data) =>
        `<script type="application/ld+json">${JSON.stringify(data).replaceAll('<', '\\u003c')}</script>`
    )
    .join('\n')
  return html.replace('</head>', `${jsonLd}\n</head>`)
}

export function buildPublicContent(output = resolve(frontend, 'dist')) {
  const indexPath = join(output, 'index.html')
  const indexHtml = readFileSync(indexPath, 'utf8')
  const shellPath = join(output, '200.html')
  if (!existsSync(shellPath))
    throw new Error('Expected clean SPA fallback shell at dist/200.html')
  const cleanShell = readFileSync(shellPath, 'utf8')

  const membershipPath =
    'src/dmsg_frontend/src/lib/components/landing/membership.json'
  const membership = JSON.parse(read(membershipPath))
  const documents = sources.map((source) => {
    const original = read(source.path)
    return {
      ...source,
      sourceSha256: sha256(original),
      text: `# ${source.title}\n\nSource: [${source.path}](${github}/blob/main/${source.path}). This is a public-source snapshot; review dates and deployment limits below still apply.\n\n---\n\n${rewriteLinks(original, source.path)}`
    }
  })
  const guides = ['en', 'zh'].map((lang) => {
    const path = `src/dmsg_frontend/content/overview${lang === 'zh' ? '.zh' : ''}.md`
    const original = read(path)
    for (const slot of ['<!-- membership -->', '<!-- prices -->'])
      if (original.split(slot).length !== 2)
        throw new Error(`Expected one ${slot} in ${path}`)
    return {
      lang,
      path,
      sourceSha256: sha256(original),
      url: `${origin}/index${lang === 'zh' ? '.zh' : ''}.md`,
      text: original
        .replace(
          '<!-- membership -->',
          membershipTable(membership, lang === 'zh')
        )
        .replace('<!-- prices -->', priceFact(membership, lang === 'zh'))
    }
  })
  const git = (...args) =>
    execFileSync('git', args, { cwd: repository, encoding: 'utf8' }).trim()
  const inputs = [
    ...sources.map(({ path }) => path),
    'src/dmsg_frontend/content',
    membershipPath,
    'src/dmsg_frontend/scripts/public-content.mjs'
  ]
  const manifest = {
    format: 'dmsg-public-knowledge/1',
    generatedAt: new Date().toISOString(),
    sourceRevision: git('rev-parse', 'HEAD'),
    sourceDirty: Boolean(git('status', '--porcelain', '--', ...inputs)),
    scope:
      'Public source snapshot, not production deployment or audit evidence. Generation time is not a document review date.',
    releases: `${github}/releases/latest`,
    pricingCheckedAt: membership.checkedAt,
    documents: [...guides, ...documents].map(
      ({ path, url, text, sourceSha256 }) => ({
        source: path,
        url,
        sourceSha256,
        sha256: sha256(text)
      })
    )
  }
  const write = (path, content) => {
    const target = join(output, path)
    mkdirSync(dirname(target), { recursive: true })
    writeFileSync(target, content)
  }
  const body = (guide) =>
    `<main class="reading-body">${md.render(guide.text)}<footer><a href="/_/knowledge.json">${guide.lang === 'zh' ? '构建依据与内容哈希' : 'Build provenance and content hashes'}</a> · <a href="/">${guide.lang === 'zh' ? 'dMsg 端密' : 'dMsg'}</a></footer></main>`
  for (const guide of guides) {
    const title = guide.text.split('\n')[0].slice(2)
    const description = plainText(guide.text.split('\n\n')[1])
    const page = `/_/about${guide.lang === 'zh' ? '.zh' : ''}.html`
    write(new URL(guide.url).pathname, guide.text)
    write(
      page,
      `<!doctype html>
<html lang="${guide.lang}" dir="ltr"><head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>${escape(title)}</title><meta name="description" content="${escape(description)}">
<link rel="canonical" href="${origin}${page}">
<link rel="alternate" hreflang="x-default" href="${origin}/_/about.html">
<link rel="alternate" hreflang="en" href="${origin}/_/about.html">
<link rel="alternate" hreflang="zh-Hans" href="${origin}/_/about.zh.html">
<meta property="og:type" content="article">
<meta property="og:site_name" content="${guide.lang === 'zh' ? 'dMsg 端密' : 'dMsg'}">
<meta property="og:url" content="${origin}${page}">
<meta property="og:title" content="${escape(title)}">
<meta property="og:description" content="${escape(description)}">
<meta property="og:locale" content="${guide.lang === 'zh' ? 'zh_CN' : 'en_US'}">
<meta property="og:image" content="${origin}/_assets/dmsg/og-image${guide.lang === 'zh' ? '-zh' : ''}.png">
<meta name="twitter:card" content="summary_large_image">
<link rel="alternate" type="text/markdown" href="${guide.url}">
<link rel="describedby" href="/llms.txt" type="text/plain">
<link rel="icon" href="/_assets/dmsg/icon.svg"><link rel="stylesheet" href="/_assets/dmsg/reading.css">
</head><body class="dmsg-site dmsg-reading">${body(guide)}</body></html>\n`
    )
  }
  for (const document of documents)
    write(new URL(document.url).pathname, document.text)
  write(
    '_assets/dmsg/reading.css',
    read('src/dmsg_frontend/src/lib/components/landing/site.css') +
      '\n' +
      read('src/dmsg_frontend/content/reading.css')
  )
  const description = plainText(guides[0].text.split('\n\n')[1])
  const publisher = {
    '@type': 'Organization',
    '@id': 'https://panda.fans/#organization',
    name: 'ICPanda DAO',
    url: 'https://panda.fans',
    sameAs: ['https://github.com/ldclabs', 'https://x.com/ICPandaDAO']
  }
  const structuredData = [
    {
      '@context': 'https://schema.org',
      '@type': 'SoftwareApplication',
      '@id': `${origin}/#app`,
      name: 'dMsg',
      alternateName: [
        'dMsg 端密',
        '端密',
        'dMsg - Private Workspace',
        'dMsg 端密 - 私密加密工作区'
      ],
      url: origin + '/',
      description,
      applicationCategory: 'SecurityApplication',
      applicationSubCategory:
        'Post-quantum end-to-end encrypted vault, email, file sharing and AI agent permissions',
      operatingSystem: [
        'iOS',
        'iPadOS',
        'Android',
        'macOS',
        'Windows',
        'Linux (CLI)'
      ],
      image: `${origin}/_assets/dmsg/og-image.png`,
      isAccessibleForFree: true,
      publisher,
      downloadUrl: [
        'https://apps.apple.com/app/id6827050680',
        'https://play.google.com/store/apps/details?id=net.dmsg.android',
        `${github}/releases/latest`
      ],
      softwareHelp: `${origin}/_/about.html`,
      sameAs: [github],
      offers: membership.plans.map((plan) => ({
        '@type': 'Offer',
        name: `dMsg ${plan.name}`,
        category: plan.usd ? 'Annual membership' : 'Free plan',
        price: String(plan.usd),
        priceCurrency: 'USD',
        description: `${plan.storage} ${plan.unit} encrypted cloud storage, ${plan.devices} active devices, ${plan.agentIds} hosted Agent IDs, email aliases: ${plan.emailAliases}, custom domains: ${plan.customDomains}${plan.emailInboundOnly ? ' (inbound only)' : ''}${plan.fileRequests ? ', file requests' : ''}`
      })),
      featureList: [
        'Post-quantum hybrid encryption (X-Wing: ML-KEM-768 + X25519) with AES-256-GCM across vault, files, channels and native email',
        'Post-quantum encrypted email (dmsg-email/1) with ICP-certified public-key discovery, automatic EmailKey rotation on device revocation, 25 MiB native copies and 25–100 MiB encrypted cloud attachments',
        'External internet email (@dmsg.net, privacy aliases, and custom BYOD domains) sealed with X-Wing before storage and protected by a 14-day isolated Screener pool',
        'End-to-end encrypted contacts with vCard 4.0 import/export and unified blocklist rules',
        'End-to-end encrypted vault sync across authorized devices, portable .dmsgvault backups, and offline PQ Recovery Kit (DMSG-PQK1)',
        'Encrypted local file library with explicit cloud backups, face-to-face Nearby Share, expiring file/vault-snapshot links and write-only file requests (Plus and above)',
        'AI agent access through local MCP with dedicated Agent IDs, masked secrets and explicit human approval',
        'Hybrid Ed25519 + ML-DSA-65 COSE signatures verified locally in the browser',
        'Account, device and PKI authority on Internet Computer canisters governed by ICPanda DAO proposals',
        'Multisig wallets'
      ]
    },
    {
      '@context': 'https://schema.org',
      '@type': 'WebSite',
      '@id': `${origin}/#website`,
      name: 'dMsg',
      alternateName: ['dMsg 端密', '端密'],
      url: origin + '/',
      description,
      inLanguage: ['en', 'zh-Hans'],
      publisher
    },
    {
      '@context': 'https://schema.org',
      '@type': 'FAQPage',
      '@id': `${origin}/#faq`,
      mainEntity: faqEntries(guides[0].text, 'Frequently asked questions')
    }
  ]

  // Publish prerendered routes at their IC asset paths (extensionless where
  // possible, or .html with enable_aliasing where a subdirectory exists).
  for (const route of prerenderedRoutes) {
    const builtHtmlPath = join(output, `${route.path}.html`)
    if (!existsSync(builtHtmlPath))
      throw new Error(`Expected prerendered page at ${builtHtmlPath}`)
    const rendered = readFileSync(builtHtmlPath, 'utf8')
    const destination = route.outputPath ?? route.path
    if (destination !== `${route.path}.html`) rmSync(builtHtmlPath)
    write(destination, finalizeSubpageHtml(rendered, route))
  }

  // Publish clean non-indexable SPA shells for fixed dynamic/auth routes.
  for (const route of shellRoutes) {
    write(route.path, finalizeSubpageHtml(cleanShell, { ...route, noindex: true }))
  }
  rmSync(shellPath)

  write('index.html', finalizeIndexHtml(indexHtml, structuredData))

  const termsManifest = JSON.parse(
    readFileSync(resolve(frontend, 'src/lib/legal/terms.json'), 'utf8')
  )
  const currentTermsPath =
    termsManifest[termsManifest.length - 1]?.path ?? '/_/terms/v2.txt'
  const lastModified = git('log', '-1', '--format=%cs', '--', ...inputs)
  write('_/knowledge.json', JSON.stringify(manifest, null, 2) + '\n')
  write(
    'llms.txt',
    `# dMsg (dMsg 端密)\n\n> dMsg is a post-quantum end-to-end encrypted private workspace for passwords, keys, files, email, and AI permissions. It uses hybrid X-Wing (ML-KEM-768 + X25519) encryption and hybrid Ed25519 + ML-DSA-65 signatures, verifies device authority and recipient email keys against Internet Computer (ICP) canisters controlled by the ICPanda SNS Root (d7wvo-iiaaa-aaaaq-aacsq-cai), supports @dmsg.net and custom-domain internet email plus browser file sharing/collection without recipient sign-up, and connects AI agents via local MCP with masked secrets and explicit human approval.\n\n## Key facts\n\n- Brand names: dMsg (English), dMsg 端密 / 端密 (Chinese), dMsg - Private Workspace (App Store & Google Play).\n- Category: post-quantum end-to-end encrypted vault, local file library, encrypted email & contacts, controlled file sharing & collection, and AI agent permissions.\n- Platforms: iPhone and iPad (App Store), Android (Google Play), Mac with Apple Silicon, Windows x64; command line also on Linux.\n- Price: ${priceFact(membership, false)}\n- Post-quantum cryptography: hybrid X-Wing (ML-KEM-768 + X25519) with AES-256-GCM and hybrid Ed25519 + ML-DSA-65 signatures; offline PQ Recovery Kit (DMSG-PQK1) supports asymmetric post-quantum content-root recovery.\n- Post-quantum email: dMsg-to-dMsg mail verifies recipient X-Wing keys directly against ICP-certified account state (no manual PGP fingerprints, blocking provider MITM key swaps), auto-rotates EmailKey on device revocation, holds up to 25 MiB per recipient natively, and converts 25–100 MiB attachments into signed encrypted cloud links. External SMTP mail (@dmsg.net, privacy aliases, and custom domains) arrives with honest weakest-link labels, 14-day Screener isolation, and X-Wing encryption before storage.\n- Recipients need no account to open a shared file or vault-snapshot link, or to upload through a file-request link (Plus and above). Face-to-face encrypted Nearby Share works directly across devices.\n- Vault records, contacts (vCard 4.0) and email indexes sync across authorized devices. Local library files upload only when the owner backs up or shares a copy. Portable password-encrypted .dmsgvault exports cover ordinary vault items and optional attachments.\n- AI agents connect through local MCP with their own Agent ID and granted capabilities. Concealed fields and OTP stay masked; supported local credential-use policies (currently GitHub issue.create on a specified repository) and formal signatures require explicit human approval. Autonomous Agent Mail stays separate from human dMsg Email.\n- Governance: each dMsg control canister lists the ICPanda SNS root as its only controller; see https://dashboard.internetcomputer.org/sns/d7wvo-iiaaa-aaaaq-aacsq-cai. Apps and the cloud service are released and operated outside that vote.\n- On-chain recovery is off by default for new accounts and must be enabled in advance.\n\nPublic information requires no login or JavaScript. Workspace access requires the owner's explicit capabilities. These documents are generated with the website from public source; source implementation, released binaries and deployed services can differ. Keep each document's review dates and limitations. Use tools/list for the installed MCP catalog.\n\n## Start here\n\n- [Product, installation, agent setup, pricing and trust boundaries](${origin}/index.md)\n- [简体中文产品与接入指南](${origin}/index.zh.md)\n- [Build revision, generation time and content hashes](${origin}/_/knowledge.json)\n- [Latest releases and checksums](${github}/releases/latest)\n\n## Public implementation and contracts\n\n${sources.map((source) => `- [${source.title}](${source.url})`).join('\n')}\n\n## Optional\n\n- [Complete English guide and public reference bundle](${origin}/llms-full.txt): Large file; prefer individual references for a focused question.\n- [Privacy policy](${origin}/_/privacy)\n- [Terms of service](${origin}${currentTermsPath})\n- [Delete account guide](${origin}/_/delete-account)\n- [Redeem membership code](${origin}/_/redeem)\n- [Source repository](${github})\n`
  )
  write(
    'llms-full.txt',
    [guides[0].text, ...documents.map(({ text }) => text)].join('\n\n---\n\n')
  )
  write(
    'robots.txt',
    `User-agent: *\nAllow: /\nDisallow: /legacy\nDisallow: /_/login\nDisallow: /_/connect\nDisallow: /_/channel\nDisallow: /_/setting\nDisallow: /s/\nDisallow: /r/\n\nSitemap: ${origin}/sitemap.xml\n`
  )
  // List real static HTML documents only. Do not advertise dynamic profiles or
  // login/share/redeem URLs.
  const sitemapPaths = [
    '/',
    '/_/about.html',
    '/_/about.zh.html',
    '/_/privacy',
    '/_/terms',
    '/_/support',
    '/_/delete-account',
    '/_/verify'
  ]
  write(
    'sitemap.xml',
    `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${sitemapPaths.map((path) => `  <url><loc>${origin}${path}</loc><lastmod>${lastModified}</lastmod></url>`).join('\n')}\n</urlset>\n`
  )
  return manifest
}

if (
  process.argv[1] &&
  resolve(process.argv[1]) === fileURLToPath(import.meta.url)
) {
  const manifest = buildPublicContent()
  console.log(
    `Built public reading pages and ${manifest.documents.length} Markdown documents (${manifest.sourceRevision.slice(0, 8)}${manifest.sourceDirty ? ', working tree' : ''}).`
  )
}
