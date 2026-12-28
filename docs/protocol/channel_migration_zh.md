# 频道客户端合同

[English](channel_migration.md) | 简体中文

本文件描述 dMsg 端到端加密频道的公开客户端与云端互操作合同。

## 正式频道

云端命令和 HTTP PoP 使用 `dmsg-cloud/1`。客户端把 genesis hash 作为信任起点，逐项验证控制序号、前一 head、角色规则、设备签名与保留的 IC 账户证明。邀请绑定目标账户和已知 head。owner 转移需要双方对同一请求上下文批准；过期后不能自动替换目标签名。

加入不换代。频道可写时，邀请控制带 `envelope_upload`：邀请人把当前 epoch key 按历史授权的格式（`dmsg-channel-history/1`，范围只含当前 epoch）封装给被邀请账户当时有效且有内容权限的设备，上传绑定当前 epoch 与 head；中继保存被邀请账户的认证证据作为该控制的 `acceptance_evidence`。邀请只能在发出时的 epoch 被接受；带密钥的邀请还要求接受时被邀请账户的安全版本未变，否则须重新邀请。接受后新成员的 `joined_epoch` 为当前 epoch，频道保持可写，新成员可读当前 epoch 在其加入前已发的消息，更早的 epoch 仍须历史授权。频道等待换代时，邀请人可以协调换代就先完成换代再邀请，邀请附带新 epoch 的密钥；不能协调换代时邀请不带密钥，接受后从下一 epoch 起可读并需要换代，但这次换代先完成时邀请随之失效。

需要换代的情形：成员被移除或退出、`rekey` 控制（所有者、管理员或获准成员随时可发，例如不想让新成员读到当前 epoch 已有内容时先 rekey 再邀请），以及某成员原持有当前 epoch 的设备被撤销或失去内容权限。成员只新增设备时中继采纳其新安全版本而不换代，新设备经账户同步的频道记录取得已有 epoch key。所有者、管理员与 `can_rotate` 成员（已持有当前 epoch）可以协调换代；客户端 daemon 解锁时发现频道等待换代且本账户有权协调，就自动申请租约完成。

中继在控制提交、epoch 激活和要求换代后经成员账户的提示通道发 `channel` 提示（`event: "control"`，带频道 ID，见 connect-v1 7.5），消息提交后发 `event: "message"`；没有频道各自的 WebSocket。所有者或管理员可以撤销尚未接受的邀请（`revoke_invite` 控制）。邀请可以 `dmsg://channel/join#<base64url(邀请 JSON)>` 链接交付，打开后只预填加入对话框。

换代租约绑定 epoch、head、fencing 和完整接收集合摘要。接收项为 `device:<account>:<device>`，只封装给当前有效且有内容权限的设备；最多 600 个设备。账户恢复后的设备经换根重新加入，不再有恢复接收项。

**后量子纪元与历史封装（`dmsg-channel-client/3`）**：对在 `pq/<account>` 具备经认证 X-Wing 公钥的成员设备，纪元与历史信封采用 `ChannelPqEnvelope { v: 2, suite: "xwing-hkdf-sha256-aes256gcm", key_digest, enc (1,120 B), ciphertext }`（X-Wing HPKE Base 模式）；混合频道中尚未迁移的旧设备继续接收经典两字段 `HpkeEnvelope`（X25519 / HKDF-SHA256 / AES-256-GCM），保证平滑互通。客户端实时计算频道后量子状态（`channel_pq_status`）以防“先窃后解”降级，仅当所有当前成员均满足认证 `pq_root_strict == true`、所有活跃 `ContentSign` 设备均持有认证 X-Wing 公钥、当前纪元所有信封均为 X-Wing 尺寸且各成员的 `pq_since_generation` 在该纪元内未中断时，才报告完整抗量子保护。每次换代保留公开接收集合证明；接收者验证自身信封与 key confirmation 后保存密钥。普通消息、文件、控制和 grant 不增加逐条 ICP update。

换代信封封装随机纪元密钥，历史信封封装所选范围的历史密钥。`info = aad` 取下列对应数组的确定性 CBOR，v2 的 `suite` 为 `"xwing-hkdf-sha256-aes256gcm"`。

```text
epoch_v1   = ["dmsg/channel-epoch-envelope/1", channel, epoch, lease_id, fencing, expected_head, recipients_digest, recipient]
epoch_v2   = ["dmsg/channel-epoch-envelope/2", suite, channel, epoch, lease_id, fencing, expected_head, recipients_digest, recipient]
history_v1 = ["dmsg/channel-history-envelope/1", scope, recipient, from, to]
history_v2 = ["dmsg/channel-history-envelope/2", suite, scope, recipient, from, to]
```

消息使用独立随机 ID，按 `dmsg/channel-message-key/1` 从 epoch key 派生消息 key；重试保留原密文、ID 和批准。中继未存下、而频道已换代或控制 head 已变的消息，以同一 ID 按当前纪元重新封装。密文正文为 `{text, file?, reply_to?, edit_of?, retract?, agent?, packet?}`：`reply_to`、`edit_of`、`retract` 以 `{seq, digest}` 指名一条消息（`digest` 为其签名命令的 SHA-256），编辑与撤回只对同一作者的消息生效，撤回让各成员设备删去原文与附件引用，但收不回已被取走的副本；`agent` 为经本设备写这条消息的 Agent ID 与名称（账户的声明，随正文由设备签名）；`packet` 为在频道内交付的转移包；计费转移的提议即暂停频道写入，桌面端只把所有权转移包发进频道，计费转移包另行交付。

无法解开或解码的正文、缺少纪元 key 的消息记为“无法读取”而游标照常前进，取得 key 后重读该纪元时再打开。成员可报告投递与已读游标（`POST /v1/channels/:id/cursor`，`dmsg/channel/cursor/v1 {delivered, read|null, seen?}`，只增不减），`read` 只在用户选择发送时上报；`seen` 是账户自己的已读位置，只经频道 head 返回给本账户的其他设备，并触发只发给本账户的 `read` 提示，不向其他成员公开；`GET /v1/channels/:id/cursors` 返回当前成员的 `delivered` 与 `read`。

消息游标使用服务返回的 `next_seq`，无历史权限的序号由 `skipped` 单列；不能按返回条数猜结束。历史授权独立选择代范围，并只封装给目标当时有效的设备；接收方下一次读取时自动打开授予的纪元，只重读此前跳过的那些消息。计费转移进行期间中继暂停普通写入，所有者可经 `billing/cancel` 取消，频道视图返回进行中的转移（`billing_transition`）。文件保留固定版本、原分块认证和完整 SHA-256。

认证记录保留历史设备证据，不把“当前仍有权限”当成当时的证明。中继记录的接收时间不构成独立 TSA 时间戳。已取得的历史 key 无法远程收回；撤销隔离依赖新的 root/epoch，并受认证新鲜度窗口约束。

### 最近消息与按需历史

桌面、iOS 和 Android 的可见会话在本机没有已验证消息区间时先读取最近一页；已有本地内容先显示，后续刷新从已验证的最新位置增量读取。客户端使用频道概览的 `capacity.messages.used` 定位；概览未提供该提示时，使用同步页的 `latest_seq`，不按返回条数猜终点。每页仍验证控制链、作者签名、权限与序号连续性。

本地分别保存完整历史前缀和最近已验证区间。向上翻页先读缓存，缺少的历史每次只补取一个有界区间；只有补齐中间缺口后才合并完整游标。空的可显示页仍返回历史游标，因此只有编辑、撤回或无权限消息的一页不会卡住分页。投递上报仍使用完整前缀，不能把略过的历史报告为已取得。显式完整同步和历史授权后的重读继续保留。

待发消息在进入发送队列前即持久化原消息 ID、草稿与固定附件版本，且只清除匹配的编辑框草稿；CLI 默认继续执行完整增量同步。这些客户端优化复用现有云端读取接口。

## 旧版个人历史

共享旧频道官方继承、管理员批准、成员认领和历史授权交接已从公开客户端、CLI 与 legacy 网页移除。个人历史的导入、阅读、按频道删除和同步继续提供，见 [legacy_archive_zh.md](legacy_archive_zh.md)。此前产生的未激活继承草稿提供单独删除入口；不再生成新草稿。

## 恢复和冻结对照

本机加密存储保留正式频道证据、历史 key、迁移对象、财务任务及已缓存附件。新设备经链上批准与换根后通过云端同步取得内容；保险库的口令备份另见 [vault_backup.md](vault_backup.md)，不恢复频道身份或权限（个人档案见 [legacy_archive_zh.md](legacy_archive_zh.md)）。

最终来源比较使用消息/权限 ingress 证明和冻结 OSS 文件 manifest。OSS 证明仅保留原 Candid 参数的 SHA-256，不保留 bearer token；请求标识仍按 IC representation-independent hash 核对。消息、频道 DEK 或附件变化会逐项列出，不能把预迁移快照标成生产切换完成。
