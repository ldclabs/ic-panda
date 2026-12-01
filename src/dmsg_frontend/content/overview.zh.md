# dMsg 端密 — 端到端加密的私密工作台

dMsg 端密是一款面向个人、专业团队与 AI 代理的端到端加密私密工作台：在已授权设备间同步密码、密钥与笔记保险库，将本地加密文件库与主动云备份分开管理，支持对方浏览器免注册的限时文件与条目快照分享及文件收集（Plus 及以上），并通过本机 MCP 为 AI 助手提供隐藏字段遮蔽与逐次人工审批。账户与设备权限规则运行在 Internet Computer（ICP）主网容器上，唯一控制者为 ICPanda SNS Root（d7wvo-iiaaa-aaaaq-aacsq-cai），升级须经公开治理提案。

[English](https://dmsg.net/_/about.html) · [最新发布与校验值](https://github.com/ldclabs/ic-panda/releases/latest) · [公开源码](https://github.com/ldclabs/ic-panda) · [智能体阅读索引](https://dmsg.net/llms.txt)

## 核心要点

- **产品定位：** 端到端加密的保险库与本地文件库，支持限时文件与保险库条目快照分享、免注册文件收集、端到端加密频道与按权限接入的 AI Agent。
- **品牌与商店名：** 中文正式名 `端密`（联合标识 `dMsg 端密`），英文名 `dMsg`，App Store 现网名 `dMsg - Private Workspace`。
- **支持平台：** iPhone 与 iPad（App Store）、Apple Silicon Mac、Windows x64，命令行另支持 Linux（`x86_64` 与 `arm64`）。Android 处于内部测试中。
- **套餐价格：** <!-- prices -->
- **对方无需注册：** 接收方在浏览器中即可解密预览或下载分享文件、查看保险库快照；客户通过文件收集链接上传资料同样免注册、免安装。
- **AI 代理与本机审批：** 通过本机 MCP 接入，使用独立 `Agent ID` 与最小权限范围；密码与 OTP 全程遮蔽，正式签名与受支持的本机凭据代用须经人工审批。
- **链上公开治理：** 账户与设备授权运行在 Internet Computer（ICP）主网容器，升级须经 ICPanda DAO 公开提案表决。
- **开发主体：** ICPanda DAO。客户端、协议向量与链上容器代码开源公开。

## 核心能力

### 端侧加密保管密码、密钥与文件

在同一个加密工作台保管登录密码、一次性验证码（TOTP）、API 令牌、SSH 密钥、私人笔记与敏感文档。支持本机预览导入常见密码管理器数据、解锁后本地搜索，以及导出独立口令加密的 `.dmsgvault` 便携备份（覆盖普通条目与可选关联附件）。文件默认加密留在当前设备的文件库，不会全量自动上传。静置超时后自动锁定，隐藏字段须主动操作才会显示，复制的秘密会在短时间后从剪贴板清除。

### 扫码核验多端同步，降低邮件钓鱼风险

支持使用通行密钥（Passkey）或 Internet Identity 登录；新设备加入时，可在已有授权设备上扫码或粘贴配对请求，核对设备 ID 与权限后批准，仅完成登录无法获得解密权。保险库条目以密文在已授权设备间增量同步，并发编辑保留可见冲突副本而非静默覆盖。主动创建云备份的重要文件，可在其他已授权设备上按需下载并校验完整性。

### 免注册收集与受控分享

- **收集：** 为客户或合作方生成单向加密上传链接（最长 90 天）。对方在浏览器直接加密上传，无需注册端密账号；即使链接外泄也无法读取已提交内容。文件收集需 Plus 及以上套餐。
- **入库：** 在已授权设备上查看收到记录，主动确认后再解密存入本地加密文件库。
- **交付：** 为单个文件或选定保险库条目快照生成限时、限次、可选口令且随时可撤销的加密链接，或在受邀端到端加密频道内持续协作。加入频道绝不会获得个人保险库访问权。

支持按需发布经链上目录认证的公开资料页供合作方核对身份，并自主配置陌生来信策略（所有人、仅限联系人或关闭陌生来信）。

### 通过 MCP 为 AI 划定权限与本机审批

通过 `dmsg mcp` 接入兼容的 AI 客户端。每个 Agent 使用独立 `Agent ID`，仅能在你授予的标签、文件夹与频道范围内读写。`dmsg_vault_read` 始终遮蔽密码与 OTP 字段。你批准对指定仓库的 `issue.create` 请求后，dMsg 通过 HTTPS 将令牌发送给 GitHub。智能体无法取得令牌。桌面审批窗口默认聚焦「拒绝」，「批准」按钮设 1.2 秒确认延迟（高风险操作需长按 1 秒），减少弹窗疲劳下的误触。Agent 亦可通过开放 [Agent Protocols](https://github.com/ldclabs/agent-protocols) 参与加密 `Agent Mail`、带签名 `Agent Discourse` 与附来源 `Agent Knowledge`，各协议公开边界清晰区分。

### 跨应用签署与独立验证

第三方网页经 `connect.dmsg.net` 桥接页将密封请求发往你的授权设备，无需安装浏览器扩展。导出的 COSE 签名证据包可在[本地签名验证器](https://dmsg.net/_/verify)中核验。浏览器会联网读取 ICP 配置，原文件留在本机。团队多签钱包按多签阈值与等待期规则管理共同资产；Agent 可协助准备提案，不能替代成员批准。

## 内容端到端加密，规则链上公开可查

端到端加密保护你的私密内容；另一个同样关键的问题是，决定哪些设备有权访问你账户的规则由谁控制与升级。

- **内容端侧加解密：** 保险库记录、文件分块、分享快照与私密频道消息在已授权设备上完成加解密，云端仅保存并投递密文。
- **ICP 认证设备权限：** 账户与设备授权根运行在 ICP 主网容器，客户端依据 ICP 认证快照核验状态，单靠篡改云端数据库无法伪造新设备授权。
- **公开 SNS 升级提案：** 升级核心控制容器须经 ICPanda DAO 的 Service Nervous System（SNS）公开提案与投票。2026-11-12 核对时，各核心控制容器（含托管 `dmsg.net` 的容器）的唯一 controller 均为 ICPanda SNS Root（`d7wvo-iiaaa-aaaaq-aacsq-cai`）。

任何人都可在 [ICPanda SNS 仪表板](https://dashboard.internetcomputer.org/sns/d7wvo-iiaaa-aaaaq-aacsq-cai) 与具体容器页面（如[账户容器](https://dashboard.internetcomputer.org/canister/wqqa6-3aaaa-aaaaj-qsjvq-cai)）自行核验控制者、历史升级与投票权分布。

四条信任边界同样公开说明：加密不隐藏运行元数据（大小、时间、设备信息及协议要求的公开记录）；链上治理本身是受信方；桌面/移动端客户端发行与 Cloudflare 密文投递不在链上投票内；撤销无法抹去对方已保存的副本或外部 AI 已读取的内容。详见[技术架构与信任边界](https://dmsg.net/_/docs/architecture.md)。

## 安装与开始使用

dMsg 端密已上架 App Store（需 iOS 18 / iPadOS 18 或更高版本）。桌面安装包支持 macOS Apple Silicon 与 Windows x64（Windows 验证覆盖少于 macOS）。命令行另支持 Linux `x86_64` 与 `arm64`。Android 处于内部测试中。

- [在 App Store 下载 dMsg 端密](https://apps.apple.com/app/id6827050680)
- [下载 Mac 版](https://github.com/ldclabs/ic-panda/releases/latest/download/dMsg-mac-arm64.dmg)
- [下载 Windows 版](https://github.com/ldclabs/ic-panda/releases/latest/download/dMsg-win-x64.exe)
- [查看全部发行包、CLI 与 SHA-256 校验值](https://github.com/ldclabs/ic-panda/releases/latest)

使用 Homebrew 安装：

```sh
brew install --cask ldclabs/tap/dmsg-desktop
brew install ldclabs/tap/dmsg
```

安装并创建加密工作区后，先存入第一条密码、密钥或文档，再扫码授权第二台设备并检查恢复设置。详见 [CLI 参考](https://dmsg.net/_/docs/cli.md)。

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

加密保护内容正文，不隐藏全部运行元数据（大小、时间、设备信息及协议要求的公开身份与委托记录）。日常消息与文件分块不存储在链上。

云端可用性、客户端更新分发、恢复服务与外部 AI 客户端均具有各自独立的信任边界。撤销链接或 Agent 权限仅阻止新的授权，无法删除已保存的文件副本、截图或已获知的明文。公开源码不代表生产运行环境已由第三方逐项复现。[安全审查报告](https://github.com/ldclabs/ic-panda/blob/main/DMSG_SECURITY_AUDIT_REPORT.md)记录了审查范围、发现与修复情况。

**提前为设备丢失做好准备。** 建议授权第二台设备、按需导出独立口令加密的 `.dmsgvault` 条目备份，并在仍可解锁时核对链上恢复设置。**新账户默认关闭链上恢复**，须事先在已解锁的管理员设备上主动开启。开启后，全设备丢失时可凭已绑定的登录身份（Internet Identity 或通行密钥）发起恢复，经过 1–7 天等待期（默认 3 天），期间任一仍有效的授权设备可提出异议取消。登录凭据本身不等于内容解密权；未开启恢复且全失授权设备时内容不可恢复，恢复也不能找回从未上传备份的纯本机文件。详见[账户与恢复合同](https://dmsg.net/_/docs/account.md)。

## 套餐与配额

Free、Plus、Pro、Max 享有相同的端到端加密与审批安全架构，差异体现在云存储空间、活跃设备数、托管智能体 ID 名额、活跃频道、月度正式签名及文件收集权益。开始使用个人私密工作台无需购买 handle 或 PANDA。

<!-- membership -->

以上与交互首页共用同一份注明核对日期的公开数据。结账前请在客户端内确认实时价格、可用支付方式与续期条款。当前桌面端支持 ckUSDC 或 ckUSDT 付款、符合条件的 PANDA 神经元抵扣年度会员，以及在 [/_/redeem](https://dmsg.net/_/redeem) 核对的固定时长兑换码（到期不会自动扣费）；不同平台与版本的可用购买路径可能不同。托管智能体 ID 名额在同一账户的已授权设备间共享；多签钱包激活单独收费。频道额度适用于你创建或赞助的频道；普通设备签名不消耗月度正式签名配额。云端备份单文件上限适用于主动云备份与文件收集上传（按发起人有效套餐计算），普通文件分享与频道附件各有独立的 100 MiB 单文件上限。详见[商业合同](https://dmsg.net/_/docs/commerce.md)。

## 常见问题

### 我可以只把自己当作单人用户使用 dMsg 端密吗？

可以。你可以将端密单纯作为个人的端到端加密保险库与本地加密文件库，用来保管密码、动态验证码、密钥、笔记和重要文件；无需注册名称（handle），也不必组建团队或接入 AI 助手。

### 哪些数据会自动跨设备同步，哪些留在当前设备？

加密保险库条目会在你明确批准具备解锁权限的设备间自动同步；新设备仅完成登录不会获得解密权，须经已有授权设备核对批准，或完成事先启用的恢复流程。本地文件库中的文件默认只保存在当前设备，仅在你主动点击创建加密云备份或分享副本时才会上传密文；已备份文件可在其他授权设备上按需下载。端密不会自动镜像整块本地文件库。

### 合作方或客户收发文件需要注册端密账号吗？

不需要。接收方打开文件分享链接或保险库条目快照链接时，直接在浏览器中即可解密查看或下载；客户通过文件收集链接向你提交资料时，同样在浏览器直接加密上传，免注册、免安装（创建文件收集链接需 Plus 及以上套餐）。只有加入持续沟通的加密频道才需要端密账户。

### 接入的 AI Agent 能访问什么？API 令牌会暴露给 AI 吗？

通过 dmsg mcp 接入的 AI 客户端使用独立 Agent ID，仅能在你授予的标签、文件夹与频道范围内读写。MCP 读取保险库时始终遮蔽密码与 OTP 字段。你批准对指定仓库的 issue.create 请求后，dMsg 通过 HTTPS 将令牌发送给 GitHub。智能体无法取得令牌。你允许外部 AI 客户端读取的明文内容，同时受该客户端自身数据政策影响。

### 端到端加密保护哪些范围？哪些信息仍然可见？

端到端加密保护授权端点之间的保险库条目、本地与云端备份文件内容及清单中的文件名、加密分享快照与私密频道消息正文。它不会隐藏全部运行元数据：密文大小、时间戳、设备与网络连接信息，以及协议规定公开的身份文档、名称和委托记录仍可能可见。

### 如果所有已授权设备都丢失了怎么办？

请务必在仍有已解锁设备时做好准备：添加第二台已授权设备、按需导出独立口令加密的 .dmsgvault 保险库条目备份，并检查链上恢复开关。新账户默认关闭链上恢复，必须事先在已解锁的管理员设备上主动启用。若已提前开启链上恢复且你仍持有已绑定的登录身份（Internet Identity 或通行密钥），可发起恢复并等待所设的 1–7 天等待期（默认 3 天）；等待期内任何仍有效的授权设备均可一键取消该恢复申请。若未预先开启链上恢复且丢失全部授权设备，仅凭登录身份无法解开加密内容；链上恢复也无法找回从未上传备份的纯本机文件。

### 撤销分享链接、设备或 Agent 权限后会发生什么？

撤销分享链接、收集链接、设备或 Agent 权限后，系统会按对应协议规则停止签发新的访问或执行授权。已处于执行中的传输或操作仍可能完成；撤销无法远程擦除对方已下载保存的文件、截图，或外部 AI 客户端已经获取的内容。

### 端密为什么使用 Internet Computer（ICP）区块链？

端密使用 ICP 容器承载可验证的账户与设备授权根、公开身份目录证书与会员权益核算——私密消息正文与文件内容绝不作为公开链上数据存储。主网控制容器的升级须通过 ICPanda SNS（d7wvo-iiaaa-aaaaq-aacsq-cai）公开提案，避免云端运维单点静默篡改链上权限规则。

### 如何开通套餐、完成支付或使用兑换码？

请在端密客户端内查看实时价格、当前可用支付方式与续期条款后再确认。当前桌面端支持使用 ckUSDC 或 ckUSDT 按年结账，也支持通过符合锁期与本金条件的 PANDA 神经元抵扣年度会员；固定时长兑换码可在 /_/redeem 核对后打开客户端确认领取，到期不会自动扣费。不同平台与版本的可用购买方式可能存在差异。

### dMsg 端密由谁开发？链上治理的边界在哪里？

dMsg 端密是 ICPanda DAO 旗下产品。链上控制容器的代码升级须经公开提案与投票，任何人都可在 ICP 仪表板查验控制者、升级记录与投票权分布。同时需要明确：DAO 治理本身属于信任边界的一部分，而各平台客户端安装包发行与生产云端密文投递服务独立于该链上投票运作。

### 目前支持哪些设备平台？如何永久删除账户数据？

目前提供 iPhone 与 iPad 版（App Store）、macOS（Apple Silicon）与 Windows（x64）桌面客户端，以及支持 macOS、Windows 与 Linux（x86_64 / arm64）的 dmsg 命令行工具；Android 客户端正在内部测试中。清理本机数据和申请永久删除云端账户的步骤见 [删除账户指南](https://dmsg.net/_/delete-account)。

## 公开文档与版本依据

本指南和链接的文档快照随公开仓库构建生成，描述产品和公开实现，不代表逐项核验过生产部署。构建日期不等于每份文档的审阅日期，参考文档保留各自的核对日期与限制。可在[构建清单](https://dmsg.net/_/knowledge.json)查看源码提交和内容哈希，在[发布页](https://github.com/ldclabs/ic-panda/releases/latest)查看已发布安装包。

- [技术架构与信任边界](https://dmsg.net/_/docs/architecture.md)
- [公开协议索引与签名格式](https://dmsg.net/_/docs/protocols.md)
- [加密存储与分享](https://dmsg.net/_/docs/cloud.md)
- [多签钱包合同](https://dmsg.net/_/docs/wallet.md)
- [隐私政策](https://dmsg.net/_/privacy)、[服务条款](https://dmsg.net/_/terms/v1.txt)、[删除账户](https://dmsg.net/_/delete-account)、[兑换码](https://dmsg.net/_/redeem)、[支持](https://dmsg.net/_/support)

交互首页中的演示使用样例数据。旧网页版用户应在桌面应用的「设置 › 旧版迁移」开始迁移，完成前保留旧浏览器数据。[旧版读取页](https://dmsg.net/legacy)是兼容入口，不是新版工作台。
