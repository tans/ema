use crate::{
    cli,
    config::Settings,
    db::{Database, Job, Session},
    email_format as fmt,
};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout},
    time::Instant,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Received,
    Sending,
    Accepted,
    Entered,
    Rejected,
    NoTask,
    WrongDevice,
    Malformed,
    NotRunning,
    Ended,
    Unsupported,
    Unavailable,
    Timeout,
    Disconnected,
    Unconfirmed,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Received => "received",
            Self::Sending => "sending",
            Self::Accepted => "accepted",
            Self::Entered => "entered",
            Self::Rejected => "rejected",
            Self::NoTask => "no_task",
            Self::WrongDevice => "wrong_device",
            Self::Malformed => "malformed",
            Self::NotRunning => "not_running",
            Self::Ended => "ended",
            Self::Unsupported => "unsupported",
            Self::Unavailable => "unavailable",
            Self::Timeout => "timeout",
            Self::Disconnected => "disconnected",
            Self::Unconfirmed => "unconfirmed",
        }
    }

    pub(crate) fn parse(value: &str) -> Result<Self> {
        [
            Self::Received,
            Self::Sending,
            Self::Accepted,
            Self::Entered,
            Self::Rejected,
            Self::NoTask,
            Self::WrongDevice,
            Self::Malformed,
            Self::NotRunning,
            Self::Ended,
            Self::Unsupported,
            Self::Unavailable,
            Self::Timeout,
            Self::Disconnected,
            Self::Unconfirmed,
        ]
        .into_iter()
        .find(|state| state.as_str() == value)
        .context("unknown steer status")
    }

    pub fn message(self, language: &str) -> &'static str {
        let (zh, en) = match self {
            Self::Received => ("EMA 已收到插话，等待原生接口响应。", "EMA received the steer and is awaiting the native interface."),
            Self::Sending => ("正在向原生接口发送。", "Sending to the native interface."),
            Self::Accepted => ("Agent 已接受插话，尚待确认进入当前回合。", "The Agent accepted the steer. Entry into the current run is unconfirmed."),
            Self::Entered => ("已观察到插话进入原任务的当前原生回合。", "The steer appeared in the original task's active native run."),
            Self::Rejected => ("Agent 拒绝处理此插话。", "The Agent declined this steer."),
            Self::NoTask => ("未找到你在此设备邮箱中拥有的任务。", "No matching task owned by you in this device mailbox."),
            Self::WrongDevice => ("设备 ID 与本设备不符。", "The device ID does not match this device."),
            Self::Malformed => ("请使用主题 EMA Steer T<任务号>，正文首行为 EMA-Device: <设备ID>，下一行为插话内容。", "Use subject EMA Steer T<task number>, first body line EMA-Device: <device ID>, then your steering instruction."),
            Self::NotRunning => ("此任务尚未运行。", "This task is not running yet."),
            Self::Ended => ("当前回合已结束或正在中断。", "The current run ended or is being interrupted."),
            Self::Unsupported => ("此 Agent 不支持运行中插话。", "This Agent does not support active steering."),
            Self::Unavailable => ("原生插话接口尚未就绪，或此 CLI 版本不支持。", "The native steering interface is unavailable for this task or CLI version."),
            Self::Timeout => ("等待原生响应超时。无法确定插话是否已送达。", "The native response timed out. Steer delivery is unknown."),
            Self::Disconnected => ("与 Agent 的连接已断开。无法确认插话已进入回合。", "The Agent disconnected. Entry into the run could not be confirmed."),
            Self::Unconfirmed => ("原回合已结束，未观察到插话进入回合。", "The original run ended without observed steer entry."),
        };
        fmt::text(language, zh, en)
    }
}

pub(crate) const LIMIT: usize = 12_000;

pub(crate) fn enabled(agent: &str) -> bool {
    // Keep Pi on its established runner pending live provider, resume and
    // interruption acceptance. The native RPC implementation is testable.
    agent == "codex" || (agent == "pi" && cfg!(test))
}

pub(crate) fn command(subject: &str) -> Option<Option<i64>> {
    let mut words = subject.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("EMA") || !words.next()?.eq_ignore_ascii_case("Steer") {
        return None;
    }
    let number = words.next().and_then(|value| {
        let digits = value.strip_prefix(['T', 't', '#']).unwrap_or(value);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse::<i64>().ok().filter(|n| *n > 0)
    });
    Some(number.filter(|_| words.next().is_none()))
}

pub(crate) struct Request {
    pub mailbox: String,
    pub id: String,
    pub body: String,
}
impl Request {
    fn record(&self, db: &Database, status: Status) {
        if let Err(error) = db.update_steer(self, status) {
            tracing::warn!("could not record steer status: {error:#}");
        }
    }
}

pub(crate) fn record_end(db: &Database, job: &str, status: Status) {
    if let Err(error) = db.close_steer(job, status) {
        tracing::warn!("could not close pending steer requests: {error:#}");
    }
}

#[derive(Default)]
pub(crate) struct Runs(Mutex<HashSet<String>>);
impl Runs {
    pub fn ready(&self, job: &str) -> bool {
        self.0.lock().expect("steering registry").contains(job)
    }
    fn start<'a>(&'a self, job: &'a str) -> Active<'a> {
        self.0.lock().expect("steering registry").insert(job.into());
        Active { runs: self, job }
    }
}
struct Active<'a> {
    runs: &'a Runs,
    job: &'a str,
}
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.runs
            .0
            .lock()
            .expect("steering registry")
            .remove(self.job);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Agent {
    Codex,
    Pi,
}

fn native_command(executable: &Path) -> Result<tokio::process::Command> {
    let mut cmd = cli::command_for(executable)?;
    for key in [
        "EMA_MAIL_PASSWORD",
        "EMA_ROUTER_API_KEY",
        "EMA_MAIL_ACCESS_CODE",
    ] {
        cmd.env_remove(key);
    }
    cmd.kill_on_drop(true);
    Ok(cmd)
}

/// An unknown CLI stays on its established noninteractive runner. This check
/// happens before submitting any prompt or touching the native conversation.
pub(crate) async fn execute(
    runs: &Runs,
    db: &Database,
    cfg: &Settings,
    job: &Job,
    session: &Session,
) -> Option<Result<String>> {
    if !enabled(&session.agent) {
        return None;
    }
    let agent = match session.agent.as_str() {
        "codex" => Agent::Codex,
        "pi" => Agent::Pi,
        _ => return None,
    };
    let path = cli::resolve(&session.agent, cfg)?;
    let mut version = native_command(&path).ok()?;
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        version.arg("--version").stdin(Stdio::null()).output(),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let expected = match agent {
        Agent::Codex => "codex-cli 0.180.0",
        Agent::Pi => "1.7.0",
    };
    if String::from_utf8_lossy(&output.stdout).trim() != expected {
        return None;
    }
    let cwd = if let Some(path) = &session.cwd {
        PathBuf::from(path).canonicalize().ok()?
    } else if agent == Agent::Codex {
        cfg.project(&session.project).ok()?
    } else {
        return None;
    };
    if !cwd.is_dir() {
        return None;
    }
    // Explicit projects must still pass a Git check. When Git is unavailable or
    // the cwd is unusual, let the established runner perform its own check.
    if agent == Agent::Codex && session.project != "_agent_memory" {
        let git = cli::resolve_name("git")?;
        let mut check = native_command(&git).ok()?;
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            check
                .args(["rev-parse", "--is-inside-work-tree"])
                .current_dir(&cwd)
                .stdin(Stdio::null())
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        if !result.status.success() || String::from_utf8_lossy(&result.stdout).trim() != "true" {
            return None;
        }
    }

    let mut native = match Wire::start(agent, &path, &cwd, session).await {
        Ok(wire) => wire,
        Err(error) => {
            tracing::warn!("native steering preflight unavailable: {error:#}");
            return None;
        }
    };
    Some(native.run(runs, db, cfg, job, session, &cwd).await)
}

type Stream = Lines<BufReader<ChildStdout>>;
struct Wire {
    agent: Agent,
    _child: Child,
    stdin: ChildStdin,
    lines: Stream,
    thread: String,
    turn: String,
}

struct Pending {
    request: Request,
    wire_id: String,
    sent: Instant,
    accepted: bool,
    entered: bool,
}

impl Wire {
    async fn start(agent: Agent, executable: &Path, cwd: &Path, session: &Session) -> Result<Self> {
        let mut cmd = native_command(executable)?;
        match agent {
            Agent::Codex => {
                cmd.args(["app-server", "--listen", "stdio://"]);
            }
            Agent::Pi => {
                cmd.args(["--mode", "rpc"]);
                if let Some(path) = &session.agent_session {
                    let path = Path::new(path)
                        .canonicalize()
                        .context("the original Pi session file is unavailable")?;
                    anyhow::ensure!(
                        path.is_file(),
                        "the original Pi session file is unavailable"
                    );
                    cmd.arg("--session").arg(path);
                } else {
                    let dir = std::env::temp_dir()
                        .join("ema-agent-sessions")
                        .join(&session.id);
                    std::fs::create_dir_all(&dir)?;
                    cmd.arg("--session-dir").arg(dir);
                }
            }
        }
        let mut child = cmd
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to launch native Agent interface")?;
        let stdin = child.stdin.take().context("missing native stdin")?;
        let lines = BufReader::new(child.stdout.take().context("missing native stdout")?).lines();
        let mut wire = Self {
            agent,
            _child: child,
            stdin,
            lines,
            thread: String::new(),
            turn: String::new(),
        };
        match agent {
            Agent::Codex => {
                wire.call(
                    "init",
                    json!({"id":"init","method":"initialize","params":{
                        "clientInfo":{"name":"ema","version":env!("CARGO_PKG_VERSION")}
                    }}),
                )
                .await?;
                wire.write(json!({"method":"initialized"})).await?;
            }
            Agent::Pi => {
                let state = wire
                    .call("probe", json!({"id":"probe","type":"get_state"}))
                    .await?;
                anyhow::ensure!(state["data"]["isStreaming"] == false, "Pi RPC is not idle");
            }
        }
        Ok(wire)
    }

    async fn write(&mut self, value: Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(&value)?;
        bytes.push(b'\n');
        tokio::time::timeout(Duration::from_secs(5), self.stdin.write_all(&bytes))
            .await
            .context("native Agent stdin timed out")??;
        Ok(())
    }

    async fn call(&mut self, id: &str, value: Value) -> Result<Value> {
        self.write(value).await?;
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(line) = self.lines.next_line().await? {
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if value["id"] != id {
                    continue;
                }
                if !value["error"].is_null() || value["success"] == false {
                    bail!(
                        "native Agent rejected {id}: {}",
                        value["error"]["message"]
                            .as_str()
                            .or_else(|| value["error"].as_str())
                            .unwrap_or("unknown error")
                    );
                }
                return Ok(value);
            }
            bail!("native Agent disconnected during {id}")
        })
        .await
        .context("native Agent handshake timed out")?
    }

    async fn run(
        &mut self,
        runs: &Runs,
        db: &Database,
        cfg: &Settings,
        job: &Job,
        session: &Session,
        cwd: &Path,
    ) -> Result<String> {
        if self.agent == Agent::Codex {
            let request = match &session.agent_session {
                Some(id) => {
                    json!({"id":"thread","method":"thread/resume","params":{"threadId":id,"cwd":cwd}})
                }
                None => json!({"id":"thread","method":"thread/start","params":{"cwd":cwd}}),
            };
            let result = self.call("thread", request).await?;
            self.thread = result["result"]["thread"]["id"]
                .as_str()
                .context("Codex omitted thread ID")?
                .into();
            anyhow::ensure!(
                session
                    .agent_session
                    .as_ref()
                    .is_none_or(|id| *id == self.thread),
                "Codex resumed a different thread"
            );
            let native_cwd = result["result"]["cwd"]
                .as_str()
                .context("Codex omitted the working directory")?;
            anyhow::ensure!(
                Path::new(native_cwd).canonicalize()? == cwd,
                "Codex used a different working directory"
            );
            db.set_agent_session(&session.id, &self.thread)?;
            self.write(
                json!({"id":"prompt","method":"turn/start","params":{"threadId":self.thread,
                "input":[{"type":"text","text":job.prompt}]}}),
            )
            .await?;
        } else {
            self.write(json!({"id":"prompt","type":"prompt","message":job.prompt}))
                .await?;
        }

        let mut active = None;
        let mut started = false;
        let mut pending: Vec<Pending> = Vec::new();
        let mut final_text = String::new();
        let mut poll = tokio::time::interval(Duration::from_millis(200));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let startup = Instant::now() + Duration::from_secs(90);
        let pi_limit = Instant::now() + Duration::from_secs(900);
        loop {
            tokio::select! {
                biased;
                line = self.lines.next_line() => {
                    let line = line?.context("native Agent disconnected before the run ended")?;
                    let Ok(value) = serde_json::from_str::<Value>(&line) else { continue; };
                    if value["id"] == "prompt" && (!value["error"].is_null() || value["success"] == false) {
                        bail!("native Agent rejected the initial prompt: {}", value["error"]["message"].as_str()
                            .or_else(|| value["error"].as_str()).unwrap_or("unknown error"));
                    }
                    let params = &value["params"];
                    let method = value["method"].as_str().unwrap_or("");
                    let event = value["type"].as_str().unwrap_or("");
                    if !started && self.agent == Agent::Codex && method == "turn/started" && params["threadId"] == self.thread {
                        self.turn = params["turn"]["id"].as_str().context("Codex omitted active turn ID")?.into();
                        started = true;
                        active = Some(runs.start(&job.id));
                    } else if !started && self.agent == Agent::Pi && event == "agent_start" {
                        started = true;
                        active = Some(runs.start(&job.id));
                    }

                    if self.agent == Agent::Codex && method == "item/started"
                        && params["threadId"] == self.thread && params["turnId"] == self.turn {
                        let _ = db.event(&job.id,"item.started",params["item"]["type"].as_str().unwrap_or("item"));
                    }
                    if self.agent == Agent::Pi && event == "tool_execution_start" {
                        let _ = db.event(&job.id,"item.started","toolExecution");
                    }
                    if self.agent == Agent::Codex && params["turnId"] == self.turn && !self.turn.is_empty()
                        && params["threadId"] == self.thread && method == "item/completed" {
                        let item = &params["item"];
                        if item["type"] == "agentMessage" && item["phase"] != "commentary" {
                            final_text = item["text"].as_str().unwrap_or("").to_owned();
                        }
                        if item["type"] == "userMessage" {
                            Self::enter(db,&mut pending,Self::text(&item["content"]));
                        }
                    } else if self.agent == Agent::Pi && event == "message_end" {
                        let msg = &value["message"];
                        if msg["role"] == "user" { Self::enter(db,&mut pending,Self::text(&msg["content"])); }
                        if msg["role"] == "assistant" && !Self::text(&msg["content"]).is_empty() {
                            final_text = Self::text(&msg["content"]);
                        }
                    }

                    if let Some(index) = pending.iter().position(|entry| value["id"] == entry.wire_id) {
                        let entry = &mut pending[index];
                        let accepted = match self.agent {
                            Agent::Codex => value["result"]["turnId"] == self.turn,
                            Agent::Pi => value["success"] == true && value["data"]["disposition"] == "queued",
                        };
                        if accepted {
                            entry.request.record(db,Status::Accepted);
                            entry.accepted = true;
                            if entry.entered {
                                entry.request.record(db,Status::Entered);
                                pending.remove(index);
                            }
                        } else {
                            let failure = if self.agent == Agent::Codex && value["error"]["message"].as_str()
                                .is_some_and(|s| s.contains("no active turn") || s.contains("turn id mismatch")) {Status::Ended}
                                else {Status::Rejected};
                            entry.request.record(db,failure);
                            pending.remove(index);
                        }
                    }

                    if self.agent == Agent::Codex && method == "turn/completed" && params["threadId"] == self.thread
                        && params["turn"]["id"] == self.turn {
                        drop(active.take());
                        record_end(db,&job.id,Status::Ended);
                        anyhow::ensure!(params["turn"]["status"] == "completed","Codex turn ended: {}", params["turn"]["error"]["message"]
                            .as_str().or_else(||params["turn"]["status"].as_str()).unwrap_or("unknown status"));
                        break;
                    }
                    if self.agent == Agent::Pi && event == "agent_end" {
                        drop(active.take());
                        record_end(db,&job.id,Status::Ended);
                        let last = value["messages"].as_array().and_then(|messages| messages.iter().rev().find(|msg| msg["role"] == "assistant"));
                        let state = self.call("session",json!({"id":"session","type":"get_state"})).await?;
                        if let Some(path) = state["data"]["sessionFile"].as_str() {
                            let path = Path::new(path).canonicalize().context("Pi session file unavailable")?;
                            if let Some(original) = &session.agent_session {
                                anyhow::ensure!(path == Path::new(original).canonicalize()?,"Pi resumed a different session");
                            }
                            db.set_agent_session(&session.id,&path.to_string_lossy())?;
                        }
                        if let Some(last) = last {
                            if matches!(last["stopReason"].as_str(),Some("error" | "aborted")) {
                                bail!("Pi did not finish: {}",last["errorMessage"].as_str().unwrap_or("native run aborted"));
                            }
                        }
                        break;
                    }

                    if self.agent == Agent::Codex && !method.is_empty() && !value["id"].is_null() {
                        // An unattended mail runner has no approval or input UI.
                        if method.ends_with("requestApproval") {
                            self.write(json!({"id":value["id"],"result":{"decision":"decline"}})).await?;
                        } else {
                            self.write(json!({"id":value["id"],"error":{"code":-32601,"message":"No unattended client interaction"}})).await?;
                        }
                    }
                    if self.agent == Agent::Pi && event == "extension_ui_request" && !value["id"].is_null() {
                        self.write(json!({"id":value["id"],"type":"extension_ui_response","cancelled":true})).await?;
                    }
                }
                _ = poll.tick() => {
                    if !started && Instant::now() >= startup { bail!("native Agent did not start a run in time"); }
                    if self.agent == Agent::Pi && Instant::now() >= pi_limit { bail!("Agent exceeded 15-minute execution timeout"); }
                    let expired: Vec<usize> = pending.iter().enumerate().filter_map(|(index, entry)| {
                        (!entry.accepted && entry.sent.elapsed() >= Duration::from_secs(10)).then_some(index)
                    }).collect();
                    for index in expired.into_iter().rev() {
                        // Stop sending new requests on this channel after an ambiguous write.
                        // Otherwise another identical message could be credited to the wrong request.
                        pending.remove(index).request.record(db,Status::Timeout);
                        drop(active.take());
                    }
                    if active.is_none() || !pending.is_empty() { continue; }
                    let request = match db.claim_steer(&job.id) {
                        Ok(request) => request,
                        Err(error) => {
                            tracing::warn!("could not claim steer request: {error:#}");
                            drop(active.take());
                            continue;
                        }
                    };
                    if let Some(request) = request {
                        let wire_id = uuid::Uuid::new_v4().to_string();
                        let value = match self.agent {
                            Agent::Codex => json!({"id":wire_id,"method":"turn/steer","params":{
                                "threadId":self.thread,"expectedTurnId":self.turn,"input":[{"type":"text","text":request.body}]}}),
                            Agent::Pi => json!({"id":wire_id,"type":"steer","message":request.body}),
                        };
                        match self.write(value).await {
                            Ok(()) => pending.push(Pending { request,wire_id,sent:Instant::now(),accepted:false,entered:false }),
                            Err(error) => {
                                let status = if error.to_string().contains("timed out") { Status::Timeout }
                                    else { Status::Disconnected };
                                request.record(db,status);
                                drop(active.take());
                            }
                        }
                    }
                }
            }
        }
        if final_text.trim().is_empty() {
            if self.agent == Agent::Pi {
                bail!("Agent completed without a final response");
            }
            return Ok(fmt::text(
                &cfg.language,
                "本轮已结束，但未获取最终回复。请检查本地日志。",
                "This round ended without a final response. Check local logs.",
            )
            .into());
        }
        Ok(fmt::excerpt(&final_text, fmt::RESULT_LIMIT, &cfg.language))
    }

    fn text(content: &Value) -> String {
        match content {
            Value::String(text) => text.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join(""),
            _ => String::new(),
        }
    }

    fn enter(db: &Database, pending: &mut Vec<Pending>, body: String) {
        let Some(index) = pending
            .iter()
            .position(|entry| !entry.entered && entry.request.body == body)
        else {
            return;
        };
        pending[index].entered = true;
        if pending[index].accepted {
            pending.remove(index).request.record(db, Status::Entered);
        }
    }
}

#[cfg(test)]
mod tests;
