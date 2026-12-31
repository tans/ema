//! Same-user interface to the *running* desktop Gateway.
//! The CLI never opens the database, reads mail, or launches an Agent.
//! Loopback-only rendezvous with a fresh per-process capability in a private file.
use crate::Gateway;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCHEMA: u32 = 1;
const MAX_REQ: u64 = 8192;
const MAX_RESP: u64 = 512 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const FILE: &str = "endpoint.json";

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Status,
    Agents,
    List { state: String, search: String, offset: i64 },
    Show { number: i64 },
    Cancel { number: i64 },
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request { token: String, command: Command }
#[derive(Serialize, Deserialize)]
struct Endpoint { schema_version: u32, port: u16, token: String }

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub schema_version: u32,
    pub ok: bool,
    pub data: Option<Value>,
    pub error: Option<Failure>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Failure { pub code: String, pub message: String }
impl Response {
    pub fn success(data: Value) -> Self { Self { schema_version: SCHEMA, ok: true, data: Some(data), error: None } }
    pub fn failure(code: &str, msg: &str) -> Self {
        Self { schema_version: SCHEMA, ok: false, data: None,
            error: Some(Failure { code: code.into(), message: msg.into() }) }
    }
}
fn private_dir(dir: &Path) -> PathBuf { dir.join("cli-private") }

/// Tauri's app_data_dir for the unchanged identifier xin.ema.gateway.
/// No access to the database or credentials is needed by the client.
pub fn default_data_dir() -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME").map(PathBuf::from).map(|p| p.join("Library/Application Support"));
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from).map(|p| p.join(".local/share")));
    Ok(base.context("Application data directory unavailable")?.join("xin.ema.gateway"))
}

fn prepare_private_dir(dir: &Path) -> Result<PathBuf> {
    let path = private_dir(dir);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&path) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let m = fs::symlink_metadata(&path)?;
    anyhow::ensure!(m.is_dir() && !m.file_type().is_symlink(), "Invalid CLI directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        anyhow::ensure!(m.permissions().mode() & 0o077 == 0, "CLI directory must be private");
    }
    // Windows uses the current user's existing application-data ACL.
    Ok(path)
}
fn publish_endpoint(dir: &Path, endpoint: &Endpoint) -> Result<()> {
    let path = prepare_private_dir(dir)?;
    let tmp = path.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let result = (|| -> Result<()> {
        let mut file = opts.open(&tmp)?;
        serde_json::to_writer(&mut file, endpoint)?;
        file.flush()?;
        drop(file);
        fs::rename(&tmp, path.join(FILE))?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(tmp); }
    result
}
fn read_endpoint(dir: &Path) -> Result<Endpoint> {
    let parent = private_dir(dir);
    let m = fs::symlink_metadata(&parent).context("EMA is not running")?;
    anyhow::ensure!(m.is_dir() && !m.file_type().is_symlink(), "Invalid CLI directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        anyhow::ensure!(m.permissions().mode() & 0o077 == 0, "CLI directory must be private");
    }
    let path = parent.join(FILE);
    let m = fs::symlink_metadata(&path).context("EMA is not running")?;
    anyhow::ensure!(m.is_file() && !m.file_type().is_symlink() && m.len() < 4096, "Invalid CLI endpoint");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        anyhow::ensure!(m.permissions().mode() & 0o077 == 0, "CLI endpoint must be private");
    }
    let v: Endpoint = serde_json::from_reader(fs::File::open(path)?.take(4096))?;
    anyhow::ensure!(v.schema_version == SCHEMA && v.port != 0 && v.token.len() == 36, "Unsupported EMA CLI endpoint");
    Ok(v)
}

/// Bounded local request. Does not start or restart a desktop process.
pub fn request(dir: &Path, command: Command) -> Result<Response> {
    let endpoint = read_endpoint(dir)?;
    request_endpoint(&endpoint, command)
}
fn request_endpoint(endpoint: &Endpoint, command: Command) -> Result<Response> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, endpoint.port));
    let mut conn = TcpStream::connect_timeout(&addr, IO_TIMEOUT).context("EMA is not responding")?;
    conn.set_read_timeout(Some(IO_TIMEOUT))?;
    conn.set_write_timeout(Some(IO_TIMEOUT))?;
    let req = serde_json::to_vec(&Request { token: endpoint.token.clone(), command })?;
    anyhow::ensure!(req.len() as u64 <= MAX_REQ, "Request is too large");
    conn.write_all(&req)?;
    conn.shutdown(Shutdown::Write)?;
    let mut bytes = Vec::new();
    conn.take(MAX_RESP + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 <= MAX_RESP, "Response is too large");
    let resp: Response = serde_json::from_slice(&bytes).context("Invalid response from EMA")?;
    anyhow::ensure!(resp.schema_version == SCHEMA, "EMA CLI schema mismatch");
    Ok(resp)
}

fn valid_state(s: &str) -> bool {
    matches!(s, "active" | "all" | "history" | "running" | "queued" | "awaiting_directory" | "completed" | "failed" | "interrupted" | "resolved")
}
fn task_row(task: &crate::db::TaskSummary) -> Value {
    json!({
        "task_id":task.id,"display_no":task.number,"session_no":task.session_number,
        "task_label":task.number.map(|n|format!("T{n}")),
        "session_label":task.session_number.map(|n|format!("S{n}")),
        "legacy":task.mailbox.is_empty(),"agent":task.agent,"subject":task.subject,"state":task.state,
        "created_at":task.created_at,"started_at":task.started_at,"completed_at":task.completed_at,
        "result_delivery":task.result_delivery
    })
}

fn dispatch(gateway: &Gateway, command: Command) -> Result<Response> {
    let cfg = gateway.settings();
    let mailbox = &cfg.mail.address;
    match command {
        Command::Status => {
            let p = gateway.database.task_list(mailbox, "", "active", 0)?;
            let active: Vec<_> = p.rows.iter().filter(|r| !r.mailbox.is_empty()).take(50).map(task_row).collect();
            Ok(Response::success(json!({
                "active_tasks":active,
                "version": env!("CARGO_PKG_VERSION"), "running": true,
                "device_id": gateway.device_id()?, "device_name": cfg.device_name,
                "mailbox": mailbox, "receiving_enabled": !cfg.receiving_paused,
                "last_successful_mail_poll": gateway.last_successful_mail_poll(mailbox),
                "counts": {"running":p.running,"queued":p.queued,"waiting":p.waiting,"completed":p.completed,"failed":p.failed,"interrupted":p.interrupted},
            })))
        }
        Command::Agents => {
            let items: Vec<Value> = cfg.agent_routes.iter().map(|route| {
                let path = crate::cli::resolve(&route.agent, &cfg);
                json!({"agent": route.agent,"prefix":route.prefix,"enabled":route.enabled,
                    "command_found":path.is_some(),"path":path,"login_state":"unknown",
                    "execution_adapter":crate::cli::supports_execution(&route.agent),"concurrency":cfg.agent_limit(&route.agent)})
            }).collect();
            Ok(Response::success(json!({"agents":items})))
        }
        Command::List { state, search, offset } => {
            if !valid_state(&state) || offset < 0 || search.len() > 512 {
                return Ok(Response::failure("INVALID_ARGUMENT","Invalid filter, offset or search"));
            }
            let page = gateway.database.task_list(mailbox, &search, &state, offset)?;
            let has_more = page.rows.len() > 50;
            let rows: Vec<Value> = page.rows.iter().take(50).map(task_row).collect();
            Ok(Response::success(json!({"rows":rows,"next_offset":if has_more {offset.checked_add(50)} else {None},
                "counts":{"running":page.running,"queued":page.queued,"waiting":page.waiting,"completed":page.completed,"failed":page.failed,"interrupted":page.interrupted}})))
        }
        Command::Cancel { number } => {
            if number<=0{return Ok(Response::failure("INVALID_ARGUMENT","Task number must be positive"));}
            let Some(id)=gateway.database.task_id_for_number(mailbox,number)? else{
                return Ok(Response::failure("TASK_NOT_FOUND","Task not found in the current mailbox"));
            };
            let status=gateway.interrupt_task(&id)?;
            match status{
                "requested"|"interrupted"|"terminal"=>Ok(Response::success(json!({"display_no":number,"task_label":format!("T{number}"),"interrupt_status":status}))),
                "unsupported"=>Ok(Response::failure("UNSUPPORTED","Stop this remote session in the Agent itself")),
                _=>Ok(Response::failure("TASK_NOT_FOUND","Task not found in the current mailbox")),
            }
        }
        Command::Show { number } => {
            if number <= 0 { return Ok(Response::failure("INVALID_ARGUMENT","Task number must be positive")); }
            let Some(id) = gateway.database.task_id_for_number(mailbox, number)? else {
                return Ok(Response::failure("TASK_NOT_FOUND","Task not found in the current mailbox"));
            };
            let Some(detail) = gateway.database.task_detail(mailbox, &id)? else {
                return Ok(Response::failure("TASK_NOT_FOUND","Task not found in the current mailbox"));
            };
            let task=detail.task;
            let elapsed=task.started_at.map(|s| task.completed_at.unwrap_or_else(||chrono::Utc::now().timestamp()).saturating_sub(s).max(0));
            // Do not include raw incoming mail, credentials or entire logs.
            let recent: Vec<Value> = detail.mail.iter().rev().take(20).map(|m|json!({
                "kind":m.kind,"state":m.state,"created_at":m.created_at,"sent_at":m.sent_at,"attempts":m.attempts
            })).collect();
            let mut data = task_row(&task);
            data["elapsed_seconds"] = json!(elapsed);
            data["cwd"] = json!(task.cwd);
            data["result"] = json!(detail.result);
            data["recent_events"] = json!(recent);
            Ok(Response::success(data))
        }
    }
}

pub async fn serve(gateway: Arc<Gateway>, dir: PathBuf) -> Result<()> {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST,0)).await?;
    let endpoint = Endpoint { schema_version: SCHEMA, port: listener.local_addr()?.port(), token: uuid::Uuid::new_v4().to_string() };
    publish_endpoint(&dir,&endpoint)?;
    let token = Arc::new(endpoint.token);
    let permits = Arc::new(tokio::sync::Semaphore::new(8));
    loop {
        let (mut conn, peer) = listener.accept().await?;
        if !peer.ip().is_loopback() { continue; }
        let Ok(permit) = permits.clone().try_acquire_owned() else { continue; };
        let gateway = gateway.clone();
        let token = token.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let mut bytes = Vec::new();
            let read = tokio::time::timeout(IO_TIMEOUT, (&mut conn).take(MAX_REQ+1).read_to_end(&mut bytes)).await;
            if !matches!(read,Ok(Ok(_))) || bytes.len() as u64 > MAX_REQ { return; }
            let response = match serde_json::from_slice::<Request>(&bytes) {
                Ok(req) if req.token == *token => {
                    match tokio::task::spawn_blocking(move || dispatch(&gateway, req.command)).await {
                        Ok(Ok(r)) => r,
                        _ => Response::failure("QUERY_FAILED","EMA could not read the requested status"),
                    }
                }
                _ => Response::failure("UNAUTHORIZED","Invalid local CLI request"),
            };
            // No credentials are ever included in the response or logs.
            let payload=serde_json::to_vec(&response).unwrap_or_default();
            let payload=if payload.len() as u64 <= MAX_RESP {payload} else {
                serde_json::to_vec(&Response::failure("RESPONSE_TOO_LARGE","Narrow your query")).unwrap_or_default()
            };
            let _ = tokio::time::timeout(IO_TIMEOUT, conn.write_all(&payload)).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(flavor="multi_thread",worker_threads=2)]
    async fn read_only_cli_real_round_trip() {
        let dir=std::env::temp_dir().join(format!("ema-cli-test-{}",uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let mailbox = "cli@example.com";
        let mut cfg = crate::config::Settings::default();
        cfg.mail.address = mailbox.into();
        cfg.write(&dir).unwrap();
        let gateway=Gateway::open(dir.clone()).unwrap();
        gateway.database.store_inbound("<cli-task@test>", mailbox, None, "codex", "_agent_memory",
            "codex CLI", "Task", None, true, mailbox, "Task", None, "en").unwrap();
        let server=tokio::spawn(serve(gateway,dir.clone()));
        for _ in 0..100 {
            if dir.join("cli-private").join(FILE).exists(){break}
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let path=dir.clone();
        tokio::task::spawn_blocking(move || {
            let status=request(&path,Command::Status).unwrap();
            assert!(status.ok);
            let status = status.data.unwrap();
            assert!(status["last_successful_mail_poll"].is_null());
            assert_eq!(status["active_tasks"][0]["session_label"], "S1");
            assert_eq!(status["active_tasks"][0]["task_label"], "T1");
            let p=request(&path,Command::List{state:"active".into(),search:"S1".into(),offset:0}).unwrap();
            assert!(p.ok);
            assert_eq!(p.data.unwrap()["rows"][0]["display_no"], 1);
            let shown=request(&path,Command::Show{number:1}).unwrap().data.unwrap();
            assert_eq!(shown["session_label"],"S1");
            assert_eq!(shown["task_label"],"T1");
            let missing=request(&path,Command::Show{number:2}).unwrap();
            assert_eq!(request(&path,Command::Cancel{number:2}).unwrap().error.unwrap().code,"TASK_NOT_FOUND");
            assert_eq!(missing.error.unwrap().code,"TASK_NOT_FOUND");
            let mut endpoint=read_endpoint(&path).unwrap();
            endpoint.token=uuid::Uuid::new_v4().to_string();
            let denied=request_endpoint(&endpoint,Command::Status).unwrap();
            assert_eq!(denied.error.unwrap().code,"UNAUTHORIZED");
        }).await.unwrap();
        server.abort();
        let _=server.await;
        let _=fs::remove_dir_all(dir);
    }
}
