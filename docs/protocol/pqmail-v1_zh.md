# PQMail/1：后量子端到端加密邮件开放标准（草案 v0.4）

> **状态**：工作草案，厂商中立的核心规范。**Schema**：[pqmail-v1.cddl](pqmail-v1.cddl) · **测试向量**：[pqmail-v1.vectors.json](../../tests/vectors/pqmail-v1/pqmail-v1.vectors.json) · **可选扩展**：[PQMail-AI/1](pqmail-ai-v1_zh.md)。
> **约定**：**MUST**、**MUST NOT**、**SHOULD**、**SHOULD NOT**、**MAY** 按 RFC 2119 / RFC 8174 解释。协议标识 `PQMail/1`、`application/pqmail*` 媒体类型、COSE 私用头 `-65540` 与私用算法值 `-65550..-65552` 在完成 IANA 注册前均为实验值。

---

## 1. 范围

发件人发现收件人的公钥（§4），签署一份清单，用随机消息密钥 `MEK` 加密清单，再为每位收件人封装同一把 `MEK`（§3）。每位密送收件人单独收一个信封。实现 **MUST** 支持通过 MIME 投递信封和附件密文（§5），可经 IMAP 或 JMAP 读取。

SMTP 路由地址、投递时间及大致大小对邮件服务商可见，信封中的收件公钥 `kid` 也可跨信关联。静态收件私钥泄露后，此前为该公钥封装的邮件也可被解密。多设备同步、本地存储与反垃圾策略由实现决定。

---

## 2. 身份、算法与编码

### 2.1 邮箱身份

从单个 SMTP 邮箱提取 `local` 与 DNS 域名。按 RFC 5321 / RFC 6531 解析本地部分，保留大小写及 Unicode 原样，拒绝控制字符；按最少引号规则序列化为 `local`（能写成 Dot-string 就去掉引号，否则加双引号，仅转义双引号和反斜杠）。域名按 IDNA2008 转为小写 ASCII，去掉尾随点。

```text
lookup_local = ascii_lowercase(local)              ; only A-Z → a-z
local_hash = hex_lower(SHA-256(UTF-8(lookup_local)))
address    = "mailto:" || pct_encode(UTF-8(local)) || "@" || domain
```

`pct_encode` 只保留 ASCII 字母、数字及 `-._~`，其余每个字节写为大写 `%HH`。例如 `A+b@EXAMPLE.org` 的规范地址为 `mailto:A%2Bb@example.org`，目录摘要的输入为 `a+b`。[RFC 6068 §2](https://www.rfc-editor.org/rfc/rfc6068#section-2)

PQMail 有意将同域本地部分仅 ASCII 大小写不同的拼写视为同一身份。参与域 **MUST** 保证同一 `(domain, lookup_local)` 只对应一个邮箱主体；若大小写变体分属不同用户，该组地址均不得发布公钥束或启用带内引导。查询、缓存和外层 From 核对均比较这对值；匹配后，HPKE `info`、清单地址与 `iss` **MUST** 使用相应 `bundle.address` 的原样字符串。SMTP 投递保留实际邮箱拼写。[RFC 5321 §2.4](https://www.rfc-editor.org/rfc/rfc5321#section-2.4)

### 2.2 算法

实现 **MUST** 支持下表全部算法，因此无需协商：HPKE 套件由收件人加密公钥的 `alg` 决定，签名算法与对称 AEAD 由发件人选择。

| 类别 | `alg` | 组成 | 默认 | 尺寸 |
| --- | --- | --- | --- | --- |
| HPKE 公钥 | `-65551` | X-Wing (`0x647a`) + HKDF-SHA256 (`0x0001`) + AES-256-GCM (`0x0002`) | 是 | 公钥 1,216 B，`enc` 1,120 B |
| HPKE 公钥 | `-65552` | ML-KEM-1024 (`0x0042`) + HKDF-SHA384 (`0x0002`) + AES-256-GCM (`0x0002`) | | 公钥 1,568 B，`enc` 1,568 B |
| 签名 | `-65550` | `MLDSA65-Ed25519-SHA512` 复合签名（RFC 10073） | 是 | 公钥 1,984 B，签名 3,373 B |
| 签名 | `-49` / `-50` | ML-DSA-65 / ML-DSA-87（RFC 9964） | | 签名 3,309 B / 4,627 B |
| 对称 AEAD | `3` / `24` | AES-256-GCM / ChaCha20-Poly1305（COSE 算法值） | `3` | nonce 12 B，tag 16 B |

发件人从自己的签名公钥确定签名算法。对未知算法 **MUST NOT** 套用默认算法。`-65550` 固定表示下述构造；今后的注册值须由后续规范明确引入，不能就地替换 `alg`，因为它参与 `kid` 计算。[HPKE 注册表](https://www.iana.org/assignments/hpke/hpke.xhtml) · [COSE 复合签名草案](https://www.ietf.org/archive/id/draft-ietf-jose-pq-composite-sigs-06.html)

### 2.3 复合签名、`AKP` 公钥与校验

1. **`MLDSA65-Ed25519-SHA512`**（RFC 10073 构造，COSE 中 `ctx` 为空串）：公钥为 `pk_mldsa65[1952] || pk_ed25519[32]`，签名为 `sig_mldsa65[3309] || sig_ed25519[64]`。对 COSE `Sig_structure` 字节串 `M`：
   ```text
   Prefix = "CompositeAlgorithmSignatures2025"     ; 32 B ASCII
   Label  = "COMPSIG-MLDSA65-Ed25519-SHA512"       ; 30 B ASCII
   M'     = Prefix || Label || 0x00 || SHA-512(M)  ; 0x00 为空 ctx 的长度字节，共 127 B
   sig_mldsa65 = ML-DSA-65.Sign(sk_mldsa65, M', ctx = Label)
   sig_ed25519 = Ed25519.Sign(sk_ed25519, M')
   ```
   两个分量 **MUST** 独立生成、专用于这一把复合公钥，验签均须通过。纯 ML-DSA（`-49` / `-50`）按 RFC 9964 直接对 `M` 签名，`ctx` 为空。
2. **`AKP` 公钥**（RFC 9964，`kty = 7`）：所有公钥恰为 `{1: 7, 3: alg, -1: pub}`，解码器 **MUST** 拒绝含其他成员（包括 `kid`、`key_ops` 与私钥参数 `-2`）的公钥。`kid = SHA-256(CanonicalCBOR(公钥))`，即 RFC 9964 §6 的指纹。
3. **公钥校验**（导入公钥束时 **MUST** 执行）：
   - X-Wing 公钥的 ML-KEM-768 部分与 ML-KEM-1024 公钥执行 FIPS 203 §7.2 封装密钥检查（全部 12 位系数 `< 3329`）；
   - 复合签名公钥的前 1,952 B 须为合法 ML-DSA-65 公钥，后 32 B 须为规范编码且非小阶的 Ed25519 点。

### 2.4 确定性 CBOR 与记法

所有结构 **MUST** 采用 RFC 8949 §4.2.1 Core Deterministic Encoding：定长、整数与长度最短编码、键按编码字节排序；禁止浮点数、`null`、重复键与尾随字节；缺省的可选字段直接省略。解码器 **MUST** 拒绝不符合上述规则的输入，嵌套深度 **SHOULD** 不超过 32。验签时使用收到的 `protected` 原始字节，不重新编码。

记法：`CanonicalCBOR([...])` 中的 `"…"` 为文本串（tstr），`b"…"` 为字节串（bstr）；`||` 为字节拼接，其中的 `"…"` 指其 ASCII 字节。

清单与公钥束共用一条 Tag 18 `COSE_Sign1` 验证规则。接收方 **MUST** 按 CDDL 核对四个槽、对应对象的 `content type` 与 `typ`、`kid` 及 `alg == 所选公钥.alg`。两个头映射不得有同名字段。`crit` 必含 15、16，列表中每个标签必须唯一、实际位于 `protected` 且语义已实现，否则拒绝。其余未知非关键头及 CDDL 允许的扩展字段可忽略。[RFC 9052 §3](https://www.rfc-editor.org/rfc/rfc9052#section-3)

本草案的两种 `typ` 均以 `;v=1.1` 结尾。v0.3 的 `;v=1` 使用字面邮箱。迁移已固定的绑定时，先按旧规则读出邮箱再按 §2.1 编码，保留原版本、载荷哈希、公钥和信任等级，按 §4.2 接受新束。

---

## 3. 消息容器

### 3.1 先签名、再填充、后加密

顶层对象为 `PQMailEnvelope`（`application/pqmail+cbor; version=1`），结构见 [pqmail-v1.cddl](pqmail-v1.cddl)。发送步骤：

1. **清单**：构造 `PQMailManifest`，按 §2.4 编码为 `manifest_bytes`。
2. **签名**：生成 Tag 18 `COSE_Sign1`（`PQMailSignedManifest`）：
   - `protected` 必含 `1`（alg）、`2`（crit，至少含 `15`、`16`）、`3`（`"application/pqmail-manifest+cbor"`）、`4`（签名公钥的 `kid`）、`15`（cwt-claims：`iss` = `Manifest.from.uri`，`iat`）、`16`（typ：`"application/pqmail-signed+cose;v=1.1"`）；
   - `external_aad` 为 `b"pqmail/v1/signed-manifest"`：
     ```text
     Sig_structure = CanonicalCBOR(["Signature1", protected, b"pqmail/v1/signed-manifest", manifest_bytes])
     ```
   - `unprotected` 可带 RFC 9921 `3161-ctt` 时间戳（头 `270`，`MessageImprint` 为 CBOR 编码的 `signature` 字段的哈希）。
3. **填充**：设 `signed_bytes = CanonicalCBOR(PQMailSignedManifest)`，长度为 `L`。桶长 **MUST** 满足 `L + 1 <= B <= 2097152`，**SHOULD** 取 2 的幂：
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
   同一信封中的 `commitment` 绑定所有收件人解出的 `MEK`。每次新加密 **MUST** 使用新的随机 `msg_id`（16 B）与 `MEK`，重试可重发原密文。
5. **封装 `MEK`**：对每位收件人执行 RFC 9180 `(enc, ciphertext) = SealBase(pkR, info, b"", MEK)`，分别写入收件人条目 2 和 3；`ciphertext` 恒为 48 B：
   ```text
   info = CanonicalCBOR(["pqmail/v1/recipient", recipient_address, msg_id, kid])
   ```

接收方用自己的规范地址尝试匹配 `kid` 的条目（别名可共用公钥），按对应套件解封。`MEK` 长度、承诺或 AEAD 验证不通过的结果均不得使用；成功后去填充并按 §2.4 验签：

- 签名公钥 **MUST** 取自按 §4 接受的发件人公钥束，按 `protected` 头 `4` 选择唯一签名条目；
- `cwt-claims.iss`、发件人 `bundle.address` 与 `Manifest.from.uri` **MUST** 相同，`Manifest.msg_id` **MUST** 等于信封 `msg_id`；
- `iat` **MUST** 落在密钥有效期 `[valid_from, revoked_at)` 内（未吊销时无上界），且不得晚于验证时间。已吊销密钥还须有绑定**这份签名或邮件**的独立时间证据，满足 `iat <= 证据时间 < revoked_at`，如已验证的 RFC 9921 时间戳或可信收件服务对该邮件的接收记录。只证明公钥存在的日志时间不能给邮件定时；
- 签名公钥设有 `restricted_to_extension` 时，未实现该扩展的验证方 **MUST** 拒绝。

### 3.2 清单（`PQMailManifest`）

结构与 JMAP 相近：

- 正文：`15: text_plain`、`16: text_html`（UTF-8）；
- `17: parts[]`：内联资源用 `disposition = 1`，附件用 `2`；供 HTML 的 `cid:` 引用时须有唯一 `content_id`。`data` 为内联字节串或 `encrypted-blob-ref`。HTML 展示前须净化，默认不加载远程资源；
- `text_plain`、`text_html`、`parts` **MUST** 至少有一项。

`extra_headers` 只承载额外邮件头，不得覆盖清单字段或改变身份、收件意图的判定。

### 3.3 密送（Bcc）与防隐蔽转发

**发送**：

1. 发给 To/Cc 的主信封中 **MUST** 省略 `Manifest.bcc`。To 可以为空；To/Cc 都为空时只发送密送信封。
2. 每位密送收件人单独投递，SMTP `RCPT TO` 与信封 `recipients` 都只含该收件人，外层 To/Cc 不得列出密送地址。每个副本使用新的随机 `msg_id`、独立的 `MEK` 和外层 `Message-ID`，在清单 `bcc`（键 `7`）写入该地址，保留相同的内层 `rfc5322_message_id` 以维持会话线程。

**接收**（本邮箱地址记为 `self`）：

- `Manifest.bcc` 存在时，信封 **MUST** 只有一个收件人条目，且 `self == Manifest.bcc.uri`；用户对此邮件“全部回复”前，客户端 **MUST** 提示这会暴露其密送身份；
- `Manifest.bcc` 不存在时，收信 **MUST** 满足 `self ∈ Manifest.to ∪ Manifest.cc`。只有读取发件时已保存的“已发送”副本，才可按 `self == Manifest.from.uri` 核对；
- 不满足时，客户端 **MUST NOT** 把它当作发件人直接发给本人的邮件展示，并 **MUST** 提示它可能被他人重新封装转发。

### 3.4 附件分块流（`encrypted-blob-ref`）

小资源（**SHOULD** `<= 64 KiB`）直接以字节串内联在清单中，大资源用 `encrypted-blob-ref`：

- 每个新资源独立生成 16 B 随机 `stream_id` 与 32 B 随机 `blob_key`；`blob_key` **MUST NOT** 出现在 URL 中。重试复用原密文，改动内容须生成新密钥。`chunk_size` 为 `64 KiB .. 4 MiB` 之间的 2 的幂，默认 1 MiB。
- 块数 `n = max(1, ceil(plaintext_size / chunk_size))` **MUST** 不超过 `2^32`。使用整数运算，验证范围后再分配或请求数据。除末块外每块明文恰为 `chunk_size` 字节；密文为 `ct_0 || … || ct_{n-1}`，恰为 `plaintext_size + 16 × n` 字节，第 `i` 块起始于 `i × (chunk_size + 16)`。长度不符时 **MUST** 拒绝。
- 第 `i` 块（`i` 为 u32）的密钥、nonce 与 AAD：
  ```text
  chunk_key          = HKDF-Expand-SHA256(blob_key, "pqmail/v1/chunk-key"   || stream_id, 32)
  chunk_nonce_prefix = HKDF-Expand-SHA256(blob_key, "pqmail/v1/chunk-nonce" || stream_id, 8)
  nonce_i = chunk_nonce_prefix || uint32_be(i)
  aad_i   = CanonicalCBOR(["pqmail/v1/chunk", aead_alg, stream_id, i, i == n - 1])
  ```
- `ciphertext_sha256` 是整段密文的 SHA-256。同信的其他收件人也持有 `blob_key`，所以逐块解出的内容在下载完毕并核对 `ciphertext_sha256` 之前 **MUST NOT** 视为已验证。
- `mime_cid` 是同信中唯一附件密文部件的 Content-ID（去掉尖括号，见 §5.2）。仅当已知全体目标收件人支持 HTTPS 拉取时，才可单独提供 `https_locators`。按需拉取，代取服务须逐跳检查允许的目的地，跨源不得转发令牌或其他凭据。JMAP blobId 仅供客户端在自身账户内读取 MIME 部件。[RFC 8620 §6](https://www.rfc-editor.org/rfc/rfc8620#section-6)

---

## 4. 公钥发现

### 4.1 公钥束（`PQMailKeyBundle`）

公钥束按 §2.4 验签，`external_aad = b"pqmail/v1/key-bundle"`。自签名只能使用束内当前有效、在 `issued_at` 时也有效且不受限的签名公钥。`iss == address`、`iat == issued_at`；同一束内每个 `kid` 只能出现一次，重复即拒绝。

- 接受公钥束、发信或首次验证来信时 **MUST** 满足 `issued_at <= now < expires_at`，缓存过期须重新获取；
- `encryption_keys`：只列 §2.2 的现用 HPKE 公钥，按偏好排序，发件人使用第一把。公钥移出束后，收件人可保留私钥以解密历史邮件；
- `signing_keys`：每台设备或每个委托单元一把签名公钥，带 `valid_from`，可带 `revoked_at` 与 `restricted_to_extension`。需复验历史邮件时保留吊销条目；同一公钥不得改作另一种身份。

`prev_bundle_hash` 是上一版公钥束载荷（`payload` 字节串的内容）的 SHA-256。它不覆盖 `unprotected`，因此附加或更换证明不会改变哈希链。

### 4.2 发现方式

实现 **MUST** 支持 HTTPS 目录（A）。B/C 是可选的证明配置，0 只用于首次引导。

| Profile | 获取与证明 | 安全等级 |
| --- | --- | --- |
| **0：带内头** | A 对该地址明确返回 `404` 且没有已固定的束。外层须有唯一单邮箱 `From` 和唯一 `PQMail-Key`（折叠 Base64），束地址须匹配 From。客户端自行验证或从可信收件服务确认 DMARC 通过，且同一有效 DKIM 签名的 `d=` 等于 From 域、`h=` 覆盖这两个头。[RFC 6376 §3.5](https://www.rfc-editor.org/rfc/rfc6376#section-3.5) | `pqmail_e2ee_tofu` |
| **A：HTTPS 目录** | `GET https://<domain>/.well-known/pqmail/keys/<local_hash>` 返回公钥束（`application/pqmail-key-bundle+cose`），只允许同源重定向；`404` 表示该目录没有此地址 | `pqmail_e2ee_tofu` |
| **[B：密钥透明](pqmail-profile-b-v1_zh.md)** | `pqmail-kt/1`，日志和独立见证人共同确认邮箱的最新记录 | 证明通过后为 `pqmail_e2ee_verified` |
| **[C：认证状态](pqmail-profile-c-v1_zh.md)** | `pqmail-state/1`，注册表验证者共同确认当前状态中的邮箱映射 | 同 B |

从本地为该域选定的配置验证 `unprotected[-65540]` 中唯一匹配类型的证明，绑定规范地址及 `SHA-256(payload)`。`verifier_hint` 不授予信任。未知类型不能提升等级；选定证明缺失、重复或无效须阻断。全部检查通过后，原子保存证明检查点和邮箱绑定。

**已有缓存时**，先按 §4.1 验证候选束，再按以下顺序处理：

1. `bundle.address` 拼写改变、版本更低、同版本载荷哈希不同、已固定的 `stable_subject_uri` 被更换或删除，一律阻断并告警。相同版本、相同载荷可复用仍有效的缓存。
2. 更高版本须有 B/C 对新束的有效证明，或同时满足：`prev_bundle_hash` 等于缓存载荷哈希，签名公钥在缓存束中不受限，且在新束签发时和当前都有效。
3. 已接受的 B/C 绑定在接纳新束时仍须 B/C 证明。目录错误、超时或 `404` 均不得清除固定记录、回退首次信任或触发明文重发。

---

## 5. SMTP 投递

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
- 同次发送中确有不支持 PQMail/1 的收件人时，客户端 **MUST** 分组投递，明文组经发件人明确确认后才能发送。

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

收信先完成解密、发件人验签和收件意图校验，再看签名公钥的来源。发信按实际用于封装的全部收件公钥取最低等级。

| 标识 | 条件 |
| --- | --- |
| `pqmail_e2ee_verified` | 涉及的公钥都经 Profile B 或 C 验证 |
| `pqmail_e2ee_tofu` | 至少一把公钥来自 Profile 0 或 A |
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
| `TV-01` | 地址大小写、UTF-8、引号与百分号编码；目录摘要与 `kid` | 字节一致 |
| `TV-02` | 键序错误、非最短整数、尾随字节；`AKP` 公钥含 `-2` 或 `kid` | 拒绝 |
| `TV-03` | 未知的非关键头、`ext-key >= 65536` 的清单字段 | 忽略并通过 |
| `TV-04` | 未知 `crit` 头；未实现扩展的受限签名公钥；受限公钥签署的公钥束 | 拒绝 |
| `TV-05` | 公钥含系数 `>= 3329` | 拒绝 |
| `TV-06` | 公钥束与清单的复合签名；纯 ML-DSA-65/87 | 通过 |
| `TV-07` | 篡改任一签名分量；换用其他对象的 `external_aad` | 拒绝 |
| `TV-08` | 两种 HPKE 公钥共用信封；同钥别名；两种清单 AEAD、承诺与填充 | 通过 |
| `TV-09` | 收件人条目挪给其他地址或其他 `msg_id`；承诺不符；已签名清单装入其他 `msg_id` 的信封；填充缺少 `0x80` | 拒绝 |
| `TV-10` | 密送单独信封；To 或密送收件人重新封装后转给第三方 | 通过 / 拒绝 |
| `TV-11` | 分块 AEAD 与整段哈希；块重排、截断、多余的空末块 | 通过 / 拒绝 |
| `TV-12` | RFC 1847 双部件；密送邮件的 RFC 2387 同信附件与 CID 匹配；外层 From | 通过 / 拒绝 / 告警 |
| `TV-13` | 公钥束有效期、首次信任、连续轮换、回滚与证明降级；历史签名的有效时间 | 按 §3.1、§4 接受或拒绝 |

`related_bcc_template` 中的 `{{envelope}}`、`{{blob}}` 分别替换为 `bcc_message.envelope_cbor_b64`、`chunk_stream.ciphertext_b64`，Base64 每 76 字符以 CRLF 折行，即得完整 MIME 邮件。
