# EMA Agent Hook and CLI compatibility (v0.1.9)

EMA has **two independent flows**:

- **Email → Agent:** an allowlisted sender sends a message whose subject starts with an exact, user-editable prefix. The CLI is resolved at execution time. If a binary or adapter is missing, EMA replies in the same email thread. The incoming gateway can be disabled separately from local reports.
- **Local Agent → Email:** while EMA runs with a configured mailbox, it reconciles supported hooks on startup and periodically, and sends short result/status reports from the configured mailbox to itself. No Hook switch, separate SMTP password or second email recipient. It does not require the session to have been launched by EMA.

## Supported integrations

| Prefix | Email-driven CLI execution | Automatic external-session Hook | Notes |
| --- | --- | --- | --- |
| codex | Yes | Yes, official `Stop` on verified versions; legacy `notify` otherwise | Stop coexists with non-EMA notify; see the version and trust details below |
| cc | Yes, Claude Code | Yes, `Stop` | Non-interactive JSON; native Agent permissions |
| gemini | Yes | Yes, `AfterAgent` | Non-interactive JSON; native Agent permissions |
| opencode | Yes | Yes, `session.idle` | Plugin loaded on next session |
| pi | Yes | Yes, `agent_settled` | Global extension |
| omp | Yes | Yes, `agent_end` | User-level observer |
| kimi | No execution adapter; error receipt | Yes, `Stop` / `StopFailure` | Config format/version dependent |
| zcode | No execution adapter; error receipt | Yes, `Stop` | Preserves explicitly disabled hook policy |
| hermes | No execution adapter; error receipt | Yes, `on_session_end` | User-scoped Hermes plugin, summary is status-only |
| openclaw | No execution adapter; error receipt | Yes, `agent_end` | Native plugin, conversation access needed for last reply |
| alma | Yes; no default subject prefix | Yes, `chat.message.didReceive` | Main reply only; live config reload |
| dsh | No execution adapter; error receipt | Conditional, `turn/end` | Uses an **already-installed** `dsh-hooks` profile plugin |

Email execution adapters exist for Codex, Claude Code, Gemini, OpenCode, Pi, OMP and Alma. Alma continues native threads and can create a new thread when an Alma prefix is configured. Remaining prefixes produce a threaded adapter-unavailable error; they are **not executed through Codex**. Each adapter leaves permissions to native Agent defaults/user configuration or the original session. Headless authorization failures are returned without automatic approval.

All installed hooks are **best effort**. An Agent may require an application/profile restart to load changes, and an upstream install can have different event payloads from the documented version. CI compilation does not replace testing each installed Agent on a real workstation.

## What automatic registration changes

EMA writes only its own managed file(s) and does not overwrite a file lacking the `EMA-MANAGED-HOOK` marker. When an existing JSON/TOML/YAML config is edited, it first creates an `*.ema-before-hook.bak` backup. Existing unrelated hook entries remain present. Unparseable configs, explicit user disable states, incompatible schemas and conflicting exclusive notifier rules are skipped and logged, not silently repaired.

- **Hermes:** installs `~/.hermes/plugins/ema-report/plugin.yaml` and `__init__.py`, adds the plugin to `plugins.enabled` in `~/.hermes/config.yaml` unless explicitly disabled. The metadata-only lifecycle event `on_session_end` includes success/failure state but does **not** provide the final reply text. Hermes may need restart after a plugin change.
- **OpenClaw:** installs the local `~/.openclaw/extensions/ema-report` native plugin and adds an enabled `plugins.entries.ema-report` entry. OpenClaw's documented `agent_end` permission requires `hooks.allowConversationAccess: true`; the plugin sends the latest available user question and final assistant text, but its host-level grant can technically access conversation content. EMA does not override an explicit deny, disabled plugin, or restrictive allowlist. Review this privacy behavior before running EMA against sensitive OpenClaw sessions.
- **DSH:** if an existing `~/.dsh/profiles/<profile>/cordis.patch.yml` already contains the `dsh-hooks` plugin, EMA appends a `turn/end` rule invoking its local script, using the plugin's `DSH_HOOK_*` environment variables. **EMA never installs the third-party `dsh-hooks` package automatically**; profiles without it are skipped. Restart/reload the affected DSH profile to take effect.

Reports follow EMA's language setting and the shared [mail format v1](MAIL_FORMAT.md). Subjects use `[EMA][AGENT][state] project · title`, falling back from native session title to the current instruction. Bodies contain a summary, status, Agent/project, instruction (2,000 characters), up to two recent conversation excerpts (1,000 each), final response (12,000), next step and session tracking. Missing responses and truncation are explicit. A round ending does not certify the user's goal is achieved. Reply instructions appear only when the native session ID exists and the adapter supports resumption. SQLite dedup, SMTP retry and EMA-started Codex duplicate suppression remain in use.

Codex titles come from its local session index; recent context is read only when the native session and turn can be matched. Claude Code may read its matching local transcript for the user question. Pi and OpenCode use their native session interfaces. These lookups collect only user or assistant text excerpts, and do not send reasoning, tool output or complete transcripts. Agent sessions that cannot supply or reliably match this information are marked unavailable.

## Alma registration and lifecycle

Alma uses `~/.config/alma/hooks.json`. EMA appends one command to
`hooks["chat.message.didReceive"]` with matcher `.*`, `timeout: 3000` (milliseconds)
and `enabled: true`. The command is an absolute, shell-quoted `hooks/emit.sh alma`
path under EMA's data directory, so Alma's working directory does not matter.
The command receives `{hook,input,matcher}` JSON on stdin, including EOF without a
newline. It emits no stdout and performs no network or SMTP operations.

Only the main reply event is registered. Subagent completion is not registered.
`input.threadId` identifies the session; `input.message.id` identifies a reply for
stable deduplication, even if usage or JSON serialization changes. Result text
comes from `input.response.content` (string or text parts), with assistant
`input.message.parts` as a fallback. EMA also looks up the matching thread title,
user question and up to two preceding user/assistant messages through the reply's
own parent chain in Alma's local database. Reasoning, tool parts and usage are not
included; the report uses the excerpt limits above.
Missing thread/message IDs and other event types are discarded. When no explicit
`input.cwd` is supplied, the project is reported as `unknown`; EMA never uses the
hook process's arbitrary current directory as the project.

Alma currently emits this completion event through its usage-dependent success
path. Replies without usage, cancelled runs and failed runs are **not guaranteed
to emit a hook**. EMA cannot report an event that Alma does not deliver. File
changes reload automatically; no Alma restart or `alma hooks` CLI is needed.

The gateway reconciles registration through the existing startup/minute loop.
For explicit management without starting mail workers:

```sh
cargo build -p ema-core --release --bin ema-alma-hook
./target/release/ema-alma-hook install
./target/release/ema-alma-hook status
./target/release/ema-alma-hook uninstall
# An alternate absolute EMA data directory may be supplied as the second argument.
```

On macOS the default data directory is
`~/Library/Application Support/xin.ema.gateway`. `status` reports registration,
enabled state, executable availability and whether the collector heartbeat is
fresh. A registered hook only captures while EMA has a configured mailbox and
refreshes `hooks/active` (20-second freshness limit). Installation alone does not
start EMA or enable email. Existing disabled EMA entries remain disabled.
Uninstall removes only this data directory's Alma command, retains other hooks
and the shared shim, and writes `hooks/alma.disabled` so automatic reconciliation
does not reinstall it. Explicit `install` removes that marker. Non-empty configs
are backed up to `hooks.ema-before-hook.bak` before their first change; invalid
JSON or incompatible schemas are preserved and explicit installation returns an
error. The local Alma API can inspect the loaded configuration with
`GET http://localhost:23001/api/hooks`.

For SMTP-free verification, run `cargo test -p ema-core alma_`. The tests execute
the configured shell command from `/` with a newline-free Alma payload, using a
private disposable queue and SQLite database under this repo's `target/hook-tests`.
They run only the hook collector, never mail workers, and check that duplicate
replies yield one queued report and zero sent reports. Temporary files are removed
when each test finishes.

## Operational verification

Use a controlled, non-sensitive email account:

1. Start EMA with SMTP properly configured; check its log for Hook reconciliation warnings.
2. Start an independent CLI session and let it complete a short innocuous task. For Hermes, expect status-only; for other supported Agents, expect the result text when supplied by that Agent.
3. Check the **Local Agent reports** counters on EMA's status overview: captured / sent / pending are separate from incoming task counters.
4. Verify one message is delivered to the EMA mailbox, that its subject begins with `[EMA]`, and that no loop-created Agent tasks appear.
5. Repeat while inbound Email → Agent is disabled; reporting should still work.
6. If the Agent is missing, has its hooks disabled, requires permission approval, or has an incompatible config, verify EMA leaves its existing configuration intact.

### Security and privacy

Do **not** attach the full transcript, secrets, environment variables or file contents to a Hook email. A final reply may still accidentally include sensitive content. Any user running EMA and its automatic HookManager should understand that **local Agent results are sent to their email provider**. This Alpha has no cryptographic sender authentication on inbound email and should use controlled sender addresses and reviewed native Agent permissions. EMA does not override tool availability, sandbox/approval policy, or automatically approve an interactive authorization request.

Official references: [OpenClaw plugin hooks](https://docs.openclaw.ai/plugins/hooks), [Hermes plugin events](https://hermes-agent.nousresearch.com/docs/user-guide/features/hooks), [DSH Hooks](https://github.com/PeterBon/dsh-hooks).

# Codex lifecycle integration (0.169.1)

EMA completion hooks write only to a private local spool while EMA's collector heartbeat is active. SMTP credentials stay in EMA. No hook runs an agent task.

## Codex / ChatGPT research baseline

The inspected official tag is `rust-v0.169.1`, commit `c376cf7396eff83ce4c6ac61b9553df142e7a0be` in https://github.com/openai/codex . Local ChatGPT bundles `codex-cli 0.169.1`; PATH currently resolves to `0.168.0`. A desktop turn has not been exercised as part of this work.

Fixed-version sources:

- [configuration types](https://github.com/openai/codex/blob/rust-v0.169.1/codex-rs/config/src/hook_config.rs): `hooks.Stop` is an array of matcher groups, each containing a `hooks` array; `hooks.state` stores per-handler approval.
- [handler schema](https://github.com/openai/codex/blob/rust-v0.169.1/codex-rs/protocol/src/hooks.rs): command handlers use `type`, `command`, `timeout` (seconds), `async`, `statusMessage`.
- [discovery and trust](https://github.com/openai/codex/blob/rust-v0.169.1/codex-rs/hooks/src/engine/discovery.rs): layered config and adjacent `hooks.json` are both loaded, subject to policy; user handlers need an exact normalized declaration hash in `hooks.state`. Disabled entries and policy restrictions must be respected.
- [feature defaults](https://github.com/openai/codex/blob/rust-v0.169.1/codex-rs/features/src/lib.rs): `hooks` is stable and enabled by default.
- [Stop request](https://github.com/openai/codex/blob/rust-v0.169.1/codex-rs/hooks/src/events/stop.rs): JSON contains `hook_event_name: Stop`, `session_id`, `turn_id`, `cwd`, nullable `transcript_path`, `model`, `permission_mode`, `stop_hook_active`, nullable `last_assistant_message`.
- [command runner](https://github.com/openai/codex/blob/rust-v0.169.1/codex-rs/hooks/src/engine/command_runner.rs): serialized JSON is written to stdin. Legacy notify instead appends a single JSON argv argument.
- [core turn lifecycle](https://github.com/openai/codex/blob/rust-v0.169.1/codex-rs/core/src/session/turn.rs) and [hook runtime](https://github.com/openai/codex/blob/rust-v0.169.1/codex-rs/core/src/hook_runtime.rs): root turns dispatch Stop, spawned child threads dispatch SubagentStop, internal synthetic sessions are excluded.
- [app-server hook discovery](https://github.com/openai/codex/blob/rust-v0.169.1/codex-rs/app-server/src/request_processors): app-server exposes `hooks/list`; listing a declaration is discovery evidence, not evidence of an executed desktop completion.

## Codex installation, ownership and compatibility

The adapter probes `codex --version` on PATH and the ChatGPT bundled executable, once per EMA process. Lifecycle installation is allowed only when every discovered candidate is exactly one of the locally verified versions: `0.168.0` or `0.169.1`. Failed probes and unknown versions keep the conservative notify installer; it never overwrites a foreign notify or writes lifecycle fields. This intentionally does not infer support for older, newer, or unobserved binaries. Restart EMA after changing installed CLI versions. Moving an already configured home to an unsupported CLI requires reviewing/removing the lifecycle configuration before running that CLI; a version gate cannot retroactively protect arbitrary shared homes.

The default configuration directory is `HOME/.codex`. `CODEX_HOME`, when nonempty, overrides it for the current user. The adapter's explicit alternate `home` argument is isolated from the real user's environment. Configuration directories are canonicalized before constructing trust keys (important for macOS `/tmp` versus `/private/tmp`).

Installation appends one matcher group containing one synchronous command handler, with a five-second timeout and `statusMessage = "EMA-MANAGED-HOOK: <absolute shim path>"`. The command is a shell-quoted absolute shim path followed by `codex`; no JSON is embedded in the command. A normalized declaration SHA-256, following the official fingerprint algorithm, approves **only this handler** in `hooks.state."<canonical config.toml>:stop:<group index>:0".trusted_hash`. The adapter does not enable disabled features, bypass hook trust, alter project trust, or modify approval/sandbox settings. Project/managed restrictions can still prevent execution even when user-level registration verifies successfully.

Existing notify is preserved, including its source line. The sole exception is the exact legacy EMA argv `[this_shim, "codex"]`, which is removed when the trusted Stop registration is installed, to avoid double delivery. Other argv arrays, additional arguments, other user hooks, comments and unrelated settings remain. Config mutation uses backup-before-write, a private staged file, and re-read/re-plan on concurrent changes. A private `ema-stop-hook.json` ownership receipt prevents reconciliation from recreating a removed/unmarked registration. A changed marked declaration or a changed/missing approval is reported as drift and never silently trusted again. Explicit feature or handler disables are preserved.

Uninstall removes only the unchanged EMA handler and its unchanged approval. It keeps an empty matcher group so later user hook indexes and approvals remain stable, preserves externally edited declarations/state, and writes EMA's local `hooks/codex.disabled` marker. Automatic reconciliation honors that opt-out. Explicit management does not start EMA, SMTP, or an agent:

```sh
cargo run -p agent-hooks --bin ema-codex-hook -- status
cargo run -p agent-hooks --bin ema-codex-hook -- install
cargo run -p agent-hooks --bin ema-codex-hook -- uninstall
# Optional second argument: absolute EMA data directory (not CODEX_HOME).
# Set CODEX_HOME to select a different Codex configuration directory.
```

Explicit install clears only this utility's exact local uninstall marker. It does not override Codex's feature/handler disables or reapprove an externally edited declaration. Invalid/incompatible config is preserved, with no configuration values included in error messages. `status` is a registration/trust check, not an executed-hook or mailbox-delivery check.

## Codex event flow and verification boundary

Stop arrives as JSON on stdin, including EOF without a newline. Legacy notify still arrives as one JSON argv argument. Both spool under the `codex` prefix, remain bounded to 64 KiB, and require EMA's fresh 20-second heartbeat. Stop's own `session_id` and `turn_id` supply the native conversation association; missing identities are discarded. EMA normalizes `cwd` and nullable `last_assistant_message`, retains the legacy kebab-case format, and never treats `input-messages` as the user's instruction. Context lookup uses the normalized turn ID for both formats. Native session+turn IDs deduplicate Stop retries, JSON reserialization and legacy notify overlap into one report; different sessions/turns remain independent. Sessions launched by EMA retain the existing duplicate suppression.

The app-server path is supported by the official source: [`app-server/src/request_processors/turn_processor.rs`](https://github.com/openai/codex/blob/rust-v0.169.1/codex-rs/app-server/src/request_processors/turn_processor.rs) submits native `TurnInput::UserInput` through the thread's turn starter; normal root turns reach `core/src/session/turn.rs::run_turn_stop_hooks`, rather than a CLI-only notification callback. [Thread sampling](https://github.com/openai/codex/blob/rust-v0.169.1/codex-rs/app-server/tests/suite/v2/thread_sample.rs) explicitly suppresses inherited Stop hooks for synthetic sample work. A Stop callback runs at the stop-check point: another hook can request continuation, so receiving Stop does not certify the whole user goal is complete or capture every failure/interrupt.

Validation performed without mail workers or paid model requests:

- A regression test first failed because official Stop payloads were not recognized, then passed with the adapter change.
- `cargo test -p agent-hooks -p ema-core` exercises native normalization, coexistence, migration, idempotence, quoting, trust checks, disables, invalid config, edited ownership, safe uninstall, and a real shell shim plus isolated SQLite/spool. Notify and Stop of the same turn yield one queued report and zero sent reports.
- Fresh app-server processes from **both local 0.168.0 and bundled 0.169.1** discover the installer-generated isolated Stop declaration as enabled and `trusted`, with matching `currentHash`. No turn is submitted.
- On this machine, `~/.codex/config.toml` was privately backed up to `config.ema-before-stop-20261119-171503.bak`, then the EMA handler and approval were installed. Comparing the backup proved all prior semantic config values and the exact notify source line remained. A fresh bundled app-server reports this local EMA Stop declaration enabled and trusted.
- `cargo check --workspace`, `npm test`, and `npm run build` cover compilation, existing frontend tests, and TypeScript/Vite build.

Changes are discovered by a **fresh** app-server/config load. Existing ChatGPT processes/threads may retain the registry built at thread creation; fully restart ChatGPT and use a fresh Codex thread for the natural verification. EMA also needs to run the updated collector for Stop/notify identity deduplication (restart the updated EMA build). No ChatGPT message, live agent turn, SMTP send, or real-outbox fixture was triggered here. A naturally completed desktop task and resulting mailbox delivery remain **unverified** and must not be inferred from config parsing or `hooks/list`.
