# PQMail Profile B · 有见证的邮箱密钥日志

可选规范 `pqmail-kt/1`，工作草案。收件方可验证某邮箱当前公布的公钥束出现在该邮箱日志的最后一项，并确认日志延续了此前保存的历史。证明装入公钥束的 `unprotected[-65540]`，条目为 `{1: "pqmail-kt/1", 2: proof_bytes}`。[核心规范 §4](pqmail-v1_zh.md#4-公钥发现) · [证明 CDDL](pqmail-profile-b-v1.cddl)

## 1. 信任根

验证方通过独立可信配置，为一个确切的小写 ASCII 域固定两把不同的原始 ML-DSA-65 公钥，顺序为日志运营方、独立见证人，每把 1,952 字节。配置者负责核实域的发布授权和双方的独立运营。公钥变更须经相同的带外授权。束、下载响应和 `verifier_hint` 均不得改变配置。

下文 `C` 表示核心规范 §2.4 的确定性 CBOR，`H` 表示 SHA-256，字符串常量为 CBOR 文本，`0x00`、`0x01` 各为一个字节。所有签名均为纯 ML-DSA-65，空上下文，直接签指定字节。域与 `lookup_local` 由核心 §2.1 从目标邮箱得到；仅 ASCII 大小写不同的拼写共享日志。叶中保留已发布的确切 `bundle.address`。[RFC 9964 §5](https://www.rfc-editor.org/rfc/rfc9964#section-5)

```text
anchor = H(C(["pqmail/b/anchor/1", domain, log_public_key, witness_public_key]))
entry  = C([bundle.address, H(bundle_payload_bytes)])
leaf   = H(0x00 || entry)
node(left, right) = H(0x01 || left || right)
```

## 2. 发布与证明

每个 `(anchor, lookup_local)` 有一棵追加日志树。运营方认证发布者、验证束自签名，为每次获准的更高版本追加一条记录；撤销整项绑定时追加 `C([bundle.address])` 作为叶输入。见证人持久保存各邮箱的检查点，只对已核对追加历史的当前树头签名。两方均须按可信时钟签发，仅可为仍是当前状态的树头更新时间。公开可审计性依赖见证人或监视者实际保存、比较检查点；运营方的入驻授权仍是邮箱所有权的信任边界。

按 RFC 9162 §2.1 在最大且严格小于树长的 2 的幂处分割。包含路径和一致性路径分别使用 §2.1.3 和 §2.1.4 的 SHA-256 算法与原顺序。这里固定的是 PQMail 邮箱日志的线格式；不使用 CT 或 IETF KEYTRANS 消息编码。[RFC 9162 §2.1](https://www.rfc-editor.org/rfc/rfc9162#section-2.1)

```text
head = C(["pqmail/b/head/1", anchor, lookup_local, size, root, issued_at])
proof_bytes = C([size, issued_at, inclusion, consistency, log_sig, witness_sig])
```

`issued_at` 为 Unix 秒。`inclusion` 仅证明零基索引 `size-1`。客户端在 A 的同源目录 URL 后附 `?pqmail-b-from=N` 获取相对本地检查点的证明，`N` 为无前导零的十进制树长，首次为 `0`。若 `N > size`，服务端须返回失败。成功响应仍为完整公钥束，缓存须区分查询串。带内证明缺少所需路径时可按本地树长重新获取。

## 3. 验证

1. 按核心 §2.1、§4.1 验证目标地址、束有效期与自签名。只取固定域下唯一的 `pqmail-kt/1` 条目。按 CDDL 严格解码其字节，包括路径元素长度、定长数组与无尾随数据。
2. 要求 `bundle.issued_at <= issued_at <= now` 且 `now - issued_at < 3600` 秒。从上述叶出发，按收到的顺序对每个兄弟计算 `node(sibling, current)`。路径项数必须等于 `size-1` 的二进制 1 的个数。所得根与本地配置组成 `head`，两把公钥各自的签名都必须通过。
3. 首次接受时一致性路径须为空。有缓存时按 `(anchor, lookup_local)` 读取旧 `(size, root, issued_at)`。树长或时间减小即拒绝。树长相等时，根须相同且一致性路径为空；树长增大时，须用旧大小、旧根、新大小、新根完整验证 RFC 9162 §2.1.4.2 一致性路径。
4. 执行核心 §4.2 的邮箱固定规则；与并发更新后的最新缓存比较，全部通过才一起保存新检查点及束。任一步失败均不得提升等级、覆盖缓存或回退首次信任。检查点证明该时刻的目录绑定；新鲜度窗口内仍可能收到稍早的状态。撤销叶或历史叶不能作为当前束使用。

## 4. 可复算向量

在仓库根目录运行以下命令，环境与核心向量相同。JSON 的 `trust_roots` 是独立配置输入，`samples.*.bundle_cose_b64` 是携带证明的完整公钥束；`root_hex`、`head_cbor_hex` 是预期结果。树长 3 的首次查找与 3→5 的更新覆盖非完整二叉树。负例还保留了一条对历史叶有效的 RFC 9162 包含路径，PQMail 必须拒绝它。[Profile B 向量](../../tests/vectors/pqmail-v1/profile-b.vectors.json)

```sh
node scripts/gen-pqmail-vectors.mjs --profile-b /tmp/pqmail-b.json
cmp /tmp/pqmail-b.json tests/vectors/pqmail-v1/profile-b.vectors.json
node scripts/verify-pqmail-vectors.mjs --profile-b /tmp/pqmail-b.json
```
