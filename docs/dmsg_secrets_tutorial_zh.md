# dMsg 凭据、文件引用与开发工作流教程

本文面向开发者和高级用户，介绍如何在桌面应用与 CLI 中使用凭据引用、进程交付（`dmsg run`）、机密文件挂载、SSH / Git 签名代理、Agent 受控凭据使用（MCP `secret.use`）、秘密快照分享、健康检查与轮换，以及加密保险库备份。精确权限、限制与错误码见 [Secrets 合同](protocol/secrets_zh.md)。

初次体验时，建议先用非生产测试凭据走通本地流程，再迁入真实凭据。文中的 `<…>` 表示需要替换的实际 ID，请勿原样执行。

## 1. 准备环境

启动与 CLI 版本一致的桌面应用，登录并解锁当前账户。CLI 与桌面端默认共用同一个本地 daemon 与账户工作区；如从源码构建，请将下文的 `dmsg` 替换为新二进制的绝对路径。

```sh
command -v dmsg
dmsg --version
dmsg status --json
dmsg doctor
```

升级或重新构建二进制后，若后台 daemon 仍在运行旧版本，在确认没有在途操作后可执行 `dmsg restart` 并重新解锁。

桌面端的主要管理入口为 **保险库 → 凭据使用**，包含策略、机密文件、SSH 与 Git、健康与发现、秘密快照、导入快照与本设备活动。文件和字段引用可直接从 **文件** 与 **保险库** 详情复制，无需先建策略。

## 2. 在桌面查看 ID、复制引用

### 2.1 文件与固定版本

1. 在文件库选择一个文件。
2. 详情底部的 **文件 ID** 和 **当前版本 ID** 默认显示首尾各四位；悬停或键盘聚焦可查看完整值，点击带复制图标的 ID 始终复制完整 ID。
3. 点击 **复制文件版本引用**，取得当前版本的 `dmsg-file://` 引用。
4. 要引用历史版本，找到详情下方的 **版本** 列表。每一行都有缩短显示的 **版本 ID**、复制 ID 和 **复制文件版本引用** 按钮；复制结果仍是完整 ID 或完整引用。

```text
dmsg-file://<file_id>/<version_id>
```

注意：

- 这是当前已解锁账户内的 Files 引用，不是网站链接，不含解密密钥，也不授予读取权限。
- URI 不含账户 ID；daemon 在当前账户工作区内查找。执行审批仍绑定账户、设备和解锁会话，不会自动切换或搜索其他账户。
- 文件 ID 标识文件，版本 ID 标识固定内容版本，`SHA-256` 是内容摘要，三者不能互换。
- 复制时固定版本；以后文件更新，旧 URI 不会自动变成新版本。预览历史版本也不会改变详情底部明确标为“当前版本 ID”的引用。
- 云端版本也可复制引用，但实际用于进程交付或挂载前，需要将该版本恢复到本机。复制引用成功不代表内容已下载或获批。
- 回收站中可查看和复制 ID；应先恢复文件，再使用其引用。

### 2.2 保险库条目与字段

1. 在保险库选择条目。
2. 详情内容底部的 **保险库条目 ID** 默认显示首尾各四位，悬停或键盘聚焦可查看完整值，点击复制完整 ID。底部的 `revision` 是条目版本，不能当作条目 ID。
3. 在需要的字段下点击 **复制字段引用**。daemon 校验当前条目后返回规范 URI，界面将它复制到剪贴板。

```text
dmsg-secret://<account_id>/<item_id>/<field_id>
```

复制字段引用不显示或复制字段值，不触发“显示秘密”的操作，也不创建授权或策略。账户 ID 自动填入，无需手工拼接。

进程交付允许普通非 OTP 字段，包括隐藏字段与文本字段；GitHub 凭据策略另要求隐藏字段。OTP 种子、钱包条目和带 `dmsg-` 标签的托管条目不提供这种引用入口。回收站条目先恢复，未解决冲突先处理；冲突时按钮禁用。源状态在点击时变化，daemon 仍会拒绝无效请求。离开条目、锁定或源版本更新后到达的旧回复不会覆盖剪贴板。

字段引用没有固定 revision，申请使用时才固定当前条目版本。申请后条目有修改，旧计划失效，不能退回历史版本取值。

### 2.3 CLI 等价操作

桌面使用无需这些命令；脚本或排查时可使用：

```sh
dmsg files search "service.json" --json
dmsg files show <file_id> --json
dmsg files versions <file_id> --json
dmsg vault list --json
dmsg vault show <item_id> --json
dmsg secrets ref <item_id> <field_id>
```

`files show` 的 `file.id` 是文件 ID，`file.current` 是当前版本 ID；`files versions` 每项的 `id` 是版本 ID。`vault list` 每项的 `id` 是条目 ID，`vault show` 的 `item.fields[].id` 是字段 ID。不要加 `--reveal` 来获取引用。

安装了 `jq` 时，可直接生成当前文件版本引用：

```sh
dmsg files show <file_id> --json |
  jq -r '.file | "dmsg-file://\(.id)/\(.current)"'
```

## 3. 在 macOS 或 Linux 上使用 `dmsg run` 进行进程交付

### 3.1 环境变量注入

在保险库新建一个 API 凭据条目，给隐藏凭据字段填入测试值 `dmsg-test-only-v1`，然后点击字段旁的 **复制字段引用**。

在临时目录创建 `.env.refs` 并运行命令：

```sh
DMSG_TEST_DIR=$(mktemp -d /tmp/dmsg-secrets-manual.XXXXXX)
cd "$DMSG_TEST_DIR"
DMSG_TEST_REF='粘贴复制的 dmsg-secret:// 引用'
printf 'TEST_TOKEN=%s\n' "$DMSG_TEST_REF" > .env.refs

dmsg run --env-file .env.refs -- python3 -c \
  'import os; assert os.environ["TEST_TOKEN"] == "dmsg-test-only-v1"; print("PASS: env")'
```

CLI 等待审批期间子进程尚未启动。在桌面审批窗口核对程序路径、参数、工作目录与凭据来源，批准并完成设备要求的在场确认后，命令继续执行并输出 `PASS: env`，同时本设备活动页会留下交付记录。

`.env.refs` 只支持 `NAME=dmsg-secret://…`、空行与整行注释，不执行 shell 语法，请勿写入明文密码或 `$(command)`。单个文件上限为 64 KiB、最多 64 个环境变量。

### 3.2 临时文件管道

使用同一个测试字段，通过匿名管道向子进程传递凭据内容：

```sh
dmsg run --file "TEST_FILE=$DMSG_TEST_REF" -- python3 -c \
  'import os; b=open(os.environ["TEST_FILE"],"rb").read(); assert b == b"dmsg-test-only-v1"; print("PASS: file")'
```

也可以将来源替换为从文件库复制的 `dmsg-file://…` 版本引用，用于安全注入 JSON、PEM 证书或二进制配置文件。

`TEST_FILE` 是子进程继承的 `/dev/fd/N` 顺序管道路径，不落盘，读完即 EOF，不能重复打开。若程序需要随机寻址（`seek`）、多次重读或按固定磁盘路径访问，请使用下一节的**机密文件挂载**。单次最多交付 8 个文件，单个不超过 8 MiB。

> **安全提示**：子进程及其后代一旦获得环境变量或管道内容即可自行保留，dMsg 无法限制目标程序打印日志或向外发送数据，请只向可信命令交付最小必要凭据。

### 3.3 常见安全行为

| 场景 | 行为 |
| --- | --- |
| 拒绝审批 | 子进程不会启动 |
| 等待审批期间修改 `.env.refs` | 启动前复核发现文件已变更时拒绝执行 |
| 等待审批期间修改保险库凭据值 | 原请求失效，需重新发起申请 |
| 等待审批期间锁定 dMsg | 解锁后旧请求不会自动放行 |
| 获批程序非零退出或收到 Ctrl-C | CLI 返回子进程退出码，因信号终止时返回 128 加信号编号 |

## 4. 机密文件挂载：按普通路径按需审批读取

### 4.1 平台前置条件

- **macOS**：使用原生用户态 FSKit 模块（无需 macFUSE），需要系统支持当前 FSKit 卷接口并在系统设置中启用扩展。从源码自行编译并签名扩展的配置方法见 [原生 FSKit 构建与签名](../src/dmsg_desktop/native/fskit/README.md)。系统设置中若同时出现两项扩展，正常使用只需启用 **dMsg secret files**（另一项 `dMsg synthetic filesystem probe` 仅为开发自测探针）。若扩展缺失、未启用或签名不匹配，挂载会明确报错，不会回退为明文文件。
- **Linux**：使用原生用户态 FUSE（`fusermount3`），按实际打开的文件句柄授权。
- **Windows** 暂不支持原生机密文件挂载和 `dmsg run`。运行第 3、4 节的示例需要 macOS 或 Linux。

### 4.2 配置映射

在 **凭据使用 → 机密文件** 中：

1. 填写项目名称。
2. 添加 `.env` 映射：虚拟路径填 `.env`，来源选“仅含引用的环境”，按名称搜索保险库条目和字段，填写变量名并添加引用；也可粘贴已有 `.env.refs`。
3. 添加普通机密文件：例如 `service.json`，来源选“文件版本”，按名称搜索文件并选择固定版本。JSON、PEM、二进制内容不改写。
4. 如需从项目根目录读取，设置相应项目别名，例如 `.env`、`service.json`。
5. 点击“选择项目并预览”，选择空的测试项目目录，检查映射，再提交审批。
6. 批准保存配置后点击“启动”。配置批准不等于读取批准。

别名指向挂载中的文件，不覆盖已有 `.env` 或其他文件。将挂载目录与别名加入项目 Git、索引和备份排除规则；dMsg 不擅自修改这些配置。dotenv 生成拒绝引号、反斜线、美元符、换行和 NUL，不能转换的内容可作为原始 Files 文件交付。

### 4.3 按需读取与授权边界

在项目目录中按普通文件路径读取（例如先将 macOS 授权窗口设为 5 秒）：

```sh
python3 -c 'from pathlib import Path; b=Path(".env").read_bytes(); assert b"dmsg-test-only-v1" in b; print("PASS: mounted env")'
```

读取调用会阻塞等待桌面审批（最长约 30 秒）；批准后原调用立即拿到明文继续执行，拒绝、取消或超时均返回读取错误，不会返回空文件。

- **macOS 窗口语义**：一次授权覆盖指定文件、固定版本、当前用户 UID 与短时窗口（最长 60 秒）。窗口内同一用户的其他进程也可读取该文件；窗口到期后包括已有句柄在内的后续读取都需重新批准，持续读取不会自动续期。
- **Linux 句柄语义**：授权绑定到具体打开的文件句柄，新句柄按其自身范围审批。
- **主动撤销与自动失效**：随时可点击 **撤销读取** 使授权失效；来源条目变更时旧挂载立即拒读并停卷；锁定、退出或切换账户会自动撤销授权并尝试卸载，重新解锁后不会自动恢复挂载。挂载卷为只读，不支持 `mmap` 或覆盖写入已有明文文件；已经交付给进程内存的字节无法事后收回。

## 5. SSH 与 Git：私钥留在 dMsg

先在保险库生成一把专用 SSH 密钥：

```sh
dmsg vault add --type ssh --generate --title '工作流 SSH 密钥'
```

在 **凭据使用 → SSH 与 Git** 找到该密钥，启用 `git_sign` 并批准绑定。页面提供公钥、指纹和实际 socket。绑定只允许申请，每次签名仍需审批。页面可复制公钥、socket 及终端/Git 配置；“检查连接状态”只检查本机 daemon 与绑定，不签名或连接远端主机。

创建新的临时 Git 仓库，把对应公钥保存为 `key.pub`，不导出私钥。在该临时目录运行：

```sh
git init -q
printf 'dmsg-test@example.invalid %s\n' "$(cat key.pub)" > allowed_signers

SSH_AUTH_SOCK="$(dmsg secrets ssh socket)" \
git -c user.name='dMsg Test' \
    -c user.email=dmsg-test@example.invalid \
    -c gpg.format=ssh \
    -c user.signingkey=key.pub \
    commit --allow-empty -S -m 'dMsg signing test'

git -c gpg.ssh.allowedSignersFile=allowed_signers verify-commit HEAD
```

提交应等待审批，批准后成功，验签通过。拒绝签名或禁用绑定后，新的签名应失败。Git 审批核对协议摘要，不代表已经核对完整提交原文。

SSH 登录需另启用 `ssh_auth`，将测试公钥安装到自己的测试服务器，使用该 socket 连接。只支持 Ed25519 与有效、非转发的 session-bind；不支持加密私钥、Agent forwarding 或通用任意消息签名。签名交付不等于登录成功。

## 6. Agent 受控使用：GitHub issue

这一步会实际创建 issue。使用测试仓库以及仅授权该仓库所需 Issues 写权限的凭据。

在 **凭据使用 → 策略** 新建策略，选择隐藏凭据字段、GitHub owner/repo 和测试 Agent，核对配置审批。此批准只授予 `secret.use:<policy_id>` 的申请权限。

通过已配置的 MCP 客户端调用 `dmsg_secret_use_request`：

```json
{
  "policy_id": "<策略ID>",
  "operation": "issue.create",
  "arguments": {
    "title": "dMsg acceptance test",
    "body": "Synthetic acceptance test"
  },
  "idempotency_key": "secrets-manual-001",
  "reason": "验证一次审批对应一次创建"
}
```

先拒绝一次，确认没有创建；再用新幂等键申请并批准。审批应完整展示目标仓库、标题和正文。成功结果只有 issue 编号和 URL，MCP 不获得 token。

同键同输入返回原请求，同键不同输入冲突。禁用策略或撤销授权后，新申请失败。普通 `dmsg_vault_read` 仍遮罩隐藏字段；`vault.read/write` 不包含受控使用权限。

`lost` 表示可能已创建而结果不明。先人工核查 GitHub，标记已核查不会改变外部执行事实，也不会重发。不要把新幂等键当作自动恢复手段。

## 7. 链接与频道秘密快照

### 7.1 链接发送、领取和导入

在云账户中打开一个含两个测试字段、备注和小附件的保险库条目。桌面点 **分享**，移动端选 **分享秘密快照**。只勾选一个字段和一个附件，进入审批，核对接收方和所选内容后批准。有效期、领取次数和可选密码在链接设置里调整。

- 已填字段、备注和附件默认都未选。留空的模板字段不占选择行。
- 发布成功后，可在原条目的 **链接** 中查看领取次数、复制或撤销链接。桌面也可从 **保险库 → 秘密快照 → 链接** 查看所有能识别来源的保险库链接。移动端在 **已分享的快照 → 分享链接** 中查看。本机审批和频道投递记录仍在快照列表中。完整链接含访问材料，测试截图、日志和 issue 不记录链接。
- 默认一天有效、一个下载会话。如果同一链接既要测浏览器领取又要测客户端导入，提前设为至少两个会话，或使用不同测试链接。
- 网页会先显示领取方式。选择在浏览器打开并完成校验后，可以单独显示、隐藏或复制已填字段，也可以逐个保存附件。仅查看领取说明不消耗次数。
- 在 **导入快照** 粘贴链接，明确选择字段、备注、附件和目标 Files 文件夹，再批准导入。

导入生成新的 Vault/Files ID，不覆盖发送者条目。相同接收记录与选择重复导入返回原收据；不能把另一组选择冒充原导入。来源更新不会更新已交付副本。

附件继承目标 Files 文件夹已有的 Agent 授权。“仅本地”仅表示未备份，不表示已授权 Agent 无法读取。

撤销后用新的领取会话验证拒绝。已签发下载 URL、已开始传输和已经保存的副本不能即时收回。会话次数不是阅读次数，同一会话的块重试不应重复扣次数。

### 7.2 频道交付

在 **秘密快照** 选择“发送到频道”和测试频道，明确选择内容并批准。接收者在频道消息中点击 **导入秘密快照**，完整校验后选择导入；建议用第二个测试账户检验。

频道快照没有链接有效期、下载会话次数或收回副本的语义。能够读取对应纪元的成员，包括后续获得历史权限的人，可以保存副本。它不是共享保险库，也不自动同步来源更新。

准备后、执行前变更来源或频道成员/权限，旧计划应拒绝。发布响应不明时，用原任务“对账”，只查询原 operation ID；不能自动发送第二条消息。

## 8. 健康、扫描、引用索引和轮换

在 **健康与发现** 使用页内入口切换到检查结果、本机发现或轮换。结果按级别排序，可按名称筛选、显示已忽略项，并打开对应来源处理；完整 ID、版本及内部规则位于技术详情。忽略只针对当前版本，条目更新后需重新评估；读取失败、未完成与云端未知状态不能显示为安全。

选择专用测试目录扫描，在其中放置合成 `.env`：

```dotenv
TEST_API_TOKEN=synthetic-discovery-only
```

报告应只显示路径、变量名等元数据。明确选中候选并批准后导入，不修改或删除源文件。预览后改文件应拒绝旧导入；目录外符号链接不跟随；达到上限显示未完成，扫描期间锁定停止处理。

选择一个凭据字段，点击 **凭据引用**，查看本设备已保存的策略及 grants、挂载、SSH 绑定、选中该字段的快照和保留的进程记录。仅写了但从未观察过的 `.env.refs`、其他设备和已清除历史不在清单内；没有依赖不等于上游无人使用。

轮换界面根据当前凭据和已核查依赖开放下一步。只修改条目标题不能确认已更换凭据；依赖变化后需重新核查。轮换流程：

1. 在旧值仍存在时创建轮换任务。
2. 在上游创建新凭据并更新保险库中的值；合成测试可用 `dmsg-test-only-v2`。
3. 报告“已创建”，实际验证新值后报告“已测试”。
4. 点击 **查看依赖清单**，核对后报告“引用已检查”。确认绑定刚查看的清单摘要。
5. 处理完上游旧凭据后报告“上游已撤销”。dMsg 会再次检查依赖清单是否变化。

> **安全提示**：若第 4 步查看依赖清单后又调整了相关策略，第 5 步提交时 dMsg 会拒绝旧摘要，需刷新并重新核对清单；若再次更换凭据值，则需重新记录创建、测试与引用检查。上游创建、测试和撤销均由用户人工确认，dMsg 不会自动操作上游服务。

## 9. 保险库备份与密码导入

### 9.1 备份与恢复

在桌面、iOS 或 Android 的 **保险库 → 备份与恢复** 中选择 **导出加密备份**。勾选需要的当前条目及关联附件，设置**至少 12 个字符（按扩展字素簇计数）的独立口令**，批准后通过系统文件选择器保存 `.dmsgvault` 文件。缺少附件时可先从文件库取回，或明确选择仅备份条目。

在目标账户中选择 **从备份导入**，输入备份口令，核对来源、目标和所选记录。相同条目默认跳过，已改动或已删除的条目只有在选择另存副本后才会新增。手工保存的外部钱包助记词和私钥属于条目正文，dMsg 管理的钱包、账户和设备密钥不会打入备份包。备份口令无法找回，请妥善保存。详见 [`.dmsgvault` 文件格式](protocol/vault_backup.md)。

### 9.2 从 1Password 导入

在保险库导入入口选择 `.1pux` 导出文件并预览。预览阶段隐藏字段不会外露，Passkey、历史版本或不受支持的字段类型会逐项提示遗漏；仅导入明确勾选的附件。重复提交相同源文件、选择与目标会返回原收据；预览后替换源文件会被拒绝。导入不会自动删除源 `.1pux` 文件，附件将继承目标 Files 文件夹的 Agent 访问权限。

## 10. 开发者本地自检（可选）

如果从源码构建桌面端与 CLI，可在仓库根目录运行下列测试以检查本地凭据工作流：

```sh
cargo test -p dmsg_client -p dmsg_cli -p dmsg_agent
cargo clippy -p dmsg_client -p dmsg_cli -p dmsg_agent --all-targets -- -D warnings
pnpm --dir src/dmsg_desktop check
pnpm --dir src/dmsg_desktop test
```

使用本地隔离账户和合成 daemon 运行桌面 Electron 烟雾测试（不访问真实凭据、不创建真实 GitHub issue，也不修改系统剪贴板）：

```sh
cd src/dmsg_desktop
pnpm build
node scripts/references-smoke.mjs
node scripts/secrets-smoke.mjs
```

如需单独验证不确定网络结果不重放与前端分享页构建，可在仓库根目录执行：

```sh
cargo test -p dmsg_client --lib uncertain_post_is_lost_and_is_never_replayed
cargo test -p dmsg_client --lib lost_publication_response_queries_original_id_without_create_replay
cargo test -p dmsg_client --lib storage_faults_before_dispatch_and_after_success_never_resend
pnpm --dir packages/dmsg-sdk build && pnpm --dir src/dmsg_frontend check && pnpm --dir src/dmsg_frontend build
```

> 硬件密钥测试需要处于已解锁状态的 macOS 登录会话（锁屏会导致 Secure Enclave 返回 `OSStatus -25308`）；原生 FSKit / FUSE 集成测试标记为 `#[ignore]`，需在对应平台配置好系统扩展后再按需运行。
