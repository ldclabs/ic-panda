# dmsg-notifications/2（含 v1 过渡兼容）

此合同定义无内容通知投影、偏好与受限导航，不授予消息读取、签名、付款或审批权限。协议能力须由服务声明；文档存在不代表已经部署。客户端策略在 `dmsg_client::notifications`，v2 共享向量为 [notifications-v2.json](../../tests/vectors/client/notifications-v2.json)（过渡期保留 [notifications-v1.json](../../tests/vectors/client/notifications-v1.json)）。

## 身份与二态模型

v2 回归**业务状态 + 展示去重**二态模型，移除 v1 的视口查看回执（`observed`）、跨设备合并开关（`merge_devices`）、安装本地假已读（`read_version`）以及“近期提醒（Recent）”历史副本：

- **业务状态（唯一真相源，对用户可见）**：决定待办中心列表、导航角标与 App 图标角标。
  - 频道通知使用读者私有的跨设备已读游标 `max(cursor.seen, cursor.read)` 判断 `open`（`cursor.seen` 仅用于读者本人通知投影与 `read` hint，绝不暴露给其他频道成员；对外已读回执仍仅使用显式开启时写入的 `cursor.read`）。
  - 原生 PQ 邮件（`dmsg-email/1`）使用单邮箱汇总投影 `Target::Email(None)`：首次直达新邮件之前的静默基线保持 `version = "0"`（`notified = "0"`），不占用原生 `email_items.cursor = 1`；`inbox` 他人直达新邮件递增 `version`（`arrival_cursor`），触发提醒与未读计数；`screener` 仅计入邮件页待筛选数，不弹通知、不计入 App 角标；Screener 批准入箱（`allow`）、已读、重标未读、归档、删除、旧私信状态及屏蔽变更更新与 `email_items.cursor` 解耦的单调 `sync_seq` 及 `unread` / `open`，**不递增 `version`**，因此重标未读与放行入箱会立即更新角标而**绝不重复弹窗**。筛查到达、自发邮件与邮箱状态变更通过 `hint("email", {event: "control"})` 仅唤醒在线已解锁设备同步，不触发锁定态提醒或旧推送。
    本地邮件分页游标只记录这台设备已同步的位置。邮箱汇总的 `sync_seq` 保留最近一次接受的服务端水位，首次收到通知流前为 `"0"`。
  - 旧私信（`legacy letters`）为只读历史兼容，未读数合并计入 `Target::Email(None)`，不再新建独立 `Target::Inbox(Some(_))` 提醒，也不重复累加角标；仍保留历史路由点击打开 `legacy:<order_id>`。
  - 铃铛入口为**待办**，展示并计数当前账户的 `is_actionable(now)` 事项：认证待执行恢复（`security`）、待审批与可投票多签钱包提案（`action`）、阻塞本地任务、设备服务告警以及距到期 ≤ 24 小时的正式会员（均为 `service`）。本机发送失败、只有本人能继续的邮件、频道消息与邮件变更也计入待办数，解锁时重算，锁定时保留上次结果；自动重试的内容只在邮件页和会话内显示。
- **展示去重状态（纯内部，不对用户暴露已读/未读）**：`notified`、`stage`、`attempted_at`、`pending_since`、`snoozed_until` 与投递记录。系统受理、点击、划掉横幅均不能推进业务已读、商业通知签收或 Agent handled 状态。

类别固定为 `security`、`action`、`message`、`service`，由验证后的业务来源决定。`approval` 与 `wallet` 属于 `action`，`task`、`plan` 与通知服务自身的告警属于 `service`。Agent、发件人或邮件头不能任意声明优先级。事项 ID 沿用 `SHA256(canonical-CBOR([1, "dmsg/notification/item/v1", [account, target]]))`。`target` 允许 `channel`、`email`（`id: null` 为单邮箱汇总项；路由可带可选 64 位 hex `email_id`）、`inbox`（只读历史路由兼容）、`approval`、`recovery`、`agent_mail`、`task`、`plan`、`wallet`、`service`、`summary`，不允许任意 URL、路径或 RPC。

投影仅携带账户范围、opaque 资源、提醒水位 `version`、防乱序序号 `sync_seq`、可选单封提示 `hint_id`（不参与 `item_id`）、可信截止时间 `deadline`、`open`、`unread`、`unverified` 与类型化 `target`。正文、主题、名称、邮箱、来源 URL、文件名、金额、密钥和审批载荷不进入投影。锁定可读的元数据不具有内容根加密的保密性。JSON u64 版本、水位、序号与游标使用无前导零十进制字符串，时间使用 UTC 毫秒。

## 能力声明与频道兼容

`GET /public/notifications/capabilities` 过渡期同时声明 v1 与 v2：

```json
{
  "protocol": "dmsg-notifications/1",
  "protocols": ["dmsg-notifications/1", "dmsg-notifications/2"],
  "publish_metadata": true,
  "feed": true,
  "preferences": true,
  "email": true,
  "platforms": ["desktop", "ios", "android"]
}
```

服务声明 `publish_metadata` 后，`POST /v1/channels/:id/messages` 的 canonical CBOR 外层继续支持可选 `notification: { version: 1, kind: "message" | "update" | "silent" }`，HTTP PoP 覆盖整个外层，与 v1 完全一致。

## v2 端点与认证

设备接口使用既有 HTTPS、canonical CBOR 与 HTTP PoP 认证，请求最多 64 KiB；账户与有效设备绑定。安装持有证明沿用独立 Ed25519 密钥（`installation = SHA256(public_key)`，签名输入域 `dmsg/notification/installation/v1`）与原 Apple App Attest / Android 平台证明。

专用接收凭据在 `Authorization: Bearer <receiver>` 发送，query 包含 `account`、`installation`、`registration`，v2 权限缩减为 `notifications:read` 与 `notifications:revoke`（租期 7 天，续期须设备认证）。

| 接口 | 合同 |
| --- | --- |
| `POST /v2/notifications/register` | 登记/续期安装与平台推送，返回 `{protocol: "dmsg-notifications/2", installation, registration, revision, expires_at, receiver, scopes}` |
| `POST /v2/notifications/revoke` | `{installation, expected_revision}`，幂等停用本安装对应账户 |
| `GET /v2/notifications/settings` | 返回安装 `global` 与当前账户 `account`（或指定 `resource`）偏好与 revision |
| `POST /v2/notifications/settings` | `{scope, installation, expected_revision, value}`；`account` scope 不含 `merge_devices`；冲突返回 `VERSION_CONFLICT` |
| `GET /v2/notifications/feed?after=…&limit=…` | 返回 `entries`（含 `email`、`sync_seq`、`hint_id`，不含 `observed`）、`resource_preferences`、`next_cursor`、`complete`、`gap` |
| `POST /v2/notifications/snooze` | 设备认证 `{installation, id, version, until}`，仅推迟本安装未决待办，不延长业务截止；`until: null` 取消先前的推迟，不再额外提醒一次 |
| `POST /v2/notifications/recovery` | 设备认证 `{installation, pending}`，校验当前认证安全快照恢复摘要后补充可信执行时间 |
| `GET /v2/notifications/routes/:opaque` | 校验安装登记后返回原账户允许的目标（支持 `email` 及单封 `id`）；未知/注销路由拒绝 |

### v1 过渡兼容边界

因存量 v1 客户端对 `Item` / `Settings` 开启了严格未知字段拒绝且 `Target` 白名单不含 `email`，存量 v1 客户端退场前服务端保留 `/v1/notifications/*` 兼容层：

1. `GET /v1/notifications/feed` 过滤掉 `target.kind === "email"`，剥离 `sync_seq` / `hint_id`，补齐 `observed: "0"` 与动态计算的 `actionable`；
2. `GET /v1/notifications/settings` 补齐 `merge_devices: true`，`POST /v1/notifications/settings` 忽略传入的 `merge_devices`；
3. `POST /v1/notifications/observed` 校验凭据后直接返回 `{ observed: version }`，不写状态、不触发 alarm；
4. `GET /v1/notifications/routes/:opaque` 面对 v1 登记若命中 `email` 目标，降级返回 `{ kind: "summary", id: "message" }`。

## 统一策略、前台抑制与推送载荷

决策顺序固定：终态/过期检查 → 开关与资源静音 → 系统权限 → 暂停与免打扰 → 稍后提醒 → 粗粒度当前路由抑制（`active_target`） → 合并与阶段 → 远程展示所有权 → 未核验宽限 → 前台/后台与预算。

- **粗粒度前台抑制**：宿主仅上报 `foreground`、`active_account` 与当前聚焦页面的 `active_target`（白名单 `Target`）。命中当前页面时返回 `Keep { reason: "active_target" }`，不弹通知、不响铃，且**不提前推进 `notified`**；真正读完后由业务已读将 `open` 置 `false` 并推进 `notified`。前台轻提示不发声，同一会话或邮箱 60 秒至多一次。
- **远程推送在前台到达**：移动端宿主不显示它，把其 `system_id` 放入 `Context.withheld` 交给核心。对应事项核验后仍需提醒时，由核心改为应用内轻提示或在离开应用后补发，不因推送已送达而丢失。
- **合并与预算**：消息与审批 3 秒合并窗口，同分组 60 秒至多一次新横幅；全安装跨账户滚动 60 秒分别最多 3 次消息、3 次审批，超额合并为一条泛化汇总。安全首条立即，其后 3 秒合并。全安装声音 60 秒最多一次，重试与 `quiet` 静音。
- **阶段提醒**：恢复首次及经验证执行时间前 24 小时、1 小时各一次（查看不阻断临期阶段）；审批与钱包提案首次及截止前 `min(5 分钟, 原有效期 * 20%)` 一次（与首次不足 60 秒则合并）；正式会员到期前 30 天、7 天仅应用内轻提示，应用在后台时等到最后一天，不消耗阶段；距到期 ≤ 24 小时进入待办并允许一次静默系统通知。Sandbox/Test 合同与会自动续期的来源（App Store、Google Play、银行卡订阅）不提醒。合同状态不含订阅是否已被取消，因此已取消续费的订阅也不提醒，用户以商店或会员页显示为准。
- **屏蔽**：被收件人屏蔽的账户在频道内的消息不产生提醒、不计未读；其他作者的未读照常提醒。
- **重试与 TTL**：先持久化稳定 `system_id` / `delivery_id` 与覆盖项再提交平台。失败退避 5 秒起、最大 15 分钟、最多 12 次且不越过 TTL（消息 1 小时，审批受业务截止与 1 小时双重约束，安全/服务 24 小时）。
- **推送网关载荷边界**：APNs / FCM 网关只接收 `{ token, environment, route, eventID, systemID, category, generic, sound, expires }`（APNs 计划推送可额外附带按安装偏好聚合的可选整数 `badge`，写入 `aps.badge` 供 iOS 在后台点亮或清零主屏角标；推送提供者因此能看到未读与待办的合计数。仅存在于本机的待办不上报，应用运行后由客户端修正角标），不带账户原始 ID、任意 URL 或消息正文。

## 混合版本

旧服务会以 `INVALID_INPUT` 拒绝 `until: null`；客户端丢弃该条上报，本机仍立即取消推迟。客户端遇到不认识的 `target` 或类别时跳过该条并继续推进 feed 游标，不把整页判为损坏。

## 验证边界

策略向量验证 Rust 与服务端纯决策一致性；字节/PoP 测试验证频道发布标记与旧格式兼容；设备授权、APNs/FCM、安装包、冷启动及真机展示须分别集成验收。无平台可靠回调时只报告“已提交”，不伪造“已送达”。
