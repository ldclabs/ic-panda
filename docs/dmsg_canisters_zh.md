# dMsg Canisters：实现与验证

[English](dmsg_canisters.md) | 简体中文

本文说明 dMsg 链上 ICP canister 的职责、公开接口、升级边界与本地验证入口。系统拓扑与容量边界见[技术架构](dmsg_architecture_zh.md)。

## 组件

下表区分共享库、核心控制面服务与钱包服务；客户端与云端中继位于 canister 控制面之外。

| 包 | 职责 | 文档 |
| --- | --- | --- |
| `dmsg_types` | 公开数据合同，包含基础签名、后量子结构、ICP 接口和应用协议 | [README](../src/dmsg_types/README_zh.md) |
| `dmsg_protocol` | 确定性 CBOR 编码、批准构造、经典与混合 COSE 验签、X-Wing / ML-DSA 辅助及 CTT 摘要 | [README](../src/dmsg_protocol/README_zh.md) |
| `dmsg_runtime` | 共享稳定记录、认证树、账本与跨 canister 调用工具 | [README](../src/dmsg_runtime/README.md) |
| `dmsg_auth` | Passkey 身份、无状态 `issue_challenge_v3`、Apple App Attest 与 Android 硬件签名者验证、硬件登录续期与会话退出 | [README](../src/dmsg_auth/README.md) / [Candid](../src/dmsg_auth/dmsg_auth.did) |
| `dmsg_user` | 账户、登录绑定、设备、硬件批准钥匙、认证后量子承诺（`pq/<account>`）、根承诺、延迟登录接管、混合认证回执与执行月账 | [README](../src/dmsg_user/README.md) / [Candid](../src/dmsg_user/dmsg_user.did) |
| `dmsg_cose` | 内容根 vetKD 公钥与旧版 `VetKdClassic` 恢复派生 | [README](../src/dmsg_cose/README.md) / [Candid](../src/dmsg_cose/dmsg_cose.did) |
| `dmsg_handle` | 规范名称、系统/品牌保留名、旧名认领、收费、转移与 home 发现 | [README](../src/dmsg_handle/README.md) / [Candid](../src/dmsg_handle/dmsg_handle.did) |
| `membership` | PANDA SNS 资格、跨产品神经元占用与持久授益决定 | [README](../src/membership/README.md) / [Candid](../src/membership/membership.did) |
| `dmsg_commerce` | 套餐、结账、Apple / Google Play / Stripe 订阅、ICRC-1 / PANDA / 营销赠予与认证资源权益 | [README](../src/dmsg_commerce/README.md) / [Candid](../src/dmsg_commerce/dmsg_commerce.did) |
| `dmsg_directory` | Agent Delegation `PrincipalDocument` 的认证 HTTP 发布及批量查询（`principal_documents`，1–64 账户） | [README](../src/dmsg_directory/README.md) / [Candid](../src/dmsg_directory/dmsg_directory.did) |
| `dmsg_wallet_hub` | 多签钱包激活、创建、版本登记、升级与锁定、成员索引 | [README](../src/dmsg_wallet_hub/README.md) / [Candid](../src/dmsg_wallet_hub/dmsg_wallet_hub.did) |
| `dmsg_wallet` | 独立多签钱包实例：成员、策略、提案、ICP/ICRC 转账、链密钥签名与审计 | [README](../src/dmsg_wallet/README.md) / [Candid](../src/dmsg_wallet/dmsg_wallet.did) |

## 当前合同

- **账户、设备与硬件批准**：`dmsg_user` 发放 12 字节 Xid 账户，管理登录绑定、设备能力、内容根承诺与延迟登录接管，并支持单次审批复合授权命令 `EnrollDevice`（一次完成设备密钥、可选待接受登录绑定、P-256 硬件批准钥匙、X-Wing KEM / ML-DSA-65 签名公钥及满额原子替换）。账户可登记每台设备的 P-256 硬件批准钥匙，由 `dmsg_user` 集中校验，下游 canister 无需改动；延迟登录接管会退役全部硬件钥匙并关闭强制要求。涉及协签钥匙或多签钱包绑定交接的完整换机走 `AddSuccessor`，只追加的继任记录通过 `AccountInfo.successions` 查询。客户端通过 `dmsg_handle` 发现 user homes 并行查询；按设计不强制跨 home 的登录 Principal 唯一性。
- **后量子承诺、内容根与恢复**：`dmsg_user` 在 `pq/<account>` 认证叶（`PqSnapshot`）中提交各设备的 X-Wing KEM 与 ML-DSA-65 签名公钥摘要、恢复策略（`None`、`OfflinePqKit` 或旧版 `VetKdClassic`）、可选 `OfflinePqKit` 承诺以及单向 `pq_lock`。原始 PQ 公钥分离存放在冷稳定存储表，热认证树仅保存紧凑摘要（仅存承诺的校验路径可由调用方提供原始 PQ 公钥并与认证摘要核对）。`create_account` 可通过 `root_op_id` 预留第 1 代槽位 15 分钟以便直接 `CommitRoot`；未预留或过期时使用 `ReserveRoot`。全部设备与离线恢复包均丢失时，可在登录接管后显式调用 `ResetContentRoot` 开启新内容纪元。`dmsg_cose` 仅在 `pq_lock` 前为保留 `VetKdClassic` 的账户提供 vetKD 派生，不签署普通文档或 Agent Delegation 事件。见[账户与根](protocol/account_root_zh.md)。
- **签名与混合回执**：设备在本地签署 COSE 声明和应用动作；`attest` / `attest_app_action` 核验设备批准、经典 Ed25519 签名（`dmsg-attestation/1`，Tag 18 `COSE_Sign1`，`ExecutionReceipt` schema 2）或混合 `Ed25519 + ML-DSA-65` 双签名（`dmsg-attestation/2`，Tag 98 `COSE_Sign`，`ExecutionReceipt` schema 3），扣减执行额度并发布认证回执。设备登记 ML-DSA-65 签名公钥后，单签 Ed25519 提交将被拒绝。见[声明与回执](protocol/README_zh.md)。
- **公开身份与目录**：user home 保存 `PrincipalDocument` 展示字段与 controller 记录，`dmsg_directory` 发布认证 JSON 并提供 `principal_documents` 批量查询（1–64 账户）与紧凑认证树。展示资料更新写链，公开头像留在云端。Agent controller 是客户端保险库中自持的 Ed25519 密钥。见 [Agent Delegation](protocol/agent_zh.md)。
- **名称**：`dmsg_handle` 维护规范名称、保护系统保留名与 `dmsg` 品牌前缀、保留可选展示大小写，并处理注册、旧名认领和账户批准的转移。外部邮件路由核验 `HandleRecord.version == 1`，防止名称易主后劫持原收件人的外部邮件。注册费直接进入配置的收入账户。
- **商业与订阅**：`dmsg_commerce` 实现现金结账（`prepare_account_subscription_query`、`quote_checkout_query`）、认证资源权益、自动归集，接收已授权验证方的 Apple / [Google Play](protocol/google_play_zh.md) / [Stripe](../src/dmsg_commerce/README.md#stripe-订阅) 交易事实，并支持授权发放方的固定时长赠予；共享 `membership` 处理 PANDA SNS 资格与跨产品神经元占用。见[商业合同](protocol/commerce_zh.md)。
- **Passkey 与平台认证**：`dmsg_auth` 支持 Passkey 身份、无状态 `issue_challenge_v3` 挑战签发、Apple App Attest 与 Android 硬件签名者验证，与 Internet Identity 并行可用。
- **多签钱包**：`dmsg_wallet_hub` 激活实例并管理已登记代码版本；各 `dmsg_wallet` 管理自身提案、批准、资金、链密钥签名与审计。成员按设备绑定调用身份，可接管或解绑丢失设备；协签钥匙可用旧钥匙原地轮换或经 Admin 提案替换。桌面端当前暂停新建，已有钱包继续完整可用。见[钱包合同](protocol/wallet_zh.md)与[桌面范围](dMsg_wallet_zh.md)。

普通保险库编辑、文件、加密邮件、近场传输与频道控制均不增加逐条 ICP update。桌面应用、CLI 和 MCP 共用本地 Rust daemon；[iOS](../src/dmsg_ios/README.md) 和 [Android](../src/dmsg_android/README.md) 通过 UniFFI 直接复用客户端核心（见 [mobile](protocol/mobile_zh.md) 与 [Android](protocol/android_zh.md) 合同）；网页应用经 [dmsg-connect/1](protocol/connect-v1_zh.md) 接入。云端互操作合同见 [cloud_zh.md](protocol/cloud_zh.md)。

## 持久化与升级

公开 Candid/CBOR wire 类型与内部紧凑稳定内存编码分离，不改变签名字节或认证值。所有有状态 canister 均将数据持久化于 `ic-stable-structures` 虚拟内存，并在升级时拒绝加载未知布局。

**已有线上状态必须原地保留升级。** 当前稳定 schema 基线为：

- `dmsg_user`：schema **23**（支持从 schema 14–22 保留数据原地升级，兼容旧恢复叶并将原始 PQ 公钥分离至冷存储表）
- `dmsg_cose`：schema **11**（支持从 schema 10 原地升级）
- `dmsg_directory`：schema **8**（支持从 schema 6–7 增量迁移至紧凑认证树与分块压缩文档）
- `dmsg_handle`：schema **12**（支持从 schema 10–11 增量迁移至定长名称/owner 表与过期索引）
- `dmsg_commerce`：schema **9**（支持从 schema 8 原地升级）
- `membership`：schema **5**（支持从 schema 4 原地升级）
- `dmsg_wallet`：schema **2**（支持从 schema 1 原地升级） · `dmsg_wallet_hub`：schema **1**

升级回归脚本位于 `scripts/`（包括 [Principal](../scripts/test-dmsg-principal-upgrade.sh)、[硬件批准](../scripts/test-dmsg-hardware-upgrade.sh)、[设备继任](../scripts/test-dmsg-succession-upgrade.sh)与[钱包](../scripts/test-dmsg-wallet-upgrade.sh)）。含账户、托管资金、账务或不可重建记录的实例绝不可用重装代替迁移；跨 canister 结果未知时须保留原请求与账本参数对账。

## 构建与验证

使用仓库锁定的依赖及[集成测试指南](../tests/dmsg_integration/README.md)中的 PocketIC 环境：

```sh
rustup target add wasm32-unknown-unknown
make build-dmsg
POCKET_IC_BIN=/path/to/pocket-ic make test-dmsg
python3 scripts/generate-integration-sdk.py --check
```

上述套件涵盖 Rust 单元与集成测试、Clippy、Wasm 构建、Candid 一致性、独立协议向量及 PocketIC canister 测试。各组件的详细 cycles 测量、稳定内存布局与平台验证边界保存在对应目录下的 `README.md` 中。
