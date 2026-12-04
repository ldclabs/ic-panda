# PQMail Profile C · 注册表认证状态

可选规范 `pqmail-state/1`，工作草案。注册表用四个验证者中的三个签名认证一个已确定的状态根。客户端沿邮箱的固定树路径验证当前公钥束，可从任意镜像获取证据。证明装入公钥束的 `unprotected[-65540]`，条目为 `{1: "pqmail-state/1", 2: proof_bytes}`。[核心规范 §4](pqmail-v1_zh.md#4-公钥发现) · [证明 CDDL](pqmail-profile-c-v1.cddl)

## 1. 信任根

验证方通过独立可信配置，为一个确切的小写 ASCII 域固定四个独立验证者的原始 ML-DSA-65 公钥，每把 1,952 字节。按公钥字节的无符号字典序排序，拒绝重复；索引为 0 至 3。配置者核实注册表管理该域的授权。变更验证者集合须通过相同的带外授权；束、证明及 `verifier_hint` 均不得替换信任根。

注册表按核心 §2.1 的邮箱身份认证写入者，验证公钥束，按递增版本维护唯一的当前绑定。删除时清空该槽并保留版本下界。验证者只为已达成最终性的**当前**状态签名，同一高度只签一个根和一个时间，随高度增长时间不得回退。两个三人集合至少有两名共同成员；在至多一名验证者失信且其余验证者遵守此规则时，同高度不能产生两份冲突的有效证书。底层共识和发布者认证由注册表实现。

## 2. 状态树与证明

下文 `C` 是核心 §2.4 的确定性 CBOR，`H` 是 SHA-256，字符串常量为 CBOR 文本。域与 `lookup_local` 取自核心 §2.1。每个域一棵深度 256 的二叉稀疏树；从根到叶按 `slot` 的最高位到最低位分支，0 向左，1 向右。叶中使用束公布的确切地址和其载荷原始字节的哈希。

```text
anchor = H(C(["pqmail/c/anchor/1", domain, sorted_public_keys]))
slot   = H(C(["pqmail/c/slot/1", domain, lookup_local]))
leaf   = H(0x00 || C([bundle.address, H(bundle_payload_bytes)]))
empty_leaf = H(0x02)
node(left, right) = H(0x01 || left || right)
head = C(["pqmail/c/head/1", anchor, height, root, issued_at])
proof_bytes = C([height, issued_at, siblings, [[i, sig_i], [j, sig_j], [k, sig_k]]])
```

三个十六进制前缀各为一个字节，空子树逐层取 `node(empty, empty)`。`siblings` 是一个 8,192 字节的字节串，由**叶到根**的 256 个兄弟摘要依次拼接，空兄弟也占 32 字节。`issued_at` 是状态最终确定时的 Unix 秒。三位验证者以纯 ML-DSA-65、空上下文各自签署同一 `head`。注册表可在状态不变时确定新高度以维持新鲜度。[RFC 9964 §5](https://www.rfc-editor.org/rfc/rfc9964#section-5)

## 3. 验证

1. 先按核心 §2.1、§4.1 验证目标邮箱、束有效期和自签名，选取独立配置中该域的根及束内唯一的 `pqmail-state/1`。按 CDDL 严格解码，拒绝多余字段、尾随数据或非规范编码。
2. 要求 `bundle.issued_at <= issued_at <= now` 且 `now - issued_at < 3600` 秒。从叶开始，第 `i` 个兄弟（`i=0..255`）对应 `slot` 从根计数的第 `255-i` 位（首位编号 0）。该位为 0 时取 `node(current, sibling)`，为 1 时取 `node(sibling, current)`。所得根与本地配置组成 `head`。
3. 要求 `0 <= i < j < k <= 3`，三份签名均须用对应的已固定公钥验过。按 `anchor` 读取**全域共享**的已接受检查点。高度或时间回退即拒绝；同高度的根和时间必须都相同。
4. 执行核心 §4.2 的邮箱固定规则，与最新缓存比较并原子保存全域检查点和该邮箱的绑定。并发收到较旧高度时可重新获取证明。失败保留原状态；空槽、过期证书及普通目录回答都不能证明当前有绑定。证书的时间只约束注册表状态，同一小时内新状态对首次查询者的可见性仍取决于分发。

## 4. 可复算向量

在仓库根目录运行以下命令，环境与核心向量相同。JSON 的 `trust_roots` 是四把独立配置的公钥及公开测试种子，`samples.*.bundle_cose_b64` 是可直接由 A 的目录返回的完整公钥束。`records` 足以重建每棵快照树，与 `slot_hex`、`root_hex`、`head_cbor_hex` 交叉核对。两个邮箱共享同一高度 40 的根；接受高度 42 后，即便查询另一个邮箱，也须拒绝旧高度。[Profile C 向量](../../tests/vectors/pqmail-v1/profile-c.vectors.json)

```sh
node scripts/gen-pqmail-vectors.mjs --profile-c /tmp/pqmail-c.json
cmp /tmp/pqmail-c.json tests/vectors/pqmail-v1/profile-c.vectors.json
node scripts/verify-pqmail-vectors.mjs --profile-c /tmp/pqmail-c.json
```
