# PQMail-AI/1：结构化载荷与委托 Agent 身份扩展（草案 v0.5）

> **状态**：可选扩展草案，扩展标识 `urn:pqmail:ext:ai-v1`。**核心规范**：[PQMail/1](pqmail-v1_zh.md)。**Schema**：[pqmail-ai-v1.cddl](pqmail-ai-v1.cddl)，与 [pqmail-v1.cddl](pqmail-v1.cddl) 一起加载。

---

## 1. 范围

本扩展为 AI Agent 定义两件事：与正文分开的机器可读载荷，以及区分本人与委托 Agent 发出的邮件。只实现核心规范的客户端：

- 忽略 `structured_parts`（清单扩展键 `65536`），照常显示正文；
- 拒绝受限 Agent 公钥签名的邮件（核心规范的 `restricted_to_extension` 与 `crit` 规则），不会把 Agent 发出的邮件当作本人签署。

## 2. 结构化载荷（`structured_parts`）

- 账单、工单、审批、回执等机器可读数据放在清单扩展键 `65536`（`[+ structured-part]`）中，声明 `schema_uri`、`content_type` 与 `origin_class`（`1` 作者签署、`2` 委托 Agent、`3` 工具输出）。`data` 与核心规范的 part 相同：内联字节串或 `encrypted-blob-ref`。
- Agent 宿主 **MUST** 把 `text_plain` 与 `text_html` 当作不可信的自然语言数据，**MUST NOT** 把其中文字解析为工具指令；`intent_hint` 只用于路由与展示，**MUST NOT** 单独授予任何有副作用的权限。
- `origin_class` 是邮件签名者对来源的声明。执行操作仍须按宿主的授权策略决定；需要证明工具或第三方本人签署时，须另验其凭据。
- 大载荷有独立的 `blob_key`。宿主可在用户授权后只把某一项的密钥或明文交给 Agent，无需交出邮箱私钥、`MEK` 或其他附件。

## 3. 委托身份

1. **公钥束**：为 Agent 或自动化服务单独签发的签名公钥 **MUST** 同时设置核心字段 `4`（`restricted_to_extension`）= `"urn:pqmail:ext:ai-v1"` 与扩展字段 `65536`（`allowed_subject_kind`）= `2`（委托 Agent）或 `3`（自动化）。受限公钥 **MUST NOT** 签署公钥束或充当轮换链背书人；`restricted_to_extension` 为本扩展但缺少 `65536` 的公钥，验证方 **MUST** 拒绝。
2. **签名**：用此类公钥签名时，`protected` **MUST** 含 `-65538: subject_kind`（可另含 `-65539: delegation_ref`），并把 `-65538` 列入 `crit`，例如 `2: [15, 16, -65538]`。
3. **验证**：实现本扩展的验证方把缺省的 `-65538` 视为 `1`（本人），把非受限公钥的 `allowed_subject_kind` 视为 `1`，并 **MUST** 要求 `subject_kind == allowed_subject_kind`，否则拒绝。因此 Agent 公钥既不能声称 `1`，也不能省略该头。
