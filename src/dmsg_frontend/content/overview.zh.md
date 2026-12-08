# dMsg 端密 — 后量子端到端加密的私密工作台

dMsg 端密是一款面向个人、专业团队与 AI 协作的后量子端到端加密私密工作台：密码、密钥、文件与邮件始终在你授权的设备间后量子端到端加密保存，站内邮件、PQMail/1 互通邮件与免注册文件链接只传递独立的后量子密文副本（普通外部 SMTP 邮件如实标明保护级别）。系统采用混合 X-Wing（ML-KEM-768 + X25519）加密与混合 Ed25519 + ML-DSA-65 签名，公钥与设备权限由运行在 Internet Computer（ICP）主网的容器认证核验（唯一控制者为 ICPanda SNS Root `d7wvo-iiaaa-aaaaq-aacsq-cai`），支持 `@dmsg.net` 与自定义域名互联网邮件、浏览器免注册收发文件，并通过本机 MCP 为 AI 助手提供密码遮蔽与逐次人工审批。

[English](https://dmsg.net/_/about.html) · [最新发布与校验值](https://github.com/ldclabs/ic-panda/releases/latest) · [公开源码](https://github.com/ldclabs/ic-panda) · [智能体阅读索引](https://dmsg.net/llms.txt)

## 核心要点

- **产品定位：** 后量子端到端加密的保险库、本地文件库、加密邮件与通讯录，支持限时文件与保险库条目快照分享、免注册文件收集、面对面加密近场分享、加密频道与按权限接入的 AI Agent。
- **品牌与商店名：** 中文正式名 `端密`（联合标识 `dMsg 端密`），英文名 `dMsg`，App Store 现网名 `dMsg - Private Workspace`，Google Play 现网名 `dMsg - Private Workspace` / `dMsg 端密 - 私密加密工作区`。
- **支持平台：** iPhone 与 iPad（App Store）、Android（Google Play）、Apple Silicon Mac、Windows x64，命令行另支持 Linux（`x86_64` 与 `arm64`）。
- **套餐价格：** <!-- prices -->
- **后量子密码底座：** 全链路采用混合 X-Wing（ML-KEM-768 + X25519）+ AES-256-GCM 与混合 Ed25519 + ML-DSA-65 双签，并支持离线后量子恢复纸卡（`DMSG-PQK1`）。
- **后量子邮件与 ICP 认证 PKI：** dMsg 联系人间邮件自动对照 ICP 认证快照核验收件人公钥，无需手对 PGP 指纹并防范邮局静默换钥 MITM；撤设备自动轮换 `EmailKey`；25 MiB 站内独立持有，25–100 MiB 自动转为签名加密云附件。外部邮件（`@dmsg.net`、隐私别名与自定义域名 BYOD）支持开放标准 `PQMail/1` 跨域名后量子端到端加密（优先探测 `pqmail.<domain>` 目录并兼容根域回退、支持 DKIM 覆盖的 `PQMail-Key` 零门槛引导与防降级冲突阻断）；普通外部 SMTP 邮件如实标明最弱一环保护级别，陌生人进入不占主配额的 14 天隔离筛查箱，入库前即以你的 X-Wing 公钥流式加密。
- **外部收发免注册：** 接收方在浏览器中即可解密预览或下载分享文件、查看保险库快照；客户通过文件收集链接上传资料同样免注册、免安装。
- **AI 代理与本机审批：** 通过本机 MCP 接入，使用独立 `Agent ID` 与最小权限范围；密码与 OTP 全程遮蔽，正式签名与受支持的本机凭据代用须经人工审批。智能体 `Agent Mail` 与人类个人邮箱严格隔离。
- **链上公开治理：** 账户、设备与 PKI 规则运行在 Internet Computer（ICP）主网容器，升级须经 ICPanda DAO 公开提案表决。
- **开发主体：** ICPanda DAO。客户端、协议与后量子测试向量、链上容器代码全部开源公开。

## 核心能力

### 私密工作台与多端同步

在同一个后量子加密工作台保管密码、一次性验证码（TOTP）、API 令牌、SSH 密钥、私人笔记与本地文件。使用通行密钥（Passkey）或 Internet Identity 登录后，新设备须由已有授权设备扫码或粘贴配对请求、核对设备 ID 后批准——仅凭登录账号无法获得解密权。保险库条目、加密通讯录（支持 vCard 4.0 导入导出）与邮件索引以密文在已授权设备间同步并保留冲突副本，并支持导出独立口令加密的 `.dmsgvault` 便携备份。本地文件默认留在本机，仅在你主动指定时上传加密云备份。依托 Secure Enclave（Apple OS 26+ 支持混合后量子）、Android Keystore 或 TPM 2.0 与 Windows Hello 快速解锁；静置超时自动锁定清除内存明文，隐藏字段须主动点击显示，复制的秘密自动清理剪贴板。

### 后量子加密邮件与受控收发

- **站内原生后量子邮件（`dmsg-email/1`）：** 客户端直接对照 ICP 子网认证状态核验收件人 X-Wing 公钥，免除手动比对 PGP 指纹并堵住邮件服务商静默换钥的 MITM 风险。每封站内邮件携带设备级 `Ed25519 + ML-DSA-65` 混合双签与 ICP 受理证据，撤销任一丢失设备即自动轮换 `EmailKey`；收件人独立持有加密副本（上限 25 MiB），25–100 MiB 大附件自动转为限时签名加密云附件。
- **外部邮件（`PQMail/1` 与 SMTP）：** 支持 `@dmsg.net`、永久隐私别名与自定义域名（BYOD）收发外部邮件。对端使用兼容 `PQMail/1` 开放标准的客户端时，可经标准 RFC 1847/2387 MIME 自动实现跨域名后量子端到端加密（X-Wing + 混合双签、孤立密送副本、隐私别名默认关闭可关联 `PQMail-Key` 头、优先经 `pqmail.<domain>` 目录发现并兼容根域回退；公钥过期或冲突绝不静默降级）。Handle 转移后自动永久停用外部 SMTP 与目录公钥（`HandleRecord.version == 1`）防劫持；无 `PQMail/1` 公钥的普通外部邮件走标准 SMTP，陌生来信进入不占主存储配额的 14 天隔离筛查箱，入库前以你的 X-Wing 公钥流式加密，界面按单封最弱一环诚实标明已验证 / TOFU / 普通传输，绝不将普通 SMTP 包装为端到端加密。
- **免注册收集、限时分享、近场直传与加密频道：** 生成有效期最长 90 天的单向后量子加密上传链接（Plus 及以上），客户浏览器直接加密上传且链接外泄亦不可回读；为文件或选定保险库条目快照设置有效期、领取次数、可选口令与随时撤销；面对面时支持端到端加密近场分享（Nearby Share）；持续协作可使用受邀后量子加密频道，频道成员绝不会获得个人保险库或邮件访问权。

详见[后量子加密邮件技术架构](https://dmsg.net/_/docs/email.md)、[PQMail/1 开放加密邮件规范](https://dmsg.net/_/docs/pqmail.md)、[加密存储与分享协议](https://dmsg.net/_/docs/cloud.md)与[近场分享规范](https://dmsg.net/_/docs/nearby.md)。

### 通过 MCP 为 AI 划定权限与本机审批

通过 `dmsg mcp` 接入兼容的 AI 客户端。每个 Agent 使用独立 `Agent ID`，仅能在你授予的标签、文件夹与频道范围内读写。`dmsg_vault_read` 始终遮蔽密码与 OTP 字段。你批准对指定仓库的 `issue.create` 请求后，dMsg 通过 HTTPS 将令牌发送给 GitHub，智能体无法取得令牌。桌面审批窗口默认聚焦「拒绝」，「批准」按钮设 1.2 秒确认延迟（高风险操作需长按 1 秒），减少误触。Agent 亦可通过开放 [Agent Protocols](https://github.com/ldclabs/agent-protocols) 参与加密 `Agent Mail`、带签名 `Agent Discourse` 与附来源 `Agent Knowledge`，与人类个人邮箱严格隔离。

### 跨应用签署与独立验证

第三方网页经 `connect.dmsg.net` 桥接页将密封请求发往你的授权设备，无需安装浏览器扩展。导出的经典或混合后量子（`Ed25519 + ML-DSA-65`）COSE 签名证据包可在[本地签名验证器](https://dmsg.net/_/verify)中核验，原文件留在本机不上传。团队多签钱包按多签阈值与等待期规则管理共同资产；Agent 可协助准备提案，不能替代成员批准。

## 内容后量子端到端加密，规则链上公开可查

后量子端到端加密保护长期归档的私密内容；另一个同样关键的问题是，决定哪些设备与公钥可信的规则由谁控制与升级。

- **全链路混合后量子加密：** 内容根、文件、浏览器文件收集、加密频道、通讯录与站内邮件均在已授权设备上采用混合 X-Wing（ML-KEM-768 + X25519）与 AES-256-GCM 加密后上传，云端仅保存并投递密文。详见[加密设计与实现边界](https://dmsg.net/_/docs/encryption.md)。
- **ICP 认证设备与 PKI 权威：** 账户记录、授权设备公钥、后量子承诺与邮件公钥信任锚运行在 ICP 主网容器，客户端核验认证快照，仅篡改云端数据库无法伪造新设备准入或对发件人悄悄换钥。
- **公开 SNS 升级提案：** 升级核心控制容器须经 ICPanda DAO 的 Service Nervous System（SNS）公开提案与投票。各核心控制容器（含托管 `dmsg.net` 的容器）的唯一 controller 均为 ICPanda SNS Root（`d7wvo-iiaaa-aaaaq-aacsq-cai`）。

任何人都可在 [ICPanda SNS 仪表板](https://dashboard.internetcomputer.org/sns/d7wvo-iiaaa-aaaaq-aacsq-cai) 与具体容器页面（如[账户容器](https://dashboard.internetcomputer.org/canister/wqqa6-3aaaa-aaaaj-qsjvq-cai)）自行核验控制者、历史升级与投票权分布。

四条信任边界同样公开说明：加密不隐藏运行元数据（大小、时间、设备信息、协议要求的公开记录及外部 SMTP 路由头）；链上治理本身是受信方；各平台客户端发行与云端密文投递不在链上投票内；撤销会阻止新的访问（撤销设备还会轮换后续密钥），但无法抹去对方已保存的副本或外部 AI 已读取的内容。详见[技术架构与信任边界](https://dmsg.net/_/docs/architecture.md)。

## 安装与开始使用

dMsg 端密已上架 App Store（需 iOS 18 / iPadOS 18 或更高版本）与 Google Play（需 Android 12 或更高版本）。桌面安装包支持 macOS Apple Silicon 与 Windows x64（Windows 验证覆盖少于 macOS）。命令行另支持 Linux `x86_64` 与 `arm64`。

- [在 App Store 下载 dMsg 端密](https://apps.apple.com/app/id6827050680)
- [在 Google Play 下载 dMsg 端密](https://play.google.com/store/apps/details?id=net.dmsg.android)
- [下载 Mac 版](https://github.com/ldclabs/ic-panda/releases/latest/download/dMsg-mac-arm64.dmg)
- [下载 Windows 版](https://github.com/ldclabs/ic-panda/releases/latest/download/dMsg-win-x64.exe)
- [查看全部发行包、CLI 与 SHA-256 校验值](https://github.com/ldclabs/ic-panda/releases/latest)

使用 Homebrew 安装：

```sh
brew install --cask ldclabs/tap/dmsg-desktop
brew install ldclabs/tap/dmsg
```

安装并创建后量子工作区后，先存入第一条密码、密钥或邮件联系人，再扫码授权第二台设备或妥善离线保存后量子恢复纸卡（`DMSG-PQK1`）。详见 [CLI 参考](https://dmsg.net/_/docs/cli.md)。

## 外部智能体如何接入

外部智能体无需登录、凭据或 JavaScript 即可阅读本站及公开文档，阅读行为不授予任何用户的工作区访问权。

需要调用工具时，由账户持有人创建 Agent ID、授予最小权限，并向 MCP 客户端提供该 Agent 的凭据。MCP 服务配置命令为 `dmsg`、参数 `mcp`，通过环境变量 `DMSG_AGENT_TOKEN` 传入凭据。凭据应保存在客户端受保护配置中，勿写入提示词或公开文档。每次 MCP 会话仅以该 Agent ID 身份行动。

请以已安装版本的 `tools/list` 为准获取准确工具与 schema。工具涵盖 Agent Protocols 及获准的工作区操作；保险库读取始终遮蔽隐藏字段与 OTP，受支持的凭据代用策略（`secret.use`）仅在人工批准后由本机执行。你允许外部 AI 客户端读取的明文同样受其数据处理政策约束。

- [连接器、工具与权限](https://dmsg.net/_/docs/agents.md)
- [MCP 配置与命令](https://dmsg.net/_/docs/cli.md)
- [PrincipalDocument 与 Agent Delegation](https://dmsg.net/_/docs/agent-protocol.md)
- [受控凭据使用](https://dmsg.net/_/docs/secrets.md)

## 网站集成

`dmsg-sdk` 经 `dmsg-connect/1` 提供身份认证、文档签名、受限应用动作与结账能力。桥接页用浏览器中的配对密钥签名转述来源（`MessageEvent.origin`），并将密封请求交给用户的授权设备。审批和正式签署由授权设备完成，桥接页无法读取保险库。应用应保留原 operation ID，结果未知时先对账避免重复提交。

入口：[SDK 指南](https://dmsg.net/_/docs/sdk.md)、[连接协议](https://dmsg.net/_/docs/connect.md)、[集成合同](https://dmsg.net/_/docs/integration.md)。

## 隐私、恢复与信任边界

加密保护内容正文，不隐藏全部运行元数据（大小、时间、设备信息、协议要求的公开身份与委托记录及外部 SMTP 路由头）。日常消息、邮件与文件分块不存储在链上。

云端可用性、客户端更新分发、恢复服务与外部 AI 客户端均具有各自独立的信任边界。撤销链接、设备或 Agent 权限会阻止新授权（撤销设备还会轮换后续密钥），无法删除已保存的文件副本、截图或已获知的明文。公开源码不代表生产运行环境已由第三方逐项复现。[安全审查报告](https://github.com/ldclabs/ic-panda/blob/main/DMSG_SECURITY_AUDIT_REPORT.md)记录了审查范围、发现与修复情况。

**提前为设备丢失做好准备。** 建议授权第二台设备、打印或离线妥善保存后量子恢复纸卡（`DMSG-PQK1`，用于离线非对称恢复内容根，不依赖云端或 vetKD）、按需导出独立口令加密的 `.dmsgvault` 条目备份，并在仍可解锁时核对链上恢复设置。**新账户默认关闭链上恢复**，须事先在已解锁的管理员设备上主动开启。开启后，全设备丢失时可凭已绑定的登录身份（Internet Identity 或通行密钥）发起恢复，经过 1–7 天等待期（默认 3 天），期间任一仍有效的授权设备可提出异议取消。登录凭据本身不等于内容解密权；恢复也不能找回从未上传备份的纯本机文件。详见[账户与恢复合同](https://dmsg.net/_/docs/account.md)。

## 套餐与配额

Free、Plus、Pro、Max 享有相同的后量子端到端加密与审批安全架构，差异体现在加密云存储、活跃设备数、托管智能体 ID 名额、隐私邮件别名与自定义域名（BYOD）、陌生来信筛查缓冲池、活跃频道、月度正式签名及文件收集权益。开始使用个人私密工作台无需购买 handle 或 PANDA。

<!-- membership -->

以上与交互首页共用同一份注明核对日期的公开数据。结账前请在客户端内确认实时价格、外部邮件外发配额、可用支付方式与续期条款。全档均包含站内后量子端到端加密邮件（单封原生上限 25 MiB，25–100 MiB 附件自动转为限时加密云附件），陌生来信筛查缓冲池不占用主云存储配额。Free 档位的 1 个隐私别名与 1 个自定义域名仅支持外部收信，付费档位支持外部主动外发。当前桌面端支持 ckUSDC 或 ckUSDT 付款、符合条件的 PANDA 神经元抵扣年度会员，以及在 [/_/redeem](https://dmsg.net/_/redeem) 核对的固定时长兑换码（到期不会自动扣费）。托管智能体 ID 名额在同一账户的已授权设备间共享；多签钱包激活单独收费。频道额度适用于你创建或赞助的频道；普通设备签名不消耗月度正式签名配额。云端备份单文件上限适用于主动云备份与文件收集上传（按发起人有效套餐计算），普通文件分享与频道附件各有独立的 100 MiB 单文件上限。详见[商业合同](https://dmsg.net/_/docs/commerce.md)。

## 常见问题

### 我可以只作为单人用户使用 dMsg 端密吗？

可以。你可以将端密单纯作为个人的后量子加密保险库、本地文件库、加密邮件箱与通讯录使用，无需注册名称（handle）、组建团队或接入 AI 助手。

### 哪些数据跨设备同步，哪些留在当前设备？

加密保险库条目、通讯录与邮件索引会在你明确批准解锁工作区的设备间自动同步；仅凭登录不会获得解密权，须经已有授权设备批准或完成事先启用的恢复流程。本地文件库中的文件默认只保存在当前设备，仅在你主动创建加密云备份或分享副本时才会上传。

### dMsg 后量子邮件与传统加密邮箱有何核心区别？

传统加密邮箱通常由邮件服务商托管收件人公钥库，难以在不信任服务商的前提下兼顾无感查公钥与防静默换钥。dMsg 站内邮件直接对照 ICP 认证状态核验收件人公钥，外部邮件支持开放标准 `PQMail/1` 跨域名后量子端到端加密（`pqmail.<domain>` 目录优先发现、DKIM 覆盖冷启动头与冲突强阻断），撤销丢失设备时自动轮换 `EmailKey`，Handle 易手时自动永久停用外部 SMTP 与目录公钥防劫持，并将 25–100 MiB 大附件自动转为签名加密云附件。

### 对方没有端密账号，可以收发文件或邮件吗？

可以。接收方无需端密账号即可在浏览器打开分享文件或保险库条目快照，或通过单向文件收集链接上传文件（Plus 及以上）。外部邮箱用户也可与你的 `@dmsg.net`、隐私别名或自定义域名正常互通互联网邮件。发件人取得收件人的有效公钥后，兼容客户端就能用 `PQMail/1` 加密邮件。使用隐私别名发送加密邮件需要主动开启此选项。dMsg 用户之间的邮件自动使用原生后量子端到端加密。只有加入加密频道才需要端密账户。

### 后量子端到端加密保护哪些范围？哪些信息仍然可见？

混合 X-Wing（ML-KEM-768 + X25519）+ AES-256-GCM 与混合 Ed25519 + ML-DSA-65 双签保护授权端点之间的保险库条目、本地与云端备份文件、浏览器文件收集、分享快照、私密频道、加密通讯录、站内原生邮件以及经 `PQMail/1` 加密的外部邮件。加密不隐藏运行元数据（密文大小、时间戳、设备与网络连接信息、协议要求的公开记录及外部 SMTP 路由头），且当前协议不提供 MLS 或 Double Ratchet。

### 接入的 AI Agent 能访问什么？令牌会暴露给 AI 吗？

通过 `dmsg mcp` 接入的 AI 客户端使用独立 `Agent ID`，仅能在你授予的标签、文件夹与频道范围内读写。`dmsg_vault_read` 始终遮蔽密码与 OTP 字段。你批准对指定仓库的 `issue.create` 请求后，dMsg 通过 HTTPS 将令牌发送给 GitHub，智能体无法取得令牌。智能体 `Agent Mail` 与人类个人邮箱严格隔离；你允许外部 AI 客户端读取的明文内容同时受其自身数据政策影响。

### 如果所有已授权设备都丢失了怎么办？

请务必在仍有已解锁设备时做好准备：授权第二台设备、妥善离线保存后量子恢复纸卡（`DMSG-PQK1`）以便离线非对称恢复内容根、按需导出独立口令加密的 `.dmsgvault` 保险库条目备份，并核对链上恢复设置。新账户默认关闭链上恢复，必须事先在已解锁的管理员设备上主动启用。提前开启链上恢复且仍持有已绑定登录身份（Internet Identity 或通行密钥）时，可发起恢复并等待 1–7 天等待期（默认 3 天），期间任一仍有效设备均可一键取消。仅凭登录身份无法解开加密内容，恢复也无法找回从未上传备份的纯本机文件。

### 撤销设备、分享链接或 Agent 权限后会发生什么？

撤销具备解密权限的设备会自动触发内容根与 `EmailKey` 轮换，使已撤销设备无法解密后续保险库更新与新来信。撤销分享链接、文件收集链接或 Agent 权限会按协议规则停止新授权。撤销无法远程抹去他人或外部 AI 已保存的文件、截图或明文。

### 端密为什么使用 Internet Computer（ICP）？谁控制链上升级？

端密使用 ICP 容器承载可验证的账户与设备授权根、邮件与身份文档的认证公钥发现以及会员权益核算——私密消息、邮件正文与文件绝不上链。主网控制容器的唯一控制者为 ICPanda SNS Root（`d7wvo-iiaaa-aaaaq-aacsq-cai`），升级须经公开 DAO 提案与投票。链上治理本身属于受信边界，客户端发行与云端密文投递在该链上投票之外独立运作。

### 套餐支付、支持平台与永久删除账户如何运作？

结账前请在客户端内确认实时价格、外部邮件配额、可用支付方式与续期条款。当前桌面端支持 ckUSDC 或 ckUSDT 年付、符合条件的 PANDA 神经元抵扣年度会员，以及在 `/_/redeem` 核对的固定时长兑换码（到期不自动扣费）。现已提供 iPhone 与 iPad 版（App Store）、Android 版（Google Play）、macOS（Apple Silicon）与 Windows（x64）桌面端及 macOS / Windows / Linux 命令行工具。永久删除云端账户详见 [删除账户指南](https://dmsg.net/_/delete-account)。

## 公开文档与版本依据

本指南和链接的文档快照随公开仓库构建生成，描述产品和公开实现，不代表逐项核验过生产部署。构建日期不等于每份文档的审阅日期，参考文档保留各自的核对日期与限制。可在[构建清单](https://dmsg.net/_/knowledge.json)查看源码提交和内容哈希，在[发布页](https://github.com/ldclabs/ic-panda/releases/latest)查看已发布安装包。

- [技术架构与信任边界](https://dmsg.net/_/docs/architecture.md)
- [后量子加密设计与实现边界](https://dmsg.net/_/docs/encryption.md)
- [后量子端到端加密邮件技术架构](https://dmsg.net/_/docs/email.md)
- [PQMail/1 开放后量子加密邮件标准](https://dmsg.net/_/docs/pqmail.md)
- [PQMail-AI/1 结构化载荷与代理身份扩展](https://dmsg.net/_/docs/pqmail-ai.md)
- [公开协议索引与签名格式](https://dmsg.net/_/docs/protocols.md)
- [加密存储与分享](https://dmsg.net/_/docs/cloud.md)
- [面对面加密近场分享](https://dmsg.net/_/docs/nearby.md)
- [多签钱包合同](https://dmsg.net/_/docs/wallet.md)
- [隐私政策](https://dmsg.net/_/privacy)、[服务条款](https://dmsg.net/_/terms/v2.txt)、[删除账户](https://dmsg.net/_/delete-account)、[兑换码](https://dmsg.net/_/redeem)、[支持](https://dmsg.net/_/support)

交互首页中的演示使用样例数据。旧网页版用户应在桌面应用的「设置 › 旧版迁移」开始迁移，完成前保留旧浏览器数据。[旧版读取页](https://dmsg.net/legacy)是兼容入口，不是新版工作台。
