# dmsg_handle

dMsg 的名称注册表，是“规范化名称 → 稳定 `AccountId`”映射的唯一写入方。它负责新名称的 PANDA 收费注册、旧 `ic_message` 冻结名称的导入与免费认领、双方批准的转移，以及权属的认证查询。名称只是指向账户的可变入口：转移名称不会移动账户、内容、签名身份或外部应用权限，账户也不需要名称。

完整接口见 [dmsg_handle.did](dmsg_handle.did)，公开类型见 [dmsg_types::handle](../dmsg_types/src/handle.rs)，规范化与定价见 [dmsg_protocol::handle](../dmsg_protocol/src/handle.rs)。

## 架构设计

### 组件关系

```mermaid
flowchart LR
  A["账户客户端"] -- "mutate_account<br/>AuthorizeHandle" --> U["dmsg_user<br/>（账户所在的 user home）"]
  C["付款人 / 旧 owner / 转交方"] -- "register / claim / transfer" --> H["dmsg_handle"]
  H -- "consume_handle_authorization<br/>consume_handle_transfer_authorizations" --> U
  H -- "icrc2_transfer_from<br/>icrc3_get_blocks" --> L["PANDA 账本"]
  L -- "注册费" --> R["收入账户"]
  O["controller / SNS governance"] -- "导入旧名快照、追加 user home<br/>维护手续费、设置收入账户" --> H
  V["验证者"] -- "resolve_handle_certified" --> H
```

| 组件                             | 在名称流程中的职责                                                                                                                 |
| -------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| `dmsg_handle`                    | 名称表、旧名预留、注册收费操作与锁、权属事件、认证树                                                                               |
| `dmsg_user`                      | 可有多个分片（user home）。校验账户的认证 caller 与管理员设备，保存短期的精确名称意图；handle 只消费这些意图，不读取账户的其他状态 |
| PANDA 账本                       | ICRC-2 扣款；ICRC-3 区块用于对账                                                                                                   |
| 收入账户                         | 治理设置的 ICRC 账户，例如 ICPanda DAO 多签钱包，直接接收注册费；handle 只作为 spender 发起扣款，不托管资金                        |
| `ic_message`、`ic_name_identity` | 冻结后提供带证书的名称与角色快照，只在迁移时使用                                                                                   |

handle 是全局唯一的名称注册表，所有 user home 共用。它不保存设备、密钥、资料或旧名称区块，注册也不创建旧 Profile 或 COSE namespace。

### 接口与调用者

| 类别 | 方法                                                                                                                                       | 调用者                       |
| ---- | ------------------------------------------------------------------------------------------------------------------------------------------ | ---------------------------- |
| 注册 | `register_handle`、`commit_handle`                                                                                                         | 付款人                       |
| 对账 | `reconcile_handle_charge`                                                                                                                  | 任何人，以账本区块为证据     |
| 认领 | `claim_legacy_handle`                                                                                                                      | 冻结 owner 或冻结管理员      |
| 转移 | `transfer_handle`                                                                                                                          | 任何人，需携带双方批准       |
| 查询 | `resolve_handle_certified`、`get_handle_config_certified`、`account_handles`、`get_handle_event`、`get_handle_events`、`get_handle_operation`、`get_legacy_reservation`、`is_handle_reserved`、`snapshot_progress`、`get_handle_config`、`handle_policy`、`handle_stats` | 任何人 |
| 管理 | `begin_legacy_snapshot`、`import_legacy_handles`、`seal_legacy_snapshot`、`update_ledger_fee`、`admin_set_revenue`、`admin_add_user_home`、`admin_set_registration_homes`、`admin_set_limits`、`admin_set_home_paused`、`admin_retire_unknown`、`prune_handle_history` | controller 或 SNS governance |
| 预演 | 与治理提案方法同参数的 `validate_*`，如 `validate_import_legacy_handles`、`validate_admin_set_limits`、`validate_admin_retire_unknown`（维护清理方法 `prune_handle_history` 无 `validate_*`） | 任何人，只读 query |

管理方法接受本 canister 的 controller 或初始化固定的 `governance`。`validate_*` 按当前状态执行与对应方法相同的校验，通过时返回给提案投票者看的说明文字，失败时返回错误名；它不修改状态，可用于 SNS 通用提案的验证方法，也可供 controller 提交前预演。

入口准入采用默认拒绝（default-deny）的 `canister_inspect_message` 白名单：未知方法、经 replicated ingress 提交的 query、超限参数载荷、非管理员调用管理方法、匿名调用业务 update，以及本地预检即可判定的无效业务请求（如未封存、全局暂停、home 暂停、格式/条款错误、保留名、锁冲突、重复/额度超限、重试冷却未满、liquid cycles 不足）会在共识执行前直接拒绝；所有 `update` 与 `query` 入口还带有基于 `ic0::msg_arg_data_size()` 的预解码 `guard`，在 Candid 解码前拦截超大载荷。业务 update 方法体内继续执行 `authenticated(caller)` 与完整校验（`inspect_message` 只作提前拒绝）。

### 授权模型

账户发起的名称操作分两步授权：

1. 账户在 `dmsg_user` 调用 `mutate_account`，命令为 `AuthorizeHandle { intent }`。user 要求 caller 是该账户的认证绑定、账户处于 Active，并由具有 `RootManage` 能力的管理员设备签名整条命令；`intent.account_id` 必须是该账户，`intent.handle_canister` 必须是配置的 handle。设备批准须在 60 秒内提交。注册与旧名认领的授权随批准一同到期；转移任一方的授权自提交起保留十分钟（`TRANSFER_AUTHORIZATION_MS`），同一意图再次授权即续期。每个账户最多同时保留 32 条。user 的 query `get_handle_authorization(account_id, op_id)` 返回仍有效的授权的截止时间，转移双方据此查看对方是否已授权。
2. handle 处理业务调用时，向账户所在的 user home 调用 `consume_handle_authorization`。转移双方在同一 home 时改用 `consume_handle_transfer_authorizations` 一次核对双方，在不同 home 时分别核对。出站授权调用受 `AuthGuard` 约束：同一 `(account_id, op_id)` 同时只允许一笔在途授权（并发重复返回 `Pending`），全局在途数不超过 `max_inflight_auth`（默认 256，可配 1–10,000），并受每分钟全局授权失败预算 `auth_failures_per_minute`（默认 120）保护。user 只接受配置的 handle 作为调用者，要求同一 `op_id` 下存有完全相同且未过期的意图。这一步只读，不再检查设备撤销或账户状态；重复执行由 handle 在保留窗口内按 `(account_id, op_id)` 去重。

账户所在的 home 由账户 ID 决定：user home 分配的每个 ID 在第 4–9 字节带有它的分配器指纹，即 `account_allocator_digest(environment, issuer_namespace, home)` 的前 5 字节（与 `dmsg_directory` 的路由相同）。handle 在 `user_homes` 的预排序指纹缓存中二分查找（$O(\log H)$），找不到返回 `NotFound`；若该 home 已被 `admin_set_home_paused` 暂停，新注册、认领和转移返回 `Unavailable`（已有 `commit_handle`、`reconcile_handle_charge` 与重放继续放行）。`user_homes` 只能追加：新增分片时由 controller 或 governance 调用 `admin_add_user_home`，各 home 的指纹必须互不相同，最多 256 个。cose、payment、directory 和 commerce 用同名方法登记同一 home，见 [dmsg_canisters](../../docs/dmsg_canisters_zh.md)。

`HandleIntent` 固定 handle canister、动作、账户、目标账户、预期版本、`op_id` 和 `terms_digest`，`terms_digest` 再固定各动作的具体条款：

| 动作                          | `terms_digest` 绑定的内容                                  | handle 对 caller 的要求                      |
| ----------------------------- | ---------------------------------------------------------- | -------------------------------------------- |
| `Register`                    | 账本、付款账户、金额、手续费（`charge_terms_digest`）      | 必须是 `payer.owner`                         |
| `ClaimLegacy`                 | 快照 ID、完整冻结记录、目标账户                            | 冻结 owner；名称由名称账户持有时为冻结管理员 |
| `Transfer` / `AcceptTransfer` | handle canister、名称、原 owner、接收方、预期版本、`op_id` | 不限                                         |

`Register` 若带 `display_handle`，`terms_digest` 改用 v2 摘要并绑定该写法；不带时仍是表中的 v1 摘要。

因此 handle 不检查 caller 与 `account_id` 的绑定：账户归属在批准时由 user 校验，handle 检查的是该动作需要的另一方。付款人可以不是账户的认证身份，客户端用单独连接的钱包付款；由他人代付时，也必须由账户批准一个写明该付款人的意图。

### 注册与收费

名称为 1–19 字节的 ASCII 字母、数字或下划线，不能以下划线开头。查询、唯一性、锁和权属索引使用小写规范名；新注册可通过 `Registration.display_handle` 保留原始大小写，规范化后必须等于 `intent.handle`。展示值写入认证 `HandleRecord.display_handle`，转移时保留；旧记录没有该字段，继续按原规范名读取。只有尚未被占用、未被旧快照预留且不属于系统/品牌保留名的名称，价格查询才原样返回请求的大小写，供注册使用。系统基础设施与官方职能保留名（见 [dmsg_protocol::handle](../dmsg_protocol/src/handle.rs) 中的 `RESERVED_SYSTEM_HANDLES`）以及 `dmsg` 前缀名称禁止通过 `register_handle` 新注册（返回 `Forbidden`），但不影响已有活跃名称的解析/转移及冻结旧快照的认领；客户端可通过 `is_handle_reserved` 查询。上限比 `AccountId` 的 20 字符 Xid 文本少一个字节，名称不会与账户 ID 重合。价格只取决于字节长度：

提供展示值时，批准的 `terms_digest` 为 `digest("dmsg/handle-charge/v2", (ledger, payer, amount, fee, display_handle))`，其中 payer 沿用 ICRC Account 的公开 CBOR 表示；代付方不能修改批准的大小写。不提供时沿用 v1 摘要。注册操作、扣款去重和认证记录中的可选字段均以缺省/省略方式兼容旧编码，schema 11 原地升级不重写既有名称或证明，也保留未决扣款的重试字节。

`scripts/test-dmsg-principal-upgrade.sh` 使用提交 `70d67c86` 的旧 Wasm 验证原地升级：旧名称与未决扣款保留，新展示值不能被代付方改写，不同大小写不能重复注册，转移和再次升级后仍保留原写法。部署时先升级 handle canister，再发布使用 v2 注册条款的客户端；不需要重装。

| 长度  |         1 |       2 |    3–4 |    5–6 | 7–19 |
| ----- | --------: | ------: | -----: | -----: | ---: |
| PANDA | 1,000,000 | 200,000 | 50,000 | 20,000 |  100 |

与旧 `ic_message` 经 SNS 调整后的现行价格一致。

付款人共支付名称价格：其中 `price − ledger_fee` 直接转入操作的收款账户 `payee`，即建立操作时配置的 `revenue`；`ledger_fee` 是账本手续费。handle 只作为 spender 发起扣款，自己的账户不留资金。付款人须预先给 handle canister 不低于价格的 ICRC-2 allowance。

`register_handle(Registration)` 在一次调用内完成授权、加锁和扣款：

1. 校验意图、caller 与付款人、手续费和 `terms_digest`，并检查名称不属于系统/品牌保留名（命中返回 `Forbidden`）、不在活跃名称、旧名预留或扣款锁中，全局 `max_pending` 未满，该账户没有未决扣款。旧快照封存前返回 `LegacyWriteDisabled`。
2. 向账户所在的 user home 核对授权。
3. 回调后先查重放，再重读配置、锁和容量并重新校验，不复用等待前的快照；`payee` 也取自这次重读的配置。
4. 在发出扣款前，同一消息内持久化名称锁、账户锁、`Charging` 操作和未决计数。
5. 以固定的付款账户、收款账户、金额、手续费、memo（`digest("dmsg/handle-memo/v1", (canister, op key))`）和 `created_at_time` 调用 `icrc2_transfer_from`，在回调中提交结果。

| 阶段                  | 含义与后续                                                                                      |
| --------------------- | ----------------------------------------------------------------------------------------------- |
| `Charging`            | 扣款已发出，或回调因升级丢失。锁保留，`commit_handle` 用原参数重试                              |
| `ChargeUnknown`       | 扣款结果未知。锁保留，`commit_handle` 用原参数重试，或用 `reconcile_handle_charge` 提交真实区块 |
| `Committed`           | 权属、事件、操作终态和锁释放在同一回调中提交                                                    |
| `Rejected { reason }` | 首次扣款被账本明确拒绝或确定未执行。立即释放锁，该 `op_id` 作废，重放返回同一终态               |

- 重试使用完全相同的账本参数，账本去重窗口内返回 `Duplicate` 即视为已付款。DFINITY ICRC 账本的窗口默认为 24 小时，从 `created_at_time` 起算；结果未知时应在窗口内用 `commit_handle` 重试。窗口过后重试只会被拒绝，操作保持 `ChargeUnknown`，可继续用实际区块通过 `reconcile_handle_charge` 对账；若链下核验确认账本从未扣款且距 `created_at` 已满 `unknown_retire_after_ms`（治理可配 25 小时–90 天，默认 7 天），controller 或 governance 可调用 `admin_retire_unknown(account_id, op_id, reason)` 将其转入 `Rejected` 并释放名称锁、账户锁与 `pending` 计数（预演入口 `validate_admin_retire_unknown`）。系统不会自动刷新时间戳，也不会因本地超时自动释放名称。
- 出现过未知结果后，后续拒绝不能证明之前没有扣款，操作保持 `ChargeUnknown`。
- `commit_handle` 只接受付款人。`reconcile_handle_charge` 任何非匿名调用者均可调用，但只在区块的付款账户、收款账户（操作的 `payee`）、金额、memo、`created_at_time` 和 spender（handle 的默认账户）全部匹配时提交。两者均受单操作重试冷却 `op_retry_cooldown_ms`（默认 5 秒，可配 0–1 小时）保护。
- `Rejected { reason }` 的诊断文本持久化前按 UTF-8 字符边界截断至最多 256 字节。
- 内存中的调用 guard 使同一操作的扣款、重试与对账互斥，执行中返回 `Pending`。升级会清空 guard，遗留的 `Charging` 按结果未知处理。
- `get_handle_operation(account_id, op_id)` 返回保留期内的操作状态，客户端据此恢复原流程。终态 `Committed`（默认 7 天，可配 1 小时–90 天）与 `Rejected`（默认 24 小时，可配 10 分钟–30 天）采用方案 B 时间窗去重，过期后自动淘汰；未决的 `Charging` / `ChargeUnknown` 不参与 TTL 淘汰。

### 旧名认领

旧名称以 `LegacyReservation` 永久预留，不能被新注册。`claim_legacy_handle(intent, snapshot_id)` 要求快照已封存且 ID 一致、记录未隔离（否则返回 `Locked`），并按冻结记录检查 caller：

- 普通名称：caller 必须是冻结的 `legacy_owner`。
- 由名称账户持有的名称（`legacy_name_principal == legacy_owner`）：caller 必须是冻结管理员之一，名称账户本身不能认领。没有冻结管理员的这类名称由导入计划标为隔离。

认领不收费，提交版本 1，事件的 `from` 为空。由于还需要目标账户批准，旧 owner 只能把名称认领到同意接收的账户。

### 转移

`transfer_handle(from, accept)` 需要原 owner 的 `Transfer` 意图和接收方的 `AcceptTransfer` 意图：两者的名称、预期版本、`op_id` 和 `terms_digest` 相同，账户互为对方的目标。handle 先核对当前 owner 和版本，再到双方所在的 user home 核对授权（同一 home 时一次调用），回调后要求记录未变，然后提交版本 +1。

双方的授权都要在调用时有效。一方授权后把令牌交给另一方，令牌要经频道或链接送达，对方还要在自己的设备上批准，所以授权保留十分钟而不是随 60 秒的设备批准到期；缺少一方的授权时 `transfer_handle` 返回 `NotFound`，任一方过期时返回 `Expired`，重新授权同一意图即可。客户端的顺序是：owner 准备令牌（尚不授权），接收方授权 `AcceptTransfer`，owner 从接收方的 user home 读到这份授权后，在十分钟内授权自己的一侧并提交。转出名称在审批中按高风险处理。

认领和转移按 `(account_id, op_id)` 保存请求摘要与原始权属回执（方案 B 时间窗去重，默认保留 7 天，可配 1 小时–90 天）：保留期内原请求重放返回原结果，即使名称后来又被转移；同一 ID 换了参数返回 `IdempotencyConflict`。回执过期淘汰后，原授权意图早已超过 60 秒（认领）或 10 分钟（转移）的 user home 有效期，无法重放。

### 认证查询与事件

认证树同时证明名称与公开配置 `HandleInit`：

- 名称叶是 `HandleRecord` 的规范 CBOR，包含当前 owner、版本、产生该权属的事件摘要 `event_tip`，以及新注册的展示大小写 `display_handle`（旧记录省略该字段）。名称按 `handle_bucket(name)`（`digest("dmsg/handle-bucket/v1", name)` 的前 20 位）分进 2^20 个桶，树分两层：
  - 上层是按桶号位组成的二叉标签树：下面没有名称的节点是 `Empty`，否则是 `fork(labeled([0], 左), labeled([1], 右))`。
  - 每个桶是其名称按字节序组成的平衡 `fork` 树，叶为 `labeled(name, leaf(record))`。
- 顶层配置叶路径为 `["config"]`，叶字节是 `HandleInit` 的规范 CBOR（含 `environment`、`issuer_namespace`、`user_homes`、`registration_homes`、`ledger`、`ledger_fee`、`revenue`、`max_pending`、`governance`）。当名称树为空时，发布 `labeled("config", leaf(config_cbor))`（由于 `[0]`/`[1]` 字节序小于 `"config"`，名称不存在证明直接由 `labeled("config", pruned(config_leaf_hash))` 构成）；当名称树非空时，发布 `fork(names_tree, labeled("config", leaf(config_cbor)))`。配置字段变更时同步重算并发布根哈希。

名称的证明路径保持为 20 个 `[0]`/`[1]` 标签（桶号从高位到低位）加名称字节，与旧版验证器完全兼容。每个节点的哈希存放在 stable memory 的定长数组（64 MiB），并在 heap 懒加载缓存顶层 `0..=10` 层共 2,048 个节点（64 KiB）以减少 stable read 系统调用；写入时只重算所在桶和它上方的 20 个节点；升级不遍历名称，只重新发布根哈希。

`resolve_handle_certified` 每次查询 1–64 个名称，返回包含或不存在证明；同一批中落在同一桶的名称只读一次桶并复用预计算的桶内 fork 哈希（单键 $O(\log k)$ 零 SHA-256 构造 witness）；响应直接经单次 Candid 编码与 `manual_reply` 输出，同时检查不超过 256 KiB。`get_handle_config_certified` 返回 `["config"]` 叶的认证批次（`CertifiedBatch`）。验证者须核对信任根、canister ID、证书时间、witness，并按上述路径查找叶字节。旧名预留和快照进度不进入认证树。

每次权属变化追加一条 `HandleEvent`（`EVENTS_V2`，序号单调递增），事件以 `previous` 串成全局摘要链，摘要为 `digest("dmsg/handle-event/v1", event)`，并记录所属快照 ID。默认启用滚动保留上限 `max_retained_events = 1,000,000`（治理可配 `0..=500,000,000`，`0` 表示永久保留全部事件），超出上限时按序淘汰最早事件并推进 `events_floor`；`events_total` 与摘要链 `event_tip` 始终单调连续。`get_handle_event(sequence)` 读取单条，`get_handle_events(start, take)` 批量读取 1–64 条，均为普通 query，`HandleRecord.event_tip` 可用来核对读到的事件。

`get_legacy_reservation`、`is_handle_reserved`、`snapshot_progress`、`get_handle_operation`、`get_handle_config`、`handle_policy`、`handle_stats` 也是普通 query（`get_handle_config` 保留兼容，待主网升级到 schema 12 后客户端可逐步迁移到 `get_handle_config_certified`）。认领会在链上重新核对完整冻结记录，伪造的预留查询结果只会让认领失败。

`account_handles(account_id, after, take)` 按名称的字节序分页列出账户名下的活跃名称，每页 1–64 条，任何人可查。它不带证书，客户端逐个用 `resolve_handle_certified` 核验后再显示为“我的名称”。从 schema 10 升级时，这个查询在名称迁移完成前返回 `Unavailable`；从已有 owner 索引的 schema 11 升级时可以继续分页。

### 存储

稳定布局为 schema 12。新安装实例的 `MemoryManager` 使用 256 页（16 MiB）分配桶，32,768 个桶可寻址 512 GiB；已有 128 页（8 MiB，256 GiB 上限）分配桶的旧实例原地升级时自动沿用原桶大小。

相对 schema 11 的主要变化：

- **冷热配置拆分（memory 0）**：通过 `RestrictedMemory` 将 memory 0 拆为 `0..127` 页的冷配置 `STABLE_CONFIG` 与第 `127..128` 页的定长 88 字节热状态 `STABLE_HOT`（`pending`、`event_tip`、`events_total`、`events_floor` 及累计清理计数），常规写入不再反复 CBOR 编码和重写完整配置。
- **紧凑定长/有界 v2 表（memory 11–13）**：
  - `NAMES_V2`（memory 11）：`NameKey`（有界 23 字节：4 字节大端桶号 + 1–19 字节规范名）→ 定长 55 字节 `FixedHandleRecord`（`owner[12] + version[8] + event_tip[32] + display_mask[3]`，其中 20 位掩码编码是否存在 `display_handle` 及最多 19 个 ASCII 字母的大写位，认证 CBOR 直接在栈上 160 字节缓冲写出，零堆分配）。
  - `OWNERS_V2`（memory 12）：`OwnerKey`（有界 31 字节：12 字节 `AccountId` + 1–19 字节规范名）。
  - `EVENTS_V2`（memory 13）：`u64` 序号 → `CompactEvent`（有界 94 字节，省略键中已含的 `sequence` 与配置中固定的 32 字节 `legacy_snapshot`，`version` 用无符号 LEB128 编码），支持按 `max_retained_events` 滚动删除最旧事件。
- **方案 B 过期索引（memory 14）**：`EXPIRY` 存定长 41 字节键 `[retire_at_be:8 | kind:1 | op_key:32]`，仅跟踪终态 `OPS`（`Committed` / `Rejected`）与 `OWNERSHIP` 回执；采用**单次按需定时器**（队列为空时 0 tick）+ 写路径顺带清理（最多 8 条）+ 管理入口 `prune_handle_history(limit)` 兜底。
- **支持从 schema 10 与 schema 11 增量原地升级**：`post_upgrade` 在单次 20B 指令预算内联推进迁移游标，剩余部分交由零延迟 `ic_cdk_timers`（单批 15B 预算）后台分批完成，期间通过双读/互斥写保持查询与写入可用；迁移将 `LEGACY_NAMES`（memory 1）迁入 `NAMES_V2` + `OWNERS_V2`、清空 `LEGACY_OWNERS`（memory 10）、并为升级前已存在的终态 `OPS` 与 `OWNERSHIP` 建立 `EXPIRY` 索引；历史 `LEGACY_EVENTS`（memory 5、8）在 `legacy_events_end` 前保持只读回退，新事件写入 `EVENTS_V2`。`post_upgrade` 遇到 10/11/12 之外的 schema 直接失败。

| Memory | 内容 |
| -----: | ---- |
| 0 (`0..127`) | 冷配置 `StableCell`：`HandleInit`、快照进度、`HandleLimits`、`paused_homes`、迁移游标、`legacy_events_end` |
| 0 (`127..128`) | `STABLE_HOT`：定长 88 字节热状态（`pending`、`event_tip`、`events_total`、`events_floor`、累计清理/退役计数） |
| 1 | `LEGACY_NAMES`（旧 schema 10/11 活跃名称表，懒初始化，增量迁入 memory 11 后排空） |
| 2 | `LEGACY`：名称 → `LegacyReservation` |
| 3 | `OPS`：op key → 注册收费操作（终态按方案 B TTL 淘汰） |
| 4 | `LOCKS`：4 字节大端桶号和名称 → 持锁操作的 op key；升级前按名称保存的锁在迁移期间按预算改写为桶前缀键，改写前及结算时仍兼容识别 |
| 5、8 | `LEGACY_EVENTS`（旧 schema `StableLog` 索引与数据，懒初始化，按 `legacy_events_end` 只读回退） |
| 6 | `ACTIVE_ACCOUNTS`：有未决扣款的账户 |
| 7 | `OWNERSHIP`：op key → 认领或转移回执（按方案 B TTL 淘汰） |
| 9 | 认证树：2^21 个节点哈希的定长数组（64 MiB），`Empty` 节点存为全零 |
| 10 | `LEGACY_OWNERS`（旧 schema 11 owner 索引，懒初始化，迁移期间排空） |
| 11 | `NAMES_V2`：`NameKey`（≤ 23 B）→ `FixedHandleRecord`（55 B），同一桶的名称连续存放 |
| 12 | `OWNERS_V2`：`OwnerKey`（≤ 31 B），列出账户名下的活跃名称 |
| 13 | `EVENTS_V2`：`sequence (u64)` → `CompactEvent`（≤ 94 B），支持滚动淘汰 |
| 14 | `EXPIRY`：定长 41 B 键 `[retire_at_be:8 | kind:1 | op_key:32]`，懒初始化 |

op key 为 `digest("dmsg/handle-operation/v1", (account_id, op_id))`。私有的 `stable_codec.rs` 负责冷配置兼容 CBOR 与定长/紧凑二进制编码，不影响公开 Candid、摘要和认证叶编码。heap 保存 `CachedConfig`（含预排序 `home_fingerprints`、`paused_homes` 与预编码的 `config_cbor` / 哈希）、认证树顶层 64 KiB 节点缓存、调用 guard（`ChargeGuard` / `AuthGuard`）和有界限流表（`RateState`）。没有 `pre_upgrade`；`post_upgrade` 校验 schema、记录 `performance_counter(1)` 指令数、推进首批迁移（若有）并重新发布根哈希。

注册在发出扣款时同时预留全局和所在桶的名额，结算时释放两处预留。若要回退到 `491adea` 的 Wasm，须先确认 `handle_stats.pending == 0` 且 `migration_pending == false`（该版本只识别裸名称锁，且不读取 `retire_at` 保护窗口）。新终态操作和权属回执保存各自的到期时间；迁移按预算改写遗留裸名称锁，并只为尚无到期时间的旧记录补建索引。迁移和清理每处理一条记录就重新检查指令预算；超限的历史 `LEGACY_EVENTS` 游标一次推进到位，单批上限仅约束 `EVENTS_V2` 逐条删除。全部名称迁完后，旧 owner 索引通过重置表头和分配器一次性清空；手动 `prune_handle_history` 每次最多推进一个迁移阶段并继续调度零延迟后台定时器。

### 容量与成本

治理可通过 `admin_set_limits`（预演 `validate_admin_set_limits`）在线调整以下 `HandleLimits` 参数：

- **活跃名称上限 `max_active_names`**：默认 **100,000,000**（1 亿），治理上限 **500,000,000**（5 亿），设 `0` 暂停新注册与认领（转移、重放、重试与对账不受影响）。
- **未决扣款上限 `max_pending`**：默认 `1,000`，治理上限 `100,000`（设 `0` 暂停新注册），每个账户同时最多一笔。
- **紧急暂停与按 home 暂停**：`paused = true` 暂停所有新注册、认领与转移；`admin_set_home_paused(home, bool)` 可单独暂停/恢复指定 user home。
- **cycles 安全水位 `min_liquid_cycles`**：默认 `10B` cycles，上限 `100T`（`0` 关闭），低于水位时拒绝新写入。
- **方案 B TTL 保留窗**：`op_retention_ms` 默认 7 天（1 小时–90 天）、`rejected_op_retention_ms` 默认 24 小时（10 分钟–30 天）、`ownership_retention_ms` 默认 7 天（1 小时–90 天）、`unknown_retire_after_ms` 默认 7 天（25 小时–90 天）。
- **事件滚动上限 `max_retained_events`**：默认 `1,000,000`（`0` 永久保留，上限 `500,000,000`）。
- **并发、限流与单桶上限**：`max_inflight_auth` 默认 256（1–10,000）、`auth_failures_per_minute` 默认 120（0–100,000）、`account_daily_registration_failures` 默认 16（0–1,000）、`account_daily_transfers` 默认 32（0–10,000）、`handle_transfer_cooldown_ms` 默认 0（0–7 天）、`op_retry_cooldown_ms` 默认 5 秒（0–1 小时）、`max_bucket_names` 默认 `1,024`（`0` 关闭或 `64..=100,000`）。
- **旧名快照**：不超过 `1,000,000` 条，每批导入 1–256 条，每条最多 16 个冻结管理员。

`dmsg_handle` 使用 `dmsg_protocol` / `dmsg_runtime` 的最小 `handle` feature、`codegen-units = 1` 与独立 Wasm 构建；当前 schema 12 release Wasm 体积实测为原始 `3,478,233` 字节、`ic-wasm metadata` + `shrink` + `wasm-opt -O3` 后 `2,246,881` 字节（约 `2.14 MiB`）、`gzip -n` 后 `746,258` 字节（约 `728.8 KiB`）。

schema 12 常规升级不遍历名称（仅 schema 10/11 → 12 触发增量迁移）。下表为 **2026-10-06 在 schema 9（历史基线，不含 schema 11 的 `OWNERS`/`display_handle`，也不含 schema 12 的紧凑 `NAMES_V2`/`OWNERS_V2` 与 TTL 淘汰）**、Rust 1.98.1、PocketIC 16.0.0、release 配置下的 `handle_active_name_capacity_profile` 实测，名称均为 20 字节（当时的上限，现为 19 字节，测试已更新为 schema 12 布局与 19 字节名称；本轮尚未重跑 1,000 万–1 亿规模 profile）：

| 活跃名称数 | 升级指令数 |   升级 cycles | 一次转移 cycles | heap 字节 |   stable 字节 | 64 名称响应字节 |
| ---------: | ---------: | ------------: | --------------: | --------: | ------------: | --------------: |
|      1,000 |  1,151,712 | 4,041,721,588 |      17,229,870 | 1,441,792 |   117,506,048 |          72,604 |
|    100,000 |  1,151,745 | 4,041,721,767 |      17,738,292 | 1,441,792 |   125,894,656 |          72,718 |
|  1,000,000 |  1,153,461 | 4,041,723,551 |      17,999,669 | 1,441,792 |   276,889,600 |          74,618 |
| 10,000,000 |  1,160,622 | 4,041,730,783 |      19,516,817 | 1,441,792 | 1,812,004,864 |          80,622 |

指令数取自 `post_upgrade` 的 `performance_counter(0)` 差值；升级 cycles 主要是安装 Wasm 的费用。stable 的起点约 112 MiB：认证树 64 MiB 的定长数组，加上各虚拟内存至少占用的一个 8 MiB 分配桶；名称表每个名称约 170 字节。生产环境另有每次注册约 340 字节的收费操作，以及每次权属变化约 150 字节的事件和回执，按每个名称 0.6–0.7 KB 估算，1,000 万名称约 6–7 GB，远低于 256 GiB 的地址空间。一次转移重算一个桶和 20 个路径节点，名称从 1,000 增加到 1,000 万只多约 13% cycles。响应字节包含证书和成功 Result 封装；单次 64 名称查询的 host 耗时 11–25 ms，含 PocketIC 开销，不代表主网延迟或吞吐。1,000 万名称样本还验证了满容量时注册、认领的本地拒绝和双方授权转移。上限取已实测规模，提高前须重新测量存储和写入成本。

2026-10-02 `handle_cycles_profile` 用同一 host 程序及 user、ledger Wasm，对比 schema 6 与 schema 7 的 handle（256 条旧名，逐步注册到 17 个活跃名称）：

| 项目                            |            schema 6 |            schema 7 |
| ------------------------------- | ------------------: | ------------------: |
| 首次注册 cycles                 |          22,700,188 |          22,689,030 |
| 已有 8 次注册后的新注册 cycles  |          22,803,734 |          22,761,180 |
| 已有 16 次注册后的新注册 cycles |          22,919,303 |          22,859,037 |
| 同一请求重放 cycles             | 8,358,503–8,429,106 | 8,355,829–8,428,322 |
| 17 个活跃名称的升级 cycles      |       3,308,105,352 |       3,371,517,203 |
| Wasm 字节                       |           1,611,468 |           1,642,673 |

注册 cycles 下降 0.05%–0.26%，重放基本持平；新增的恢复保护、回执和容量检查使 Wasm 增加 31,205 字节，小规模升级费用增加约 1.9%。cycles 只统计 handle，升级费用包含 Wasm 安装成本，不能代替 hook 指令数。`handle_scale_profile` 另以公开接口完成 `1,000 旧名 + 17 活跃`、`10,000 旧名 + 17 活跃`、`1,000 旧名 + 1,017 活跃` 三组写入、转移和重复升级；最后一组注册约 24.5M cycles、转移约 16.3M cycles。2026-09-25 的 schema 6 规模样本见 Git 历史。

## 部署流程

### 初始化参数

| `HandleInit` 字段    | 要求                                                                                                                                                                                                                             |
| -------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `environment`        | 与各 `dmsg_user` 的 `UserInit.environment` 相同，生产为 `Production`。初始化后不可修改                                                                                                                                           |
| `issuer_namespace`   | 与各 `dmsg_user` 的 `UserInit.issuer_namespace` 相同。初始化后不可修改                                                                                                                                                           |
| `user_homes`         | 至少一个 `dmsg_user` canister ID；之后只能用 `admin_add_user_home` 追加，最多 256 个，分配器指纹不能相同                                                                                                                          |
| `registration_homes` | `user_homes` 中当前接收新账户的 home，客户端从中随机选择；之后由 controller 或 governance 用 `admin_set_registration_homes` 整体替换，空列表关闭注册                                                                             |
| `ledger`             | PANDA 账本，须为支持 ICRC-2 与 ICRC-3 `icrc3_get_blocks` 的 DFINITY ICRC 账本；生产为 `druyg-tyaaa-aaaaq-aactq-cai`（[sns_canister_ids.json](../../sns_canister_ids.json) 的 `ledger_canister_id`）。初始化后不可修改            |
| `ledger_fee`         | 账本当前的 `icrc1_fee`（2026-10-06 主网 PANDA 账本为 10,000），必须小于 100 PANDA；之后用 `update_ledger_fee` 维护                                                                                                               |
| `revenue`            | 直接接收注册费的 ICRC 账户，例如 ICPanda DAO 多签钱包；之后由 controller 或 governance 用 `admin_set_revenue` 替换，只影响新操作                                                                                                 |
| `max_pending`        | 全局未决扣款上限，初始化要求 1–10,000（后续可通过 `admin_set_limits` 调整为 0–100,000，设 `0` 暂停新注册） |
| `governance`         | 除 controller 外可以执行管理方法的 SNS governance canister；生产为 `dwv6s-6aaaa-aaaaq-aacta-cai`（[sns_canister_ids.json](../../sns_canister_ids.json) 的 `governance_canister_id`），本地可填部署者 principal。初始化后不可修改 |

`user_homes`、`ledger`、`governance` 和 `revenue.owner` 不能是匿名或管理 canister principal，`revenue.owner` 也不能是本 canister（handle 没有出金方法）；在 `Production` 环境下，`revenue` 也不允许设为 `governance` 的默认子账户（`subaccount = null` 或全零 32 字节），防止资金锁死在治理默认账户。`issuer_namespace` 须通过与 `dmsg_user` 相同的格式校验，参数不合法时安装失败。每个 `dmsg_user` 的 `UserInit.handle_canister` 都必须指向本 canister。两者互相引用，所以先创建 canister ID，再分别安装。

### 步骤

以下命令在仓库根目录执行，以主网环境 `-e ic` 为例（按 principal 调用其他 canister 时用 `-n ic`）；本地开发去掉该参数。

1. 在待部署的提交上完成验证。脚本会构建 release Wasm，并核对 Candid、协议向量和 PocketIC 回归；工作区应没有未提交的改动：

   ```sh
   POCKET_IC_BIN=/path/to/pocket-ic make test-dmsg
   ```

2. 创建 `dmsg_user`、`dmsg_handle`，以及 `UserInit` 引用的其他 canister ID：

   ```sh
   icp canister create dmsg_user -e ic
   icp canister create dmsg_handle -e ic
   ```

3. 以 `handle_canister = $(icp canister status dmsg_handle -e ic --id-only)` 安装 `dmsg_user`，其他字段见 [dmsg_user](../dmsg_user/README.md)。

4. 生产安装使用打 `canisters-v*` tag 后 [canisters-release.yml](../../.github/workflows/canisters-release.yml) 发布的 `dmsg_handle.wasm.gz`，不用本地 `icp deploy` 构建：本地构建虽然按 canisters-release.yml 的步骤进行，但工具版本和构建环境不同，模块哈希不一致，而交给 SNS 后投票者要按 release 产物核验升级。核对产物、查询账本手续费，然后安装：

   ```sh
   sha256sum dmsg_handle.wasm.gz
   icp canister call -n ic druyg-tyaaa-aaaaq-aactq-cai icrc1_fee '()' --query
   USER_HOME=$(icp canister status dmsg_user -e ic --id-only)
   icp canister install dmsg_handle -e ic --wasm dmsg_handle.wasm.gz --args "(record {
     environment = variant { Production };
     issuer_namespace = \"<与 dmsg_user 相同的 issuer_namespace>\";
     user_homes = vec { principal \"$USER_HOME\" };
     registration_homes = vec { principal \"$USER_HOME\" };
     ledger = principal \"druyg-tyaaa-aaaaq-aactq-cai\";
     ledger_fee = <icrc1_fee> : nat;
     revenue = record { owner = principal \"<多签钱包 ID>\"; subaccount = null };
     max_pending = 1000 : nat32;
     governance = principal \"dwv6s-6aaaa-aaaaq-aacta-cai\";
   })"
   icp canister status dmsg_handle -e ic
   ```

   `sha256sum` 须与同一 release 的 `dmsg_handle.wasm.gz.<sha256>.txt` 一致；安装 gzip 产物后，`icp canister status` 显示的模块哈希也是这个值。release 用 `gzip -n` 打包，同一 Wasm 重复打包得到相同哈希。记录模块哈希和 controllers。本地开发可用 `icp deploy dmsg_handle --args …`。

5. 由 controller 导入并封存旧名快照，步骤见下文“迁移流程”，在交给 SNS 之前完成。封存前注册返回 `LegacyWriteDisabled`、认领返回 `VersionConflict`。没有旧名的本地或测试部署也要封存一个空快照：

   ```sh
   ZERO=$(printf '\\00%.0s' $(seq 32))
   ID=$(printf '\\01%.0s' $(seq 32))
   icp canister call dmsg_handle begin_legacy_snapshot "(record {
     source_canister = principal \"$(icp identity principal)\";
     snapshot_id = blob \"$ID\";
     freeze_version = 0 : nat64;
     event_tip = blob \"$ZERO\";
     count = 0 : nat64;
     entries_digest = blob \"$ZERO\";
   })"
   icp canister call dmsg_handle seal_legacy_snapshot '()'
   ```

   空快照的 `entries_digest` 必须是 32 个零字节；`snapshot_id` 任意非零，`source_canister` 可以是任意非匿名、非管理 canister 的 principal。

6. 客户端配置的 `handle` 填本 canister：生产环境写在 `dmsg` 内置的 [production.toml](../dmsg_client/production.toml) 中，其他部署写在 dmsg home 的 `config.toml`；user home 从本 canister 的 `user_homes` 读取，`user_homes` 配置项只作钉定，见 [dmsg_cli](../dmsg_cli/README.md)。

7. 部署后检查：`get_handle_config` 与安装参数一致；`snapshot_progress` 显示已封存且 `imported` 等于快照 `count`；`resolve_handle_certified` 的证书能通过客户端验证。

8. 核对系统与品牌保留名拦截：`admin`、`support`、`official`、`system`、`help`、`security` 等通用职能名及 `dmsg` 前缀已内置于 `RESERVED_SYSTEM_HANDLES`，普通注册会直接返回 `Forbidden`（无法通过 `register_handle` 注册），可用 `is_handle_reserved` 确认。若需为官方账户启用未在保留表中的其他品牌/业务名称，再走正常注册流程，费用直接进入收入账户。

9. 主网验收：用测试账户通过客户端注册一个 7 字节以上的名称，核对账本区块和 `get_handle_operation`，并在客户端验证 `resolve_handle_certified`；核对收入账户收到 `price − ledger_fee`、handle 自己的账户余额为 0；完成一次真实的旧名认领和一次测试账户之间的转移。

### 交给 SNS

迁移封存和主网验收完成后再交给 SNS。旧名约 200 条，一批即可导入，在交接前由 controller 完成，可以免去必须依次执行的提案。

1. 把 SNS root（`d7wvo-iiaaa-aaaaq-aacsq-cai`，[sns_canister_ids.json](../../sns_canister_ids.json) 的 `root_canister_id`）加为 controller，再提交 `RegisterDappCanisters` 提案登记 handle，模板见 [proposal-467.sh](../../proposals/proposal-467.sh)。通过后用 `icp canister status dmsg_handle -e ic` 核对 controllers：SNS root 应是唯一的 controller；团队 controller 若仍在，用 `icp canister settings update dmsg_handle -e ic --remove-controller <principal>` 移除。
2. 提交 `AddGenericNervousSystemFunction` 提案登记通用函数，目标和验证方法都在 handle canister 上。登记时须填写 `topic`；quill 不支持该字段，用 `icp canister call -n ic` 调用 governance 的 `manage_neuron` 提交，参数模板见 [proposal-452.sh](../../proposals/proposal-452.sh)（当时用 dfx 提交）。建议的主题：

   | 目标方法                       | 验证方法                                | 主题                                                   |
   | ------------------------------ | --------------------------------------- | ------------------------------------------------------ |
   | `update_ledger_fee`            | `validate_update_ledger_fee`            | `ApplicationBusinessLogic`                             |
   | `admin_set_registration_homes` | `validate_admin_set_registration_homes` | `ApplicationBusinessLogic`                             |
   | `admin_set_limits`             | `validate_admin_set_limits`             | `CriticalDappOperations`（关键主题）                   |
   | `admin_set_home_paused`        | `validate_admin_set_home_paused`        | `CriticalDappOperations`（关键主题）                   |
   | `admin_retire_unknown`         | `validate_admin_retire_unknown`         | `CriticalDappOperations`（关键主题）                   |
   | `admin_set_revenue`            | `validate_admin_set_revenue`            | `CriticalDappOperations`（关键主题）                   |
   | `admin_add_user_home`          | `validate_admin_add_user_home`          | `CriticalDappOperations`（关键主题）                   |
   | `prune_handle_history`         | 无（维护清理，也可由 controller 调用）  | `ApplicationBusinessLogic`（按需登记）                 |
   | `begin_legacy_snapshot`        | `validate_begin_legacy_snapshot`        | `CriticalDappOperations`（关键主题，交接后仍需迁移时） |
   | `import_legacy_handles`        | `validate_import_legacy_handles`        | 同上                                                   |
   | `seal_legacy_snapshot`         | `validate_seal_legacy_snapshot`         | 同上                                                   |

3. 之后用 `ExecuteGenericNervousSystemFunction` 提案执行，载荷是目标方法的 Candid 参数，可用 `didc encode -d src/dmsg_handle/dmsg_handle.did -m <method> '<参数>'` 生成；迁移计划中的 `candid_hex` 可直接作为载荷。
4. 升级改用 `UpgradeSnsControlledCanister` 提案，Wasm 用 release 产物，`canister_upgrade_arg` 留空（`post_upgrade` 不读参数）；SNS 默认先停止 canister 再升级。

- 提交提案时 SNS 调用验证方法，按当前状态预演；有先后依赖的提案（导入批次、封存）要等前一个执行后再提交。导入批次带有快照位置，提前提交的后续批次在验证时即返回 `VersionConflict`。SNS 通用函数的载荷上限为 70,000 字节，导入批次提交前须确认 `candid_hex` 解码后不超过该大小。
- 执行时 SNS 只判断调用是否得到回复，不解析返回的 `Result`。执行后用 `snapshot_progress`、`get_handle_config` 或账本记录确认结果。

### 运维与升级

- 新增 `dmsg_user` 分片时，先以相同的 `environment`、`issuer_namespace` 和 `handle_canister` 安装新 home，再由 controller 或 governance 调用 `admin_add_user_home(home)`；`validate_admin_add_user_home` 可预演并显示新 home 的分配器指纹。加入前，该 home 的账户注册、认领或转移名称返回 `NotFound`。已有 home 不能移除，它分配的账户仍要靠它路由。
- 账本手续费变化时，由 controller 或 governance 调用 `update_ledger_fee(fee)`，新值仍须小于 100 PANDA。它只影响新订单：已有操作保留原金额、fee、memo 和账本时间，客户端按新配置重新准备报价。
- 注册费直接进入收入账户。更换时由 controller 或 governance 调用 `admin_set_revenue(account)`，`validate_admin_set_revenue` 预演并显示当前账户。它只影响新操作：已发出扣款的操作保留原 `payee`，重试与对账都按它核对。owner 不能是本 canister：handle 没有出金方法，转入自己账户的 PANDA 无法再转出。

  收入账户选 SNS 国库时，用 governance 的 `token-distribution` 子账户 `f6cc24dd368235dbdf2b3c792e399ac10f00a0003373de6d0960ae55ca873ebb`（与 luckypool 的 `admin_collect_tokens` 相同）。`Production` 环境下代码会直接拒绝 `governance` 的默认账户（`subaccount = null` 或全零 32 字节），非生产环境 `validate_admin_set_revenue` 也会附加警告，防止转入的 PANDA 无法再转出。

- 交给 SNS 前，由 controller 升级。支持 schema 12 原地升级以及从 schema 10 / 11 增量迁移到 schema 12（其他 schema 直接失败）。先停止 canister，让在途的账本回调完成，再用 release 产物升级、启动并查看日志：

  ```sh
  icp canister metadata dmsg_handle candid:service -e ic > deployed.did
  didc check dmsg_handle.did deployed.did
  icp canister stop dmsg_handle -e ic
  icp canister install dmsg_handle -e ic --mode upgrade --wasm dmsg_handle.wasm.gz
  icp canister start dmsg_handle -e ic
  icp canister logs dmsg_handle -e ic
  ```

  `dmsg_handle.did` 取自同一 release，停止 canister 前先用 `didc check` 确认新接口兼容已部署的接口。`icp canister install` 升级前还会比较新 Wasm 内嵌的 `candid:service` 与已部署的接口，不兼容时停下，不要用 `--yes` 跳过。升级不传参数：`post_upgrade` 不读取参数，不要重新提供 `HandleInit`，它不会修改配置。日志中的 `handle_upgrade` 记录本次 schema 迁移状态、名称数与 `performance_counter(1)` 指令数；若 `migration_pending = true`，后台定时器会分批完成剩余迁移，也可经 `handle_stats` 观察或由管理员调用 `prune_handle_history` 推进。若升级打断了扣款，操作停在 `Charging` 或 `ChargeUnknown`，由付款人 `commit_handle` 或非匿名调用者 `reconcile_handle_charge` 恢复。

- 升级成本与名称数无关，实测约 4B cycles（主要是安装 Wasm），升级前确认余额。

## 迁移流程

旧名称来自两个冻结后的旧 canister（ID 见 [ic.ids.json](../../.icp/data/mappings/ic.ids.json)，以盘点结果为准）：

| 来源               | 快照范围      | 每行内容                                                                                            |
| ------------------ | ------------- | --------------------------------------------------------------------------------------------------- |
| `ic_message`       | `Names`       | `(名称, owner, 名称账户 principal)`；页上下文为旧名称区块的 `(next_block_height, next_block_phash)` |
| `ic_name_identity` | `Authorities` | `(名称, 名称账户 principal, [(principal, role)])`，在 seal 时固定                                   |

角色表中 `role = 1`（名称账户 owner）的 principal 成为 `frozen_admins`；`role = 0` 的普通成员和 `role = -1` 的停用者不能认领。冻结与快照的服务端合同见 [legacy_freeze_zh.md](../../docs/protocol/legacy_freeze_zh.md)。

### 步骤

1. **盘点**：用 [legacy-inventory.mjs](../dmsg_legacy/scripts/legacy-inventory.mjs) 确认两个来源的 canister ID、模块哈希、controllers 和名称数量，见 [旧部署只读盘点](../../docs/legacy_inventory_zh.md)。

2. **冻结来源**：冻结的是 `ic_message`、三个 `ic_message_channel`、`ic_message_profile` 和 `ic_name_identity`，它们都使用同一个 cutover ID（`openssl rand -hex 32`，只生成一次）。这些 canister 只由 SNS root 控制，冻结调用只接受 controller 或 SNS governance：

   1. 用 `UpgradeSnsControlledCanister` 提案把它们升级到同一个 canisters release 的产物，模板见 [proposal-480.sh](../../proposals/proposal-480.sh)，不带升级参数。SNS 先停止 canister 再升级，旧模块发起的调用在升级前结束。升级后 `legacy_status` 应显示 `mode = Active`、`baseline_needed = true`。
   2. 用 [legacy-inventory.mjs](../dmsg_legacy/scripts/legacy-inventory.mjs) 重新盘点，再用 [legacy-freeze-inputs.mjs](../dmsg_legacy/scripts/legacy-freeze-inputs.mjs) 生成计划输入的草稿，`release 目录` 是从该 release 下载的 `.wasm.gz` 及其 `.txt`：

      ```sh
      node src/dmsg_legacy/scripts/legacy-freeze-inputs.mjs <inventory.json> <release 目录> <release tag> <输出目录>
      ```

      `targets.json` 绑定 release 模块的 SHA-256。`baseline.json` 的 `unresolved` 列出每个 canister 待确认的事项：盘点到的模块是否已是 release 模块，升级时是否没有在途写入。逐条确认，在 `evidence_ref` 填入升级提案，再删除该条。清空之前计划工具拒绝生成计划：

      ```sh
      node src/dmsg_legacy/scripts/legacy-freeze-plan.mjs <输出目录>/targets.json <输出目录>/baseline.json <cutover hex> freeze-plan.json
      ```

   3. 为每个 canister 的 `admin_legacy_acknowledge_baseline`、`admin_legacy_drain`、`admin_legacy_seal` 各登记一个通用函数，按需再登记 `admin_legacy_resolve`。验证方法是同名的 `validate_admin_legacy_*`，主题 `CriticalDappOperations`，模板见 [proposal-452.sh](../../proposals/proposal-452.sh)。验证方法是同参数的 query，按当前状态预演，任何人都可以调用。
   4. 以 `ExecuteGenericNervousSystemFunction` 按计划顺序执行，载荷是计划中的 `candid_hex`：全部 acknowledge → 全部 drain → 等每个 canister 的 `legacy_status` 显示 `pending = 0` → 全部 seal。`pending` 不归零时，`validate_admin_legacy_seal` 列出阻塞的操作（编号、方法、开始时间，不含调用者和参数）；中断或结果未知的操作核对后用 `admin_legacy_resolve` 核销。seal 后名称注册与转移停止，`ic_name_identity` 固定角色表，旧业务写入不再开放。

3. **采集快照证明**：

   ```sh
   node src/dmsg_legacy/scripts/legacy-name-proofs.mjs --source <ic_message ID> --identity <ic_name_identity ID> --output name-proofs.json
   ```

   [legacy-name-proofs.mjs](../dmsg_legacy/scripts/legacy-name-proofs.mjs) 用一次性生成的 Ed25519 身份分页调用两个来源的 `legacy_snapshot`（update，每页最多 64 条），由 [@dmsg/legacy](../dmsg_legacy/src/snapshot.ts) 的 `collectSnapshot` 逐页验证 ingress 的 `request_status` 证书、范围、游标和滚动摘要。输出 `{ "names": [...], "authorities": [...] }`，其中 `args`、`nonce`、`requestId`、`certificate`、`reply` 为小写 hex。`--host` 默认 `https://icp-api.io`，只接受 HTTPS（回环地址的本地副本除外）。它只调用 `legacy_snapshot`，不改变任何服务；输出文件不覆盖已有文件，权限为 0600。

4. **生成导入计划**（离线执行，不联网、不签名）：

   ```sh
   node src/dmsg_legacy/scripts/legacy-name-plan.mjs \
     --input name-proofs.json \
     --root-key-hex <IC 根公钥 DER 的 hex> \
     --source <ic_message ID> \
     --identity <ic_name_identity ID> \
     --count <盘点得到的名称数> \
     --cutover-hex <cutover ID 的 hex> \
     --output name-plan.json
   ```

   [legacy-name-plan.mjs](../dmsg_legacy/scripts/legacy-name-plan.mjs) 逐页核对证书、调用者、范围、游标、ReadOnly 状态和 cutover，要求页数据闭合、名称数等于 `--count`（不接受空快照），角色表中的每个名称都能对应到名称快照。然后生成：

   - 按名称排序的 `LegacyReservation`；owner 是名称账户且没有冻结管理员的条目标为隔离。
   - `entries_digest`：从 32 个零字节开始，逐条计算 `digest("dmsg/legacy-entry/v1", (前值, entry))`。
   - `snapshot_id`：由来源与身份服务 ID、两边的冻结 epoch、cutover ID、旧名称区块 tip 和 `entries_digest` 派生；`event_tip` 为旧名称区块 tip，`freeze_version` 为名称来源的冻结 epoch。

   输出格式为 `dmsg-legacy-name-plan/1`，包含一次 `begin_legacy_snapshot`、每 256 条一次 `import_legacy_handles(snapshot_id, offset, entries)` 和一次 `seal_legacy_snapshot`，参数均为 Candid hex，`offset` 是该批第一条在快照中的位置。输出文件不覆盖已有文件，权限为 0600。

5. **审核计划**：核对 `count`、`quarantined` 名单、`snapshot`（快照 ID）和调用顺序，与盘点及冻结记录一致后再提交。隔离名称会永久保留，须确认团队和品牌名称（如 `panda`、`dmsg`、`icpanda`、`anda`）不在 `quarantined` 名单中。封存前发现问题可以重装 handle 后重新导入，封存后无法补救。

6. **提交**：按计划顺序逐条提交，每步后查询 `snapshot_progress`。controller 可直接调用，提交前可用对应的 `validate_*` 预演；由 SNS 管理时，每条调用作为一个通用函数提案，等前一条执行后再提交下一条（见“交给 SNS”）。

   ```sh
   icp canister call -e ic dmsg_handle <method> <candid_hex> --args-format hex
   ```

   三个入口都可安全重试：同一快照重复 `begin` 返回成功；导入批次中位于已导入位置的条目必须与已存条目完全相同，作为重放跳过，新条目必须从当前位置开始并按名称递增；`offset` 超过当前进度的批次返回 `VersionConflict`，不会留下缺口；一批中任何条目校验失败则整批不写入；重复封存返回当前进度。一个实例只接受一个快照，已开始后提交不同快照返回 `IdempotencyConflict`，封存后不能再导入。

7. **封存后核对**：`snapshot_progress` 显示 `sealed`，`imported` 等于 `count`，`rolling_digest` 等于 `entries_digest`。此后开放新注册和认领。

### 用户认领

用户以冻结记录里的旧身份登录桌面客户端，运行 `dmsg handle claim <name>`：登录身份须是旧 owner（owner 是名称账户时，须是它的冻结管理员）。客户端先用 `snapshot_progress`、`get_legacy_reservation` 预检，再构造 `ClaimLegacy` 意图，由账户设备批准后以该登录调用 `claim_legacy_handle`；结果为版本 1 的 `HandleRecord`。传输失败或结果未知时重试原请求，被明确拒绝后才重新准备。实现见 [handle.rs](../dmsg_client/src/handle.rs)。

### 不迁移的内容

- 不续写旧名称区块链。新事件链从零摘要开始，每条事件记录快照 ID，快照保存旧区块 tip 作为来源上下文。
- 旧 `ic_message` 的 PANDA 余额、在途扣款和 allowance 不会转移，handle 也不使用对旧服务的 allowance；新注册需要对 handle 重新 approve。
- 未认领的旧名没有期限，永久预留。

## 当前限制

- 隔离名称（`quarantined`）没有解除或处置接口。这类名称在旧系统中由名称账户自己持有，冻结角色表里又没有 role 1 的管理员，没有人能证明控制权；认领返回 `Locked`，名称永久保留。
- 每个实例只能导入一个旧快照；更换快照需要新实例。
- 单实例默认上限为 100,000,000（1 亿）活跃名称（治理可配至 500,000,000，默认新装实例 16 MiB 分配桶地址空间 512 GiB；旧 8 MiB 分配桶实例为 256 GiB）；历史 PocketIC 仅在 schema 9 上实测至 1,000 万，更高规模前须重跑容量 profile，跨 canister 名称分片尚未实现。
- `ChargeUnknown`（或因升级中断的 `Charging`）不会自动超时释放；超过 `unknown_retire_after_ms`（≥ 25 小时）且链下确认未扣款后，可由治理经 `admin_retire_unknown` 退役并释放锁。
- 生产环境升级到 schema 12 后需通过 `handle_stats` 确认 `migration_pending = false`，之后再按计划将客户端从 `get_handle_config` 迁移到 `get_handle_config_certified`。

## 实现

| 文件                  | 内容                                                                            |
| --------------------- | ------------------------------------------------------------------------------- |
| `src/api.rs`          | Candid 入口、默认拒绝 `inspect_message`、预解码 `guard`、注册扣款状态机、认领、转移、快照导入、治理入口与 `validate_*` 预演 |
| `src/store.rs`        | schema 12 稳定表、冷热拆分、配置缓存、增量迁移、`EXPIRY` 清理、认证根与回执/op key |
| `src/calls.rs`        | 扣款调用 `ChargeGuard`、出站授权 `AuthGuard` 与有界内存限流表 `RateState` |
| `src/stable_codec.rs` | 兼容 CBOR 冷配置、定长 `HotState` / `FixedHandleRecord` / `EXPIRY` 键及紧凑 `CompactEvent` |

选择依据参考 ICP 官方的 [Stable structures](https://docs.internetcomputer.org/languages/rust/stable-structures/)、[消息执行原子性](https://docs.internetcomputer.org/references/message-execution-properties/)和[性能测量建议](https://docs.internetcomputer.org/guides/canister-management/optimization/)。

## 验证

```sh
cargo test -p dmsg_handle
POCKET_IC_BIN=/path/to/pocket-ic bash scripts/test-dmsg.sh
POCKET_IC_BIN=/path/to/pocket-ic \
  cargo test --locked --release -p dmsg_integration --features pocketic-tests \
  --test control_plane handle_active_name_capacity_profile -- --ignored --nocapture
```

容量 profile 须用 release 模式：1,000 万档在宿主机构建名称表和认证树约需 2.5 分钟，并向 PocketIC 上传约 1.7 GiB 的 stable memory。`handle_scale_profile`、`handle_cycles_profile` 用同样方式显式运行。`cargo test -p dmsg_runtime` 覆盖认证树的存在证明、桶内前后与中间的不存在证明、空桶与空子树，以及重算后根哈希不变。[handle.rs](../../tests/dmsg_integration/tests/control_plane/handle.rs) 与相关 PocketIC 回归覆盖：

- allowance 不足、临时失败和明确拒绝后立即释放名称、账户和全局额度，作废操作 ID 的重放；手续费和收入账户的更新只影响新操作，已发出的扣款按原收款账户重试。
- 并发注册只扣一次，额度提前拒绝，锁、事件日志和认证树的升级恢复，未知扣款跨时间和升级不释放名称。
- 成功或拒绝的扣款回复到达前升级，执行中的重试与对账互斥，账本去重窗口过期后的并发对账，付款账户、收款账户、金额、memo、时间戳或 spender 不符的对账证据被拒绝。
- 快照批量导入失败不部分写入、重叠导入重试、跳过前一批的导入被拒绝、冻结管理员与隔离名称、匿名管理员拒绝。
- 认领回执跨转移和升级重放，双方授权过期（各十分钟）与并发转移，任一方经 `get_handle_authorization` 读取授权截止时间，`account_handles` 随认领和转移更新，名称包含与不存在证明（含尚无名称时的空树证明，旧名预留不进入认证树）及查询批量上限。
- 账户按 ID 指纹路由到所属 user home：未登记 home 的账户返回 `NotFound`，追加 home 后同一操作成功，跨 home 转移在两边分别核对授权；`admin_add_user_home` 的权限、幂等与预演。
- governance 执行快照导入、封存、手续费更新和收入账户设置，非管理者被拒绝；`validate_*` 按当前状态预演且不改状态，提前提交的后续导入批次在验证和执行时都被拒绝；注册费直接进入收入账户，handle 余额保持为 0，收入账户不能是 handle 自己或匿名 principal。

测试账本只模拟 allowance 校验与扣减、固定参数去重和 sender 时间窗口；`approve_test` 只用于测试设置，不模拟真实 approve 的手续费和事件。名称导入工具由 [snapshot-gateway.test.ts](../dmsg_legacy/tests/snapshot-gateway.test.ts) 覆盖（`pnpm --dir src/dmsg_legacy test`），需要 `DMSG_LEGACY_RELEASES` 指向已核对的旧发布工件；导入摘要另由 `dmsg_protocol` 与 `@dmsg/legacy` 的固定值测试核对。

2026-10-06 在 schema 9（stable 认证树与多 user home）上完整运行 `scripts/test-dmsg.sh` 通过，包括 Rust 单元与文档测试、Clippy `-D warnings`、Wasm/Candid 比对、跨语言协议向量、106 项 PocketIC 回归（`control_plane` 102 项、`directory` 4 项）和 26 项 SDK 测试；`dmsg_app` 的类型检查与 172 项单元测试也通过，其中名称分桶与 Rust 的固定向量一致。`handle_active_name_capacity_profile` 以 release 模式单独运行通过（1,000–1,000 万名称）；`handle_scale_profile`、`handle_cycles_profile` 未在 schema 9 上运行。部署流程的命令已在隔离的 dfx 0.32.0 本地副本上实测：按 release.yml 的步骤（Candid 元数据、shrink、wasm-opt、gzip）打包后以新参数安装，模块哈希等于 gzip 产物的 SHA-256；空快照封存；`validate_admin_add_user_home` 预演与 `admin_add_user_home`；证书查询；国库子账户的收入提取命令（本地没有账本，返回 `Unavailable`）；`didc check` 后以 `--yes` 升级并输出 `post_upgrade` 日志。转账行为由 PocketIC 回归覆盖。主网部署、SNS 提案流程和名称导入工具的 e2e 未运行。

2026-10-11 改用 icp-cli 后，在 icp 1.6.0 本地网络上重新演练了上述命令：以 `recipes/rust.hbs` 的构建产物带新参数（含 `registration_homes`）安装，模块哈希等于 gzip 产物的 SHA-256；空快照封存；hex 参数的查询；停止后不带参数升级，通过 icp 的 Candid 兼容检查并输出 `handle_upgrade` 日志；`icp deploy` 升级；快照创建与恢复。`admin_add_user_home`、证书查询和收入提取命令未在 icp 下重跑。
