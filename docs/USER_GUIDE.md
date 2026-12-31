# EMA 使用与技术指南

一台主机，一个任务邮箱。下面是安装、邮件协议、设备、工作目录、记忆以及进阶操作的完整参考。

[下载安装](https://github.com/tans/ema/releases/latest) · [中文安装指南](INSTALL.zh-CN.md) · [反馈问题](https://github.com/tans/ema/issues)

## 1. EMA 是怎么工作的？

```mermaid
flowchart LR
    U["你 / AI 助手的邮箱"] -->|"发送任务邮件"| E["电脑上的 EMA"]
    E -->|"调用本机 CLI"| A["Codex / Claude Code / 其他 Agent"]
    A -->|"执行结果"| E
    E -->|"邮件回复"| U
```

EMA 是邮件网关，不是另一个 Agent，也不是远程桌面。模型、账户、项目上下文和权限仍由电脑上已经安装的 Agent 管理。

## 2. 三分钟开始使用

1. 在 [Releases](https://github.com/tans/ema/releases) 下载适合电脑的安装包，先安装并登录一个支持的 Agent（例如 Codex）。
2. 打开 EMA，在 **设置 → 邮箱** 配置一个供这台电脑接收任务的邮箱。QQ 邮箱使用 IMAP/SMTP 授权码；其他邮箱按其提供的 IMAP/SMTP 地址和应用密码配置。点击「测试连接」确认收件正常。
3. 在 **设置 → 允许发信的邮箱** 添加你用来发送任务的邮箱。
4. 保存，在 **设置 → Agent** 打开「接收邮件任务」，保持 EMA 运行。关闭设置窗口不会退出托盘程序。

> 推荐每台电脑使用独立的任务邮箱；你可以用同一个常用 Gmail 向多台电脑派任务。不要填写 QQ 登录密码，也不要把邮箱授权码发给 Agent。

### 示例：发第一条邮件

| 字段 | 内容 |
| --- | --- |
| 收件人 | 这台电脑的 EMA 任务邮箱 |
| 主题 | `codex 盘点常用项目` |
| 正文 | 只读整理本机常用项目及其用途，不修改文件。 |

EMA 收到后会回一封确认邮件，再调用本机 Codex。执行完成会发送结果。**直接回复同一邮件线程即可继续原 Agent 会话**，不用重新发起任务。

EMA 默认约每 30 秒检查邮箱；首次连接只处理之后收到的新邮件，不会执行过去的旧邮件。任务要通过本机 Agent 的权限检查；普通任务不需要指定工作目录。

### 明确指定工作目录（可选）

新任务推荐用首行指定绝对路径，避免同名项目被误匹配。可以使用英文 `EMA-Cwd:`（大小写不敏感）或中文 `工作目录：`（中英文冒号均可）。

```text
Subject: codex 检查项目

工作目录：/Users/yourname/code/ema
只读检查当前项目的 README。
```

如果同时有设备定向，第一行必须是 `EMA-Device: <设备ID>`，然后才是工作目录字段。字段只从新邮件正文开头解析，不扫描引用/转发内容；不会传给 Agent。路径必须为运行 EMA 那台机器上的绝对目录，且位于已配置项目或常用代码发现根目录的项目范围内（解析符号链接后再校验）。无效、不存在、越界或重复字段会明确返回错误，不会退回关键词匹配。
已启动会话不能显式切换到另一个目录；新目录请另发新任务。等待补充目录的任务仍可用该字段继续。未指定目录时，唯一匹配的项目仍在该目录执行；多个匹配才询问。没有明确匹配的普通任务直接在默认工作空间运行，不会因为正文出现“项目”或“仓库”而卡住。默认工作空间由 EMA 自动维护。

### 默认工作空间与本地记忆

无需填写工作目录的普通任务使用 EMA 数据目录下的 `workspace/<发件人作用域>/`（作用域按收件邮箱与授权发件人稳定生成）。同一人从 Codex、Pi 等不同 Agent 发起的新任务复用这一目录；不同发件人默认不会被路由到彼此的空间。任务详情和结果邮件显示实际运行路径。第一次使用自动创建：

- `AGENTS.md`：任务行为约定，人可以直接编辑。
- `MEMORY.md`：长期、经确认的项目路径、偏好和决定。只有用户明确要求记住的非敏感信息才写入；不自动复制邮件、日志或密钥。

两个文件存在时绝不覆盖。默认工作空间的任务在每轮执行前提示 Agent 读取它们，仍由原生 Agent 权限决定是否能够读写。明确指定项目的任务沿用项目自身上下文；已有会话保持原目录。这个工作空间不是权限沙箱，也不会上传或同步记忆文件；仅授权可信的任务邮箱。

## 3. 让馒头或其他 AI 助手发现这台电脑

v0.2.1 新增可选设备报到，无需额外服务器。

1. 把 AI 助手使用的发信邮箱添加到本机 EMA 的允许发信名单。
2. 在 **设置 → 允许发信的邮箱 → 设备报到（可选）** 填写电脑名称，例如 `实验室 Mac`，选择已经允许的报到收件邮箱，并保存。
3. EMA 启动且成功轮询任务邮箱后，会发送一封主题为 `EMA Device Online v1` 的报到邮件，带设备 ID、任务邮箱、可检测的 Agent 及邮件前缀。
4. 首次收到报到时，由你核对 EMA 设置中的本机设备 ID 和任务邮箱，再告诉 AI 助手认可这台设备。报到不是授权凭证；它只说明 EMA 最近能联通邮箱。

例如：

```text
Device name: 实验室 Mac
Device ID: <本机 EMA 显示的 ID>
Task mailbox: <这台电脑的任务邮箱>
Agent: codex
```

**检查设备是否响应：** 向设备任务邮箱发送主题 `EMA Status <设备ID>`。这只返回设备状态，不会启动 Agent。

**定向派任务：** 邮件主题仍用 Agent 前缀，正文第一行可带设备 ID。

```text
Subject: codex 检查项目

EMA-Device: <设备ID>
只读检查项目，回复发现的问题。
```

如果 ID 错误，这台电脑不会执行。标记正确时 EMA 会移除该行，再交给 Agent。旧邮件无需改写。多个设备仍建议分别使用独立任务邮箱，统一向你的常用邮箱报到。

设备报到默认关闭；清空报到收件邮箱或暂停收件即可停止这项功能。不上传本机文件路径、邮箱密码、会话记录或公网 IP。最近报到不等于持续在线；Agent 被检测到也不意味着已经登录或获得权限。

## 4. 可调用的 Agent

发送普通任务用主题开头的前缀（设置中可修改，不区分后面任务描述）。收到结果后可在原邮件线程继续。

| Agent | 默认前缀 | 邮件新任务 |
| --- | --- | --- |
| Codex | `codex` | 支持 |
| Claude Code | `cc` | 支持 |
| Gemini CLI | `gemini` | 支持 |
| OpenCode | `opencode` | 支持 |
| Pi | `pi` | 支持 |
| OMP | `omp` | 支持 |
| Hermes | `hermes` | 支持 |
| Alma | 可配置 | 需要本机 Alma 已运行 |

其他已识别前缀（ZCode、Kimi、DSH、OpenClaw）不意味着已经有邮件执行适配；EMA 会明确返回原因而不是替换成其他 Agent。安装于电脑、本机登录、实际工作目录和权限是独立条件。

本地 Agent 的完成报告是另一条功能：已有的 Hook 可以将会话简短结果发送到 已配置的 EMA 邮箱。具体支持、隐私说明和安装边界见 [Agent Hooks](AGENT_HOOKS.md)。

## 5. 本机 CLI
 
EMA 桌面端运行时，同一安装包内的 `ema` 命令可让其他本机 Agent 查询工作台，既不发送邮件，也不会开启新的 Agent 或 EMA 实例。macOS 可直接使用 `/Applications/EMA.app/Contents/MacOS/ema`（如安装在其他位置请调整）；Windows 使用安装目录内的 `ema.exe`；Linux 使用包内 `ema`。开发时 `cargo build -p ema-desktop --bin ema`，然后使用 `target/debug/ema`。先启动桌面端；可自愿加入 PATH。

```sh
ema --version
ema status --json
ema agents list --json
ema tasks list --state active --json
ema tasks list --search S2 --json
ema tasks show T12 --json
ema tasks wait T12 --timeout 120 --json
```

`--output json` 等同于 `--json`，任务号与工作台和邮件一致；`wait` 只等待、不重试。`ema status T12 --json` 可查询单次状态；`ema tasks cancel T12 --json` 请求中断本机当前邮箱的 T12，随后用 `show` 确认终态。任务参数仍接受 `12` 和 `"#12"`，列表的 `--search S2` 可查会话。跨设备仍使用邮件。参见 [CLI Skill](../skills/ema-cli/SKILL.md)。

## 6. 常见问题

- **没有回信？** 确认电脑未关机、EMA 在托盘运行、接收邮件任务开关已启用、发件地址在允许名单，检查邮件历史、IMAP/SMTP 和本机 CLI 登录。SMTP 接受不代表最终送达。
- **想让它继续刚才的工作？** 直接回复 EMA 的原任务结果邮件；别重新创建线程。
- **不知道项目在哪？** 在任务里说明项目、使用已配置别名，或回复 EMA 的项目位置询问。普通请求直接使用默认工作空间；需要修改具体项目时建议明确项目或目录。
- **一个邮箱能连接多台电脑？** 建议不要共用任务收件邮箱；报到收件邮箱可以共用。给每台设备一个独立任务地址，定向任务附上设备 ID。
- **安装包提示安全警告？** Mac 使用 ad-hoc 签名而不是 Apple 公证；从 GitHub Release 获取并核对 SHA256SUMS。自 0.2.5 起补丁版本发布 Apple Silicon Mac 和 Windows x64；以实际 Release 资产为准。

## 7. 安全与开发

现有发件人白名单不是加密邮件身份认证，设备 ID 也不是密码。只给受信任的专用邮箱和低风险项目使用；不要绕过本机 Agent 的权限、确认或沙箱。暂停接收会停止新邮件任务，但不等于撤销已执行的操作。邮箱凭据保存在本机 `~/.ema/secrets.json`（macOS/Linux 新文件权限 0600），不是系统钥匙串；Hook 报告本身可能包含敏感的会话内容。详见 [邮件协议](MAIL_FORMAT.md) 和 [Agent Hooks](AGENT_HOOKS.md)。

开发需要 Rust、Node.js 20+ 和 Tauri 2 系统依赖：

```sh
npm ci
npm run tauri dev
npm test
cargo test -p ema-core --lib
```

- Rust + SQLite：邮箱队列、任务、会话、设备 ID、结果回传
- Tauri + React：邮件历史与本机设置
- [发布与签名流程](RELEASING.md) · [人工验收说明](REAL_MAIL_QA.md) · [第三方许可](THIRD_PARTY_NOTICES.md)

### 邮件任务进度

EMA 在实际开始任务后，默认于第 5、20、60 分钟发出简短进度通知；之后每小时最多一封。所有执行适配器共用这一节奏。任务提前结束、失败或达到原适配器超时限制，就只发最终结果，不继续发进度；不要把进度邮件当作 Agent 仍有工具活动的证明。EMA 退出导致任务中断时，下次启动且原邮箱可用会补发一次中断回执，不自动重跑；暂停或 SMTP 沟通不畅时可能无法及时送达，仅保留最新的未发送进度。


### 用邮件查询本机任务

邮件主题写 `EMA Tasks` 查看进行中、排队及最近任务；`EMA Task T12` 或 `EMA Status T12` 查看单次状态，`EMA Session S2` 查看该会话的最近任务；`EMA Tasks History` 查看历史，下一页使用 `EMA Tasks History before T12`。任务参数也接受原有的 `#12` 和 `12`。查询无需 Agent 或模型，不会排在长任务后面，也不修改任务状态。单项查询会显示完整时间线（UTC）：邮件 Date（估计）、本机归档、受理/入队、受理回执 SMTP 接受、执行开始/结束、结果回执入队与 SMTP 接受，以及各阶段耗时。旧记录或尚未发生的时间显示 `-`，SMTP 接受并不代表收件邮箱实际收到。

默认只能查询自己发送的任务。如需明确授权某位设备管理员查看该设备邮箱中的所有任务，可在本机配置的 `task_query_admins` 邮箱数组中加入已获授权的发件人；该名单默认空且必须是 allowlist 的子集。查询回执在发送前再次验证当前邮箱及权限。旧的 `EMA Status <设备 UUID>` 查询仍然有效。共用收件邮箱的多台电脑须使用现有 `EMA-Device: <设备 ID>` 目标标记。


### 桌面任务工作台

EMA 默认按会话分组，组标题显示 S 编号和最新一次任务的状态。展开会话可查看历次 T 任务，状态筛选和编号搜索可定位相应记录。点击 T 任务可查看执行结果、耗时、受理、进度、结果回执及投递状态。直接回复原邮件续接时，会话编号保持不变，本次指令使用新的 T 编号。新邮件会话使用新的 S 编号。

S 和 T 各自从 1 递增，作用域是本机 EMA 数据库及当前收件邮箱。不同收件邮箱或设备可以有相同的 S/T 编号。T12 与原任务 #12 指向同一执行记录。S 供展示和查找，中断使用 T 或原任务号。重启、升级和归档保留已分配编号。首次升级会在数据库旁创建 `ema.before-session-numbers-*.sqlite3` 快照，按既有会话映射补 S 编号。邮箱归属无法证明的历史只保留在桌面旧记录中。

「邮件日志」可查看旧邮件。设备报到、查询回信和中断命令不创建执行任务。

## Per-Agent execution concurrency

Settings → Agent lists each Agent, subject prefix, and concurrency. Each Agent defaults to three concurrent tasks and can be configured to a positive integer; there is no separate device-wide concurrency cap. Different sessions may run in parallel; queued turns within the same session run in order, and lowering a limit does not cancel running tasks. The mail acceptance acknowledgment must still be sent before an email task becomes eligible for execution. Parallel tasks may touch the same project: avoid concurrent writes to the same files and keep Agent-native permission controls in effect.

## 运行中插话

- 任务详情会为已就绪的原生回合显示「插话」，按钮上标出目标 S/T。「结束后继续」仍提交普通续接，按会话顺序排队为新 T。「中断任务」用于停止当前任务。
- 也可新建主题为 `EMA Steer T12` 的纯文本邮件，正文先写 `EMA-Device: <设备ID>`，下一行写更正内容。使用原任务的授权发件邮箱。回执和原任务时间线会显示接收、Agent 接受和进入回合的各个状态。
- 原任务已结束或当前 Agent 无法插话时，可主动选择「结束后继续」。目前已验证的原生 CLI 是 Codex 0.180.0，Pi RPC 仍待真实模型验收。

## 中断任务

- 任务详情点击「中断任务」，确认后仅中断此任务；历史保留。排队和待补充任务直接停止，运行中的本机 Agent 收到中断请求后停止本次 CLI 执行，再记录为已中断，释放并发槽。同会话其他任务不受影响。
- 邮件主题：`EMA Cancel T12`，正文第一行：`EMA-Device: <设备ID>`（必填，防止共用邮箱的其他设备也中断 T12）。仅任务的原授权发件人可中断，查询管理员权限不授予中断权。
- 本机 CLI：`ema tasks cancel T12 --json`。`requested` 表示已请求，尚未确认终态；`interrupted` 表示未执行的任务已中断；`terminal` 表示已经结束，不改变结果。
- 已执行的文件写入、网络操作等不会撤销；Agent 自己启动的独立进程可能继续运行。Alma 等由外部服务继续执行的运行中会话不能声称已安全中断，需直接在原 Agent 停止。
