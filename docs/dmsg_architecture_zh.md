# dMsg 技术架构

[English](dmsg_architecture.md) | 简体中文

本文说明 dMsg 的整体技术架构，涵盖信任域、链上与云端组件职责、核心密码学流程、持久化升级原则及水平扩容边界。精确的接口与字节格式以 Candid、共享测试向量和[协议合同](protocol/README_zh.md)为准。

## 1. 设计原则

- **客户端加密，云端保存密文。** 内容根、混合后量子密钥（`X-Wing` = `ML-KEM-768 + X25519`、`Ed25519 + ML-DSA-65`）、对象密钥与文件密钥均由授权设备在本地生成和使用。
- **控制权与资金终态上链。** ICP canister 负责维护账户、设备、后量子公钥承诺、名称、根承诺、认证回执、商业权益与多签钱包状态。
- **普通内容操作不逐条写链。** 保险库编辑、文件备份、加密邮件、近场传输、频道消息与频道控制均无需逐条调用 ICP update 或阈值签名，按需通过 query 读取认证安全快照与后量子公钥承诺。
- **账户按 home 分区。** 新增 user home 不会改变已有账户路由；需要全局唯一性的名称与神经元占用分别由共享注册表维护。

## 2. 信任域

| 组件 | 职责 | 信任边界 |
| --- | --- | --- |
| 桌面、CLI、MCP | 共用本地 Rust daemon，负责密钥、工作区、同步、加密邮件、受控 MCP 凭据使用和审批 | 解锁后的进程与操作系统可接触明文 |
| iOS、iPadOS、Android | 经 UniFFI 直接调用 `dmsg_mobile` / `dmsg_client`，原生宿主提供硬件密钥库、系统通知与后台密文传输 | 无桌面 daemon；硬件保护强度取决于平台能力 |
| connect.dmsg.net | 转述密封的网页应用请求，保存配对与结果解封密钥 | 不持有账户密钥、不批准请求；转述的 origin 不是密码学证明 |
| 云端中继与邮件边缘 | 密文存储与投递、预签名对象直传、频道、加密邮件路由、外部 SMTP 边缘封装、配额、无内容通知与连接中继 | 可见业务路由元数据，可拒绝服务或延迟更新；无法解密端到端密文，也不能授予账户控制权 |
| ICP canisters | 账户与设备权威、认证后量子承诺、正式签章回执、资金与商业权益 | 依赖 ICP 证书、部署配置及 controller / governance 的升级权限 |

端到端加密不隐藏服务路由所需的运行元数据（如账户、设备、对象大小、时间戳或外部 SMTP 信封头）。签名与本地版本检查能发现已投递记录的篡改和回滚，但无法证明中继返回了全部最新历史。治理权限可升级控制面 canister；`unlock_secret` 的服务端主密钥亦属于该信任域。详见[加密说明](dmsg_encryption_zh.md)。

## 3. 组件

```mermaid
flowchart TB
  WEB["网页应用"] --> BR["连接桥接页"]
  BR --> RELAY["云端密封请求中继"]
  RELAY <--> CLIENT["桌面 / 移动端 / CLI"]
  CLIENT <--> CLOUD["密文与邮件中继"]
  CLOUD <--> SMTP["外部 SMTP / PQMail 边缘"]
  CLIENT --> AUTH["Passkey 签发服务"]
  CLIENT --> USER["账户 home"]
  CLIENT --> BUSINESS["名称 / 商业"]
  USER --> COSE["旧版恢复派生"]
  USER --> DIRECTORY["公开身份目录"]
  CLIENT --> WALLET["钱包实例"]
  HUB["钱包工厂"] --> WALLET
  WALLET --> USER
```

| 服务 | 权威数据与职责 | 实例关系 |
| --- | --- | --- |
| [dmsg_auth](../src/dmsg_auth/README.md) | Passkey 身份、无状态 v3 挑战签发、Apple App Attest 与 Android 硬件签名者验证、可配有效期的 IC delegation | 固定 issuer；每身份最多 16 个会话 |
| [dmsg_user](../src/dmsg_user/README.md) | 认证绑定、设备、硬件批准钥匙、后量子密钥与恢复承诺（`pq/<account>`）、根承诺、延迟登录接管、混合认证回执（schema 2 与 3）及月度执行计数 | 每部署 1–256 个 home |
| [dmsg_cose](../src/dmsg_cose/README.md) | 旧版 `VetKdClassic` 内容根恢复的 vetKD 公钥与派生 | 一个实例可服务多个 home；不签署普通文档 |
| [dmsg_handle](../src/dmsg_handle/README.md) | 规范名称、系统/品牌保留名、旧名认领、收费、转移、外邮防劫持版本约束与 home 发现 | 部署内共享注册表 |
| [dmsg_directory](../src/dmsg_directory/README.md) | `PrincipalDocument` 的认证 HTTP 发布及批量查询（1–64 账户） | 固定 principal origin 对应的目录 |
| [dmsg_commerce](../src/dmsg_commerce/README.md) | 应用/产品、结账、Apple / Google Play / Stripe 订阅、ICRC-1 / PANDA / 营销赠予及认证资源权益 | 每个 home 属于一个实例 |
| [membership](../src/membership/README.md) | PANDA SNS 资格、神经元跨产品占用与授益决定 | 每个 SNS 共享一个登记服务 |
| [dmsg_wallet_hub](../src/dmsg_wallet_hub/README.md) | 钱包激活、版本登记、升级与成员索引 | 工厂管理独立钱包实例 |
| [dmsg_wallet](../src/dmsg_wallet/README.md) | 成员、策略、提案、资金、链密钥签名与审计 | 每个钱包一个 canister |

共享库：`dmsg_types` 定义公开数据结构，`dmsg_protocol` 实现确定性编码与密码学验签，`dmsg_runtime` 提供稳定存储、认证树与跨 canister 调用辅助工具。详细接口见 [canister 指南](dmsg_canisters_zh.md)。

## 4. 主要流程

### 4.1 注册与定位账户

客户端从 `dmsg_handle.get_handle_config()` 获取权威 `user_homes` 和可注册子集 `registration_homes`。登录时并发查询全部 home 的 `my_account`，全部成功后按列表顺序取首个命中；任一查询失败即视为未知，避免误触发重复注册。新账户随机选择一个可注册 home，在配置要求时先获取绑定该 home 与登录 Principal 的准入票据。

账户的 `home_user` 与 `home_cose` 在创建时固定，客户端从所在 home 的 `user_config` 读取 commerce、membership 等服务地址。本机工作区优先借助平台硬件保护设备密钥：Apple 设备在 OS 26+ 使用 Secure Enclave 混合封装 `se-hybrid-v1`（`ML-KEM-768 + P-256`，旧系统回退 `se-p256-v1`），Android 使用硬件级 Keystore `aes-gcm-256-v1`，Windows 使用 Windows Hello + TPM 2.0（未启用生物识别时使用 Argon2id 口令封装）。

### 4.2 设备、内容根与恢复

账户状态变更需要登录身份及绑定版本、序号、用途与有效期的设备批准。新设备可通过单次审批的复合命令 `EnrollDevice` 原子完成设备公钥、可选 P-256 硬件批准钥匙及可选 X-Wing KEM / ML-DSA-65 签名公钥登记；涉及多签钱包或协签密钥交接的完整换机则走 `AddSuccessor`，只追加的继任记录可在 `AccountInfo.successions` 中查询。

客户端在本地生成 32 字节内容根，封装为 `RootBundle v4`（`dmsg-root-v4`），使用每台已批准设备经链上认证的混合后量子 `X-Wing`（`ML-KEM-768 + X25519`）公钥封装（在启用 `pq_lock` 前仅为尚未迁移的旧设备保留经典 X25519 HPKE 兼容封装）。

**延迟登录接管与内容恢复彼此解耦：**

- **延迟登录接管**：若全部设备丢失，已绑定的登录身份可在链上发起接管请求，经过可配等待期（72 小时至 30 天，默认 72 小时）后替换设备控制权；等待期间原有活跃设备会收到告警并可随时否决。
- **内容根恢复策略**（写入链上认证叶 `pq/<account>`）：
  - `None`（新账户默认）：仅设备持有内容根，链上与云端不保留额外恢复信封。
  - `OfflinePqKit`：将内容根额外封装到用户自行离线保管的 X-Wing 恢复包（`DMSG-PQK1`，52 位 Base32 离线恢复密钥）。
  - `VetKdClassic`（旧版兼容）：在未锁定前允许保留经 `dmsg_cose` 派生的 vetKD IBE 恢复信封。
- **单向 `pq_lock` 与内容纪元重置**：开启 `pq_lock` 后永久禁止经典根封装与旧版 vetKD 派生。若所有设备与离线恢复包均已丢失，用户可在完成登录接管后显式调用 `ResetContentRoot` 开启新的内容加密纪元（历史密文保持不可解）。详见[账户与根](protocol/account_root_zh.md)。

### 4.3 正式认证

设备在本地签署 COSE 声明或应用动作，向 user home 提交 `attest` 或 `attest_app_action`；home 核验批准、签名与月度执行额度后发布经过 ICP 认证的 `ExecutionReceipt`：

- **经典模式（`dmsg-attestation/1`）**：RFC 9052 `COSE_Sign1`（Tag 18）+ Ed25519，生成 **schema 2** `ExecutionReceipt`。
- **混合后量子模式（`dmsg-attestation/2`）**：RFC 9052 `COSE_Sign`（Tag 98）同时携带 Ed25519 与 FIPS 204 `ML-DSA-65` 双签名，生成 **schema 3** `ExecutionReceipt`，同时绑定经典与后量子待签摘要、公钥指纹及原始签名摘要。设备一旦登记 ML-DSA-65 签名公钥，单签 Ed25519 提交将被拒绝以防止降级剥离。

裸公钥验签仅证明密钥持有，认证回执才绑定账户授权。导出的证据包可完全离线独立验证。详见[声明协议](protocol/README_zh.md)。

### 4.4 认证读取、加密内容、邮件与分享

`security_snapshot_batch` 每次返回 1–64 个账户的认证安全快照（单次最多 256 KiB），`pq/<account>` 认证各账户的后量子公钥摘要与恢复策略。读取方验证 IC certificate、witness、设备承诺与 60 秒新鲜度，拒绝回滚到更旧纪元。

所有用户内容均在客户端完成加密后再上传：

- **保险库、文件与直传传输**：由内容根派生的 AES-256-GCM 密钥保护保险库条目、版本化文件与快照。小型新对象支持单请求内联上传（`uploads/inline`）；大文件通过认证接口获取短期预签名存储 URL（`upload-urls`）直传密文分片，读取时通过短期 `GET` URL 直读密文，并由客户端校验 SHA-256 摘要与 AEAD 标签。根包、保险库与纪元信封继续使用设备认证读取。
- **文件分享、文件征集与近场传输**：分享链接的解密密钥仅留在 URL fragment（`#`）中；文件征集（`dmsg-request/2`）允许无 dMsg 账户的浏览器将文件封装到链接专属的 X-Wing 公钥后上传；[近场传输（Nearby Share）](protocol/nearby_share_zh.md) 通过局域网与 SPAKE2 校验直传文件。
- **后量子端到端加密邮件与联系人**：站内邮件（`dmsg-email/1`）与跨域开放标准 [PQMail/1](protocol/pqmail-v1_zh.md) 均采用端到端 X-Wing 加密与 Ed25519 + ML-DSA-65 签名；外部入站 SMTP 邮件在邮件边缘按收件人认证 X-Wing 公钥即刻加密封装，陌生发件人先进入 Screener 隔离池；联系人数据由账户内容根端到端加密同步。详见[后量子加密邮件](dmsg_email_zh.md)。
- **端到端加密频道**：共享频道为已启用 PQ 的成员设备使用 `dmsg-channel-client/3`（`ChannelPqEnvelope`，X-Wing）封装纪元与历史密钥，同时为未迁移设备兼容经典 HPKE 信封。详见[频道协议](protocol/channel_migration_zh.md)与[云端合同](protocol/cloud_zh.md)。

### 4.5 名称与会员

- 名称操作消费账户 home 中的精确授权。系统保留名与品牌保留前缀受注册保护；外部邮件路由强制校验 `HandleRecord.version == 1`，防止名称易主后劫持原收件人的外部邮件。新注册经 PANDA 账本收费，旧名依据冻结权属证据认领。
- `dmsg_commerce` 统一结算 `Free`、`Plus`、`Pro`、`Max` 套餐与存储扩容，支持 Apple App Store、Google Play、Stripe 订阅、`ckUSDC`、`ckUSDT`、`PANDA` 及授权营销赠予，并发布认证权益。
- `membership` 验证 PANDA SNS 资格与神经元跨产品占用后提交授益决定；资格租约最长 3 天，供日常云端操作复用。

详见[商业合同](protocol/commerce_zh.md)。

### 4.6 Agent 身份

账户 home 管理 `PrincipalDocument` 展示元数据与 controller 公钥，`dmsg_directory` 负责认证发布（支持单账户查询与 1–64 账户批量查询）。controller 私钥保存在客户端保险库，Delegation 事件在本地签名，普通 grant/revoke 不上链。Agent Profile、Mail、Discourse 与 Knowledge 遵循采用的 `agent-protocols`（`v0.15.0`）开放规范。见 [Agent 合同](protocol/agent_zh.md)。

### 4.7 多签钱包

hub 核验创建批准与激活付款后部署独立钱包 canister。钱包按成员批准和策略执行：ICP/ICRC 转账由钱包直接在链上执行，BTC/EVM/SOL 交易由客户端独立解码、收集协签、广播并回报。升级与代码锁定须先经管理员提案接受。多签钱包已从会员权益与默认导航移除（计划未来作为可选独立插件提供），已有钱包或历史激活记录的账号仍可通过桌面、CLI 与 canister 完整管理。见[钱包范围](dMsg_wallet_zh.md)与[钱包合同](protocol/wallet_zh.md)。

### 4.8 凭据使用与本机数据

本地策略约束 AI / MCP 工具对凭据的受控使用（`secret.use`），Agent 无法直接读取原始明文密钥。进程交付（`dmsg run`）、SSH / Git 签名、原生只读机密文件挂载与秘密快照分享均绑定明确的人工审批范围，对结果不明的外部调用绝不盲目重放。见 [Secrets 合同](protocol/secrets_zh.md)。

`.dmsgvault` 备份包使用用户独立设置的至少 12 个字符（按扩展字素簇计数）口令加密，可导入任意已解锁工作区；它只备份选中的保险库条目与附件，不包含账户控制权或设备身份密钥。见[备份格式](protocol/vault_backup.md)。

### 4.9 登录续期

客户端支持 Internet Identity 与 Passkey（`dmsg_auth`）。Passkey 会话按需续期，单份 delegation 默认有效 12 小时，治理可配至最长 30 天。锁定工作区不同于退出登录；撤销会话只阻止后续续期，不使已签发 delegation 立即失效。见 [Passkey 合同](protocol/passkey-v1_zh.md)。

## 5. 链上负载

| 操作 | ICP 工作 |
| --- | --- |
| 保险库、文件、加密邮件、频道、近场传输 | 按需 query 认证证据，无逐条业务 update |
| 登录解锁 | 查询 `unlock_secret`；必要时先续期登录 |
| 账户、设备、PQ 公钥、根策略、公开资料 | 低频 update；资料同步发布到 directory |
| 正式认证 | user home update（schema 2 与 3）；必要时刷新额度或核验应用动作 |
| 延迟登录接管 / 旧版恢复 | 在 `dmsg_user` 执行接管 update；仅开启 `VetKdClassic` 时经 `dmsg_cose` 派生 vetKD |
| 名称、会员、钱包 | 各自授权、账本、资格或链密钥调用 |

将日常内容留在链下显著降低了延迟与 cycles 开销，同时把身份权威、密钥承诺、签章回执与资金终态牢牢锚定在 ICP 共识上。

## 6. 存储与升级

有状态 canister 将业务记录与认证索引保存在 `ic-stable-structures` 虚拟稳定内存中，内部紧凑确定性 CBOR 存储与公开 wire 类型分离。体积较大的只读数据（如原始 X-Wing / ML-DSA-65 公钥或压缩后的目录文档）分离到独立的冷存储表，确保热认证树与账户索引紧凑高效。

所有升级均跨 schema 版本原地保留线上用户数据，并拒绝加载未知布局；不得用重装代替迁移。各 canister 当前稳定 schema 版本、增量迁移策略与升级回归脚本见 [canister 指南](dmsg_canisters_zh.md#持久化与升级)及各 canister 目录下的 `README.md`。

## 7. 容量

| 服务 | 治理可配上限与设计边界 | 参考文档 |
| --- | --- | --- |
| `dmsg_auth` | `max_identities` 最高 5 亿；`daily_registrations` ≤ 1,000 万；`requests_per_minute` / `renewals_per_minute` ≤ 20 万；每身份最多 16 个会话；delegation 有效期 12 小时–30 天；无状态 v3 挑战签发 | [Auth README](../src/dmsg_auth/README.md) |
| `dmsg_user` | 每 home 最高 2,100 万账户（每日新账户最多 10 万）；热索引与冷 PQ 公钥分离；支持横向扩展至 256 个 home | [User README](../src/dmsg_user/README.md#容量与成本) |
| `dmsg_handle` | 已完成操作与权属记录采用有界时间窗去重；`max_active_names` ≤ 5 亿（默认 1 亿），`max_pending` ≤ 10 万（默认 1,000），`max_retained_events` ≤ 5 亿（默认 100 万），`min_liquid_cycles` ≤ 100T | [Handle README](../src/dmsg_handle/README.md#容量与成本) |
| `dmsg_cose` | 仅按时间窗去重、无永久单账户状态；`max_active_accounts` ≤ 5 亿（默认 1,000 万）；单账户每日默认 5 次派生 / 250B cycles / 16 次失败；结果保留 1h–7d（默认 24h） | [COSE README](../src/dmsg_cose/README.md#容量与扩展) |
| `dmsg_commerce` | 单实例治理上限 5,000 万个受益主体、1 亿笔累计订单 | [Commerce README](../src/dmsg_commerce/README.md) |
| `membership` | `max_full_claims` ≤ 5,000 万（默认 500 万），`max_operations` ≤ 5 亿（默认 1 亿）；`PANDA_LEASE_MS = 3 天`；未进入 `Applying` 的墓碑支持 TTL 回收，已 `Applying` 墓碑永久保留 | [Membership README](../src/membership/README.md) |
| `dmsg_directory` | 单文档上限 64 KiB（`metadata` ≤ 32 KiB，按需 deflate 压缩）；`max_publications` ≤ 5 亿（默认 5,000 万）；单批认证查询 1–64 账户（≤ 256 KiB） | [Directory README](../src/dmsg_directory/README.md) |
| `dmsg_wallet` | 单钱包最多 64 名成员、256 个地址、64 个协签人 | [Wallet README](../src/dmsg_wallet/README.md) |

以上上限为服务防护边界，并非生产吞吐承诺。各 canister 的 PocketIC 规模压测、内存占用与 cycles 测量记录保存在对应组件的 `README.md` 中。

## 8. 多实例与扩容

### 8.1 路由

账户 Xid 由 `时间戳[4] ‖ 分配器指纹[5] ‖ 计数[3]` 构成，其中指纹源自环境、issuer namespace 与创建 home。各服务的 `user_homes` 列表只追加、最多 256 项且拒绝指纹冲突，因此新增 home 永远不会重映射已有账户。

### 8.2 实例策略

`dmsg_user` 按账户横向分区。每个 home 绑定一个 `dmsg_commerce` 与一个 `dmsg_cose` 实例，多个 home 可共用实例或随流量增长绑定新实例。`dmsg_handle` 维持全局名称唯一性，`membership` 维持跨产品神经元占用，`dmsg_directory` 维持固定 principal URL。客户端按 home 选择服务 canister，云端中继同步校验对应证书权威与路由。

### 8.3 新增 home

1. 安装新 home canister，核对环境、命名空间和依赖服务地址。
2. 在 `dmsg_handle`、`dmsg_cose`、`dmsg_directory` 和 `dmsg_commerce` 的 home 列表中登记该实例。
3. 更新 commerce 产品的受益权威以及 membership 的 `commerce_homes`。
4. 配置云端 home 准入、服务映射和证书权威。
5. 验证端到端路由后再加入 `registration_homes`。旧 home 可随时停止接收新注册，同时继续服务存量账户。

具体管理参数与 `validate_*` 预检入口见各组件 `README.md`。

### 8.4 扩容依据

通过 `*_stats` 接口、home 配置、账本限流、stable memory 占用与 cycles 余额监控实际负载。优先在代码上限内调整治理配额；需要新增实例时将后续新 home 指向新实例。同一子网上的 canister 仍共享子网资源。

### 8.5 尚未支持

暂不支持存量账户跨 home 迁移、跨 home 登录 Principal 全局唯一性或 `dmsg_handle` 注册表分片。commerce 的永久订单去重记录持续计入存储容量。

## 9. 限流与失败处理

账户注册、设备批准、恢复派生、账本转账与 SNS 调用均设独立限流与配额。准入票据约束注册成本，不授予内容访问权。`canister_inspect_message` 做前置拒绝，方法入口仍执行完整鉴权。

跨 canister 或外部等待返回后，canister 必须重读当前时间、可变状态与版本号。客户端在结果不确定时保留原操作 ID 与参数对账，绝不换时间戳盲重试资金转账，也不把密文上传完成等同于业务提交成功。

## 10. 治理与运维

管理方法需经 controller 或 governance 授权，预检 query 用于辅助核查参数。升级前需确认 schema 兼容、等待在途调用并保留快照；`dmsg_cose` 执行无界等待的跨 canister vetKD 派生，升级前必须先停止实例。

执行记录清理、未决出金对账、目录刷新、membership 清理与钱包 cycles 充值均提供独立维护入口，具体流程以各 canister `README.md` 为准。

## 11. 验证边界

公开源码分布在 `src/dmsg_types`、`src/dmsg_protocol`、`src/dmsg_runtime`、各 canister 包、`src/dmsg_client`、`src/dmsg_mobile`、`src/dmsg_agent`、`src/dmsg_cli`、`src/dmsg_desktop`、`src/dmsg_ios`、`src/dmsg_android`、`src/dmsg_connect` 与 `src/dmsg_frontend`。

[集成测试指南](../tests/dmsg_integration/README.md)、[客户端向量](../tests/vectors/client/README.md)、[Agent 向量](../tests/vectors/agent-protocols/README.md)、[PQMail/1 向量](../tests/vectors/pqmail-v1/)与[安全审查报告](../DMSG_SECURITY_AUDIT_REPORT.md)各自覆盖注明范围。本地 PocketIC、模拟账本与软件密钥替身用于快速回归，不能替代真机硬件、主网与正式签名包验证。

## 12. 继续阅读

- [Canisters](dmsg_canisters_zh.md)：canister 职责、接口与升级。
- [加密说明](dmsg_encryption_zh.md)：后量子密钥、本地保护与恢复边界。
- [后量子加密邮件](dmsg_email_zh.md)：`dmsg-email/1`、`PQMail/1`、外部 SMTP 与 Screener 隔离。
- [协议索引](protocol/README_zh.md)：签名、云端同步、设备、商业与 Agent 合同。
- [客户端核心](../src/dmsg_client/README.md)、[移动核心](../src/dmsg_mobile/README.md)：共享 Rust 核心实现。
