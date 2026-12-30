# EMA — Your personal agent, by email.

**一台主机，一个邮箱。你的个人 Agent。**

给电脑上的 Agent 一个自己的邮箱，你就可以像给一个人写信一样把工作交给它。发邮件、等回信、接着聊。不用打开另一个聊天应用，也不用守着电脑。

[官网](https://ema.minapp.xin/) · [下载安装](https://github.com/tans/ema/releases/latest) · [详细使用指南](docs/USER_GUIDE.md)

## 你的电脑，就是你的 Agent

![一封邮件的旅程：你或 Dot 从 Gmail 发信给 QQ 邮箱，EMA 在主机上调用 Codex 或 Pi，结果沿邮件回到你](www/assets/mail-journey.svg)

EMA 把你的 Mac 或其他主机上已经安装的 Agent 接到邮箱里。电脑继续使用你的模型、账号、文件和权限。只要保持 EMA 运行，你就能从自己的常用邮箱随时发任务。

不需要另建服务器，不需要公网远程桌面。邮箱就是联络地址。

## 三步开始

1. **准备一台主机。** 安装 EMA 和至少一个本机可运行、已登录的 Agent。
2. **给它一个邮箱。** 配置任务邮箱（IMAP/SMTP），把你自己的发件地址加入允许名单，开启邮件任务。
3. **给它写信。** 在任何邮件客户端发给这个地址。EMA 会确认收件、安排执行、通过邮件回传结果。

例如，你的主机使用 `agent@example.com`，已经装好 Codex：

```text
收件人：agent@example.com
主题：codex 整理工作目录

帮我整理一下最近在做的项目，
列出需要我处理的事情。不要修改文件。
```

邮件主题开头的 `codex` 是这台主机上的执行 Agent；也可以换成已配置的 `pi`、`cc` 等。**直接回复原邮件，就能继续同一个会话。** 这些地址仅为示例。

## 不必一直盯着它

- **受理**：收到任务时，EMA 会回信确认。
- **进度**：长任务低频更新；不把每次工具调用变成邮件。
- **结果**：完成、失败或中断时返回实际状态。
- **主动查询**：发邮件，主题写 `EMA Tasks` 查看任务列表，或 `EMA Task 12` 看单项状态与时间线（开发版）。

## 有多少台主机，就有多少个 Agent 邮箱

你只需要自己的一个常用邮箱，就能联系多台主机：

| 你的通讯录 | 主机 |
| --- | --- |
| `mac-agent@example.com` | 家里的 Mac |
| `work-agent@example.com` | 工作电脑 |
| `server-agent@example.com` | 常开的执行主机 |

一封邮件发给一个明确地址，一台主机负责执行。当前请为每台 EMA 配置**独立任务收件箱**；多个别名若实际汇入同一收件箱，尚不能只靠别名保证任务隔离，不要同时运行未隔离的多个实例。

## 支持的 Agent

Codex · Pi · Claude Code · OpenCode · Gemini CLI · OMP · Hermes 等。以本机安装、认证、邮件适配器和原生权限为准，不替你重新实现模型。

## 进阶使用

- [安装与邮箱配置](docs/INSTALL.zh-CN.md)
- [完整使用指南](docs/USER_GUIDE.md)：工作目录、默认工作空间与 `AGENTS.md` / `MEMORY.md`、设备报到、任务编号、进度、任务工作台
- [邮件协议](docs/MAIL_FORMAT.md) · [本机只读 CLI](skills/ema-cli/SKILL.md)
- [Agent Hooks](docs/AGENT_HOOKS.md) · [发布流程](docs/RELEASING.md)

**当前为开源 Alpha。** 主机必须开机并保持 EMA 运行；任务使用本机 Agent 的原有权限。仅允许可信发件人，邮件白名单不是强身份认证。主分支开发功能并不一定包含在最新安装包中，请以 [Release](https://github.com/tans/ema/releases/latest) 为准。

欢迎 [反馈问题](https://github.com/tans/ema/issues)。
