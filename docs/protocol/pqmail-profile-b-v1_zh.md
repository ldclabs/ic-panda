# PQMail Profile B · 有见证的全域密钥透明日志（草案 v0.5）

可选规范 `pqmail-kt/1`，工作草案。每个域维护一棵 **256 层位图压缩稀疏状态树**，并将每个纪元的状态根追加到一棵由独立见证人共签的 **RFC 9162 追加纪元日志**中：无论域内有百名还是千万名用户，日志运营方与见证人每纪元仅需共签 **1 次全域根（`O(1)`）**，既不向见证人泄露明文用户名，又能为首次查询者提供全域统一防分叉保证。证明装入公钥束的 `unprotected[-65540]`：`{1: "pqmail-kt/1", 2: proof_bytes}`。[核心规范 §4](pqmail-v1_zh.md#4-公钥发现与无死锁轮换) · [证明 CDDL](pqmail-profile-b-v1.cddl)

## 1. 信任根与两层树结构

验证方通过独立可信配置，为一个确切的小写 ASCII 域固定两把不同的原始 ML-DSA-65 公钥（顺序为日志运营方、独立见证人，各 1,952 字节）。下文 `C` 表示核心 §2.4 确定性 CBOR，`H` 表示 SHA-256，`MAX_CLOCK_SKEW = 300` 秒：

```text
anchor     = H(C(["pqmail/b/anchor/1", domain, log_public_key, witness_public_key]))
slot       = H(C(["pqmail/b/slot/1", anchor, lookup_local]))
state_leaf = H(0x00 || C([bundle.address, bundle.version, H(bundle_payload_bytes)]))
empty_0    = H(0x02)
node(l, r) = H(0x01 || l || r)
epoch_leaf = H(0x00 || state_root)
head       = C(["pqmail/b/head/1", anchor, log_size, log_root, issued_at])
proof_bytes = C([log_size, issued_at, bitmap, state_siblings, log_inclusion, log_consistency, log_sig, witness_sig])
```

- **位图压缩稀疏状态树（256 层）**：`empty_{i+1} = node(empty_i, empty_i)`。从叶到根（`i = 0..255`），对应 `slot` 从根计数的第 `255 - i` 位（`slot[31 - floor(i/8)]` 的第 `i % 8` 位）：若该层兄弟不等于 `empty_i`，则 `bitmap` 同一位设为 `1` 并按 `i` 递增顺序将该 32 B 兄弟放入 `state_siblings`（若等于 `empty_i` 则位必须为 `0` 且不占体积，违反规范编码拒绝）。
- **追加纪元日志（RFC 9162 §2.1）**：每个纪元将最新的全域 `state_root` 作为 `epoch_leaf` 追加至日志末尾（索引 `log_size - 1`）。`log_inclusion` 仅证明末项 `log_size - 1` 属于 `log_root`；`log_consistency` 证明 `log_root` 延续了客户端缓存的全域检查点 `(old_log_size, old_log_root)`。客户端可通过 `?pqmail-b-from=N`（首次 `N = 0`）请求相对本地日志长度的一致性路径。[RFC 9162 §2.1](https://www.rfc-editor.org/rfc/rfc9162#section-2.1) · [RFC 9964 §5](https://www.rfc-editor.org/rfc/rfc9964#section-5)

## 2. 验证

1. 按核心 §2.1、§4.1 验证目标地址、束有效期与自签名，取唯一 `pqmail-kt/1` 条目并按 CDDL 严格解码。
2. 要求 `bundle.issued_at <= issued_at <= now + MAX_CLOCK_SKEW` 且 `now - issued_at < 3600` 秒。
3. 核对 `state_siblings.length == popcount(bitmap)`，由 `state_leaf` 结合 `bitmap` 与 `state_siblings`（拒绝任何等于 `empty_i` 的冗余兄弟）逐层还原 `state_root`；再由 `epoch_leaf = H(0x00 || state_root)` 与 `log_inclusion`（长度须等于 `log_size - 1` 的二进制 `1` 个数）还原 `log_root`，并用两把已固定公钥各自验证 `head` 的纯 ML-DSA-65（空上下文）签名。
4. 读取该域共享检查点 `(old_log_size, old_log_root, old_issued_at)`：首次接受时 `log_consistency` 须为空；已有检查点时，`log_size < old_log_size` 或 `issued_at < old_issued_at` 即拒绝；`log_size == old_log_size` 时须 `log_root == old_log_root` 且 `log_consistency` 为空；`log_size > old_log_size` 时须完整通过 RFC 9162 §2.1.4.2 一致性验证。
5. 执行核心 §4.3 缓存更新检查，通过后原子保存全域检查点与邮箱绑定。

## 3. 可复算向量

[profile-b.vectors.json](../../tests/vectors/pqmail-v1/profile-b.vectors.json) 覆盖多邮箱共享同一纪元根、日志从大小 3 扩展到 5 的非完整二叉树一致性、非最末纪元叶拦截、位图冗余空兄弟拒绝与时钟偏差校验：

```sh
node scripts/gen-pqmail-vectors.mjs --profile-b /tmp/pqmail-b.json
cmp /tmp/pqmail-b.json tests/vectors/pqmail-v1/profile-b.vectors.json
node scripts/verify-pqmail-vectors.mjs --profile-b /tmp/pqmail-b.json
```
