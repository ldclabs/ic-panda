# PQMail-AI/1：结构化机器载荷与委托 Agent 身份可选扩展规范（草案 v0.2）

> **文档状态**：可选配套扩展草案（Working Draft v0.2，扩展标识 `urn:pqmail:ext:ai-v1`）。
> **基础核心规范**：[pqmail-v1_zh.md](pqmail-v1_zh.md) · [pqmail-v1.cddl](pqmail-v1.cddl)。
> **扩展 Schema**：[pqmail-ai-v1.cddl](pqmail-ai-v1.cddl)。

---

## 1. 定位与解耦原则

为保持核心协议 [PQMail/1](pqmail-v1_zh.md) 的纯粹与紧凑，所有面向本地/托管 AI Agent 的结构化协作与委托身份约束均收敛在本可选扩展规范中：
- **对传统邮件厂商零侵入**：仅实现 `PQMail/1` 核心规范的客户端可正常收发人类邮件并安全忽略非关键 `structured_parts`（`ext-key = 65536`）；
- **默认闭合防越权**：借助核心规范中的 COSE `crit`（头 `2`）与 `signing-key-entry.restricted_to_extension`（键 `5`），**未实现本扩展的纯核心客户端会自动拒绝受限 Agent 密钥签发的邮件**，绝不会将 AI 委托发信误判为人类本人亲签。

---

## 2. 三项安全原语

### 2.1 人类自然语言面与机器结构化面的物理隔离（`structured_parts`）

- 账单、工单、日程审批、结构化回执等机器可读数据通过 `PQMailManifest` 扩展键 `65536`（`structured_parts: [+ structured-part]`）承载，显式声明 `schema_uri`、`content_type` 与 `origin_class`（`1 = author_signed`、`2 = delegated_agent`、`3 = tool_output`）。
- **防 Prompt Injection 边界**：对接邮箱的 AI Agent 宿主 **MUST** 将 `text_plain` 与 `text_html` 视为不可信自然语言数据面，**MUST NOT** 将正文文本直接解析为工具执行指令；`structured_part.intent_hint` 仅作路由与卡片渲染提示，**MUST NOT** 单独授予任何外部副作用执行权限。

### 2.2 人类与委托 Agent 发件身份的密码学隔离

1. **公钥束授权约束**：
   - 当邮箱持有者为某个委托 AI Agent 或自动化服务单独签发签名公钥时，在 `PQMailKeyBundle.signing_keys[]` 中 **MUST** 同时设置：
     - 核心字段 `5`（`restricted_to_extension`）= `"urn:pqmail:ext:ai-v1"`；
     - 扩展字段 `65536`（`allowed_subject_kind`）= `2`（`delegated_agent`）或 `3`（`automated`）。
   - 任何带有 `restricted_to_extension` 的公钥 **MUST NOT** 用于签发或轮换 `PQMailKeyBundle`。
2. **邮件签名强制关键头（`crit`）**：
   - 使用 `allowed_subject_kind = 2` 或 `3` 的密钥签发邮件时，`PQMailSignedManifest.protected` **MUST** 携带 `-65538: subject_kind`（及可选 `-65539: delegation_ref`），且 **MUST** 将 `-65538` 列入 `crit`（即 `2: [15, 16, -65538]`）；
   - 实现本扩展的验签端将省略 `-65538` 视为生效值 `1 (human)`，并强制断言 `effective_subject_kind == effective_allowed_subject_kind`；若 Agent 密钥试图声称 `1 (human)` 或故意省略 `-65538` 头，验签 **MUST** 立即失败。

### 2.3 基于独立 `blob_key` 的最小权限选择性披露

当某个大体积 `structured_part` 或 `mail-part` 采用分块流加密时，拥有独立于 `MEK` 的 32 字节 `blob_key`。本地客户端宿主可在用户显式授权后，仅向 AI Agent 解密或传递单个目标段的 `blob_key` / 明文内容，全程无需暴露邮箱长期私钥、整封邮件 `MEK` 或同封邮件内的其他机密附件。
