mod local_reply;
pub use local_reply::ReplyContext;
pub mod agent;
pub mod config;
pub mod db;
pub mod mail;
pub mod email_format;
pub mod task_query;
pub mod hooks;
#[cfg(unix)]
pub mod hooks_alma;
pub mod cli;
pub mod local_cli;
pub mod router;
pub mod workspace;
pub mod alma;
pub mod device;
pub mod first_mail;
mod progress;
mod steer;
pub use steer::Status as SteerStatus;
mod receiving_status;
pub use receiving_status::ReceivingStatus;
use receiving_status::MailHealth;

use anyhow::Result;
use config::Settings;
use email_format::{self as fmt, text};
use db::{Database, Stats};
use std::{path::PathBuf, sync::{Arc, RwLock}, time::Duration};

pub struct Gateway {
    dir: PathBuf,
    pub database: Arc<Database>,
    settings: RwLock<Settings>,
    outbox_ready: tokio::sync::Notify,
    mail_settings_changed: tokio::sync::Notify,
    mail_poll_lock: tokio::sync::Mutex<()>,
    activity: Arc<tokio::sync::RwLock<()>>,
    reported: std::sync::Mutex<Option<String>>,
    health: std::sync::Mutex<MailHealth>,
    steer_runs: steer::Runs,
}
impl Gateway {
    pub fn open(dir: PathBuf) -> Result<Arc<Self>> {
        let cfg = Settings::read(&dir)?;
        let db = Arc::new(Database::open(&dir.join("ema.db"))?);
        Ok(Arc::new(Self {
            dir,
            database: db,
            settings: RwLock::new(cfg),
            outbox_ready: tokio::sync::Notify::new(),
            mail_settings_changed: tokio::sync::Notify::new(),
            mail_poll_lock: tokio::sync::Mutex::new(()),
            activity: Arc::new(tokio::sync::RwLock::new(())),
            reported: std::sync::Mutex::new(None),
            health: Default::default(),
            steer_runs: Default::default(),
        }))
    }
    /// Every operation that can receive, send or execute mail holds a shared guard.
    pub fn begin_activity(&self) -> Result<tokio::sync::OwnedRwLockReadGuard<()>> {
        self.activity.clone().try_read_owned().map_err(|_| anyhow::anyhow!("{}", text(&self.settings().language,
            "正在安装更新，请稍后重试。", "An update is being installed. Try again later.")))
    }
    /// Fail immediately when busy; holding this guard closes the check/start race.
    pub fn prepare_update(&self) -> Result<tokio::sync::OwnedRwLockWriteGuard<()>> {
        self.activity.clone().try_write_owned().map_err(|_| anyhow::anyhow!("{}", text(&self.settings().language,
            "邮件或 Agent 任务正在运行，请完成后重试安装。", "Mail or Agent work is running. Retry installation when it finishes.")))
    }
    pub fn settings(&self) -> Settings {
        self.settings.read().expect("settings lock").clone()
    }
    pub fn save(&self, mut new: Settings) -> Result<()> {
        new.enabled = true;
        let mut reported=self.reported.lock().expect("device report lock");
        let old=self.settings();
        if old.presence_recipient!=new.presence_recipient || old.device_name!=new.device_name
            || old.mail.address!=new.mail.address {
            self.database.cancel_device_reports()?;
            *reported=None;
        }
        new.write(&self.dir)?;
        let mut health = self.health.lock().expect("mail health lock");
        if old.mail != new.mail { health.reset(); }
        *self.settings.write().expect("settings lock") = new;
        self.mail_settings_changed.notify_one();
        self.outbox_ready.notify_one();
        Ok(())
    }
    pub fn device_id(&self)->Result<String>{self.database.device_id()}
    pub fn stats(&self) -> Result<Stats> { self.database.stats() }
    pub fn last_successful_mail_poll(&self, mailbox: &str) -> Option<i64> {
        self.database.last_successful_mail_poll(mailbox).ok().flatten()
    }
    pub async fn run(self: Arc<Self>) {
        let a = self.clone();
        tokio::spawn(async move { a.mail_loop().await; });
        let a = self.clone();
        tokio::spawn(async move { a.outbox_loop().await; });
        let a = self.clone();
        tokio::spawn(async move { a.hook_loop().await; });
        tokio::spawn(async move { self.job_loop().await; });
    }
    async fn hook_loop(self: Arc<Self>) {
        let mut ticks=0_u64;
        loop {
            if let Ok(_activity) = self.begin_activity() {
                if ticks % 12 == 0 {
                    if let Err(err)=hooks::install(&self.dir) {
                        tracing::warn!("hook sync failed: {err:#}");
                    }
                }
                let settings=self.settings();
                if let Err(err)=hooks::tick(&self.dir,&settings,&self.database) {
                    tracing::warn!("hook collector failed: {err:#}");
                }
            }
            // Reuse this tick to pick up SQLite writes by external hook processes too.
            self.database.notify_mail_changed();
            ticks=ticks.wrapping_add(1);
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }
    async fn mail_loop(self: Arc<Self>) {
        loop {
            let cfg = self.settings();
            if !cfg.receiving_paused && cfg.mail_configured() && config::secret("mail").is_ok() {
                match self.poll_and_record(false).await {
                    Ok(polled) => { if let Err(error)=self.report_ready(&polled) {
                        tracing::warn!("device report preparation failed: {error:#}");
                    } },
                    Err(_) => tracing::warn!("mail poll failed"),
                }
            } else if !cfg.receiving_paused {
                *self.reported.lock().expect("device report lock")=None;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(cfg.poll_seconds.max(15))) => {},
                _ = self.mail_settings_changed.notified() => {},
            }
        }
    }
    /// Report only after the inbox can actually be polled. A hello is a timestamped
    /// observation, not a continuous online guarantee or new authorization.
    fn report_ready(&self,polled:&Settings)->Result<()>{
        let _activity=self.begin_activity()?;
        let mut reported=self.reported.lock().expect("device report lock");
        let cfg=self.settings();
        if cfg.mail.address!=polled.mail.address || cfg.mail.username!=polled.mail.username
            || cfg.mail.imap_host!=polled.mail.imap_host || cfg.mail.imap_port!=polled.mail.imap_port{return Ok(());}
        if cfg.receiving_paused { return Ok(()); }
        if !device::report_enabled(&cfg){*reported=None;return Ok(());}
        let key=serde_json::to_string(&(&cfg.mail.address,&cfg.presence_recipient,&cfg.device_name,&cfg.agent_routes,&cfg.codex_command))?;
        if reported.as_deref()==Some(key.as_str()){return Ok(());}
        let id=self.device_id()?;
        let body=device::announcement(&cfg,&id);
        self.database.queue_device_report(&format!("boot:{}",uuid::Uuid::new_v4()),&cfg.mail.address,
            &cfg.presence_recipient,"EMA Device Online v1",&body,"")?;
        *reported=Some(key);
        self.outbox_ready.notify_one();
        Ok(())
    }
    /// Manual receipt uses exactly the same pipeline as the scheduled poll.
    pub async fn receive_mail_now(&self) -> Result<()> {
        let cfg = self.poll_and_record(true).await?;
        self.report_ready(&cfg)
    }
    async fn poll_once(&self, config: Settings, password: &str) -> Result<()> {
        let mail_config = config.mail.clone();
        let pass = password.to_owned();
        let (last,validity) = self.database.cursor(&mail_config.address)?;
        let (incoming, fetched_watermark, current_validity) = tokio::task::spawn_blocking(move || mail::receive(&mail_config, &pass, last, validity))
            .await?.map_err(|_| anyhow::anyhow!("{}", text(&config.language,
                "收件失败。请检查 IMAP 设置、授权码和网络。", "Inbox check failed. Verify IMAP settings, app password and network.")))?;
        let mut watermark = if validity == current_validity { last } else { 0 };
        let mut failed=false;
        for fetched in &incoming {
            self.database.record_incoming(&config.mail.address, current_validity, fetched)?;
        }
        for fetched in incoming {
            let uid=fetched.uid;
            let result = match fetched.message {
                Some(message) => self.on_message(&config, message).await,
                None => Ok(fetched.problem),
            };
            match result {
                Ok(status) => {
                    self.database.incoming_result(&config.mail.address,current_validity,uid,status,"")?;
                    watermark=uid;
                    self.database.set_cursor(&config.mail.address, watermark, current_validity)?;
                },
                Err(error) => {
                    self.database.incoming_result(&config.mail.address,current_validity,uid,"retry","")?;
                    tracing::warn!(uid, "mail processing retry: {error:#}"); failed=true; break;
                },
            }
        }
        // Advance only after the fetched message and its processing result are stored.
        if !failed { self.database.set_cursor(&config.mail.address, watermark.max(fetched_watermark), current_validity)?; }
        anyhow::ensure!(!failed, "{}", text(&config.language,
            "部分邮件处理失败，将在下次收件时重试。", "Some mail could not be processed and will be retried on the next check."));
        self.database.mark_mail_poll_success(&config.mail.address)
    }
    async fn on_message(&self, cfg: &Settings, incoming: mail::Incoming) -> Result<&'static str> {
        // Self-identification must run before automated-mail filtering.
        let legacy_marker=fmt::marker_id(&incoming.body);
        let footer=fmt::footer_marker_id(&incoming.body);
        let trusted_footer=if incoming.sender.eq_ignore_ascii_case(&cfg.mail.address){
            match footer {Some(mid) if self.database.is_outbound(mid)?=>Some(mid),_=>None}
        }else{None};
        let marker_mid=legacy_marker.or(trusted_footer);
        let own_id = self.database.is_outbound(&incoming.message_id)?;
        if own_id || incoming.ema_kind.is_some() || incoming.ema_message_id.is_some() || marker_mid.is_some() {
            if let Some(mid) = incoming.ema_message_id.as_deref().or(marker_mid) {
                if self.database.is_outbound(mid)? { self.database.record_alias(&incoming.message_id, mid)?; }
            }
            self.database.set_inbound_kind(&incoming.message_id, "echo")?;
            return Ok("echo");
        }
        if incoming.automated { return Ok("automated"); }
        let steer_command = steer::command(&incoming.subject);
        if !cfg.is_allowed(&incoming.sender) {
            tracing::warn!("mail rejected: unauthorized sender");
            return Ok(if steer_command.is_some() { "steer_unauthorized" } else { "unauthorized" });
        }
        if let Some(number) = steer_command {
            let (header, content) = incoming.body.split_once('\n').unwrap_or((&incoming.body, ""));
            let body = reply_text(&mail::redact_access_codes(content));
            let error = match header.strip_prefix("EMA-Device:") {
                Some(id) if id.trim() != self.device_id()? => Some(SteerStatus::WrongDevice),
                Some(_) if number.is_some() && !body.is_empty() && body.chars().count() <= steer::LIMIT => None,
                _ => Some(SteerStatus::Malformed),
            };
            let live = self.settings();
            if !live.enabled || !live.mail.address.eq_ignore_ascii_case(&cfg.mail.address)
                || !live.is_allowed(&incoming.sender) {
                return Ok("steer_unauthorized");
            }
            self.database.add_steer(db::steer::Submission {
                mailbox: &cfg.mail.address, request_id: &incoming.message_id, number, local_id: None,
                sender: Some((&incoming.sender, &incoming.subject)), body: &body, language: &cfg.language, error,
            }, |job, _| self.steer_runs.ready(job))?;
            self.outbox_ready.notify_one();
            return Ok("steer");
        }
        // Old clients may still include an EMA-Code. It no longer authorizes
        // execution, but must never reach an Agent or persisted task prompt.
        // Interrupt commands are scoped by device ID, mailbox and task owner.
        // They are handled here before any reference-based Agent routing.
        if let Some(number)=task_query::parse_interrupt(&incoming.subject) {
            let targeted=incoming.body.trim_start().starts_with("EMA-Device:");
            if targeted && device::targeted_body(&incoming.body,&self.device_id()?).is_err(){
                return Ok("wrong_device");
            }
            self.database.queue_interrupt_command(&incoming.message_id,&cfg.mail.address,&incoming.sender,
                &incoming.subject,if targeted{number}else{None},&cfg.language)?;
            self.outbox_ready.notify_one();
            return Ok("task_query");
        }
        // Metadata-only status queries are never handed to an Agent.
        if let Some(query)=task_query::parse(&incoming.subject) {
            if incoming.body.trim_start().starts_with("EMA-Device:") && device::targeted_body(&incoming.body,&self.device_id()?).is_err(){
                return Ok("wrong_device");
            }
            let admin=cfg.task_query_admins.iter().any(|v|v.eq_ignore_ascii_case(&incoming.sender));
            self.database.queue_task_query(&incoming.message_id,&cfg.mail.address,&incoming.sender,&incoming.subject,query,admin,&cfg.language)?;
            self.outbox_ready.notify_one();
            return Ok("task_query");
        }
        if let Some(target)=incoming.subject.strip_prefix("EMA Status ") {
            if !device::report_enabled(cfg) || !incoming.sender.eq_ignore_ascii_case(&cfg.presence_recipient)
                || target.trim()!=self.device_id()? { return Ok("wrong_device"); }
            let id=self.device_id()?;
            let body=device::announcement(cfg,&id);
            self.database.queue_device_report(&format!("status:{}",incoming.message_id),&cfg.mail.address,
                &cfg.presence_recipient,"EMA Device Status v1",&body,&incoming.message_id)?;
            self.outbox_ready.notify_one();
            return Ok("device_status");
        }
        let mut body = mail::redact_access_codes(incoming.body.trim());
        // Optional target line protects new tasks and replies from accidental delivery
        // to another device. Legacy emails without a marker keep their existing behavior.
        let targeted = body.trim_start().starts_with("EMA-Device:");
        if targeted {
            match device::targeted_body(&body,&self.device_id()?) {
                Ok(clean) => body=clean.to_owned(),
                Err(()) => return Ok("wrong_device"),
            }
        }
        let previous = self.database.find_by_references(&incoming.references)?;
        let mut hook=self.database.find_hook_report(&incoming.references)?;
        if hook.is_none() {
            if let Some(session)=previous.as_ref() {
                hook=self.database.find_hook_report(&[session.root_mid.clone()])?;
            }
        }
        // The allowlisted mailbox owner may send new tasks to themselves.
        // EMA-generated mail was already excluded by its headers/body marker above.
        if previous.is_some() || hook.is_some() {
            body=reply_text(&body);
        }
        if let Some(ref session) = previous {
            if session.owner != incoming.sender {
                tracing::warn!("mail rejected: session owner mismatch");
                return Ok("owner_mismatch");
            }
        }
        // Parse metadata only from the fresh leading body, not quoted or
        // forwarded instructions, and never pass the field into the model.
        let (explicit, cwd_parse_error) = match workspace::parse_cwd_directive(&body) {
            Ok((path, clean)) => {
                let path=path.map(str::to_owned);
                let clean=clean.to_owned();
                if path.is_some() && clean.trim_start().starts_with("EMA-Device:") {
                    // A target marker must come first; never ignore a late target.
                    return Ok("wrong_device");
                }
                body=clean;
                (path,None)
            }
            Err(problem)=>(None,Some(problem)),
        };
        let (agent,project,prompt) = if let Some(ref session)=previous {
            (session.agent.clone(),session.project.clone(),body.clone())
        } else if let Some(ref report)=hook {
            let name=if report.agent=="claude" {"cc"} else {report.agent.as_str()};
            (name.to_string(),"_agent_memory".to_string(),body.clone())
        } else {
            let Some(decision)=router::route(cfg,&incoming.subject,&body) else { return Ok("ordinary"); };
            (decision.agent,decision.project,decision.task)
        };
        // An explicit path replaces heuristic matching entirely. A reply to
        // an existing native session can confirm its path but cannot change it.
        let explicit_path = (|| -> std::result::Result<Option<String>,workspace::CwdProblem> {
            use workspace::CwdProblem;
            if let Some(problem)=cwd_parse_error {return Err(problem);}
            let Some(raw)=explicit.as_deref() else {return Ok(None);};
            if agent=="alma" {return Err(CwdProblem::Unsupported);}
            let pinned=if let Some(s)=previous.as_ref() {
                if let Some(cwd)=s.cwd.as_ref() {Some(cwd.clone())}
                else if s.project!="_agent_memory" {
                    Some(cfg.project(&s.project).map_err(|_|CwdProblem::SessionMismatch)?.to_string_lossy().into_owned())
                } else if s.agent_session.is_some() {return Err(CwdProblem::SessionMismatch);}
                else {None}
            } else if let Some(report)=hook.as_ref() {
                Some(report.cwd.clone().ok_or(CwdProblem::SessionMismatch)?)
            } else {None};
            workspace::explicit_cwd(cfg,raw,pinned.as_deref()).map(Some)
        })();
        let explicit_path=match explicit_path {
            Ok(path)=>path,
            Err(problem)=>{
                use workspace::CwdProblem;
                let (code,reason)=match problem {
                    CwdProblem::Invalid=>("CWD_INVALID",text(&cfg.language,"工作目录格式错误：请使用唯一的绝对路径。","Invalid working directory: specify one absolute path.")),
                    CwdProblem::NotFound=>("CWD_NOT_FOUND",text(&cfg.language,"指定的工作目录不存在或不是目录。","The specified working directory does not exist or is not a directory.")),
                    CwdProblem::NotAllowed=>("CWD_NOT_ALLOWED",text(&cfg.language,"指定目录不在允许的项目范围内。","The directory is outside the allowed project roots.")),
                    CwdProblem::SessionMismatch=>("CWD_SESSION_MISMATCH",text(&cfg.language,"不能改变原会话工作目录；请发一封新任务邮件。","Cannot change the existing session directory; send a new task.")),
                    CwdProblem::Unsupported=>("CWD_UNSUPPORTED",text(&cfg.language,"此 Agent 暂不支持显式工作目录。","This Agent does not support an explicit working directory.")),
                };
                self.database.queue_route_error(
                    &incoming.message_id,&incoming.sender,&cfg.mail.address,&agent,&cfg.language,
                    &fmt::route_error(&cfg.language,&agent,"",&body,code,reason,
                        text(&cfg.language,"请核对目录后重新发送。","Check the directory before resending.")),&incoming.references,&incoming.subject)?;
                self.outbox_ready.notify_one();
                return Ok("invalid_directory");
            }
        };
        if !cli::supports_execution(&agent) {
            self.database.queue_route_error(
                &incoming.message_id,&incoming.sender,&cfg.mail.address,&agent,&cfg.language,
                &fmt::route_error(&cfg.language,&agent,"",&body,"AGENT_UNSUPPORTED",
                    text(&cfg.language,"EMA 尚未实现此 Agent 的邮件执行适配器。","EMA does not have an email execution adapter for this Agent."),
                    text(&cfg.language,"请使用已支持的 Agent 发起新任务。","Send a new task using a supported Agent.")),&incoming.references,&incoming.subject)?;
            self.outbox_ready.notify_one();
            return Ok("unsupported_runner");
        }
        if agent!="alma" {
        let Some(executable)=cli::resolve(&agent,cfg) else {
            self.database.queue_route_error(
                &incoming.message_id,&incoming.sender,&cfg.mail.address,&agent,&cfg.language,
                &fmt::route_error(&cfg.language, &agent, previous.as_ref().and_then(|s|s.agent_session.as_deref()).unwrap_or(""), &body,
                    "AGENT_NOT_INSTALLED", text(&cfg.language,"本机未找到 Agent 命令。","The Agent CLI was not found on this machine."),
                    text(&cfg.language,"安装或配置 Agent 后，重新发送任务。","Install or configure the Agent, then resend the task.")),&incoming.references,&incoming.subject)?;
            self.outbox_ready.notify_one(); return Ok("not_installed");
        };
        if let Err(error)=agent::availability(&executable).await {
            let reason=format!("{} {}",text(&cfg.language,"Agent 命令未通过可用性检查。","The Agent CLI failed its availability check."),error);
            self.database.queue_route_error(
                &incoming.message_id,&incoming.sender,&cfg.mail.address,&agent,&cfg.language,
                &fmt::route_error(&cfg.language, &agent, "", &body,
                    "AGENT_UNAVAILABLE", &reason,
                    text(&cfg.language,"检查本机 Agent 配置后，重新发送任务。","Check the local Agent configuration, then resend the task.")),&incoming.references,&incoming.subject)?;
            self.outbox_ready.notify_one(); return Ok("unavailable_runner");
        }
        }
        if hook.as_ref().is_some_and(|report|report.native_session.is_empty()) {
            self.database.queue_route_error(&incoming.message_id,&incoming.sender,&cfg.mail.address,&agent,&cfg.language,
                &fmt::route_error(&cfg.language, &agent, "", &body,
                    "SESSION_MISSING", text(&cfg.language,"原报告缺少 Agent 会话 ID，无法续接。","The original report has no Agent session ID and cannot be resumed."),
                    text(&cfg.language,"请在原应用继续，或使用 Agent 前缀发起新任务。","Continue in the original application or send a new task with an Agent prefix.")),&incoming.references,&incoming.subject)?;
            self.outbox_ready.notify_one();
            return Ok("missing_session");
        }
        let first_mail = targeted && previous.is_none() && hook.is_none() && explicit.is_none()
            && first_mail::matches(&incoming.subject,&body);
        let resolution=if let Some(path)=explicit_path {
            workspace::Resolution::Found(path)
        } else if first_mail && agent != "alma" {
            let path = workspace::default_workspace(&self.dir,&cfg.mail.address,&incoming.sender)?;
            workspace::Resolution::Found(path.to_string_lossy().into_owned())
        } else if agent=="alma" {
            workspace::Resolution::Clarify
        } else if let Some(ref session)=previous {
            if let Some(ref cwd)=session.cwd {
                workspace::Resolution::Found(cwd.clone())
            } else if session.project != "_agent_memory" {
                workspace::Resolution::Found(cfg.project(&session.project)?.to_string_lossy().into_owned())
            } else { workspace::resolve(&self.dir,&self.database,cfg,&incoming.subject,&body,if session.agent_session.is_some(){None}else{Some(&incoming.sender)})? }
        } else if let Some(ref report)=hook {
            if let Some(path)=report.cwd.as_deref().and_then(|p|std::fs::canonicalize(p).ok()).filter(|p|p.is_dir()) {
                workspace::Resolution::Found(path.to_string_lossy().into_owned())
            } else {
                // Legacy reports only: current reports carry cwd in hook_context.
                let legacy = report.body.lines().find_map(|line|line.strip_prefix("Project: ").or_else(||line.strip_prefix("项目：")));
                let project = report.cwd.as_deref().and_then(|p|std::path::Path::new(p).file_name()).and_then(|p|p.to_str()).or(legacy).unwrap_or("unknown");
                if project=="unknown" || project=="未提供" || project.trim().is_empty() { workspace::Resolution::Clarify }
                else { workspace::resolve(&self.dir,&self.database,cfg,"project",project,None)? }
            }
        } else { workspace::resolve(&self.dir,&self.database,cfg,&incoming.subject,&body,Some(&incoming.sender))? };
        let cwd=match &resolution { workspace::Resolution::Found(path)=>Some(path.as_str()), workspace::Resolution::Clarify=>None };
        let original = if let Some(ref session)=previous { self.database.pending_prompt(&session.id)? } else { None };
        let prompt = if let Some(ref initial)=original {
            format!("{initial}\n\nDirectory clarification from sender:\n{prompt}")
        } else if first_mail && agent != "alma" { first_mail::PROMPT.to_owned() } else { prompt };
        if let (Some(session),Some(path))=(previous.as_ref(),cwd) {
            self.database.update_cwd(&session.id,path)?;
            self.database.resolve_pending(&session.id)?;
        }
        let enqueue=agent=="alma" || cwd.is_some();
        let stored=self.database.store_inbound(&incoming.message_id,&incoming.sender,previous.as_ref(),&agent,
            &project,&incoming.subject,&prompt,cwd,enqueue,&cfg.mail.address,&body,hook.as_ref(),&cfg.language)?;
        if stored.is_some() { self.outbox_ready.notify_one(); }
        Ok(if stored.is_none() { "duplicate" } else if enqueue { "queued" } else { "awaiting_directory" })
    }
    async fn job_loop(self: Arc<Self>) {
        // The per-Agent limit is enforced transactionally by the database.
        let mut workers=tokio::task::JoinSet::new();
        loop {
            while let Some(result)=workers.try_join_next() {
                if let Err(err)=result { tracing::error!("task worker terminated: {err:#}"); }
            }
            let cfg = self.settings();
            if cfg.mail_configured() && config::secret("mail").is_ok() {
                if let Ok(_activity)=self.begin_activity() {
                    if let Err(err)=self.queue_interrupted_receipts(&cfg) {
                        tracing::warn!("interruption receipt preparation failed: {err:#}");
                    }
                }
                loop {
                    let guard=match self.begin_activity() { Ok(guard)=>guard,Err(_)=>break };
                    let cfg=self.settings();
                    if !cfg.mail_configured() { break; }
                    let job=match self.database.claim_with_limits(&cfg.agent_concurrency) {
                        Ok(Some(job))=>job,
                        Ok(None)=>break,
                        Err(err)=>{tracing::error!("task claim failed: {err:#}");break;}
                    };
                    let gateway=self.clone();
                    let cfg=cfg.clone();
                    workers.spawn(async move {
                        let _activity=guard;
                        if let Err(err)=gateway.execute_claimed(cfg,job).await {
                            tracing::error!("task runner error: {err:#}");
                        }
                    });
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
    #[cfg(test)]
    async fn work_once(&self, cfg: Settings) -> Result<()> {
        let _activity=self.begin_activity()?;
        self.queue_interrupted_receipts(&cfg)?;
        let Some(job)=self.database.claim_with_limits(&cfg.agent_concurrency)? else {return Ok(());};
        self.execute_claimed(cfg,job).await
    }
    /// Local desktop/CLI operation against the currently configured mailbox.
    pub fn interrupt_task(&self,id:&str)->Result<&'static str>{
        let _activity=self.begin_activity()?;
        let cfg=self.settings();
        let status=self.database.request_interrupt(id,&cfg.mail.address,db::interrupt_reason(&cfg.language))?;
        if status=="interrupted"{self.queue_interrupted_receipts(&cfg)?;}
        self.outbox_ready.notify_one();
        Ok(status)
    }
    pub fn task_detail(&self, id: &str) -> Result<Option<db::TaskDetail>> {
        let cfg = self.settings();
        let Some(mut detail) = self.database.task_detail(&cfg.mail.address,id)? else { return Ok(None); };
        if cfg.enabled && detail.task.state == "running" && self.steer_runs.ready(id)
            && detail.task.mailbox.eq_ignore_ascii_case(&cfg.mail.address) && !self.database.cancellation_requested(id)? {
            detail.can_steer = cfg.is_allowed(&self.database.session(&detail.task.session_id)?.owner);
        }
        Ok(Some(detail))
    }

    pub fn steer_task(&self, id: &str, request_id: &str, body: &str) -> Result<SteerStatus> {
        let _activity = self.begin_activity()?;
        let cfg = self.settings();
        let request_id = format!("desktop:{}", uuid::Uuid::parse_str(request_id)?);
        let body = body.trim();
        let error = if body.is_empty() || body.chars().count() > steer::LIMIT { Some(SteerStatus::Malformed) }
            else if !cfg.enabled { Some(SteerStatus::Unavailable) } else { None };
        self.database.add_steer(db::steer::Submission {
            mailbox: &cfg.mail.address, request_id: &request_id, number: None, local_id: Some(id),
            sender: None, body, language: &cfg.language, error,
        }, |job, owner| cfg.is_allowed(owner) && self.steer_runs.ready(job))
    }

    async fn execute_claimed(&self,cfg:Settings,mut job:db::Job)->Result<()> {
        let session = self.database.session(&job.session_id)?;
        if job.prompt != first_mail::PROMPT && session.cwd.as_deref()
            .is_some_and(|cwd|workspace::is_default_workspace(&self.dir,&cfg.mail.address,&session.owner,cwd)) {
            job.prompt.push_str("\n\n");
            job.prompt.push_str(workspace::MEMORY_CONTEXT);
        }
        // One timer for every runner. The execution future wins a simultaneous
        // deadline so an ended job never emits a fresh progress notice.
        let started=tokio::time::Instant::now();
        let mut execution = Box::pin(async {
            if let Some(result) = steer::execute(&self.steer_runs,&self.database,&cfg,&job,&session).await { result }
            else { agent::execute(self.database.clone(),cfg.clone(),job.clone(),session.clone()).await }
        });
        let cancellation=async {
            loop {
                if self.database.cancellation_requested(&job.id)? {return Ok::<(),anyhow::Error>(());}
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        };
        tokio::pin!(cancellation);
        let points=progress::checkpoints(&cfg.progress_minutes);
        let mut next=progress::next_after(&points,0);
        let result=loop {
            let progress_deadline=async move {
                if let Some(minute)=next {tokio::time::sleep_until(started+Duration::from_secs(minute*60)).await;}
                else {std::future::pending::<()>().await;}
            };
            tokio::select! {
                biased;
                cancelled=&mut cancellation => {cancelled?; break None;},
                result=execution.as_mut() => break Some(result),
                _=progress_deadline => {
                    let minute=next.expect("progress deadline requires a checkpoint");
                    let elapsed=started.elapsed().as_secs()/60;
                    if let Err(err)=self.queue_progress(&cfg,&job,elapsed.max(minute)) {
                        tracing::warn!("progress notification failed: {err:#}");
                    }
                    next=progress::next_after(&points,elapsed.max(minute));
                }
            }
        };
        // Native Agent CLI children are configured kill_on_drop; release this
        // execution future before freeing the database running slot. External
        // detached processes or already performed actions cannot be undone.
        drop(execution);
        let steer_end = match &result {
            Some(Err(_)) => SteerStatus::Disconnected,
            _ => SteerStatus::Ended,
        };
        steer::record_end(&self.database,&job.id,steer_end);
        self.outbox_ready.notify_one();
        let (success, report) = match result {
            Some(Ok(message)) => (true, message),
            Some(Err(err)) => (false, format!("{err:#}")),
            None => (false, db::interrupt_reason(&cfg.language).to_owned()),
        };
        if self.database.finish(&job.id, success, &report)? {
            self.queue_interrupted_receipts(&cfg)?;
            return Ok(());
        }
        // Refresh the native session ID learned while running.
        let session = self.database.session(&job.session_id)?;
        let seconds=started.elapsed().as_secs();
        let duration=if cfg.language=="zh-CN"{format!("耗时 {seconds} 秒")}else{format!("Elapsed {seconds}s")};
        let body = fmt::task_report(&cfg.language, &session, &job.id, &duration,
            if success { text(&cfg.language,"完成","Completed") } else { text(&cfg.language,"失败","Failed") },
            &[(if success {text(&cfg.language,"结果","Result")}else{text(&cfg.language,"失败原因","Reason")}, &fmt::excerpt(&report,fmt::RESULT_LIMIT,&cfg.language))],
            "");
        self.database.queue_completed_reply(&job.id,&job.session_id, &cfg.mail.address, &body, &cfg.language)?;
        self.outbox_ready.notify_one();
        Ok(())
    }
    fn queue_interrupted_receipts(&self,cfg:&Settings)->Result<()>{
        if !cfg.enabled{return Ok(());}
        for job in self.database.interrupted_jobs(&cfg.mail.address)? {
            let session=self.database.session(&job.session_id)?;
            if !cfg.is_allowed(&session.owner){continue;}
            let summary=if self.database.cancellation_requested(&job.id)? {db::interrupt_reason(&cfg.language)}
                else{text(&cfg.language,"EMA 上次退出时任务尚未完成。结果未知，未自动重新执行。","EMA exited before this task completed. Result unknown; not restarted automatically.")};
            let body=fmt::task_report(&cfg.language,&session,&job.id,summary,text(&cfg.language,"已中断","Interrupted"),&[],"");
            self.database.queue_interruption_reply(&job.id,&job.session_id,&cfg.mail.address,&body,&cfg.language)?;
            self.outbox_ready.notify_one();
        }
        Ok(())
    }
    fn queue_progress(&self,cfg:&Settings,job:&db::Job,minutes:u64)->Result<()> {
        let live=self.settings();
        if !live.enabled || live.mail.address!=cfg.mail.address{return Ok(());}
        let session=self.database.session(&job.session_id)?;
        let summary=format!("{} {minutes} {}",text(&cfg.language,"任务已运行","Task has run for"),
            text(&cfg.language,"分钟，尚未返回最终结果。","minutes; no final result has returned."));
        let body=fmt::task_report(&cfg.language,&session,&job.id,&summary,text(&cfg.language,"运行中","Running"),
            &[(text(&cfg.language,"说明","Note"),text(&cfg.language,"EMA 仍在等待 Agent 返回；这不是工具活动或完成的证明。","EMA is still waiting for the Agent; this is not evidence of tool activity or completion."))],"");
        self.database.queue_progress_reply(&job.id,&job.session_id,&cfg.mail.address,&body,&cfg.language)?;
        self.outbox_ready.notify_one();
        Ok(())
    }
    async fn outbox_loop(self: Arc<Self>) {
        loop {
            let cfg = self.settings();
            if cfg.mail_configured() && config::secret("mail").is_ok() {
                if let Err(err) = self.flush_outbox(cfg).await {
                    tracing::warn!("outbox failed: {err:#}");
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(10)) => {},
                _ = self.outbox_ready.notified() => {},
            }
        }
    }
    async fn flush_outbox(&self, cfg: Settings) -> Result<()> {
        let _activity = self.begin_activity()?;
        if cfg.mail != self.settings().mail { return Ok(()); }
        let pending = self.database.pending_outbox(true)?;
        if pending.is_empty() { return Ok(()); }
        let pass = config::secret("mail")?;
        for outgoing in pending {
            if !self.database.outbox_is_queued(&outgoing.id)?{continue;}
            let live=self.settings();
            if outgoing.kind=="progress" && (!live.enabled || live.mail.address!=cfg.mail.address || !self.database.progress_is_current(&outgoing.id)?) {continue;}
            if outgoing.kind=="device" && !self.database.device_report_current(
                &outgoing.id,&live.mail.address,&live.presence_recipient,device::report_enabled(&live))? {continue;}
            if outgoing.kind=="query" && !self.database.task_query_current(&outgoing.id,&live.mail.address,
                live.enabled && live.is_allowed(&outgoing.recipient),live.task_query_admins.iter().any(|v|v.eq_ignore_ascii_case(&outgoing.recipient)))?{continue;}
            if outgoing.kind=="steer" && !self.database.steer_receipt_current(&outgoing.id,&live.mail.address,
                live.enabled && live.is_allowed(&outgoing.recipient))? {continue;}
            // Use current validated settings for device and task command reports.
            let mail_config = if matches!(outgoing.kind.as_str(),"device"|"query"|"steer") {live.mail.clone()} else {cfg.mail.clone()};
            let observed_mail = mail_config.clone();
            let sender=mail_config.address.clone();
            let password = pass.clone();
            let id = outgoing.id.clone();
            let attempts = outgoing.attempts;
            let result = tokio::task::spawn_blocking(move ||
                mail::send(&mail_config, &password, &outgoing)).await?;
            self.smtp_delivery_observed(&observed_mail, result.is_ok());
            let error=result.as_ref().err().map(|err|mail::redact_smtp_error(&format!("{err:#}"),&pass));
            self.database.outbox_result(&id,error.as_deref(),attempts,true,&sender)?;
            if let Some(err) = error { tracing::warn!("smtp send failed: {err}"); }
        }
        Ok(())
    }
}
fn reply_text(body: &str) -> String {
    body.lines().take_while(|line| {
        let s=line.trim();
        !(s.starts_with('>') || (s.starts_with('-') && (s.contains("Original Message") || s.contains("原始邮件")))
            || (s.starts_with("On ") && s.ends_with("wrote:"))
            || (s.starts_with('在') && (s.ends_with("写道:") || s.ends_with("写道："))))
    }).collect::<Vec<_>>().join("\n").trim().to_string()
}
#[cfg(test)]
mod mail_regression_tests {
    use super::*;

    fn gateway() -> (Arc<Gateway>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ema-mail-regression-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Settings::default();
        cfg.mail.address = "owner@example.com".into();
        cfg.allowlist = vec![cfg.mail.address.clone()];
        cfg.codex_command = dir.join("missing-codex").to_string_lossy().into_owned();
        cfg.write(&dir).unwrap();
        (Gateway::open(dir.clone()).unwrap(), dir)
    }
    fn incoming(body: &str) -> mail::Incoming {
        mail::Incoming { uid: 1, message_id: "<user-task@example.com>".into(),
            sender: "owner@example.com".into(), subject: "codex Check mail".into(),
            body: body.into(), references: vec![], automated: false, ema_kind: None, ema_message_id: None }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn onboarding_tracks_only_the_matching_first_mail_and_preserves_session_reply() {
        use std::os::unix::fs::PermissionsExt;
        let (gateway, dir) = gateway();
        let fake = dir.join("fake-codex");
        std::fs::write(&fake, r#"#!/bin/sh
if [ "$1" = "--version" ]; then exit 0; fi
[ "$(cat)" = "Reply with just EMA is working. Do not use tools or read, create, or modify files." ] || exit 3
printf '%s\n' '{"type":"thread.started","thread_id":"native-first-mail"}' '{"type":"item.completed","item":{"type":"agent_message","text":"EMA is working"}}' '{"type":"turn.completed"}'
"#).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut cfg = gateway.settings();
        cfg.codex_command = fake.to_string_lossy().into_owned();
        cfg.allowlist.push("trusted@example.com".into());
        let project = dir.join("ema");
        std::fs::create_dir(&project).unwrap();
        cfg.projects.push(config::Project { alias: "ema".into(), path: project });
        let mailbox = &cfg.mail.address;
        let sender = "trusted@example.com";
        let subject = "codex EMA first reply 1e66afd128be41119306d1a1872d01ec";
        let lookup = || gateway.database.first_mail_progress(mailbox, sender, subject, "codex").unwrap();
        assert!(lookup().is_none());
        let mut message = incoming(&format!("EMA-Device: {}\n\nReply with just EMA is working. Do not use tools or read, create, or modify files.", gateway.device_id().unwrap()));
        message.sender = sender.into();
        message.subject = subject.into();
        let fixture = |uid: u32, sender: &str, id: &str| mail::FetchedMail {
            uid, message_id: id.into(), sender: sender.into(), recipient: mailbox.clone(), cc: String::new(),
            references: String::new(), original_date: String::new(), subject: subject.into(),
            body: message.body.clone(), archive_note: String::new(), message: None, problem: "",
        };
        gateway.database.record_incoming(mailbox, 1, &fixture(1,"intruder@example.com","<intruder@test>")).unwrap();
        assert!(lookup().is_none());
        gateway.database.record_incoming(mailbox, 1, &fixture(2,sender,&message.message_id)).unwrap();
        assert_eq!(lookup().unwrap().inbound, "processing");
        let inbound = gateway.on_message(&cfg,message.clone()).await.unwrap();
        assert_eq!(inbound,"queued");
        let session = gateway.database.find_by_references(&[message.message_id.clone()]).unwrap().unwrap();
        assert!(workspace::is_default_workspace(&dir,mailbox,sender,session.cwd.as_deref().unwrap()));
        gateway.database.incoming_result(mailbox, 1, 2, inbound, "").unwrap();
        let queued = lookup().unwrap();
        assert_eq!((queued.inbound.as_str(),queued.task.as_deref(),queued.ack.as_deref()), ("queued",Some("queued"),Some("queued")));
        assert_eq!((queued.session_number,queued.task_number),(Some(1),Some(1)));
        assert_eq!(gateway.on_message(&cfg,message).await.unwrap(),"duplicate");
        let ack = gateway.database.pending_outbox(true).unwrap().pop().unwrap();
        // Simulated delivery. Run the real queue and execution adapter with a local fake CLI.
        gateway.database.outbox_result(&ack.id,None,0,true,mailbox).unwrap();
        gateway.work_once(cfg.clone()).await.unwrap();
        let result = gateway.database.pending_outbox(true).unwrap().pop().unwrap();
        assert!(result.body.contains("EMA is working"));
        let completed = lookup().unwrap();
        assert!(completed.started);
        assert_eq!(completed.task.as_deref(),Some("completed"));
        assert_eq!(completed.ack.as_deref(),Some("sent"));
        assert_eq!(completed.result.as_deref(),Some("queued"));
        gateway.database.outbox_result(&result.id,Some("synthetic SMTP error"),0,true,mailbox).unwrap();
        assert_eq!(lookup().unwrap().result_attempts,Some(1));
        gateway.database.outbox_result(&result.id,None,1,true,mailbox).unwrap();
        assert_eq!(lookup().unwrap().result.as_deref(),Some("sent"));
        assert!(gateway.database.first_mail_progress("other@example.com",sender,subject,"codex").unwrap().is_none());

        let mut reply = incoming("Reply with a second confirmation.");
        reply.sender = sender.into();
        reply.subject = format!("Re: {subject}");
        reply.message_id = "<onboarding-continuation@test>".into();
        reply.references = vec![result.message_id];
        assert_eq!(gateway.on_message(&cfg,reply).await.unwrap(),"queued");
        let resumed = gateway.database.task_list(mailbox,"T2","all",0).unwrap().rows.pop().unwrap();
        assert_eq!(resumed.session_number,Some(1));
        assert_eq!(resumed.number,Some(2));
        assert_eq!(lookup().unwrap().task_number,Some(1));
        drop(gateway);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn onboarding_pause_blocks_manual_poll_and_persists_with_last_success() {
        let (gateway, dir) = gateway();
        let mailbox = gateway.settings().mail.address;
        gateway.database.set_cursor(&mailbox,42,1).unwrap();
        gateway.database.mark_mail_poll_success(&mailbox).unwrap();
        assert!(gateway.receiving_status().unwrap().last_successful_poll.is_some());
        gateway.set_receiving_paused(true).await.unwrap();
        assert!(gateway.receive_mail_now().await.unwrap_err().to_string().contains("暂停"));
        assert_eq!(gateway.database.cursor(&mailbox).unwrap(),(42,1));
        drop(gateway);
        let reopened = Gateway::open(dir.clone()).unwrap();
        let status = reopened.receiving_status().unwrap();
        assert!(status.paused && status.last_successful_poll.is_some());
        assert_eq!(status.imap,None);
        reopened.set_receiving_paused(false).await.unwrap();
        assert!(!reopened.receiving_status().unwrap().paused);
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn natural_language_project_inventory_uses_default_workspace_and_memory() {
        use std::os::unix::fs::PermissionsExt;
        let (gateway,dir)=gateway();
        let fake=dir.join("fake-codex");
        std::fs::write(&fake,"#!/bin/sh\nif [ \"$1\" = --version ]; then exit 0; fi\n/bin/cat > task-input.txt\nprintf '%s\\n' '{\"type\":\"thread.started\",\"thread_id\":\"native-default-session\"}' '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"inventory OK\"}}' '{\"type\":\"turn.completed\"}'\n").unwrap();
        std::fs::set_permissions(&fake,std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut cfg=gateway.settings();
        cfg.codex_command=fake.to_string_lossy().into_owned();
        let mut message=incoming("请盘点常用服务器项目和仓库，只汇总用途。");
        message.subject="codex 盘点常用服务器项目".into();
        assert_eq!(gateway.on_message(&cfg,message.clone()).await.unwrap(),"queued");
        let session=gateway.database.find_by_references(&[message.message_id.clone()]).unwrap().unwrap();
        let cwd=std::path::PathBuf::from(session.cwd.as_ref().unwrap());
        assert!(cwd.join("AGENTS.md").is_file()&&cwd.join("MEMORY.md").is_file());
        for ack in gateway.database.pending_outbox(true).unwrap(){
            gateway.database.outbox_result(&ack.id,None,0,true,&cfg.mail.address).unwrap();
        }
        gateway.work_once(cfg.clone()).await.unwrap();
        let prompt=std::fs::read_to_string(cwd.join("task-input.txt")).unwrap();
        assert!(prompt.contains("请盘点常用服务器项目")&&prompt.contains("AGENTS.md")&&prompt.contains("MEMORY.md"));
        let result=gateway.database.pending_outbox(true).unwrap().into_iter().find(|m|m.kind=="result").unwrap();
        assert!(result.body.contains("S1 · T1")&&result.body.contains("inventory OK"));
        let mut second=incoming("另一条普通任务");
        second.message_id="<second-default@test>".into();
        second.subject="codex General request".into();
        assert_eq!(gateway.on_message(&cfg,second.clone()).await.unwrap(),"queued");
        let second_session=gateway.database.find_by_references(&[second.message_id]).unwrap().unwrap();
        assert_eq!(session.cwd,second_session.cwd);
        let mut reply=incoming("继续任务");
        reply.message_id="<default-reply@test>".into();
        let alias="<tencent_rewritten@test>";
        let mut echo=incoming(&result.body);
        echo.message_id=alias.into();
        echo.ema_message_id=Some(result.message_id);
        assert_eq!(gateway.on_message(&cfg,echo).await.unwrap(),"echo");
        reply.references=vec![alias.into()];
        reply.subject="Re: codex 盘点常用服务器项目".into();
        assert_eq!(gateway.on_message(&cfg,reply.clone()).await.unwrap(),"queued");
        assert_eq!(gateway.on_message(&cfg,reply).await.unwrap(),"duplicate");
        let task=gateway.database.task_list(&cfg.mail.address,"T3","all",0).unwrap().rows.pop().unwrap();
        assert_eq!(task.session_id,session.id);
        assert_eq!(task.session_number,Some(1));
        assert!(gateway.database.pending_outbox(true).unwrap().iter().any(|m|m.kind=="resume_ack"&&m.body.contains("S1 · T3")));
        let mut same_name=cfg.clone();
        let a=dir.join("a").join("ema-test-ambiguous-xyz");
        let b=dir.join("b").join("ema-test-ambiguous-xyz");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        same_name.projects=vec![config::Project{alias:"a".into(),path:a},config::Project{alias:"b".into(),path:b}];
        let mut ambiguous=incoming("Inspect ema-test-ambiguous-xyz");
        ambiguous.message_id="<ambiguous-default@test>".into();
        assert_eq!(gateway.on_message(&same_name,ambiguous).await.unwrap(),"awaiting_directory");
        drop(gateway);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn explicit_directory_pins_task_and_rejects_mismatched_reply() {
        use std::os::unix::fs::PermissionsExt;
        let (gateway,dir)=gateway();
        let a=dir.join("first").join("ema");
        let b=dir.join("second").join("ema");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let mut cfg=gateway.settings();
        cfg.language="en".into();
        cfg.projects=vec![config::Project{alias:"first".into(),path:a.clone()},config::Project{alias:"second".into(),path:b.clone()}];
        let fake=dir.join("fake-codex");
        std::fs::write(&fake,"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake,std::fs::Permissions::from_mode(0o700)).unwrap();
        cfg.codex_command=fake.to_string_lossy().into_owned();

        let mut mail=incoming(&format!("EMA-Device: {}\n工作目录：{}\nCheck source",gateway.device_id().unwrap(),a.display()));
        mail.subject="codex inspect ema".into();
        assert_eq!(gateway.on_message(&cfg,mail.clone()).await.unwrap(),"queued");
        let page=gateway.database.task_list(&cfg.mail.address,"","all",0).unwrap();
        assert_eq!(page.rows.len(),1);
        let detail=gateway.database.task_detail(&cfg.mail.address,&page.rows[0].id).unwrap().unwrap();
        assert_eq!(detail.task.cwd.as_deref(),Some(a.canonicalize().unwrap().to_str().unwrap()));
        assert!(!detail.instruction.contains("工作目录："));
        assert!(!detail.instruction.contains("EMA-Device:"));

        let mut reply=incoming(&format!("EMA-Cwd: {}\nContinue",b.display()));
        reply.message_id="<cwd-conflicting-reply@test>".into();
        reply.references=vec![mail.message_id.clone()];
        reply.subject="Re: codex inspect ema".into();
        assert_eq!(gateway.on_message(&cfg,reply).await.unwrap(),"invalid_directory");
        let mut missing=incoming("EMA-Cwd: relative/path\nDo not run");
        missing.message_id="<cwd-invalid@test>".into();
        assert_eq!(gateway.on_message(&cfg,missing).await.unwrap(),"invalid_directory");
        let p=gateway.database.task_list(&cfg.mail.address,"","all",0).unwrap();
        assert_eq!(p.rows.len(),1);
        let out=gateway.database.pending_outbox(true).unwrap();
        assert!(out.iter().any(|m|m.body.contains("CWD_SESSION_MISMATCH")));
        assert!(out.iter().any(|m|m.body.contains("CWD_INVALID")));
        drop(gateway);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn task_query_timeline_uses_inbox_and_smtp_records() {
        let (gateway,dir)=gateway();
        let cfg=gateway.settings();
        let msg=incoming("Test timing");
        let fetched=mail::FetchedMail {uid:1,message_id:msg.message_id.clone(),sender:msg.sender.clone(),
            recipient:cfg.mail.address.clone(),cc:String::new(),references:String::new(),
            original_date:"Tue, 29 Dec 2026 13:00:00 +0000".into(),subject:msg.subject.clone(),body:msg.body.clone(),
            archive_note:String::new(),message:None,problem:""};
        gateway.database.record_incoming(&cfg.mail.address,1,&fetched).unwrap();
        let session=gateway.database.store_inbound(&msg.message_id,&msg.sender,None,"codex","_agent_memory",
            &msg.subject,&msg.body,Some(dir.to_str().unwrap()),true,&cfg.mail.address,&msg.body,None,"en").unwrap().unwrap();
        let ack=gateway.database.pending_outbox(true).unwrap().into_iter().find(|m|m.kind=="new_task_ack").unwrap();
        gateway.database.outbox_result(&ack.id,None,0,true,&cfg.mail.address).unwrap();
        let job=gateway.database.claim().unwrap().unwrap();
        gateway.database.finish(&job.id,true,"Done").unwrap();
        gateway.database.queue_completed_reply(&job.id,&session,&cfg.mail.address,"Done","en").unwrap();
        let result=gateway.database.pending_outbox(true).unwrap().into_iter().find(|m|m.kind=="result").unwrap();
        gateway.database.outbox_result(&result.id,None,0,true,&cfg.mail.address).unwrap();
        // Fixed offsets make the stage assertions independent of execution speed.
        {
            let conn=gateway.database.0.lock().unwrap();
            conn.execute("UPDATE mail_inbox SET created_at=1798549210 WHERE message_id=?1",[&msg.message_id]).unwrap();
            conn.execute("UPDATE jobs SET created_at=1798549212,started_at=1798549218,completed_at=1798549258 WHERE id=?1",[&job.id]).unwrap();
            conn.execute("UPDATE outbox SET sent_at=1798549215 WHERE id=?1",[&ack.id]).unwrap();
            conn.execute("UPDATE outbox SET created_at=1798549259,sent_at=1798549264 WHERE id=?1",[&result.id]).unwrap();
        }
        gateway.database.queue_task_query("<timing-query@test>",&cfg.mail.address,&msg.sender,"EMA Task 1",
            crate::task_query::Query::One(1),false,"en").unwrap();
        let out=gateway.database.pending_outbox(true).unwrap().into_iter().find(|m|m.kind=="query").unwrap();
        for value in ["Local routing: 2s","Acknowledgment send: 3s","Wait after acknowledgment: 3s",
            "Agent execution: 40s","Result preparation: 1s","Result delivery to SMTP: 5s"]{
            assert!(out.body.contains(value),"{}",out.body);
        }
        assert!(out.body.contains("Sender time (unverified email Date)"));
        assert!(out.body.contains("SMTP acceptance does not guarantee recipient delivery"));
        assert_eq!(gateway.database.stats().unwrap().total_sessions,1);
        drop(gateway);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn interrupt_mail_is_device_owner_scoped_idempotent_and_never_starts_queued_task(){
        let (gateway,dir)=gateway();
        let mut cfg=gateway.settings();
        cfg.enabled=true;
        cfg.language="en".into();
        cfg.allowlist.push("other@example.com".into());
        let owner=cfg.mail.address.clone();
        let sid=gateway.database.store_inbound("<cancel-first@test>",&owner,None,"pi","_agent_memory",
            "pi First","Do it",Some(dir.to_str().unwrap()),true,&owner,"Do it",None,"en").unwrap().unwrap();
        let session=gateway.database.session(&sid).unwrap();
        gateway.database.store_inbound("<cancel-next@test>",&owner,Some(&session),"pi","_agent_memory",
            "Re: pi First","Next",Some(dir.to_str().unwrap()),true,&owner,"Next",None,"en").unwrap();
        let mut q=incoming("");
        q.subject="EMA Cancel #1".into();
        q.message_id="<cancel-missing-device@test>".into();
        assert_eq!(gateway.on_message(&cfg,q.clone()).await.unwrap(),"task_query");
        q.body="EMA-Device: another-device".into();q.message_id="<cancel-wrong-device@test>".into();
        assert_eq!(gateway.on_message(&cfg,q.clone()).await.unwrap(),"wrong_device");
        q.body=format!("EMA-Device: {}",gateway.device_id().unwrap());
        q.message_id="<cancel-not-owner@test>".into();q.sender="other@example.com".into();
        assert_eq!(gateway.on_message(&cfg,q.clone()).await.unwrap(),"task_query");
        q.sender=owner.clone();
        q.subject="EMA Cancel S1".into();q.message_id="<cancel-session-number@test>".into();
        assert_eq!(gateway.on_message(&cfg,q.clone()).await.unwrap(),"task_query");
        assert_eq!(gateway.database.stats().unwrap().pending_jobs,2);
        q.subject="EMA Cancel #1".into();q.message_id="<cancel-ok@test>".into();
        assert_eq!(gateway.on_message(&cfg,q.clone()).await.unwrap(),"task_query");
        assert_eq!(gateway.on_message(&cfg,q.clone()).await.unwrap(),"task_query");
        let first=gateway.database.task_id_for_number(&owner,1).unwrap().unwrap();
        let detail=gateway.database.task_detail(&owner,&first).unwrap().unwrap();
        assert_eq!(detail.task.state,"interrupted");
        assert!(detail.task.started_at.is_none());
        assert!(detail.mail.iter().any(|v|v.kind=="new_task_ack"&&v.state=="cancelled"));
        gateway.queue_interrupted_receipts(&cfg).unwrap();
        gateway.queue_interrupted_receipts(&cfg).unwrap();
        let pending=gateway.database.pending_outbox(true).unwrap();
        assert_eq!(pending.iter().filter(|v|v.kind=="result").count(),1);
        assert_eq!(pending.iter().filter(|v|v.kind=="query"&&v.in_reply_to=="<cancel-ok@test>").count(),1);
        for ack in pending.iter().filter(|r|r.kind=="resume_ack"){
            gateway.database.outbox_result(&ack.id,None,0,true,&owner).unwrap();
        }
        let next=gateway.database.claim().unwrap().unwrap();
        assert_eq!(next.id,gateway.database.task_id_for_number(&owner,2).unwrap().unwrap());
        gateway.database.finish(&next.id,true,"done").unwrap();
        q.subject="EMA Interrupt T2".into();q.message_id="<cancel-t-terminal@test>".into();
        assert_eq!(gateway.on_message(&cfg,q).await.unwrap(),"task_query");
        assert!(gateway.database.pending_outbox(true).unwrap().iter().any(|r|
            r.in_reply_to=="<cancel-t-terminal@test>" && r.body.contains("S1 · T2 · Task already ended")));
        assert_eq!(gateway.database.request_interrupt(&next.id,&owner,"interrupt").unwrap(),"terminal");
        assert!(gateway.database.claim().unwrap().is_none());
        drop(gateway);std::fs::remove_dir_all(dir).unwrap();
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn interrupt_running_native_process_with_terminal_receipt(){
        use std::os::unix::fs::PermissionsExt;
        let (gateway,dir)=gateway();
        let fake=dir.join("fake-codex");
        std::fs::write(&fake,"#!/bin/sh\nif [ \"$1\" = --version ]; then exit 0; fi\n/bin/cat >/dev/null\necho $$ > child-pid.txt\nexec /bin/sleep 60\n").unwrap();
        std::fs::set_permissions(&fake,std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut cfg=gateway.settings();
        cfg.enabled=true;
        cfg.language="en".into();
        cfg.codex_command=fake.to_string_lossy().into_owned();
        let owner=cfg.mail.address.clone();
        gateway.database.store_inbound("<running-cancel@test>",&owner,None,"codex","_agent_memory",
            "codex Run","Do it",Some(dir.to_str().unwrap()),true,&owner,"Do it",None,"en").unwrap();
        for ack in gateway.database.pending_outbox(true).unwrap(){
            gateway.database.outbox_result(&ack.id,None,0,true,&owner).unwrap();
        }
        let job=gateway.database.claim().unwrap().unwrap();
        let job_id=job.id.clone();
        let runner=gateway.clone();
        let run_cfg=cfg.clone();
        let worker=tokio::spawn(async move{runner.execute_claimed(run_cfg,job).await});
        let marker=dir.join("child-pid.txt");
        for _ in 0..100{
            if marker.is_file(){break;}
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let pid=std::fs::read_to_string(marker).unwrap();
        assert_eq!(gateway.database.request_interrupt(&job_id,&owner,db::interrupt_reason("en")).unwrap(),"requested");
        // The slot remains held until the execution worker observes cancellation.
        assert_eq!(gateway.database.task_detail(&owner,&job_id).unwrap().unwrap().task.state,"running");
        tokio::time::timeout(Duration::from_secs(5),worker).await.unwrap().unwrap().unwrap();
        assert_eq!(gateway.database.task_detail(&owner,&job_id).unwrap().unwrap().task.state,"interrupted");
        for _ in 0..100{
            if !std::process::Command::new("kill").args(["-0",pid.trim()]).output().unwrap().status.success(){break;}
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!std::process::Command::new("kill").args(["-0",pid.trim()]).output().unwrap().status.success());
        assert_eq!(gateway.database.pending_outbox(true).unwrap().iter().filter(|v|v.kind=="result").count(),1);
        drop(gateway);std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn task_queries_are_numbered_scoped_and_not_agent_jobs(){
        let (gateway,dir)=gateway();
        let mut cfg=gateway.settings();
        cfg.enabled=true;
        cfg.language="en".into();
        cfg.allowlist.push("other@example.com".into());
        let owner=cfg.mail.address.clone();
        let s1=gateway.database.store_inbound("<one@test>",&owner,None,"pi","_agent_memory",
            "pi First","Do it",Some(dir.to_str().unwrap()),true,&owner,"Do it",None,"en").unwrap().unwrap();
        assert!(gateway.database.store_inbound("<one@test>",&owner,None,"pi","_agent_memory",
            "pi First","Do it",Some(dir.to_str().unwrap()),true,&owner,"Do it",None,"en").unwrap().is_none());
        gateway.database.store_inbound("<two@test>",&owner,None,"codex","_agent_memory",
            "codex Second","Do it",Some(dir.to_str().unwrap()),true,&owner,"Do it",None,"en").unwrap();
        gateway.database.store_inbound("<other@test>","other@example.com",None,"pi","_agent_memory",
            "pi PrivateOther","Do it",Some(dir.to_str().unwrap()),true,&owner,"Do it",None,"en").unwrap();
        gateway.database.store_inbound("<different@test>",&owner,None,"pi","_agent_memory",
            "pi DifferentMailbox","Do it",Some(dir.to_str().unwrap()),true,"different@example.com","Do it",None,"en").unwrap();
        let mut q=incoming("");
        q.message_id="<query@test>".into();
        q.sender=owner.clone();
        q.subject="EMA Tasks".into();
        assert_eq!(gateway.on_message(&cfg,q.clone()).await.unwrap(),"task_query");
        assert_eq!(gateway.on_message(&cfg,q.clone()).await.unwrap(),"task_query");
        let out=gateway.database.pending_outbox(true).unwrap();
        let query=out.iter().filter(|r|r.kind=="query").collect::<Vec<_>>();
        assert_eq!(query.len(),1);
        assert!(query[0].body.contains("S1 · T1 · PI")&&query[0].body.contains("S2 · T2 · CODEX"));
        assert!(!query[0].body.contains("PrivateOther")&&!query[0].body.contains("DifferentMailbox"));
        assert_eq!(gateway.database.stats().unwrap().pending_jobs,4);
        assert!(out.iter().any(|r|r.body.starts_with("S1 · T1 · Queued · PI")));
        // A query while a real Agent job is running still returns immediately, and
        // a follow-up in the same native session gets its own unique task number.
        for ack in out.iter().filter(|r|r.kind=="new_task_ack"){
            gateway.database.outbox_result(&ack.id,None,0,true,&owner).unwrap();
        }
        let job=gateway.database.claim().unwrap().unwrap();
        q.message_id="<query-one@test>".into();q.subject="EMA Task #1".into();
        assert_eq!(gateway.on_message(&cfg,q.clone()).await.unwrap(),"task_query");
        assert!(gateway.database.pending_outbox(true).unwrap().iter().any(|r|r.kind=="query"&&r.body.contains("S1 · T1 · PI · Running")));
        gateway.database.finish(&job.id,true,"OK").unwrap();
        let session=gateway.database.session(&s1).unwrap();
        gateway.database.store_inbound("<follow@test>",&owner,Some(&session),"pi","_agent_memory",
            "Re: pi First","Continue",Some(dir.to_str().unwrap()),true,&owner,"Continue",None,"en").unwrap();
        drop(gateway);
        let reopened=Gateway::open(dir.clone()).unwrap();
        let mut q2=q.clone();q2.message_id="<query-history@test>".into();q2.subject="EMA Tasks History".into();
        assert_eq!(reopened.on_message(&cfg,q2.clone()).await.unwrap(),"task_query");
        q2.message_id="<query-session@test>".into();q2.subject="EMA Session S1".into();
        assert_eq!(reopened.on_message(&cfg,q2.clone()).await.unwrap(),"task_query");
        q2.message_id="<query-T@test>".into();q2.subject="EMA Status T4".into();
        assert_eq!(reopened.on_message(&cfg,q2).await.unwrap(),"task_query");
        let out=reopened.database.pending_outbox(true).unwrap();
        assert!(out.iter().any(|r|r.body.starts_with("S1 · T4 · Queued · PI")));
        assert!(out.iter().any(|r|r.kind=="query"&&r.body.contains("S1 · T1 · PI · Completed")&&r.body.contains("S1 · T4 · PI")));
        let by_session=out.iter().find(|r|r.in_reply_to=="<query-session@test>").unwrap();
        assert!(by_session.body.contains("S1 · T1")&&by_session.body.contains("S1 · T4"));
        assert!(!by_session.body.contains("S2 · T2")&&!by_session.body.contains("DifferentMailbox"));
        let by_task=out.iter().find(|r|r.in_reply_to=="<query-T@test>").unwrap();
        assert!(by_task.body.contains("S1 · T4")&&!by_task.body.contains("S1 · T1"));
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn task_workspace_groups_by_job_and_keeps_mailbox_scope(){
        let (gateway,dir)=gateway();
        let db=&gateway.database;
        let owner="owner@example.com";
        let session_id=db.store_inbound("<ui-first@test>",owner,None,"pi","_agent_memory","pi Same",
           "First prompt",Some(dir.to_str().unwrap()),true,owner,"First prompt",None,"en").unwrap().unwrap();
        let session=db.session(&session_id).unwrap();
        db.store_inbound("<ui-next@test>",owner,Some(&session),"pi","_agent_memory","Re: pi Same",
           "Second prompt",Some(dir.to_str().unwrap()),true,owner,"Second prompt",None,"en").unwrap();
        db.store_inbound("<ui-other@test>",owner,None,"codex","_agent_memory","pi Same",
           "Other mailbox",Some(dir.to_str().unwrap()),true,"other@example.com","Other mailbox",None,"en").unwrap();
        for ack in db.pending_outbox(true).unwrap(){db.outbox_result(&ack.id,None,0,true,owner).unwrap();}
        let job=db.claim().unwrap().unwrap();
        db.queue_progress_reply(&job.id,&job.session_id,owner,"Progress","en").unwrap();
        db.finish(&job.id,true,"Done").unwrap();
        db.queue_completed_reply(&job.id,&job.session_id,owner,"Done","en").unwrap();
        let list=db.task_list(owner,"","all",0).unwrap();
        assert_eq!(list.rows.len(),2);
        assert_eq!((list.queued,list.completed),(1,1));
        let groups=db.task_groups(owner,"T1","all",0).unwrap();
        assert_eq!(groups.groups.len(),1);
        let latest=&groups.groups[0].latest;
        assert_eq!((latest.session_number,latest.number),(Some(1),Some(2)));
        assert_eq!(latest.state,"queued");
        let rows=db.session_tasks(owner,&latest.id,"S1","all",0).unwrap();
        assert_eq!(rows.iter().map(|r|r.number).collect::<Vec<_>>(),vec![Some(2),Some(1)]);
        assert!(db.session_tasks("other@example.com",&latest.id,"","all",0).unwrap().is_empty());
        assert_eq!(db.task_list(owner,"#1","all",0).unwrap().rows.len(),1);
        let detail=db.task_detail(owner,&job.id).unwrap().unwrap();
        assert_eq!(detail.instruction,"First prompt");
        assert_eq!(detail.result.as_deref(),Some("Done"));
        assert_eq!(detail.related.len(),1);
        assert!(detail.mail.iter().any(|m|m.kind=="new_task_ack"));
        assert!(detail.mail.iter().any(|m|m.kind=="result" && m.body.contains("S1 · T1 · Done")));
        assert!(detail.mail.iter().all(|m|!m.body.contains("Second prompt")));
        assert!(db.task_detail("other@example.com",&job.id).unwrap().is_none());
        drop(gateway);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn progress_coalesces_unsent_notices_and_interruption_is_queued_once(){
        let (gateway,dir)=gateway();
        let mut cfg=gateway.settings();
        cfg.enabled=true;
        cfg.language="en".into();
        gateway.database.store_inbound("<progress@test>",&cfg.mail.address,None,"pi","_agent_memory",
            "Task","Read",Some(dir.to_str().unwrap()),true,&cfg.mail.address,"Read",None,"en").unwrap();
        for ack in gateway.database.pending_outbox(true).unwrap(){
            gateway.database.outbox_result(&ack.id,None,1,true,&cfg.mail.address).unwrap();
        }
        let job=gateway.database.claim().unwrap().unwrap();
        let s=gateway.database.session(&job.session_id).unwrap();
        gateway.database.queue_progress_reply(&job.id,&job.session_id,&cfg.mail.address,"five","en").unwrap();
        let first=gateway.database.pending_outbox(true).unwrap().remove(0);
        gateway.database.queue_progress_reply(&job.id,&job.session_id,&cfg.mail.address,"twenty","en").unwrap();
        let rows=gateway.database.pending_outbox(true).unwrap();
        assert_eq!(rows.len(),1);
        assert_eq!(rows[0].subject,"Re: Task");
        assert_eq!(rows[0].in_reply_to,"<progress@test>");
        assert!(rows[0].body.contains("twenty"));
        assert!(!gateway.database.progress_is_current(&first.id).unwrap());
        assert_eq!(s.last_mid,gateway.database.session(&job.session_id).unwrap().last_mid);
        // An interrupted process is never retried. On reopen a single result receipt is queued.
        drop(gateway);
        let reopened=Gateway::open(dir.clone()).unwrap();
        assert!(reopened.database.pending_outbox(true).unwrap().is_empty());
        reopened.queue_interrupted_receipts(&cfg).unwrap();
        reopened.queue_interrupted_receipts(&cfg).unwrap();
        let rows=reopened.database.pending_outbox(true).unwrap();
        assert_eq!(rows.len(),1);
        assert!(rows[0].body.contains("Interrupted"));
        assert!(reopened.database.claim().unwrap().is_none());
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn device_hello_status_and_target_guard_do_not_create_jobs() {
        let (gateway,dir)=gateway();
        let id=gateway.device_id().unwrap();
        assert_eq!(id,gateway.device_id().unwrap());
        let mut cfg=gateway.settings();
        cfg.mail.username=cfg.mail.address.clone();
        cfg.mail.imap_host="imap.example.com".into();
        cfg.mail.smtp_host="smtp.example.com".into();
        cfg.enabled=true;
        cfg.device_name="Test Mac".into();
        cfg.presence_recipient="owner@example.com".into();
        gateway.save(cfg.clone()).unwrap();
        // Exercise the post-poll entry point without touching any real mailbox.
        gateway.report_ready(&cfg).unwrap();
        gateway.report_ready(&cfg).unwrap();
        let rows=gateway.database.pending_outbox(true).unwrap();
        assert_eq!(rows.len(),1);
        assert_eq!(rows[0].kind,"device");
        assert!(rows[0].body.contains(&id)&&rows[0].body.contains("Test Mac"));
        let mut wrong=incoming("EMA-Device: wrong-id\nPlease run a task");
        assert_eq!(gateway.on_message(&cfg,wrong.clone()).await.unwrap(),"wrong_device");
        wrong.subject=format!("EMA Status {id}");
        wrong.body="Do not execute any body text".into();
        assert_eq!(gateway.on_message(&cfg,wrong.clone()).await.unwrap(),"device_status");
        assert_eq!(gateway.on_message(&cfg,wrong).await.unwrap(),"device_status");
        assert_eq!(gateway.database.pending_outbox(true).unwrap().len(),2);
        assert_eq!(gateway.stats().unwrap().total_sessions,0);
        let mut outsider=incoming("");
        outsider.sender="unapproved@example.com".into();
        outsider.subject=format!("EMA Status {id}");
        assert_eq!(gateway.on_message(&cfg,outsider).await.unwrap(),"unauthorized");
        // Disabling contact cancels its unsent reports and does not expand dispatch rights.
        cfg.presence_recipient.clear();
        gateway.save(cfg.clone()).unwrap();
        assert!(gateway.database.pending_outbox(true).unwrap().is_empty());
        drop(gateway);
        let reopened=Gateway::open(dir.clone()).unwrap();
        assert_eq!(reopened.device_id().unwrap(),id);
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn updater_excludes_active_work_and_blocks_new_work_until_released() {
        let (gateway, dir) = gateway();
        let activity = gateway.begin_activity().unwrap();
        assert!(gateway.prepare_update().is_err(), "must not interrupt active mail work");
        drop(activity);
        let installation = gateway.prepare_update().unwrap();
        assert!(gateway.begin_activity().is_err());
        assert!(gateway.prepare_update().is_err());
        let cfg = gateway.settings();
        assert!(gateway.receive_mail_now().await.is_err());
        assert!(gateway.work_once(cfg.clone()).await.is_err());
        assert!(gateway.flush_outbox(cfg).await.is_err());
        assert_eq!(gateway.reply_to_mail("missing", "invalid", "test").await.unwrap_err().to_string(),
            gateway.begin_activity().unwrap_err().to_string());
        drop(installation);
        assert!(gateway.begin_activity().is_ok(), "failed/cancelled install must allow work again");
        drop(gateway);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn automatic_mail_waits_for_configuration_and_wakes_on_save_in_isolated_process() {
        let dir = std::env::temp_dir().join(format!("ema-auto-loop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "mail_regression_tests::automatic_mail_loop_probe", "--nocapture"])
            .env("EMA_AUTO_LOOP_TEST_DIR", &dir).env("HOME", &dir).env("USERPROFILE", &dir)
            .env("EMA_MAIL_PASSWORD", "fake-mail-password")
            .output().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    }
    #[tokio::test]
    #[ignore = "run only by isolated parent with fake credentials and loopback IMAP"]
    async fn automatic_mail_loop_probe() {
        let dir = PathBuf::from(std::env::var_os("EMA_AUTO_LOOP_TEST_DIR").unwrap());
        let gateway = Gateway::open(dir).unwrap();
        let mut cfg = gateway.settings();
        cfg.poll_seconds = 3600;
        cfg.codex_command = "/nonexistent/ema-test-codex".into();
        gateway.save(cfg.clone()).unwrap();
        gateway.database.store_inbound("<auto-test@localhost>", "owner@example.com", None,
            "codex", "_agent_memory", "Test", "synthetic test job", None, true,
            "", "synthetic test job", None, "en").unwrap();
        let mail = tokio::spawn(gateway.clone().mail_loop());
        let jobs = tokio::spawn(gateway.clone().job_loop());
        let outbox = tokio::spawn(gateway.clone().outbox_loop());
        tokio::time::sleep(Duration::from_millis(50)).await;
        let stats = gateway.stats().unwrap();
        assert_eq!(stats.pending_jobs, 1, "unconfigured startup must not claim work");
        assert_eq!(stats.running_jobs, 0);
        assert_eq!(gateway.database.pending_outbox(true).unwrap()[0].attempts, 0);
        assert_eq!(gateway.database.cursor("").unwrap(), (0, 0));
        jobs.abort(); outbox.abort();
        let _ = jobs.await; let _ = outbox.await;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        cfg.mail.address = "owner@example.com".into();
        cfg.mail.username = cfg.mail.address.clone();
        cfg.mail.imap_host = "127.0.0.1".into();
        cfg.mail.imap_port = listener.local_addr().unwrap().port();
        cfg.mail.smtp_host = "smtp.invalid".into();
        cfg.enabled = false; // Old clients cannot pause receiving when saving.
        let update = gateway.prepare_update().unwrap();
        gateway.save(cfg.clone()).unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err(),
            "saving complete settings must not bypass the updater gate");
        drop(update);
        gateway.save(cfg).unwrap();
        let (socket, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept()).await
            .expect("save must wake the poll immediately, not after the one-hour interval").unwrap();
        drop(socket); // End the synthetic TLS attempt without any real mailbox.
        mail.abort();
        let _ = mail.await;
    }
    #[tokio::test]
    async fn manual_receive_waits_for_mailbox_configuration() {
        let (gateway, dir) = gateway();
        let error = gateway.receive_mail_now().await.unwrap_err();
        assert!(error.to_string().contains("Configure mailbox"));
        assert!(gateway.database.pending_outbox(true).unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn allowlisted_self_mail_reaches_codex_routing() {
        let (gateway, dir) = gateway();
        assert_eq!(gateway.on_message(&gateway.settings(), incoming("Only read.")).await.unwrap(), "not_installed");
        let outgoing = gateway.database.pending_outbox(true).unwrap();
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].kind, "error");
        assert!(outgoing[0].body.contains("AGENT_NOT_INSTALLED"));
        assert_eq!(gateway.database.stats().unwrap().total_sessions, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn openclaw_mail_is_rejected_before_creating_a_task() {
        let (gateway, dir) = gateway();
        let mut message = incoming("Only read.");
        message.subject = "openclaw Connectivity test".into();
        let cfg = gateway.settings();
        assert_eq!(gateway.on_message(&cfg, message).await.unwrap(), "unsupported_runner");
        let outgoing = gateway.database.pending_outbox(true).unwrap();
        assert_eq!(outgoing.len(), 1);
        assert!(outgoing[0].body.contains("AGENT_UNSUPPORTED"));
        assert_eq!(gateway.database.stats().unwrap().total_sessions, 0);
        drop(gateway);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn empty_body_task_routes_like_normal() {
        let (gateway, dir) = gateway();
        let message = incoming("");
        let fetched = mail::FetchedMail { uid: 1, message_id: message.message_id.clone(),
            sender: message.sender.clone(), recipient: message.sender.clone(), cc: String::new(),
            references: String::new(), original_date: String::new(), subject: message.subject.clone(),
            body: String::new(), archive_note: String::new(), message: None, problem: "" };
        gateway.database.record_incoming(&message.sender, 1, &fetched).unwrap();
        // An empty body is not a reason to refuse: the subject still carries the
        // instruction, so routing proceeds exactly like any other task.
        let status = gateway.on_message(&gateway.settings(), message).await.unwrap();
        assert_eq!(status, "not_installed");
        let outgoing = gateway.database.pending_outbox(true).unwrap();
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].kind, "error");
        assert!(outgoing[0].body.contains("AGENT_NOT_INSTALLED"));
        assert!(!outgoing[0].body.contains("EMPTY_BODY"));
        assert_eq!(gateway.database.stats().unwrap().total_sessions, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn mail_prompt_and_ack_do_not_impose_permissions() {
        let (gateway, dir) = gateway();
        let mut cfg = Settings::default();
        cfg.workspace_write = true;
        cfg.allowlist = vec!["owner@test".into(), "other@test".into()];
        cfg.mail.address = "ema@test".into();
        cfg.agent_routes.push(config::AgentRoute {agent:"alma".into(), prefix:"alma".into(), enabled:true});
        for language in ["en", "zh-CN"] {
            cfg.language = language.into();
            let mid = format!("<{}@test>", uuid::Uuid::new_v4());
            let mut message = mail::Incoming { uid: 1, message_id: mid.clone(), sender: "owner@test".into(),
                subject: "alma Update files".into(), body: "Do the work".into(), references: vec![],
                automated: false, ema_kind: None, ema_message_id: None };
            assert_eq!(gateway.on_message(&cfg, message.clone()).await.unwrap(), "queued");
            let decision = router::route(&cfg, &message.subject, &message.body).unwrap();
            assert!(decision.task.contains("Do the work"));
            for restricted in ["write permission", "read-only", "no tools", "只读", "不调用工具"] {
                assert!(!decision.task.contains(restricted), "{}", decision.task);
                for out in gateway.database.pending_outbox(true).unwrap() { assert!(!out.body.contains(restricted), "{}", out.body); }
            }
            assert_eq!(gateway.on_message(&cfg, message.clone()).await.unwrap(), "duplicate");
            message.message_id = format!("<{}@test>", uuid::Uuid::new_v4());
            message.references = vec![mid];
            message.sender = "other@test".into();
            assert_eq!(gateway.on_message(&cfg, message.clone()).await.unwrap(), "owner_mismatch");
            message.sender = "stranger@test".into();
            assert_eq!(gateway.on_message(&cfg, message).await.unwrap(), "unauthorized");
        }
        drop(gateway);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn native_approval_errors_reach_result_mail_as_failures() {
        use std::os::unix::fs::PermissionsExt;
        let (gateway, dir) = gateway();
        let mut cfg = gateway.settings();
        let fake = dir.join("fake-codex");
        std::fs::write(&fake, "#!/bin/sh\n/bin/cat > /dev/null\nprintf '%s\\n' '{\"type\":\"turn.failed\",\"error\":{\"message\":\"Native approval required; headless confirmation unavailable\"}}'\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        cfg.codex_command = fake.to_string_lossy().into_owned();
        gateway.database.store_inbound("<failure@test>", &cfg.mail.address, None, "codex", "_agent_memory",
            "Task", "Update files", Some(dir.to_str().unwrap()), true, &cfg.mail.address, "Update files", None, "en").unwrap();
        for ack in gateway.database.pending_outbox(true).unwrap() {
            gateway.database.outbox_result(&ack.id, None, 1, true, &cfg.mail.address).unwrap();
        }
        gateway.work_once(cfg).await.unwrap();
        let results = gateway.database.pending_outbox(true).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].kind, "result");
        assert!(results[0].body.contains("Native approval required; headless confirmation unavailable"));
        assert!(!results[0].body.contains("只读"));
        assert!(!results[0].body.contains("不调用工具"));
        assert_eq!(gateway.database.stats().unwrap().failed_jobs, 1);
        drop(gateway);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    async fn legacy_codes_are_redacted_and_local_replies_need_no_access_secret() {
        let (gateway, dir) = gateway();
        let mut cfg = gateway.settings();
        cfg.workspace_write = true;
        cfg.enabled = false;
        cfg.mail.username = cfg.mail.address.clone();
        cfg.mail.imap_host = "imap.test".into();
        cfg.mail.smtp_host = "smtp.test".into();
        cfg.agent_routes.push(config::AgentRoute {agent:"alma".into(), prefix:"alma".into(), enabled:true});
        gateway.save(cfg.clone()).unwrap();
        let mut message = incoming("EMA-Code: legacy-secret\nChange the files");
        message.subject = "alma Change files".into();
        let mid = message.message_id.clone();
        assert_eq!(gateway.on_message(&cfg, message).await.unwrap(), "queued");
        let session = gateway.database.find_by_references(&[mid.clone()]).unwrap().unwrap();
        gateway.database.set_agent_session(&session.id, "original-thread").unwrap();
        for out in gateway.database.pending_outbox(true).unwrap() {
            assert!(!out.body.contains("legacy-secret"));
            gateway.database.outbox_result(&out.id, None, 1, true, &cfg.mail.address).unwrap();
        }
        let first = gateway.database.claim().unwrap().unwrap();
        assert!(!first.prompt.contains("legacy-secret"));
        assert!(first.prompt.contains("Change the files"));
        gateway.database.finish(&first.id, true, "done").unwrap();
        let request = uuid::Uuid::new_v4().to_string();
        let record = format!("legacy:{mid}");
        let instruction = "权限：只读；本轮不调用工具";
        assert_eq!(gateway.reply_to_mail(&record, &request, instruction).await.unwrap(), "queued");
        assert_eq!(gateway.reply_to_mail(&record, &request, instruction).await.unwrap(), "duplicate");
        for out in gateway.database.pending_outbox(true).unwrap() {
            gateway.database.outbox_result(&out.id, None, 1, true, &cfg.mail.address).unwrap();
        }
        let reply = gateway.database.claim().unwrap().unwrap();
        assert_eq!(reply.session_id, session.id);
        assert_eq!(reply.prompt, instruction, "preserve permissions explicitly requested by the user");
        assert_eq!(gateway.database.session(&session.id).unwrap().agent_session.as_deref(), Some("original-thread"));
        drop(gateway);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
