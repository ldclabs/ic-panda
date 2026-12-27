# PQMail/1：后量子端到端加密邮件开放标准（草案 v0.5）

> **状态**：工作草案，厂商中立的核心规范。**Schema**：[pqmail-v1.cddl](pqmail-v1.cddl) · **测试向量**：[pqmail-v1.vectors.json](../../tests/vectors/pqmail-v1/pqmail-v1.vectors.json) · **可选扩展**：[PQMail-AI/1](pqmail-ai-v1_zh.md) · **目录证明 Profile**：[Profile B（透明日志）](pqmail-profile-b-v1_zh.md) · [Profile C（状态认证）](pqmail-profile-c-v1_zh.md)。
> **约定**：**MUST**、**MUST NOT**、**SHOULD**、**SHOULD NOT**、**MAY** 按 RFC 2119 / RFC 8174 解释。协议标识 `PQMail/1`、`application/pqmail*` 媒体类型、COSE 私用头 `-65540..-65541` 与私用算法值 `-65550..-65552` 在完成 IANA 注册前均为实验值。

---

## 1. 范围

发件人发现收件人的公钥（§4），签署一份清单，用随机消息密钥 `MEK` 加密清单，再为每位收件人封装同一把 `MEK`（§3）。每位密送收件人单独收一个信封。实现 **MUST** 支持通过 MIME 投递信封和附件密文（§5），可经 IMAP 或 JMAP 读取。

SMTP 路由地址、投递时间及桶对齐后的体积对邮件服务商可见，信封中的收件公钥 `kid` 也可跨信关联。静态收件私钥泄露后，此前为该公钥封装的邮件也可被解密。多设备同步、本地存储、普通明文邮件的入站静态存储加密及反垃圾策略由各实现决定。

---

## 2. 身份、算法与编码

### 2.1 邮箱身份

从单个 SMTP 邮箱提取 `local` 与 DNS 域名。按 RFC 5321 / RFC 6531 解析本地部分，保留大小写及 Unicode 原样，拒绝控制字符；按最少引号规则序列化为 `local`（能写成 Dot-string 就去掉引号，否则加双引号，仅转义双引号和反斜杠）。域名按 IDNA2008 转为小写 ASCII，去掉尾随点。

```text
lookup_local = ascii_lowercase(local)              ; only A-Z → a-z
local_hash   = hex_lower(SHA-256(UTF-8(lookup_local)))
address      = "mailto:" || pct_encode(UTF-8(local)) || "@" || domain
```

`pct_encode` 采用严格的 RFC 3986 `unreserved` 规则：只保留 ASCII 字母、数字及 `-._~`，其余每个字节（含 `+`）均写为大写 `%HH`（**注**：此规则严于 [RFC 6068 §2](https://www.rfc-editor.org/rfc/rfc6068#section-2)，实现 **MUST NOT** 直接调用保留未编码 `+` 或子分隔符的通用 `mailto` 序列化库）。例如 `A+b@EXAMPLE.org` 的规范线地址为 `mailto:A%2Bb@example.org`，目录摘要输入为 `a+b`。

PQMail 有意将同域本地部分仅 ASCII 大小写不同的拼写视为同一身份。参与域 **MUST** 保证同一 `(domain, lookup_local)` 只对应一个邮箱主体；若大小写变体分属不同用户，该组地址均不得发布公钥束或启用带内引导。查询、缓存和外层 `From` 核对均比较这对值；匹配后，HPKE `info`、清单地址与 `iss` **MUST** 使用相应 `bundle.address` 的原样字符串。SMTP 投递保留实际邮箱拼写。[RFC 5321 §2.4](https://www.rfc-editor.org/rfc/rfc5321#section-2.4)

### 2.2 算法

实现 **MUST** 支持下表全部核心算法，无需握手协商：HPKE 套件由收件人加密公钥的 `alg` 决定，签名算法与对称 AEAD 由发件人选择。

| 类别 | `alg` | 组成 | 默认 | 尺寸 |
| --- | --- | --- | --- | --- |
| HPKE 公钥 | `-65551` | X-Wing (`0x647a`) + HKDF-SHA256 (`0x0001`) + AES-256-GCM (`0x0002`) | 是 | 公钥 1,216 B，`enc` 1,120 B |
| HPKE 公钥 | `-65552` | ML-KEM-1024 (`0x0042`) + HKDF-SHA384 (`0x0002`) + AES-256-GCM (`0x0002`) | | 公钥 1,568 B，`enc` 1,568 B |
| 签名 | `-65550` | `MLDSA65-Ed25519-SHA512` 复合签名（RFC 10073） | 是 | 公钥 1,984 B，签名 3,373 B |
| 签名 | `-49` / `-50` | ML-DSA-65 / ML-DSA-87（RFC 9964） | | 签名 3,309 B / 4,627 B |
| 对称 AEAD | `3` / `24` | AES-256-GCM / ChaCha20-Poly1305（COSE 算法值） | `3` | nonce 12 B，tag 16 B |

发件人从自己的签名公钥确定签名算法。对未知算法 **MUST NOT** 套用默认算法。`-65550` 固定表示下述构造；今后的正式 IANA 注册值须由后续规范明确引入，不能就地替换 `alg`（因其参与 `kid` 计算）。[HPKE 注册表](https://www.iana.org/assignments/hpke/hpke.xhtml) · [COSE 复合签名草案](https://www.ietf.org/archive/id/draft-ietf-jose-pq-composite-sigs-06.html)

### 2.3 复合签名、`AKP` 公钥与数学校验

1. **`MLDSA65-Ed25519-SHA512`**（RFC 10073 构造，COSE 中 `ctx` 为空串）：公钥为 `pk_mldsa65[1952] || pk_ed25519[32]`，签名为 `sig_mldsa65[3309] || sig_ed25519[64]`。对 COSE `Sig_structure` 字节串 `M`：
   ```text
   Prefix = "CompositeAlgorithmSignatures2025"     ; 32 B ASCII
   Label  = "COMPSIG-MLDSA65-Ed25519-SHA512"       ; 30 B ASCII
   M'     = Prefix || Label || 0x00 || SHA-512(M)  ; 0x00 为空 ctx 的长度字节，共 127 B
   sig_mldsa65 = ML-DSA-65.Sign(sk_mldsa65, M', ctx = Label)
   sig_ed25519 = Ed25519.Sign(sk_ed25519, M')
   ```
   两个分量 **MUST** 独立生成、专用于这一把复合公钥，验签均须通过。纯 ML-DSA（`-49` / `-50`）按 RFC 9964 直接对 `M` 签名，`ctx` 为空。
2. **`AKP` 公钥**（RFC 9964，`kty = 7`）：所有公钥恰为封闭映射 `{1: 7, 3: alg, -1: pub}`，解码器 **MUST** 拒绝含其他成员（包括 `kid`、`key_ops` 与私钥参数 `-2`）的公钥。`kid = SHA-256(CanonicalCBOR(公钥))`，即 RFC 9964 §6 的指纹。
3. **公钥数学合法性校验**（导入公钥束或轮换链时 **MUST** 执行）：
   - **X-Wing 与 ML-KEM-1024 公钥**：ML-KEM 多项式字节（X-Wing 前 `1,152 B`，ML-KEM-1024 前 `1,536 B`）**MUST** 通过 FIPS 203 §7.2 模数检查（全部 12 位系数 `< 3329`）；此外，X-Wing 公钥末尾 32 字节 X25519 分量（`[1184..1216]`）**MUST NOT** 为全零或任何使 X25519 标量乘法输出全零共享秘密的低阶点（对齐 RFC 7748 §6.1 / RFC 9180 §7.1.1，封装与解封时亦 **MUST** 拒绝全零 `ss_X`）；
   - **复合签名公钥**：前 `1,952 B` 须为合法 ML-DSA-65 公钥，后 `32 B` 须为规范编码且非小阶的 Ed25519 点。

### 2.4 确定性 CBOR、时钟偏差容忍与通用验签

所有结构 **MUST** 采用 RFC 8949 §4.2.1 Core Deterministic Encoding：定长、整数与长度最短编码、键按编码字节排序；禁止浮点数、`null`、重复键与尾随字节；缺省的可选字段直接省略。解码器 **MUST** 拒绝不符合上述规则的输入，嵌套深度 **SHOULD** 不超过 32。验签时使用收到的 `protected` 原始字节，不重新编码。

- **记法**：`CanonicalCBOR([...])` 中的 `"…"` 为文本串（tstr），`b"…"` 为字节串（bstr）；`||` 为字节拼接，其中的 `"…"` 指其 ASCII 字节。
- **有界时钟偏差容忍**：协议统一规定最大时钟偏差容忍常数 **`MAX_CLOCK_SKEW = 300` 秒（5 分钟）**，避免收发端或 TSA/目录服务器之间的秒级时钟快慢导致合法消息与证明被误拒。
- **通用 `COSE_Sign1` 规则**：清单与公钥束共用 Tag 18 `COSE_Sign1` 结构。接收方 **MUST** 按 CDDL 核对四个槽、对应对象的 `content type` 与 `typ`、`kid` 及 `alg == 所选公钥.alg`。`protected` 与 `unprotected` 不得有同名标签。`crit` 必含 `15`、`16`，列表中每个标签必须唯一、实际位于 `protected` 且语义已实现，否则拒绝。其余未知非关键头及 CDDL 允许的扩展字段可忽略。[RFC 9052 §3](https://www.rfc-editor.org/rfc/rfc9052#section-3)

---

## 3. 消息容器

### 3.1 先签名、再填充、后加密

顶层对象为 `PQMailEnvelope`（`application/pqmail+cbor; version=1`），结构见 [pqmail-v1.cddl](pqmail-v1.cddl)。发送步骤：

1. **清单**：构造 `PQMailManifest`，按 §2.4 编码为 `manifest_bytes`。
2. **签名**：生成 Tag 18 `COSE_Sign1`（`PQMailSignedManifest`）：
   - `protected` 必含 `1`（alg）、`2`（crit，至少含 `15`、`16`，不得包含自身 `2`）、`3`（`"application/pqmail-manifest+cbor"`）、`4`（签名公钥的 `kid`）、`15`（cwt-claims：`iss` = `Manifest.from.uri`，`iat`）、`16`（typ：`"application/pqmail-signed+cose;v=1"`）；
   - `external_aad` 为 `b"pqmail/v1/signed-manifest"`：
     ```text
     Sig_structure = CanonicalCBOR(["Signature1", protected, b"pqmail/v1/signed-manifest", manifest_bytes])
     ```
   - `unprotected` 可带 RFC 9921 `3161-ctt` 时间戳（头 `270`，`MessageImprint` 为 CBOR 编码的 `signature` 字段的哈希）。
3. **填充**：设 `signed_bytes = CanonicalCBOR(PQMailSignedManifest)`，长度 `L` **MUST** `<= 2,097,151`（超大正文或资源须放入 `encrypted-blob-ref`）。桶长 **MUST** 满足 `L + 1 <= B <= 2,097,152`，**SHOULD** 取 2 的幂：
   ```text
   padded = signed_bytes || 0x80 || 0x00 * (B - L - 1)
   ```
   解密方去掉末尾所有 `0x00` 后，**MUST** 确认最后一个字节是 `0x80`，去掉它再解码。
4. **加密清单**：生成 32 字节随机 `MEK`，无论收件人使用哪种 HPKE 公钥，都固定用 HKDF-SHA256 的 Expand 派生：
   ```text
   commitment     = HKDF-Expand-SHA256(MEK, "pqmail/v1/commitment"     || msg_id, 32)
   manifest_key   = HKDF-Expand-SHA256(MEK, "pqmail/v1/manifest-key"   || msg_id, 32)
   manifest_nonce = HKDF-Expand-SHA256(MEK, "pqmail/v1/manifest-nonce" || msg_id, 12)
   manifest_aad   = CanonicalCBOR(["pqmail/v1/manifest", aead_alg, msg_id])
   encrypted_manifest = AEAD-Seal(manifest_key, manifest_nonce, manifest_aad, padded)
   ```
   同一信封中的 `commitment` 绑定所有收件人解出的 `MEK`。每次新加密 **MUST** 使用新的随机 `msg_id`（16 B）与 `MEK`，传输重试复用原密文。
5. **封装 `MEK`**：对每位收件人执行 RFC 9180 `(enc, ciphertext) = SealBase(pkR, info, b"", MEK)`，分别写入收件人条目 2 和 3；`ciphertext` 恒为 48 B：
   ```text
   info = CanonicalCBOR(["pqmail/v1/recipient", recipient_address, msg_id, kid])
   ```

接收方用自己的规范地址尝试匹配 `kid` 的条目（别名可共用公钥），按对应套件解封。发送方的单封信封 `recipients` 上限为 `512` 条，同一 `kid` 最多 `16` 条。为限制验签前的 HPKE 工作量，接收方对同一 `kid` 最多尝试 `16` 条。`MEK` 长度、`commitment` 或 AEAD 验证不通过的结果均不得使用；成功后去填充并按以下规则验签：

- **身份与公钥选择**：签名公钥 **MUST** 取自按 §4 接受的发件人公钥束，按 `protected` 头 `4` 选择唯一签名条目；`cwt-claims.iss`、发件人 `bundle.address` 与 `Manifest.from.uri` **MUST** 完全相同，`Manifest.msg_id` **MUST** 等于信封 `msg_id`；若签名公钥设有 `restricted_to_extension`，未实现该扩展的验证方 **MUST** 拒绝。
- **实时验签与长期归档验签（LTV）时间规则**：
  1. **有独立时间证据 `evidence_time`（LTV 归档或已吊销密钥复验）**：当存在绑定**这份签名或邮件**的可信时间证据（如已验证的 RFC 9921 TSA 时间戳或可信收件服务对该邮件的入库记录）时，以 `evidence_time` 作为参考时刻：要求所用发件人公钥束在 `evidence_time` 尚未过期（`evidence_time < bundle.expires_at`，兼容同期归档束与后续轮换新束），签名公钥在 `evidence_time` 有效（`valid_from <= evidence_time` 且未设 `revoked_at` 或 `evidence_time < revoked_at`），且自报 `iat` 满足 `valid_from <= iat + MAX_CLOCK_SKEW` 与 `iat <= evidence_time + MAX_CLOCK_SKEW`（即便多年后该归档公钥束已过 `expires_at` 或域名已停运，邮件仍可凭当年证据独立复验通过）。只证明公钥存在的目录日志时间不能充当邮件时间证据；
  2. **无独立时间证据（常规实时收信）**：签名公钥在 `now` 时刻不得处于已吊销状态（未设 `revoked_at` 或 `now < revoked_at`），公钥束在 `now` 有效（`bundle.issued_at <= now + MAX_CLOCK_SKEW` 且 `now < bundle.expires_at`），且 `iat` 满足 `valid_from <= iat + MAX_CLOCK_SKEW`、`iat <= now + MAX_CLOCK_SKEW`（及存在未来 `revoked_at` 时 `iat < revoked_at`）。若密钥在 `now` 已吊销却缺少早于 `revoked_at` 的独立 `evidence_time`，验证 **MUST** 拒绝。

### 3.2 清单（`PQMailManifest`）

- 正文：`15: text_plain`、`16: text_html`（UTF-8）；
- `17: parts[]`：最多 `256` 项；内联资源用 `disposition = 1`，附件用 `2`；供 HTML `cid:` 引用时各 `content_id` 须唯一。`data` 为内联字节串或 `encrypted-blob-ref`（重复引用同一 `mime_cid` 时须缓存去重并拒绝元信息冲突）。HTML 展示前须执行白名单净化，默认不加载远程资源；
- `text_plain`、`text_html`、`parts` **MUST** 至少有一项。`extra_headers` 只承载额外信息头，不得覆盖清单核心字段或改变身份、收件意图判定。

### 3.3 密送（Bcc）与防隐蔽转发

- **发送**：
  1. 发给 `To/Cc` 的主信封中 **MUST** 省略 `Manifest.bcc`；`To/Cc` 都为空时只发送密送信封；
  2. 每位密送收件人单独投递，SMTP `RCPT TO` 与信封 `recipients` 都只含该收件人，外层 `To/Cc` 不得列出密送地址。每个副本使用新的随机 `msg_id`、独立的 `MEK`、独立外层 `Message-ID`，以及重新封装的同信附件密文（独立 `blob_key`、`stream_id` 与 `Content-ID`，避免按密文或 CID 关联；注：附件大小与发信时间仍可能被全局观察者关联），在清单 `bcc`（键 `7`）写入该地址，保留相同的内层 `rfc5322_message_id` 以维持会话线程。
- **接收**（本邮箱规范地址记为 `self`）：
  - `Manifest.bcc` 存在时，信封 **MUST** 只有一个收件人条目，且 `self == Manifest.bcc.uri`；用户对此邮件“全部回复”前，客户端 **MUST** 提示这会暴露其密送身份；
  - `Manifest.bcc` 不存在时，收信 **MUST** 满足 `self ∈ Manifest.to ∪ Manifest.cc`（仅读取本端发件时已保存的“已发送”副本时可核对 `self == Manifest.from.uri`）；
  - 不满足时，客户端 **MUST NOT** 把它当作发件人直接发给本人的邮件展示，并 **MUST** 显式提示疑似他人重新封装转发风险。

### 3.4 附件分块流与二叉树密文 Merkle 根（`encrypted-blob-ref`）

小资源（**SHOULD** `<= 64 KiB`）直接以字节串内联在清单中，大资源用 `encrypted-blob-ref`：

- 每个新资源独立生成 16 B 随机 `stream_id` 与 32 B 随机 `blob_key`；`blob_key` **MUST NOT** 出现在任何 URL 中。`chunk_size` 为 `64 KiB .. 4 MiB` 之间的 2 的幂，默认 1 MiB。
- 块数 `n = max(1, ceil(plaintext_size / chunk_size))` **MUST** 不超过 `2^32`。除末块外每块明文恰为 `chunk_size` 字节（`n > 1` 时末块明文为 `1..chunk_size` 字节，仅 `n == 1` 允许 0 字节空流）；总密文 `ct_0 || … || ct_{n-1}` 恰为 `plaintext_size + 16 × n` 字节，第 `i` 块起始于固定偏移 `i × (chunk_size + 16)`，长度不符 **MUST** 拒绝。
- 第 `i` 块（`i` 为 u32）的密钥、nonce 与 AAD：
  ```text
  chunk_key          = HKDF-Expand-SHA256(blob_key, "pqmail/v1/chunk-key"   || stream_id, 32)
  chunk_nonce_prefix = HKDF-Expand-SHA256(blob_key, "pqmail/v1/chunk-nonce" || stream_id, 8)
  nonce_i = chunk_nonce_prefix || uint32_be(i)
  aad_i   = CanonicalCBOR(["pqmail/v1/chunk", aead_alg, stream_id, i, i == n - 1])
  ```
- **RFC 9162 二叉树密文 Merkle 根（`ciphertext_merkle_root`）**：叶节点为 `L_i = SHA-256(0x00 || ct_i)`，内部节点按 [RFC 9162 §2.1](https://www.rfc-editor.org/rfc/rfc9162#section-2.1) 最大严格小于子树块数的 2 的幂分割归约 `SHA-256(0x01 || left || right)`。由于同信其他收件人也持有 `blob_key`，整段下载时须核对完整归约根等于 `ciphertext_merkle_root`；通过 HTTPS `Range` 局部读取单块时，若服务端或代理提供对应的 RFC 9162 包含路径并校验至 `ciphertext_merkle_root`，即可在不下载整份大文件的前提下逐块完成发件人真实性验证。
- `mime_cid` 是同信中唯一附件密文部件的 Content-ID（去掉尖括号，见 §5.2）。仅当已知全体目标收件人支持 HTTPS 拉取时，才可单独提供 `https_locators`；代取服务须逐跳检查允许的目的地，跨源不得转发凭据。

---

## 4. 公钥发现与无死锁轮换

### 4.1 公钥束（`PQMailKeyBundle`）

公钥束按 §2.4 验签，`external_aad = b"pqmail/v1/key-bundle"`。自签名 **MUST** 使用束内当前有效（`valid_from <= now + MAX_CLOCK_SKEW` 且未吊销）、在 `issued_at` 时也有效且未设 `restricted_to_extension` 的主签名公钥。`iss == address`、`iat == issued_at`；同一束内每个 `kid` 只能出现一次，重复即拒绝。

- 实时接受新公钥束或发信加密时 **MUST** 满足 `issued_at <= now + MAX_CLOCK_SKEW` 且 `now < expires_at`，缓存过期须重新获取；
- `encryption_keys`：只列 §2.2 的现用 HPKE 公钥，按偏好排序，发件人使用第一把；公钥移出束后，收件人可本地保留旧私钥以解密历史邮件；
- `signing_keys`：每台设备或每个委托单元一把签名公钥，带 `valid_from`，可带 `revoked_at` 与 `restricted_to_extension`；历史复验需保留已吊销条目，同一公钥不得改作另一种身份；
- `prev_bundle_hash`：上一版公钥束载荷（`payload` 字节串）的 SHA-256（不覆盖 `unprotected`，附加或修剪证明与轮换链均不改变载荷哈希）。

### 4.2 渐进式发现与 DNS `_pqmail.<domain>` 策略

域名 **MAY** 发布 DNS TXT 记录 `_pqmail.<domain>`（如 `v=pqmail1; policy=directory` 或 `v=pqmail1; policy=optional`）声明其目录参与策略。实现 **MUST** 支持 HTTPS 目录（Profile A）；Profile 0 用于非强制目录域名的零改造冷启动；可插拔验证证明（如 Profile B、Profile C 或其他本地已配置信任根的共识认证状态证明）将安全等级提升至 `pqmail_e2ee_verified`。

| Profile | 获取与证明条件 | 安全等级 |
| --- | --- | --- |
| **0：带内头** | 尚无已固定束，且 DNS `_pqmail.<domain>` 查询确认**不存在该记录**（`NXDOMAIN`/`NODATA`，允许 Gmail 及无 `:443` Web 服务的纯 MX 企业域直接冷启动；DNS `SERVFAIL`/超时 **MUST NOT** 放行）或明确声明 `policy=optional` 且 Profile A 同源返回 `404`。若域名声明 `policy=directory`（或配置了必选证明），**MUST NOT** 采信带内头。邮件外层须有唯一单邮箱 `From` 和唯一 `PQMail-Key`（折叠 Base64），束地址匹配 `From`，且确认 DMARC 通过、同一有效 DKIM 签名的 `d=` 等于 `From` 域且 `h=` 同时覆盖 `From` 与 `PQMail-Key`。[RFC 6376 §3.5](https://www.rfc-editor.org/rfc/rfc6376#section-3.5) | `pqmail_e2ee_tofu` |
| **A：HTTPS 目录** | 优先请求固定子域 `GET https://pqmail.<domain>/.well-known/pqmail/keys/<local_hash>`（兼容静态根域官网与自定义域 CNAME 托管）；**仅当 `pqmail.<domain>` 域名未解析或不可达时**，才回退至根域 `GET https://<domain>/.well-known/pqmail/keys/<local_hash>`（若 `pqmail.<domain>` 已返回 `404`、`5xx` 等权威 HTTP 响应则不得回退）。响应须为 `application/pqmail-key-bundle+cose`，仅允许当前查询主机内的同源重定向；`404` 表示该目录无此地址 | `pqmail_e2ee_tofu` |
| **[B：密钥透明](pqmail-profile-b-v1_zh.md)** | `pqmail-kt/1`，全域稀疏状态树锚定在有独立见证人共签的追加纪元日志中 | `pqmail_e2ee_verified` |
| **[C：认证状态](pqmail-profile-c-v1_zh.md) / 共识证明** | `pqmail-state/1`（可配置 `t-of-n` 验证者法定人数签署的全域稀疏状态树）或其他本地已配置信任根的阈值/共识状态证明 | `pqmail_e2ee_verified` |

从本地为该域选定的配置验证 `unprotected[-65540]` 中唯一匹配类型的证明，绑定规范地址及 `SHA-256(payload)`。`verifier_hint` 不授予信任；未实现或未配置信任根的证明类型忽略且不能提升等级；已为该域配置的必选证明缺失、重复或无效须阻断。

### 4.3 无死锁轮换链（`rollover_chain`）与缓存更新

为同时支持**单设备一步换钥**（新束由新钥 `K_2` 自签，同时退役旧束唯一密钥 `K_1`）与**跨多版本跳跃更新**（联系人本地缓存 `v1`，静态 `.well-known` 已演进至 `v3`），公钥束可在 `unprotected[-65541]` 附带最多 16 跳有序 `rollover-link` 过渡背书：

```text
rollover_msg = CanonicalCBOR([
  "pqmail/v1/bundle-rollover", address,
  prev_version, prev_payload_sha256,
  next_version, next_payload_sha256,
  next_signer_kid, endorsed_at
])
```

**已有本地缓存 `pin` 时**，先按 §4.1 实时验证候选新束，再按以下顺序处理：

1. **防回滚与防冲突**：`bundle.address` 拼写改变、`bundle_version < pin.version`、同版本载荷哈希不同、或已固定的 `stable_subject_uri` 被更换/删除，一律阻断并告警。相同版本且载荷哈希相同可刷新缓存。
2. **已验证目录绑定不降级**：若 `pin` 已为 `pqmail_e2ee_verified`（Profile B/C 或其他已配置认证状态证明），新束 **MUST** 同样通过已验证目录证明；通过后直接接纳更新。目录错误、超时或 `404` 均不得清除已固定记录、降级信任或触发明文重发。
3. **TOFU 链式升级（无已验证目录证明时）**：满足以下任一条件即可静默接纳更高版本新束：
   - **同钥或共钥直接续签**：`next.prev_bundle_hash == pin.hash`，且新束自签名公钥本身就是 `pin` 中在 `next.issued_at` 时刻有效的不受限签名公钥；
   - **单跳或多跳 `rollover_chain` 过渡链**：`unprotected[-65541]` 中存在连续子链 `L_0 .. L_{m-1}`，满足首跳匹配 `(pin.version, pin.hash)` 且 `L_0.prev_signer` 是 `pin` 中在 `L_0.endorsed_at` 有效的不受限公钥，每跳 `prev_version < next_version`、`endorsed_at <= now + MAX_CLOCK_SKEW`、数学签名有效，相邻跳 `(next_version, next_payload_sha256, next_signer_kid)` 与下一跳 `(prev_version, prev_payload_sha256, kid(prev_signer))` 严丝合缝，且末跳精确指向新束 `(next.version, H(next.payload), next.owner.kid)`。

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
PQMail-Key: v=1; bundle=<公钥束的标准 Base64，可在 Base64 内折行并以空格续行>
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

- 外层 `Subject` **MUST** 为 `...`，外层 **MUST NOT** 含 `Bcc`、`In-Reply-To`、`References`。客户端 **MUST** 只展示解密并验签后的清单头；外层 `From` 地址按 §2.1 比较规则与 `Manifest.from.uri` 不一致时，**MUST** 告警。
- 每个 PQMail MIME 部件最多 `256` 个头字段。`PQMail-Key` 携带的公钥束经 Base64 解码后最多 `256 KiB`。
- 同次发送若确有不支持 PQMail/1 的收件人，客户端 **MUST** 分组投递，明文组经发件人明确确认后才能发送。

### 5.2 同信携带附件密文（RFC 2387）

使用 `mime_cid` 时，顶层为 `multipart/related`（RFC 2387）。根部件是 §5.1 的 `multipart/encrypted`，其后最多 `256` 个兄弟部件携带附件密文。IMAP 客户端可通过 `BODYSTRUCTURE` 先取根部件展示正文，再按需 `FETCH` 附件密文：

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

---

## 6. 安全等级、IANA 与测试向量

### 6.1 安全等级

收信先完成解密、发件人验签和收件意图校验，再看签名公钥束的验证来源；发信按实际用于封装的全部收件公钥束取最低等级：

| 标识 | 条件 |
| --- | --- |
| `pqmail_e2ee_verified` | 涉及的全部公钥束均经本地已实现并配置信任根的密码学目录证明（如 Profile B、Profile C 或阈值共识状态证明）验证通过 |
| `pqmail_e2ee_tofu` | 至少一份公钥束来自 Profile 0（带内引导）或无目录证明的 Profile A |
| `external_tls_pq` / `external_tls` / `external_plain` | 非端到端加密邮件；收件方服务器对其做内部静态加密不改变此等级 |

### 6.2 待注册项

| 注册表 | 占位值 | 用途 |
| --- | --- | --- |
| Media Types | `application/pqmail-encrypted`、`application/pqmail+cbor`、`application/pqmail-manifest+cbor`、`application/pqmail-signed+cose`、`application/pqmail-key-bundle+cbor`、`application/pqmail-key-bundle+cose` | MIME 控制部件、信封、清单与公钥束 |
| COSE Header Parameters | `-65540`（`trust_proofs`）、`-65541`（`rollover_chain`） | 公钥束 `unprotected` 中的证明与无死锁轮换链 |
| COSE Algorithms | `-65550`；`-65551`、`-65552` | 复合签名；X-Wing 与 ML-KEM-1024 HPKE 公钥 |
| Message Headers / DNS / Well-Known | `PQMail-Key`、`_pqmail`、`pqmail.<domain>`、`/.well-known/pqmail` | Profile 0 引导、域策略声明与 Profile A 目录 |

### 6.3 可复算一致性测试向量

[pqmail-v1.vectors.json](../../tests/vectors/pqmail-v1/pqmail-v1.vectors.json) 由 `node scripts/gen-pqmail-vectors.mjs` 从固定种子确定性生成（需 OpenSSL 3.5+ CLI），由零外部依赖的 `node scripts/verify-pqmail-vectors.mjs` 独立核验：

| 编号 | 场景 | 预期 |
| --- | --- | --- |
| `TV-01` | 严格 RFC 3986 百分号编码（含 `+`→`%2B`）、UTF-8、引号与目录摘要 | 字节一致 |
| `TV-02` | 键序错误、非最短整数、尾随字节；`AKP` 公钥含 `-2` 或 `kid` | 拒绝 |
| `TV-03` | 未知非关键头、`ext-key >= 65536` 清单字段演进兼容 | 忽略并通过 |
| `TV-04` | 未知 `crit` 头；未实现扩展的受限签名钥；受限公钥签署公钥束 | 拒绝 |
| `TV-05` | 公钥系数 `>= 3329`，或 X-Wing 末尾 X25519 分量为全零/低阶点 | 拒绝 |
| `TV-06` | 公钥束与清单的复合签名及纯 ML-DSA-65/87 验签 | 通过 |
| `TV-07` | 篡改任一签名分量；换用其他对象的 `external_aad` | 拒绝 |
| `TV-08` | 两种 HPKE 公钥共用信封；同钥别名；两种 AEAD、`commitment` 与填充 | 通过 |
| `TV-09` | 收件人条目跨地址/跨 `msg_id` 挪用；`commitment` 不符；清单重封；填充缺 `0x80` | 拒绝 |
| `TV-10` | 密送单独信封；`To` 或密送收件人重封装隐蔽转发给第三方 | 通过 / 拒绝 |
| `TV-11` | 分块 AEAD 与 RFC 9162 二叉树密文 Merkle 根（含奇数块上提）；块重排、截断、多余空末块 | 通过 / 拒绝 |
| `TV-12` | RFC 1847 双部件；RFC 2387 同信附件与 CID 匹配；外层 `From` 伪造检测 | 通过 / 拒绝 / 告警 |
| `TV-13` | DNS `_pqmail` 策略下 Gmail/纯 MX 域 Profile 0 引导与 `policy=directory` 防降级；单设备一步换钥与 `v1→v3` 跨版本轮换链；时钟偏差容忍与公钥束过期后的 RFC 9921 LTV 归档复验 | 按 §3.1、§4 接受或拒绝 |

`related_bcc_template` 中的 `{{envelope}}`、`{{blob}}` 分别替换为 `bcc_message.envelope_cbor_b64`、`chunk_stream.ciphertext_b64`（每 76 字符 CRLF 折行）即得完整同信带附件 MIME 邮件。
