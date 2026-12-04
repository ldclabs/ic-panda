# PQMail/1：后量子端到端加密邮件开放标准（草案 v0.3）

> **状态**：工作草案，厂商中立的核心规范。**Schema**：[pqmail-v1.cddl](pqmail-v1.cddl) · **测试向量**：[pqmail-v1.vectors.json](../../tests/vectors/pqmail-v1/pqmail-v1.vectors.json) · **可选扩展**：[PQMail-AI/1](pqmail-ai-v1_zh.md)。
> **约定**：**MUST**、**MUST NOT**、**SHOULD**、**SHOULD NOT**、**MAY** 按 RFC 2119 / RFC 8174 解释。协议标识 `PQMail/1`、`application/pqmail*` 媒体类型、COSE 私用头 `-65540` 与私用算法值 `-65550..-65552` 在完成 IANA 注册前均为实验值。

---

## 1. 范围

邮件常承载需要长期保密的内容，是“先截获、后解密”（HNDL）的目标。PQMail/1 只定义跨厂商互通所需的最小核心，并经现有 SMTP、IMAP、JMAP 传递：

| 层 | 内容 | 章节 |
| --- | --- | --- |
| L0 | 邮箱身份、算法、`AKP` 公钥与 `kid`、确定性 CBOR | §2 |
| L1 | 签名清单、信封与附件分块流 | §3 |
| L2 | 公钥束与发现方式（Profile 0/A/B/C） | §4 |
| L3 | `PQMail-over-SMTP`（必选）；HTTPS / JMAP 附件拉取（可选） | §3.4、§5 |

多设备同步、本地搜索、入站明文邮件的静态加密与反垃圾策略由实现自行决定。AI 结构化载荷与委托 Agent 身份见可选扩展 [PQMail-AI/1](pqmail-ai-v1_zh.md)。

核心取舍：

1. 签名只有一种形式：Tag 18 `COSE_Sign1` 加单槽复合签名，不使用多签数组或签名策略头。
2. 每位收件人用 HPKE 直接封装 32 字节消息密钥 `MEK`；不同算法的收件人共用一个信封，信封中的承诺保证大家解出同一个 `MEK`。
3. 正文为 `text_plain` / `text_html`；内联媒体、附件、日历与转发原信都放在 `parts[]`，大附件单独加密、按需拉取。
4. 密送只有一种方式：每位密送收件人一个单独信封。
5. 不传输可推导的值：`kid`、HPKE 套件、分块数与密文长度都由其他字段算出。

---

## 2. L0：身份、算法与编码

### 2.1 邮箱身份

- **规范地址**：字符串 `"mailto:" || local || "@" || domain`，按字面 UTF-8 使用，不做 RFC 6068 百分号编码。`domain` **MUST** 经 IDNA2008 转为小写 A-label 且无尾随点；`local` **MUST** 符合 RFC 5322 / RFC 6531 且不含控制字符。
- **目录查找摘要**：只把 `local` 中的 ASCII `A-Z` 转为小写（其他字节不变），再计算：
  ```text
  local_hash = hex_lower(SHA-256(UTF-8(ascii_lowercase(local))))
  ```
- 取得公钥束后，客户端 **MUST** 核验 `bundle.address` 的域名与目标相同、`local` 在 ASCII 大小写不敏感意义下与目标相同。此后所有密码学上下文（HPKE `info`、`cwt-claims.iss`、清单中的地址）**MUST** 使用 `bundle.address` 的原样字符串。
- 公钥束可用 `stable_subject_uri` 绑定一个不变的 URI（如 `did:` 或 `https:`），用于发现邮箱被回收并转给他人。协议不要求专有账户 ID。

### 2.2 算法

实现 **MUST** 支持下表全部算法，因此无需协商：HPKE 套件由收件人加密公钥的 `alg` 决定，签名算法与对称 AEAD 由发件人选择。

| 类别 | `alg` | 组成 | 默认 | 尺寸 |
| --- | --- | --- | --- | --- |
| HPKE 公钥 | `-65551` | X-Wing (`0x647a`) + HKDF-SHA256 (`0x0001`) + AES-256-GCM (`0x0002`) | 是 | 公钥 1,216 B，`enc` 1,120 B |
| HPKE 公钥 | `-65552` | ML-KEM-1024 (`0x0042`) + HKDF-SHA384 (`0x0002`) + AES-256-GCM (`0x0002`) | | 公钥 1,568 B，`enc` 1,568 B |
| 签名 | `-65550` | `MLDSA65-Ed25519-SHA512` 复合签名（RFC 10073） | 是 | 公钥 1,984 B，签名 3,373 B |
| 签名 | `-49` / `-50` | ML-DSA-65 / ML-DSA-87（RFC 9964） | | 签名 3,309 B / 4,627 B |
| 对称 AEAD | `3` / `24` | AES-256-GCM / ChaCha20-Poly1305（COSE 算法值） | `3` | nonce 12 B，tag 16 B |

HPKE 只封装 32 字节的 `MEK`，套件内的 AEAD 不影响性能；无 AES 硬件加速的设备可为正文与附件选用 AEAD `24`。`-65550` 是私用占位值：COSE 中对应 draft-ietf-jose-pq-composite-sigs 的 `ML-DSA-65-Ed25519`（申请值 `-59`），IANA 分配后改用正式值。

### 2.3 复合签名、`AKP` 公钥与校验

1. **`MLDSA65-Ed25519-SHA512`**（RFC 10073 构造，COSE 中 `ctx` 为空串）：公钥为 `pk_mldsa65[1952] || pk_ed25519[32]`，签名为 `sig_mldsa65[3309] || sig_ed25519[64]`。对 COSE `Sig_structure` 字节串 `M`：
   ```text
   Prefix = "CompositeAlgorithmSignatures2025"     ; 32 B ASCII
   Label  = "COMPSIG-MLDSA65-Ed25519-SHA512"       ; 30 B ASCII
   M'     = Prefix || Label || 0x00 || SHA-512(M)  ; 0x00 为空 ctx 的长度字节，共 127 B
   sig_mldsa65 = ML-DSA-65.Sign(sk_mldsa65, M', ctx = Label)
   sig_ed25519 = Ed25519.Sign(sk_ed25519, M')
   ```
   验签 **MUST** 两个分量都通过。两个分量签的都是 `M'` 而非 `M`，剥离出的单个分量不能当作对 `M` 的普通 ML-DSA 或 Ed25519 签名使用。
2. **`AKP` 公钥**（RFC 9964，`kty = 7`）：所有公钥恰为 `{1: 7, 3: alg, -1: pub}`，解码器 **MUST** 拒绝含其他成员（包括 `kid`、`key_ops` 与私钥参数 `-2`）的公钥。`kid = SHA-256(CanonicalCBOR(公钥))`，即 RFC 9964 §6 的指纹。
3. **公钥校验**（导入公钥束时 **MUST** 执行）：
   - X-Wing 公钥的 ML-KEM-768 部分与 ML-KEM-1024 公钥执行 FIPS 203 §7.2 封装密钥检查（全部 12 位系数 `< 3329`）；
   - 复合签名公钥的前 1,952 B 须为合法 ML-DSA-65 公钥，后 32 B 须为规范编码且非小阶的 Ed25519 点。

### 2.4 确定性 CBOR 与记法

所有结构 **MUST** 采用 RFC 8949 §4.2.1 Core Deterministic Encoding：定长、整数与长度最短编码、键按编码字节排序；禁止浮点数、`null`、重复键与尾随字节；缺省的可选字段直接省略。解码器 **MUST** 拒绝不符合上述规则的输入，嵌套深度 **SHOULD** 不超过 32。验签时使用收到的 `protected` 原始字节，不重新编码。

记法：`CanonicalCBOR([...])` 中的 `"…"` 为文本串（tstr），`b"…"` 为字节串（bstr）；`||` 为字节拼接，其中的 `"…"` 指其 ASCII 字节。

---

## 3. L1：消息容器

### 3.1 先签名、再填充、后加密

顶层对象为 `PQMailEnvelope`（`application/pqmail+cbor; version=1`），结构见 [pqmail-v1.cddl](pqmail-v1.cddl)。发送步骤：

1. **清单**：构造 `PQMailManifest`，按 §2.4 编码为 `manifest_bytes`。
2. **签名**：生成 Tag 18 `COSE_Sign1`（`PQMailSignedManifest`）：
   - `protected` 必含 `1`（alg）、`2`（crit，至少含 `15`、`16`）、`3`（`"application/pqmail-manifest+cbor"`）、`4`（签名公钥的 `kid`）、`15`（cwt-claims：`iss` = `Manifest.from.uri`，`iat`）、`16`（typ：`"application/pqmail-signed+cose;v=1"`）；
   - `external_aad` 为 `b"pqmail/v1/signed-manifest"`：
     ```text
     Sig_structure = CanonicalCBOR(["Signature1", protected, b"pqmail/v1/signed-manifest", manifest_bytes])
     ```
   - `unprotected` 可带 RFC 9921 `3161-ctt` 时间戳（头 `270`，`MessageImprint` 为 CBOR 编码的 `signature` 字段的哈希）。
3. **填充**：设 `signed_bytes = CanonicalCBOR(PQMailSignedManifest)`，长度为 `L`。选桶长 `B >= L + 1`（**SHOULD** 取 2 的幂，上限 2 MiB = 2,097,152 B）：
   ```text
   padded = signed_bytes || 0x80 || 0x00 * (B - L - 1)
   ```
   解密方去掉末尾所有 `0x00` 后，**MUST** 确认最后一个字节是 `0x80`，去掉它再解码。
4. **加密清单**：生成 32 字节随机 `MEK`，无论收件人使用哪种 HPKE 公钥，都用 HKDF-SHA256 的 Expand 派生：
   ```text
   commitment     = HKDF-Expand-SHA256(MEK, "pqmail/v1/commitment"     || msg_id, 32)
   manifest_key   = HKDF-Expand-SHA256(MEK, "pqmail/v1/manifest-key"   || msg_id, 32)
   manifest_nonce = HKDF-Expand-SHA256(MEK, "pqmail/v1/manifest-nonce" || msg_id, 12)
   manifest_aad   = CanonicalCBOR(["pqmail/v1/manifest", aead_alg, msg_id])
   encrypted_manifest = AEAD-Seal(manifest_key, manifest_nonce, manifest_aad, padded)
   ```
   `commitment` 写入信封。AES-GCM 与 ChaCha20-Poly1305 都不对密钥作承诺；有了它，通过检查的收件人必定使用同一个 `MEK`，从而解出同一份清单。
5. **封装 `MEK`**：对每位收件人执行 RFC 9180 `SealBase(pkR, info, "", MEK)`（`aad` 为空），密文恒为 48 B：
   ```text
   info = CanonicalCBOR(["pqmail/v1/recipient", recipient_address, msg_id, kid])
   ```

接收方按 `kid` 找到自己的条目，用对应私钥的套件解出 `MEK`，**MUST** 先核对 `commitment`，再解密、去填充、验签：

- 签名公钥 **MUST** 取自发件人公钥束中 `kid` 等于 `protected` 头 `4` 的 `signing-key-entry`；`typ` 与 `crit` 按上文检查，`crit` 中有未实现的头时 **MUST** 拒绝；
- `cwt-claims.iss`、发件人 `bundle.address` 与 `Manifest.from.uri` **MUST** 相同，`Manifest.msg_id` **MUST** 等于信封 `msg_id`；
- 签名公钥设有 `revoked_at` 时，**MUST** 有早于 `revoked_at` 的独立时间证据（RFC 9921 时间戳、KT 日志时间或收件服务器的接收时间），不得仅凭 `iat`；
- 签名公钥设有 `restricted_to_extension` 时，未实现该扩展的验证方 **MUST** 拒绝。

### 3.2 清单（`PQMailManifest`）

结构与 JMAP 相近：

- 正文：`15: text_plain`、`16: text_html`（UTF-8）；
- `17: parts[]`：HTML 内联图片（`disposition = 1`，带 `content_id`）、附件（`disposition = 2`，带 `filename`）、`text/calendar` 与 `message/rfc822` 都作为 part；`data` 为内联字节串或 `encrypted-blob-ref`，二者由 CBOR 类型区分；
- `text_plain`、`text_html`、`parts` **MUST** 至少有一项。

### 3.3 密送（Bcc）与防隐蔽转发

**发送**：

1. 发给 To/Cc 的主信封中 **MUST** 省略 `Manifest.bcc`。
2. 每位密送收件人单独一个信封：新的随机 `msg_id`、独立的 `MEK` 与外层 `Message-ID`，`recipients` 只含该收件人，并在清单 `bcc`（键 `7`）中写入其地址。内层 `rfc5322_message_id` 与主信封相同，以保持会话线程。

**接收**（本邮箱地址记为 `self`）：

- `Manifest.bcc` 存在时，**MUST** 满足 `self == Manifest.bcc.uri`；用户对此邮件“全部回复”前，客户端 **MUST** 提示这会暴露其密送身份；
- `Manifest.bcc` 不存在时，**MUST** 满足 `self ∈ Manifest.to ∪ Manifest.cc`，或 `self == Manifest.from.uri`（发件人自存副本）；
- 不满足时，客户端 **MUST NOT** 把它当作发件人直接发给本人的邮件展示，并 **MUST** 提示它可能被他人重新封装转发。

### 3.4 附件分块流（`encrypted-blob-ref`）

小资源（**SHOULD** `<= 64 KiB`）直接以字节串内联在清单中，大资源用 `encrypted-blob-ref`：

- 每个资源独立生成 16 B `stream_id` 与 32 B 随机 `blob_key`（与 `MEK` 无关，**MUST NOT** 出现在 URL 中）。`chunk_size` 为 `64 KiB .. 4 MiB` 之间的 2 的幂，默认 1 MiB。
- 块数 `n = max(1, ceil(plaintext_size / chunk_size))`。除末块外每块明文恰为 `chunk_size` 字节；密文为 `ct_0 || … || ct_{n-1}`，恰为 `plaintext_size + 16 × n` 字节，第 `i` 块起始于 `i × (chunk_size + 16)`。长度不符时 **MUST** 拒绝。
- 第 `i` 块（`i` 为 u32）的密钥、nonce 与 AAD：
  ```text
  chunk_key          = HKDF-Expand-SHA256(blob_key, "pqmail/v1/chunk-key"   || stream_id, 32)
  chunk_nonce_prefix = HKDF-Expand-SHA256(blob_key, "pqmail/v1/chunk-nonce" || stream_id, 8)
  nonce_i = chunk_nonce_prefix || uint32_be(i)
  aad_i   = CanonicalCBOR(["pqmail/v1/chunk", aead_alg, stream_id, i, i == n - 1])
  ```
- `ciphertext_sha256` 是整段密文的 SHA-256。同信的其他收件人也持有 `blob_key`，所以逐块解出的内容在下载完毕并核对 `ciphertext_sha256` 之前 **MUST NOT** 视为已验证。
- `blob-source` **MUST** 至少给出一种来源：
  1. `mime_cid`：同一封邮件中的密文 MIME 部件（§5.2），值为其 `Content-ID` 去掉尖括号后的内容；
  2. `https_locators`：支持 `Range` 的 HTTPS 地址，可附短期只读 Bearer 令牌；收件方服务器无需密钥即可复制密文，并用 `ciphertext_sha256` 核对；
  3. `jmap_blob_id`：JMAP blobId。

---

## 4. L2：公钥发现

### 4.1 公钥束（`PQMailKeyBundle`）

公钥束是 Tag 18 `COSE_Sign1`，`external_aad = b"pqmail/v1/key-bundle"`，由束内一把未设 `restricted_to_extension` 的签名公钥自签名；`cwt-claims.iss` **MUST** 等于载荷中的 `address`。载荷包括：

- 有效期 `issued_at` / `expires_at`（`expires_at > issued_at`），过期后发件人 **MUST** 重新获取；
- `encryption_keys`：只列现用的 HPKE 公钥，按偏好排序，发件人 **MUST** 使用第一把自己支持的公钥。公钥移出公钥束后，收件人自行保留其私钥，以解密按旧缓存加密的邮件；
- `signing_keys`：每台设备或每个委托单元一把签名公钥，带 `valid_from`，可带 `revoked_at` 与 `restricted_to_extension`。

`prev_bundle_hash` 是上一版公钥束载荷（`payload` 字节串的内容）的 SHA-256。它不覆盖 `unprotected`，因此附加或更换证明不会改变哈希链。

### 4.2 发现方式

按 Profile B/C、A、0 的顺序取用。

| Profile | 获取与证明 | 安全等级 |
| --- | --- | --- |
| **0：带内头** | 发件方在外层 `PQMail-Key` 头中附带公钥束（折叠的 Base64）。仅当目录对该地址明确返回 `404`、`bundle.address` 与外层 `From` 一致、且收件服务器的 `Authentication-Results`（RFC 8601）显示该 `From` 域 DMARC 通过时，客户端才可首次信任（TOFU） | `pqmail_e2ee_tofu` |
| **A：HTTPS 目录** | `GET https://<domain>/.well-known/pqmail/keys/<local_hash>` 返回公钥束（`application/pqmail-key-bundle+cose`），`404` 表示没有；可附 `dnssec-dane/1` 证明 | `pqmail_e2ee_tofu` |
| **B：密钥透明** | 在 A 的基础上附 `ietf-keytrans/1` 包含证明与一致性证明 | `pqmail_e2ee_verified` |
| **C：认证状态** | `certified-state/1` 等可验证注册表直接证明“地址 → 公钥束” | `pqmail_e2ee_verified` |

**轮换**：新公钥束的 `bundle_version` 更大、`prev_bundle_hash` 指向已缓存的上一版，且签名公钥也在上一版中、未吊销、不受限（或新公钥束带有 B/C 证明）时，客户端静默更新缓存。`stable_subject_uri` 改变、无证明的非链式重置，或 B/C 证明校验失败时，**MUST** 阻断并告警。

---

## 5. L3：`PQMail-over-SMTP`

### 5.1 基本结构（RFC 1847）

```text
From: Alice <alice@provider-a.example>
To: Bob <bob@provider-b.example>
Date: Fri, 04 Dec 2026 16:30:00 +0000
Message-ID: <019ae8f1-9c2a-7b4d-8f12-3c4d5e6f7a8b@provider-a.example>
MIME-Version: 1.0
Subject: ...
PQMail-Key: <可选：Profile 0 公钥束，折叠的 Base64>
Content-Type: multipart/encrypted;
    protocol="application/pqmail-encrypted";
    boundary="pqmail-enc-7f3a"

--pqmail-enc-7f3a
Content-Type: application/pqmail-encrypted

Version: 1
--pqmail-enc-7f3a
Content-Type: application/octet-stream; name="envelope.pqm"
Content-Disposition: inline; filename="envelope.pqm"
Content-Transfer-Encoding: base64

<Base64 编码的 PQMailEnvelope>
--pqmail-enc-7f3a--
```

- 外层 `Subject` **MUST** 为 `...`，外层 **MUST NOT** 含 `Bcc`、`In-Reply-To`、`References`。客户端 **MUST** 只展示解密并验签后的清单头；外层 `From` 的地址按 §2.1 的比较规则与 `Manifest.from.uri` 不一致时，**MUST** 告警。
- 一次发送中有不支持 PQMail/1 的收件人时，客户端 **MUST** 提示并拆成加密组与明文组分别投递，**MUST NOT** 因此把支持 PQMail/1 的收件人降为明文。

### 5.2 同信携带附件密文

使用 `mime_cid` 时，顶层改为 `multipart/related`（RFC 2387）：根部件是 §5.1 的 `multipart/encrypted`，每个附件密文是其后的一个兄弟部件。

```text
Content-Type: multipart/related; type="multipart/encrypted"; boundary="pqmail-rel-91c2"

--pqmail-rel-91c2
Content-Type: multipart/encrypted;
    protocol="application/pqmail-encrypted";
    boundary="pqmail-enc-7f3a"

<同 §5.1 的两个部件>
--pqmail-rel-91c2
Content-Type: application/octet-stream
Content-ID: <blob-1.c84f@provider-a.example>
Content-Transfer-Encoding: base64

<Base64 编码的 ct_0 || … || ct_{n-1}>
--pqmail-rel-91c2--
```

IMAP 客户端可先用 `BODYSTRUCTURE` 只取根部件展示正文，再按需 `FETCH` 附件部件。

---

## 6. 安全等级、IANA 与测试向量

### 6.1 安全等级

按最弱一环取值。涉及的公钥：收信时为发件人的签名公钥，发信时为全部收件人的加密公钥。

| 标识 | 条件 |
| --- | --- |
| `pqmail_e2ee_verified` | PQMail/1 解密、签名与意图校验均通过，且涉及的公钥都经 Profile B 或 C 验证 |
| `pqmail_e2ee_tofu` | 同上，但至少一把公钥来自 Profile 0 或 A |
| `external_tls_pq` / `external_tls` / `external_plain` | 非端到端加密邮件；收件方服务器对其做静态加密不改变此等级 |

### 6.2 待注册项

| 注册表 | 占位值 | 用途 |
| --- | --- | --- |
| Media Types | `application/pqmail-encrypted` | RFC 1847 控制部件 |
| Media Types | `application/pqmail+cbor` | 信封 |
| Media Types | `application/pqmail-manifest+cbor`、`application/pqmail-signed+cose` | 清单的 COSE content type 与 typ |
| Media Types | `application/pqmail-key-bundle+cbor`、`application/pqmail-key-bundle+cose` | 公钥束的 COSE content type 与 typ；目录响应 |
| COSE Header Parameters | `-65540`（`trust_proofs`） | 公钥束 `unprotected` 中的证明 |
| COSE Algorithms | `-65550`；`-65551`、`-65552` | 复合签名；X-Wing 与 ML-KEM-1024 HPKE 公钥 |
| Message Headers | `PQMail-Key` | Profile 0 |
| Well-Known URIs | `pqmail` | Profile A |

### 6.3 测试向量

[pqmail-v1.vectors.json](../../tests/vectors/pqmail-v1/pqmail-v1.vectors.json) 由 `node scripts/gen-pqmail-vectors.mjs` 从固定种子生成，重复运行逐字节一致（确定性 ML-DSA 签名与定种子的 ML-KEM 封装需要 OpenSSL 3.5+ 命令行）。`node scripts/verify-pqmail-vectors.mjs` 只用 Node.js 内置模块校验，与生成脚本不共享代码（需 Node.js 内置的 OpenSSL 支持 ML-KEM 与 ML-DSA）：

| 编号 | 场景 | 预期 |
| --- | --- | --- |
| `TV-01` | 目录查找摘要；确定性 CBOR 与 `kid` | 字节一致 |
| `TV-02` | 键序错误、非最短整数、尾随字节；`AKP` 公钥含 `-2` 或 `kid` | 拒绝 |
| `TV-03` | 未知的非关键头、`ext-key >= 65536` 的清单字段 | 忽略并通过 |
| `TV-04` | 未知 `crit` 头；未实现扩展的受限签名公钥；受限公钥签署的公钥束 | 拒绝 |
| `TV-05` | 公钥含系数 `>= 3329` | 拒绝 |
| `TV-06` | 公钥束与清单的复合签名 | 通过 |
| `TV-07` | 篡改任一签名分量；换用其他对象的 `external_aad` | 拒绝 |
| `TV-08` | X-Wing 与 ML-KEM-1024 收件人共用信封；承诺；桶填充 | 通过 |
| `TV-09` | 收件人条目挪给其他地址或其他 `msg_id`；承诺不符；已签名清单装入其他 `msg_id` 的信封；填充缺少 `0x80` | 拒绝 |
| `TV-10` | 密送单独信封；To 或密送收件人重新封装后转给第三方 | 通过 / 拒绝 |
| `TV-11` | 分块 AEAD 与整段哈希；块重排、截断、多余的空末块 | 通过 / 拒绝 |
| `TV-12` | RFC 1847 两部件解析；外层 `From` 伪造 | 通过 / 告警 |
