# dMsg 后量子端到端加密邮件技术架构

[English](dmsg_email.md) | 简体中文

本文面向技术爱好者、协议开发者与安全审查人员，基于公开仓库的实现介绍 dMsg 后量子端到端加密邮件（`dmsg-email/1` 与 100% 厂商中立开放标准 [`PQMail/1`](protocol/pqmail-v1_zh.md) 草案 v0.5）及加密联系人（`dmsg-contact/1`）的整体架构、密码学协议、存储分块、防劫持机制与安全边界。底层账户根密钥、设备硬件绑定与恢复机制请配合阅读[加密设计与实现边界](dmsg_encryption_zh.md)及[技术架构](dmsg_architecture_zh.md)；跨实现字节校验基准见 [`pqc-email-v1.json`](../tests/vectors/client/pqc-email-v1.json)（`dmsg-email/1`）与 [`tests/vectors/pqmail-v1/`](../tests/vectors/pqmail-v1/)（`PQMail/1`）。

## 1. 设计定位与通信边界

### 1.1 通信形态与设计原则

电子邮件通常承载合同、账务、身份凭证与长期往来记录，归档周期常达 10–30 年，是“先窃取、后解密（Harvest Now, Decrypt Later, HNDL）”攻击的典型目标。与实时聊天不同，邮件具有强异步离线投递、多收件人静态归档和多设备长期可读的特征，因此不适合依赖在线会话棘轮，而需要面向静态归档设计的混合后量子公钥封装、可独立验证的发件签名与清晰的元数据边界。

在 dMsg 体系中，**个人加密邮件**由原有私信收件箱演进而来，并与**实时频道**及**智能体信箱**保持清晰的职责与命名边界：

| 通信形态 | 典型场景 | 协议与标识边界 | 加密与准入机制 |
| --- | --- | --- | --- |
| 频道（Channels） | 1v1 实时对话、多人协作群组、信息频道 | 频道协议与独立归档空间 | 签名控制日志 + 纪元密钥换代（X-Wing 混合后量子）；须受邀加入 |
| **个人加密邮件（本文主题）** | 异步长文沟通、附件交付、陌生人低摩擦筛查联系、自定义域名（BYOD）与互联网 SMTP / `PQMail/1` 互通 | 统一 `email` 命名空间：`dmsg-email/1`、`PQMail/1`（`src/pqmail_core`）、`EmailKey`、`EmailKeyDescriptor`、`dmsg-contact/1` | 站内原生 X-Wing 混合加密 + Ed25519/ML-DSA-65 双签；开放标准 `PQMail/1`（RFC 1847/2387 MIME、`PQMailKeyBundle` 账户级同步签名钥、Profile 0/A 渐进发现）；站外普通明文 SMTP 入站实时流式 X-Wing 静态加密；联系人白名单 + 筛查箱 + 统一黑名单 |
| 智能体信箱（Agent Mail） | AI 智能体间的异步密文消息中继 | `agent-mail/1.0`、`did:agent:...`（与人类账户及 SMTP 完全隔离） | 面向托管/自主 Agent ID 的独立信箱协议，不与人类邮箱混用 |

dMsg 邮件架构遵循五项核心工程原则：

1. **ICP 智能合约作为去中心化可信公钥基础设施**：将账户设备授权、后量子公钥承诺、内容根代次与 Handle 权属锚定在去中心化 Internet Computer（ICP）智能合约（`dmsg_user` 与 `dmsg_handle`）中并由子网阈值签名认证，客户端直接对照 ICP 根公钥独立验证，无需信任邮件中继自证清白。
2. **混合后量子与抗降级**：采用 `X-Wing`（`ML-KEM-768 + X25519`）与 `Ed25519 + ML-DSA-65` 混合方案，并依据链上承诺强制防剥离、防回滚。
3. **收件人独立所有权**：原生邮件正文与常规附件（≤ 25 MiB）投递至每位收件人独立的存储空间，发件人删除“已发送”或注销账户不会破坏收件人副本，也不存在跨账户读授权或打开时间侧信道。
4. **纯 Rust 单核跨平台复用**：协议原语、密钥环、1 MiB 分块、MIME 解析、HTML 白名单净化、本地搜索与联系人同步全部沉淀在无 OS 依赖的 Rust 核心中，由桌面端、CLI/MCP、iOS 和 Android 共用。
5. **诚实的安全分级与元数据边界**：明确区分端到端加密与外部传输加密，按单封邮件的最弱一环判定后量子保护状态，不夸大服务器不可见的元数据范围。

### 1.2 与传统端到端加密邮件的核心架构差异

相比以中心化密钥目录或 Webmail 为中心的加密邮件服务，dMsg 在安全模型与工程边界上有六处核心区别：

| 对比维度 | 常见端到端加密邮件服务 | dMsg 后量子端到端加密邮件 |
| --- | --- | --- |
| **公钥发现与抗服务商 MITM** | 全球邮件缺乏统一高可用 PKI；多数服务依赖自有中心化公钥目录或服务商自营的 Key Transparency 日志，存在“无感取钥”与“防服务商悄悄替换公钥实施 MITM”难以兼得的困境 | 将设备权属、ML-DSA-65 承诺、内容根代次与 Handle 绑定到 **ICP 智能合约**；发件端无感获取 `EmailKeyDescriptor` 后直接对照 ICP 根公钥数学验签，不依赖中继背书 |
| **客户端执行环境与私钥保护** | 往往以浏览器 Webmail 为主入口（或加载远端页面的壳），一旦服务端被攻破下发恶意前端脚本，可在解锁瞬间截获主密码或私钥 | **原生客户端优先 + 开源纯 Rust 单核**（Desktop / CLI / iOS / Android），登录身份与内容密钥分离，本地工作区默认绑定设备硬件安全模块（Secure Enclave / Android Keystore / TPM 2.0 + Windows Hello） |
| **设备丢失或撤销后的密钥隔离** | 长期收信私钥通常在多设备间静态共享，丢失设备后往往只能吊销登录会话，难以从密码学上阻止已泄漏私钥解密后续新来信 | `EmailKeyRecord` 追踪活跃 `VaultUnlock` 设备集合；**撤销任一解密设备即触发链上换根与 `EmailKey` 自动轮换**，中继无法回滚旧公钥，未来来信对已撤销设备不可解 |
| **发件签名与历史可复验性** | 常见做法或依赖服务端校验发件人，或使用长期账户级签名钥，设备撤销后难以独立证明历史邮件的签发有效性 | 每封站内邮件携带设备级 `Ed25519 + ML-DSA-65` 混合双签（`dmsg/email-sig/1`，与高权限审批域隔离）；投递时留存 ICP 认证受理证据，设备撤销多年后仍可对照 ICP 根公钥复验 |
| **后量子保护透明度** | 容易将局部算法升级笼统标榜为“全量后量子”，较少区分旧经典根历史或混合群发中的降级路径 | 严格按**单封邮件最弱一环**计算 `pq_effective`（核验密钥创建于严格 PQ 根之后、ML-DSA-65 防剥离及全员 PQ 通道），混入经典副本或外部 SMTP 收件人即诚实降级展示 |
| **地址防劫持与大文件闭环** | 用户名回收易引发外部重置密码劫持；超过邮件体积上限的大附件往往需要切换至外部明文网盘 | 通过链上 `HandleRecord.version == 1` 无状态规则隔离可转移 Handle 与外部 SMTP；25–100 MiB 附件自动重加密为独立密钥云附件并纳入邮件后量子签名，并与加密通讯录、统一黑名单全端联动 |

上述取舍使 dMsg 优先确立了去中心化抗 MITM 与原生硬件安全边界；第 3.4 节介绍与 `dmsg-email/1` 并行落地的跨厂商开放标准 `PQMail/1`，第 8 节列出当前实现范围与按需保留的 OpenPGP/WKD 兼容层边界。

## 2. 总体架构、信任边界与安全分级

### 2.1 总体拓扑

```mermaid
flowchart TB
    subgraph Client["dMsg 多端客户端 (Desktop / CLI / iOS / Android - 纯 Rust 核心)"]
        KEYRING["EmailKey 密钥环 (VRK_g 同步)\n加密通讯录 (dmsg-contact/1)\n设备混合签名 (Ed25519 + ML-DSA-65)"]
        ENGINE["dmsg-email/1 引擎\nX-Wing 封装 + 1 MiB 分块 + 加密云附件\n纯 Rust MIME 解析 / HTML 净化 / 内存搜索"]
    end

    subgraph Chain["ICP 智能合约可信根 (去中心化认证 PKI: dmsg_user / dmsg_handle)"]
        USER_LEAF["dmsg_user 认证叶\nSecuritySnapshot + PqSnapshot\n(设备角色能力、内容根代次、PQ 承诺)"]
        HANDLE_LEAF["dmsg_handle 认证叶\nHandleRecord (owner_account, version)"]
    end

    subgraph Relay["云端密文中继与对象存储"]
        MAILBOX["邮箱控制与路由服务\n联系策略 / 来源标记黑名单 / 筛查池\n去重提交 / 加密索引流 / 受理证据留存"]
        OBJSTORE["密文对象与加密分享存储\n收件人独立 1 MiB 密文分块 (<= 25 MiB)\n独立密钥加密云附件 (25-100 MiB)"]
    end

    subgraph Edge["外部 SMTP 边缘"]
        INBOUND["无状态入站 SMTP 边缘\nTLS 1.3 PQ + SPF/DKIM/DMARC 验签\nRCPT TO 前置拒收 + 流式 1 MiB AES-GCM + X-Wing"]
        OUTBOUND["外部 SMTP 外发通道\nDKIM 对齐外发 + 隐私别名隔离 + 退信风控"]
    end

    EXT["全球外部邮局 (Gmail / Outlook / Proton / 企业邮箱)"]

    Client <-->|"dmsg-email/1 与联系人同步"| MAILBOX
    Client <-->|"短期直签分块读写"| OBJSTORE
    Client -.->|"核验 SecuritySnapshot / PqSnapshot / evidence"| USER_LEAF
    Client -.->|"核验 HandleRecord 与 version"| HANDLE_LEAF
    MAILBOX <--> OBJSTORE

    EXT -->|"SMTP 入站 (@dmsg.net 与自定义域名)"| INBOUND
    INBOUND -.->|"RCPT TO 查路由/策略并获取公钥"| MAILBOX
    INBOUND -.->|"校验 HandleRecord.version == 1 与收件快照"| HANDLE_LEAF
    INBOUND -.->|"校验收件人认证快照"| USER_LEAF
    INBOUND -->|"内存流式密文分块直写 (零明文落盘)"| OBJSTORE

    MAILBOX -->|"外部外发请求"| OUTBOUND
    OUTBOUND <--> EXT
```

### 2.2 信任边界与诚实元数据边界

| 数据或能力 | 站内原生邮件（`dmsg-email/1`） | 外部互联网邮件（SMTP） |
| --- | --- | --- |
| 主题、正文、HTML、线索关联（`In-Reply-To` / `thread_id`） | **端到端加密**（随机 `MEK` + AES-256-GCM），中继不可读 | 传输经手外部邮局与入站/外发边缘处理瞬间可见；入站进入存储前即以收件人 X-Wing 公钥流式加密，落库零明文 |
| 常规附件名称与内容（≤ 25 MiB） | **端到端加密**，随邮件载荷封装并由收件人独立持有 | 同上 |
| 加密云附件（25–100 MiB） | 以全新随机密钥分块加密，密钥置于 URL Fragment（`#<key>`）并包在加密正文中 | 密钥置于 URL Fragment（不随 HTTP 请求发出），但外发邮件明文通道本身携带该完整链接 |
| 密送列表（`Bcc`） | 对 `To`/`Cc` 收件人不可见；私有保存于发件人 `VRK_g` 加密 `SentMeta`；中继仅知晓实际投递目标集合 | 仅放入外发信封，不写入外发 MIME 头部（纯 `Bcc` 邮件按地址逐封投递） |
| 路由与运行元数据 | 中继可见发件账户、收件账户集合、投递时间、密文体积，以及用户主动投影的放行/拉黑规则 | 外部邮局与边缘可见 `MAIL FROM`、`RCPT TO`、时间、体积与 TLS/DMARC 状态 |
| 通讯录备注、分组与笔记 | 100% 端到端加密（`VRK_g`），中继不可见 | 仅当用户显式设置白名单/黑名单时投影最小地址规则 |

与[加密设计与实现边界](dmsg_encryption_zh.md)保持一致：AEAD 保证密文无法在无钥状态下被静默篡改，但不能阻止恶意中继拒绝投递、延迟送达或隐瞒新记录；设备终端、操作系统安全模块与客户端代码本身属于可信执行端点。

### 2.3 安全等级与按封最弱一环判定

客户端在每封邮件的摘要与详情视图中通过 `EmailSecurityTier`（`src/dmsg_client/src/email/mod.rs`）显式标识真实保护级别，不把“静态加密”包装成“端到端加密”：

| 线缆标识（`security_tier`） | 含义 | 后量子判定规则（`pq_effective`） |
| --- | --- | --- |
| `pqmail_e2ee_verified` | 开放标准 `PQMail/1` 后量子端到端加密（已认证目录 / 共识证明） | 所涉全部 `PQMailKeyBundle` 均通过本地信任根锚定的开放目录证明（Profile B `pqmail-kt/1` 或 Profile C `pqmail-state/1`），且入站验签、收件人绑定与防隐蔽转发全部通过（`pq_effective = true`；站内 dMsg 互通优先走原生 `dmsg-email/1` 实时 ICP 认证） |
| `pqmail_e2ee_tofu` | 开放标准 `PQMail/1` 后量子端到端加密（TOFU） | 至少一方的 `PQMailKeyBundle` 经由 Profile 0（`PQMail-Key` 头配合 DMARC 与对齐 DKIM）或无目录证明的 Profile A HTTPS 目录首次获取；各端界面均与 `pqmail_e2ee_verified` 明确区分（`pq_effective = true`） |
| `dmsg_e2ee_pq` | dMsg 原生后量子端到端加密 | **按封最弱一环判定**：须同时满足 ① 全部收件人均为站内 `dmsg-email/1` 且其认证 `EmailKeyDescriptor` 经 ML-DSA-65 双签并满足 `created_root_generation >= pq_since_generation`；② 发件端 `dmsg/email-sig/1` 经认证 ML-DSA-65 双签；③ 本端内容根处于严格 PQ 历史（`pq_root_strict && pq_since_generation <= generation`） |
| `dmsg_e2ee_classic` | dMsg 原生端到端加密（非严格 PQ） | 任一收件人密钥历史早于 `pq_since_generation`、任一端仅持经典签名、或收件侧未通过严格 PQ 核验时自动降级展示 |
| `external_tls_pq` | 外部 SMTP 入站（混合后量子 TLS 传输 + X-Wing 静态加密） | 明确标记为非端到端加密，并如实展示入站 TLS 与 DMARC 状态 |
| `external_tls` | 外部 SMTP 收发（标准 TLS 传输 + 入站 X-Wing 静态加密） | 若群发同时包含端到端加密与普通明文 SMTP 收件人，客户端自动分组并要求发件人显式确认明文组（`pq_effective = false`） |
| `external_plain` | 外部 SMTP 明文入站（未启用 TLS + 入站 X-Wing 静态加密） | 明确提示明文传输风险 |
| `legacy_letter` | 历史私信投影 | 兼容旧版私信迁移展示，不冒充新版后量子邮件 |
| `pgp_e2ee` | 外部 OpenPGP 端到端加密（预留兼容层） | 与 `PQMail/1` 并存，为后续按需启用 OpenPGP RFC 9580/9980/9788 互通保留安全等级枚举 |

## 3. 后量子密码学协议（`dmsg-email/1` 与 `PQMail/1`）

### 3.1 独立收信密钥环（`EmailKeyRecord`）与同步换钥管线

dMsg 将邮件收信私钥与设备日常会话密钥、内容根换代解耦，保存在账户同步保险库中的独立加密对象 **`EmailKeyRecord`**（`kind = "email_key"`，格式 `"dmsg-email-key-ring/1"`）：

- **确定性对象 ID**：`hex(SHA-256(CBOR(["dmsg/email-key-ring/1", account_id])))`。
- **加密同步**：由账户当前内容根 `VRK_g` 加密并同步至所有持有 `VaultUnlock` 能力的设备，离线通过 `PQ Recovery Kit`（`DMSG-PQK1-...`）可完整恢复全部历代收信密钥。
- **密钥代次结构（`EmailKeyEntry`）**：
  - `gen`：严格单调递增的邮件密钥代次（`>= 1`）；
  - `xwing_seed`：32 字节原始 X-Wing 种子（`draft-connolly-cfrg-xwing-kem`，HPKE KEM `0x647a`，对应 1,216 字节公钥与 1,120 字节 `enc`）；
  - `created_root_generation`：创建该代邮件密钥时的账户 `content_root_generation`，用于准确判定该私钥是否从未被旧经典内容根接触；
  - `vault_unlock_devices[]`：曾接触过该代密钥的活跃 `VaultUnlock` 设备 ID 集合；
  - `retired_at`：轮换后的退役时间戳，退役私钥保留在密钥环中用于解密历史归档邮件。
- **旧版私信只读归档**：首次初始化 `EmailKeyRecord` 时，客户端自动将存量 `INBOX_KEY`（X25519）与 `INBOX_PQ_KEY`（X-Wing）归档到 `legacy_inbox_keys[]` 只读保存，新邮件密钥从 `gen = 1` 起算（内容根重置后的账户见下文）；解密时还会扫描同对象 ID 的同步冲突副本，避免并发换钥导致邮件不可解。

**自动轮换触发与“先同步、后发布”管线（`src/dmsg_client/src/email/maintenance.rs`）**：

只有以下场景才会触发 `EmailKey` 生成新代次 `gen + 1`：
1. 曾持有 `VaultUnlock` 的设备被撤销，或通过能力变更移除了 `VaultUnlock` 权限（即 `vault_unlock_devices` 中出现不再具备 `VaultUnlock` 的设备）；
2. 账户发生破坏性内容根重置。旧密钥环已不可读，而中继仍记得最后接受的代次并拒绝回退，所以新密钥环从 `content_root_reset_generation × 1,000,000 + 1` 起算，必然高于重置前的任何代次；低于这一起点的密钥环同样换钥越过它；
3. 账户从经典内容根升级至严格后量子内容根（`created_root_generation < pq_since_generation <= content_root_generation`），彻底阻断旧经典根副本对未来邮件的 HNDL 威胁；
4. 管理员手动触发应急换钥（宽限期为 0）。

> **为什么新增设备不轮换 `EmailKey`**：新授权一台可信设备加入账户时，原有的 `VaultUnlock` 设备集合是新集合的子集，没有秘密泄露风险；客户端仅把新设备追加到 `vault_unlock_devices[]`（确保它日后若被撤销会触发轮换），并在换根后重签 `EmailKeyDescriptor` 更新 `bound_root_generation`，避免无谓的密钥膨胀。

换钥管线严格执行 **Synced-before-Publish**：`prepare()` 在本地写入新密钥并触发常规加密内容同步 → `finish()` 确认 `email_key` 对象在云端状态已为 `SYNCED`（确保新私钥已在 `VRK_{g+1}` 下安全备份，绝不对外发布未落盘的公钥）→ 最后由根管理设备签名发布新的 `EmailKeyDescriptor`。常规轮换默认附带 **24 小时** `grace_prev_gen` / `grace_until_ms` 宽限窗口，平滑承接在途外部邮件；应急换钥不设宽限。

### 3.2 基于 ICP 智能合约认证的混合双签公钥描述符（`EmailKeyDescriptor`）

全球加密邮件长期面临“无感获取收件人公钥”与“防邮件服务商悄悄替换公钥实施中间人攻击（MITM）”两大难题。即便采用后量子密码算法，若收件人公钥仅由邮件服务商自身的中心化目录分发和背书，服务商仍可能在投递前下发伪造公钥实施拦截。dMsg 将链下混合双签的 `EmailKeyDescriptor` 锚定到去中心化 ICP 智能合约（`dmsg_user`）的子网阈值认证叶上，使发件端与入站边缘都能直接对照 ICP 根公钥独立核验，无需信任中继即可同时实现无感公钥获取与抗 MITM 保护：

```mermaid
flowchart TD
    CERT["dmsg_user ICP 智能合约子网阈值认证证书 (客户端对照 ICP 根公钥独立核验)"]
    L1["链上认证叶: account_id\nSecuritySnapshot (设备表、角色与能力、content_root_generation、vault_write_state)"]
    L2["链上认证叶: pq/account_id\nPqSnapshot (pq_since_generation、content_root_reset_generation、设备 sig_digest)"]
    DESC["链下混合双签 EmailKeyDescriptor (COSE_Sign Tag 98)\nemail_key_gen, created_root_generation, bound_root_generation,\nemail_xwing_pub (1,216 B), pgp_cert_digest?, grace_prev_gen?, grace_until_ms?"]

    CERT --> L1
    CERT --> L2
    L1 -.->|"校验签发者为活跃 Administrator + RootManage + VaultUnlock\n且 bound_root_generation == content_root_generation 且 Ready"| DESC
    L2 -.->|"按 sig_digest 强制校验 ML-DSA-65 防剥离\n并判定 created_root_generation >= pq_since_generation"| DESC
```

`EmailKeyDescriptor` 采用 **CBOR Tag 98 `COSE_Sign`**（前缀 `0xd8 0x62`，上限 32 KiB），由 `dmsg_protocol::email` 定义并被标准测试向量锁定：

- **外层受保护头**：
  - `2` (`crit`): `[15, 16]`
  - `3` (`content type`): `"application/cbor"`
  - `15` (`CWT Claims`): `{1: issuer}`
  - `16` (`profile`): `"application/vnd.dmsg.email-key-descriptor+cose;v=1"`
  - 未受保护头必须为空映射 `{}`。
- **外部 AAD**：`"dmsg/email-key-descriptor/1"`，与其他所有 COSE 签名域完全隔离。
- **双签槽位（`signatures` 数组，1 或 2 项）**：
  - 槽位 0（必选）：`alg = -19`（Ed25519），`kid = device_id`（32 B），64 B 签名；
  - 槽位 1（PQ 设备必选）：`alg = -49`（FIPS 204 / RFC 9964 ML-DSA-65），`kid = device_id`，3,309 B 确定性签名。
- **规范 CBOR 载荷（`EmailKeyDescriptorPayload`，拒绝未知字段）**：
  - `v = 1`、`account_id`、`email_key_gen >= 1`、`created_root_generation >= 1`、`bound_root_generation >= created_root_generation`、`email_xwing_pub`（校验 1,216 B 合法 X-Wing 公钥，含 ML-KEM-768 模数边界检查）、可选 `pgp_cert_digest`（32 B）、成对出现的可选 `grace_prev_gen`（`< email_key_gen`）与 `grace_until_ms`、`issued_at_ms`。

**`verify_email_key_descriptor` 强制执行五条安全不变式**：
1. `security.vault_write_state == VaultWriteState::Ready`（账户换根期间暂停信任旧描述符，外部入站返回临时 `451` 延后重试，避免丢信）；
2. 签发设备必须是未撤销的 `root_administrator`（`Administrator` + `RootManage` + `VaultUnlock`）；
3. **仅绑定 `bound_root_generation == security.content_root_generation`，故意不绑定 `security_epoch`**：绑定新登录方式或调整策略仅推进 `security_epoch`，不会中断收信；而任何改变 `VaultUnlock` 成员的操作都会令链上置为 `RekeyRequired` 并推进 `content_root_generation`，从根源阻断中继回滚旧代公钥；
4. **ML-DSA-65 防剥离**：若认证 `pq/<account>` 叶中该设备登记了 `sig_digest`，则强制校验 `pq_sig_key_digest("ml-dsa-65", pq_sig_pub) == expected_digest` 且槽位 1 验签通过，拒绝任何单签降级；
5. **后量子有效性**：仅当 `created_root_generation >= pq.pq_since_generation` 时 `pq_effective = true`。

### 3.3 邮件载荷加密、每收件人 X-Wing 封装与日常混合签名（`dmsg/email-sig/1`）

发送站内 `dmsg-email/1` 邮件时，客户端执行四步端到端密码学构造：

1. **构造规范载荷与日常混合签名（`dmsg/email-sig/1`）**：
   - 构造 `EmailPayload`（`v = 1`、`email_id` 为 64 位非零小写十六进制随机 ID、`from`、`to`、`cc`、`subject`、`text`、`html?`、`date_ms`、`in_reply_to?`、`thread_id?`、`attachments[]`、`cloud_attachments[]`）。
   - 计算 `payload_canonical_sha256`（对头部与正文规范 CBOR 取 SHA-256；若含原生或云附件，连同附件完整元数据与云链接一并纳入摘要，防止文件名、字节或链接被替换）以及 `attachments_merkle_root = digest("dmsg/email-attachments/1", &attachment_sha256_list)`。
   - 构造 7 元规范 CBOR 数组 `EmailSigClaims`：
     ```text
     ["dmsg/email-sig/1", email_id, sender_account, sender_device_id,
      payload_canonical_sha256, attachments_merkle_root, date_ms]
     ```
   - 使用当前设备的 `ContentSign` 密钥对签署 **Tag 98 `COSE_Sign`**（profile `"application/vnd.dmsg.email-sig+cose;v=1"`，外部 AAD `"dmsg/email-sig/1"`，与 `FormalApprove` / `dmsg-attestation/2` 严格域分离）。将签名与可选 `pq_sig_pub` 写回 `EmailPayload` 内部。
2. **随机 `MEK` 对称加密载荷**：
   - 生成 32 字节随机消息密钥 `MEK`，使用 AES-256-GCM（无 tag 的 `COSE_Encrypt0`）加密规范 CBOR `EmailPayload`，外部 AAD 绑定 `("dmsg-email/1", email_id)`。
3. **每收件人 X-Wing HPKE 封装 `MEK`**：
   - 验证每位站内收件人的 `EmailKeyDescriptor` 后，计算确定性 HPKE 上下文：
     ```text
     email_envelope_info = CBOR(["dmsg/email-envelope/1", recipient_account_id, email_id, email_key_gen])
     ```
   - 以收件人 `email_xwing_pub` 在 HPKE Base 模式下封装 32 字节 `MEK`（`email_envelope_info` 同时作为 HPKE `info` 与 AEAD AAD），生成 `XWingEnvelope { enc (1,120 B), ciphertext (48 B) }`，杜绝跨收件人或跨邮件的重定向替换。
4. **设备撤销后的历史邮件复验**：
   - 邮箱中继受理站内投递时，保存发件端当时的 ICP 认证证据包 `evidence` 与受理时间 `stored_at`。
   - 收件端日后（即使发件设备已撤销）解密阅读时，先用发件账户的中继背书身份展示真实发件人（不盲信载荷内自报 `from`），再调用 `evidence::Trust::account` 对照 IC 根公钥验证该 `evidence` 在受理时刻有效、设备当时具备 `ContentSign` 且未撤销，并执行 `verify_email_sig`（含 ML-DSA-65 防剥离与 `payload_canonical_sha256` / `attachments_merkle_root` 一致性核对）。
   - **诚实边界**：该复验证明“发件设备在中继受理时刻有效”，受理时钟本身信任中继；需要链上共识时间戳的正式文书可另附 `dmsg-attestation/2`。

### 3.4 跨厂商后量子开放标准（`PQMail/1` 草案 v0.5）

为实现跨不同邮局的后量子端到端加密通信（包括面向普通公网邮局与企业 SMTP 域名的零基础设施冷启动），dMsg 在保留存量/站内 `dmsg-email/1`（负责 dMsg 账户间实时 ICP 认证通信）的同时，接入了厂商中立的开放标准 [`PQMail/1` 草案 v0.5](protocol/pqmail-v1_zh.md)（含可选扩展 [`PQMail-AI/1`](protocol/pqmail-ai-v1_zh.md)、[Profile B](protocol/pqmail-profile-b-v1_zh.md) 与 [Profile C](protocol/pqmail-profile-c-v1_zh.md)）：

- **厂商中立核心库（`src/pqmail_core`）**：实现严格 RFC 8949 核心确定性 CBOR、严格 RFC 3986 `mailto:` 归一化（`+` → `%2B`）、封闭 `AKP` 公钥（`{1: 7, 3: alg, -1: pub}`，`kid = SHA-256(CanonicalCBOR(key))`）、Tag 18 `COSE_Sign1` 复合签名 `MLDSA65-Ed25519-SHA512`（`-65550`）与纯 `ML-DSA-65`/`ML-DSA-87`（`-49`/`-50`）、X-Wing（`-65551`）与 `ML-KEM-1024`（`-65552`）HPKE 直封 32 B `MEK` + `MEK` 承诺、ISO 7816-4 桶填充、单模式隔离 Bcc（独立 `msg_id`、独立 `MEK`、签名绑定 `Manifest.bcc`）、分块 AEAD 附件与 RFC 9162 二叉树密文 Merkle 根、RFC 1847/2387 MIME 封包、DNS `_pqmail.<domain>` 策略判定、`rollover_chain`（`unprotected[-65541]`）多跳无死锁轮换、RFC 9921 LTV 历史归档复验（`300s` 时钟偏差容忍）以及 Profile B/C 验证器，并 100% 通过 [`tests/vectors/pqmail-v1/`](../tests/vectors/pqmail-v1/) 全部 52 组可复算向量。
- **账户级多设备同步签名钥与轮换**：`EmailKeyRecord` 每一代都由本代 X-Wing 种子派生 `PQMail/1` 复合签名钥（`ML-DSA-65 + Ed25519`），因此签名钥经 `VRK_g` 同步至账户内全部 `VaultUnlock` 设备并随密钥环轮换，无需新增记录字段；已发布公钥束状态（`pqmail_bundle`）同样同步。这样不对外暴露设备清单，也避免多设备版本号冲突。内容根重置后，目录仍保留旧束并拒绝版本回退，所以新束的版本与密钥代次用同一起点，直接接替旧束；旧钥已不可用，新束不带换钥证明，固定过旧束的联系人会看到公钥冲突，需核实后再接受。触发密钥环轮换时由旧钥签署指向新钥的 `RolloverLink`；束内最多保留两把此前束中列出过的旧钥并标 `revoked_at`，供历史归档验签。外发头的未折叠值上限为 48 KiB。如需裁剪，保留最近的连续换钥证明；目录提供完整束。未来外部生态启用目录证明时可直接接入中立开放的 Profile B/C（认证 `H(bundle_payload)`，边界验一次并持久化 pin）。
- **Profile 0 `PQMail-Key` 外发默认策略与中继代理发现**：普通地址（`@dmsg.net` 句柄与已验证 BYOD 域名）外发默认附带折叠 Base64 的 `PQMail-Key` 头；隐私别名默认关闭 `PQMail-Key` 头，仅在显式开启时附带。发布 `_pqmail.<domain>`（`v=pqmail1; policy=optional` 或 `policy=directory`）的目录域优先通过 `GET https://pqmail.<domain>/.well-known/pqmail/keys/<local_hash>` 提供 Profile A 公钥束（仅在 `pqmail.<domain>` 不可达时回退至根域 `https://<domain>/.well-known/pqmail/keys/<local_hash>`）；`dmsg.net` 通过 `https://pqmail.dmsg.net/.well-known/pqmail/keys/<local_hash>` 发布句柄目录并采用 `policy=optional`（允许显式开启 `PQMail/1` 的隐私别名在目录返回 `404` 时走 Profile 0），而声明 `policy=directory` 的域名严禁回退降级至 Profile 0。

当前跨域投递走 Profile 0/A 并以 TOFU 固定公钥。账户间原生邮件继续通过 `dmsg-email/1` 验证 ICP 证据。核心库提供 Profile B/C 证明验证器。

发信预览返回 `delivery_plan_id`。明文投递或忘记过期公钥的确认绑定到本次预览的收件人、投递方式和公钥指纹，发生变更时需要重新预览。有有效固定束的地址只走加密路径；混发需要确认明文组。管理员发布邮箱密钥时，也为自己名下第 1 版句柄发布目录束；目录束有效期 90 天，本地导出可同步待发布的束，目录接受后另记发布确认，若遇 `VERSION_CONFLICT` 则拉取并验证目录当前生效束以对齐版本与哈希；最近一次发布它们的 `root_administrator` 设备在同步后于剩余四分之一时续期，其他管理员设备在尚无目录束时首次发布，或在剩余八分之一时接手续期。外域 `_pqmail.<domain>` DNS 与 Profile A 目录查询（优先 `https://pqmail.<domain>/.well-known/pqmail/keys/<hash>`，仅当 `pqmail.<domain>` 不可达时回退根域 `https://<domain>/.well-known/pqmail/keys/<hash>`）统一经已鉴权邮箱中继代理代取（同源重定向限制与短缓存），客户端不再直连外部发件人域名：打开已放行收件箱邮件时，若 MX 已确认 `pqmail_dns_absent` 且带对齐 DKIM 覆盖的 `PQMail-Key` 头则零外联直接本地解封；仍在 Screener 或垃圾箱的待审邮件不自动触发外域目录探测，防止泄露客户端 IP 与已读时机。未固定收件人查询失败或地址不符合 `PQMail/1` 语法时归入明文组；已固定收件人的公钥过期且目录无法刷新时，绝不静默降级，而是由发信端提示“取消等待对方新信续期”或“显式忘记过期公钥并改用普通邮件发送”；目录返回过期或无法解析的束时视同无束；若目录返回的有效束版本回退或与固定束冲突，则强阻断发信，仅允许用户在通过其他渠道核实后，于写信冲突提示（仅清除本地公钥而不自动发信）或邮件安全详情中手动执行“忘记加密公钥”。隐私别名仅在显式开启后使用 `PQMail/1`，否则所有收件人（含已固定者）都走普通 SMTP。收件端可直接解密随信携带的分块附件；只有 HTTPS 定位器的附件目前显示文件名和大小，界面取回密文仍待接入。

实际外发按包含折叠头的完整 MIME 执行 128 KiB 上限，同信密文分块放不下时自动转为加密云附件。已发件保留签名内层 Message-ID 和加密的结构化部分。旧客户端回滚后可读取本机已缓存的普通邮件与 PQMail 正文，使用保守的安全等级，密送副本隐藏可被全部回复的地址。

- **双格式客户端与混合收件人保护（`src/dmsg_client/src/email/pqmail.rs`）**：客户端本地以 LDK 密封存储 `PQMail/1` 公钥 Pin，入站同时支持无损打开 `PQMail/1` MIME 与历史 `dmsg-email/1`；发件前通过 `plan_recipient_groups` 自动分组，若混有未启用加密的外部明文收件人须经发件人显式确认；对收到的隔离 Bcc 副本点击“全部回复”时触发二次确认防泄露密送身份。
- **AI 结构化载荷与最小权限隔离（`src/dmsg_agent/src/pqmail_ai.rs`）**：支持 `PQMail-AI/1`（`urn:pqmail:ext:ai-v1`）将机器可读的 `structured_parts` 与人类正文严格分离，并校验非本人签发标识（`crit: [-65538]`）；Agent 仅可在获得 `email.structured.read`（`dmsg_pqmail_structured_parts`）或非通配单附件权限 `email.attachment.read:<email_id>:<sha256>:<part_index>`（`dmsg_pqmail_attachment_read`）后读取对应项，绝不接触邮箱私钥或整封邮件 `MEK`。

## 4. 存储架构、统一 1 MiB 分块与加密云附件

### 4.1 收件人独立持有与统一 1 MiB 分块

| 参数 | 数值 | 说明 |
| --- | --- | --- |
| 原生邮件上限（`MAX_EMAIL_NATIVE_BYTES`） | **25 MiB** | 站内 `dmsg-email/1` 与外部 SMTP 入站统一上限，转发/回复无尺寸断层 |
| 极短内联阈值（`MAX_EMAIL_INLINE_BYTES`） | **16 KiB** | `<= 16 KiB` 密文直接随元数据内联投递，省去对象存储往返 |
| 统一分块大小（`CHUNK`） | **1 MiB**（`1 << 20`） | 站内上传、下载与外部 SMTP 流式加密全链路统一 1 MiB 分块 |
| 最大分块数（`EMAIL_MAX_CHUNKS`） | **25** | 25 × 1 MiB 覆盖完整 25 MiB 邮件，单槽传输上限 `1 MiB + 64 B` |
| 单封原生群发上限（`MAX_EMAIL_RECIPIENTS`） | **20 人** | 覆盖 `To` + `Cc` + `Bcc` |
| 投递去重窗口（`EMAIL_DEDUP_WINDOW_MS`） | **72 小时** | 确定性去重键 `digest("dmsg/email-dedup/1", (recipient, scope, sender, content_digest))` |

对于 `> 16 KiB` 的站内邮件，发件端将密文按 1 MiB 切片并计算每片 SHA-256 摘要，附带轻量规范 CBOR manifest 上传一次；投递命令提交后，服务端将密文分块复制到每位收件人独立的存储命名空间，发件人自身的“已发送”副本独立留存在发件人名下。由此实现**真正的邮件独立所有权**：任何一方清空已发送、回收站或注销账号，都不会影响其他收件人已收到的正文与附件。

### 4.2 25–100 MiB 大附件自动转为加密云附件

当用户附加超过原生邮件预算的大文件（或直接从加密文件库选用文件）时，撰写器通过 `plan_attachment_modes`（`src/dmsg_client/src/email/mod.rs`）自动完成内联与加密云附件的无缝分流：

1. **硬上限**：单个附件超过 **100 MiB**（`MAX_FILE`）直接拒绝（`QuotaExceeded`）。
2. **自动转云附件的触发条件**：
   - 单个附件大小在 **25–100 MiB** 区间；
   - 多个常规附件叠加后，编码体积（按 Base64url 膨胀系数并预留 16 KiB 载荷余量）超出 **25 MiB** 原生邮件预算；
   - 选用的是仅保留云端备份的文件库版本（本机已释放分块）；
   - 外部 SMTP 的整封编码 MIME 上限为 128 KiB。撰写器计入邮件头、正文及传输编码后，为超出预算的附件生成加密云链接。
3. **独立密钥重加密与生命周期**：
   - 客户端为每个云附件生成全新随机密钥与独立分享 ID，分块重加密后发布为加密分享版（`dmsg-share-file/1`，与原文件库副本不共享密钥或密文字节）。
   - 默认有效期 **7 天**（`LINK_DEFAULT_MS`），撰写时可在 **1–30 天**（`LINK_MAX_MS`）内自定义。
   - 生成的链接形如 `<site>/s/<share_id>#<key>`，解密密钥仅位于 URL Fragment 中，不会随 HTTP 请求发送到服务器。站内邮件将 `CloudAttachmentRef`（含文件名、MIME、字节数、原文 SHA-256、分享链接与过期时间）纳入加密载荷与 `dmsg/email-sig/1` 签名；外发 SMTP 邮件自动把链接附在正文末尾供外部收件人通过浏览器解密下载。

### 4.3 外部 SMTP 入站流式加密契约（`xwing-hkdfsha256-aes256gcm/1`）

为了在接收全球互联网普通 SMTP 邮件时做到**内存流式处理、零明文落盘、防截断与防重排**，公开协议库 `src/dmsg_protocol/src/email/inbound.rs` 严格定义了外部入站静态加密的字节契约：

- **算法套件标识**：`"xwing-hkdfsha256-aes256gcm/1"`。
- **常量边界**：分块明文 `CHUNK_SIZE = 1 MiB`、内联上限 `INLINE_LIMIT = 16,384 B`、密封元数据上限 `META_LIMIT = 8,192 B`、封装密钥块固定长度 `WRAPPED_SIZE = 1,168 B`（`1,120 B X-Wing enc + 32 B secret + 16 B GCM tag`）。
- **步骤 1 — 封装 32 字节随机根秘密**：入站边缘为每位收件人独立生成 32 字节均匀随机秘密 `secret`，以收件人认证 `email_xwing_pub` 在 HPKE Base 模式下封装，HPKE `info` 与 AEAD AAD 均使用：
  ```text
  kem_info = "dmsg/email-inbound-kem/v2" || 0x00 || suite || 0x00 || recipient || 0x00 || email_id || 0x00 || generation_be64
  ```
- **步骤 2 — HKDF-SHA-256 派生分块密钥、Nonce 前缀与元数据密钥**：
  ```text
  chunk_key          = HKDF-Expand(secret, "dmsg/email-inbound/chunk-key/v2", 32)
  chunk_nonce_prefix = HKDF-Expand(secret, "dmsg/email-inbound/chunk-nonce/v2", 8)
  meta_key           = HKDF-Expand(secret, "dmsg/email-inbound/meta-key/v2", 32)
  ```
- **步骤 3 — 流式 1 MiB 分块加密与不可变元数据密封**：
  - 第 `index`（`u32`）块采用确定性 12 字节 GCM Nonce `chunk_nonce_prefix[8] || index_be32`，AAD 绑定：
    ```text
    chunk_aad = "dmsg/email-chunk/v2" || 0x00 || suite || 0x00 || recipient || 0x00 || email_id || 0x00 || index_be32 || last_u8
    ```
    其中非末块必须恰好 `1 MiB`，末块置 `last = 1`，客户端解密时逐片核验长度、序号与末块标记，彻底防御分块截断、删片、乱序或跨邮件拼接。
  - 入站边缘计算的 TLS/PQ 传输状态、`dmarc_pass`、`author_pass`、`mail_from`、`rcpt_tos` 与 `Return-Path` / `Received` 追踪头编码为 JSON，以 `meta_key`（零 nonce，单次使用）及 AAD `"dmsg/email-meta/v2" || ... || generation_be64` 密封为 `sealed_meta`，与正文绑定在同一收件人、邮件 ID 与密钥代次上。

## 5. 邮箱地址体系与防劫持机制

基于 `dmsg_protocol::handle`（合法 Handle 为 1–19 字符 `[a-z0-9_]` 且无前导 `_`）与 20 字符 Xid `AccountId`，dMsg 将邮箱地址划分为五类正交命名空间，彻底避免命名冲突与转移劫持：

| 地址类型 | 格式示例 | 命名与归属权威 | 外部 SMTP 边界与防劫持设计 |
| --- | --- | --- | --- |
| 1. 主 Handle 邮箱 | `alice@dmsg.net` | 链上 `dmsg_handle` 认证记录 | **无状态硬规则 `HandleRecord.version == 1`**：仅未曾转移的 Handle 可用于外部 SMTP 收发；一旦转移（`version >= 2`），外部入站与外发自动永久停用 |
| 2. Plus 子地址 | `alice+github@dmsg.net` | RFC 5233 `+` 扩展，归属主 Handle | 继承主 Handle 的 `HandleRecord.version == 1` 校验 |
| 3. 永久隐私别名 | `moss-9k4x@dmsg.net`、`p.7k2x9m4@dmsg.net` | 7–32 字符 `[a-z0-9._-]`，**强制包含 `-` 或 `.`**（与 Handle 100% 正交） | 仅用于外部 SMTP，不进入站内目录解析；外发自动剥离发件人显示名以防泄露主身份；支持 `create / pause / resume / destroy`，销毁后永久墓碑永不回收 |
| 4. 稳定账户 ID | `<20字符AccountId>` | 12 字节 Xid 不可变主锚点 | 仅用于站内通信；因 Xid 可枚举，默认永久关闭外部 SMTP 入站 |
| 5. 自定义域名（BYOD） | `you@yourdomain.com`、`alice@acme.com` | 用户自有 DNS（`claim / verify / update / unbind`）+ 多账号前缀委托（`DomainRoutingManifest`） | 经 DNS TXT 所有权与 DKIM 校验激活；支持单域 Catch-All 入站、显式发件前缀，以及通过域名所有者 `root_administrator` 混合双签 `DomainRoutingManifest`（Tag 98 `COSE_Sign`，`application/vnd.dmsg.email-domain-manifest+cose;v=1`）将不同前缀委托给其他 dMsg 账号（两步确认：`assign` 后待成员显式 `accept` 方激活，成员可随时 `decline`/`leave`，所有者可单方 `revoke`；前缀禁止含 `+` 以保障 `+tag` 子地址无歧义）；周期性复检 DNS，记录失效即停发；解绑后释放不留墓碑，历史加密邮件仍留在原收件账户 |

**关键防劫持与反滥用机制**：

1. **`HandleRecord.version == 1` 无状态防转移劫持**：链上注册和历史名称认领固定写入 `version = 1`，唯有 Handle 转移会将 `version` 递增至 `>= 2`，且 `version` 包含在 `dmsg_handle` 的 ICP 子网认证叶中。外部入站路由、外发 `From` 校验和 Plus 子地址只需断言 `record.version == 1`——Handle 一旦易手，无需任何链下墓碑同步即可同步永久阻断外部重置密码劫持，而站内 `@handle` 继续随链上最新权属解析，并由老联系人客户端触发 `pinned_handle` 强告警。
2. **系统与品牌保留名拦截**：`dmsg_protocol::handle` 内置 `RESERVED_SYSTEM_HANDLES`（涵盖 `postmaster`、`abuse`、`security`、`hostmaster`、`admin`、`support`、`noreply`、`dmarc`、`tlsrpt`、`wkd`、`openpgpkey` 等 RFC 2142 基础设施与高频仿冒名）以及 `RESERVED_BRAND_PREFIX = "dmsg"` 前缀拦截，防止新注册冒充系统邮箱。
3. **外部收信策略、TLS 策略与模糊拒收**：用户可按账户配置 `external_policy`（`external_off` / `external_screener` / `external_open`）与 `inbound_tls`（`any` / `tls` / `pq_tls`），以及降级时的存量外发地址自选（超额别名与自定义域名默认保持入站不断联、仅限制新增与超额主动外发）。RCPT 只处理已确定的地址、策略和额度拒收。有外部放行名单或使用开放策略时先预留至 25 MiB，接收 DATA 后按可见 From 及其认证结果（见 6.3 节）最终分类。这类收件人独占一个 SMTP 事务，因为 DATA 只有一个应答，无法告诉发件方一人拒收而另一人已收下。其余地址回 `452 4.5.3`，由发件服务器另起事务重试。容量暂满回 452，单封过大回 552。

## 6. 端到端加密联系人、筛查箱与防冒充

### 6.1 双层架构：加密通讯录 + 最小执行投影

dMsg 联系人采用“**端到端加密主真相源 + 最小运行投影**”双层设计（`src/dmsg_client/src/contacts.rs`）：

- **第 1 层：端到端加密通讯录（`kind = "contact"`，格式 `"dmsg-contact/1"`）**：
  - 每位联系人作为独立对象经 `VRK_g` 加密并跨设备同步（上限 `MAX_CONTACTS = 2,000`，支持冲突可见、墓碑删除与 `PQ Recovery Kit` 恢复）。
  - 包含私人备注名 `nickname`（全应用最高显示优先级，防止对方公开改名冒充）、展示名、分组（最多 32 个）、私人加密笔记（≤ 4 KiB）、关联 `dmsg` 账户锚点（不可变 `AccountId`、`pinned_handle`、`known_reset_generation`、`inbox_allow`、可选面对面扫码确认时间 `verified_at`）、最多 16 个外部邮箱条目（含 `trust_screener`、`auto_load_images` 与预留 `ExternalPgpPin`）以及最多 32 个自定义字段。
  - 原生支持 **vCard 4.0（RFC 6350）导出与 vCard 3.0/4.0 导入**（单文件上限 `MAX_VCARD_IMPORT_BYTES = 8 MiB`），导入时优先按 `X-DMSG-ACCOUNT`、其次按规范化外部邮箱去重合并，保留既有信任与拉黑状态。
- **第 2 层：最小服务端执行投影（`dmsg/inbox/projection/v1`）**：
  - 仅将路由与防骚扰所必需的最小规则集投影至邮箱服务：`allow_accounts`、`blocked_accounts`（上限 `MAX_UNIFIED_BLOCKS = 2,000`）、`blocked_external`（上限 `MAX_EXTERNAL_RULES = 1,000`）与 `allowed_external`（上限 1,000）。
  - 未配置白名单/黑名单规则的普通联系人、备注名、分组和笔记**绝不投影上云**。每次变更写入本机 LDK 加密重试任务并携带单调 `updated_at` 实现跨设备幂等收敛。

### 6.2 来源标记统一黑名单与链上防冒充强阻断

- **来源标记统一黑名单（`BlockSources`）**：每条站内拉黑记录维护三个来源位 `{ legacy_policy, unified_contact, mobile_safety }`，任一位为真即在邮件、筛查箱与频道中同步生效。旧客户端仅能修改 `legacy_policy` 来源位，无法意外覆盖新客户端或移动端写入的拉黑规则；新版“解除全局拉黑”原子清空全部来源位。
- **零疲劳、精准捕获控制权异动的强阻断告警（`ContactSafetyWarning`）**：
  - 日常撤设备或轮换 `EmailKey` 对联系人完全透明，不制造安全告警疲劳。
  - 唯有两类真正代表对端控制权异动的链上事件会在发信前由 `check_contact_safety` 强阻断，须用户显式确认（`confirm_safety_warnings`）方可继续：
    1. **`HandleTransferred`**：联系人绑定的 `pinned_handle` 在链上已指向另一个 `AccountId`；
    2. **`ContentRootReset`**：对端认证 `PqSnapshot.content_root_reset_generation` 高于本地记录的 `known_reset_generation`（表明对端执行了放弃历史的内容根重置）。

收件及已发送副本的永久删除分别进入各自的增量游标流。将已发送副本移至回收站再清空，或调用 `email/empty_sent`，会回收发件人自己的正文与附件；从归档或回收站移回的已发送副本回到已发送；其他设备同步后清理缓存，收件人独立副本继续可读。

### 6.3 筛查箱（Screener）与 DMARC 对齐硬约束

- **有界隔离缓冲池**：未经放行的陌生站内与外部来信进入独立的 **筛查箱**，默认保存 **14 天**（`SCREENER_TTL_MS`）到期自动清理，**在用户点击放行前不计入主邮箱存储配额**；用户可执行 `allow`（转入主收件箱并可选将发件人加入白名单）、`block`（拉黑并删除）或 `delete`。同一发件人在过去 24 小时最多保留一封新的未放行来信。拉黑优先采用已认证的可见发件人，其余采用信封发件人。回应丢失时客户端会再问一次中继来确认结果；要删除的邮件若已不在中继上，视为删除成功。
- **发件人必须经过认证**：入站边缘忽略上游自带的不可信 `Authentication-Results` 头，仅以自身现场验证的 `SPF / DKIM / DMARC` 结果为准。即便某外部邮箱已在 `allowed_external` 中，也**必须先认证可见发件人**才可跳过筛查箱直达主收件箱：DMARC 通过，或发件域没有发布 DMARC 记录，而通过验证的 DKIM 签名或 SPF 结果属于该域或其上级域（`author_pass`）。已发布的 DMARC 策略校验失败时，不适用后一种情况。其余邮件落入筛查箱并触发 `DmarcFailed` 告警。域名未发布 DMARC 时，各端单独说明。`PQMail/1` 不适用这个例外，固定公钥仍要求 `dmarc_pass`。
- **远程图片按联系人放行门禁**：即使为某外部联系人开启了 `auto_load_images`，客户端也仅在邮件位于 `inbox`/`archive`、可见发件人已认证、无任何伪造或钓鱼告警（`!has_phishing_warning()`）且发件地址/域名未被拉黑时才自动加载远程图片；筛查箱邮件始终拦截远程图片。

## 7. 多设备同步、客户端搜索与安全渲染

### 7.1 两级密文同步、可恢复已发送与旧私信兼容

1. **首台设备写回对称头索引（`EmailHeaderIndex`）**：首台解锁并解密来信的设备将主题、摘要、收发件人与安全等级封装为 `EmailHeaderIndex`，用当前内容根 `VRK_g` 加密（域 `"dmsg/email-header-index/1"`）写回云端索引流。其余设备按游标增量拉取对称解密即可快速渲染完整列表，无需重复执行 X-Wing 解封；同步时可直接解密内联正文，也可预取不超过 256 KiB 的上传正文。更大的上传正文在打开时下载解密。
2. **多设备与离线恢复可读的已发送（`SentMeta`）**：发件完成后，客户端将包含自用 `MEK`、完整 `bcc[]`、安全等级、`pq_effective`、不超过 16 KiB 的 `inline_ciphertext` 或 `upload_id` 及外部 `Message-ID` 的 `SentMeta` 用 `VRK_g` 加密（域 `"dmsg/email-sent-meta/1"`）上传，并配 LDK 加密重试任务，保证多设备与 `PQ Recovery Kit` 全量恢复后仍能打开全部已发正文、附件与私有 Bcc。
   - **持久发送**：每次发送都是一个发件箱任务。首个请求离开设备前，任务先加密保存已封好的信封和每个外部批次的请求 ID，重试时重复同一请求，不会投递两次。结果已知时 `email/send` 直接返回。请求可能已经发出却没有应答时返回 `pending: true`，任务留在发件箱，之后核对回执，或在 72 小时去重窗口内重复同一请求。明确拒绝时返回错误，草稿交还用户。期间收件人发布了新的邮件密钥，客户端就用新密钥重新封装 `MEK`。
   - **退信**：上传 `SentMeta` 时一并带上该副本的外部请求 ID。收件方邮件服务永久退回时，已发送流给出 `undelivered: [{request_id, recipient, at}]`，其中 `recipient` 为 `SHA-256("dmsg/outbound-recipient/1:" || request_id || ":" || 小写地址)`。客户端用自己的收件人列表匹配，结果写入 `summary.bounced`。服务端不为此保存明文地址。
3. **给自己发信的隔离存储**：发往本账户的邮件在本地缓存中自动分离为 `<email_id>`（收件副本）与 `sent:<email_id>`（已发送副本），防止标记已读或移入文件夹时相互冲突。
4. **旧版私信**以 `legacy_letter` 显示。收件（`inbox-letter:*`）可以标记已读或未读，也可以在收件箱与归档之间移动。归档保留现有联系策略。已发送记录（`inbox-job:outgoing:*`）保持只读，原正文未保存时标记 `legacy_body_unrecoverable = true`。

收件与已发送列表可因响应字节预算提前结束一页。若 `has_more` 为真或条数达到请求上限，以 `next_cursor` 继续请求。返回 `has_more: true` 的页面必须推进游标。客户端会跳过无法读取的记录，继续同步后面的记录。邮件读取代码更新后，客户端会重新读取受影响的流。若所需密钥仍在同步，游标会停留在原处等待密钥到达。

已下载的正文在桌面端最多保留 512 MiB 和 2,048 封，移动端最多 256 MiB 和 1,024 封。超出后，客户端先清理最早的、可以从中继重新下载的正文，打开时再下载。邮件头始终保留。用户可以关闭这项设置。

### 7.2 零明文落盘的本地加密搜索

所有本地缓存的邮件摘要（`email-item:<id>`）、正文（`email-body:<id>`）与联系人对象均经 `LocalDataKey`（LDK）加密后落盘，磁盘不存明文倒排索引。工作区解锁后，`SearchCache`（`src/dmsg_client/src/search/cache.rs`）在内存中构建轻量加权检索投影（权重：`subject` 100、`from` 92、`rcpt_to` 85、`to` 80、`snippet` 60）并返回高亮区间；一旦工作区锁定或切换账户，`SearchCache::clear()` 立即释放全部内存明文。

### 7.3 纯 Rust HTML 白名单净化与防钓鱼检测

- **纯 Rust RFC 5322 / MIME 处理（`src/dmsg_client/src/email/mime.rs`）**：使用 `mail-parser` 解析外部 MIME 邮件与附件。正文各段按顺序全部显示，附件之后的文字也会保留（对附件名剥离路径分隔符与控制字符并限长 180 字符），使用 `mail-builder` 构造外发 MIME（保证 `Bcc` 绝不泄露到 MIME 头）。`email/get` 在 `reply_to` 中给出回复对象：依次为 dMsg 发件人、`Reply-To` 头、可见发件人。SMTP 信封发件人常是退信邮箱，只作最后选择。
- **零 C 依赖 HTML 严格白名单净化（`mail_model::html::read_html`）与语义富文本渲染（`render_email_markdown`）**：
  - 写作端默认纯文本，可按封显式切换语义 Markdown 富文本（`ComposeEmailInput.body_format = "markdown"`）；纯 Rust 核心通过 `render_email_markdown` 将 Markdown 转换为严格落入上述 HTML 白名单的语义 HTML（无 `<style>`、无内联样式、无原始 HTML 注入、无自动远端图片），同时保留纯文本原文以生成 `multipart/alternative` 与 `dmsg-email/1` / `PQMail/1` 双体；
  - 彻底丢弃 `<script>`、`<style>`、`<iframe>`、`<object>`、`<embed>`、`<noscript>`、`<svg>`、`<math>`、`<template>`、`<head>` 及其内部内容；
  - 过滤用 `hidden`、内联 `display:none`、`visibility:hidden` 或零高度加裁剪显式隐藏的预览内容。表格的 `role="none"` 和 `role="presentation"` 统一保留为 `role="presentation"`，供阅读器区分排版和数据表格。其余结构属性包括 `colspan`、`rowspan`、`ol` 的数字 `start` 和 `title`。剥离所有 `on*` 事件属性、`style` 及 `javascript:`/`vbscript:`/`data:` URI。唯一例外是邮件自带的图片（`cid:`）：核心在净化之后以 `data:` 图片插入，同时仍列为附件。阅读器的内容策略允许 `data:` 图片，仍拦截远程图片；
  - 所有超链接强制附加 `rel="noopener noreferrer" target="_blank"`；所有允许渲染的图片强制附加 `loading="lazy" referrerpolicy="no-referrer"`；
  - 默认拦截一切远程 `http://`/`https://` 图片并统计 `blocked_remote_images`，由界面提示用户按需单次加载，防止外部追踪像素泄露阅读时间与真实 IP。
- 桌面阅读器将正文中的网页链接改写为当前沙箱文档内的片段标识。点击或键盘激活后，客户端只查找当前邮件的目标地址，显示实际域名和完整网址，用户确认后才交给系统浏览器。正文 iframe 禁用脚本，保持独立来源。
- iOS 和 Android 在阅读页直接展示净化后的排版，并保留全屏阅读入口。两端的网页视图禁用 JavaScript，共用随应用打包的样式来区分排版表格、数据表和链接。点击网页链接后，先展示实际域名和网址供确认。仅在用户允许本封邮件加载图片，或核心确认符合已保存的联系人规则时，才允许加载远程 HTTPS 图片。
- **头部伪造与 PQMail 完整性预警（`detect_spoof_warnings` 与 `open_pqmail_mime_message`）**：自动检测国际化域名 Punycode 仿冒（`PunycodeDomain`，`xn--`）、显示名内嵌与真实地址不一致的邮箱（`DisplayNameMismatch`）、`DMARC` 校验失败（`DmarcFailed`）、外层 SMTP `From` 与已签名 `PQMailManifest.from` 不一致（`OuterFromMismatch`），以及被中间收件人重加密转发的隐蔽转发迹象（`ResealedForwardDetected`）。
- **零网络客户端侧反钓鱼、BEC 仿冒检测、收件箱六分类与加密 CRDT 垃圾邮件学习（`mail_model`）**：
  - **纯 Rust、零 C 依赖、零正则回溯、零外联**：以阅读器实际显示的净化后正文为准检查文字和链接，样式无法让它们避开检查。净化器写出正文时同步记下这些文字和链接，不存在可以被骗过的第二套解析器；它也记下自己去掉的内容：口令表单、`<meta refresh>` 跳转和隐藏文字。网址按浏览器的方式解析（百分号编码、IDNA、IP 短格式）。经 Safe Links 等邮件系统改写的链接，按其中携带的原网址判断；
  - **确定性结构化风险引擎 + 密封边缘信誉 + 域名自洽免误伤**：对锚文本域名欺骗（`LinkTextMismatch`）、基于加密联系人与 `Sent` 历史建立的商业邮件诈骗（BEC）UTS-39 骨架/编辑距离形近域仿冒（`LookalikeCorrespondentDomain`）、高频品牌与系统保留名仿冒（`BrandImpersonation`）、内联凭据采集表单（`HtmlPasswordForm`）与无链接二维码身份验证器钓鱼（`QrCodeAuthLure`）、高危可执行/双扩展名附件及正文附带解压密码的加密压缩包（`RiskyExecutableAttachment`）、`dmsg-mx` 密封的新注册域名（`NewlyRegisteredDomain`）与 IP/URI 黑名单命中（`MxBlocklistHit`，见 `dmsg_protocol::email::inbound::InboundReputation`），以及隐私别名跨域名异常投递（`AliasUnexpectedDomain`）给出可解释的 `GuardReasonCode`，同时对 DMARC 通过且全链路链接均落入发件人自身注册域（含多段公共后缀表如 `co.uk`/`com.cn`/`co.jp`）的合法验证码、账单与电子发票豁免垃圾折叠。客户端还核对来信自称的身份：发件人用了联系人或往来对象的姓名，地址却不是对方的（`KnownNameOtherAddress`）；陌生人自称管理收件人的邮箱或域名（`PosesAsMailProvider`）；链接片段里带有收件人地址（`LinkCarriesReaderAddress`）。身份可疑的来信要求付款、礼品卡或更换收款账户时，再追加一条告警（`PaymentRequest`）。陌生来信用形近字符替换字母来躲避过滤，例如 `cIaim`、`0nly`、`1OO`，会给出告警并归入垃圾邮件分组（`DisguisedWord`）；`RemoteIp`、`groupId` 这类代码名称不算。陌生来信的链接指向 `storage.googleapis.com` 等网络文件存储里的网页，也按同样方式处理（`LinkStoredPage`）；文档和带签名的下载链接通常不算，HTML、SVG 等网页即使带签名也会检查。链接文字与目标域名不同，已验证的发件人可以通过点击统计服务中转普通链接。登录链接和受保护品牌首页的豁免要求发件人确实代表该域或品牌，公共邮箱用户不能代表邮箱服务商。已保存联系人和往来对象的来信通过身份验证后，不再做仿冒判定，链接和附件仍照常检查；
  - **新账户的用词判断与六类收件箱归类**（`SpamWording`、`MailCategory`）。客户端只对已取得正文的邮件使用内置 `DMG6` 双头权重表，融合一元词、相邻二元词与跨段落见证对哈希权重、首段与 24 词滑动窗口局部爆发池化以及 32 维无碰撞文档级结构校准权重，并同步产出 Gmail 风格的六类收件箱分类（`MMC3`：`primary` / `updates` / `purchases` / `promotions` / `social` / `forums`，均仅由公开与宽松许可证语料训练）。带退订或列表头的邮件，以及指向多个域的邮件，需同时通过普通和群发两项评分的较高门槛。无图片、无列表头且带链接、站外导流号或来自公共邮箱的邮件，在双头一致通过时使用直投门槛；`dmsg-mx` 密封的新注册域名（`< 14` 天）使用更低门槛且不享受事务免检。已验证的联系人和往来对象受保护。已验证且链接均指向发件域的事务邮件通常受保护，但在边缘信誉异常、命中高置信诈骗/灰产诱导簇、推广类顶级域群发或双头均超过自洽极端上限时仍会进入垃圾折叠。单凭用词只折叠，不触发钓鱼告警。
  - **加密同步收件箱分类偏好与发件人规则**（`kind = "mail_categories"`，格式 `"dmsg-mail-categories/1"`）。用户开启或按需关闭 5 个可选分类（`updates` / `purchases` / `promotions` / `social` / `forums`，关闭的分类透明折回 `primary` 而不丢弃 `raw_category`）、单封或批量手工调整分类（最多 512 条含墓碑）以及配置永久发件人规则（最多 256 条含墓碑，仅对通过发件人认证且无伪造/钓鱼告警的邮件生效），均通过 `VRK_g` 加密 CRDT 对象在多设备同步并支持离线暂存合并。三端默认显示收件箱「全部」视图并仅在出现非 `primary` 邮件或已配置规则时渐进展示分类栏，记住上次选择；Agent MCP 只读脱敏结果中的 `category` 字段同步反映用户生效分类。
  - **加密同步垃圾邮件学习记录**（`kind = "mail_guard"`，格式 `"mailmodel-state/1"`）。学习状态同步包上限为 64 KiB，保存加盐特征哈希与 1,024 条有界反馈日志。最近 256 条反馈保留撤销与显式覆盖，正文缓存清理后仍可撤销。同步时按邮件确定性合并反馈并投影重建计数。筛查箱放行和拉黑都会参与学习。新的反馈先存入本机的加密副本，下一次同步时合并成一个版本上传。标记过的地址或公司域名对后续来信立即生效，公共邮箱的域名不作为依据。用户反馈要积累至少五条垃圾和五条正常，才会只凭内容折叠陌生来信；此后反馈也优先于内置词表，放行过的发件人则立即优先。放行保留钓鱼告警，只有用户明确标记“非垃圾邮件”才解除告警。折叠疑似垃圾邮件不会删除邮件或改写已保存的 DMARC 结果。
  - **界面与 `PQMail-AI/1` Agent MCP 安全门禁**：当触发伪造或钓鱼告警时，三端界面停止仅展示外部发件人显示名、强制阻断联系人远程图片自动加载；`dmsg_pqmail_structured_parts` 与 `dmsg_pqmail_attachment_read` 对仍处 `screener` 或触发 `High` 钓鱼风险（未经用户显式标记 `not_spam`）的邮件直接拒绝披露（`FORBIDDEN`），且仅向已授权 Agent 暴露不含自然语言正文的脱敏枚举信号。
- **隔离的 `PQMail-AI/1` 渲染**：客户端以独立徽标标示 `delegated_agent` / `automated` 发件归属，将机器可读 `structured_parts` 放入明确标注为不可信的独立卡片，绝不将正文自然语言或 `intent_hint` 视作可执行权限。

### 7.4 跨平台单一 Rust 核心复用

桌面端、CLI 与 MCP 共用本地 Rust daemon（由 `pqmail_core` + `dmsg_client` 驱动），所有邮件与联系人网络 I/O 均不阻塞本地工作区状态读写；iOS 与 Android 通过 `dmsg_mobile`（UniFFI）直接调用同一份 `dmsg_client` 核心，保证四端的密码学验证、附件分流、`PQMail/1` Pin 与分组校验、HTML 净化及安全降级行为完全一致。

## 8. 当前实现范围与后续外部互通演进

下表明确区分当前公开源码已经落地的能力、按需保留的兼容层与外部标准化里程碑：

| 能力模块 | 实现状态 | 说明与边界 |
| --- | --- | --- |
| 开放标准 `PQMail/1`（草案 v0.5）、`PQMail-AI/1`、Profile B/C 与独立参考 CLI | **已实现（`src/pqmail_core`）** | 100% 厂商中立且 `wasm32` 洁净的核心库与可选独立 `pqmail` CLI；100% 通过 52 组可复算向量（`TV-01`–`TV-13`、Profile B 20 例、Profile C 19 例）及共用核心库的 CLI 与客户端双向集成测试（`pqmail_cleanroom_interop`）；中英文草案见 [`docs/protocol/`](protocol/) |
| 四端 `PQMail/1` 客户端 / UI / MCP 接入 | **已实现** | 账户级同步复合签名钥与 `rollover_chain`、90 天自动续期、中继代理目录发现与 Screener 隔离、Profile 0 `PQMail-Key` 策略、过期/冲突密钥处理与忘记公钥入口、隔离 Bcc、RFC 2387 分块附件、Desktop/iOS/Android 23 语种界面适配，以及 `dmsg_agent` MCP 最小权限隔离工具 |
| 站内 `dmsg-email/1` 后量子端到端加密与混合双签 | **已实现** | 含 `EmailKeyRecord`、Tag 98 `EmailKeyDescriptor`、`dmsg/email-sig/1`、受理证据历史复验与 `pqc-email-v1.json` 跨实现向量 |
| 统一 1 MiB 分块（≤ 25 MiB）与 25–100 MiB 自动加密云附件 | **已实现** | 覆盖 Rust 核心、Desktop、CLI、iOS 与 Android 全端 |
| 外部 SMTP 入站静态流式加密（`xwing-hkdfsha256-aes256gcm/1`）与外发管理 | **已实现** | 含 `HandleRecord.version == 1` 防劫持、隐私别名、BYOD 自定义域名、收信/TLS 策略与 HTML 净化 |
| 端到端加密联系人（`dmsg-contact/1`）、vCard 3.0/4.0 与统一黑名单 | **已实现** | 含双层最小投影、来源标记黑名单、链上防冒充强阻断与全应用选人器 |
| 筛查箱（Screener）、DMARC 硬约束、客户端反钓鱼（`mail_model`）与多设备加密同步/搜索 | **已实现** | 含 14 天隔离池、BEC 形近域与锚文本欺骗检测、域名自洽免误伤、`VRK_g` 同步 CRDT 在线垃圾折叠、`EmailHeaderIndex`、`SentMeta`、内存 `SearchCache` 与旧私信投影 |
| 外部 OpenPGP PQC 互通（RFC 9580 v6 + RFC 9980 + RFC 9788）与 WKD | **路线图（按需保留兼容层）** | 与 `PQMail/1` 并存保留 `EmailKeyDescriptorPayload.pgp_cert_digest`、`ExternalPgpPin` 与 `EmailSecurityTier::PgpE2ee` 槽位；客户端 OpenPGP 密钥生成、PGP/MIME 收发与第三方客户端互通测试按需推进 |
| 面向无加密外部收件人的带外口令保密网页外链 | **路线图** | 规划仅采用带外口令派生（依赖网页门户脚本完整性，且不提供无增益的同邮箱验证码模式） |
| 正式邮件附带链上共识时间戳（`dmsg-attestation/2`）与离线正文索引 | **路线图** | 日常邮件签名已与 `dmsg-attestation/2` 域隔离，后续可按需组合 |
| `PQMail/1` 正式 IANA 注册与独立第三方密码学审计 | **外部里程碑** | 媒体类型、COSE 参数/算法编号、`PQMail-Key`、`_pqmail` 与 `/.well-known/pqmail` 在 IANA 正式分配及第三方密码学审计完成前维持暂定草案编号 |

**验证边界说明**：本公开仓库的单元测试、确定性向量与共享核心的参考 CLI 互通测试覆盖了 `dmsg-email/1` 与 `PQMail/1` 协议编码、混合/复合双签与防剥离、密钥换代、入站分块加解密、隔离 Bcc 与分块附件、附件自动转云、联系人投影/vCard、HTML 净化、Agent MCP 权限隔离及客户端静态/单元测试；三端实机/模拟器图形界面视觉截图、iOS Xcode 模拟器测试运行、生产环境外部 SMTP 投递可达性与信誉风控、公网第三方 MX 实网互通以及第三方密码学审计均属于独立部署或外部验收范畴，不以本仓库本地单元测试代替。

## 9. 源码与验证入口

### 9.1 公开源码位置

| 层次 | 关键文件 |
| --- | --- |
| 厂商中立 `PQMail/1` 核心库与 CLI | [`src/pqmail_core/src/lib.rs`](../src/pqmail_core/src/lib.rs) · [`src/pqmail_core/src/bin/pqmail.rs`](../src/pqmail_core/src/bin/pqmail.rs) · [`src/pqmail_core/tests/conformance_vectors.rs`](../src/pqmail_core/tests/conformance_vectors.rs) |
| `PQMail/1` 开放标准与 52 组向量 | [`docs/protocol/pqmail-v1_zh.md`](protocol/pqmail-v1_zh.md) · [`docs/protocol/pqmail-ai-v1_zh.md`](protocol/pqmail-ai-v1_zh.md) · [`docs/protocol/pqmail-profile-b-v1_zh.md`](protocol/pqmail-profile-b-v1_zh.md) · [`docs/protocol/pqmail-profile-c-v1_zh.md`](protocol/pqmail-profile-c-v1_zh.md) · [`tests/vectors/pqmail-v1/`](../tests/vectors/pqmail-v1/) · [`scripts/verify-pqmail-vectors.mjs`](../scripts/verify-pqmail-vectors.mjs) |
| dMsg 协议层 | [`src/dmsg_protocol/src/email.rs`](../src/dmsg_protocol/src/email.rs) · [`src/dmsg_protocol/src/email/inbound.rs`](../src/dmsg_protocol/src/email/inbound.rs) · [`src/dmsg_protocol/src/handle.rs`](../src/dmsg_protocol/src/handle.rs) · [`src/dmsg_protocol/src/pqc.rs`](../src/dmsg_protocol/src/pqc.rs) |
| 确定性 `dmsg-email/1` 跨语言向量 | [`tests/vectors/client/pqc-email-v1.json`](../tests/vectors/client/pqc-email-v1.json) · [`tests/vectors/client/README.md`](../tests/vectors/client/README.md) |
| 客户端邮件核心、反钓鱼引擎与参考 CLI 互通测试 | [`mail_model`](https://github.com/ldclabs/mailmodel) · [`src/dmsg_client/src/email/guard.rs`](../src/dmsg_client/src/email/guard.rs) · [`src/dmsg_client/src/email/mod.rs`](../src/dmsg_client/src/email/mod.rs) · [`src/dmsg_client/src/email/pqmail.rs`](../src/dmsg_client/src/email/pqmail.rs) · [`src/dmsg_client/src/email/operations.rs`](../src/dmsg_client/src/email/operations.rs) · [`src/dmsg_client/src/email/maintenance.rs`](../src/dmsg_client/src/email/maintenance.rs) · [`src/dmsg_client/src/email/mime.rs`](../src/dmsg_client/src/email/mime.rs) · [`src/dmsg_client/tests/pqmail_cleanroom_interop.rs`](../src/dmsg_client/tests/pqmail_cleanroom_interop.rs) |
| 联系人、云附件、证据与搜索 | [`src/dmsg_client/src/contacts.rs`](../src/dmsg_client/src/contacts.rs) · [`src/dmsg_client/src/library/link.rs`](../src/dmsg_client/src/library/link.rs) · [`src/dmsg_client/src/evidence.rs`](../src/dmsg_client/src/evidence.rs) · [`src/dmsg_client/src/search/cache.rs`](../src/dmsg_client/src/search/cache.rs) |
| Agent MCP、CLI 与移动端绑定 | [`src/dmsg_agent/src/pqmail_ai.rs`](../src/dmsg_agent/src/pqmail_ai.rs) · [`src/dmsg_cli/src/email_methods.rs`](../src/dmsg_cli/src/email_methods.rs) · [`src/dmsg_cli/src/contacts_methods.rs`](../src/dmsg_cli/src/contacts_methods.rs) · [`src/dmsg_mobile/src/email.rs`](../src/dmsg_mobile/src/email.rs) · [`src/dmsg_mobile/src/contacts.rs`](../src/dmsg_mobile/src/contacts.rs) |
| 桌面、iOS 与 Android 界面 | [`src/dmsg_desktop/src/renderer/views/Email.svelte`](../src/dmsg_desktop/src/renderer/views/Email.svelte) · [`src/dmsg_desktop/src/renderer/views/email/ComposeEmail.svelte`](../src/dmsg_desktop/src/renderer/views/email/ComposeEmail.svelte) · [`src/dmsg_desktop/src/renderer/views/Contacts.svelte`](../src/dmsg_desktop/src/renderer/views/Contacts.svelte) · [`src/dmsg_ios/Features/EmailView.swift`](../src/dmsg_ios/Features/EmailView.swift) · [`src/dmsg_ios/Features/ContactsView.swift`](../src/dmsg_ios/Features/ContactsView.swift) · [`src/dmsg_android/app/src/main/java/net/dmsg/android/ui/EmailScreen.kt`](../src/dmsg_android/app/src/main/java/net/dmsg/android/ui/EmailScreen.kt) · [`src/dmsg_android/app/src/main/java/net/dmsg/android/ui/ContactsScreen.kt`](../src/dmsg_android/app/src/main/java/net/dmsg/android/ui/ContactsScreen.kt) |

### 9.2 本地可复现验证命令

具备 Rust 与 Node.js 工具链的开发者可在仓库根目录直接复验协议向量、密码学不变式与客户端互通行为（本地运行优化态 Rust 测试请使用 `--profile mobile` 而非 `--release`，避免工作区全量 LTO 导致内存与交换空间暴涨）：

```bash
# 验证 PQMail/1 v0.5 全量 52 组可复算向量（核心 13 组 + Profile B 20 例 + Profile C 19 例）
node scripts/verify-pqmail-vectors.mjs && \
  node scripts/verify-pqmail-vectors.mjs --profile-b && \
  node scripts/verify-pqmail-vectors.mjs --profile-c

# 验证厂商中立核心库 pqmail_core 与可选独立 CLI 全量向量测试
cargo test --profile mobile -p pqmail_core --all-features

# 验证 EmailKeyDescriptor、dmsg/email-sig/1 与 pqc-email-v1.json
cargo test --profile mobile -p dmsg_protocol email

# 验证客户端邮件核心、PQMail/1 往返、参考 CLI 双向互通、加密联系人与 Agent MCP 隔离
cargo test --profile mobile -p dmsg_client email
cargo test --profile mobile -p dmsg_client --features testing --test pqmail_cleanroom_interop
bash scripts/dmsg/test-pqmail-rollback.sh
cargo test --profile mobile -p dmsg_client contacts
cargo test --profile mobile -p dmsg_agent
```
