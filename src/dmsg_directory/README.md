# dmsg_directory

dMsg 的 Agent Delegation principal 文档发布服务。启用 principal 的账户在 `principal_origin/<account_id>`（生产计划为 `https://id.dmsg.net/<account_id>`）有一份 principal 文档，本 canister 以 ICP 认证 HTTP 返回它。所有 user home 共用这一个 canister 和自定义域：一个 ICP 自定义域只能指向一个 canister，而协议要求最终 URL 等于文档 `id`，不能重定向到分片。

user home 是 controller 变更的权威；directory 只保存并发布 home 推送的状态，不参与授权判断。

完整接口见 [dmsg_directory.did](dmsg_directory.did)，公开类型见 [dmsg_types::agent](../dmsg_types/src/agent.rs)，文档渲染与配置校验见 [dmsg_protocol::agent](../dmsg_protocol/src/agent.rs)，公开合同见 [agent_zh.md](../../docs/protocol/agent_zh.md)。

## 架构设计

### 组件关系

```mermaid
flowchart LR
  A["账户客户端"] -- "mutate_account<br/>principal 命令" --> U["dmsg_user<br/>（账户所在的 user home）"]
  U -- "publish(account_id, state)" --> D["dmsg_directory"]
  O["controller / SNS governance"] -- "admin_add_user_home<br/>admin_set_custom_domains" --> D
  R["依赖方 / delegation 服务"] -- "GET https://id.dmsg.net/账户 ID" --> G["ICP HTTP 网关<br/>校验响应认证"]
  G -- "http_request（query）" --> D
```

| 组件 | 在发布流程中的职责 |
| --- | --- |
| `dmsg_directory` | 按账户保存已渲染的文档和发布版本，维护 HTTP 认证树，返回文档、404 和 `/.well-known/ic-domains` |
| `dmsg_user` | 可有多个分片（user home）。账户的 principal 变更（启用、登记、退役、泄露标记、改名）在所属 home 提交，提交后立即推送；失败时账户所有者或管理员可用 `publish_principal` 重试，`get_principal` 的 `published_version` 显示已发布到哪个版本 |
| delegation 服务 | 文档 `delegation_service` 指向的源。接收事件时现取文档，并用 home 认证快照中的 `principal_updated_at` 判断文档是否滞后 |
| ICP HTTP 网关 | 终止自定义域的 TLS，校验 canister 响应的认证后再交给客户端 |

### 接口与调用者

| 类别 | 方法 | 调用者 |
| --- | --- | --- |
| 发布 | `publish` | 账户所属的 user home，跨 canister 调用 |
| 查询 | `principal_document`、`principal_documents`（1–64 账户批量认证）、`get_publication`、`directory_config`、`directory_policy`、`directory_stats` | 任何人 |
| HTTP | `http_request`（Candid 中隐藏） | HTTP 网关 |
| 管理 | `admin_add_user_home`、`admin_set_custom_domains`、`admin_set_limits`、`admin_set_home_paused`、`admin_recertify_http` | controller 或 SNS governance |
| 预演 | 对应 `validate_admin_*` | 任何人，只读 query |

`canister_inspect_message` 采用显式方法白名单与默认拒绝（`_ => false`），并按方法校验 `ic0::msg_arg_data_size()` 上限：仅接受已登记 home 的 `publish` 以及 controller / governance 的上述管理方法；所有 `update` / `query` 入口均另挂解码前 `guard` 限制入参字节数（空参 ≤ 16 B、单账户 ≤ 128 B、小管理参 ≤ 256 B、批量查询 ≤ 2 KiB、域名列表 ≤ 4 KiB、HTTP 请求 ≤ 64 KiB、`publish` ≤ 128 KiB）。`inspect_message` 只在单个副本上运行，不是安全边界，每个方法仍各自检查调用者。

### 权威与信任边界

- **授权**：directory 只检查调用者是账户所属的 home、版本单调、状态自身合法（`validate_principal_state`）以及渲染结果通过 SDK 校验。相邻版本之间的约束（key、`valid_from` 和权限上限不变，退役记录不删除）由 home 保证，directory 不与旧状态比对。
- **治理**：controller 和 governance 只能追加 home、替换自定义域。它们不能修改或删除已发布的文档，也不能把已发布的账户交给另一个 home：记录中的 `home_user` 固定，新 home 的分配器指纹不能与已有 home 相同。能升级代码的 controller（主网为 SNS root）则掌握全部文档的发布权，应与其他 dMsg canister 同级管控。
- **HTTP 认证**：每个响应都带 v2 证书，网关验证失败就不返回内容，所以单个副本或节点无法伪造文档。验证在网关完成，最终客户端信任网关的结果。`<canister>.raw.icp0.io` 不做验证，不能用于解析 principal；经 `<canister>.icp0.io` 取到的文档，其 URL 不等于文档 `id`，依赖方应按协议拒绝。
- **发布滞后**：发布晚于 home 提交。新 controller 在发布前不被 delegation 服务接受；退役在 home 提交后即生效；服务发现认证快照的 `principal_updated_at` 大于文档的 `updated_at` 时视为滞后，不按旧文档接收事件，见 [agent_zh.md](../../docs/protocol/agent_zh.md#安全快照)。文档响应允许缓存 30 秒。

### 发布规则

`publish(account_id, state)` 在一条消息内完成，没有跨 canister 调用。依次检查：

1. **调用者**：账户已发布时必须是记录的 `home_user`；首次发布时必须在 `user_homes` 中，且账户 ID 第 4..9 字节等于该 home 的分配器指纹，即 `account_allocator_digest(environment, issuer_namespace, home)` 的前 5 字节。否则返回 `Forbidden`。
2. **旧版本**：`state.version` 小于已发布版本时直接返回当前 `Publication`，不校验传入的状态，乱序或重复的重试因此无害。
3. **同版本**：`digest("dmsg/principal-state/v1", state)` 必须等于记录中的摘要，相同时返回当前 `Publication`，不同时返回 `IdempotencyConflict`。
4. **新版本**：首次发布要求 `version > 0` 与 `updated_at > 0`，且总发布数低于 `max_publications`（达到上限后仍允许已发布账户提交更新，不阻塞退役/泄露处置）；已有账户要求 `updated_at` 严格大于已发布值，否则返回 `IntegrityFailed`。同时检查 home 未被暂停、`canister_liquid_cycle_balance >= min_liquid_cycles`（为 `0` 时关闭），以及 `controllers ≤ 32`、`metadata ≤ 32 KiB`。随后以严格 I-JSON 单次解析并渲染文档（拒绝重复 JSON 键、越界整数及超深嵌套）：状态或配置不合法返回 `InvalidInput`，超出数量或字节上限返回 `QuotaExceeded`。版本可以跳号，home 只需推送最新状态。
5. **提交**：仅在 `raw deflate` 至少节省一个 256 B 存储块时压缩正文，写入定长索引与分块 blob arena（若仍在迁移期内则删除旧表对应键），更新两条认证树并设置新的根哈希一次，返回 `Publication`。

任何一步失败都不改变已发布的文档。`Publication` 包含 `principal_id`、`home_user`、`version`、`updated_at` 和正文的 SHA-256 `document_digest`。

### 文档渲染

[`render_principal_document`](../dmsg_protocol/src/agent.rs) 生成 JCS JSON：`id` 为 `principal_origin/<account_id>`；`type` 为小写类型名；当前与已退役的 controller 分列在 `controllers` 和 `retired_controllers`，`source` 为 `controller_source`；`delegation_service` 为配置的服务源；`aliases` 含 `profile_url_prefix + account_id`，`links` 保留用户具名链接。输出先经 `agent-protocols` SDK 的 `validate_principal_document` 校验。

- directory 保存渲染后的确切字节，查询时不再渲染。渲染逻辑或 SDK 版本的变化只影响之后的发布，已有文档保持原样，直到 home 推送新版本。
- directory 不保存 `PrincipalState`，不能自行重新渲染，所以写进文档的配置字段在安装后不可修改（见“初始化参数”）。
- 上限：当前 controller 不超过 8 个，含退役在内的记录不超过 32 条，文档不超过 64 KiB。home 与 directory 共用一个保守的字节预算，计入配置 URL 的最大长度、最大名称以及每个 controller 将来的退役和泄露字段。超预算的登记在 home 提交前被拒绝，之后的退役和泄露标记总能发布。字节预算可能在 32 条之前先用完。

### HTTP 与认证

| 路径 | 状态与正文 | `content-type` | `cache-control` |
| --- | --- | --- | --- |
| `/<account_id>`（规范 Xid 文本） | 200，文档 | `application/json` | `public, max-age=30` |
| `/.well-known/ic-domains` | 200，每行一个域名 | `text/plain` | `public, max-age=300` |
| `/favicon.ico` | 200，黑白 dMsg 图标（16/32/48 px） | `image/x-icon` | `public, max-age=86400` |
| 其他路径，包括未发布的账户 | 404，`{"error":{"code":"not_found",…}}` | `application/json` | `no-store` |

所有响应另带 `access-control-allow-origin: *`、`x-content-type-options: nosniff` 和 `ic-certificateexpression`。不做内容协商，也不重定向。

- **认证方式**：HTTP 认证 v2，response-only，认证全部响应头；请求方法和 query 不参与认证。
- **路由**：与认证库的路径规则一致：先做百分号解码，忽略连续斜线产生的空段，尾斜线是不同的路径，忽略 query。`//<id>`、百分号编码等等价写法返回同一个认证响应；非规范的账户文本、`/<id>/` 和 `/<id>/x` 返回 404。principal 解析仍只认文档 `id` 那个规范 URL。
- **认证树**：`http_expr` 下每个表达式路径的第一段是 [`dmsg_runtime::cert_map::CompactCertMap`](../dmsg_runtime/src/cert_map.rs) 中的一个 key，值为该段子树的哈希：每个账户一个 20 字节规范 Xid key（`new_32`，85 B 节点 + 65 B 叶子），`.well-known` 对应域名列表，`favicon.ico` 对应图标，`<*>` 对应兜底 404；`documents` 使用 12 字节原始账户 ID（`new_15`，85 B 节点 + 48 B 叶子）。CEL 字符串、响应头哈希与固定响应子树在堆上预计算，热路径不重建 `HttpCertificationTree`。`http_request` 附带 `data_certificate` 前读取一次 `ic_cdk::api::time()`，避免副本 query cache 在长时间无写入时返回过期证书。
- **证明**：200 响应的证明直接复用已读取的 `document_digest`，不再二次读库；404 证明仅需最多 3 个唯一首段（`<*>`、请求首段与可选 `""`），`CertMap`/`CompactCertMap::witness` 亦对入参 key 去重，防止深层多段 404 URL 造成读放大；对 `/<account_id>/x` 仅读取 100 B 定长元数据中的 `document_digest`，不解压正文。
- **响应格式与在线重认证**：查询时用当前代码构造响应并与已认证哈希核对，不一致就 trap。schema 8 内的常规升级只重新认证 404、域名列表和 favicon，不访问文档；修改文档响应头或认证表达式时，可通过 `admin_recertify_http`（经 timer 分批遍历定长索引，不解压正文）在线重认证全部已发布文档。单元测试 `document_response_certification_is_pinned` 固定了文档响应的认证哈希，这类改动会先让它失败。

### 存储

新装 canister 使用 256 页（16 MiB）`MemoryManager` 桶（寻址上限 512 GiB，匹配 ICP 500 GiB 限制）；已初始化的旧 canister 自动保留原有 128 页（256 GiB 上限）桶头。

| memory | 内容 |
| --- | --- |
| 0 | `StableCell`：`schema = 8`、`DirectoryInit`、治理限额（`DirectoryLimits`）、暂停的 home 列表与后台迁移/重认证游标 |
| 1 | 历史 schema 6/7 `StableBTreeMap`（在线迁移完成后清空） |
| 2、3 | 历史 HTTP `CertMap` 叶与 201 B 节点（在线迁移并校验 `len` / `root_hash` 一致后 `clear_fast`） |
| 4、5 | 历史 JSON 文档 `CertMap` 叶与 201 B 节点（同上） |
| 6 | v2 定长元数据索引 `StableBTreeMap<[u8; 12], FixedMeta>`（每条 100 B：`codec`、`home_idx`、`raw_len`、`stored_len`、`blob_head`、`blob_tail`、`version`、`updated_at`、`state_digest`、`document_digest`） |
| 7 | v2 分块正文 arena `BlobStore`（256 B 块 = 4 B `next: u32` + 252 B 载荷，用链尾直接接回空闲链表。早期 schema 8 的索引将链尾字段留零，首次覆盖时才遍历旧链。slot 0 记录压缩计数与原始、存储字节数） |
| 8、9 | v2 紧凑 HTTP `CompactCertMap::new_32`（85 B 节点 + 65 B 叶子 = 150 B/叶） |
| 10、11 | v2 紧凑 JSON 文档 `CompactCertMap::new_15`（85 B 节点 + 48 B 叶子 = 133 B/叶） |

`post_upgrade` 支持从 **schema 6、7、8** 无损原地升级，并校验已持久化配置、域名与限额：
- **schema 6 → 8**：先在 `post_upgrade` 的条数和指令预算内逐条读取旧文档，直接回填到紧凑 `memory(10..=11)`（跳过旧 `memory(4..=5)`；超大实例未完部分由 timer 续跑，期间 `principal_document(s)` 返回 `Pending`），完成后再增量迁移 HTTP 认证树与旧记录。
- **schema 7 → 8**：`post_upgrade` 内联迁移一批认证叶（每树最多 1,024 条）与旧记录（最多 256 条），剩余部分通过 `ic_cdk_timers`（`Duration::ZERO`、2B 指令预算/批）后台完成；期间双读与双写保持 `INDEX` 与旧表严格互斥，`publications` 计数精确无重复。
- **schema 8 → 8**：若无待续迁移则跳过无变化的配置写盘，仅重新认证 404、域名列表与 favicon，并输出升级指令与页数诊断日志。升级不读参数。升级沿用已存域名列表及其认证正文，治理下次替换列表时按现行规则校验别名。

`publish` 的输入 `metadata` 为可选字段：旧 home 未发送时按 `{}` 处理，新 home 可以直接发送 bytes；这使 Candid 接口兼容旧版。原 schema 6 的同版本重试只在四个旧字段的摘要全部一致且元数据恰为 `{}` 时接受，不重写原正文；修改展示字段必须推进版本。

### 配置与治理

- 安装后不可修改：`environment`、`issuer_namespace`、`principal_origin`、`controller_source`、`delegation_service`、`profile_url_prefix` 和 `governance`。
- `admin_add_user_home(home)`：只能追加，最多 256 个，分配器指纹互不相同；已列出的 home 返回 `Ok`，不做改动。directory 读不到新 home 的配置，提交前用新 home 的 `user_config` 核对它的 `environment`、`issuer_namespace`、`principal_origin` 和 `directory_canister`。
- `admin_set_custom_domains(domains)`：整体替换，最多 8 个不重复的小写多段 RFC 1123 DNS 名称（每段 1..=63 字节，首尾为字母或数字），立即重新认证；与当前列表相同时不做改动。列表必须包含 `principal_origin` 的主机名（支持带显式端口的本地/预发布 origin），否则返回 `InvalidInput`；新安装校验列表中的每个域名。历史实例替换列表时可以保留安装时已接受的永久主机名。
- `admin_set_limits(limits)`：更新 `max_publications`（默认 50,000,000，上限 500,000,000；设为 `0` 暂停新账户发布，但仍放行已发布账户的更新）与 `min_liquid_cycles`（默认 10B，上限 100T；设为 `0` 关闭预检）。
- `admin_set_home_paused(home, paused)`：暂停或恢复单个已登记 user home 的新版本发布；只读的旧版本/同版本幂等重试不受影响。
- `admin_recertify_http()`：重新认证固定路由，并在后台分批重认证所有已发布账户的 HTTP 响应哈希。
- `directory_policy()`：只读返回当前 `schema`、`limits`、`paused_homes` 及后台迁移/重认证状态。
- 每个管理方法都有同参数的 `validate_*` query：按当前状态执行相同的检查，通过时返回给投票者看的说明，失败时返回错误名，可登记为 SNS 通用函数的验证方法。

### 容量与成本

- 每个账户占一条定长元数据索引和若干正文块，并分别进入 HTTP 响应树和文档正文树。一次发布更新两条认证路径。迁移结束后，schema 8 内的常规升级成本不随账户数增长。key 分布均匀时单树证明约嵌套 log₂(n)+2 层，外加顶层分叉。
- home 通过跨 canister 调用发布，消息的字节费由 home 承担，directory 支付执行和存储。HTTP 网关以非复制 query 调用 `http_request`。
- ingress 由 `canister_inspect_message` 预过滤，其他人发送的 ingress 不产生接收费。
- `directory_stats` 返回已发布账户数、stable 页数和 cycles 余额。

2026-10-09 在 agent-protocols 0.11.3（文档以 `delegation_service` 代替查询 URL，controller 不再列 `supersedes`）的 release Wasm 上，用 PocketIC 16.0.0 运行 `directory_cost_and_rebuild_profile`。PocketIC 的 update 调用按 ingress 计费，下表数字包含 ingress 接收费（profile 以 controller 和已登记 home 的身份调用，能通过 ingress 过滤）：

| 测量（cycles） | 283 字节文档，0 个 controller | 28,407 字节文档，16 个 controller |
| --- | ---: | ---: |
| `get_publication` 以 update 调用 | 7,088,215 | 7,218,402 |
| `http_request` 以 update 调用 | 8,058,231 | 9,749,997 |
| 旧版本 `publish`（以 home 身份发送 ingress） | 7,859,411 | 60,613,634 |

28 KiB 旧版本 `publish` 的成本主要是按字节计的 ingress 接收费；生产中 home 以跨 canister 调用发布，这部分不由 directory 承担。130 条记录时升级消耗 3,126,997,395 cycles，升级后 Wasm 线性内存从 2,228,224 降到 1,441,792 字节。这些是本地小样本，不代表网关吞吐或最大容量。

2026-12-08 用相同的独立 release 构建和 PocketIC 发布样本，对比 `d32e599` 与本次修复。242 B 文档可以放入一个块，跳过压缩后，首次发布从 9,705,705 降至 8,634,574 cycles（−11.0%）。带 16 个 controller 的 28,366 B 文档仍使用压缩，首次发布从 95,725,976 变为 95,824,137 cycles（+0.1%）。130 条记录的样本在两次构建中均占 1,793 个 stable 页。

## 部署流程

### 依赖关系

每个 `dmsg_user` 的 `UserInit.directory_canister` 指向本 canister，本 canister 的 `user_homes` 又要列出这些 home，所以先创建全部 canister ID（见 [dmsg_user](../dmsg_user/README.md#部署流程)），再分别安装。安装时没有跨 canister 调用，安装顺序不限；双方都配置好之前发布返回 `Forbidden`，home 会在下一次变更或 `publish_principal` 重试时补发。

### 初始化参数

| `DirectoryInit` 字段 | 要求 |
| --- | --- |
| `environment` | 生产为 `Production`，与所有 `dmsg_user` 相同。它参与分配器指纹，不一致时没有账户能发布 |
| `issuer_namespace` | 与所有 `dmsg_user` 的同名字段相同 |
| `user_homes` | 至少一个 `dmsg_user` canister ID；之后只能追加，最多 256 个，分配器指纹互不相同 |
| `principal_origin` | principal ID 的 HTTPS origin，不含路径，最多 512 字节；计划值 `https://id.dmsg.net`。须等于每个 home 的 `UserInit.principal_origin` 和客户端的 `principalOrigin`；它的主机名须列入 `custom_domains`，并按下文指向本 canister |
| `controller_source` | controller 的 `source` origin，最多 512 字节；计划值 `https://dmsg.net` |
| `delegation_service` | 权威 delegation 服务的 HTTPS origin，不含路径，最多 512 字节；计划值 `https://api.dmsg.net`，即 dmsg-cloud 中继的 API origin。须与中继的 `API_ORIGIN` 和客户端的 `relay`（客户端向它提交事件）逐字一致；第三方经该 origin 的发现文档定位查询与读取端点 |
| `profile_url_prefix` | 稳定 HTML 地址前缀：HTTPS，以 `/` 结尾，最多 2 KiB；计划值 `https://dmsg.net/`。文档的 `aliases` 是该前缀加账户 ID，如 `https://dmsg.net/<账户 ID>`。账户 ID 文本固定 20 个字符，名称最多 19 字节，网站可以在同一层路径同时提供 `/<名称>` 页面 |
| `custom_domains` | `/.well-known/ic-domains` 列出的域名，必须包含 `principal_origin` 的主机名，生产为 `["id.dmsg.net"]`；之后用 `admin_set_custom_domains` 替换 |
| `governance` | 生产为 SNS governance `dwv6s-6aaaa-aaaaq-aacta-cai`（[sns_canister_ids.json](../../sns_canister_ids.json) 的 `governance_canister_id`）；本地可填部署者 principal |

URL 字段不能含原始控制字符、双引号和反斜线，需要时用百分号编码。参数不合法时安装失败。

`principal_origin` 写进每个 principal ID，另外三个 URL 字段写进每份文档。它们安装后无法修改，也不能靠换一个 directory 补救：home 的 `directory_canister` 同样不可修改，home 也不会重发已标记为已发布的版本。安装前须与 delegation 服务、客户端配置和网站路由逐项核对。

### 步骤

以下命令在仓库根目录执行，以主网环境 `-e ic` 为例（按 principal 调用时用 `-n ic`）；本地开发去掉该参数，`environment` 改为 `Local`。

1. 在待部署的提交上完成验证，工作区应没有未提交的改动：

   ```sh
   POCKET_IC_BIN=/path/to/pocket-ic make test-dmsg
   ```

2. 与 user home 一起创建 canister ID。icp 把 ID 写入 [.icp/data/mappings/ic.ids.json](../../.icp/data/mappings/ic.ids.json)，随部署记录提交：

   ```sh
   icp canister create dmsg_directory -e ic
   ```

3. 使用打 `canisters-v*` tag 后 [canisters-release.yml](../../.github/workflows/canisters-release.yml) 发布的 `dmsg_directory.wasm.gz` 安装，不用本地 `icp deploy` 构建：交给 SNS 后，投票者要按 release 产物核验模块哈希（同 [dmsg_handle](../dmsg_handle/README.md#步骤)）。

   ```sh
   sha256sum dmsg_directory.wasm.gz
   icp canister install dmsg_directory -e ic --wasm dmsg_directory.wasm.gz --args "(record {
     environment = variant { Production };
     issuer_namespace = \"<与 dmsg_user 相同的 issuer_namespace>\";
     user_homes = vec { principal \"$(icp canister status dmsg_user -e ic --id-only)\" };
     principal_origin = \"https://id.dmsg.net\";
     controller_source = \"https://dmsg.net\";
     delegation_service = \"https://api.dmsg.net\";
     profile_url_prefix = \"https://dmsg.net/\";
     custom_domains = vec { \"id.dmsg.net\" };
     governance = principal \"dwv6s-6aaaa-aaaaq-aacta-cai\";
   })"
   icp canister status dmsg_directory -e ic
   ```

   `sha256sum` 须与同一 release 的 `dmsg_directory.wasm.gz.<sha256>.txt` 一致，`icp canister status` 显示的模块哈希也是这个值。记录模块哈希、controllers 和安装参数。

4. 设置备用 controller 和不少于 90 天的 freezing threshold：

   ```sh
   icp canister settings update dmsg_directory -e ic \
     --add-controller <备用 controller> \
     --freezing-threshold 90d
   ```

5. 通过 canister 的默认域名核对。`icp0.io` 网关会验证认证，`raw.icp0.io` 不会：

   ```sh
   ID=$(icp canister status dmsg_directory -e ic --id-only)
   icp canister call -e ic dmsg_directory directory_config '()' --query
   icp canister call -e ic dmsg_directory directory_stats '()' --query
   curl -sS "https://$ID.icp0.io/.well-known/ic-domains"
   curl -sSI "https://$ID.icp0.io/not-found"
   ```

   `directory_config` 应与安装参数一致，`directory_stats` 的 `publications` 为 0，域名列表为 `id.dmsg.net`，最后一条返回 404 和 `cache-control: no-store`。

6. 登记自定义域，见下节。

7. 用每个 `dmsg_user` 的 `user_config` 确认 `directory_canister` 是本 canister，`environment`、`issuer_namespace` 和 `principal_origin` 与本 canister 相同（见 [dmsg_user](../dmsg_user/README.md#初始化参数)）；客户端 `config.toml` 的 `relay` 等于本 canister 的 `delegation_service`。

   ```sh
   icp canister call -e ic dmsg_user user_config '()' --query
   ```

8. 主网验收：用测试账户在客户端启用 principal 并登记一个 controller，确认 home 的 `get_principal` 中 `published_version` 等于 `state.version`。然后核对 directory：

   ```sh
   ACCOUNT=<账户 ID 文本>
   BLOB=$(python3 -c 'import base64,sys; print("".join("\\%02x" % b for b in base64.b32hexdecode(sys.argv[1].upper() + "====")))' "$ACCOUNT")
   icp canister call -e ic dmsg_directory get_publication "(blob \"$BLOB\")" --query
   curl -sS "https://id.dmsg.net/$ACCOUNT" | tee principal.json | sha256sum
   ```

   账户 ID 文本是 12 字节的小写 base32hex（无填充），第二行把它转成 Candid blob。`document_digest` 应等于正文的 SHA-256，`version` 和 `updated_at` 与 home 一致，文档 `id` 等于请求的 URL。再用这个 controller 签发一个 grant，确认 delegation 服务接受、经 `delegation_service` 能查到；退役该 controller 后确认文档随之更新。

9. 交给 SNS，见“交给 SNS”。

### 自定义域

`principal_origin` 的主机名（生产为 `id.dmsg.net`）必须由 ICP HTTP 网关以本 canister 提供。以下按 [ICP 自定义域文档](https://docs.internetcomputer.org/building-apps/frontends/custom-domains/using-custom-domains)（2026-10-08 查阅），执行前再核对一次：

1. 确认 `custom_domains` 已包含该域名（步骤 5 的 `ic-domains` 输出）。
2. 添加 DNS 记录：

   | 类型 | 主机 | 值 |
   | --- | --- | --- |
   | CNAME | `id.dmsg.net` | `id.dmsg.net.icp1.io` |
   | TXT | `_canister-id.id.dmsg.net` | directory 的 canister ID |
   | CNAME | `_acme-challenge.id.dmsg.net` | `_acme-challenge.id.dmsg.net.icp2.io` |

   这些记录必须直接解析，不经过 CDN 或反向代理：代理会让第三方终止 TLS 并进入信任链，也会干扰网关签发证书（Cloudflare 还需关闭 Universal SSL，见上述文档）。父域有 CAA 记录时，确认它不阻止网关签发证书。

3. 预检、登记，再查询状态直到登记完成：

   ```sh
   curl -sL -X GET "https://icp.net/custom-domains/v1/id.dmsg.net/validate"
   curl -sL -X POST "https://icp.net/custom-domains/v1/id.dmsg.net"
   curl -sL -X GET "https://icp.net/custom-domains/v1/id.dmsg.net"
   ```

4. 核对：`curl -sSI https://id.dmsg.net/.well-known/ic-domains` 返回 200 且 TLS 证书有效，`curl -sSI https://id.dmsg.net/not-found` 返回 404。

需要增加其他域名时，先用 `admin_set_custom_domains` 加入新域名，再登记。`principal_origin` 永久不变，它的主机名不能从列表或 DNS 中移除，否则所有 principal 都无法解析。

### 交给 SNS

主网验收完成后，按 [dmsg_handle](../dmsg_handle/README.md#交给-sns) 的流程交给 SNS：

1. 把 SNS root（`d7wvo-iiaaa-aaaaq-aacsq-cai`，[sns_canister_ids.json](../../sns_canister_ids.json) 的 `root_canister_id`）加为 controller，再提交 `RegisterDappCanisters` 提案登记 directory，模板见 [proposal-467.sh](../../proposals/proposal-467.sh)。通过后用 `icp canister status dmsg_directory -e ic` 确认 SNS root 是唯一的 controller，团队 controller 若仍在，用 `icp canister settings update dmsg_directory -e ic --remove-controller <principal>` 移除。
2. 提交 `AddGenericNervousSystemFunction` 提案登记通用函数，目标和验证方法都在 directory 上。需要填写 `topic`，quill 不支持，用 `icp canister call -n ic` 调用 governance 的 `manage_neuron`，参数模板见 [proposal-452.sh](../../proposals/proposal-452.sh)（当时用 dfx 提交）。两个方法分别决定谁能发布和文档在哪里可解析，建议都用关键主题：

   | 目标方法 | 验证方法 | 主题 |
   | --- | --- | --- |
   | `admin_add_user_home` | `validate_admin_add_user_home` | `CriticalDappOperations` |
   | `admin_set_custom_domains` | `validate_admin_set_custom_domains` | `CriticalDappOperations` |

3. 之后用 `ExecuteGenericNervousSystemFunction` 提案执行，载荷是目标方法的 Candid 参数，可用 `didc encode -d src/dmsg_directory/dmsg_directory.did -m <method> '<参数>'` 生成。SNS 只判断调用是否得到回复，不解析返回的 `Result`，执行后用 `directory_config` 确认结果。
4. 升级改用 `UpgradeSnsControlledCanister` 提案，Wasm 用 release 产物，`canister_upgrade_arg` 留空（`post_upgrade` 不读参数）。

### 运维与升级

- **新增 user home**：先以相同的 `environment`、`issuer_namespace`、`principal_origin` 和指向本 canister 的 `directory_canister` 安装新 home，用 `icp canister call -n ic <home> user_config '()' --query` 核对，再由 controller 或 governance 调用 `admin_add_user_home(home)`；`validate_admin_add_user_home` 显示新 home 的分配器指纹。handle、cose、payment 和 commerce 也要登记，见 [dmsg_canisters](../../docs/dmsg_canisters_zh.md)。登记前，该 home 的账户发布返回 `Forbidden`，登记后用 `publish_principal` 补发。已有 home 不能移除。
- **cycles**：发布的执行和文档存储由本 canister 付费。用 `directory_stats` 监控已发布账户数、stable 页数和余额，交给 SNS 后也可以看 SNS root 的汇总。
- **升级**：支持从 schema 6、7、8 原地无损升级。先升级 directory，再逐个升级 user home；用 release 产物升级，交给 SNS 之前，每次升级前留一个快照：

  ```sh
  icp canister metadata dmsg_directory candid:service -e ic > deployed.did
  didc check dmsg_directory.did deployed.did
  icp canister stop dmsg_directory -e ic
  icp canister snapshot create dmsg_directory -e ic
  icp canister install dmsg_directory -e ic --mode upgrade --wasm dmsg_directory.wasm.gz
  icp canister start dmsg_directory -e ic
  ```

  `dmsg_directory.did` 取自同一 release，`didc check` 确认新接口兼容已部署的接口；icp 安装前还会再检查一次，不要用 `--yes` 跳过（见 [dmsg_handle](../dmsg_handle/README.md#运维与升级)）。升级不传参数：`post_upgrade` 不读参数，重新提供 `DirectoryInit` 也不会改变配置。directory 没有跨 canister 调用，停止会立即完成。升级后重复步骤 5，并查询一份已发布的文档；出现问题时，停止 canister 后用 `icp canister snapshot restore` 回到升级前的状态。

- **不要重装**：`reinstall` 会清空全部文档。directory 不保存 `PrincipalState`，home 也不会重发已标记为已发布的版本，文档无法恢复。修改文档响应头、认证表达式或稳定布局的版本，须先实现全部文档的重新认证或迁移。

## 当前限制

- 不支持账户迁移 home（`handoff`），也没有外部 key 预留（`reserve_external_key`）。
- 不能撤回发布：账户启用 principal 后文档一直公开；可以退役全部 controller，但不能删除文档。
- `admin_add_user_home` 不读取新 home 的配置，须由提案人和投票者用 `user_config` 核对。
- `MemoryManager` 释放旧表/旧树后不会归还已分配的桶，线上已初始化实例仍沿用 128 页（256 GiB 上限）桶头；更大规模需通过为新 `dmsg_user` home 绑定独立 `principal_origin`（新目录 canister）水平扩展。
- 当前依赖为 `agent-protocols 0.14.0`；主网 canister ID 已登记在 [.icp/data/mappings/ic.ids.json](../../.icp/data/mappings/ic.ids.json)，但千万级以上真实负载仍未在主网实测。

## 实现

| 文件 | 内容 |
| --- | --- |
| `src/api.rs` | Candid 入口：严格 `inspect_message` 与入参 `guard`、初始化与增量升级、发布规则、单条/批量查询、管理方法与 `validate_*` 预演 |
| `src/http.rs` | HTTP 路由与最多三个首段的 404 证明、预计算响应认证哈希、`MigratingCertMap` 双树与 `CertifiedBatch` |
| `src/store.rs` | schema 8 稳定内存布局、堆缓存 `Config` 与 home 指纹、100 B 定长 `INDEX`、增量迁移与 HTTP 重认证 |
| `src/blob_store.rs` | 256 B 分块正文 arena（`u32` 链式回收、slot 0 统计计数）与按需 raw deflate 编解码 |
| `src/stable_codec.rs` | `Config`（向后兼容 schema 6/7）与历史 `Record` 的紧凑 CBOR 表示 |

文档渲染、配置校验和 home 路由在 [dmsg_protocol::agent](../dmsg_protocol/src/agent.rs)，认证树在 [dmsg_runtime::cert_map](../dmsg_runtime/src/cert_map.rs)，管理权限与预演格式在 [dmsg_runtime::admin](../dmsg_runtime/src/admin.rs)。

## 验证

```sh
cargo test --locked -p dmsg_directory -p dmsg_protocol -p dmsg_runtime --lib
cargo build --locked --release --target wasm32-unknown-unknown -p dmsg_directory
POCKET_IC_BIN=/path/to/pocket-ic cargo test --locked -p dmsg_integration --features pocketic-tests --test directory
POCKET_IC_BIN=/path/to/pocket-ic cargo test --locked -p dmsg_integration --features pocketic-tests \
  --test directory directory_cost_and_rebuild_profile -- --ignored --exact --nocapture
```

`DMSG_WASM_DIR` 可以指向另一份构建，用同样的输入比较 profile。

升级回归使用已发布的目录 Wasm。将 `DMSG_SCHEMA6_DIRECTORY_WASM` 指向 `canisters-v3.1.0` 的 `dmsg_directory.wasm.gz`，将 `DMSG_SCHEMA7_DIRECTORY_WASM` 指向 `canisters-v3.3.0` 的同名文件，然后运行 `cargo test --locked -p dmsg_integration --features pocketic-tests --test directory in_place_upgrade -- --ignored`。每个用例发布 1,100 个账户，检查后台迁移期间更新后的认证正文、计数，以及再次升级后的域名配置。

与 `canisters-v3.3.0` 的 Candid 静态兼容检查通过。与 `canisters-v3.1.0` 比较时，`didc check` 会报告共享 `Error` 多出 `SessionLimitExceeded`。该变体在提交 `8f5b86f5` 引入，早于 schema 8。

- 单元测试：路由与认证库的路径规则一致；404 证明表明请求路径和更具体的通配路径都不存在；用保存的正文摘要计算的认证与直接哈希正文相同；文档响应的认证哈希固定不变；配置与记录的稳定编码往返。`dmsg_protocol::agent` 覆盖渲染、状态不变量、配置校验和 home 路由，`dmsg_runtime::cert_map` 覆盖存在与不存在证明以及树形。
- [directory.rs](../../tests/dmsg_integration/tests/directory.rs)（PocketIC，只安装 directory）：调用者校验、幂等与版本规则、失败不改变已发布的文档、字节上限与安全变更、等价路径与 404、篡改正文被 `ic-response-verification` 拒绝、匿名者、未登记 home 与访客的 ingress 在执行前被拒绝、governance 追加 home 和替换域名及其预演（缺少 `principal_origin` 主机名的列表被拒绝）、升级后配置、文档与 `directory_stats` 一致。
- [control_plane/agent.rs](../../tests/dmsg_integration/tests/control_plane/agent.rs) 的 `self_held_principal_publishes_certified_documents_and_its_grants_are_accepted`：真实 user home 发布到 directory，认证响应通过验证，grant 被 SDK 接受。[user_homes.rs](../../tests/dmsg_integration/tests/control_plane/user_homes.rs) 用 `user_config` 核对新 home 后再在各服务登记。二者需要 `scripts/test-dmsg.sh` 构建的全部 Wasm。

2026-10-08 加入 ingress 过滤、域名检查、`directory_stats` 与 user `user_config` 后，完整的 `scripts/test-dmsg.sh` 在 PocketIC 16.0.0 上通过：Rust 单元与文档测试、Clippy `-D warnings`、Wasm 与 Candid 一致性、跨语言协议向量、PocketIC `control_plane` 113 项与 `directory` 4 项、SDK 26 项；profile 单独运行通过。此前（提交 `9d2bcd9`）部署命令在隔离的 dfx 0.32.0 本地副本上运行过：按 release.yml 加入 Candid 元数据、shrink 并 `gzip -n`（未运行 wasm-opt）后安装，模块哈希等于 gzip 产物的 SHA-256；`directory_config`；本地网关返回域名列表与 404；两个 `validate_*` 预演和管理方法；停止、快照、空参数升级和启动后配置与域名不变。`get_publication` 的验收命令、主网部署、自定义域登记和 SNS 提案没有运行。


## PrincipalDocument 展示字段与认证查询（2026-10-22）

目录现在发布完整的官方 PrincipalDocument，包括名称、简介、头像 URL、具名链接和 extra；规范 ID、控制者、服务地址、稳定 HTML alias 与更新时间仍由账户状态和固定配置生成。`principal_document(account_id)` 与 HTTP 返回相同 JSON，提供 `["documents", account_id]` 的认证批次。HTTP 与 JSON 查询共用 fork 认证根；稳定内存 4/5 保存新增文档认证 map。schema 升至 7，不兼容旧开发布局。HTTP 响应头未改变。

新元数据计入 64 KiB 文档预算；上文历史容量/费用样本不代表带满额元数据的新账户。相关验证覆盖字段往返、控制者不被资料编辑覆盖、HTTP/查询内容一致和旧版本拒绝。
