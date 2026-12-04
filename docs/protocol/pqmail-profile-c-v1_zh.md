# PQMail Profile C · 可配置法定人数注册表认证状态（草案 v0.5）

可选规范 `pqmail-state/1`，工作草案。注册表由本地配置的 `n` 位独立验证者中的至少 `threshold` 位签署已达成最终性的全域稀疏状态树根；客户端沿位图压缩树路径验证目标邮箱当前公钥束（相比未压缩的 8 KiB 路径缩减 90% 以上体积）。证明装入公钥束的 `unprotected[-65540]`：`{1: "pqmail-state/1", 2: proof_bytes}`。[核心规范 §4](pqmail-v1_zh.md#4-公钥发现与无死锁轮换) · [证明 CDDL](pqmail-profile-c-v1.cddl)

## 1. 可配置信任根与位图压缩状态树

验证方通过独立可信配置，为一个确切的小写 ASCII 域固定验证者原始 ML-DSA-65 公钥列表（`1 <= n <= 64`，按字节无符号字典序严格递增无重复，索引 `0 .. n-1`）及法定人数阈值 `threshold`（`1 <= threshold <= n`；典型 BFT 配置满足 `threshold >= floor(2n / 3) + 1`）。下文 `C` 表示确定性 CBOR，`H` 表示 SHA-256，`MAX_CLOCK_SKEW = 300` 秒：

```text
anchor     = H(C(["pqmail/c/anchor/1", domain, threshold, sorted_public_keys]))
slot       = H(C(["pqmail/c/slot/1", domain, lookup_local]))
leaf       = H(0x00 || C([bundle.address, bundle.version, H(bundle_payload_bytes)]))
empty_0    = H(0x02)
node(l, r) = H(0x01 || l || r)
head       = C(["pqmail/c/head/1", anchor, height, root, issued_at])
proof_bytes = C([height, issued_at, bitmap, siblings, votes])
```

- **位图压缩路径**：与 [Profile B](pqmail-profile-b-v1_zh.md) 共用同一 256 层位图压缩稀疏树算法。`bitmap`（32 B）标记非空子树兄弟层，`siblings` 仅按叶到根顺序携带非默认兄弟摘要（禁止把等于 `empty_i` 的默认空子树放入 `siblings`）。
- **法定人数投票**：`votes` 为至少 `threshold` 项 `[validator_index, ml_dsa_65_sig]`，索引严格递增且 `< n`，每位验证者以纯 ML-DSA-65（空上下文）签署同一 `head`。[RFC 9964 §5](https://www.rfc-editor.org/rfc/rfc9964#section-5)

## 2. 验证

1. 按核心 §2.1、§4.1 验证目标邮箱、束有效期和自签名，选取本地为该域配置的 `(threshold, sorted_public_keys)` 及束内唯一 `pqmail-state/1` 条目并严格按 CDDL 解码。
2. 要求 `bundle.issued_at <= issued_at <= now + MAX_CLOCK_SKEW` 且 `now - issued_at < 3600` 秒。
3. 核对 `siblings.length == popcount(bitmap)` 并拒绝等于 `empty_i` 的非规范兄弟，按 `slot` 位还原 `root` 与 `head`。
4. 核对 `votes.length >= threshold`，所有 `validator_index` 严格递增且落在 `0 .. n-1` 内，每份签名均通过对应验证者公钥核验。
5. 按 `anchor` 读取全域共享检查点：高度或时间回退即拒绝；同高度时 `root` 与 `issued_at` 必须完全一致。执行核心 §4.3 规则后原子保存全域检查点与该邮箱绑定。

## 3. 可复算向量

[profile-c.vectors.json](../../tests/vectors/pqmail-v1/profile-c.vectors.json) 覆盖可配置法定人数（含 `5-of-7` 扩展委员会）、多邮箱共享高度、跨邮箱防高度回退、位图压缩及冗余空兄弟拒绝：

```sh
node scripts/gen-pqmail-vectors.mjs --profile-c /tmp/pqmail-c.json
cmp /tmp/pqmail-c.json tests/vectors/pqmail-v1/profile-c.vectors.json
node scripts/verify-pqmail-vectors.mjs --profile-c /tmp/pqmail-c.json
```
