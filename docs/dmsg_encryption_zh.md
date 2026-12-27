# dMsg 加密设计与实现边界

[English](dmsg_encryption.md) | 简体中文

本文说明 dMsg 的密钥体系、本地硬件保护、密文存储与恢复边界。精确的账户与根包格式见[账户与根](protocol/account_root_zh.md)。

## 1. 适用范围

服务账户的登录、设备授权、内容解密和正式认证是不同的权限。登录身份与 handle 都不是内容密钥；内容根由客户端生成，日常内容操作不调用 vetKD。延迟登录接管与内容恢复（`None`、离线后量子恢复纸卡或旧版 `VetKdClassic`）分开配置；只有事先开启 `VetKdClassic` 并完成等待恢复的替换设备才能请求 vetKD 恢复派生。

客户端也支持不登录的独立本机工作区。它使用独立密钥和硬件保护（部分桌面平台可使用本地口令），不调用云端或账户 canister。下文涉及 home、设备批准和链上恢复时均指服务账户；本机模式见第 5.1 节。

`.dmsgvault` 可备份普通保险库条目及关联附件，不包含账户控制权、设备身份或 dMsg 托管签名钥匙。备份可导入已解锁的目标工作区，不能代替账户恢复。新建备份的口令与分享链接的可选口令至少 12 个扩展字素：它们保护的内容可被复制后离线猜测。旧备份仍按原口令打开。

## 2. 信任边界与数据位置

| 组件                                 | 当前职责                                                    | 加密与权限边界                                                                             |
| ------------------------------------ | ----------------------------------------------------------- | ------------------------------------------------------------------------------------------ |
| Rust 客户端（桌面 daemon / 移动端核心）              | 登录、解锁、加解密、根封装、审批与执行、同步                | 解锁后在内存中持有密钥；CLI 与桌面应用经回环网关和 owner 凭证取得需显示的明文。二进制和运行环境属于可信端点 |
| 工作区（SQLite）                     | 密钥封装、密文对象/文件块、封存记录、同步任务、运行元数据   | 私密载荷加密，不代表所有索引和状态都隐藏                                                   |
| 操作系统凭据库                       | owner 凭证、快速解锁密钥（或其 Secure Enclave 句柄）、设备绑定槽位、常驻 Agent ID 的副本、提示令牌 | 保存打开工作区与锁定时常驻服务所需的秘密；`secure_storage = "file"` 时 owner 凭证改为只有所有者可读的文件，没有快速解锁、设备绑定、常驻 Agent ID 与 Secure Enclave 钥匙 |
| Secure Enclave（macOS / iOS）        | 快速解锁与设备绑定的密钥协商/KEM 钥匙（macOS/iOS 26+ 为 `se-hybrid-v1`，更早版本为 `se-p256-v1`）、批准钥匙、钱包协签钥匙 | 私钥不可导出，macOS 仅在 `secure_storage = "system"` 时使用；每次使用要求在场（生物识别或设备口令，仅当前生物识别的钥匙只认生物识别） |
| TPM 2.0 与 Windows Hello（Windows）  | TPM：工作区硬件锚与 Passkey 登录钥匙；Windows Hello：快速解锁、设备绑定与高风险确认所用的一把用户钥匙 | 使用系统凭据库时，新增绑定要求 daemon 启动时两者都可用；已有工作区仍需验证硬件锚。TPM 钥匙不可导出、签名不询问；Windows Hello 每次使用要求人脸、指纹或 PIN，没有仅限指纹的钥匙，也不提供批准钥匙和钱包协签钥匙 |
| Android Keystore（Android）          | 硬件保护的 AES-256-GCM 钥匙（`aes-gcm-256-v1`；旧版 `rsa-oaep-v1` 保持可读并支持原地升级）用于快速解锁与设备绑定 | 硬件钥匙不可导出；核对硬件安全级别并要求逐次用户认证 |
| 桥接页（connect.dmsg.net）           | 网页请求的转述、本地操作索引与结果解封密钥                  | 不持有账户或设备密钥；请求与结果对中继密封                                                 |
| `dmsg_user`（账户所在 home）         | AccountId、认证绑定、设备、批准钥匙与硬件批准政策、根承诺、恢复、认证回执、解锁秘密，以及各设备 PQ 公钥与策略（`pq/<account>` 认证叶） | 保存公钥、承诺和一个 `master_secret`，不保存内容根明文、RootBundle 正文或离线 PQ 恢复种子；批准钥匙只存公钥 |
| `dmsg_cose`                          | 内容根 vetKD 公钥与旧版恢复派生                             | 仅在开启 `VetKdClassic` 时为已完成恢复登记的设备派生当前代根（直到它换根），返回传输加密结果；`None` 与 `OfflinePqKit` 路径不调用，不是普通内容解密服务 |
| `dmsg_handle` / `dmsg_commerce`      | 名称权属 / 商业权益合同                                     | 不持有内容密钥；名称权属、支付成功不自动授予内容解密权                                     |
| cloud 对外服务                       | 认证访问、密文保存/投递、频道与对象的在线控制               | 客户端须核验身份、权限和内容完整性；加密本身不证明服务返回的是最新、完整历史               |

正常私密内容路径中，明文和内容密钥留在客户端；服务可见路由、账户/设备标识、尺寸、时序，以及执行所需的成员、接收者、联系和授权关系。正式认证是另一条路径：文本 profile 的待签正文会提交给 canister，摘要 profile 提交摘要，不能把正式签署当作秘密计算。

AEAD 防止密文被无钥篡改，不能防止服务拒绝投递、隐藏记录或提供旧的合法副本。持钥终端、登录身份、客户端更新，以及控制服务的代码和治理，都属于不同的信任边界。当前不提供 MLS、Double Ratchet 或完整前向保密/失陷后自动恢复保证。

## 3. 身份与密钥角色

### 3.1 不混用的标识

| 标识                      | 当前含义                                                                               |
| ------------------------- | -------------------------------------------------------------------------------------- |
| ICP Principal             | 认证调用者；账户可有独立认证绑定                                                       |
| 链上 `AccountId`          | 12 字节 Xid，文本为规范 20 字符；由 `dmsg_user` 发号，字节 4..9 是分配它的 home 的指纹 |
| 内容主体 `subjectId`      | 内容 AAD 中的账户 Xid；独立本机内容使用保留的全零 ID                                  |
| `deviceId`                | 32 字节设备标识，与设备公钥不是同一字段                                                |
| handle                    | 可转移的名称；不作为任何密钥的派生根                                                   |
| `account.issuer`          | 明确命名空间下的账户 URI；正式声明的签署者标识                                         |

### 3.2 密钥清单

| 密钥                   | 来源与持有者                                                                                                              | 用途                                                  |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------- |
| `unlock_secret`        | user home：`digest("dmsg/unlock-secret/v1", (master_secret, account_id, device_id))`，只按登录 Principal 对未撤销设备发放 | 派生本机解锁钥                                        |
| 本地解锁钥 `LUK`       | `HKDF(unlock_secret, ["dmsg/local-unlock/2", name])`；只在 daemon 内存                                                    | 包装 LDK                                              |
| 快速解锁钥 `K_fast`    | macOS / iOS：由 Secure Enclave 混合 ML-KEM-768 + P-256（OS 26+ 为 `se-hybrid-v1`）或 Secure Enclave P-256 ECDH（`se-p256-v1`）派生，凭据库只存 SE 句柄与对端/密文上下文；Android：Android Keystore 硬件 AES-256-GCM（`aes-gcm-256-v1`，旧版 `rsa-oaep-v1` 保持可读）；Windows：`HKDF(Windows Hello 对随机挑战的 RSASSA-PKCS1-v1_5 签名, "dmsg/windows-hello/v1")` 再按同一 `name` 派生，凭据库存钥匙名、公钥指纹与挑战；其他平台：随机 32 字节，存于操作系统凭据库 | 包装 LDK 的第二份封装（登录解锁后默认开启） |
| 设备绑定秘密 `S`       | 支持硬件的平台默认启用：Secure Enclave `se-hybrid-v1` / `se-p256-v1` 秘密、Android Keystore `aes-gcm-256-v1` 秘密，或 Windows Hello 签名派生的秘密；凭据库独立槽位 `<name>:device-bound` 存句柄与对端上下文（Windows 为挑战）；`K_login = HKDF(LUK‖S, …)`、`K_fast = HKDF(S, …)` | 开启后替换只靠 LUK 的封装，每次解锁都需本机硬件；已有槽位支持原地无感升级，无需解除绑定 |
| 批准钥匙               | 可选，macOS：Secure Enclave P-256 签名钥匙，每台设备至多登记一把；句柄由 LDK 封存，公钥登记在 user home                    | 签署批准的硬件承诺 `dmsg/hardware-approval/v1`，账户政策要求的用途必须带 |
| 临时键                 | 绑定账户前的随机 32 字节，明文保存在工作区                                                                                | 保护尚无内容的新设备密钥                              |
| `LocalDataKey` / `LDK` | 客户端随机 32 字节                                                                                                        | 加密设备私钥、根、文件任务、操作日志等封存记录        |
| 内容根 `VRK_g`         | 管理员设备随机 32 字节                                                                                                    | 包装每个对象版本的内容密钥                            |
| 对象版本钥             | 每次 `write()` 随机 32 字节                                                                                               | 加密保险库条目、频道密钥记录等载荷                     |
| 文件版本钥             | 每次新文件导入随机 32 字节                                                                                                | 同一文件版本的分块加密，放在加密 manifest 中          |
| 设备签名种子           | 随机 32 字节，LDK 封存                                                                                                    | Ed25519：账户批准、正式文档签名、根包签名、云端命令   |
| 设备 HPKE 种子         | 随机 32 字节，LDK 封存                                                                                                   | 经典 X25519：旧版兼容路径下的根信封、频道 epoch 密钥、来信与网页请求 |
| 设备 PQ KEM 种子（`pq_hpke`） | 随机 32 字节原始 X-Wing 种子（`draft-connolly-cfrg-xwing-kem`），LDK 封存于 `device_pq`；1,216 字节公钥登记于 `dmsg_user` | 混合后量子 X-Wing 封装：`RootBundle v4`、频道 epoch、来信 v2、`dmsg-connect` v2 与 MCP Events v2 |
| 设备 PQ 签名种子（`pq_signing`） | 随机 32 字节 ML-DSA-65 种子（FIPS 204），LDK 封存于 `device_pq`；1,952 字节公钥附持有证明（`dmsg/pq-sig-key-pop/1`）登记 | 与 Ed25519 双签正式认证（`dmsg-attestation/2`） |
| 离线 PQ 恢复纸卡（`DMSG-PQK1-...`） | 随机 16 字节 `kit_id` + 32 字节原始 X-Wing `rk_seed`，编码为 88 位 Crockford Base32（22 组 × 4 字符）加 48 bit 校验和；绝不落盘，链上仅登记 `(kit_id, suite, rk_pub)` 及其承诺摘要 | `RootBundle v4` 中的后量子离线非对称内容根恢复 |
| 登录钥匙 | II 使用客户端生成的会话钥；Passkey 使用独立硬件 P-256 钥匙及短期 delegation | 登录与内容钥匙分离；见 [II](protocol/login-v1_zh.md) / [Passkey](protocol/passkey-v1_zh.md) |
| controller key         | vault 条目中的随机 32 字节                                                                                                | Agent Delegation 事件签名，随根同步                   |
| 托管 Agent ID 种子     | vault 条目中的随机 32 字节，条目 ID 由标签决定；常驻 Agent ID 另在凭据库保留副本                                          | Agent ID 的 Ed25519 签名；锁定时只有常驻 Agent ID 能签 |
| 钱包协签钥匙           | macOS：Secure Enclave P-256 钥匙；没有时为 LDK 封存的软件 P-256 钥匙，声明为非硬件                                        | 多签钱包协签，见[钱包合同](protocol/wallet_zh.md)     |
| vetKD 派生公钥         | COSE 固定 context 的公钥，客户端核对 key 名与指纹                                                                                 | 旧版 `VetKdClassic` IBE 恢复信封加密                  |

服务账户的保护链是：登录解锁材料或硬件快速解锁 → LDK → 设备钥匙和内容根 → 对象版本钥匙 → 内容；文件 manifest 另含分块 FileKey。设备绑定把硬件秘密加入 LDK 的解锁条件。
`unlock_secret` 与旧版 `myIV` 一样是 canister 持有的秘密：子网节点运营者能读到它，controller 与 SNS 可以通过升级读出 `master_secret`，它作为普通 query 响应经 API 边界节点明文中转；这些方还需要设备的工作区副本才有用，开启设备绑定后，绑定之后复制的副本还需要这台 Mac 的 Secure Enclave。`master_secret` 没有轮换机制。它只按登录 Principal 发放，不按设备签名发放，否则偷到工作区的人用里面的设备 key 就能自己去取。

## 4. 原语、编码与上下文

实现入口为 `dmsg_client` 的 [crypto.rs](../src/dmsg_client/src/crypto.rs)、[pqc.rs](../src/dmsg_client/src/pqc.rs) 和 [codec.rs](../src/dmsg_client/src/codec.rs)，承诺摘要与公钥核验规则与 `dmsg_protocol` 的 [pqc.rs](../src/dmsg_protocol/src/pqc.rs) 共用；字节规则以 [`tests/vectors/client/`](../tests/vectors/client/README.md) 为准。

| 用途                  | 实际参数                                                                                       |
| --------------------- | ---------------------------------------------------------------------------------------------- |
| 随机数                | 操作系统随机源（`getrandom`）；密钥/本地对象 ID 默认 32 字节                                   |
| 对称加密              | AES-256-GCM，96 bit nonce，128 bit 认证标签；不带 CBOR tag 的 COSE_Encrypt0                    |
| 通用本地派生 `D(K,C)` | HKDF-SHA-256，salt 为 32 个零字节，info=`CBOR(C)`，输出 32 字节                                |
| 经典 HPKE             | X25519 / HKDF-SHA-256 / AES-256-GCM，Base mode；context 同时作为 info 和 AAD                   |
| 混合后量子 HPKE（`xwing-hkdf-sha256-aes256gcm`） | X-Wing KEM（`0x647a`，ML-KEM-768 + X25519，`draft-connolly-cfrg-xwing-kem`）/ HKDF-SHA-256 / AES-256-GCM，Base mode；32 字节原始种子、1,216 字节公钥、1,120 字节 `enc`；context 同时作为 info 和 AAD |
| IBE（旧版 `VetKdClassic`） | `ic-vetkeys` BLS12-381 IBE；公钥为 COSE 派生公钥，身份为 `CBOR([AccountId, generation])` |
| 设备签名              | Ed25519；具体待签结构由用途决定                                                                |
| 后量子设备签名（`ml-dsa-65`） | FIPS 204 / RFC 9964 ML-DSA-65（空上下文；32 字节种子、1,952 字节公钥、3,309 字节签名），在 `dmsg-attestation/2` 中与 Ed25519 双签 |
| 离线 PQ 恢复纸卡（`DMSG-PQK1-...`） | 1 字节版本（`1`）+ 16 字节 `kit_id` + 32 字节原始 X-Wing 种子 + 6 字节 SHA-256 校验和（`dmsg/pq-recovery-kit-card/1`），Crockford Base32 编码 |
| 批准钥匙签名          | P-256 ECDSA-SHA256，对 32 字节摘要签名，64 字节 `r‖s`，只接受低 s                              |
| 摘要                  | SHA-256；Agent 事件为 SHA3-256                                                                 |
| 序列化                | 规范 CBOR；JSON 边界采用各字段规定的 hex、无填充 base64url 或 Xid 文本                         |

令 `E(K,P,C)` 表示当前 `seal()`：

```text
protected = CBOR({1: 3})                          // alg = A256GCM
Enc_structure = CBOR(["Encrypt0", protected, CBOR(C)])
result = base64url(CBOR([
  protected, {5: nonce_12_bytes}, AES-GCM(K, nonce, P, Enc_structure)
]))
```

`open()` 核对头结构、算法、IV 长度和认证标签。普通封装随机生成 nonce；文件块采用第 7 节的确定性 nonce。业务上下文作为 external AAD 进入 Enc_structure。本地内容入口使用 `codec::decode`，拒绝重复键、不定长、非规范编码、浮点及尾随字节，限制 24 层和 50,000 节点。

## 5. 本地初始化、解锁与存储

### 5.1 初始化与绑定

**独立本机工作区**位于 `<home>/<environment>/local-account/`，使用保留的全零 AccountId（文本 `00000000000000000000`），每次安装独立生成设备、内容根与文件钥匙。它不是链上账户，也不是尚未绑定的临时工作区；内容保存为 `local_only`，不生成云端同步任务。

创建时固定保护方式：可用硬件与系统凭据库提供在场保护；允许口令模式的桌面平台使用 NFC UTF-8 口令，创建时至少 12 个扩展字素、最多 256 字节。Argon2id 使用随机 16 字节 salt、64 MiB 内存、3 次迭代、4 lanes，输出 32 字节封装钥。硬件暂时不可用不会切换为口令模式。失去唯一解锁材料时，只能使用此前另行导出的内容备份；见 [local.rs](../src/dmsg_client/src/local.rs)。

**服务账户工作区**（`dmsg_client::workspace`）生成设备 ID、设备签名/HPKE 种子、LDK 和临时键：

```text
provisional = random32                                    // 明文保存在工作区，绑定后删除
wrappedKey  = E(provisional, LDK, ["dmsg/local-key/2", "provisional:" + hex(deviceId)])
device      = E(LDK, CBOR({signing, hpke}), ["dmsg/local-private/1", hex(deviceId), "device"])
name        = "dmsg:" + environment + ":" + account + ":" + deviceId   // 绑定账户后
```

其他封存记录（根与历史根、文件导入计划、换根任务、账户与审批日志、MCP 事件等）同样以 `["dmsg/local-private/1", hex(deviceId), 记录名]` 封存在 LDK 下。绑定前写入被拒绝，因此临时键只保护尚未被任何账户承认的设备密钥。服务账户先经 II（[dmsg-login/1](protocol/login-v1_zh.md)）或 [Passkey](protocol/passkey-v1_zh.md) 登录：新账户在注册 home 创建（初始设备随之登记），已有账户则由管理员设备在审批中心批准配对请求（高风险；有在场硬件时须在场确认，批准即登记设备并换根）。之后客户端查询 `unlock_secret(account, device)`，用 `LUK` 以 `["dmsg/local-key/2", name]` 重封同一把 LDK 并删除临时键。

本地密钥清理：在账户绑定、设备绑定以及替换或删除 LDK 封装提交后，客户端会清理旧数据库页并截断事务日志后再报告成功，并在打开或锁定可写工作区时重复该清理。只读导入源副本保持原样；本地清理无法擦除此前的磁盘副本、文件系统快照或已被提取的密钥。

### 5.2 日常解锁

服务账户先用已绑定的 II 或 Passkey 身份取得 `unlock_secret`，再派生 LUK。启用设备绑定时，还必须取得本机硬件秘密 `S` 才能解开 LDK；仅复制工作区和登录身份不足以解锁。密钥解开后只驻留客户端核心内存。

| 本机保护 | 实现与边界 |
| --- | --- |
| Apple 硬件 | macOS 26+ 与 iOS 26+ 使用 Secure Enclave 混合 ML-KEM-768 + P-256（`se-hybrid-v1`），在单次已评估的 `LAContext` 下按 `SHA-256("dmsg/se-hybrid-v1" ‖ mlkem_ss ‖ p256_ss ‖ p256_pub ‖ mlkem_ct)` 合并秘密；更早系统回退到 Secure Enclave P-256（`se-p256-v1`）。已有 `se-p256-v1` 绑定支持原地升级（`migrate-binding` /「升级硬件保护」），无需解除绑定 |
| Windows 硬件 | Windows Hello 对随机挑战的确定性签名派生秘密，新绑定先核对两次结果一致；每次解锁要求人脸、指纹或 PIN。硬件锚在 TPM 2.0 中，清除 TPM 或重置 Windows Hello 会失去钥匙 |
| Android 硬件 | Android Keystore 硬件保护的 AES-256-GCM（`aes-gcm-256-v1`）封装随机秘密；核对硬件安全级别并要求逐次认证。旧版 `rsa-oaep-v1` 槽位保持可读，并支持原地无感升级至 `aes-gcm-256-v1` 而无需解除绑定 |
| 无硬件的凭据库兼容路径 | 随机 32 字节快速解锁钥匙，没有在场保证；距上次登录解锁满 30 天后要求重新登录 |
| `secure_storage = "file"` | 不提供快速解锁 |

有系统凭据库和硬件能力时，注册、配对、恢复与普通登录默认完成设备绑定。登录封装使用 `LUK` 与 `S`，快速封装只使用 `S`，上下文绑定环境、账户、设备和槽位。完整派生公式见[账户合同](protocol/account_root_zh.md)。取消确认或硬件暂时不可用不回退到较弱封装；解除绑定须显式操作。原地升级只接受比现有绑定更好的等级：硬件这次只给出同级或更弱的钥匙时放弃新钥匙，原绑定不变。重置工作区或在本机删除账户会一并清除快速解锁、设备绑定和升级暂存槽位，并释放对应的命名硬件钥匙。

快速解锁默认开启，用户关闭后保持关闭。硬件在场验证的快速解锁可长期读取本机副本，登录 delegation 仍独立到期。客户端联网后核对认证设备表，发现本设备已撤销时清空本机数据；无法撤回此前已复制的内容。锁定时驻留 Agent 和后台在线的权限边界见下一节。

### 5.3 存储的明文边界

服务账户工作区位于 `<home>/<environment>/accounts/<account>/`；未绑定登录位于 `logins/<principal>/`，独立本机工作区位于 `local-account/`。`workspace.sqlite` 保存封存记录、密文对象与任务，文件库密文块放在 `blobs/`。账户之间不共用设备钥匙或 LDK，同一账户的不同登录共用其本机工作区。

| 数据                                                                         | 落盘保护                                         |
| ---------------------------------------------------------------------------- | ------------------------------------------------ |
| 设备签名/HPKE 种子、设备 PQ KEM/签名种子（`device_pq`）、内容根与历史根     | LDK 封存（离线 PQ 恢复纸卡种子绝不落盘）         |
| 保险库标题、标签、条目类型、正文、隐藏字段、controller 私钥 | 对象版本钥加密（`objects`、`chunks` 表） |
| 文件库目录、名称、版本 manifest（含文件 key） | LDK 封存；解锁时建立内存索引 |
| 文件库块 | 每个文件版本的 FileKey 加密，按密文 SHA-256 存在 `blobs/` |
| 文件导入计划、FileKey、换根任务、账户与审批日志、网页操作、MCP 事件、保留的登录、批准钥匙句柄、软件协签钥匙、Agent 授权与 Agent Mail 密钥 | LDK 封存（`sealed` 表）                          |
| 收到的网页请求                                                               | 原样保存密封信封（加密给本机设备 HPKE 公钥），解锁后解封 |
| 同步任务                                                                     | 只含密文、签名与进度（`jobs` 表）                |
| 临时键（绑定前）、工作区元数据（环境、设备 ID 与公钥、账户、时间）、对象外层、审批状态与期限、任务索引 | 明文                                             |

托管的 Agent ID 的连接器状态在账户工作区目录的 `agents.sqlite`，不含私钥（见 [`dmsg_agent`](../src/dmsg_agent/README.md)）。

### 5.4 锁定

解锁后的钥匙驻留 Rust 客户端内存，使用 `Zeroizing` 清理。桌面每个 home 只运行一个 daemon，默认空闲 15 分钟锁定；移动端由原生会话生命周期管理锁定。锁定清除内容钥匙和内存登录，独立的 Passkey 续期凭据可保留。显式后台在线可保留设备签名钥匙，常驻 Agent 可保留其独立服务钥匙，但不保留账户内容根。桌面 renderer 经受控 IPC/daemon 接口取得显示所需明文；Secure Enclave 不执行普通内容解密。

依据：[workspace.rs](../src/dmsg_client/src/workspace.rs)、[store.rs](../src/dmsg_client/src/store.rs)、[client.rs](../src/dmsg_client/src/client.rs)、[secure.rs](../src/dmsg_client/src/secure.rs)、[daemon.rs](../src/dmsg_cli/src/daemon.rs)、[enclave.rs](../src/dmsg_cli/src/enclave.rs)。

## 6. 对象版本、AAD 与本地消息

每次 `write()` 创建随机 `revision` 和新对象版本钥 `K_v`。编辑/删除生成新版本，旧版本保留；并发分支成为可见冲突，解决冲突也是一次新写入。

```text
ContentAAD = ["dmsg/content/1", environment, subjectId, generation,
              objectId, revision, deviceId, kind, parent, tombstone]
WrapAAD = ["dmsg/wrap/1", subjectId, objectId, generation, revision,
           "item-version"]

ciphertext  = E(K_v, CBOR(payload), ContentAAD)
keyEnvelope = E(VRK_generation, K_v, WrapAAD)
digest      = hex(SHA256(CBOR([ContentAAD, ciphertext, keyEnvelope])))
```

读取先核对摘要，再解包版本钥和解密内容。换根后旧代对象用历史根索引中的旧根打开，新写入使用当前根。公开可重算的摘要用于一致性检查，不能独立证明作者身份。频道、消息和文件的云端协议见 [cloud_zh.md](protocol/cloud_zh.md) 与 [channel_migration_zh.md](protocol/channel_migration_zh.md)。

## 7. 文件加密与完整性

明文每块 1 MiB，每个新文件版本独立生成 FileKey、file ID 和 version。整文件接口上限 100 MiB；桌面文件库分块导入的 `files_max_bytes` 默认 4 GiB。云端备份与收取文件按当前认证套餐限制：普通档位 100 MiB，有效 Max 为 1000 MiB；已有备份可按 1000 MiB 上限恢复。分享和秘密快照包仍各限 100 MiB。本地导入上限不等于上传上限。

```text
nonce_i = 0x644d7367 || uint64_be(i)
ChunkAAD_i = ["dmsg/file-chunk/1", fileId, version, i, chunkCount, plaintextLength_i]
chunk_i = E(FileKey, plaintext_i, ChunkAAD_i, nonce_i)
chunkDigest_i = SHA256(解码后的 COSE_Encrypt0 字节)
```

断点恢复要求文件名和大小一致，逐块核对已持久化部分的明文摘要并复用保存的密文。源文件在中断后变了时，本次导入换用新的版本 ID 与 FileKey 继续，已核对的部分重新加密，旧块删除，同一把 FileKey 不会加密两份内容。三十天没有续传的导入连同密文块自动清理。manifest 包含文件名、MIME、总长度、全文件 SHA-256、按序排列的块 ID/密文摘要/明文长度以及 FileKey。文件库在本机用 LDK 封存 manifest，显式备份将其加密给账户根；频道和外链分享创建使用独立 key/身份的加密副本。普通内容对象内的附件 manifest 则随对象版本钥加密。下载依次校验块 ID/顺序、密文摘要、AEAD、单块长度、总长度和全文件明文摘要。

文件库默认只保存在本机，备份与删除云端副本均需显式操作。下载先通过认证 API 领取短期 S3 GET URL，再校验密文与解密结果；根/vault/epoch 信封保持认证读取。分享会话的期限、撤销和密码封装见[云端合同](protocol/cloud_zh.md)。已经接收的明文或密钥不能靠撤销链接收回。

文件征集（[合同](protocol/cloud_zh.md)）让没有 dMsg 账号的人只能加密上传而无法解密任何已收内容：新版 `dmsg-request/2` 链接在页密钥封装的描述符中携带 1,216 字节 X-Wing 公钥（`pq_pub`），浏览器上传的每份文件清单按 `0x02 || enc(1120) || ciphertext` 封装到 `("dmsg/request-file/2", XWING_SUITE, account, request_id, upload_id, object_id, version_id)`（旧版 `dmsg-request/1` 经典 X25519 链接在过期前继续可读）。私钥种子由账户内容根封装，链接泄露与中继都无法打开已收到的文件。仅在保存入库时才下载、校验并用文件库密钥重加密；保存前展示的发送方姓名与备注均为对方自述，未经验证。

## 8. 内容根、换根与恢复

### 8.1 RootBundle v3 与 v4

每代根包封装给持有 `VaultUnlock` 的活跃设备，并按配置另封装离线后量子恢复信封（`OfflinePqKit`）或旧版 vetKD 恢复信封（`VetKdClassic`，两者互斥）。旧 v2/v3 包在升级过渡期继续可读；精确字节见[账户与根合同](protocol/account_root_zh.md)：

```text
// RootBundle v3（经典）
设备信封 v3       = HPKE.Seal(device.hpke_pub, VRK_g, ["dmsg/device-root/1", environment, account, g, device_id])
恢复信封          = IBE.Encrypt(dpk, CBOR([AccountId, g]), VRK_g)
previous          = E(VRK_g, VRK_{g-1}, ["dmsg/previous-root/1", account, g, g-1, previous.digest])
commitment        = SHA256(HKDF(VRK_g, ["dmsg/root-commitment/1"]))

// RootBundle v4（dmsg-root-v4：混合后量子 / 兼容混跑过渡）
设备信封 v4       = XWing/HPKE.Seal(recipient_pub, VRK_g,
                      ["dmsg/device-root/2", suite, environment, AccountId, g, device_id])
离线恢复信封      = XWing.Seal(rk_pub, VRK_g,
                      ["dmsg/offline-recovery/1", "xwing-hkdf-sha256-aes256gcm", environment, AccountId, g, kit_id])
recipients_v3     = digest("dmsg/root-recipients/3",
                      (sorted (device_id, suite, pub_digest), g, has_vetkd_recovery, offline_recovery_digest))
signature_v4      = Ed25519(signer, digest("dmsg/root-bundle/4", body))
```

在 `RootBundle v4` 中，X-Wing 接收者的 `pub_digest` 为 `digest("dmsg/pq-kem-key/1", (suite, pq_pub))`，混跑过渡期经典 X25519 接收者为 `sha256(hpke_pub)`；`offline_recovery_digest` 为 `digest("dmsg/pq-recovery-kit-pub/1", (kit_id, suite, rk_pub))`。链上 `ContentRootRef` 绑定 `recipients_digest`、`body_digest` 与 `bundle_digest`；`CommitRoot` 用当前接收者集合重算，并要求批准设备本身是接收者，已撤销或没有 `VaultUnlock` 的设备收不到新根，未批准设备不能被塞进根包。换根按预留、封装、上传与 CAS 提交执行，不调用链上密钥派生。

已打开过较早一代根的设备只下载其后的根包，并核对链条封装的上一代根与本机持有的完全一致；新加入或恢复的设备读取完整链条。

账户所在 home 支持后量子密钥后，升级后的设备会自动登记其 X-Wing KEM 与 ML-DSA-65 签名公钥；待所有持有 `VaultUnlock` 的活跃设备都具备经认证的 X-Wing 公钥后，管理员设备会在同步时自动将内容根升级至 `dmsg-root-v4`（也可通过 `upgrade-pq-root` 手动触发）。公钥登记与自动换根共用设备链上批准序号，并发的用户审批会短暂等待或返回 `PolicyStale` 以避免对过期状态签名，而本地解锁与本地内容读写不受影响。

### 8.2 后量子恢复策略、`pq_lock` 与内容根重置

延迟登录接管（`recovery_enabled`，1–7 天可调等待期）与**内容恢复方式**解耦配置：

- `None`：等待期结束后可凭绑定登录接管账户控制权，但内容根中不封装任何恢复信封。
- `OfflinePqKit`：客户端生成随机 16 字节 `kit_id` 与 32 字节原始 X-Wing 种子（`DMSG-PQK1-...` 纸卡），要求用户回读校验后再提交政策变更；链上只登记 `(kit_id, suite, rk_pub)`，设备绝不将 `rk_seed` 写入磁盘。离线纸卡恢复仅在政策承诺和封装了 `offline_recovery` 的 `dmsg-root-v4` 根包双双提交后才进入就绪状态。
- `VetKdClassic`：经 `dmsg_cose` 的旧版 BLS12-381 IBE 恢复；要求同时开启延迟登录接管，且与 `OfflinePqKit` 和 `pq_lock` 互斥。

链上严格抗量子内容根追踪（`pq_root_strict` 与 `pq_since_generation`）由 `dmsg_user` 在 `CommitRoot` 时强制核验：

- 仅当提交的 `dmsg-root-v4` 根包对全部活跃 `VaultUnlock` 设备均采用经认证的 X-Wing 封装、不含任何经典设备信封且不含 `VetKdClassic` 信封时，`pq_root_strict` 置为 `true`（`pq_since_generation` 记录连续严格抗量子的起始代次）。
- 一旦提交任何经典根或 `VetKdClassic` 信封，`pq_root_strict` 立即复位为 `false` 并清空 `pq_since_generation`，因为 `previous` 历史链会使更早代次的内容根暴露于经典解密路径。
- **后量子防降级锁（`pq_lock`）**：在所有 `VaultUnlock` 设备均已登记认证 X-Wing 公钥且关闭 `VetKdClassic` 后，管理员可开启 `pq_lock`。开启期间，`dmsg_user` 拒绝经典换根、`VetKdClassic` 政策，以及向缺少认证 X-Wing 公钥的设备授予 `VaultUnlock`（`AddDevice` / `AddSuccessor` 通过可选 `pq_public_key` 字段在同一次更新中原子登记）。后续关闭 `pq_lock` 需走高风险审批，并显式提示历史暴露风险。
- **接管后重置内容根**：若全部授权设备丢失且内容恢复为 `None` 或离线纸卡遗失，完成延迟登录接管的设备可显式执行 `ResetContentRoot`，永久放弃无法解密的旧历史数据并建立全新内容根，同时保留 `AccountId` 与账户身份控制权。

### 8.3 恢复范围

新账户默认关闭延迟登录接管与内容恢复；已有账户保留原状态。用户在安全设置中提交一次设备审批，策略变化后客户端自动换根，完成前暂停写入。关闭接管会取消待恢复并禁止接管与 vetKD 派生；此前交付过的密钥和内容不能收回。关闭不影响已有设备批准换机和云端密文备份。

| 场景                            | 当前可恢复范围                                                                                            |
| ------------------------------- | --------------------------------------------------------------------------------------------------------- |
| 本机数据仍在，能使用绑定过的登录身份 | `unlock_secret` 解锁本机内容与设备密钥；开启设备绑定时还需本机硬件槽位（`se-hybrid-v1` / `se-p256-v1`、`aes-gcm-256-v1` 或 Windows Hello） |
| 本机数据仍在，启用了快速解锁    | 硬件在场验证可持续解锁本机内容；普通凭据库密钥限登录后 30 天。II 过期不阻塞硬件解锁与复制                               |
| 设备绑定槽位丢失或失效（如仅当前指纹的钥匙在指纹变化后） | 本机副本无法再打开，不回退旧封装；重置工作区后以新设备经配对或恢复取回                |
| 新设备，已有管理员设备在手      | 管理员在审批中心批准配对（高风险）并换根，新设备下载根包解开自己的信封；账户要求硬件批准时还需管理员设备的批准钥匙 |
| 账户要求硬件批准，某设备的批准钥匙丢失 | 该设备不能执行受保护操作；可在本机生成新钥匙与令牌，由有钥匙的管理员设备批准登记；没有任何可用钥匙时，仅事先开启的登录恢复可用 |
| 所有设备丢失，绑定登录仍可用，且事先开启 `OfflinePqKit` | 登录申请恢复 → 等待期（默认 3 天，任一旧设备可取消）→ 完成接管并提供 `DMSG-PQK1-...` 纸卡 → 本机以 X-Wing 直接解封 `offline_recovery`（不调用 vetKD）→ 换根 |
| 所有设备丢失，绑定登录仍可用，且事先开启 `VetKdClassic` | 登录申请恢复 → 等待期（默认 3 天，任一旧设备可取消）→ 替换设备与绑定，退役全部批准钥匙并关闭硬件批准 → 一次 vetKD 派生解开恢复信封 → 换根 |
| 所有设备丢失，绑定登录仍可用，开启了接管但内容恢复为 `None`（或纸卡遗失） | 完成延迟登录接管 → 执行 `ResetContentRoot` 建立全新内容根并保留 `AccountId` 与身份控制权；此前已加密的历史内容永久不可恢复 |
| 全部授权设备丢失，恢复未开启 | 绑定登录不能恢复内容；独立备份只能恢复其已导出的内容 |
| 绑定登录和全部设备都丢失 | 无法恢复账户控制权；内容备份仍可导入其他工作区                                                                                                  |
| dMsg 服务不可用 | 可读取已解锁的本机内容或把 `.dmsgvault` 导入独立本机工作区；不能恢复链上控制权或未备份的云端内容                                                                                        |

旧版 `VetKdClassic` 下，恢复派生只允许 `complete_recovery` 登记的设备对当前代次进行；换根前可凭新批准再次派生（计入每日执行次数），换根后权利消失。派生在链上失败或结果已过期时，客户端用原来的恢复种子签发新的请求继续，不会停在旧请求上。开启延迟接管后，等待期是对绑定登录被盗的缓解：延迟期内所有设备都没响应即导致账户控制权（以及存在可用恢复信封时的内容）暴露。

依据：[root.rs](../src/dmsg_client/src/root.rs)、[pqc.rs](../src/dmsg_client/src/pqc.rs)、[客户端 account.rs](../src/dmsg_client/src/account.rs)、[account.rs](../src/dmsg_user/src/account.rs)、[用户 pqc.rs](../src/dmsg_user/src/pqc.rs)、[recovery.rs](../src/dmsg_user/src/recovery.rs)、[COSE](../src/dmsg_cose/README.md)。

## 9. 链上权限

`dmsg_user` 核对实际 caller 的认证绑定，以及设备签名、设备状态、序号、security epoch、期限、角色和入口要求的 capability（如 `RootManage`、`FormalApprove`、`WalletApprove`；历史 `PaymentOffer` 仅作存量设备兼容解码，禁止新增授予）；`ContentSign`、`VaultUnlock` 由云端分别用于放行账户密文的写入与读取，内容根也只封装给持有 `VaultUnlock` 的活跃设备，所以撤销这项能力在密码学上同样生效。设备、认证绑定、恢复延迟与执行政策、批准钥匙和硬件批准政策的变化都会递增 security_epoch、清除候选根，在途的旧批准随之失效；只有根包接收者变化（持有 `VaultUnlock` 的设备增减）、链上恢复开关变化和登录恢复会让已提交的根置为 `RekeyRequired`，认证绑定与其他能力的变化不需要换根。链上状态变化本身不会重加密客户端历史。

账户安全证据以认证值为准：`SecuritySnapshot` schema 5 含显式 `recovery_enabled`；旧账户缺少该字段时保持开启并继续 schema 4。认证叶路径为单段原始 AccountId；`devices_root` 是完整设备 map 的 `digest("dmsg/devices/v1", devices)`；另含 `recovery_delay_ms`、`pending_recovery_digest`、根代次与摘要、`vault_write_state`、`principal_updated_at`。使用设备公钥前须把设备记录与该承诺匹配。证书时间最多领先本机时钟 10 秒，且当前时刻小于证书时间 +60 秒。证书本身有效、只是与本机时钟不符时，客户端报告 `CLOCK_SKEW` 并提示校准时间，不使用这份数据，也不把它当作篡改。

后量子账户状态与各设备 PQ 公钥保存在独立的稳定存储中——热认证叶 `b"pq/" || AccountId[12]`（`PqSnapshot`，`PQ_SNAPSHOT_SCHEMA = 1`）仅保存紧凑的公钥摘要与策略状态，而体积较大的原始 X-Wing / ML-DSA-65 公钥分离存放于独立的冷存储表中——从而保持旧版 `SecuritySnapshot`（schema 4/5）、`Device` 与 `devices_root` 对升级前读取方字节兼容。客户端在本机记住某个账户的 home 是否认证过 PQ 状态；此后缺少该证据的应答一律按 `PolicyStale` 重新读取，单个副本不能靠省略它让客户端退回经典封装。`PqSnapshot` 承诺 `pq_keys_root = digest("dmsg/pq-keys/v1", active_device_pq_commitments)`、`pq_lock`、`pq_root_strict`、`pq_since_generation`、`offline_recovery_digest` 与 `content_root_reset_generation`。`SetDevicePqKey` 在 canister wasm 内直接校验 1,216 字节 X-Wing 公钥（检查 FIPS 203 §7.2 12-bit 多项式系数 `< 3329` 与非零 X25519 尾部）；`SetDevicePqSigningKey` 验签对 `digest("dmsg/pq-sig-key-pop/1", (home, account_id, device_id, suite, public_key))` 的 ML-DSA-65 持有证明。

硬件批准只在 user home 的设备批准检查中核验，精确编码见[账户合同](protocol/account_root_zh.md#批准钥匙)：

```text
key_id = digest("dmsg/hardware-key/v1", public_key)                         // SEC1 压缩点
H      = digest("dmsg/hardware-approval/v1", (approval_message, key_id))     // 设备 Ed25519 签的是 approval_message
Approval.hardware = { key_id, signature = P256(approval_key, H) }
```

- 账户政策要求的用途必须带当前登记钥匙的有效证明；未要求时附带的证明同样核验。是否要求只看账户状态，开启后旧客户端（Candid 没有 `hardware` 字段）被拒绝。
- 用途：`AccountControl`（批准钥匙、两种政策、恢复延迟、登录绑定）、`DeviceControl`（添加、撤销设备与修改能力）、`PrincipalControl`（启用 Agent 主体、登记与退役 controller）开启即必含；`Payment`（现金结账与 PANDA 订阅的应用批准、`AuthorizeHandle`）与 `Attestation`（`attest`、`attest_app_action`、第三方认证）可选。换根、争议恢复、principal 展示文档、controller 改名与标记失陷、多签钱包批准和恢复派生不受保护。
- 登记时新钥匙要对 `digest("dmsg/approval-key/v1", (home, account, device_id, public_key))` 签持有证明，同一钥匙不能登记给两台设备。任何有效设备可管理自己的钥匙，为其他设备登记或退役需要管理员；撤销设备时其钥匙一并退役。开启政策需要批准设备自己的有效证明。
- 批准钥匙与政策保存在账户状态，经 `AccountInfo` 返回，不进入 `Device`、`devices_root` 或安全叶，云端与 `dmsg_directory` 的安全证据不变。当前稳定存储 schema 版本见[canister 文档](dmsg_canisters_zh.md#持久化与升级)。

## 10. 设备签名、正式认证与外部请求

正式文档由设备 Ed25519 密钥签 COSE Sig_structure（kid = 设备公钥的 RFC 9679 指纹），再由设备批准 `dmsg/attest/v1` 的 `(statement, origin, signature)`。设备登记经认证的 ML-DSA-65 签名公钥后，正式认证自动改用 Ed25519 + ML-DSA-65 双签并导出标准 tagged 混合 `COSE_Sign`（`dmsg-attestation/2`，同时包含 Ed25519 与 ML-DSA-65 AKP 公钥 `COSE_Key`）及 schema 3 认证回执（旧版 `dmsg-attestation/1` `COSE_Sign1` 与 schema 2 回执继续有效）。user home 的 `attest` / `attest_app_action` 验签、扣减当月额度并写入认证回执。没有回执的签名只证明数学有效，不证明 dMsg 授权。

频道 epoch、来信、网页请求、MCP Events 与近场分享在接收设备具备经认证 PQ 公钥时自动协商混合 X-Wing 封装，过渡期对旧设备回退经典 X25519：

- **频道（`dmsg-channel-client/3`）**：epoch 与历史载荷按设备分别封装，PQ 设备使用 X-Wing（`ChannelPqEnvelope`，`v = 2`，1,120 字节 `enc`），旧设备使用经典 HPKE。实时频道后量子状态（`channel_pq_status`）仅在所有当前成员均满足经认证的 `pq_root_strict == true`、全部活跃 `ContentSign` 设备均已登记 X-Wing 公钥、当前 epoch 全部信封均为 X-Wing 尺寸（`>= 1,120` 字节）且各成员 `pq_since_generation` 在该 epoch 内未中断时，才报告抗先窃后解保护已生效。
- **来信（`dmsg/inbox-envelope/2`）**：接收方具备认证 PQ 公钥时使用单层二进制 CBOR X-Wing 封装，上下文绑定 `("dmsg/inbox-envelope/2", suite, sender, recipient, order, version)`。
- **MCP Events（`dmsg/mcp-event/2`）**：已登记 PQ 公钥的设备由中继以 X-Wing 密封（`("dmsg/mcp-event/2", suite, account, device, id, seq)`，否则回退经典 HPKE），设备验签后在 LDK 下封存。
- **近场分享（`dmsg-nearby-share/2`）**：4 帧临时 X-Wing 握手并兼容 v1 发现回退，见 [nearby_share_zh.md](protocol/nearby_share_zh.md)。
- **网页请求（[dmsg-connect/1](protocol/connect-v1_zh.md) §6.2–§6.5）**：桥接页把 `COSE_Sign1(ConnectRequest)` 用随机 `cek` 加密，对账户中每台持有 `FormalApprove` 的未撤销设备封装 `cek`（具备认证 PQ 公钥时走 v2 X-Wing，否则回退经典 v1 HPKE Base 模式）。对于携带 `result_secret` 的 v2 请求，应答设备通过 HKDF 从 `result_secret` 派生 AES-256-GCM 密钥封装回复并用设备密钥签名（`application/vnd.dmsg.connect-response+cose;v=2`），实现请求与回复双端后量子保密；v1 回复继续使用 HPKE-Auth 密封给桥接页的临时结果公钥：

```text
// 请求封装（v1 经典 / v2 混合后量子）
aad_v1     = ["dmsg/connect-request/v1", account_id, pairing_id, request_id]
aad_v2     = ["dmsg/connect-request/v2", account_id, pairing_id, request_id]
ciphertext = AES-256-GCM(cek, nonce, COSE_Sign1(ConnectRequest), aad)
wrapped_v1 = HPKE.Seal(device.hpke_pub, cek, info = aad = ["dmsg/connect-wrap/v1", account_id, pairing_id, request_id, device_id])
wrapped_v2 = XWing/HPKE.Seal(recipient_pub, cek, info = aad = ["dmsg/connect-wrap/v2", suite, account_id, pairing_id, request_id, device_id])

// 回复封装（v1 经典 HPKE-Auth / v2 后量子派生 AES-256-GCM + 签名 COSE_Sign1）
sealed_v1  = HPKE-Auth.Seal(skS = 应答设备的 HPKE 私钥, pkR = result_key, ConnectResponse,
                            info = aad = ["dmsg/connect-response/v1", account_id, pairing_id, request_id, version, device_id])
resp_key   = HKDF(result_secret, ["dmsg/connect-response-key/v2", account_id, pairing_id, request_id, version, device_id])
sealed_v2  = AES-256-GCM(resp_key, nonce, COSE_Sign1(ConnectResponse, typ = "application/vnd.dmsg.connect-response+cose;v=2",
                         external_aad = ["dmsg/connect-response-sig/v2", ...]),
                         aad = ["dmsg/connect-response/v2", account_id, pairing_id, request_id, version, device_id])
```

锁定的设备只取回并原样保存信封，解锁后才解封、核对配对 grant 与页面签名，再进入审批中心。中继无法解密回复，不持有应答设备私钥的一方也无法伪造。页面 origin 是桥接页用配对密钥签名的陈述，设备核对应用登记后显示，不是密码学证明。II 登录申请 30 天 delegation，并限制目标 canisters（含 ledger）；Passkey 采用独立的父 delegation（默认 12 小时，最长 30 天）和本机限定会话，详见各自登录合同。签名只能证明某设备批准了确定数据，不能密码学证明真人阅读了内容。

账户要求批准钥匙时（第 9 节），用户只需通过硬件（例如单次 Secure Enclave 在场确认）确认一次，设备随即组装并同时签署 Ed25519 批准与硬件承诺 `H`；受保护的正式认证同样先询问在场再签名。本机没有登记批准钥匙时，受保护操作在提交前即被本地拒绝（`APPROVAL_KEY_REQUIRED`）。启用政策后缺少可用钥匙的设备，可在本机生成新钥匙并以持有证明签出 `dmsg-approval-key/1` 令牌，由有钥匙的管理员设备核对设备 ID 后批准登记。硬件批准使设备软件钥匙与登录同时失窃时无法立即执行受保护操作，但事先开启的延迟登录接管仍可在等待期后生效（期间任一旧设备可争议）；它证明登记的钥匙参与了批准，不证明硬件物理型号或人的主观意图。

## 11. 验证边界

原语与编码由固定向量、独立 JS 验证和 Rust 测试覆盖；账户授权与升级有 PocketIC 回归。平台硬件、签名分发、真实服务与灾难恢复仍须按各平台验证记录检查。软件替身不证明硬件不可导出，协议验签也不证明用户阅读过批准内容。

## 12. 源码与验证入口

完整测试命令及平台限制见[集成测试指南](../tests/dmsg_integration/README.md)、[客户端 README](../src/dmsg_client/README.md) 和[凭据使用合同](protocol/secrets_zh.md)。

| 主题                     | 主要证据                                                                                                                                                                                                                                                               |
| ------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 原语 / 字节编码          | [crypto.rs](../src/dmsg_client/src/crypto.rs)、[pqc.rs](../src/dmsg_client/src/pqc.rs)、[协议 pqc.rs](../src/dmsg_protocol/src/pqc.rs)、[codec.rs](../src/dmsg_client/src/codec.rs)、[客户端向量](../tests/vectors/client/README.md) |
| 后量子密码与向量         | [pqc.rs](../src/dmsg_client/src/pqc.rs)、[用户 pqc.rs](../src/dmsg_user/src/pqc.rs)、[pqc-xwing-v1.json](../tests/vectors/client/pqc-xwing-v1.json)、[pqc-recovery-kit-v1.json](../tests/vectors/client/pqc-recovery-kit-v1.json)、[pqc-attestation-v2.json](../tests/vectors/client/pqc-attestation-v2.json)、[nearby_share_zh.md](protocol/nearby_share_zh.md) |
| 本地密钥、内容、文件、根 | [workspace.rs](../src/dmsg_client/src/workspace.rs)、[content.rs](../src/dmsg_client/src/content.rs)、[files.rs](../src/dmsg_client/src/files.rs)、[library](../src/dmsg_client/src/library)、[root.rs](../src/dmsg_client/src/root.rs) |
| 落盘和锁定               | [store.rs](../src/dmsg_client/src/store.rs)、[client.rs](../src/dmsg_client/src/client.rs)、[daemon.rs](../src/dmsg_cli/src/daemon.rs) |
| 账户、设备、恢复与根提交 | [user 类型](../src/dmsg_types/src/user.rs)、[account.rs](../src/dmsg_user/src/account.rs)、[用户 pqc.rs](../src/dmsg_user/src/pqc.rs)、[recovery.rs](../src/dmsg_user/src/recovery.rs)、[客户端 account.rs](../src/dmsg_client/src/account.rs) |
| 恢复派生与认证           | [COSE 类型](../src/dmsg_types/src/cose.rs)、[COSE API](../src/dmsg_cose/src/api.rs)、[attest.rs](../src/dmsg_client/src/attest.rs)、[公开协议](protocol/README_zh.md) |
| 网页请求                 | [connect.rs](../src/dmsg_client/src/connect.rs)、[dmsg-connect/1](protocol/connect-v1_zh.md) |
| 硬件批准与设备绑定       | [hardware.rs](../src/dmsg_protocol/src/hardware.rs)、[approval_key.rs](../src/dmsg_client/src/approval_key.rs)、[workspace.rs](../src/dmsg_client/src/workspace.rs)、[enclave.rs](../src/dmsg_cli/src/enclave.rs)、[Enclave.swift](../src/dmsg_cli/swift/Enclave.swift)、[AppleSecurity.swift](../src/dmsg_ios/Platform/AppleSecurity.swift)、[AndroidSecurity.kt](../src/dmsg_android/app/src/main/java/net/dmsg/android/platform/AndroidSecurity.kt)、[账户合同](protocol/account_root_zh.md) |
| 测试                     | `dmsg_client` 的 `*_tests.rs` 与 `vectors.rs`、`dmsg_user` 的 [tests.rs](../src/dmsg_user/src/tests.rs)、[hardware.rs](../tests/dmsg_integration/tests/control_plane/hardware.rs)、[desktop.rs](../tests/dmsg_integration/tests/desktop.rs)、[test-dmsg-hardware-upgrade.sh](../scripts/test-dmsg-hardware-upgrade.sh) |
