# dMsg 文档

[English](README.md) | 简体中文

dMsg 是 ICPanda DAO 推出的后量子端到端加密私密存储与协作平台，面向个人、团队与 AI 智能体。dMsg 覆盖 macOS、Windows、Linux、iOS、iPadOS 与 Android，整合加密保险库、加密文件与版本快照、后量子端到端加密邮件与联系人、文件分享与文件征集、近场传输（Nearby Share）、端到端加密频道、面向 AI 工具的本地受控 MCP 访问，以及经过 ICP 共识认证的文档与操作签名。

建议先浏览[产品介绍与下载](../README.md#-dmsg--private-collaboration)，再按需要查阅下列指南与公开协议。

## 用户与开发者指南

| 主题 | 说明 |
| --- | --- |
| 安装与发布 | [最新版本下载](https://github.com/ldclabs/ic-panda/releases/latest) · [发布脚本](../scripts/dmsg/README.md) |
| 整体架构与容量 | [English](dmsg_architecture.md) · [简体中文](dmsg_architecture_zh.md) |
| 加密与恢复模型 | [English](dmsg_encryption.md) · [简体中文](dmsg_encryption_zh.md) |
| 后量子端到端加密邮件 | [English](dmsg_email.md) · [简体中文](dmsg_email_zh.md) |
| 凭据、文件引用与开发工作流 | [使用与开发教程](dmsg_secrets_tutorial_zh.md) · [Secrets 合同](protocol/secrets_zh.md) |
| 桌面端与移动端 | [桌面应用](../src/dmsg_desktop/README.md) · [iOS](../src/dmsg_ios/README.md) · [Android](../src/dmsg_android/README.md) |
| 命令行、daemon 与 MCP | [CLI 与 daemon](../src/dmsg_cli/README.md) · [Agent 连接器](../src/dmsg_agent/README.md) |
| 可复用 Rust 核心 | [dmsg_client](../src/dmsg_client/README.md) · [dmsg_mobile](../src/dmsg_mobile/README.md) |
| 网页与应用接入 | [dmsg-sdk](../packages/dmsg-sdk/README.md) · [账户适配示例](../examples/dmsg-account-product/README.md) · [连接桥接页](../src/dmsg_connect/README.md) |
| 多签钱包（已有钱包用户） | [产品范围](dMsg_wallet_zh.md) · [公开合同](protocol/wallet_zh.md) |

## 链上 Canister 与开放协议规范

| 主题 | 文档 |
| --- | --- |
| Canister 职责、升级与验证 | [English](dmsg_canisters.md) · [简体中文](dmsg_canisters_zh.md) |
| 协议索引、签名与回执 | [English](protocol/README.md) · [简体中文](protocol/README_zh.md) |
| 账户、设备与后量子内容根 | [English](protocol/account_root.md) · [简体中文](protocol/account_root_zh.md) |
| PQMail/1 开放邮件标准 | [核心规范](protocol/pqmail-v1_zh.md) · [Profile B](protocol/pqmail-profile-b-v1_zh.md) · [Profile C](protocol/pqmail-profile-c-v1_zh.md) · [AI Profile](protocol/pqmail-ai-v1_zh.md) |
| 保险库离线备份 | [`.dmsgvault` 格式与导入边界](protocol/vault_backup.md) |
| 移动端与 Android 平台合同 | [移动合同](protocol/mobile_zh.md) · [Android 服务](protocol/android_zh.md) · [Google Play 订阅](protocol/google_play_zh.md) · [无内容通知](protocol/notifications_zh.md) |
| Passkey 与浏览器登录 | [浏览器登录](protocol/login-v1_zh.md) · [Passkey 合同](protocol/passkey-v1_zh.md) |

[协议索引](protocol/README_zh.md#协议导航)还涵盖云端同步与预签名直传、端到端加密频道、设备配对与换机、近场传输、`dmsg-connect/1`、第三方应用集成、商业化与订阅、Agent Protocols（`v0.15.0`）以及 Mail 事件。各 canister 目录下的 `README.md` 记录详细限额与 cycles 基准；Candid 接口与共享测试向量定义可执行契约。

## 当前平台与能力概览

- **多端架构**：桌面应用、CLI 与 MCP 共用本地 Rust daemon；iOS、iPadOS 与 Android 通过 UniFFI 直接复用 Rust 核心。Android 同时提供 Google Play 版（`gms`）与不含 Google 服务的独立 APK / F-Droid 版（`none`）。网页应用通过 `dmsg-connect/1` 接入，无需浏览器扩展。
- **混合后量子密码**：账户内容根、设备、文件、频道、邮件、文件征集、MCP 事件与网页桥接全面采用混合后量子密码（加密使用 `X-Wing` = `ML-KEM-768 + X25519`，正式签章使用 `Ed25519 + ML-DSA-65` 双签），配合链上认证公钥承诺（`pq/<account>`）与可选的离线恢复包（`DMSG-PQK1`）。
- **加密邮件与联系人**：支持站内后量子端到端加密邮件（`dmsg-email/1`）、跨域开放标准 `PQMail/1`、外部 SMTP 互通（入站外邮在边缘按收件人认证 X-Wing 公钥即刻封装）、隐私别名、自定义域名（BYOD）、陌生发件人筛查隔离池（Screener）以及端到端加密联系人。
- **会员与计费**：支持 `Free`、`Plus`、`Pro`、`Max` 套餐及独立存储扩容，覆盖 Apple App Store、Google Play、Stripe 银行卡订阅、`ckUSDC`、`ckUSDT`、`PANDA` 以及营销兑换码。
- **多签钱包**：已从会员权益与默认导航移除（后续计划以用户自选插件形态回归）。已有钱包或历史激活记录的账号仍可通过桌面侧边栏、`dmsg://wallet/...`、CLI 与链上 canister 完整管理。
- **安全审计与测试向量**：见[安全审查报告](../DMSG_SECURITY_AUDIT_REPORT.md)、[集成测试指南](../tests/dmsg_integration/README.md)、[客户端向量](../tests/vectors/client/README.md)、[Agent 向量](../tests/vectors/agent-protocols/README.md)与 [PQMail/1 向量](../tests/vectors/pqmail-v1/)。

## 迁移、验证参考与历史档案

| 主题 | 文档 |
| --- | --- |
| 旧版数据与迁移 | [个人档案交接](protocol/legacy_archive_zh.md) · [冻结证据](protocol/legacy_freeze_zh.md) · [只读盘点工具](legacy_inventory_zh.md) |
| Passkey 验证指南 | [验证与自测指南](passkey-validation_zh.md) |
| 历史设计与调查记录 | [Statement v3 设计依据](../archived/docs/statement-v3-design_zh.md) · [桌面设计与实施记录](../archived/docs/dmsg_desktop_design_zh.md) · [2026-10-22 解锁性能调查](../archived/docs/dmsg_desktop_performance_zh.md) |

多数主题同时提供英文（`name.md`）与简体中文（`name_zh.md`），可通过页首切换。教程、部分移动端平台合同与验证指南目前仅提供单一语言，中英文文档共用同一套机器可读的 CDDL 规范。
