# membership

dMsg 部署中共享的 PANDA 会员服务。用户用自己的 PANDA SNS 神经元为某个产品的一期订阅申请全额抵扣。membership 负责三件事：核验神经元资格；保证同一神经元在所有产品中同一时间只支撑一份权益；把持久的产品决定交给产品 adapter 执行。它不收现金、不托管神经元，也不解释产品套餐。

完整接口见 [membership.did](membership.did)。公开合同见 [commerce v2](../../docs/protocol/commerce.md)；类型见 [integration_membership](../dmsg_types/src/integration_membership.rs) 与 [membership](../dmsg_types/src/membership.rs)；报价、条款与回执校验等纯规则见 [integration](../dmsg_protocol/src/integration.rs) 与 [commerce_v2](../dmsg_protocol/src/commerce_v2.rs)。

## 架构设计

### 组件关系

```mermaid
flowchart LR
  APP["dMsg 客户端 / 产品客户端<br/>以列在神经元上的 principal 调用"] -- "quote / request / advance / apply<br/>cancel / reconcile / certify" --> M["membership"]
  M -- "read_integration_configuration" --> C["dmsg_commerce<br/>（申请所在 home 的实例）"]
  M -- "verify_billing_offer" --> Q["报价权威"]
  M -- "authorize_product_billing" --> B["受益权威（与 user_home 同源时合并）"]
  M -- "verify_application_authorization" --> U["dmsg_user"]
  M -- "reserve / release / apply<br/>get_product_decision" --> P["产品 adapter"]
  P -- "get_panda_claim_for_product<br/>refresh_panda_claim / refresh_panda_claim_lease" --> M
  M -- "get_neuron" --> G["PANDA SNS governance"]
  M -- "list_sns_canisters" --> R["SNS root"]
  M -- "icrc1_decimals" --> L["PANDA ledger"]
  GOV["governance（SNS 提案）"] -- "费率、服务配置、限额、暂停、退役" --> M
  OWN["神经元持权主体（如 owner）"] -- "refresh_neuron_claim" --> M
  ANY["非匿名调用者"] -- "sweep / verify" --> M
```

| 组件                 | 与 membership 的关系                                                                                                                       |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| `dmsg_commerce`      | 保存应用与产品注册。dMsg 账户产品的报价权威和 adapter 都是 commerce：它接受 PANDA 决定，并在续期资源租约时调用轻量的 `refresh_panda_claim_lease` |
| `dmsg_user`          | 申请所在的 user home，核验 dMsg 账户设备对申请条款的批准；也是 dMsg 账户的受益权威，确认个人账户的产品授权                                 |
| 外部产品（TokenList） | 自己实现报价权威、受益权威和 adapter，与 dMsg 使用同一套产品协议，参见 [account product 示例](../../examples/dmsg-account-product/README.md) |
| PANDA SNS            | governance 提供神经元事实，root 和 ledger 用来核验 SNS 配置；governance 同时是本 canister 的治理主体                                      |
| 客户端               | 以列在神经元上的 principal（申请中的 `actor`，例如 NNS dapp 中添加的热键）调用申请方法，同时由 dMsg 账户设备批准                          |

### 接口与调用者

| 类别     | 方法                                                                                                                    | 调用者                                                                           |
| -------- | ----------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------- |
| 治理     | `set_admission_pause`、`configure_panda_service`、`schedule_panda_rate`、`admin_set_limits`、`admin_set_home_paused`、`admin_retire_applying` | controller 或 `governance`                                                       |
| 提案预演 | 以上每个方法的 `validate_*`，参数相同                                                                                   | 任何人（query）                                                                  |
| 申请     | `quote_panda_subscription`                                                                                              | 任何非匿名 caller，调用者成为条款中的 `actor`                                    |
|          | `request_panda_claim`、`advance_panda_claim`、`apply_panda_claim`                                                       | 条款中的 `actor`（`apply_panda_claim` 合并申请与立即激活）                       |
| 恢复     | `cancel_panda_application`、`reconcile_panda_claim`、`refresh_panda_claim`、`certify_panda_claim`                       | `actor` 或产品 adapter                                                           |
|          | `refresh_panda_claim_lease`                                                                                             | `actor` 或产品 adapter（仅返回约 100 B 的 `PandaClaimLease`）                    |
|          | `refresh_neuron_claim`                                                                                                  | 神经元上任意仍持权 principal（如移除 hotkey 后的 owner），不泄露账户详情         |
| 查询     | `get_panda_claim`、`panda_claim_certificate`                                                                            | `actor` 或产品 adapter（query）                                                  |
|          | `get_panda_claim_for_product`                                                                                           | 产品 adapter（update，供跨 canister 调用取得共识结果）                           |
|          | `panda_operations`                                                                                                      | 非匿名 caller 只得到自己是 `actor` 或 adapter 的记录；`governance` 可分页全部    |
| 维护     | `verify_sns_configuration`、`sweep_panda_commitments`                                                                   | 任何非匿名 caller（`inspect_message` 对未过期/空 sweep 冷却期直接拒收）          |
| 统计/策略 | `membership_stats`、`membership_policy`、`panda_service`                                                               | 任何人（query）                                                                  |

### 申请生命周期

```mermaid
stateDiagram-v2
  [*] --> Checking: request_panda_claim
  Checking --> Rejected: 已知不合格 / 产品拒绝预留
  Checking --> Cancelled: cancel / 申请截止
  Checking --> Applying: advance_panda_claim
  Applying --> Active: 回执 Applied
  Applying --> Rejected: 回执 Rejected
  Active --> Terminated: 已知不合格
  Active --> Released: 到达 E
  Terminated --> Released: 已发租约到期
```

1. **报价**：`quote_panda_subscription(offer, user_home, approving_account, neuron_id)` 从该 home 的 commerce 读取应用与产品注册，请报价权威用 `verify_billing_offer` 确认账单，再按当前费率生成 `PandaQuote`。门槛 `required_stake_e8s = ceil(amount_usd_micros × 100 × r_num / r_den)`，只在最后取整一次；`application_deadline_ms = min(报价时间 + 24 小时, offer.expires_at_ms)`。报价不预留任何东西。
2. **申请**：`actor` 提交 `PandaClaimRequest`，包含报价条款、dMsg 账户设备对条款摘要 `panda_application_hash(terms)` 的批准，以及产品授权请求。membership 先做纯本地校验（包括 `r_num` 边界、期限、跨子网 10 秒时钟容差与 home 暂停状态），再读取注册、按原报价时间重算报价并核对费率仍是当前政策；随后确认授权——当受益权威 `authority_canister == user_home` 时仅发一次 `authorize_product_billing`（同时校验 `operator == actor`），否则并发调用 `authorize_product_billing` 与 `verify_application_authorization`。最后一次等待结束后，在同一条消息内检查神经元占用、存储容量、`max_claims` 和每小时申请数，写入 `Checking`。随后先核验神经元资格，不合格直接 `Rejected` 而跳过 adapter 预留；合格或暂不可核验时再向产品 adapter 调用 `reserve_product_billing`（预留区间到申请截止为止）。claim ID 由 `(membership, app_id, offer.operation_id)` 决定：同一条款重试返回原记录，不同条款返回 `IdempotencyConflict`。
3. **激活**：首次合格观察后即可、申请截止前，`actor` 调用 `advance_panda_claim`（也可直接用 `apply_panda_claim` 一步完成申请与激活，复用本次授权与注册读取）。`advance_panda_claim` 复用原设备批准；批准过期时客户端为同一不可变条款重新签署一份批准。membership 在最后一次外部等待之后强制重新读取 SNS，确认仍合格后写入固定的 `ProductDecision`（`decision_id = digest(claim_id)`，`apply_by_ms` 最多 5 分钟），进入 `Applying`，并调用 `apply_product_decision`。已知不合格直接 `Rejected` 并释放预留；不可核验时保持 `Checking`。
5. **交付**：回执 `Applied` 使申请变为 `Active`，`committed_until_ms` 固定为 offer 的 E；回执 `Rejected` 证明没有交付权益。没有回执时保持 `Applying`：`reconcile_panda_claim`、`refresh_panda_claim` 或再次调用 `advance_panda_claim`，都先用 `get_product_decision` 取原回执，取不到才用同一决定重发 Apply。`Applying` 不会因超时自动释放；若合同原终点 `E` 已全部过去仍无回执，治理可通过 `admin_retire_applying` 将其退役并释放占用。
6. **持有**：`Active` 期间，产品通过 `refresh_panda_claim_lease`（或 `refresh_panda_claim`）续租资格（见“资格与租约”）。一次可信的已知不合格立即变为 `Terminated`：权益结束，不再签发新租约；神经元保留到终止前实际签发的最高租约到期（`min(max_issued_lease_ms, E)`），之后由按需定时器、`sweep_panda_commitments`、`refresh_panda_claim(_lease)` 或下一次占用检查转为 `Released`。用户恢复资格后可重新申请。到达 E 的 `Active` 同样转为 `Released`。

没有提前关闭、替换、升级、买断或解除占用的接口。`cancel_panda_application` 只在 `Checking` 有效，并释放产品预留。取消写入后总是返回视图。预留调用仍在进行时，该调用返回后自行释放；明确被 adapter 拒绝或已超过 `application_deadline_ms` 的预留不再发多余的 `release_product_billing`；其他未完成的释放由 `reconcile_panda_claim` 重试。`set_admission_pause(true)` 停止全局新的报价、申请和激活，`admin_set_home_paused(home, true)` 可按单个 `user_home` 暂停准入；已准备的 Apply、恢复、资格刷新和到期照常进行。

所有 ingress 更新都经过默认拒绝的 `inspect_message` 白名单以及解码前 `ic0::msg_arg_data_size()` 守卫，在解码或共识前拦截匿名 caller、未知/查询复制调用、超大载荷、已暂停准入、未过期的重复 `verify_sns_configuration` 与冷却期内的空 `sweep_panda_commitments`。

### 资格与租约

`sns.rs::assess` 是纯函数，按 SNS `get_neuron` 回复的最小 Candid 投影（DFINITY IC `2967c1cc`）判定：

- 神经元 ID 一致；
- `actor` 列在神经元的 principal 中且权限列表非空（`permission_type` 不为空）。神经元所有者在 NNS dapp 把 dMsg 使用的钱包 principal 添加为热键（hotkey，`SubmitProposal` 与 `Vote`）即可。其他 principal（包括所有者）的权限也不限；
- 本金 `cached_neuron_stake_e8s − neuron_fees_e8s` 不低于门槛，不计 maturity；
- 最早解锁时间不早于 E：未解散的神经元取观察时间加解散延迟，解散中的取解散完成时间。

回复无法解码、缺少解散状态、数值溢出或 SNS 返回错误，结果都是 `Unverifiable`，与已知不合格的 `Ineligible` 分开处理。

一个神经元同一时间只支撑一份权益，由全局占用保证（见“占用与期限”），与神经元上列了几个 principal 无关。反过来，凡是列在神经元上的 principal，都能用自己的 dMsg 账户以该神经元申请；Apply 后占用该神经元，正常到期到 E，已知不合格终止后保留到已发租约到期。所有者只应添加自己的 principal。移除 `actor` 会使申请立即变为 `Terminated`，不再签发新租约，占用保留到已发租约到期。

- 资格租约 `valid_until_ms = min(观察时间 + 3 天, E)`（`PANDA_LEASE_MS = 3d`），观察时间取查询开始的时间，而不是回调时间。同一申请 1 分钟内复用上一次观察。
- `refresh_panda_claim` 与 `refresh_panda_claim_lease` 只在租约剩余不超过 10 分钟（commerce 续期资源租约的同一窗口），或上一次结果不是合格时，才重新读取。因此续期后的资源租约一定晚于原租约。
- `Ineligible` 立即结束租约并变为 `Terminated`，不可恢复；占用保留到终止前实际签发的最高租约到期（`min(max_issued_lease_ms, E)`）后释放，用户恢复资格后可重新申请。移除热键后，神经元上任意仍持权 principal 可调用 `refresh_neuron_claim(neuron_id)`（每神经元 5 分钟冷却）立即触发重查并终止失格申请，而不返回其他账户的申请详情。
- `Unverifiable` 立即结束当前租约，但不终止申请；连续 `Unverifiable` 按指数退避重查（`1m → 2m → 4m → 8m → 15m`），下一次可信观察可恢复，不视为用户违约。
- 读取 SNS 之前先通过 heap RAII `QualificationGuard` 拦截并发并递增 `generation`。回调会核对 generation，因此取消、到期或并发读取之后到达的旧结果不会写回。
- 默认 `certify_lease_renewals = false`：纯 `Active`/`Eligible` 租约续期只更新定长热表（211 B）而不重写认证树叶，节省约 70% 写入开销；热表同时记录已认证快照的 `(cert_observed_at_ms, cert_valid_until_ms, cert_lease_revision)`，保证 `panda_claim_certificate` 始终可构造与树根一致的证明。状态/资格/回执变化会立即重算认证叶；需要最新租约的客户端证书时可调用 `certify_panda_claim(id)` 或由治理开启 `certify_lease_renewals`。

### SNS 配置核验

初始化时固定 SNS governance、root 与 PANDA ledger（互异且不为本 canister），三者初始化后不可修改，是 SNS 的信任锚。读取神经元之前，需要一次 1 小时内成功的配置核验（剩余不足 1 分钟时主动提前续期）：

1. root 的 `list_sns_canisters` 列出的 root、governance、ledger 与固定值一致；
2. ledger 的 `icrc1_decimals` 为 8。

两项调用并发发出（`join2`）。同一时间只发出一次核验，重叠的调用者得到 `Pending`，只有实际发出的核验消耗额度；commerce 收到 `Pending` 或 `QuotaExceeded` 时保留原租约。核验失败后进入冷却期（默认 15 秒，由 `MembershipLimits.sns_failure_cooldown_ms` 控制），冷却后新的报价/申请可自动触发重新核验恢复；核验失败期间新的报价、申请和激活返回 `Locked`，需要读取神经元的申请得到 `Unverifiable`。若已有 `Active` 申请在读取神经元期间恰逢 1 小时 TTL 滚动到期（非核验失败），回调不签发新租约，但保留尚未到期的旧租约。

governance 模块不固定。主网 PANDA SNS 开启了 `automatically_advance_target_version`（2026-10-08 查询结果），会自动升级到 NNS 批准、登记在 SNS-W 的版本。membership 只解码 `get_neuron` 回复中用到的字段：神经元 ID、principal 列表、本金、费用和解散状态。新版本保留这些字段就无需任何操作；解码失败时资格为 `Unverifiable`，需要更新 [sns.rs](src/sns.rs) 后升级 membership。

### 占用与期限

- 占用键是 `(sns_governance, neuron_id)`，在所有产品和所有 commerce 实例之间全局唯一。`Checking` 到 `Terminated`（含 `Applying`）都占用神经元。
- 一个神经元最多同时支撑当前一期和紧接着的下一期。只有当已有申请均为 `Active`（已提交且未终止）、受益主体相同、并且新 offer 的起点正好等于旧 offer 的 E 时，才接受新申请。
- 新申请检查占用时，会顺带释放该神经元已到期的引用。
- `max_claims` 统计所有占用神经元的申请，包括未决的 Apply。占用计数随申请保存在 stable memory，升级不扫描申请。

### 费率政策

`schedule_panda_rate` 发布不可变的 `PandaRatePolicy`，`r_num / r_den` 是每美元对应的 PANDA 数，并列出适用产品。

- `Local` 之外，发布时间取执行时的共识时间；首份费率（`policy_version = 1`）可立即生效，之后的费率生效时间至少晚 15 天（`validate_schedule_panda_rate` 在距投票期余量不足 5 天时给出提示）。版本号严格递增且须小于 `u64::MAX`；`r_num` 须 `<= u128::MAX / 100`；最高版本单独保存，旧版本被归档后也不能复用。
- 用同一版本和相同业务字段重试，返回原政策（保留原发布时间）；字段不同返回 `IdempotencyConflict`。
- 同一产品在同一生效时间只能有一个政策，每个产品取已生效的最新政策。所列产品都已有更晚生效政策的旧政策，在下次发布时在 `POLICY_ARCHIVE` 中标记为非活跃归档而非删除（供冷申请按版本号引用，节省重复存储）；活跃政策最多 128 个，`panda_service()` 只返回未被覆盖的政策。
- 申请冻结报价时的政策。首次申请时费率必须仍是当前政策，激活时不再比较。
- 第一份费率不要求提前发布，可在发布时立即生效。生效之前，PANDA 报价返回 `NotFound`。

### 多 commerce 实例与 user home

`PandaServiceConfig.commerce_homes` 把每个 `dmsg_user` home 映射到列出它的 commerce，最多 256 项（`MAX_USER_HOMES`），只能在末尾追加，已有映射不能修改。报价和申请从申请所在 home 的 commerce 读取注册，产品回调发给 offer 中登记的 adapter；不在列表中的 home 返回 `Forbidden`，被 `admin_set_home_paused` 暂停的 home 拒绝新准入。神经元占用不按 home 划分，仍是全局的。

### 限流

| 预算     | 计入的调用                                       | 上限                                                                                         |
| -------- | ------------------------------------------------ | -------------------------------------------------------------------------------------------- |
| 授权     | `quote`、`request`、`apply` 发出外部调用之前     | `authorizations_per_minute`，每个 caller `actor_calls_per_minute`（默认 10）次/分钟          |
| 激活     | `advance` 发出外部调用之前                       | 与授权同样大小、单独计数，每个 caller `actor_calls_per_minute`（默认 10）次/分钟             |
| 产品调用 | reserve、release、apply、`get_product_decision`  | `product_calls_per_minute`，actor 发起时受 `actor_calls_per_minute` 限制（adapter 独立隔离） |
| 资格读取 | 每次 `get_neuron`                                | `qualifications_per_minute`；预留 `reserved_active_qualifications`（默认 100，最多为总额度减一）专供 `Active` 续租；actor 发起受 `actor_qualifications_per_minute`（默认 10）限制 |
| SNS 核验 | 每次配置核验（并发 2 个调用）                    | 与资格读取同一上限，单独计数；失败后冷却 `sns_failure_cooldown_ms`（默认 15s）               |
| 并发在途 | 授权 / 资格读取 / 产品调用                       | 各由 `MembershipLimits.max_inflight_*` 限制（默认各 128），heap RAII guard 释放              |
| 新申请   | 每个 UTC 小时成功写入的申请                      | `hourly_applications`，不超过 10,000                                                         |
| 同时占用 | 占用神经元的申请                                 | `max_claims`，不超过 `MembershipLimits.max_full_claims`（默认 5,000,000），也不能低于当前占用数 |

- 三个每分钟额度都在 1–100,000 之间，服务配置之前各为 200；扩展限额通过 `admin_set_limits` 治理配置，`membership_policy` 只读查询。
- 只有实际发出的调用才计入额度；SNS 配置核验先于资格读取扣额，重放、合并的核验和被 guard 拦下的并发调用不计。每分钟计数只在 heap，升级后重新开始。
- 激活只能由已接受申请的 `actor` 发起，与报价分开计数；`Active` 续租拥有预留池，所以大量报价或新申请不会挤占已生效会员的租约刷新。
- 同一申请同时只有一个授权流和一个产品调用。同一神经元同时只允许一次资格读取，并发重复请求返回 `Pending`。只有核验通过的持权人刷新才开始该神经元的 5 分钟冷却。
- 全局额度只影响可用性：大量不同的 principal 可以在一分钟内用完授权额度，但不会影响已接受的承诺。

### 历史压缩

- `Cancelled`、`Rejected`、`Released` 保留到“终态时间”和“申请截止”两者较晚值之后 30 天。到那时，未使用的产品预留已经过期，即使 release 的回复丢失。
- 内部按需单次定时器（`ic_cdk_timers`）与 `sweep_panda_commitments` 共同推进维护：每次最多释放 32 个到期占用、压缩 32 条到期记录、清理 64 个过期的 pre-`Applying` tombstone，整批末尾只调用一次 `publish()`，返回三者之和。`request_panda_claim` 写入前也会触发有界 sweep。
- 压缩删除完整记录、读者索引和认证叶，只保留 claim ID、申请摘要与到期标记（41 B 定长 `FixedTombstone`）。已进入 `Applying` 的 tombstone 永久保留（decision ID 由 claim ID 派生，不可复用）；未进入 `Applying` 的取消/预拒 tombstone 默认保留 90 天（治理可配 30 天–10 年）后回收。有效期内读取和原样重试返回 `ResultExpired`，同一 ID 的不同条款返回 `IdempotencyConflict`。
- `Applying`、`Active`、`Terminated` 不会被压缩。

### 存储

稳定布局为 **schema 5**（`CLAIM_SCHEMA = 4`）。从 schema 4 升级时自动启动有界增量迁移（`post_upgrade` 与按需定时器分片执行，并记录 `performance_counter(1)` 指令数），迁移期间支持双读与按需就地提升，禁止降级。全新安装使用 16 MiB（256 页）分配桶，可寻址 512 GiB；从 schema 4 升级保留原有 8 MiB（128 页）桶头。

| Memory   | 内容                                                                                                      |
| -------: | --------------------------------------------------------------------------------------------------------- |
|        0 | 通过 `RestrictedMemory` 拆分：页 `0..127` 冷 `CONFIG`；页 `127..128` 定长 64 B `FixedHotState` 全局计数   |
|    1–11  | 旧版 schema 4 表（仅升级增量迁移期间双读，全新安装为空）                                                  |
|       12 | `CLAIM_HOT`：`[u8; 32]` → 定长 211 B `FixedClaimHot`（状态、租约、认证快照、actor/adapter、deadline 等）  |
|       13 | `CLAIM_COLD`：`[u8; 32]` → 整数键 CBOR `ClaimCold`（去掉已失效的授权/决定载荷，按版本号引用政策归档）     |
|       14 | `POLICY_ARCHIVE`：`u64` → 不可变 `ArchivedPolicy`（含活跃与已归档费率政策）                               |
|       15 | `NEURONS_V2`：`[u8; 32]` → 定长 65 B `FixedNeuronRefs`（最多 2 个 claim ID）                              |
|       16 | `EXPIRATIONS_V2`：`[u8; 40]` `(释放时间, claim)` → `()`                                                   |
|       17 | `RETENTION_V2`：`[u8; 40]` `(保留截止, claim)` → `()`                                                     |
|       18 | `TOMBSTONES_V2`：`[u8; 32]` → 定长 41 B `FixedTombstone`（摘要 + 是否永久 + 过期时间）                    |
|       19 | `TOMBSTONE_EXPIRY`：`[u8; 40]` `(过期时间, claim)` → `()`                                                 |
|       20 | `READERS_V2`：有界 `ReaderKey`（≤ 62 B）→ `()`                                                            |
|   21、22 | `CompactCertMap::new_32`：定长 32 B 认证叶与内部节点                                                      |

热路径（`Active`/`Eligible` 租约续期、`get_panda_claim` 权限预检等）只读写 211 B 的 `CLAIM_HOT` 与 64 B 的 `FixedHotState`；冷字段与完整视图按需加载。heap 保存配置/热状态/政策缓存、每分钟调用计数、RAII 在途 guard、SNS 核验在途标记与有界（4,096 项）`owner_cooldowns`。

`panda_claim_certificate(id)` 返回申请视图的 IC 认证（`manual_reply` 避免二次编码）：key 为 `digest("dmsg/panda/claim-certificate/v2", claim_id)`，叶子是已认证视图快照的规范 CBOR。认证 map 只存 key 与哈希，证明时从记录按热表记录的 `(cert_observed_at_ms, cert_valid_until_ms, cert_lease_revision)` 重建视图；升级只重新发布根。

## 容量

### 用户规模

membership 只保存 PANDA 抵扣申请。Free 账户、现金订阅和名称注册都不经过它，所以 dMsg 账户数达到千万还是上亿都不影响 membership；它的规模只取决于同时用 PANDA 神经元抵扣的会员数。

| 约束                     | 数值                                       | 说明                                                                                                                  |
| ------------------------ | ------------------------------------------ | --------------------------------------------------------------------------------------------------------------------- |
| PANDA SNS 神经元上限     | 200,000                                    | 主网 `max_number_of_neurons`（2026-10-08 查询）；每个神经元同时只支撑一个受益主体                                     |
| 完整记录 `max_full_claims` | 默认 5,000,000（治理可配至 50,000,000）   | 占用中的申请，加 30 天保留期内的终态记录；`max_claims` 不能超过它                                                     |
| 累计操作 `max_operations` | 默认 100,000,000（治理可配至 500,000,000） | 完整记录加仍在保留期内的 tombstone；pre-`Applying` tombstone 默认 90 天后回收                                         |
| 在用会员的 SNS 读取      | 约 4,300 × `qualifications_per_minute` 人  | 每个在用会员约每 3 天（`PANDA_LEASE_MS = 3d`）读取一次 `get_neuron`；200 次/分钟约支撑 86 万人，含预留 `Active` 续租池 |
| 新申请                   | 约 6,000 份/小时                           | 默认配置下，一份申请的 quote 与 request/apply 共用 200 次/分钟的授权额度，激活另有一份；可由治理调整                  |

- 默认 500 万条完整记录远高于 PANDA SNS 20 万个神经元的上限，且 schema 5 将单条 `Active` 申请的热/冷存储压至 `< 700 B`（不含索引）。
- SNS 读取不是实际上限：`PANDA_LEASE_MS = 3d` 使常规续租频率降低 3 倍，且 `refresh_panda_claim_lease` 仅返回约 100 B 载荷、默认跳过认证树重写。提高 `qualifications_per_minute` 之前，须实测 PANDA SNS governance 的 `get_neuron` 吞吐、跨子网往返时间，以及 IC 对单对 canister 在途请求数的限制。

历史基线（2026-10-08，**schema 4**）的 `membership_capacity_profile`：主机用当时的存储代码构建 stable memory 镜像（每条都是带决定与回执的 `Active` 申请，各有独立的 actor 和神经元，另有 64 条到期的已取消记录），压缩上传到 PocketIC 后升级并测量（schema 5 尚未重跑百万级 PocketIC profile）：

| 申请数 | 稳定内存 | 升级指令 | 升级 cycles | 首次刷新（含 SNS 核验） | 刷新 | 一次 sweep（释放 32 + 压缩 32） |
| -----: | -------: | -------: | ----------: | ----------------------: | ---: | ------------------------------: |
| 100,000   |   520 MB | 1,276,131 | 11.87B | 32,734,954 | 21,952,053 | 240,425,831 |
| 1,000,000 | 4,723 MB | 1,306,219 | 11.87B | 33,213,577 | 23,372,870 | 298,837,520 |

- 升级只发布认证根，指令数与规模无关（约 130 万条）。
- 刷新是一次真实写入：读取神经元、更新申请和认证路径。从 10 万到 100 万只增加 6.5%。每名在用会员每天刷新一次，每年约 0.008T cycles（不含 commerce 与 SNS 的成本），1 万名在用会员每年约 83T。
- 一次 sweep 处理 64 条，从 10 万到 100 万增加 24%，远低于单条消息的指令上限。
- 每条 `Active` 申请连同索引和认证节点约 4.7 KB；完整记录本身为 3,542 B（CBOR），`Cancelled` 为 2,454 B。tombstone 每条约 100 B，1,000 万条约 1 GB。这些都远低于 256 GiB 的寻址上限。
- 主机构建 100 万条镜像约 2–3 分钟；申请、报价等需要其他 canister 的调用没有在大规模镜像上测量，它们写入的表与刷新、sweep 相同。

### 单实例与多实例

- 同一部署（同一 PANDA SNS）只能有一个 membership。跨产品、跨 commerce 的唯一占用只在一张占用表里成立；两个实例各有一张表，同一神经元就能分别取得两份权益。`dmsg_user` 和每个 commerce 也都只固定一个 `membership_canister`，申请条款中的 `home_membership` 绑定具体实例。
- 横向扩展靠 commerce 与 user home：多个 commerce 实例通过 `commerce_homes` 共享同一个 membership，最多 256 个 home。
- 不支持按神经元分片；在 20 万个神经元的上限内也不需要。
- `Staging`、`Local` 可以各自部署实例。Staging 如果也指向主网 PANDA SNS，同一神经元可以在 Staging 和 Production 各支撑一份权益，因此 Staging 不能发放有实际价值的权益。

## 部署流程

### 初始化参数

| `MembershipInit` 字段 | 要求                                                                                                                       |
| --------------------- | -------------------------------------------------------------------------------------------------------------------------- |
| `environment`         | `Production`、`Staging` 或 `Local`；费率政策和 offer 的环境必须与它一致                                                    |
| `governance`          | PANDA SNS governance：既是读取神经元的 SNS，也是本 canister 的治理主体，与 controller 一起可调用管理方法                   |
| `sns_root`            | PANDA SNS root，它的 `list_sns_canisters` 必须列出 `governance` 与 `panda_ledger`                                          |
| `panda_ledger`        | PANDA ledger，必须是 8 位小数                                                                                              |

三个 principal 初始化后都不可修改，不能是匿名 principal 或管理 canister，参数不合法时安装失败。主网 PANDA SNS 的 ID 见 [sns_canister_ids.json](../../sns_canister_ids.json)。

### 依赖关系

`dmsg_user` 的 `UserInit.membership_canister`、每个 commerce 的 `CommerceInit.membership_canister` 都指向本实例；本实例的 `commerce_homes` 又列出每个 user home 及其 commerce。因此要先创建全部 canister ID，再分别安装。服务配置完成且 SNS 核验通过之前，membership 不接受报价和申请。

### 步骤

以下命令在仓库根目录执行，以主网环境 `-e ic` 为例（按 principal 调用时用 `-n ic`）。

1. 在待部署的提交上完成验证，工作区不能有未提交的改动：

   ```sh
   POCKET_IC_BIN=/path/to/pocket-ic make test-dmsg
   ```

2. 创建 canister ID（commerce 与 user 见 [dmsg_commerce](../dmsg_commerce/README.md#步骤)）：

   ```sh
   icp canister create membership -e ic
   ```

3. 核对 PANDA SNS：root 列出的 governance 与 ledger 应与 [sns_canister_ids.json](../../sns_canister_ids.json) 一致，governance 的 controllers 应只有 SNS root。再用一个真实神经元确认 `get_neuron` 的回复能按 [sns.rs](src/sns.rs) 的投影解码：

   ```sh
   icp canister call -n ic d7wvo-iiaaa-aaaaq-aacsq-cai list_sns_canisters '(record {})' --query
   icp canister status -n ic --public dwv6s-6aaaa-aaaaq-aacta-cai
   ```

4. 把初始化参数保存为 `membership-init.did` 并安装：

   ```candid
   (record {
     environment = variant { Production };
     governance = principal "dwv6s-6aaaa-aaaaq-aacta-cai";
     sns_root = principal "d7wvo-iiaaa-aaaaq-aacsq-cai";
     panda_ledger = principal "druyg-tyaaa-aaaaq-aactq-cai";
   })
   ```

   ```sh
   icp deploy membership -e ic --args-file membership-init.did
   icp canister status membership -e ic
   icp canister call membership verify_sns_configuration '()' -e ic
   ```

   `icp deploy` 按 icp.yaml 用 [recipes/rust.hbs](../../recipes/rust.hbs) 构建（与 canisters-release.yml 相同的 Candid 元数据、shrink、wasm-opt -O3 和 `gzip -n`），并写入环境变量 `PUBLIC_CANISTER_ID:<名称>`。`verify_sns_configuration` 返回 `(variant { Ok })` 后才接受申请。

5. 安装 commerce 和 `dmsg_user`，其 `membership_canister` 指向本实例。

6. 配置服务。下例为首发量级的取值，实际以治理批准的为准：

   ```sh
   icp canister call membership configure_panda_service -e ic '(record {
     commerce_homes = vec { record { user_home = principal "<dmsg_user ID>"; commerce_canister = principal "<commerce ID>" } };
     max_claims = 10_000 : nat64;
     hourly_applications = 1_000 : nat64;
     qualifications_per_minute = 200 : nat64;
     authorizations_per_minute = 200 : nat64;
     product_calls_per_minute = 200 : nat64;
   })'
   ```

   `qualifications_per_minute` 按在用会员数 ÷ 50 留出余量，并与 commerce 的 `refreshes_per_minute` 一起调整。每份申请约需 1 次报价、1 次申请、1 次激活和 2–3 次产品调用。

7. 发布第一份费率（`policy_version = 1`），它可立即生效；之后的费率至少提前 15 天发布。`published_at_ms` 会被替换为执行时间，`r_num / r_den` 是每美元的 PANDA 数：

   ```sh
   icp canister call membership schedule_panda_rate -e ic '(record {
     version = 2 : nat16; policy_version = 1 : nat64; environment = variant { Production };
     product_ids = vec { "dmsg" }; r_num = 10000 : nat; r_den = 1 : nat;
     published_at_ms = 0 : nat64; effective_at_ms = <当前 Unix 毫秒> : nat64 })'
   ```

8. dMsg 产品登记的 `allowed_settlement_methods` 要包含 `Panda`（见 commerce README）。客户端从账户所在 home 的 `UserInit.membership_canister` 取得本 canister，无需配置。

9. 部署后检查：

   - `verify_sns_configuration` 返回 `Ok`；`validate_configure_panda_service` 以当前配置调用时显示 “no change”。
   - 用一个真实 PANDA 神经元完成一次完整流程：报价、申请、立即激活，最终为 `Active`；commerce 的 `get_entitlement_batch` 显示对应套餐，`panda_claim_certificate` 能通过客户端验证。另起一份未激活的申请取消，确认产品预留已释放。
   - 设置冻结阈值和 cycles 告警，把 `icp canister status` 中的 controllers 记入部署记录。

### 交给 SNS

主网验收完成后，按 [dmsg_handle](../dmsg_handle/README.md#交给-sns) 的流程把 SNS root 设为唯一 controller，并用 `AddGenericNervousSystemFunction` 提案登记通用函数，目标方法和验证方法都在本 canister 上。建议的主题：

| 目标方法                  | 验证方法                           | 主题                                           |
| ------------------------- | ---------------------------------- | ---------------------------------------------- |
| `configure_panda_service` | `validate_configure_panda_service` | `CriticalDappOperations`（关键主题）           |
| `admin_set_limits`        | `validate_admin_set_limits`        | `CriticalDappOperations`（关键主题）           |
| `admin_retire_applying`   | `validate_admin_retire_applying`   | `CriticalDappOperations`（仅在 `at >= E` 可用） |
| `schedule_panda_rate`     | `validate_schedule_panda_rate`     | `ApplicationBusinessLogic`                     |
| `set_admission_pause`     | `validate_set_admission_pause`     | `ApplicationBusinessLogic`（应急，需尽快通过） |
| `admin_set_home_paused`   | `validate_admin_set_home_paused`   | `ApplicationBusinessLogic`（应急，单 home）    |

- SNS 执行时只判断调用是否得到回复，不解析返回的 `Result`。执行后再调用对应的 `validate_*`，应显示 “no change”。
- 除首份费率外，费率提案的验证在提交时运行，发布时间却取执行时间。`effective_at_ms` 要比预计执行时间晚 15 天以上（PANDA SNS 的初始投票期为 4 天），否则提案会在执行时失败。
- 升级改用 `UpgradeSnsControlledCanister` 提案，`canister_upgrade_arg` 留空（`post_upgrade` 不读参数）；SNS 默认先停止 canister 再升级。

### 运维

membership 内置按需单次定时器（`ic_cdk_timers`），自动调度下一笔到期释放、历史压缩、pre-`Applying` tombstone 清理与增量迁移；外部仍可按需手动调用：

| 任务       | 方法                       | 调用方            | 频率与要求                                                                                                   |
| ---------- | -------------------------- | ----------------- | ------------------------------------------------------------------------------------------------------------ |
| 释放与压缩 | `sweep_panda_commitments`  | 任何非匿名 caller | 内部定时器会自动推进；手动积压清理时重复调用到返回 0（空 sweep 后 60 秒内 `inspect_message` 拒收重复 ingress） |
| 推进申请   | `reconcile_panda_claim`    | `actor` 或 adapter | 处理停在 `Applying`、未释放预留或预留暂时失败的申请                                                         |
| SNS 核验   | `verify_sns_configuration` | 任何非匿名 caller | 部署后调用；平时由资格读取与准入按需自动触发（核验未过期或失败冷却期内 `inspect_message` 拒收）             |
| 监控       | `membership_stats` / `membership_policy` | 任何人（query） | 占用数、完整记录、永久/可过期 tombstone、迁移状态、稳定内存页、cycles 与当前限额策略                        |

**PANDA SNS 升级**：SNS 自动升级不需要 membership 做任何操作。升级时 governance 可能短暂停止，期间到达的读取得到 `Unverifiable`，下一次刷新即恢复。NNS 发布新的 SNS governance 版本时，确认 `get_neuron` 回复仍包含 `sns.rs` 解码的字段；字段若有变化，资格会持续不可核验，须更新 `sns.rs` 并升级 membership。

### 治理变更

- **服务配置**：`configure_panda_service` 一次替换全部字段。`commerce_homes` 只能追加；`max_claims` 不能低于当前占用数。
- **新增 user home**：在 commerce 上完成 `admin_add_user_home` 和产品登记更新后，在 `commerce_homes` 末尾追加 `{ user_home; commerce_canister }`，其他字段保持不变。
- **费率**：见“费率政策”。新政策只影响之后的报价，已接受的申请保留原政策。
- **暂停**：`set_admission_pause(true)` 停止新的报价、申请和激活，不影响已有承诺和恢复。

### 升级

滚动升级时，先升级各 home 对应的 commerce。新版 commerce 可通过旧 membership 的完整视图续租，也能接收 schema 5 的三天租约。随后升级共享 membership，它支持同版本升级和从 schema 4 到 schema 5 的在线增量迁移。先停止 canister，等在途的 SNS 与产品调用完成（都是有界等待），创建快照，再升级、启动：

```sh
icp canister stop membership -e ic
icp canister snapshot create membership -e ic
icp deploy membership -e ic
icp canister start membership -e ic
```

升级不传参数，`post_upgrade` 不读取参数；`icp deploy` 安装前会比较新构建的接口与已部署的接口，不兼容时停下。升级会丢弃每分钟计数、产品调用 guard 和 SNS 核验的在途标记；停在 `Applying` 或预留未完成的申请，用 `reconcile_panda_claim` 恢复。

## 当前限制

- `governance`、`sns_root`、`panda_ledger` 初始化后不能修改。
- dMsg 客户端以 `derivationOrigins`（`dmsg.net`、`panda.fans`）的 II principal 作为 `actor`，用户须先在 NNS dapp 把它添加为神经元的热键，结账面板会提示这一步；主网钱包路径尚未验收。
- 列在神经元上的任何 principal 都能用该神经元申请，并占用它到 E。
- 没有主动提前退出；`Terminated` 的申请占用神经元到终止前已发租约结束。恢复资格后可申请新合同，已终止的产品合同不再阻塞新的订阅区间。
- 产品 adapter 必须对每个决定给出确定的回执（超过 `apply_by_ms` 时给 `Rejected`）。一直没有回执的 `Applying` 不会自动释放；仅在原合同终点 `E` 全部过去后，治理可通过 `admin_retire_applying` 将其退役。
- 已进入 `Applying` 的 tombstone 永久保留；未进入 `Applying` 的 tombstone 默认保留 90 天（可配 30 天–10 年）。默认上限 `max_full_claims = 5,000,000`、`max_operations = 100,000,000`（治理可配至 5,000 万 / 5 亿）。
- schema 5 下的百万级容量 profile、SNS 读取吞吐、真实神经元与主网端到端流程尚未验收。

## 实现

| 文件                  | 内容                                                                     |
| --------------------- | ------------------------------------------------------------------------ |
| `src/api.rs`          | 初始化与升级、`inspect_message` 与载荷守卫、SNS 配置核验、治理配置与退役 |
| `src/rate.rs`         | 费率政策的发布、不可变归档、缓存与选择                                   |
| `src/claim.rs`        | 单个申请的同步状态转换：观察、Apply、回执、取消、终止、退役与到期        |
| `src/claims.rs`       | 报价、申请、激活、一步应用、交付、取消、对账、刷新、认证与查询编排       |
| `src/sns.rs`          | `get_neuron` 回复的最小 Candid 投影、权限检查与资格判定                  |
| `src/stable_codec.rs` | schema 5 定长热记录、紧凑冷 CBOR、定长索引键与 tombstone 编解码          |
| `src/migration.rs`    | schema 4 历史申请（claim schema 0..=3）解码与保守租约初始化              |
| `src/store.rs`        | 分区配置/热状态、限额与 RAII guard、双读与增量迁移、定时器、sweep 与认证 |
| `src/capacity.rs`     | 测试用：主机构建容量 profile 的 stable memory 镜像                       |

## 验证

```sh
cargo test --locked -p membership
POCKET_IC_BIN=/path/to/pocket-ic make test-dmsg
POCKET_IC_BIN=/path/to/pocket-ic DMSG_WASM_DIR=$PWD/target/wasm32-unknown-unknown/release \
  cargo test --locked -p dmsg_integration --features pocketic-tests --test control_plane membership -- --test-threads=1
```

使用实际 Wasm 的回归测试：

- [commerce.rs](../../tests/dmsg_integration/tests/control_plane/commerce.rs)：立即激活与激活前重读、不能提前退出、观察复用、跨产品独占、相邻两期、Apply 回执丢失后跨升级对账、`Terminated` 的权益、租约到期释放、取消后恢复容量、membership 合并请求或调用失败时 commerce 保留租约、10 分钟窗口内续期。
- PANDA 用例的 `neuron` 辅助函数构造 NNS dapp 形态的神经元：所有者持有 0–10 全部权限，`actor` 只是 `SubmitProposal` + `Vote` 热键。
- [membership_review.rs](../../tests/dmsg_integration/tests/control_plane/membership_review.rs)：预留暂时失败的重试与限流、预留期间的重入取消（返回视图，预留调用返回后释放）、激活前必须重新读取神经元、读取神经元期间 SNS 核验过期不签发租约、并发 SNS 核验合并为一次及失败后重试、费率重试与已剪除版本跨升级保持、终态压缩跨升级。
- [governance.rs](../../tests/dmsg_integration/tests/control_plane/governance.rs)：全部管理方法与 `validate_*`，包括 `commerce_homes` 校验。

本地 SNS、测试账本与测试身份都不能证明主网钱包兼容。

**容量 profile** 分两步运行：先在主机构建镜像，再加载到 PocketIC 测量。`capacity_image` 依次写出 10 万和 100 万条申请的镜像（后者约 4.7 GB，需要约 6 GB 内存）：

```sh
DMSG_MEMBERSHIP_IMAGE_DIR=/tmp/membership-images \
  cargo test --locked --release -p membership capacity_image -- --ignored --nocapture
DMSG_MEMBERSHIP_IMAGE_DIR=/tmp/membership-images POCKET_IC_BIN=/path/to/pocket-ic \
  DMSG_WASM_DIR=$PWD/target/wasm32-unknown-unknown/release \
  cargo test --locked --release -p dmsg_integration --features pocketic-tests --test control_plane \
  commerce::membership_review::membership_capacity_profile -- --ignored --exact --nocapture
```

镜像中的 SNS 是 PocketIC 在新应用子网上创建的第一个 canister（`xp3jw-ot777-77777-aaaaa-cai`）；PocketIC 分配规则变化时，profile 会报出新的 ID，须同步修改 `capacity.rs`。

**原生历史样本**：`cargo test --locked -p membership history_profile -- --ignored --nocapture`。2026-10-02 debug 构建，对比 `9338338` 与当时的实现，样本为已取消的记录；时间是本机测量，不是 Wasm 指令或 cycles：

| 记录数 | 原表字节   | 现表字节   | 原重建  | 现重建  | 原无关读者扫描     | 索引后无关读者查询 |
| -----: | ---------: | ---------: | ------: | ------: | -----------------: | -----------------: |
|  1,000 |  2,686,976 |  3,276,800 |  464 ms |  454 ms | 23.5 ms / 512 行   |           0.030 ms |
| 10,000 | 26,345,472 | 30,736,384 | 5,726 ms | 5,581 ms | 24.5 ms / 512 行  |           0.036 ms |

索引在保留期内增加约 17–22% 的稳定存储。全部压缩后保留 10,000 个 tombstone，没有完整记录或认证叶。压缩让分配可以复用，但不会缩小已分配的稳定内存页。认证树已移入 stable memory，升级不再重建，表中的重建时间只作历史参考。

**SNS 核验合并样本**：被忽略的 PocketIC 测试 `membership_verification_profile` 对比 16 个并发配置核验请求，基线 Wasm 用 `DMSG_MEMBERSHIP_BASELINE_WASM` 指定。合并之前发出 16 次 SNS 核验，membership 花费 291,455,572 cycles；合并之后只发出 1 次，初次突发花费 123,716,956 cycles，15 个调用者得到 `Pending`，连同它们之后的重试共 229,304,284 cycles（约少 21%）。只统计 membership，不含 SNS 的执行成本：

```sh
cargo test --locked -p dmsg_integration --features pocketic-tests --test control_plane membership_verification_profile -- --ignored --nocapture
```

2026-10-08 审查修复后完整运行 `scripts/test-dmsg.sh` 通过（PocketIC 16.0.0）：Rust 单元与文档测试、Clippy `-D warnings`、Wasm/Candid 比对、跨语言协议向量、PocketIC `control_plane` 118 项与 `directory` 4 项、SDK 26 项；`dmsg_app` 的类型检查与 171 项单元测试也通过。`membership_capacity_profile` 的数据来自修复前一轮在 10 万与 100 万条两种规模上的运行；修复没有改动升级、刷新与 sweep 的路径，本轮未重跑。`history_profile` 与 `membership_verification_profile` 本轮未运行。主网部署、真实神经元与私有云端端到端未运行。

## 设计对齐

本 README 与公开的 commerce 合同描述当前实现。私有目标设计按 [AGENTS.md](../../AGENTS.md) 定位，二者不一致时须单独修订设计基线；私有设计正文不复制到本仓库。
