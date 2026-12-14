# dmsg_commerce

dMsg 的商业服务 canister，承担三项职责：

1. **集成注册表**：保存治理登记的应用（`AppRegistration`）和产品（`ProductRegistration`），并发布认证配置。`dmsg_user`、`membership` 和客户端都从这里读取。
2. **通用现金结算**：为任何已登记产品收取 ckUSDC / ckUSDT。每个订单有独立的收款子账户，按账本分别记账，负责入金核验、原路退款和商户收入归集。结算部分不写死 dMsg 的收款方。
3. **dMsg 账户产品**：作为产品 `dmsg` 的报价权威与适配器，提供年度套餐、现金升级和存储包，接受 `membership` 的 PANDA 全额抵扣决定，以及治理授权验证方提供的 Apple、Google Play 和 Stripe 交易事实，并把合同投影成认证资源权益，以及 `dmsg_user` 使用的 UTC 月执行额度。

完整接口见 [dmsg_commerce.did](dmsg_commerce.did)。公开合同见 [commerce v2](../../docs/protocol/commerce.md) 与 [integration](../../docs/protocol/integration.md)；类型见 [integration_billing](../dmsg_types/src/integration_billing.rs)、[billing](../dmsg_types/src/billing.rs)；纯规则见 [commerce_v2](../dmsg_protocol/src/commerce_v2.rs) 与 [product_book](../dmsg_protocol/src/product_book.rs)。

## 架构设计

### 组件关系

```mermaid
flowchart LR
  APP["dMsg 客户端"] -- "prepare / quote / open<br/>funding / refund" --> C["dmsg_commerce"]
  W["付款钱包"] -- "icrc1_transfer<br/>到订单子账户" --> L["ckUSDC / ckUSDT 账本"]
  C -- "icrc3_get_blocks<br/>icrc1_transfer" --> L
  C -- "authorize_product_billing<br/>verify_application_authorization<br/>verify_product_account" --> U["dmsg_user"]
  U -- "read_integration_configuration<br/>get_execution_entitlement" --> C
  M["membership"] -- "verify_billing_offer / reserve / apply<br/>read_integration_configuration" --> C
  C -- "refresh_panda_claim_lease<br/>get_panda_claim_for_product" --> M
  C -- "产品回调" --> P["外部产品 adapter"]
  P -- "get_checkout_for_product" --> C
  G["governance"] -- "注册、资产、目录、暂停" --> C
  PA["controller / governance / 价格权威"] -- "publish_settlement_price" --> C
  C -- "定时归集到固定 merchant" --> MER["商户账户"]
  CL["私有云端"] -- "get_entitlement_batch<br/>get_catalog" --> C
```

| 组件                  | 与 commerce 的关系                                                                                                                                                                                    |
| --------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `dmsg_user`           | dMsg 账户的受益权威：核验设备批准（`verify_application_authorization`）、个人账户的产品授权（`authorize_product_billing`）和账户状态（`verify_product_account`）；读取注册配置，为账户拉取月执行额度 |
| `membership`          | PANDA 资格、神经元全局占用和全额抵扣决定；以结算服务身份调用本 canister 的 dMsg 产品回调                                                                                                              |
| ckUSDC / ckUSDT 账本  | `Local` 之外只接受这两个主网账本，要求 6 位小数、支持 ICRC-1 与 ICRC-3；入金只认 `1xfer`/`2xfer` 区块                                                                                                 |
| 外部产品（TokenList） | 自己实现产品回调和受益权限，commerce 只做现金结算，参见 [account product 示例](../../examples/dmsg-account-product/README.md)                                                                         |
| governance            | 初始化时固定的管理主体，与 controller 一起可调用全部治理方法                                                                                                                                          |
| 价格权威              | 可选；governance 指定的 principal 也可以发布，未指定时 controller/governance 手动发布长期价格                                                                                                         |
| 商户                  | 产品注册中 `merchant` 账户的 owner，自动接收服务结束后的收入                                                                                                                                                  |
| 私有云端              | 读取认证目录和资源权益；独立的 Apple 验证方验证交易并提交事实，最终权益仍由 commerce 认证发布 |

### App Store 适配

2026-11-15 退款撤回复核（基于 `4c76616b`，未部署）：旧版本未保存或已跨月裁剪的退款合同，先根据已存交易观察重建零服务终止记录，再恢复剩余权益，避免补发退款期间的月度执行额度。退款撤回重新检查正式 Apple 套餐与既有非 Apple 套餐的互斥；Sandbox 仍可共存且不覆盖正式套餐。

复核验证：两项新增回归测试先复现失败，修复后 commerce 单元测试 57 项通过、2 项容量测试忽略；5 项常规 App Store PocketIC 测试通过。另用 `00d99bf8` 独立构建的真实旧 Wasm 显式运行历史退款升级测试，通过未交付退款和跨月裁剪两条路径。原 pre-IAP 迁移测试未运行。commerce、types、client/mobile 和集成测试的严格 Clippy、格式与生成 Candid 核对通过；没有改变稳定存储或公开接口。未执行真实 Apple 交易、生产配置核验或部署。

历史退款升级回归需要 `DMSG_PRE_REFUND_COMMERCE_WASM` 指向 `00d99bf8` 的 commerce Wasm；旧版本应使用独立 target 目录构建，当前 `DMSG_WASM_DIR` 仍须指向修复后的 Wasm：

```sh
DMSG_PRE_REFUND_COMMERCE_WASM=/path/to/00d99bf8/dmsg_commerce.wasm \
  cargo test --locked -p dmsg_integration --features pocketic-tests --test control_plane \
  apple_refund_reversal_after_legacy_upgrade_excludes_refunded_time -- --ignored --test-threads=1
```

2026-11-15 退款审查（`00d99bf8` 加本次工作树，未部署）：退款早于升级交付时也保存零服务终止记录；原 Apple 有效期内保留替代/退款边界。新增兼容的 `StoreTransaction.is_upgraded: opt bool`，已升级交易不再重新开通会员；只有更晚的可信当前状态可撤回订阅退款，退款期间的执行额度不补发，旧交易不能覆盖新状态。必须先升级 commerce，再发布传递该标记的验证方。已签资源租约最长一小时；已有数据按既有退出策略处理。

本次验证：55 项 commerce 单元测试通过、2 项容量测试忽略；4 项真实 Wasm App Store PocketIC 测试通过，覆盖正式/沙盒退款乱序、旧交易重放、跨月、原地升级、用量不清零及退款撤回；1 项需要 pre-IAP 旧 Wasm 的历史迁移测试未运行。类型与 commerce Clippy、Candid 向后兼容检查通过。未执行真实 Apple 退款、线上通知配置核验或生产部署。

2026-11-11 账号接续修复：50 项 commerce 单元测试通过（2 项容量测试忽略），3 项 App Store PocketIC 测试通过，覆盖正式/沙盒环境下到期换账号重购、旧收据不可迁移、退款、关闭沙盒准入、月度裁剪与升级；旧版 pre-IAP Wasm 迁移测试本次未运行。Clippy 和生成 Candid 核对通过。应先升级 commerce，再发布允许到期换账号购买的 iOS 版本；未部署、未执行真实 Apple 交易验证。客户端与截图记录见 [iOS 验证](../dmsg_ios/VALIDATION.md#app-store-account-detection-and-expired-repurchase-2026-11-11)。

`set_app_store_config` 由 controller/governance 配置验证方、bundle ID、Apple ID、环境和真实商品映射，提案前可用同参数的 `validate_set_app_store_config` 预检；`get_app_store_config` 读取当前配置。只有登记验证方可调用 `apply_app_store_transaction`，客户端不能自行提交付款成功状态。公开数据与设备合同见 [mobile](../../docs/protocol/mobile_zh.md)。

交易绑定 user home、账号和确定性的 `appAccountToken`，同一笔付费交易不能迁移到另一账号。原账号的订阅期结束后，另一账号可以用自己的 token 发起新购买；即使 Apple 沿用原始订阅 ID，也允许新的有效交易接续。服务端核对原账号已记录的到期边界，拒绝重叠的新交易；旧交易的恢复、退款和重试仍归原账号，不能改写当前订阅归属或延长到新账号的期限。月度裁剪保留的历史结束时间继续作为下界，稳定记录布局不变。交易观察按签名时间和验证时间单调推进，重复交付不叠加权益，退款不能被旧观察复活。授予或恢复权益前验证方必须先向 Apple 查询当前状态；已验证撤销可直接提交，不等待额外查询。认证权益最长信任 24 小时的新鲜观察（退款仍由服务端通知即时提交；2026-12-05 从 1 小时放宽，升级 commerce 后验证方可同步放宽复核间隔）。已有有效非 Apple 基础合同与正式 Apple 基础套餐互斥；反过来，正式 Apple 基础合同结束前 `prepare_account_subscription` 也拒绝现金或 PANDA 基础套餐报价，续订由 Apple 完成。Apple 存储包要求有效的 Apple 基础套餐。

Production 配置可通过 `accept_sandbox = opt true` 接受 Sandbox 年度套餐；缺失/false 默认不接收新的沙盒原始订阅。已登记原始订阅继续恢复、续订、撤销与对账。Sandbox 不发放存储包，不要求测试账号白名单。TestFlight 继续使用线上账户和业务服务，生产认证信任根不因交易环境改变。

合同 `AppStore.environment` 为可选字段，旧合同从已有交易事实补全；正式合同优先于 Sandbox，升级仅结束同环境的旧合同，月度计量与资源投影使用相同优先级。沙盒合同不阻止正式现金/PANDA 套餐购买，也不用于现金存储包购买。Apple 交易和原始订阅键均包含环境。真实商品、验证方、网关开关和客户端发行开关需分别配置；本地测试不代表真实 Apple 购买、续订或退款验收。

### 接口与调用者

“订单读者”指付款账户 owner、商户 owner、产品 adapter 和 governance。

| 类别          | 方法                                                                                                                                                                                                | 调用者                                         |
| ------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------- |
| 治理          | `register_integration_app`、`register_integration_product`、`register_settlement_asset`、`verify_settlement_asset`、`set_settlement_price_authority`、`schedule_policy`、`set_admission_pause`、`admin_add_user_home`、`admin_set_limits`、`set_app_store_config` | controller 或 `governance`                     |
| 价格          | `publish_settlement_price`                                                                                                                                                                          | controller、`governance` 或价格权威            |
| 提案预演      | 以上每个方法的 `validate_*`，参数相同                                                                                                                                                               | 任何人（query）                                |
| dMsg 报价     | `prepare_account_subscription`                                                                                                                                                                      | 任何人                                         |
| 结账          | `quote_checkout`、`check_checkout_funding`、`reconcile_checkout`                                                                                                                                    | 任何人                                         |
|               | `open_checkout`、`cancel_checkout`                                                                                                                                                                  | 付款人（即账户批准的 actor）                   |
| 出金          | `claim_checkout_refund`                                                                                                                                                                             | 入金来源 owner 或付款人                        |
|               | `collectable_checkouts`                                                                                                                                                                             | 商户 owner（query，按服务终点分页未归集完的订单） |
|               | `claim_checkout_fee_reserve`                                                                                                                                                                        | 任何人（收款方固定为付款人）                   |
|               | `process_checkout_transfer`、`reconcile_checkout_transfer`                                                                                                                                          | 任何人                                         |
|               | `revise_checkout_transfer_fee`                                                                                                                                                                      | 该笔出金的收款 owner                           |
| 订单查询      | `get_checkout`、`checkout_deposits`                                                                                                                                                                 | 订单读者                                       |
|               | `get_checkout_transfer`                                                                                                                                                                             | 收款 owner 或订单读者                          |
|               | `checkout_operations`、`checkout_transfers`                                                                                                                                                         | 非匿名 caller，只返回自己可读的记录            |
| 公开查询      | `checkout_progress`、`settlement_assets`、`integration_configuration_certificate`、`get_catalog`、`list_catalogs`、`get_entitlement_batch`、`get_commerce_limits`、`commerce_stats`、`get_app_store_config` | 任何人                                         |
| 权益          | `refresh_entitlement`、`refresh_catalog`                                                                                                                                                            | 任何人；`refresh_entitlement` 只刷新已有主体   |
|               | `get_execution_entitlement`                                                                                                                                                                         | 受益主体所属的 user home                       |
|               | `apply_app_store_transaction`                                                                                                                                                                       | App Store 配置登记的验证方                     |
| 跨服务读取    | `read_integration_configuration`                                                                                                                                                                    | 任何人（复制调用，供 user 和 membership 使用） |
|               | `get_checkout_for_product`                                                                                                                                                                          | 该订单的产品 adapter                           |
| dMsg 产品回调 | `verify_billing_offer`、`get_product_decision`                                                                                                                                                      | 本 canister 或 membership                      |
|               | `reserve_product_billing`、`release_product_billing`、`apply_product_decision`                                                                                                                      | 结算服务：现金为本 canister，PANDA 为 membership |
|               | `cancel_cash_contract`、`get_cash_cancellation`                                                                                                                                                     | 本 canister                                    |
| 维护          | `sweep_checkout_history`                                                                                                                                                                            | 任何人                                         |

### 现金结账

1. **报价**：dMsg 产品由 `prepare_account_subscription(app_id, beneficiary, sku, operation_id)` 生成 `BillingOffer`，15 分钟内有效。`quote_checkout(offer, ledger, payer)` 回调产品 `quote_authority` 的 `verify_billing_offer` 确认报价，再用已发布的价格换算金额：`amount_atomic = ceil(amount_usd_micros × 10^6 / price_usd_micros)`。费用准备 `fee_reserve = 2 × max_network_fee`，付款期限 30 分钟，激活期限 24 小时，两者都不超过服务终点。报价不写状态。
2. **批准**：账户设备在 `dmsg_user` 批准 `ApplicationApproval`，其中 `action_digest = checkout_quote_hash(quote)`，`actor` 为付款人。
3. **开单**：付款人调用 `open_checkout`。commerce 重建并比对报价，要求报价引用的价格快照确实已发布且仍有效；同时向受益主体自己的权威（必须列在产品注册的 `beneficiary_authorities` 中）和 user home 核验授权，回调后重读配置和价格。之后保存 `Reserving` 订单，请产品 adapter 预留服务区间，成功后进入 `AwaitingFunding`。
4. **付款**：钱包向报价中的 `deposit`（owner 为 commerce，子账户为订单 ID）转入 `amount + fee_reserve`。只认 `icrc1_transfer` 或 `icrc2_transfer_from` 产生的转账区块。
5. **核验入金**：任何人可调用 `check_checkout_funding(order_id, block)`。commerce 从账本读取区块（必要时沿账本返回的归档回调），以 `(ledger, block)` 去重。合格入金须满足：来自报价账本和付款人、金额足额、区块时间在 `[quoted_at, funding_deadline)` 内，并在激活期限前完成核验。满足时，同一消息内写入资金分类和不可变的 Apply 决定，随后调用 adapter。错账本、错来源、不足、多付、重复和迟到的入金，全部记为来源方的可退余额。
6. **交付**：adapter 返回 `Applied` 回执，订单即为 `Applied`；返回拒绝回执，订单转为 `RefundCommitted`，价格和费用准备转为该笔入金的可退余额。调用结果未知时订单保持 `Applying`，`reconcile_checkout` 先查原决定的回执再重放；超过激活期限的 Apply 由 adapter 确定拒绝。

| 状态              | 含义                       | 推进                                                         |
| ----------------- | -------------------------- | ------------------------------------------------------------ |
| `Reserving`       | 订单已保存，产品预留未确定 | `reconcile_checkout` 重试；付款人可取消                      |
| `AwaitingFunding` | 已预留，等待入金           | 合格入金进入 `Applying`；超过激活期限或被取消进入 `RefundCommitted` |
| `Applying`        | Apply 决定已冻结           | `reconcile_checkout` 查回执或重放                            |
| `Applied`         | 已交付                     | 收入按服务期线性赚取；服务尚未开始时可取消                   |
| `RefundCommitted` | 确定不交付或已取消         | 来源方领取退款                                               |
| `Rejected`        | 产品拒绝预留               | 释放预留；已有入金可退                                       |

`cancel_checkout` 只能由付款人调用：`Reserving` 和 `AwaitingFunding` 直接转为 `RefundCommitted` 并释放预留；未开始的 `Applied` 服务（例如未来续期）可以取消；首份现金基础会员还可在开始后七天内按未履约时间退款，停止点不得早于已签发的资源租约。`CheckoutView.cancellation` 返回取消回执和实际停止时间；部分退款后账务仍可为 `Applied`，以保留已赚收入的归集，客户端须据取消回执显示关闭中或已取消。退款转账只有 `Succeeded` 才算已发出，`RefundCommitted` 本身不代表到账。未付款的订单在激活期限（开单后 24 小时）前一直占用主体的产品区间，用户放弃购买时，客户端应调用 `cancel_checkout` 释放。

### 资金与出金

每个订单按账本分别记账，任何时刻都满足 `incoming = refundable + service + fees + outgoing`。每次保存都会检查，不守恒直接 trap。

| 出金       | 入口                                                         | 金额                                                                                          |
| ---------- | ------------------------------------------------------------ | --------------------------------------------------------------------------------------------- |
| 退款       | `claim_checkout_refund(order, ledger, blocks, operation_id)` | 同一账本、同一来源的 1–32 笔入金的可退余额之和，扣除一次网络费后转回来源账户                  |
| 商户收入   | canister 定时归集                                           | 在服务实际结束后一次分配剩余已赚收入，转入订单冻结的 `merchant`；网络费优先用费用准备补贴 |
| 准备金退回 | 定时退回；`claim_checkout_fee_reserve(order)` 可手动推进       | 收入全部归集后剩余的费用准备，转回订单冻结的付款人账户 |

完成全部已赚收入的那次归集会一并带走无法单独退回（不超过一笔账本 fee）的费用准备余额，更大的余额留待退回付款人，所以结清的订单余额都能归零。

定时器每分钟最多处理 32 项到期工作：服务结束（含提前退款的实际停止时间）后分配收入和剩余费用准备的出金腿，并自动派发已分配的收入、退款和准备金退回。每批先为到期转账保留最多 16 个名额，其余按到期顺序补满，避免旧订单积压阻塞已分配转账的重试窗口。任务按时间索引，失败延后，不扫描全部订单；升级后恢复定时器。每条腿冻结源子账户、收款账户、金额、fee、memo（等于腿 ID）和 `created_at_time`。`process_checkout_transfer(id)` 保留为手动恢复入口，正常归集不需要商户调用。

| 状态         | 含义                         | 后续                                                                                                                         |
| ------------ | ---------------------------- | ---------------------------------------------------------------------------------------------------------------------------- |
| `Pending`    | 已分配，未派发               | 定时自动派发，也可用 `process_checkout_transfer`                                                                                                  |
| `InFlight`   | 已派发，或回调被升级打断     | 用原参数重试，账本在 24 小时窗口内去重；或用 `reconcile_checkout_transfer(id, block)` 提交实际区块                           |
| `Unknown`    | 结果未知                     | 同上；此后的明确拒绝不能证明转账未执行                                                                                       |
| `Rejected`   | 账本明确拒绝，此前没有未知结果 | 临时故障可直接重试；`TooOld` 或 `BadFee` 由收款人调用 `revise_checkout_transfer_fee`，以新时间戳、原 fee 或账本期望的 fee（不超过原上限）重发 |
| `Succeeded`  | 已确认区块                   | —                                                                                                                            |
| `Superseded` | 已被修订后的新腿替代         | —                                                                                                                            |

定时任务采用事件驱动定时器（空闲时不唤醒），在每个批次（最多 32 项）中**优先排空到期出金腿**，仅当全部到期出金腿可装入当前批次时才按 `(32 - transfers) / 2` 的剩余名额分配新订单收入，避免出金积压引发 `TooOld` 连锁过期；到期出金腿按每批最多 16 条并发派发，对 `TemporarilyUnavailable`、确定未执行的调用失败以及窗口内的 `InFlight` / `Unknown` 采用指数退避（1 分钟起、上限 1 小时）原参数重试，遇到 `FeeBlocked` 退避 1 天并在 `verify_settlement_asset` 成功后立即唤醒。`BadFee`、其他明确拒绝、`TooOld` 与超出 24 小时窗口的未知结果保留供人工修订或对账，不自动更换时间戳。自动结算使用独立的 `CallBudget::Settlement` 预算与并发池（32 槽），不与外部资金查账或人工转账互相挤占。

若治理将 `max_network_fee_atomic` 设得与 `network_fee_atomic` 相等，则 `fee_reserve_atomic = 2 * max_network_fee_atomic`（跨语言 `commerce_v2` 固定公式）在最后一次收入归集后剩余金额不大于单次网络费，会被直接随收入一并结清，从而把每单出金从 2 笔降至 1 笔。

`created_at_time` 在分配时就已固定，所以出金腿必须在 24 小时内派发；`InFlight` 和 `Unknown` 也要在这个窗口内用原参数重试，才能靠账本去重得到确定结果，超出窗口后只能凭实际区块对账。同一条腿的派发、对账和修订由内存 guard 互斥；升级只丢弃 guard，冻结参数仍保留。

### dMsg 账户产品

| SKU                         | 内容             | 支付方式    | 区间与价格                                                                                       |
| --------------------------- | ---------------- | ----------- | ------------------------------------------------------------------------------------------------ |
| `plus` / `pro` / `max`      | 年度基础套餐     | 现金或 PANDA | 没有有效合同时从当前时间开始；已有合同时只能在到期前 30 天内续期，从原到期日起算一年。价格为目录年费 |
| `upgrade-<plus\|pro\|max>`  | 升级当前现金套餐 | 仅现金      | 从当前时间到现合同到期，按原年度起点折算差价；交付时终止旧合同                                   |
| 64 位十六进制存储产品 ID    | 存储包           | 仅现金      | 需要当前有效且资格正常的基础合同，期限到该合同到期为止，按其年度折算                             |

- 每个主体有一个基础 `ProductBook`，每个存储包各有一个。所有 book 以主体的 `business_revision` 做 CAS；每个 book 同时只有一个未提交预留，最多两个有效合同（当前期和下一期）。
- 交付在一条消息内写入合同、资源和回执。PANDA 交付前先读取 membership 的认领视图，核对报价、承诺期和资格；交付时还会向 `dmsg_user` 核对账户仍为 Active。只有调用账户或 membership 失败时结果才保持未知，其余交付失败都写入确定的拒绝回执，结算方据此退款。
- 尚未开始的现金续期可以取消（见上）。PANDA 合同不可取消，在到期前也不能退出。

### Stripe 订阅

治理通过 `set_stripe_config` 登记验证方、环境与价格映射。验证方用 `apply_stripe_transaction` 或每批最多 64 条的 `apply_stripe_transactions_batch` 提交已核实的订阅状态，按环境和订阅摘要查询 `get_stripe_receipt`。客户标识与原始订阅号不上链。展示条款 v3 使用 `stripe`，旧版 v1/v2 遇到该来源返回 `UnsupportedProtocol`。只有配置已启用的价格、未暂停准入且基础套餐无预留时，符合条件的账户才会获得 Stripe 新购选项。

正式 Stripe 订阅与其他正式商店订阅，以及不早于其起点开始的现金或 PANDA 续期互斥。立即切换会同步结束原现金或 PANDA 的资源合同及产品账本区间，原 PANDA 承诺仍按原期限执行。欠费宽限自首次欠费起最多 14 天，期间发放的租约也受该截止时间约束。退款或争议撤销权益后，恢复时不补发中断期间的额度。实现与本地回归见 [stripe.rs](src/stripe.rs)。

### 资源权益与执行额度

- 受益主体（`Beneficiary`，其 authority 必须在 `user_homes` 中）保存当月及以后的合同、存储包、最后一次服务结束时间和最近一次视图。首次购买或获赠时创建主体，数量受 `max_subjects` 限制。
- 从未购买或获赠的账户没有主体，也没有认证叶：`get_entitlement_batch` 返回不存在证明，配合认证目录即为 Free。`get_execution_entitlement` 对这类账户按目录和 user home 提供的账户创建时间直接计算，不写状态，租约版本为 0；已保存主体的第一次投影是版本 1。
- `EntitlementView` 是合同的投影：当前基础档（没有有效合同时为 Free）加上有效的存储包。租约长度取决于权益能否被收回：首购现金退款窗口内的租约最长一小时；窗口外的现金、已到期和 Free 租约最长 30 天；App Store、Google Play 与 Stripe 租约最长 24 小时（配合服务端通知与验证方刷新）；固定时长赠予/补偿租约最长 7 天（由本 canister 直接撤销并即时重认证）；PANDA 资格可能丢失，由 PANDA 支撑的租约不超过 3 天，也不超过 membership 的资格租约。所有租约都在下一个合同或存储包边界、下一个目录生效时间截止。资格不可核验时，视图截止时间等于签发时间，不会退化为可复用的 Free 租约。视图以 `entitlement_key(beneficiary)` 写入认证树；若重投影结果与现有视图语义一致且未推进 `valid_until_ms`（包括持续 `Unverifiable`/`Suspended`），则跳过 `lease_revision` 递增与认证树重写。
- `refresh_entitlement` 在视图剩余不足 10 分钟、业务版本变化、目录切换或新增目录排期落入旧租约时重新投影，否则返回原视图。新增排期会截断刷新后的租约；仅目录变化沿用已核验资格，不额外读取 SNS。当前合同来自 PANDA 且需要续租时，先调用 membership 的 `refresh_panda_claim_lease`（滚动升级期间若旧版 membership 尚未提供该方法则自动回退到 `refresh_panda_claim`），它在同一个 10 分钟窗口内重新核验合格的认领：membership 返回 `Pending`、`QuotaExceeded`，或调用本身没有完成（membership 停止、`Unavailable`、`ExecutionUnknown`），都表示没有读取 SNS，原资格截止时间继续有效；目录变化仍会更新资源投影和租约版本，但不会延长资格。只有明确的否定答案把合同标为不可核验。两种情况都在 1 分钟内不再重试。
- `get_execution_entitlement(beneficiary, month, account_created_at_ms)` 只接受该主体的 user home，返回视图和当月的 `MonthEntitlement`。当月按合同、资格暂停和实际生效的目录保留连续的真实片段，每段记录原费率和合同来源；资格暂停期间按 Free 计算，从账户创建时间开始积分，最后向下取整。单主体最多保留 64 份基础合同（其中沙盒合同最多 48 份，保留至少 16 个正式/赠予槽位）、每份合同首条暂停保底外加全主体最多 256 条额外暂停（单合同上限 128 条）与 256 个目录版本，限定每月最多 1,025 个片段。超过 64 段的月份需要先升级 user home 的额度校验。user home 最多缓存 1 小时，与资源租约长度无关。
- 新老会员都可享受当前同档套餐更高的资源额度：`effective_limits` 取合同快照与当前目录的逐项较大值，执行额度只比较相同执行权重下的单位；合同价格、期限和 `plan_snapshot` 保持原样。月签名额度按目录实际生效时间分段折算，不追溯改写之前的片段，也不重置已用次数。已有账户刷新权益即可领取新额度，无需重新购买。

### 目录

- 目录固定 4 个套餐（Free 价格为 0），最多 16 个存储产品；同一目录内所有套餐的执行权重相同。
- `schedule_policy` 通常安排至少 7 天后生效、版本和生效时间都递增的新目录；执行权重只能在 UTC 月初变化。最多保留 256 个目录。
- 仅提高额度时可把 `effective_at_ms` 设为 `0`，由 canister 写入发布时刻并立即生效：全部套餐价格、条款摘要/版本、执行权重和存储包必须不变，各项额度都不得降低，且至少一项增加；已有未来排期时不能插入即时目录。发布同时更新当前目录的认证叶，新老会员均可使用增加的额度。
- 到达生效时间后，新目录自动用于报价和投影；认证叶 `get_catalog` 需要在生效后由任何人调用一次 `refresh_catalog` 更新，升级时也会刷新。
- dMsg 报价的条款摘要取产品注册的 `terms_hash`，条款随注册更新生效，与目录排期无关；目录的 `terms_digest` 只描述该目录版本。两者都是服务条款英文原文的 SHA-256，见[部署步骤](#步骤)第 3 步。

### 限流与容量

准入上限由治理用 `admin_set_limits` 设定，`get_commerce_limits` 查询当前值；只拒绝新的主体、订单和外部调用，已接受操作的恢复不受影响。

| `CommerceLimits` 字段       | 含义                                                       | 上界        |
| --------------------------- | ---------------------------------------------------------- | ----------: |
| `max_subjects`              | 受益主体数，包含购买及获赠账户                             |  50,000,000 |
| `max_hot_orders`            | 热订单数，包含所有有效订阅；不大于 `max_orders`            | 100,000,000 |
| `max_orders`                | 累计订单身份（热与冷，与主体上限解耦）                     | 100,000,000 |
| `daily_orders`              | 每 UTC 日的新订单                                          |  1,000,000 |
| `calls_per_minute`          | 资金、产品与出金调用（查账、预留、Apply、取消、派发、对账） |    100,000 |
| `calls_per_caller`          | 上一项中单个 caller 每分钟可用的份额；派发出金的运维 principal 需要比终端用户多 | `calls_per_minute` |
| `authorizations_per_minute` | 授权（`quote_checkout`、`open_checkout`）                  |    100,000 |
| `refreshes_per_minute`      | PANDA 资格刷新                                             |    100,000 |

资金类调用每个 caller 的额度由 `calls_per_caller` 设定；授权每 caller 固定 10 次、资格刷新每 caller 固定 20 次；user home 为其账户刷新时可用全部全局额度。每类预算保存当分钟的累计数和每个 caller 的计数，判定不随 caller 数量变慢。其他固定上限：

| 项目                   | 限制                                                                 |
| ---------------------- | -------------------------------------------------------------------- |
| 同时进行的受保护调用   | 按池隔离：资金 64 / 产品 64 / 权益 64 / 人工出金 64 / 自动结算 32    |
| 应用 / 产品注册        | 64 / 256                                                             |
| 结算资产               | 2 个，每种资产最多一个                                               |
| 每个账本的有效价格快照 | 256（先清理过期条目，仍满时按 `policy_version` FIFO 淘汰最旧快照）   |
| 每个主体的合同 / 存储包 | 64（保留当月计量与可恢复的商店合同） / 64                        |
| 入口拦截（`inspect_message`） | 显式 update 白名单、载荷大小上限、治理/验证方/收款方/订单存在性预检 |

只有实际发出的外部调用才计入额度；本地退款分配、重复请求和被 guard 拦下的并发调用不计。计数按分钟保存在 heap，升级时由 `pre_upgrade` 写入稳定内存。全局额度只影响可用性：大量不同的 principal 可以在一分钟内耗尽它，但不会影响资金。

### 历史归档

`sweep_checkout_history` 每次最多归档 32 个订单和 32 条出金腿；当无到期结算任务时，事件驱动定时器也会在归档截止时间后额外宽限 7 天自动执行清扫：

- 订单须没有可退余额（不大于单次网络费的粉尘余额不阻断归档，也不会把已归档订单重新拉回热表）、服务准备、费用准备和未完成出金，并已有确定的产品结果（过期未入金的 `AwaitingFunding` 订单在 `activation_deadline_ms + 30 天` 后归档并转为 `RefundCommitted`）；在最后一次资金变动与服务终点（或激活期限）两者较晚值之后 30 天归档。
- 归档本地适配器订单时，同步清理已不可取消的 `DELIVERED` 决定、已过期的单次存储加购 `BOOKS` 行以及已过期的 `RELEASED` 标记。
- 出金腿在 `Succeeded` 或 `Superseded` 之后 30 天归档。`Unknown`、未完成的出金和未结清的资金不会归档。
- 冷订单在产品预留已解决后删除重复授权；过期未入金的订单保留原授权，直至适配器确认释放。归档会删除决定正文，保留输入摘要、完整报价、最终回执、入金引用和账本余额。直接读取和读者索引照常可用。迟到的入金会把原订单恢复为热记录，并原路退款。区块去重记录和订单 ID 永不回收。

`Applied` 订单要等自动归集全部收入、退回可支付的费用准备且所有出金完成后才能归档。最后一次归集带走无法单独退回的余额；更大的余额由定时任务自动退回付款人，`claim_checkout_fee_reserve` 仍可手动推进。

### 存储

升级时，后台按页为既有热订单补齐过期索引。

稳定布局为 schema 9，并向后兼容惰性解码 schema 8 记录（`Subject`、`Order`、`Transfer` 及 Apple/Play/Promo 均按首字节区分旧 map 与新 `[9, compact_map]` 整数键紧凑 CBOR；不兼容的 schema 直接 trap）。`MemoryManager` 使用 128 页（8 MiB）的分配桶，可寻址 256 GiB。`governance` 不再写入 `ORDER_READERS` / `TRANSFER_READERS` 每条冗余索引行，治理分页直接跨热表与冷表归并读取。

| Memory | 内容                                                       |
| -----: | ---------------------------------------------------------- |
|      0 | 配置 `StableCell`：初始化参数、准入上限、暂停状态、每日订单、分钟总量计数（不持久化临时每 caller map）及认证树迁移状态（key 13） |
|      1 | `SUBJECTS`：主体 → 合同、存储包与当前视图（schema 9 紧凑 CBOR，引用 `user_homes` 索引与目录版本） |
|      6 | `CATALOGS`：版本 → 目录                                    |
|   8、9 | 应用、产品注册                                             |
|     10 | 结算资产，含验证标记与当前观测到的 fee                     |
| 11、24 | 热订单、冷订单（schema 9 外置产品/价格快照并去重 `BillingOffer`） |
|     12 | 入金：`(订单, 区块)` → `CheckoutDeposit`                   |
| 13、25 | 热出金腿、冷出金腿（schema 9 去重 `memo`/`max_fee_atomic`） |
|     14 | 区块去重：`(ledger, block)` → 订单                         |
|     15 | 价格权威（可用 `clear_settlement_price_authority` 清除）   |
|     16 | 产品 book（已过期存储加购 book 随归档清理）                |
|     17 | 已交付现金决定（按合同 ID；PANDA 不写入，取消或归档后清理） |
|     18 | 产品回执（按决定 ID）                                      |
|     19 | 现金取消回执                                               |
|     20 | 已释放的产品操作（按 `(app_id, operation_id)` 域隔离，兼容读取旧裸 key，过期归档后清理） |
|     21 | 价格历史：`(ledger, policy_version)` → 资产快照（每账本最多 256 条，先清过期再 FIFO 淘汰） |
| 22、23 | 订单、出金腿的读者索引（不含 `governance`）                |
| 26、27 | 订单、出金腿的归档到期索引                                 |
| 28、29 | 旧版 `CertMap` 叶子与节点（仅升级迁移期间保留，迁移核对一致后 O(1) 清空） |
|     30 | 商户归集索引：`(商户 owner, 服务终点, 订单)` → 未归集完的 `Applied` 订单 |
| 31、32 | 自动结算截止时间索引与任务索引：订单收入 / 出金腿，固定批次处理 |
|     33 | 自动结算索引补建游标，订单和转账分别推进，每分钟各最多补建 16 条热记录 |
|     34 | 出金腿的到期子索引，优先排空到期转账                       |
|     35 | Apple 配置：验证方、应用、环境与商品映射                   |
|     36 | Apple 交易观察与指纹（紧凑 CBOR，省略可派生 `app_account_token`） |
|     37 | 原始 Apple 订阅当前接续的受益账号（紧凑 `Beneficiary`）    |
|     38 | Google Play 配置：验证方、包名、环境与商品/选项/优惠映射   |
|     39 | Google Play token 观察（紧凑指针指向 `40` 中最新回执，消除双份 `PlayTransaction` 存储） |
|     40 | Google Play 回执（紧凑 CBOR，省略可派生 `account_binding`） |
|     41 | Promo 配置：启用开关与验证方                               |
|     42 | Promo 发放回执（紧凑 CBOR）                                |
|     43 | Promo 按档位/时长/补偿类别的累计统计                       |
| 44、45 | 新版 `CompactCertMap::new_32`：85 B 内部节点与 65 B 叶子 slab（合计 150 B/叶） |
|     46 | `PRODUCT_HISTORY`（40 B 定长键）：订单引用的不可变版本化 `ProductRegistration` 快照 |
|     47 | `PRICE_ARCHIVE`（40 B 定长键）：仅在已提交订单引用时写入的 `SettlementAsset` 快照 |
|     48 | Stripe 验证方、环境与价格映射 |
|     49 | Stripe 订阅的最新观察与指纹 |
|     50 | Stripe 合同分段与交付回执 |

heap 保存配置缓存（含每 caller 限流表）、目录与已认证目录缓存、应用/产品/资产与版本快照缓存、调用 guard 和定时器/退避状态。新安装 canister 直接使用 `CompactCertMap::new_32`（`memory(44..=45)`）；从 schema 8 升级时，`post_upgrade` 先在线迁移最多 1,024 条叶子，更大规模由定时器每批 512 条增量双写迁移，核对 `len()` 与 `root_hash()` 完全一致后以 O(1) 清空旧 `memory(28..=29)` 并切换至 `Ready`。

### 新增批量与只读预览接口

- `apply_app_store_transactions_batch(vec StoreTransaction)` / `apply_google_play_transactions_batch(vec PlayTransaction)`：单条 update 最多提交 64 条已验证交易，逐条返回独立结果，并在末尾仅发布一次认证根。
- `refresh_entitlement` 一并认证当时生效的目录；即使账户没有权益记录，也能用缺席证明和新目录计算 Free 限额。
- `prepare_account_subscription_query` / `quote_checkout_query`：本地报价只读 `query` 预览接口（客户端仍本地校验并在 `open_checkout` 中经共识复核）；旧版 update 接口保留兼容。
- `clear_settlement_price_authority` / `validate_clear_settlement_price_authority`：治理清除已委派的价格权威，恢复为仅 governance/controller 可发价。

## 部署流程

### 初始化参数

| `CommerceInit` 字段   | 要求                                                                                                                                                                                                             |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `environment`         | `Production`、`Staging` 或 `Local`。非 `Local` 只接受主网 ckUSDC（`xevnm-gaaaa-aaaar-qafnq-cai`）和 ckUSDT（`cngnf-vqaaa-aaaar-qag4q-cai`），验证资产时必须提供真实转账区块；`Production` 的产品注册也只能列出这两个账本 |
| `governance`          | 与 controller 一起可调用全部治理方法，初始化后不可修改。每个治理方法都有同参数的 `validate_*` query，按当前状态执行相同检查并渲染提案说明，可登记为 SNS 通用函数的验证方法                                      |
| `membership_canister` | 共享 `membership` 的 ID，初始化后不可修改                                                                                                                                                                        |
| `user_homes`          | 1–256 个 `dmsg_user` ID，不得重复；之后只能用 `admin_add_user_home` 追加。新 home 还需加入 dMsg 产品登记的 `beneficiary_authorities`                                                                           |
| `catalog`             | 初始目录：`schema = 1`，`version > 0`，`effective_at_ms` 不晚于安装时间；4 个套餐的 `catalog_version` 等于目录版本，Free 价格为 0，执行权重一致                                                                 |
| `limits`              | 初始 `CommerceLimits`，见“限流与容量”；之后由 `admin_set_limits` 调整。`max_subjects` 计入购买及获赠账户                                                                                                           |

`governance` 和 `membership_canister` 不能是匿名 principal 或管理 canister，参数不合法时安装失败。

### 依赖关系

`dmsg_user` 的 `UserInit` 需要 `commerce_canister` 和 `membership_canister`；commerce 需要 `membership_canister` 和 `user_homes`；membership 安装后，由它的 governance 调用 `configure_panda_service`，其 `commerce_homes` 把每个 user home 映射到服务它的 commerce。因此要先创建全部 canister ID，再分别安装。

### 多实例

commerce 按 user home 分区：一个 `dmsg_user` 只能列在一个 commerce 的 `user_homes` 里，它的 `UserInit.commerce_canister` 指向该实例，账户的订单、主体和认证叶都只在该实例。每个实例独立持有注册表、结算资产、价格、目录和订单，因此治理要在每个实例分别登记产品、应用与资产，价格要在每个实例发布，商户也要在每个实例归集。共享的只有 `membership`：它的 `PandaServiceConfig.commerce_homes` 列出每个 user home 的 commerce，按申请所在的 home 读取注册并回调该实例的产品 adapter，神经元占用仍是全局唯一。

私有云端把 `COMMERCE_CANISTER` 配置为按 user home 的映射（单实例仍可填一个 ID），目录和权益证明都按账户 home 的 commerce 验证。桌面客户端按 `dmsg_handle` 的 home 列表定位账户所在的 user home，并从该 home 的 `UserInit.commerce_canister` 取得 commerce，因此不同 home 可以指向不同实例。

何时加实例：`commerce_stats` 中 `subjects`、`hot_orders + archived_orders` 接近 `max_subjects`、`max_orders` 的 60%，或冷订单累计接近 1,000 万（订单 ID 和区块去重记录永不回收，`MAX_ORDERS` 是终身上限）时，新的 user home 应指向新的 commerce 实例，而不是继续提高旧实例的上限。

### 步骤

以下命令在仓库根目录执行，以主网环境 `-e ic` 为例（按 principal 调用时用 `-n ic`），本地开发时去掉该参数。

1. 在待部署的提交上完成验证，工作区不能有未提交的改动：

   ```sh
   POCKET_IC_BIN=/path/to/pocket-ic make test-dmsg
   ```

2. 创建 canister ID：

   ```sh
   icp canister create dmsg_commerce -e ic
   icp canister create membership -e ic
   icp canister create dmsg_user -e ic
   ```

3. 把初始化参数保存为 `commerce-init.did`，然后安装 commerce。下例使用默认目录的价格与额度，实际取值以治理批准的为准；`blob` 中每个字节写成 `\xx`：

   `terms_digest` 填服务条款英文原文的 SHA-256。条款按版本发布在 dmsg.net 的 `/_/terms/v<N>.txt`（源文件在 [dmsg_frontend/static/_/terms](../dmsg_frontend/static/_/terms)），`node scripts/terms-digest.mjs --hex` 输出当前版本的摘要，套餐的 `terms_version` 取同一个 N：

   ```candid
   (record {
     environment = variant { Production };
     governance = principal "<governance>";
     membership_canister = principal "<membership ID>";
     user_homes = vec { principal "<dmsg_user ID>" };
     limits = record {
       max_subjects = 1_000_000 : nat64; max_hot_orders = 1_000_000 : nat64; max_orders = 10_000_000 : nat64;
       daily_orders = 10_000 : nat32; calls_per_minute = 400 : nat32; calls_per_caller = 40 : nat32;
       authorizations_per_minute = 200 : nat32; refreshes_per_minute = 200 : nat32;
     };
     catalog = record {
       schema = 1 : nat16;
       version = 1 : nat64;
       effective_at_ms = <不晚于安装时间的 Unix 毫秒> : nat64;
       terms_digest = blob "<32 字节条款摘要>";
       storage_products = vec {};
       plans = vec {
         record { plan_id = variant { Free }; catalog_version = 1 : nat64; terms_version = 1 : nat64; price_cents = 0 : nat64;
           limits = record { storage_bytes = 268_435_456 : nat64; active_channels = 10 : nat64; monthly_execution_units = 10 : nat64 };
           weights = record { version = 1 : nat64; ed25519 = 1 : nat64 } };
         record { plan_id = variant { Plus }; catalog_version = 1 : nat64; terms_version = 1 : nat64; price_cents = 1_000 : nat64;
           limits = record { storage_bytes = 1_073_741_824 : nat64; active_channels = 100 : nat64; monthly_execution_units = 100 : nat64 };
           weights = record { version = 1 : nat64; ed25519 = 1 : nat64 } };
         record { plan_id = variant { Pro }; catalog_version = 1 : nat64; terms_version = 1 : nat64; price_cents = 5_000 : nat64;
           limits = record { storage_bytes = 10_737_418_240 : nat64; active_channels = 1_000 : nat64; monthly_execution_units = 1_000 : nat64 };
           weights = record { version = 1 : nat64; ed25519 = 1 : nat64 } };
         record { plan_id = variant { Max }; catalog_version = 1 : nat64; terms_version = 1 : nat64; price_cents = 20_000 : nat64;
           limits = record { storage_bytes = 107_374_182_400 : nat64; active_channels = 10_000 : nat64; monthly_execution_units = 10_000 : nat64 };
           weights = record { version = 1 : nat64; ed25519 = 1 : nat64 } };
       };
     };
   })
   ```

   ```sh
   ARGS=$(didc encode -d src/dmsg_commerce/dmsg_commerce.did -t '(CommerceInit)' "$(cat commerce-init.did)")
   icp deploy dmsg_commerce -e ic --args "$ARGS" --args-format hex
   icp canister status dmsg_commerce -e ic
   ```

   icp 不按接口给安装参数定类型：直接用 `--args-file` 时，四个套餐的 `plan_id` 会被推断成同一种 variant，安装报 `catalog: NotFound`。所以先用 `didc` 按 `CommerceInit` 编码，再以 hex 传入。

   `icp deploy` 按 icp.yaml 用 [recipes/rust.hbs](../../recipes/rust.hbs) 构建（与 canisters-release.yml 相同的 Candid 元数据、shrink、wasm-opt -O3 和 `gzip -n`），并写入环境变量 `PUBLIC_CANISTER_ID:<名称>`。用 `icp canister status` 记录实际的模块哈希和 controllers。

4. 安装 `dmsg_user`，其中 `commerce_canister`、`membership_canister` 指向上面的 ID，其他字段见 [dmsg_user](../dmsg_user/README.md)。然后安装 `membership`，并由它的 governance 调用 `configure_panda_service`，其中 `commerce_homes` 列出 `{ user_home = <dmsg_user ID>; commerce_canister = <本 canister> }`，`qualifications_per_minute` 按活跃 PANDA 会员数设置（每会员每 3 天约一次 SNS 读取），见 [membership](../membership/README.md)。

5. 用 governance 身份按顺序完成配置。产品必须先于引用它的应用登记：

   1. 登记 dMsg 产品。`quote_authority` 和 `adapter` 为 commerce，`beneficiary_authorities` 列出全部 user home，`terms_hash` 与目录的 `terms_digest` 相同，报价使用它；`ledgers` 可以先只列出首发资产，以后再更新注册加入另一个：

      ```sh
      icp canister call -e ic dmsg_commerce register_integration_product '(record {
        version = 2 : nat16; environment = variant { Production };
        product_id = "dmsg"; config_version = 1 : nat64;
        quote_authority = principal "<commerce ID>"; adapter = principal "<commerce ID>";
        beneficiary_authorities = vec { principal "<dmsg_user ID>" };
        subject_schema = "dmsg-account-v1"; subject_size = 12 : nat16;
        merchant = record { owner = principal "<商户 owner>"; subaccount = null };
        ledgers = vec { principal "xevnm-gaaaa-aaaar-qafnq-cai" };
        terms_hash = blob "<32 字节条款摘要>"; paused = false })'
      ```

   2. 登记 dMsg 应用。客户端以 `app_id = "dmsg"` 购买，要求应用具备 `Checkout` 能力，并且注册的环境与客户端配置一致（服务哪些 user home 由登记它的 commerce 决定）；dMsg 自身的操作以 `https://dmsg.net` 作为应用 origin（桌面端没有网页 origin），dmsg.net 的网页经 dmsg-connect/1 发起的请求共用同一 origin：

      ```sh
      icp canister call -e ic dmsg_commerce register_integration_app '(record {
        version = 1 : nat16; environment = variant { Production };
        app_id = "dmsg"; config_version = 1 : nat64;
        origins = vec { "https://dmsg.net" };
        product_ids = vec { "dmsg" };
        capabilities = vec { variant { Checkout } }; profiles = vec {};
        authentication_receiver = principal "<dmsg_user ID>";
        action_authority = principal "<dmsg_user ID>";
        action_schema = null; paused = false })'
      ```

   3. 登记结算资产。`network_fee_atomic` 取账本当前的 `icrc1_fee`，`max_network_fee_atomic` 不低于它且不超过 10,000,000；价格观测窗口最长一年（365 天）：

      ```sh
      icp canister call -n ic xevnm-gaaaa-aaaar-qafnq-cai icrc1_fee '()' --query
      icp canister call -e ic dmsg_commerce register_settlement_asset '(record {
        version = 2 : nat16; policy_version = 1 : nat64; environment = variant { Production };
        ledger = principal "xevnm-gaaaa-aaaar-qafnq-cai"; asset = variant { CkUsdc };
        decimals = 6 : nat16; price_usd_micros = 1_000_000 : nat;
        price_observed_at_ms = <当前 Unix 毫秒> : nat64; price_valid_until_ms = <+364 天以内> : nat64;
        network_fee_atomic = <icrc1_fee> : nat; max_network_fee_atomic = <上限> : nat; enabled = true })'
      ```

   4. 验证账本。`sample_transfer` 为该账本上任意一笔普通转账的区块号；commerce 会核对小数位、fee、ICRC-1/ICRC-3 支持，并读取这个区块：

      ```sh
      icp canister call -e ic dmsg_commerce verify_settlement_asset \
        '(principal "xevnm-gaaaa-aaaar-qafnq-cai", opt (<区块号> : nat))'
      ```

   5. 价格权威可选：手动维护长期价格时，由 controller/governance 直接发布即可，不需要后台任务。若设置 `set_settlement_price_authority(principal "<价格权威>")`，该 principal 可以随时改价，必须按最小权限管理；脱锚或异常时用下面的资产暂停（见“治理变更”）。

6. 客户端无需配置：它从账户所在 home 的 `UserInit` 读取 commerce 与 membership。同步更新私有云端信任的 commerce canister ID。

7. 部署后检查：

   - `settlement_assets` 显示 `ledger_verified = true`，价格在有效期内。
   - `integration_configuration_certificate("dmsg", opt "dmsg")`、`get_catalog` 的证书能通过客户端验证，`get_commerce_limits` 与安装参数一致，`commerce_stats` 显示 `certified_leaves = 3`（产品、应用、目录）和 `cycles`。
   - 用小额真实资金完成一次完整流程：报价、开单、付款、`check_checkout_funding` 后订单为 `Applied`，`get_entitlement_batch` 显示对应套餐；再向订单子账户多转一笔，完成 `claim_checkout_refund` 和 `process_checkout_transfer`；`collectable_checkouts` 列出该订单；服务期结束后等待定时任务归集、派发并退回准备金，核对商户和付款人实际到账。
   - 为 canister 设置冻结阈值和 cycles 余额告警，并把 `icp canister status` 的 controllers 记录到部署记录。

### 增加 ckUSDT

代码已经支持主网 ckUSDT（`cngnf-vqaaa-aaaar-qag4q-cai`），启用它需要完成资产登记和产品登记两部分：

1. 按上述资产登记步骤使用 `asset = variant { CkUsdt }`、`decimals = 6` 和 ckUSDT 账本 ID；fee 从该账本的 `icrc1_fee` 读取，报价参考价格由治理明确设置。
2. 调用 `verify_settlement_asset`，提供 ckUSDT 账本上一笔真实普通转账的区块号，核对返回 `Ok`。
3. 读取当前 dMsg 产品注册，增加 `config_version`，在 `ledgers` 中保留 ckUSDC 并追加 ckUSDT，再调用 `register_integration_product`。商户、受益权威和其他字段沿用当前登记。
4. 核对 `settlement_assets` 中 ckUSDT 的 `ledger_verified` 和 `enabled` 均为 `true`，产品的 `ledgers` 包含两个账本。客户端重新读取付款资产后即可选择 ckUSDT；报价、入金、退款和收入归集始终使用订单选定的账本。

界面与管理校验信息使用准确的代币代号 `ckUSDC` / `ckUSDT`。Candid 和序列化合同中的枚举仍为 `CkUsdc` / `CkUsdt`，它们不是展示名称。

### 运维

commerce 自动执行收入归集、费用准备退回和已分配出金的派发；其余运维任务及异常恢复如下：

| 任务         | 方法                                                                                        | 调用方                 | 频率与要求                                                                                       |
| ------------ | ------------------------------------------------------------------------------------------- | ---------------------- | ------------------------------------------------------------------------------------------------ |
| 发布价格     | `publish_settlement_price(ledger, price_usd_micros, valid_for_ms)`                          | controller、governance 或价格权威 | 每个启用资产在上一价格过期前重发；`valid_for_ms` 最长一年（365 天）。长期价格可手动维护，不需要定时任务；没有有效价格时，现金报价和开单全部返回 `PolicyStale` |
| 派发出金     | 定时器自动派发，`process_checkout_transfer` 可手动恢复 | canister / 任何人 | 每分钟有界处理，窗口内按原参数重试；不可自动恢复的腿告警并对账 |
| 归集收入     | 定时器自动分配收入及准备金退回；`collectable_checkouts` 用于监控 | canister | 每单在服务实际结束后归集一次，无需商户逐单调用；原出金参数、退款负债和旧商户账户保持不变 |
| 监控         | `commerce_stats`                                                                            | 任何人（query）        | 主体、热/冷订单、出金腿、待归集订单、认证叶、稳定内存页和 cycles；与 `get_commerce_limits` 对照，接近上限 60% 时扩容或加实例 |
| 推进订单     | `reconcile_checkout`                                                                        | 任何人                 | 处理停在 `Reserving`、`Applying` 或待释放预留的订单                                              |
| 归档历史     | `sweep_checkout_history`                                                                    | 任何人                 | 定期调用，直到返回 0                                                                             |
| 刷新目录证书 | `refresh_catalog`                                                                           | 任何人                 | 新目录生效后调用一次                                                                             |

价格发布是现金结账的单点依赖：价格过期后所有报价和开单返回 `PolicyStale`。长期价格由 controller/governance 手动发布即可，不要求后台任务；如使用自动价格权威，必须有失败告警和备用 principal。脱锚或异常时用资产暂停（见“治理变更”），不要让后台 principal 成为唯一的改价者。价格偏离 1 USD 超过 1% 时仍可发布，但新报价和使用旧报价的开单都会被拒绝，可用于脱锚保护。商户 owner 可以用 `checkout_operations`、`checkout_transfers` 分页查看自己的全部订单和出金腿；两者按订单 ID 排序，找待归集订单请用按服务终点排序的 `collectable_checkouts`。

自动结算每分钟处理最多 32 项工作，并受 `calls_per_caller`（初始 40）及全局资金调用预算限制。大规模集中到期前应测量积压和消耗；这里不宣称新增队列的生产吞吐已经过压测。

`merchant.owner` 可以直接设置为多签钱包或 SNS governance，无需为正常归集发起钱包 / SNS 提案。自动任务只向订单冻结的商户账户转账；修改产品登记只影响新订单。明确拒绝的异常出金若需 `revise_checkout_transfer_fee`，仍由该腿的收款 owner 批准。

### 治理变更

- **目录**：用 `schedule_policy` 提前至少 7 天安排；仅提高额度可传 `effective_at_ms = 0` 立即发布，规则见上文“目录”。
- **条款**：登记后，该版本的条款文件不能再改；文件与 dmsg_frontend 的 `src/lib/legal/terms.json` 记录的摘要不一致时，前端构建会失败。修改条款时新增 `v<N+1>.txt`，运行 `node scripts/terms-digest.mjs --write` 更新清单，先部署前端，再把产品注册的 `terms_hash` 更新为新摘要。新条款随即用于报价，不需要与目录同步；下一份目录的 `terms_digest` 和 `terms_version` 随后跟进。
- **注册**：每次更新须 `config_version + 1`。应用的 `app_id`、`environment`、`authentication_receiver`、`action_authority`，以及产品的 `product_id`、`environment`、`quote_authority`、`adapter`、`subject_schema`、`subject_size` 不可修改，`beneficiary_authorities` 只能在末尾追加。有 `SignAction` 能力的应用必须提供 `action_schema`（应用自己命令的 schema），可在新版本中修改；版本要求精确匹配，按旧版本准备的在途动作随之失效。现金报价包含完整的产品注册，注册变化后尚未开单的报价不能再开单，需要重新报价。商户账户在报价时冻结，修改只影响新订单。
- **暂停**：`set_admission_pause(true)` 停止新的现金报价/开单、新赠予发放以及新的 App Store / Google Play 购买准入；既有订单的对账、退款、出金、既有 App Store / Google Play 交易的状态刷新与撤销/退款、PANDA 租约刷新与到期照常进行。在注册中把应用或产品的 `paused` 设为 true，会同时停止现金和 PANDA 的新报价与批准。资产级暂停用 `register_settlement_asset` 把 `enabled` 设为 `false`：价格字段和 `policy_version` 在更新时被忽略，沿用最近发布的价格，已有订单继续；恢复时设为 `true`，价格已过期则先重发价格。

  ```sh
  icp canister call -e ic dmsg_commerce register_settlement_asset '(record {
    version = 2 : nat16; policy_version = 1 : nat64; environment = variant { Production };
    ledger = principal "xevnm-gaaaa-aaaar-qafnq-cai"; asset = variant { CkUsdc }; decimals = 6 : nat16;
    price_usd_micros = 0 : nat; price_observed_at_ms = 0 : nat64; price_valid_until_ms = 0 : nat64;
    network_fee_atomic = 10_000 : nat; max_network_fee_atomic = 100_000 : nat; enabled = false })'
  ```

  先跑 `validate_register_settlement_asset`（参数相同）可预检；`network_fee_atomic`/`max_network_fee_atomic` 用当前值。
- **新增 user home**：依次调用 `admin_add_user_home`，把该 home 追加到 dMsg 产品登记的 `beneficiary_authorities`（`config_version + 1`），并在 membership 的 `configure_panda_service` 里追加 `{ user_home; commerce_canister }`。该 home 的账户随后即可购买。
- **准入上限**：`admin_set_limits` 一次替换全部上限，`validate_admin_set_limits` 会显示当前值；`max_hot_orders` 不能大于 `max_orders`，`calls_per_caller` 不能大于 `calls_per_minute`。热订单约等于最近 13 个月的订单数（归集完成并过 30 天才归档），`max_hot_orders` 按年订单量的 1.2 倍预留。
- **资产**：已登记资产的更新只替换非价格条款（fee、fee 上限、启用状态）：commerce 沿用最新发布的价格，并在执行时分配下一个 `policy_version`，提案中的价格字段和版本不生效，价格发布不会使提案过期。账本 fee 变化后，出金遇到 `BadFee` 会记录账本给出的 fee，新报价随之停止，直到 governance 登记新的 `network_fee_atomic` 并重新验证；已被拒绝的出金腿由收款人修订后重发。

### 升级

当前版本支持从 schema 8 原地升级到 schema 9。先停止 canister，等在途的账本与产品回调完成，创建快照，再升级、启动：

```sh
icp canister stop dmsg_commerce -e ic
icp canister snapshot create dmsg_commerce -e ic
icp deploy dmsg_commerce -e ic
icp canister start dmsg_commerce -e ic
```

升级不传参数，`post_upgrade` 不读取参数，配置不会因此改变；`icp deploy` 安装前会比较新构建的接口与已部署的接口，不兼容时停下。`pre_upgrade` 保存调用计数，不能跳过。升级打断的出金腿停在 `InFlight`，定时任务在去重窗口内以原参数重试，也可用 `process_checkout_transfer` 手动恢复；停在 `Reserving` 或 `Applying` 的订单用 `reconcile_checkout` 恢复。

schema 8 升级先复制一批认证叶子，再由定时器完成余量；schema 9 的后续升级直接使用已迁移的认证树。下节记录旧布局的测量。

## 容量与成本

2026-12-06 使用同一 Rust 工具链的 release Wasm 和 PocketIC `commerce_cost_profile`，对比 `16ec25dc` 与本次修复。32 笔订单样本中，第 32 笔开单流程由 147,310,716 降至 90,534,744 cycles（−38.5%）。该时点已分配的稳定内存由 176,226,304 B 增至 201,392,128 B（+24 MiB），32 笔热订单的同版本升级由 12.62B 增至 15.57B cycles（+23.4%）。下表保留早期大规模样本的独立测量。

2026-10-07 的 `commerce_capacity_profile`：主机用 commerce 自己的存储代码构建 stable memory 镜像（每个主体一份 Plus 现金合同，另有热订单），压缩上传到 PocketIC 后升级并测量。cycles 只统计 commerce，升级 cycles 包含安装 Wasm 模块；原有 B 树节点布局与改进后的定址节点用同一组镜像对比：

| 主体 / 热订单 | 节点布局 | 稳定内存 | 升级指令 | 续期重投影 | 付费账户取执行额度 | Free 账户取执行额度 | 64 个主体的认证响应 |
| ------------: | -------- | -------: | -------: | ---------: | -----------------: | ------------------: | ------------------: |
| 100k / 10k    | B 树     |   277 MB | 1,977,466 | 12,658,146 cycles | 9,449,873 cycles | 8,979,877 cycles | 146,993 B |
| 100k / 10k    | 定址     |   277 MB | 1,848,618 | 10,208,768 cycles | 9,449,596 cycles | 8,979,740 cycles | 146,993 B |
| 1M / 100k     | B 树     | 2,290 MB | 1,999,577 | 14,230,840 cycles | 9,785,077 cycles | 9,179,082 cycles | 154,897 B |
| 1M / 100k     | 定址     | 2,282 MB | 1,841,924 | 10,666,404 cycles | 9,784,710 cycles | 9,178,924 cycles | 154,897 B |

- 升级只发布根，指令数与规模无关（约 1.84M）。升级 cycles 在两种规模下都约为 19.44B，主要是安装模块。
- 续期是一次真实写入（重投影主体并更新认证路径）。定址节点使 100 万主体时的续期减少 25%，从 10 万到 100 万只增加 4.5%（B 树为 12.4%）。
- 有效租约内的执行额度读取不写状态，Free 账户不建记录；两者都只比基本消息费用略高。
- 原生计数（release，100 万个 key）：一次认证写的 stable 读从 4,394 次降到 167 次，写从 439 次降到 57 次；单个 key 的 witness 读取从 2,216 次降到 156 次；每个 key 的内部节点占 201 字节（B 树为 208 字节）。主机构建 100 万主体的时间从 135 秒降到 62 秒。
- 每个付费主体约 1.3 KB（主体记录约 980 B，叶子 140 B，内部节点 201 B），另有 ProductBook、决定和回执；由两份镜像的差值反推，热订单连同索引约 9 KB/单。当时两个治理上限均为 1,000 万。schema 9 将配置上限提高到 5,000 万主体和 1 亿笔累计订单；本组样本测到 100 万主体，未验证新上限的容量。
- 从未购买的账户不占 commerce 状态，所以注册用户数不受限；上限只与付费主体数和累计订单数有关。dmsg_user 只在正式执行且月缓存过期时调用 `get_execution_entitlement`，云端每小时用 query 重读，两者都不随账户数线性占用 update 吞吐。
- 活跃 PANDA 会员每三天约一次 SNS 读取，受 commerce 的 `refreshes_per_minute` 和 membership 的 `qualifications_per_minute` 共同限制（初始各 200/分钟，仅按读取次数估算约 86 万活跃会员，高于 PANDA SNS 20 万的神经元上限）；提高前须实测 SNS `get_neuron` 的 query 吞吐。

2026-10-03 的较早样本（schema 5，认证树驻留 heap）：10,000 条热记录重建认证树耗时 6,526 ms；32 个订单时，PocketIC 测得稳定内存从基线 `8082df5` 的 83,951,616 B 降到 14,745,600 B，无关读者查询从 16,086,227 cycles 降到 8,927,600 cycles。认证树移入 stable memory 后不再有重建成本。

## 当前限制

- 上述容量样本不包含后来新增的 Apple 交易观察与原始交易账号索引；这些记录的长期容量尚未实测。
- `governance` 本身不能修改。
- 只识别 `1xfer`/`2xfer` 入金。铸造到订单子账户等其他区块无法入账，也没有清扫接口。
- 已开始的现金服务仅首份基础会员有七天自助退款窗口；PANDA 合同不能主动提前退出，已知失格则终止，原租约结束后可重新申请。
- 单个实例仍集中其全部 user home 的付费写入、逐单收入归集和 PANDA 刷新；PANDA 会员的 SNS 读取额度见“容量与成本”。
- 桌面与共享客户端已按账户 `user_home` 的 `UserInit.commerce_canister` 路由到对应 commerce 实例；单实例部署时所有 home 指向同一个 ID。
- 服务余额小于一次网络费时无法转出（见“运维”的归集节奏）。
- 超过 100 万主体的容量、真实资金、正式钱包和私有云端端到端都未验收。

## 实现

| 文件                    | 内容                                                                            |
| ----------------------- | ------------------------------------------------------------------------------- |
| `src/api.rs`            | 初始化与升级、目录治理、权益刷新、执行额度                                      |
| `src/google_play.rs`    | 治理配置、Google Play 验证方准入、token 指针与回执、替换/退款、批量提交         |
| `src/promo.rs`          | 固定时长赠予/补偿治理、幂等发放与撤销、转化归因、会员展示 v3                    |
| `src/settlement.rs`     | 事件驱动自动结算调度、出金优先排空、并发派发、指数退避与后台归档清扫            |
| `src/app_store.rs`      | 治理配置、Apple 验证方准入、幂等交易与退款、原交易账号绑定、批量提交与权益投影  |
| `src/model.rs`          | 主体、资格暂停、存储包、权益投影与月额度片段                                    |
| `src/product.rs`        | dMsg 产品：SKU 与报价、ProductBook 预留/交付/取消、PANDA 资格观察               |
| `src/checkout.rs`       | 资产治理、报价、开单、入金、交付、取消、退款、收入、出金派发与对账               |
| `src/checkout_model.rs` | 订单余额与状态转换、出金腿与账本回复分类（纯逻辑）                              |
| `src/checkout_store.rs` | 订单、入金、出金、价格历史、读者与归集索引、归档、统计                           |
| `src/registrations.rs`  | 应用与产品注册、配置读取与认证                                                  |
| `src/store.rs`          | 配置、调用额度、主体与目录存储、认证树写入                                      |
| `src/calls.rs`          | 内存调用 guard                                                                  |
| `src/stable_codec.rs`   | 主体、配置、资产、订单、出金腿的紧凑 CBOR 表示                                  |
| `src/capacity.rs`       | 测试用：主机构建容量 profile 的 stable memory 镜像                              |

## 验证

2026-11-07 StoreKit 双环境：commerce 单元测试 47 项通过、2 项忽略；旧 Candid/CBOR 配置与合同缺失新可选字段的兼容测试通过。三项实际优化 Wasm 的 App Store PocketIC 测试通过，覆盖生产默认拒绝/显式准入、同号交易隔离、正式优先、Sandbox 到期/退款、关闭新购买后恢复，以及旧合同升级。旧版升级使用从 `67bb7857b328b9fd0e6d95220eff0bbfc5d94576` 构建的真实旧 Wasm，验证旧 Production 合同补全环境且未默认开启 Sandbox。

Commerce/governance 扩展回归首轮 56 项通过，3 项因未构建 `dmsg_account_product.wasm` 无法执行；补建测试组件后这 3 项全部通过，合计 59 项通过。9 项按默认配置忽略，其中上述旧版 App Store 升级已单独显式运行；容量 profile 未运行。正式现金/PANDA 流程及首次现金退款窗口保留。未连接真实 Apple、主网资产或线上服务；客户端检查详见 iOS `VALIDATION.md`。

同日审查修复后：commerce 单元测试 48 项通过、2 项忽略；App Store PocketIC 三项（含以 `67bb7857` 旧 Wasm 运行的升级）通过；commerce/governance 选择 59 项通过、9 项忽略；`.did` 与重新构建的 Wasm 一致。容量 profile 未运行。

单独运行旧版本升级检查时，先用独立 `CARGO_TARGET_DIR` 构建旧 commerce，避免覆盖当前 Wasm，再指定：

```sh
DMSG_PRE_IAP_COMMERCE_WASM=/path/to/pre-change/dmsg_commerce.wasm \
  cargo test --locked -p dmsg_integration --features pocketic-tests --test control_plane \
  legacy_production_subscription_survives_dual_environment_upgrade -- --ignored
```

2026-10-27 的移动适配检查：commerce 41 项单元测试通过、2 项忽略；新增 `commerce::app_store::app_store_verifier_binding_idempotence_refunds_and_upgrade` 使用优化 Wasm 通过 PocketIC，覆盖验证方拒绝、账号／环境绑定、订阅和存储幂等、新鲜度、退款回滚拒绝及当前 Wasm 原地升级后的新稳定记录保留。这不是旧版本布局迁移或主网验收；历史完整回归记录见下文。同日审查补充 `validate_set_app_store_config`，并使升级后旧交易的退款不再推迟其已被替代的终止时间：commerce 42 项单元测试通过、2 项忽略，上述 PocketIC 用例（含提案预演）与 `governance` 用例使用重新构建的 Wasm 通过。其后 Apple 基础合同结束前拒绝现金／PANDA 基础套餐报价，`commerce` 与 `governance` 的 PocketIC 用例 55 项通过、7 项忽略。

```sh
cargo test --locked -p dmsg_commerce
POCKET_IC_BIN=/path/to/pocket-ic make test-dmsg
POCKET_IC_BIN=/path/to/pocket-ic DMSG_WASM_DIR=target/wasm32-unknown-unknown/release \
  cargo test --locked -p dmsg_integration --features pocketic-tests --test control_plane commerce -- --test-threads=1
```

[commerce.rs](../../tests/dmsg_integration/tests/control_plane/commerce.rs) 与 [commerce_review.rs](../../tests/dmsg_integration/tests/control_plane/commerce_review.rs) 使用实际 Wasm 覆盖：两个账本与同号区块隔离、退款与收入归集、最后一次归集结清费用准备及由第三方退回准备金、跨升级的未知出金恢复、fee 上限内的修订、未开始续期的取消、PANDA 立即激活与交付、membership 合并请求或调用失败时保留 PANDA 租约、新增 user home 的账户购买、第二个 commerce 实例服务自己的 user home（PANDA 与现金各一单）、商户按服务终点分页待归集订单与 `commerce_stats` 计数、现金租约 30 天与 10 分钟续期窗口、Free 账户不建记录、独立产品 adapter 的 ACK 丢失、伪造价格、价格发布与升级前后的旧报价、目录生效边界、商户读权限、每 caller 额度、冷历史与迟到退款、入金分页。[governance.rs](../../tests/dmsg_integration/tests/control_plane/governance.rs) 覆盖全部治理方法与 `validate_*`，包括价格发布之后执行的资产更新提案、`admin_set_limits` 与 membership 的 `commerce_homes` 校验。测试账本支持故障注入和公开 mint，测试 SNS 可以延迟神经元读取，二者都只用于测试。

容量 profile 分两步运行：先在主机构建镜像，再加载到 PocketIC 测量。`capacity_image` 依次写出 10 万和 100 万主体的镜像（后者约 2.3 GB）：

```sh
DMSG_COMMERCE_IMAGE_DIR=/tmp/commerce-images \
  cargo test --locked --release -p dmsg_commerce capacity_image -- --ignored --nocapture
DMSG_COMMERCE_IMAGE_DIR=/tmp/commerce-images POCKET_IC_BIN=/path/to/pocket-ic \
  DMSG_WASM_DIR=target/wasm32-unknown-unknown/release \
  cargo test --locked --release -p dmsg_integration --features pocketic-tests --test control_plane \
  commerce::commerce_review::commerce_capacity_profile -- --ignored --exact --nocapture
```

其他样本：`cargo test --locked -p dmsg_commerce checkout_history_profile -- --ignored --nocapture` 是原生历史与索引样本；`commerce::commerce_review::commerce_cost_profile` 对比基线与当前构建的 Wasm 成本，基线目录用 `DMSG_WASM_DIR` 指定，并只对旧构建设置 `DMSG_COMMERCE_BASELINE=1`。

2026-10-07 在当前代码上完整运行 `scripts/test-dmsg.sh` 通过：Rust 单元与文档测试、Clippy `-D warnings`、Wasm/Candid 比对、跨语言协议向量、114 项 PocketIC 回归（`control_plane` 110 项、`directory` 4 项）和 26 项 SDK 测试；`dmsg_app` 的类型检查与 172 项单元测试也通过。容量 profile 按上文运行了 10 万与 100 万主体两种规模，其余默认忽略的 profile 本轮未运行。私有云端相关的 commerce、配额与会员测试通过；主网部署、真实资金和私有云端端到端未运行。

### 自动结算升级回归

使用修改前、同 schema 8 的 commerce Wasm 验证旧订单与未决转账原地升级。先按上面的步骤构建当前 Wasm，再运行：

```sh
DMSG_PRE_SETTLEMENT_WASM=/path/to/pre-automation-dmsg_commerce.wasm \
POCKET_IC_BIN=/path/to/pocket-ic \
cargo test --locked -p dmsg_integration --features pocketic-tests --test control_plane \
  commerce::automatic_settlement_backfills_old_orders_and_pending_transfers_after_upgrade \
  -- --exact --ignored
```

该测试在旧 Wasm 中创建订单和部分归集的未派发转账，更新产品商户登记后升级，验证原参数、原商户与剩余收入不变，定时任务自动恢复并结清。`automatic_settlement_reindexes_existing_jobs_after_upgrade` 使用 `DMSG_PRE_SETTLEMENT_INDEX_WASM` 指定最初自动结算版 Wasm，验证已有任务和旧补建游标在新增出金子索引后仍能恢复原转账。普通 commerce 回归覆盖新安装后的自动到账、退款和转账重试。


### Google Play 权威适配（2026-11-16，本地实现）

独立合同见 [dmsg-google-play/1](../../docs/protocol/google_play_zh.md)。治理设置精确包名、验证者和商品/选项/优惠映射；验证者提交当前 Developer API 事实，原始 purchaseToken 不上链。Production/Test 分开，正式合同优先。订阅用真实订单区分账期，存储加购按 token 去重并绑定原基础合同；可撤销权益及独立加购资格最长 24 小时（首购现金退款窗口仍为一小时）。新 memory 38/39/40 分别保存配置、token 观察和回执，Subject schema 8 增加可缺省的 key 14，不改变 user/directory 稳定布局。

2026-11-17 兼容性审查：`e92c5a2` 直接扩展 `get_membership_terms` 返回的来源 variant，不能通过旧 Candid 的子类型检查。现冻结原查询的 v1 响应，新增 `get_membership_terms_v2` 读取完整来源；含 Play 合同的账户在旧查询得到 `UnsupportedProtocol`，既有来源仍可读取。共享客户端及服务端读取方需在 commerce 升级后使用 v2。认证权益字节与稳定 schema 不变，但已写入 Play 合同后不能降级到不认识该 variant 的旧 Wasm。`2719cc92` 已补齐未交付收据恢复时的套餐准入检查，本次保留该修复。

可用 `bash scripts/test-dmsg-android-upgrade.sh` 从 `9488d02e` 独立构建旧 auth/commerce，检查新旧 Candid、旧客户端解码、身份/会话、现金合同和新增 Play 回执的升级保留；也可用 `DMSG_PRE_ANDROID_WASM_DIR` 复用同提交构建的旧模块（目录中的 `source-commit` 必须记录完整提交号）。该验证不包含真实 Google 购买或生产部署。

本次实际验证：commerce 69 项单元测试、客户端 12 项商业测试、61 项商业/治理 PocketIC、4 项常规 Passkey PocketIC 通过；上述升级脚本的 5 项测试通过，包含从真实 `9488d02e` 模块开始的 commerce/auth 两项历史升级。auth/commerce 的旧 Candid 兼容检查及生成接口核对通过；auth、commerce、protocol、types 的严格 Clippy 通过。扩大到 client/integration 的严格 Clippy 被客户端已有的 3 条 `collapsible_if` 和 1 条 `large_enum_variant` 告警阻断，未修改这些范围外代码。2 项 commerce 容量测试及其余历史迁移用例未全部执行；未部署、未执行真实 Google 交易。

同日客户端告警后续修复：合并硬件签署句柄的条件判断，将浏览器预备执行的两个大载荷置于 `Box`，同步调整构造及取值。包含 client/integration 的上述严格 Clippy 已通过；客户端全套默认测试 671 项通过、5 项按原配置忽略。此次清理不修改 canister 代码或接口，无需追加 canister 升级。

2026-11-16 原适配验证：66 项 commerce 单元测试通过（2 项容量测试未运行）；协议 95 项单元、20 项向量与 3 项文档测试通过。PocketIC 已运行 `commerce::google_play::play_receipts_authorization_replacement_refund_and_upgrade_are_durable`，覆盖实际调用、越权、跨账号、重复、pending、linked 替换、存储退款与升级保留。另以公开 `e63962bb` 构建旧 commerce Wasm，运行下面的显式升级测试，保留原现金合同并在升级后新增、再次升级和读取 Play 回执。未部署、未接真实 Google 商品或资金。

```sh
DMSG_PRE_GOOGLE_PLAY_WASM=/path/to/previous/dmsg_commerce.wasm \
DMSG_WASM_DIR=/path/to/current/wasm \
cargo test --locked -p dmsg_integration --features pocketic-tests --test control_plane \
  commerce::google_play::play_adapter_upgrade_preserves_existing_cash_subject_and_new_receipts \
  -- --exact --ignored
```

### 固定时长赠予与会员展示 v3

治理通过 `validate_set_promo_config`、`set_promo_config` 登记发放 principal，默认关闭。受控 `apply_promo_grant` 仅接受 dMsg 受益人的 Plus、Pro、Max 30 或 365 天固定区间。同一 grant_id 只交付一次，参数变化返回幂等冲突。可通过 update 取回权威回执或撤销，`promo_stats` 按档位、时长和补偿类别给出累计份数。正式合同优先于赠予，赠予优先于沙盒。赠予租约最长 7 天（由本 canister 直接撤销并即时重认证），纯赠期不能加购年度存储。首次现金退款资格独立于赠予历史。

`get_membership_terms_v3` 使用开放来源和操作标识。消费者按认证权益的 business_revision、active_contract_id 匹配展示条款，未知来源仍可读取档位和区间。v1/v2 无法表达营销来源时返回 UnsupportedProtocol。先升级目标 commerce 实例，再发布使用 v3 的客户端和服务，最后开放生产赠予。新来源已写入后，停发使用治理开关。公开字节合同见 [Candid](dmsg_commerce.did)。
