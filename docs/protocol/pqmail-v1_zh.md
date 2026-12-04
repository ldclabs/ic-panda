# PQMail/1：面向原生与移动时代的后量子端到端加密邮件核心开放标准（草案 v0.2）

> **文档状态**：工作草案（Working Draft v0.2，厂商中立核心规范 `PQMail-Core`）。
> **规范性 Schema**：[pqmail-v1.cddl](pqmail-v1.cddl) · **一致性测试向量**：[pqmail-v1.vectors.json](../../tests/vectors/pqmail-v1/pqmail-v1.vectors.json) · **可选 AI 扩展**：[pqmail-ai-v1_zh.md](pqmail-ai-v1_zh.md)。
> **术语约定**：本文中的 **MUST**、**MUST NOT**、**SHOULD**、**SHOULD NOT**、**MAY** 按 RFC 2119 / RFC 8174 规范语义解释。协议标识 `PQMail/1`、媒体类型 `application/pqmail-encrypted` / `application/pqmail+cbor`、COSE 私用头（`-65540..-65541`）及 `AKP` 算法占位码点（`-65550..-65553`）在正式完成 IETF / IANA 注册前均为实验草案值。

---

## 1. 设计定位与极简分层架构

### 1.1 问题背景与核心收敛原则

电子邮件长期承载合同、财务凭证与跨十年归档通信，是“先窃取、后解密（HNDL）”量子攻击的高价值目标。传统 OpenPGP 与 S/MIME 受困于庞杂的遗留包格式、降级面、整封 Base64 膨胀及公钥发现缺失。

**PQMail/1（v0.2 核心规范）** 遵循“**最小互操作核心、单一规范路径、Day-1 穿越现存 SMTP/IMAP/JMAP**”原则：

1. **严格的互操作边界**：核心规范仅定义**身份与算法基座（L0）、单路径加密签名消息容器（L1）、渐进式公钥发现（L2）与 SMTP/HTTPS/JMAP 传输绑定（L3）**。多设备同步、接收方对普通明文邮件的内部静态存储加密、全文搜索、反垃圾策略归属各实现方私有层（L5）；AI 结构化载荷与委托 Agent 身份归入独立可选扩展 [PQMail-AI/1](pqmail-ai-v1_zh.md)，不增加传统邮件厂商接入核心协议的负担。
2. **单槽复合签名 + 直接 32 字节密钥封装**：统一采用 **Tag 18 `COSE_Sign1`** 配合单槽复合后量子签名 **`MLDSA65-Ed25519-SHA512`**（数学原生防剥离，无需多签槽位数组或额外策略头）；HPKE 直接封装原始 **32 字节 `MEK`**（对齐 IETF `COSE-HPKE`）。
3. **JMAP 风格无歧义消息模型 + 真按需懒加载**：正文直接收敛为 `text_plain` / `text_html`，所有内联媒体（`cid:`）、文件附件、日历与转发原信统一归入单一 `parts[]` 表；大附件通过独立 `blob_key` 分块流加密，同时支持 **MIME `multipart/related` 同级密文段（兼容传统 IMAP `BODYSTRUCTURE` 按段懒加载）**、**跨站 HTTPS Range 拉取**与 **JMAP `blobId`**。
4. **单模式零泄露密送（Bcc）**：取消复杂的共享密文承诺列表与哑元填充，密送统一采用独立 `msg_id` 与独立 `MEK` 的单收件人隔离信封，并在加密 `Manifest.bcc` 内直接绑定目标地址，兼顾最强元数据隐私与防隐蔽转发。
5. **从零改造冷启动到数学防 MITM 的四级发现**：覆盖 **Profile 0（带内头引导，Gmail/Outlook 存量邮箱零配置互通）→ Profile A（HTTPS `.well-known`）→ Profile B（IETF Key Transparency）→ Profile C（去中心化共识认证状态）**。

### 1.2 总体分层架构

```mermaid
flowchart TB
    subgraph L5["实现方私有层（非标准：多设备同步 / 本地搜索 / 入站明文静态加密 / 反垃圾）"]
        PRIV["客户端与邮件服务商自主实现"]
    end

    subgraph EXT["独立可选扩展：PQMail-AI/1（见 pqmail-ai-v1_zh.md）"]
        AI["structured_parts 强类型机器载荷 + 委托 Agent 关键头约束"]
    end

    subgraph L3["L3 传输与大载荷按需绑定（互操作层）"]
        SMTP["Binding A（必选）：PQMail-over-SMTP\nRFC 1847 multipart/encrypted + IMAP 同级密文段懒加载"]
        HTTPS["Binding B（可选）：HTTPS Range / JMAP 跨站加密 Blob 拉取与盲拷"]
    end

    subgraph L2["L2 渐进式公钥发现与防 MITM 信任层（互操作层）"]
        BUNDLE["PQMailKeyBundle（Tag 18 COSE_Sign1）"]
        P0["Profile 0：带内 PQMail-Key 头冷启动（零域名改造）"]
        PA["Profile A：HTTPS .well-known（TOFU / DNSSEC-DANE）"]
        PB["Profile B：IETF KEYTRANS 透明日志证明"]
        PC["Profile C：去中心化共识认证状态 / DID 证明"]
        BUNDLE --- P0 & PA & PB & PC
    end

    subgraph L1["L1 单路径消息与流式分块容器（互操作核心）"]
        ENV["PQMailEnvelope（application/pqmail+cbor：HPKE 封装 32B MEK + ISO 7816-4 桶填充）"]
        SIG["PQMailSignedManifest（Tag 18 COSE_Sign1 单槽复合签名 + 可选 TSA LTV）"]
        MAN["PQMailManifest（text_plain / text_html + 统一 parts[] + 单模式隔离 Bcc）"]
        BLOB["Encrypted Chunk Stream（独立 blob_key + 分块 AEAD + RFC 6962 二叉树 Merkle）"]
        ENV --> SIG --> MAN -.-> BLOB
    end

    subgraph L0["L0 身份规范、AKP 公钥指纹与算法注册表"]
        BASE["mailto:local@domain · RFC 9964 AKP 指纹 · X-Wing / ML-KEM-1024 / MLDSA65-Ed25519"]
    end

    L5 -.-> L1
    EXT -.->|"ext-key / crit"| L1 & L2
    L3 --> L1 & L2
    L1 --> L0
    L2 --> L0
```

---

## 2. Layer 0：身份规范、公钥指纹与算法敏捷性基座

### 2.1 规范邮箱身份与发现哈希规则

- **必选主键（Canonical `mailto` URI）**：`mailto:<canonical_local>@<canonical_domain>`，其中 `<canonical_domain>` **MUST** 经 IDNA2008 转为小写 ASCII A-label 且无尾随点；`<canonical_local>` **MUST** 符合 RFC 5322 / RFC 6531 且不含控制字符。
- **无歧义 `.well-known` 查找摘要**：在拉取公钥束前，客户端 **MUST** 将 `<local>` 中的 ASCII 大写字母（`A-Z`）折叠为小写（`a-z`，非 ASCII UTF-8 字节保持不变），计算 64 位小写十六进制摘要：
  ```text
  local_hash = hex_lower(SHA-256(UTF-8(ascii_lowercase(local_part))))
  ```
  获取 `PQMailKeyBundle` 后，客户端 **MUST** 核验 `bundle.address` 的域名严格等于 `@<canonical_domain>` 且本地部分在 ASCII 大小写不敏感意义下匹配目标；后续所有密码学上下文（HPKE `info/aad`、`cwt-claims.iss`、`Manifest` 地址）**MUST** 统一使用 `PQMailKeyBundle.address` 精确字符串。
- **可选稳定主体锚点**：`subject_uri` / `stable_subject_uri` **MAY** 绑定不可变 URI（如 `did:...` 或 `https://...`）以辅助检测邮箱回收易主，协议不要求任何专有账户 ID。

### 2.2 算法套件与 MTI（强制实现）基线

| 类别 | 标识 ID | 算法组合与码点 | 互操作级别 | 说明 |
| --- | --- | --- | --- | --- |
| **HPKE Suite** | `1` | X-Wing (`0x647a`) + HKDF-SHA256 (`0x0001`) + AES-256-GCM (`0x0002`)；`AKP alg = -65551` | **MTI（必选）** | 默认混合后量子 KEM（`1,216 B` 公钥，`1,120 B` `enc`） |
| **HPKE Suite** | `2` | ML-KEM-1024 (`0x0042`) + HKDF-SHA384 (`0x0002`) + AES-256-GCM (`0x0002`)；`AKP alg = -65552` | 可选（高安全） | CNSA 2.0 级纯后量子 KEM（`1,568 B` 公钥，`1,568 B` `enc`） |
| **HPKE Suite** | `3` | X-Wing (`0x647a`) + HKDF-SHA256 (`0x0001`) + ChaCha20Poly1305 (`0x0003`)；`AKP alg = -65553` | 可选（移动端） | 无 AES 硬件加速的低功耗设备 |
| **Signature** | `-65550` | **`MLDSA65-Ed25519-SHA512`**（对齐 RFC 10073 单槽复合签名） | **MTI（必选）** | 单槽混合后量子签名（`1,984 B` 公钥，`3,373 B` 签名，原生防剥离） |
| **Signature** | `-50` / `-49` | `ML-DSA-87` / `ML-DSA-65`（FIPS 204 / RFC 9964） | 可选 | 纯后量子单槽签名 |
| **Stream AEAD** | `3` / `24` | `AES-256-GCM`（**MTI**）/ `ChaCha20/Poly1305`（可选） | `3` 为 **MTI** | 12 B nonce，16 B tag |

### 2.3 单槽复合签名、`AKP` 公钥指纹与参数校验

1. **`MLDSA65-Ed25519-SHA512` 精确构造（对齐 RFC 10073）**：
   - 公钥（`1,984 B`）：`pk_mldsa65[1952] || pk_ed25519[32]`；
   - 签名（`3,373 B`）：`sig_mldsa65[3309] || sig_ed25519[64]`；
   - 待签消息代表元 `M'`（输入消息 `M` 为 COSE `Sig_structure` 字节串）：
     ```text
     Prefix = b"CompositeAlgorithmSignatures2025"          // 32 B ASCII
     Label  = b"COMPSIG-MLDSA65-Ed25519-SHA512"            // 30 B ASCII
     M'     = Prefix || Label || 0x00 || SHA-512(M)        // 32 + 30 + 1 + 64 = 127 B
     ```
   - 签名生成与验证：`sig_mldsa65 = ML-DSA-65.Sign(sk_mldsa65, M', ctx = Label)`，`sig_ed25519 = Ed25519.Sign(sk_ed25519, M')`；验签端 **MUST** 同时验证两部分签名均有效（逻辑与），任一失败即整体拒绝。由于 `M'` 与 `AKP` 指纹将两套密钥强绑定为单一算法实体，中间人数学上无法剥离后量子分量。
2. **统一的 RFC 9964 `AKP`（`kty = 7`）公钥与指纹**：
   - 核心套件的所有签名公钥与加密公钥均编码为 `AKP`：`{1: 7, ?2: kid, 3: alg, ?4: key_ops, -1: pub}`，解码器 **MUST** 拒绝携带私钥参数 `-2`（`priv`）的公钥；
   - 确定性公钥指纹（`kid`）：`SHA-256(CanonicalCBOR({1: 7, 3: alg, -1: pub}))`（RFC 9964 §6）。
3. **公钥数学合法性校验（强制）**：
   - 对 X-Wing（`1,216 B`）与 ML-KEM-1024（`1,568 B`）公钥，**MUST** 按 FIPS 203 §7.2 校验全部 12-bit 系数 `< 3329`，对 X-Wing 还 **MUST** 拒绝全零或低阶 X25519 公钥分量（`[1184..1216]`）；
   - 对 `MLDSA65-Ed25519-SHA512`（`1,984 B`）公钥，**MUST** 校验前 `1,952 B` 为合法 FIPS 204 ML-DSA-65 公钥，且后 `32 B` 为非弱阶规范 Ed25519 点。
   - 若实现提供离线 X-Wing 私钥种子迁移格式，**MUST** 显式标注 `raw_xwing_seed`（按 `draft-connolly-cfrg-xwing-kem` SHAKE256 展开）或 `hpke_derive_key_pair`，严禁隐式混用。

### 2.4 Core Deterministic CBOR 规则

除验签时须保留已签名的原始 `protected` 字节串外，所有新建与规范化结构 **MUST** 遵循 **RFC 8949 §4.2.1 Core Deterministic CBOR**（定长最短整数编码、编码字节序键排序、禁浮点数/重复键/尾随字节、缺省可选键直接省略且禁填 `null`、递归深度建议 `<= 32`）。

---

## 3. Layer 1：单路径消息容器与懒加载分块流

### 3.1 外包式封装流水线（Sign1-then-Pad-then-Encrypt）

顶层交换对象为 `PQMailEnvelope`（媒体类型 `application/pqmail+cbor; version=1`，完整定义见 [pqmail-v1.cddl](pqmail-v1.cddl#L120-L195)）：

1. **组装无内嵌签名的 `PQMailManifest`**：确定性 CBOR 序列化为 `manifest_bytes`；
2. **Tag 18 `COSE_Sign1` 外包签名（`PQMailSignedManifest`）**：
   - `protected` 必填 `1 (alg)`、`2 (crit = [15, 16, ...])`、`3 ("application/pqmail-manifest+cbor")`、`4 (kid)`、`15 (cwt-claims, iss == Manifest.from.uri)`、`16 ("application/pqmail-signed+cose;v=1")`；
   - 按 RFC 9052 §4.4，`external_aad` **MUST** 为 CBOR `bstr` `b"pqmail/v1/signed-manifest"`：
     ```text
     Sig_structure = CanonicalCBOR(["Signature1", protected_bstr, b"pqmail/v1/signed-manifest", manifest_bytes])
     ```
   - `unprotected` 可携带可选头 `270`（RFC 9921 时间戳令牌，`MessageImprint` 覆盖 `CanonicalCBOR(signature_bstr)`）以支持密钥吊销多年后的长期离线验签（LTV）。当命中 `signing-key-entry` 含 `revoked_at` 时，验证方 **MUST** 要求早于 `revoked_at` 的独立可信时间证据（TSA 令牌、KT 日志时间或收件服务端认证入库时间），严禁仅凭发件人自报 `iat` 放行。
   - 若某 `signing-key-entry` 设置了 `5: restricted_to_extension`，未实现该扩展 URI 的验证器 **MUST** 拒绝该公钥。
3. **无死区 ISO/IEC 7816-4（`10*`）字节级桶填充**：
   - 设 `signed_bytes = CanonicalCBOR(pqmail-signed-manifest)`（长度 `L`），取目标桶 `B >= L + 1`（推荐 2 的幂次桶 `1 KiB .. 2 MiB`，最大 `2,097,152 B`）：
     ```text
     padded_manifest = signed_bytes || 0x80 || (0x00 * (B - L - 1))
     ```
   - 解密端从尾部剥离所有 `0x00`，断言并移除紧邻的单个 `0x80` 字节后解码 `pqmail-signed-manifest`（消除嵌套 CBOR 长度头跳变死区）。
4. **与收件人 KEM 解耦的对称加密**：
   - 生成 32 字节 CSPRNG 随机 `MEK`，固定使用 **RFC 5869 `HKDF-SHA256` `HKDF-Expand`**（使同一信封内不同 HPKE 套件收件人可解出同一 `MEK`）：
     ```text
     manifest_key   = HKDF-Expand-SHA256(MEK, b"pqmail/v1/manifest-key"   || msg_id, 32)
     manifest_nonce = HKDF-Expand-SHA256(MEK, b"pqmail/v1/manifest-nonce" || msg_id, 12)
     manifest_aad   = CanonicalCBOR(["pqmail/v1/manifest", aead_alg, msg_id])
     ```
5. **每收件人直接封装原始 32 字节 `MEK`（`PQMailRecipient`）**：
   - 无需任何中间 CBOR 包装，直接对 `MEK`（32 B）执行 RFC 9180 `SealBase(pkR, info, aad, MEK)`，密文恒为定长 **48 字节**：
     ```text
     recipient_info = CanonicalCBOR(["pqmail/v1/recipient-info", suite, canonical_recipient_uri, msg_id, kid])
     recipient_aad  = CanonicalCBOR(["pqmail/v1/recipient-aad",  suite, canonical_recipient_uri, msg_id, kid])
     ```

### 3.2 无歧义正文与统一资源表（`PQMailManifest`）

`PQMailManifest`（见 [pqmail-v1.cddl](pqmail-v1.cddl#L175-L195)）采用类似 JMAP 的扁平无歧义结构：
- **核心正文**：`? 15: text_plain` 与 `? 16: text_html` 直接承载 UTF-8 文本；
- **单一 `parts[]` 资源表（键 `17`）**：所有 HTML 内联图片（`disposition = 1, content_id = "..."`）、文件附件（`disposition = 2, filename = "..."`）、`text/calendar` 日历邀请与 `message/rfc822` 转发原信统一存放于 `parts[]`，每项均具备精确 `plaintext_size` 与 `plaintext_sha256`，彻底消除双列表查找歧义；
- `text_plain`、`text_html`、`parts` 三者 **MUST** 至少存在其一。

### 3.3 单模式零泄露 Bcc 与防隐蔽转发（Surreptitious Forwarding Defense）

PQMail/1 仅保留唯一一种最简且隐私最强的密送机制：

- **发送规则**：
  1. 发往 `To/Cc` 收件人的主信封中，`Manifest.bcc`（键 `7`）**MUST** 省略，对显式收件人零泄露密送存在性；
  2. 对每位 `Bcc` 收件人，发件端 **MUST** 构造一封拥有**全新随机 `msg_id`（及独立外层 SMTP `Message-ID`）与独立 `MEK_i`** 的单收件人隔离信封（`PQMailEnvelope.recipients` 长度 **MUST** 为 `1`），并在受发件人签名的 `Manifest.bcc` 中直接写入该密送收件人的 `mailbox-addr`。
- **接收端强制意图校验**：
  - 若 `Manifest.bcc` 存在：验证 `PQMailEnvelope.recipients.len() == 1` 且本邮箱规范 URI **MUST** 严格等于 `Manifest.bcc.uri`（客户端对该邮件执行“全部回复”前 **MUST** 二次确认）；
  - 若 `Manifest.bcc` 缺省：本邮箱规范 URI **MUST** 存在于 `Manifest.to ∪ Manifest.cc` 中；
  - 不满足上述条件时，客户端 **MUST** 拒绝展示为有效发件人直发/密送邮件，并显式提示重封装伪造告警。

### 3.4 独立大载荷分块加密流与三通道懒加载（`encrypted-blob-ref`）

小资源（建议 `<= 64 KiB`）直接用 `[1, bstr]` 内联在 `Manifest` 中；大附件使用 `[2, encrypted-blob-ref]`：
- 独立生成 16 字节 `stream_id` 与 32 字节 CSPRNG 随机 `blob_key`（绝不暴露 `MEK`，也绝不放入 URL）；`chunk_size` 为 `64 KiB .. 4 MiB` 的 2 的幂次（默认 `1 MiB = 1,048,576`）；
- 子密钥派生：
  ```text
  chunk_key          = HKDF-Expand-SHA256(blob_key, b"pqmail/v1/chunk-key"   || stream_id, 32)
  chunk_nonce_prefix = HKDF-Expand-SHA256(blob_key, b"pqmail/v1/chunk-nonce" || stream_id, 8)
  ```
- 第 `index` 块（`u32`）使用 12 B nonce `chunk_nonce_prefix[8] || index_be32` 与 `chunk_aad = CanonicalCBOR(["pqmail/v1/chunk", aead_alg, stream_id, index, is_last])`；非末块明文长度 **MUST** 等于 `chunk_size`，`chunk_count > 1` 时末块明文长度 **MUST** 为 `1..chunk_size`（仅 `chunk_count == 1` 允许 0 字节空流）；
- 密文块按序拼接为 `ct_chunk_0 || ... || ct_chunk_{n-1}`（块 `i` 起始偏移恒为 `i * (chunk_size + 16)`），并按 RFC 6962 §2.1 计算二叉树密文 Merkle 根（叶 `SHA-256(0x00 || ct_i)`，内部节点 `SHA-256(0x01 || L || R)`）；
- **`blob-source` 三种懒加载载体**：
  1. `mime_cid`：指向同封邮件 `multipart/related` 下的独立密文 MIME 子段（使存量 **IMAP 客户端可通过 `BODYSTRUCTURE` 先拉几 KiB 主信封展示正文，点击附件再单独拉取密文段**）；
  2. `https_locators`：跨站 HTTPS 端点（携带可选限时只读 `Authorization: Bearer`，原生支持静态 CDN/对象存储 `Range` 分块下载与收件方无密钥盲拷归档）；
  3. `jmap_blob_id`：JMAP 原生二进制对象 ID。

---

## 4. Layer 2：四级渐进式公钥发现与零疲劳轮换

### 4.1 厂商中立公钥束（`PQMailKeyBundle`）

`PQMailKeyBundle` 采用 Tag 18 `COSE_Sign1`（`external_aad = b"pqmail/v1/key-bundle"`，见 [pqmail-v1.cddl](pqmail-v1.cddl#L260-L334)），由未设置 `restricted_to_extension` 的主签名公钥自签名，声明有效期限（`expires_at > issued_at`）、加密公钥集（支持 `grace_until` 轮换宽限期）、签名公钥集（每设备一把复合/PQ 公钥）与 `pq_policy`。

### 4.2 四级渐进式发现体系（含零域名改造冷启动）

| 级别 | 标识 | 发现与证明方式 | 适用对象与安全等级 |
| --- | --- | --- | --- |
| **Profile 0（带内引导）** | 外层 `PQMail-Key` 头 | 发件客户端在出站邮件外层附带折叠 Base64 编码的 `PQMailKeyBundle`（仅在域名未声明 `_pqmail` `mode=enforce` 时采信） | **Gmail / Outlook 等第三方客户端用户零域名改造首封互通**（`pqmail_e2ee_tofu`） |
| **Profile A（域发现基线）** | HTTPS `.well-known` / `dnssec-dane/1` | DNS TXT `_pqmail.<domain>` + `GET https://<domain>/.well-known/pqmail/keys/<local_hash>` 返回公钥束（可选附带 RFC 9102 DNSSEC/DANE 证明） | 中小服务商静态文件极低成本接入（`pqmail_e2ee_tofu`） |
| **Profile B（透明日志）** | `ietf-keytrans/1` | 在 Profile A 基础上附带 IETF `KEYTRANS` 包容与一致性证明及独立审计共签 | **防邮件服务商静默换钥或分叉视角 MITM**（`pqmail_e2ee_pq`） |
| **Profile C（共识认证状态）** | `certified-state/1` | 由去中心化共识网络、阈值签名状态树或可验证 DID 注册表直接签发“地址 → 公钥状态”证明 | **零信任中继、根公钥直验与抗审查存证**（`pqmail_e2ee_pq`） |

**轮换与拦截规则**：当 `bundle_version` 递增、`prev_bundle_hash` 连续且由上一版未吊销主签名钥链式背书（或经 Profile B/C 证明）时静默更新缓存；仅在 **`pq_policy` 降级**、**`stable_subject_uri` 突变 / 无证明非链式重置**或 **Profile B/C 分叉/一致性失败**时硬拦截告警。

---

## 5. Layer 3：`PQMail-over-SMTP` 传输绑定（RFC 1847）

### 5.1 标准无大附件信封（双段 RFC 1847）

```text
From: Alice <alice@provider-a.example>
To: Bob <bob@provider-b.example>
Date: Fri, 04 Dec 2026 11:10:00 +0000
Message-ID: <019ae8f1-9c2a-7b4d-8f12-3c4d5e6f7a8b@provider-a.example>
MIME-Version: 1.0
Subject: ...
PQMail-Key: <optional folded Base64 PQMailKeyBundle for Profile 0 bootstrap>
Content-Type: multipart/encrypted;
    protocol="application/pqmail-encrypted";
    boundary="pqmail-enc-7f3a"
DKIM-Signature: v=1; a=ed25519-sha256; d=provider-a.example; ...

--pqmail-enc-7f3a
Content-Type: application/pqmail-encrypted

Version: 1
--pqmail-enc-7f3a
Content-Type: application/octet-stream; name="envelope.pqm"
Content-Disposition: inline; filename="envelope.pqm"
Content-Transfer-Encoding: base64

<Base64 encoded canonical CBOR PQMailEnvelope>
--pqmail-enc-7f3a--
```

- **IMAP 同级密文大附件懒加载**：当使用 `blob-source.mime_cid` 随信携带分块加密附件且未走外部 HTTPS 时，第 2 段内部封装为加密 `multipart/related`（或第 2 段仍为 `application/octet-stream` 主信封、大附件走 Binding B HTTPS Range / JMAP `blobId`）；若经 SMTP 同信携带多段密文，外层 `multipart/encrypted` 的第 2 段始终保持 `Content-Type: application/octet-stream` 以严格满足 RFC 1847 §2.2。
- **外层头最小化与防伪造**：外层 `Subject` **MUST** 为 `"..."`，外层严禁出现 `Bcc`、`In-Reply-To`、`References`；收件端界面 **MUST** 仅渲染解密验签后的 `PQMailManifest` 头，若外层 `From` 与 `Manifest.from.uri` 不一致 **MUST** 告警/拦截。
- **混合收件人拆分**：同次发送若混有不支持 PQMail/1 的收件人，客户端 **MUST** 提示风险并拆分为加密投递组与明文投递组，严禁将支持 PQMail/1 的收件人连带降级为明文。

---

## 6. 安全等级、IANA 注册项与测试向量矩阵

### 6.1 最弱一环安全等级（Weakest-Link）

| 等级标识 | 判定条件 |
| --- | --- |
| `pqmail_e2ee_pq` | 全部收件人与发件签名均使用后量子/复合套件（且未标记 `pq_root_clean = false`），意图校验通过，且公钥经 Profile B 或 Profile C 数学可验证 |
| `pqmail_e2ee_tofu` | 满足 PQMail/1 后量子加密、复合签名与意图校验，但公钥来源于 Profile 0（带内引导）或无透明日志证明的 Profile A |
| `pqmail_e2ee_classic` | 任一环节退化为古典算法或标记 `pq_root_clean = false` |
| `external_tls_pq` / `external_tls` / `external_plain` | 普通非端到端加密 SMTP 邮件（即使收件方网关在 L5 做了内部静态存储加密，亦不得标为端到端加密） |

### 6.2 待 IANA 注册项汇总

| 注册表 | 草案占位值 | 说明 |
| --- | --- | --- |
| Media Types | `application/pqmail-encrypted`、`application/pqmail+cbor`、`application/pqmail-manifest+cbor`、`application/pqmail-signed+cose`、`application/pqmail-key-bundle+cbor` / `+cose` | RFC 1847 控制段、顶层信封、清单与公钥束 |
| COSE Header Parameters | `-65540` (`trust_proofs`)、`-65541` (`signer_key`) | `unprotected` 辅助证明与公钥携带 |
| COSE Algorithms | `-65550` (`MLDSA65-Ed25519-SHA512`)、`-65551..-65553`（HPKE Suite 1..3 `AKP`） | 复合签名与 HPKE 公钥算法标识 |
| Message Headers / Well-Known / JMAP | `PQMail-Key`、`/.well-known/pqmail/keys/<local_hash>`、`/.well-known/pqmail/server`、`urn:ietf:params:jmap:pqmail` | 带内引导、目录发现与 JMAP 同步 |

### 6.3 洁净室一致性测试向量（[pqmail-v1.vectors.json](../../tests/vectors/pqmail-v1/pqmail-v1.vectors.json)）

仓库已随附由独立密码学实现生成并经原生 OpenSSL 4.1 交叉核验的字节级向量文件及零第三方依赖校验脚本 `node scripts/verify-pqmail-vectors.mjs`，覆盖：

| 编号 | 场景 | 预期结果 |
| --- | --- | --- |
| `TV-01` | Core Deterministic CBOR 排序、最短整数编码与 RFC 9964 `AKP` 指纹计算 | 字节精确匹配 |
| `TV-02` | 非规范键序、携带 `AKP -2` 私钥参数或尾随字节（负例） | **MUST 拒绝** |
| `TV-03` | 未知非 `crit` 扩展头与 `ext-key >= 65536` 载荷字段演进兼容 | **MUST 忽略并通过** |
| `TV-04` | 未知 `crit` 关键头或未实现的 `restricted_to_extension` 签名钥（负例） | **MUST 拒绝** |
| `TV-05` | X-Wing 公钥系数 `>= 3329` 或全零 X25519 分量（负例） | **MUST 拒绝** |
| `TV-06` | `PQMailKeyBundle` 与 `PQMailSignedManifest` 的 `MLDSA65-Ed25519-SHA512` `COSE_Sign1` 签名与验签 | 通过 |
| `TV-07` | 篡改复合签名中任一分量（ML-DSA-65 或 Ed25519）或篡改 `external_aad`（负例） | **MUST 拒绝** |
| `TV-08` | HPKE Suite 1（X-Wing）与 Suite 2（ML-KEM-1024）异构多收件人同信封封装 32 B `MEK` + ISO 7816-4 桶填充加解密 | 通过 |
| `TV-09` | 跨收件人或跨 `msg_id` 挪用 `PQMailRecipient`，或填充缺少 `0x80` 定界符（负例） | **MUST 拒绝** |
| `TV-10` | 单模式隔离 Bcc 信封（独立 `msg_id` + `Manifest.bcc`）正常验签，以及普通收件人重封装 `MEK` 隐蔽转发给第三方（负例） | 正例通过 / 转发伪造拦截 |
| `TV-11` | 多分块流式 AEAD + RFC 6962 二叉树密文 Merkle 根校验，以及块重排/截断/多余空末块（负例） | 正例通过 / 篡改拒绝 |
| `TV-12` | RFC 1847 双段 `PQMail-over-SMTP` 封装解析与外层 `From` 伪造不一致检测（负例） | 正例通过 / 伪造拦截 |
