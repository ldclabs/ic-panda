# dmsg_cose

dMsg 的内容根 vetKD 服务。它只做一件事：为 user home 已经授权的恢复派生，按固定 context 派生账户某一代内容根的 vetKey，加密给客户端的传输公钥。正式文档签名改由设备密钥完成并在 user home 认证回执，Agent controller key 由客户端自持，两者都不再经过本 canister。它不提供任意 signHash、任意派生路径、namespace 权限或 TSA 接口。

完整接口见 [dmsg_cose.did](dmsg_cose.did)，公开类型见 [dmsg_types::cose](../dmsg_types/src/cose.rs)，派生 context 与 pin 见 [dmsg_protocol](../dmsg_protocol/README_zh.md)。

## 架构设计

### 组件关系

```mermaid
flowchart LR
  C["dMsg 客户端"] -- "derive_root" --> U["dmsg_user<br/>（账户所在的 user home）"]
  C -. "Production 离线派生 /<br/>Staging·Local certified_root_public_key" .-> K["dmsg_cose"]
  U -- "execute / get_execution" --> K
  K -- "vetkd_derive_key" --> M["管理 canister<br/>（key_1 所在签名 subnet）"]
  O["controller / SNS governance"] -- "initialize_keys / admin_* / prune_executions" --> K
  P["任何人"] -- "root_public_key / certified_root_public_key<br/>key_state / cose_stats / cose_runtime_stats" --> K
```

| 组件          | 职责                                                                                                                               |
| ------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| `dmsg_user`   | 校验设备批准、恢复状态与有效期（30 天 / 最多 10 次派生）、`max_cycles`（20B–100B），提交 `ExecutionGrant` 后调用 COSE 并对账；见 [dmsg_user](../dmsg_user/README.md) |
| `dmsg_cose`   | 固定的派生 context、认证公钥指纹、执行前独立校验、时间窗去重（无永久账户态）、单账户与全局预算、按需自动清理                     |
| 管理 canister | 用 `key_1` 派生 vetKey；费用由 COSE 的 cycles 余额支付                                                                             |

客户端用已认证的派生公钥给每一代内容根做 IBE 恢复信封（见[账户与根合同](../../docs/protocol/account_root_zh.md)）：`dmsg_client` 在 `Production` 直接由内置主网 `key_1` 主公钥离线派生（零网络请求），在 `Staging` / `Local` 调用 `certified_root_public_key` 并校验 IC 子网证书（`Staging` 同时交叉核对离线主网派生）。注册、新设备、换根都不调用 `execute`，只有全设备丢失恢复做一次派生。

### 接口与调用者

| 类别 | 方法                                                                                                                                     | 调用者                               |
| ---- | ---------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------ |
| 执行 | `execute(grant)`                                                                                                                         | 账户所属 user home；暂停期间可对账   |
| 结果 | `get_execution(account_id, request_id)`                                                                                                  | 账户所属的 user home（query）        |
| 公钥 | `certified_root_public_key(account_id, generation)`、`root_public_key(account_id, generation)`                                           | 任何人（query），不证明账户存在      |
| 状态 | `key_state`、`cose_stats`、`cose_runtime_stats`                                                                                          | 任何人（query）                      |
| 维护 | `prune_executions(after)`                                                                                                                | controller 或 `governance`           |
| 管理 | `initialize_keys`、`admin_add_user_home`、`admin_set_daily_budget`、`admin_set_account_limits`、`admin_set_home_paused`、`admin_retire_unknown` | controller 或 `governance`     |
| 预演 | 与每个管理方法同参数的 `validate_*`                                                                                                      | 任何人（query），供 SNS 通用提案验证 |

`validate_*` 按当前状态执行与对应方法相同的检查，通过时返回给投票者看的说明，与当前状态相同时末尾标注 “no change”；失败时返回方法将给出的错误。

`canister_inspect_message` 采用**严格白名单 + 默认拒绝（`_ => false`）**并限制参数字节数（空参 `≤ 16 B`、`prune_executions ≤ 64 B`、常规管理 `≤ 256 B`、`admin_set_account_limits ≤ 512 B`、`execute ≤ 1024 B`），在共识前拒绝未授权 ingress、超大载荷、未知方法名以及对 `query` 方法的复制 `update` 调用。所有入口另配有 `ic-cdk` `guard`，在 Candid 解码前拦截超大跨 canister 参数及未授权的 `prune_executions`。`inspect_message` 只在单个副本上运行，不是唯一安全边界，方法入口仍执行完整鉴权。

### 信任边界

COSE 不验证设备签名，设备批准、账户状态和恢复资格由 user home 负责。COSE 的安全性等于“已登记 user home 的正确性 + COSE 自己的独立检查”。`execute` 按开销从低到高独立核对：

- `grant.home_cose` 是本 canister、`caller == grant.home_user`、`account_id` 非全零。
- caller 在已缓存的 `user_homes` 指纹表中，账户 ID 第 4–9 字节等于该 home 的 5 字节分配器指纹；新请求另要求该 home 未被 `admin_set_home_paused` 暂停（暂停期间仍可对账已有结果与超期满一小时的授权）。
- `execution_sequence > 0`；`approved_at ≤ now + clock_skew_ms`（默认 30 秒，容忍跨子网时钟偏差），授权期限不超过 5 分钟。
- 对查无记录的请求，授权到期满一小时后直接返回 `Err(ResultExpired)`。一小时是所有结果的最短保留期，治理延长保留期也不会使已清理的结果重新占用失败额度。
- `request_id` 由账户、`security_epoch`、`device_id`、`device_sequence` 推出；当前活跃保留记录少于 64 条。
- `generation` 为正；`transport_key` 是合法的 BLS12-381 G1 点（非单位元）。
- 预留成本不超过 `grant.max_cycles`，且可用流动 cycles（`canister_liquid_cycle_balance`）满足 `reserved + 2B` 回调安全余量。

### 密钥派生与公钥认证

```text
context = canonical(("dmsg/content-root/v2", environment, derivation_version))
input   = canonical((account_id, generation))
```

ICP 的阈值密钥还按调用者 canister ID 派生，所以内容根公钥由 **COSE canister ID**、master key（`key_1`）、`environment`、`derivation_version` 决定，对所有账户相同；账户与代次只进入 IBE 身份 `input`。user home 不参与派生，同一 COSE 新增 home 不改变公钥。

由此得到三条部署约束：

- 账户的恢复信封永久绑定它的 COSE。账户不能迁到另一个 COSE，换 COSE 就是换密钥。
- COSE 的 canister ID 不能丢。删除 canister 会使所有已封装的恢复信封无法打开；因 cycles 耗尽被卸载时，只要 ID 仍在，在同一 ID 上重装即可恢复派生，但去重状态和结果会丢失。
- `environment` 参与派生。Staging 与 Production 的密钥互不相同。

`initialize_keys` 使用内存 RAII guard（避免回调 trap 导致永久卡在 `Initializing`）取得上述 context 的 96 字节 vetKD 公钥，校验长度与 SHA-256 等于 `master.expected_fingerprint`，并将该 32 字节指纹写入 `ic_cdk::api::certified_data_set`。之后 `certified_root_public_key` 返回 `KeyDescriptor` 与 `data_certificate()` 供客户端校验证书；`root_public_key` 保留兼容。升级时重新校验长度、指纹并重新设置 `certified_data`。

### 执行流程（方案 C：时间窗去重，无永久账户态）

COSE 不再永久保留空闲 `Home` 或单调 `closed_sequence` 墓碑。由于每份合法 `ExecutionGrant` 的有效期上限为 5 分钟且 `now >= expires_at` 绝不发起 `vetkd_derive_key`，按 `(account_id, request_id)` 在 `expires_at + retention` 窗口内去重即可防止重放，窗口结束后自动删除结果与空闲账户行。

> **设计权衡**：与永久保留 `closed_sequence` 相比，方案 C 放弃了针对“受信任 `user_home` 被快照回滚后伪造全新 `approved_at` 复用旧 `execution_sequence`”的检测，换取稳态存储 `O(活跃恢复数)`、历史总用户无上限及极低长期存储 cycles。

`execute(grant)` 在一个同步消息段内完成校验和提交，只在管理调用处等待：

1. 认证 caller 与 grant 绑定，读取活跃账户状态（如存在先将升级丢失回调的 `InFlight` 记为 `Unknown`）。
2. 同一 `request_id` 已存在：摘要（`dmsg/cose-execution/v4`，覆盖完整 grant）相同则返回原结果，否则返回 `IdempotencyConflict`。
3. 查无记录时先校验 `execution_sequence > 0`、序号、授权时间窗（含 `clock_skew_ms`）、授权到期是否已满一小时（满一小时直接返回 `Err(ResultExpired)`）、活跃保留数 `< 64` 与 `request_id`。
4. home 已暂停或全局预算任一项为 `0` 时，拒绝新请求（单 home 暂停时即便账户活跃窗口已满 64 条也返回 `Unavailable`）；已有结果与到期满一小时的授权已在前两步完成对账。新活跃账户先顺带回收最多 8 条已到期索引项，再检查 `max_active_accounts`。
5. 已过期或执行前检查失败的请求消耗单账户 `daily_failures` 额度，写入 `Failed` 并注册到期索引。
6. 合法派生先预检流动 cycles `≥ reserved + 2B`（不足直接返回可重试 `Err(Unavailable)`，不消耗序号与预算），再预留单账户与全局预算，写入 `Executing` 并在 `EXPIRY` 登记 `retire_at = 0`、在内存 `AWAITING` 登记在途，单次 Candid 编码后直调管理 canister `vetkd_derive_key`（unbounded wait）。
7. 回调重读当前时间、账户状态与 `account_limits`，截断诊断错误（`≤ 256 B` UTF-8），写入紧凑 `Completed` / `Failed` / `Unknown`，结算预算（`executed = failure.is_none() || cycles_charged > 0`，与 `dmsg_user` 一致），更新 `EXPIRY` 到期键并同步按需清理定时器。

| 情况                                        | 返回                 | 序号/状态    | 预算                                        |
| ------------------------------------------- | -------------------- | ------------ | ------------------------------------------- |
| 同参数重放                                  | 原结果               | —            | —                                           |
| 未就绪、caller 不符、home 已暂停            | `Err`                | 不写盘       | 不占                                        |
| 授权到期满一小时且查无记录                  | `Err(ResultExpired)` | 不写盘       | 不占                                        |
| 全局暂停（预算为 `0`）、超窗、超限          | `Err(QuotaExceeded)` | 不写盘       | 不占                                        |
| 流动 cycles 不足（含 2B 回调余量）          | `Err(Unavailable)`   | 不写盘可重试 | 不占                                        |
| 首次收到时授权过期不足一小时，或执行前检查失败 | `Failed`          | 保留至到期   | 计入 `daily_failures`（不占派生 cycles）    |
| 管理调用未发出或明确拒绝且扣费为 0          | `Failed`，扣费 0     | 保留至到期   | 退回次数与 cycles                           |
| 管理调用返回（或拒绝但有部分扣费）          | `Completed`/`Failed` | 保留至到期   | 保留次数，cycles 结算为 `cycles_charged`    |
| 管理调用结果未知，或升级丢失回调            | `Unknown`            | 保留 7 天    | 保留完整预留；到期或 `admin_retire_unknown` 后清理 |

`Unknown` 的保留期默认为 7 天，治理可设为 1 小时至 30 天。授权到期后，`admin_retire_unknown` 可提前结束对账。到期不足一小时时，COSE 保留紧凑的 `ResultExpired` 终态及原费用上界，满一小时即可删除。`dmsg_user` 对账后释放待决状态，保留已预留的恢复次数。

升级丢失回调时，`get_execution` 立即返回 `Unknown(ExecutionUnknown)`。后台定时器按游标分批检查在途索引，将已丢失回调的请求写回为 `Unknown` 并更新计数。普通回调只查询最近到期时间。回调 trap 也会从受影响的位置唤醒清理。

### 预算与限额

| 范围   | 默认上限                                          | 可配置范围 / 调整方法                                      |
| ------ | ------------------------------------------------- | ---------------------------------------------------------- |
| 全局   | 安装参数 `daily_executions` / `daily_cycles`      | `admin_set_daily_budget`；**允许设 `0` 应急暂停**，保留当天已用量 |
| 单账户 | 每日 5 次派生、250B cycles、16 次零预算失败写入   | `admin_set_account_limits`；派生 `0–100`、失败 `0–64`、`0` 暂停 |
| 活跃表 | 同时活跃账户 10,000,000（空闲自动删除）           | `admin_set_account_limits`；`0–500,000,000`                |
| 保留期 | 终态 24 小时、`Unknown` 7 天、时钟偏差容忍 30 秒  | `admin_set_account_limits`；终态 `1h–7d`、`Unknown` `1h–30d`、偏差 `0–2m` |
| 单 home | 正常放行                                         | `admin_set_home_paused(home, bool)` 单独熔断/恢复          |

在途期间按完整成本上界预留；调用返回后结算为 `cycles_charged`。PocketIC 样本中一次 vetKD 派生的上界约 68.26B cycles，实际扣费 26,153,846,153 cycles（占单次调用总成本 >99%，属 ICP 协议刚性费用）。

### 存储与升级（Schema 11）

| memory | 内容                                                                                                                               |
| -----: | ---------------------------------------------------------------------------------------------------------------------------------- |
|      0 | 页 `[0,127)`：配置 `StableCell`（`CoseInit`、初始化状态、派生公钥、可选 `account_limits` / `paused_homes` / 迁移游标）；页 127：全局预算与运行计数 |
|      1 | `account_id → 原始 CBOR 字节`（活跃 `Home`，覆盖/删除不解码旧值；借用编码器零 `BTreeMap` 克隆；`ExecutionState` 编为 `u8`；空闲自动删除） |
|      2 | `account_id ‖ sequence(BE) → 紧凑 CBOR 结果`（`Completed` 省略 8 个常量/键字段，~215 B 对比旧 ~440 B 省 >50%；兼容读取 schema 10 旧记录） |
|      3 | 懒分配定长到期与在途索引 `[retire_at_be: 8B ‖ account_id: 12B ‖ seq_be: 8B] → ()`（`retire_at = 0` 为在途，`seq = 0` 为零点预算驱逐哨兵） |

稳定布局为 **schema 11**，支持从线上 **schema 10 原地无损升级**：
- `post_upgrade` 遇到 schema 10 时，在指令预算内将 `HOMES` 中的活跃记录导入 `EXPIRY` 索引、把丢失回调的 `InFlight` 转为 `Unknown`、立即删除过期的空闲 `Home` 墓碑；若超出单次指令预算则持久化游标由定时器/`prune_executions` 分页完成。
- 常规 schema 11 升级为 `O(1)`，仅变更时写回 `CONFIG`，重新校验公钥长度与指纹、设置 `certified_data`、按需挂载清理定时器，并打印升级诊断日志。

### 结果清理

清理复杂度为 **`O(实际到期数)`**，不再扫描历史全部账户：
1. **按需单次定时器（`ic-cdk-timers`）**：指向 `EXPIRY` 中最早到期时间；空表时不挂定时器（零空闲 tick）。
2. **惰性顺带回收**：新活跃账户写入前顺带回收最多 8 条已到期项；同账户新执行同时清理自身已过期项。
3. **管理员手动分页**：controller 或 governance 可调用 `prune_executions(after)`（单批最多 256 个到期键，超过 20B 指令在账户间提前停止）。当 `result_retention_ms < 24h` 导致结果先于当天 UTC 零点清空时，自动写入 `(次日零点, account_id, 0)` 哨兵并在零点后删除空闲 `Home`。

### 多 user home

`dmsg_user` 按实例分片，多个 home 可以共用一个 COSE。`user_homes` 只能追加，最多 256 个，分配器指纹不能重复。新 home 须以本 canister 为 `home_cose`，并使用相同的 `environment` 和 `issuer_namespace`。COSE 在内存中缓存排序后的 `(Principal, [u8; 5])` 表，认证为零分配 `O(log N)` 查找。若单个 home 异常，可用 `admin_set_home_paused` 临时熔断而不影响路由。

### 容量与扩展

| 项目               | 上限                                           | 位置                                     |
| ------------------ | ---------------------------------------------- | ---------------------------------------- |
| 历史总恢复用户     | **无上限**（方案 C 自动驱逐空闲账户）          | [store.rs](src/store.rs)                 |
| 同时活跃账户       | 默认 10,000,000，治理可配 `0–500,000,000`      | `admin_set_account_limits`               |
| user home          | 256                                            | `dmsg_protocol::agent::MAX_USER_HOMES`   |
| 单账户活跃保留执行 | 64                                             | `dmsg_runtime::WINDOW`                   |
| 授权期限           | 5 分钟（正向时钟偏差默认容忍 30 秒）           | [model.rs](src/model.rs)                 |

阈值派生吞吐受 ICP 全网 vetKD 能力约束（按 2026-02-25 生效的提案约 18 次/秒、约 155 万次/天）；1,000 万同时活跃账户上限已远超全网单日理论派生峰值。`MemoryManager` 默认 32,768 个 8 MiB bucket（寻址上限 256 GiB）；已分配 bucket 不会归还但内部 B-tree 页持续复用，按需自动清理可防止 `EXECUTIONS` 峰值长期占用。

## 部署流程

### 初始化参数

| `CoseInit` 字段                     | 要求                                                                                                                                                       |
| ----------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `environment`                       | 与各 user home 相同，生产为 `Production`。参与密钥派生，初始化后不可修改                                                                                   |
| `issuer_namespace`                  | 与各 user home 相同，以 `/` 或 `:` 结尾，不含 query 或 fragment。初始化后不可修改                                                                          |
| `executing_canister`                | 本 canister 的 ID                                                                                                                                          |
| `user_homes`                        | 至少一个 `dmsg_user` canister ID；之后只能用 `admin_add_user_home` 追加                                                                                    |
| `derivation_version`                | `2`                                                                                                                                                        |
| `master`                            | `{ key_name, expected_fingerprint }`。生产 `key_name` 必须是 `key_1`，`expected_fingerprint` 非零；非生产可用 `key_1`、`test_key_1`、`dfx_test_key` 和全零 pin |
| `daily_executions` / `daily_cycles` | 非负整数（`0` 表示暂停），之后用 `admin_set_daily_budget` 调整                                                                                             |
| `governance`                        | SNS governance，生产为 `dwv6s-6aaaa-aaaaq-aacta-cai`（[sns_canister_ids.json](../../sns_canister_ids.json)）；本地可填部署者 principal。初始化后不可修改     |

### 生产 pin

`expected_fingerprint` 是本 canister 实际取得的内容根派生公钥的 SHA-256，依赖 canister ID，须在创建 canister 之后、安装之前离线计算：

```sh
cargo run -p dmsg_protocol --features cose-pins --example cose_pins -- <COSE canister ID> Production
```

第三个参数选 `mainnet`（默认）或 `pocketic`（icp 本地网络与 PocketIC），第四个参数是 key 名，默认 `key_1`。`dmsg_client` 在 `Production` 使用同一离线派生公式验证/生成公钥，无需额外配置字段。

### 交给 SNS

1. 把 SNS root（`d7wvo-iiaaa-aaaaq-aacsq-cai`）加为 controller，提交 `RegisterDappCanisters` 提案登记 COSE。
2. 提交 `AddGenericNervousSystemFunction` 提案登记通用函数：

   | 目标方法                   | 验证方法                            | 主题                                     |
   | -------------------------- | ----------------------------------- | ---------------------------------------- |
   | `admin_add_user_home`      | `validate_admin_add_user_home`      | `CriticalDappOperations`                 |
   | `admin_set_daily_budget`   | `validate_admin_set_daily_budget`   | `ApplicationBusinessLogic`               |
   | `admin_set_account_limits` | `validate_admin_set_account_limits` | `ApplicationBusinessLogic`               |
   | `admin_set_home_paused`    | `validate_admin_set_home_paused`    | `CriticalDappOperations`                 |
   | `admin_retire_unknown`     | `validate_admin_retire_unknown`     | `ApplicationBusinessLogic`               |
   | `initialize_keys`          | `validate_initialize_keys`          | `CriticalDappOperations`，交接前未初始化时 |

3. 升级用 `UpgradeSnsControlledCanister` 提案，`canister_upgrade_arg` 留空；SNS 先停止 canister 再升级。

### 运维与升级

- **升级前必须停止 canister。** 派生是 unbounded wait 调用，停止会等待在途调用全部返回。支持从 schema 10 原地升级到 schema 11：

  ```sh
  icp canister metadata dmsg_cose candid:service -e ic > deployed.did
  didc check dmsg_cose.did deployed.did
  icp canister stop dmsg_cose -e ic
  icp canister install dmsg_cose -e ic --mode upgrade --wasm dmsg_cose.wasm.gz
  icp canister start dmsg_cose -e ic
  ```

- **紧急暂停**：调用 `admin_set_daily_budget(0, cycles)` 暂停全部新请求，或调用 `admin_set_home_paused(home, true)` 暂停单个 user home。
- **监控**：定期读取 `cose_runtime_stats`，关注 `liquid_cycles`、`active_accounts`、`active_unknown`、`failed_today`、`pruned_total` 与 `legacy_migration_pending`。
- **手动清理**可由 controller 调用 `icp canister call dmsg_cose prune_executions '(null)' -e ic`。需要连续处理多页时，运行 `node scripts/cose-prune.mjs --canister <COSE ID> --identity <controller 身份名>`。省略 `--identity` 时使用 icp CLI 的当前身份。[维护脚本](../../scripts/cose-prune.mjs)
- **不能删除 canister**，原因见“密钥派生与公钥认证”。

## 当前限制

- 主网实例（`wcwxh-xqaaa-aaaaj-qsjwq-cai`）的实际 `key_state`、schema 11 升级及生产 `key_1` 真实 `vetkd_derive_key` 扣费需由运维在主网独立核验；尚无外部安全审计。
- 账户不能迁到其他 user home 或 COSE。
- 方案 C 不保留永久 `closed_sequence` 墓碑，假设受信任 `user_home` 不会回滚快照后以新时间戳重放旧序号。

## 实现

| 文件                  | 内容                                                                                                      |
| --------------------- | --------------------------------------------------------------------------------------------------------- |
| `src/api.rs`          | Candid 入口、参数与权限 guard、`inspect_message` 白名单、初始化与 schema 10→11 升级、直调管理 canister、治理与 `validate_*` |
| `src/model.rs`        | 方案 C 时间窗去重、单账户派生与失败预算、时钟偏差容忍、`Unknown` 有界保留与提前退役、UTF-8 错误截断       |
| `src/store.rs`        | 稳定表与内存布局、堆配置与指纹缓存、懒分配到期/在途索引、按需单次定时器、schema 10 增量迁移、运行指标     |
| `src/stable_codec.rs` | 独立紧凑 CBOR 编解码（借用 `Home` 编码、省略常量字段的结果编码、兼容读取 schema 10 旧格式）               |

本 crate 以 `default-features = false, features = ["cose"]` 依赖 `dmsg_protocol` / `dmsg_runtime`，移除 `ic_cose_chain_key`，直调 `ic-cdk-management-canister`，并在 workspace `Cargo.toml` 启用 `codegen-units = 1`。

## 验证

```sh
cargo test -p dmsg_cose
cargo test -p dmsg_protocol --features cose-pins cose_pins
node --test scripts/cose-prune.test.mjs
cargo test --locked -p dmsg_integration --features pocketic-tests --test control_plane cose_ -- --test-threads=1
```

用旧模块验证升级时，将 `DMSG_PRE_COSE_WASM` 指向提交 `44ff873a` 构建的 schema 10 Wasm，将 `DMSG_WASM_DIR` 指向当前 Wasm 目录，再运行 `cargo test --locked -p dmsg_integration --features pocketic-tests --test control_plane cose_upgrades_real_schema_10_results_and_daily_usage -- --ignored`。

2026-12-08 本地独立 release 构建按发布流程写入 Candid 元数据，经 `ic-wasm shrink`、`wasm-opt -O3` 与 `gzip -n` 打包后为 532,813 字节。PocketIC 在账户没有历史结果时测得首次派生 26,180,787,610 cycles，其中 vetKD 管理调用占 26,153,846,153 cycles。同一请求重试为 8,696,911 cycles，无到期项的清理为 6,856,928 cycles。使用真实 schema 10 模块创建两个账户，分别保留成功和失败结果，原地升级至 schema 11 的日志记录了 1,549,583 条指令。
