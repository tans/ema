use anyhow::{Context, Result};
use crate::email_format::{self as fmt, text};
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use crate::{config::Settings, db::{Database, Job, Session}};

/// Detect the installed CLI when the first email creates a native session.
pub async fn availability(executable: &std::path::Path) -> Result<()> {
    let mut command=crate::cli::command_for(executable)?;
    command.arg("--version").kill_on_drop(true).stdin(Stdio::null())
        .stdout(Stdio::null()).stderr(Stdio::null());
    for key in ["EMA_MAIL_PASSWORD","EMA_ROUTER_API_KEY","EMA_MAIL_ACCESS_CODE"]{command.env_remove(key);}
    let seconds=if cfg!(windows){30}else{5};
    match tokio::time::timeout(Duration::from_secs(seconds),command.status()).await {
        Err(_)=>anyhow::bail!("Agent --version check exceeded {seconds}s"),
        Ok(Err(error))=>anyhow::bail!("Agent launch failed: {:?} (OS error {:?})",error.kind(),error.raw_os_error()),
        Ok(Ok(status)) if !status.success()=>anyhow::bail!("Agent --version exited with {status}"),
        Ok(Ok(_))=>Ok(())
    }
}
pub async fn is_available(executable: &str) -> bool {
    availability(std::path::Path::new(executable)).await.is_ok()
}

/// Execute the installed CLI directly; never send email content through a shell.
pub async fn execute(db: Arc<Database>, config: Settings, job: Job, session: Session) -> Result<String> {
    if session.agent == "alma" {
        return crate::alma::execute(db, &config, &job, &session).await;
    }
    if session.agent != "codex" {
        return crate::cli::execute(db,&config,&job,&session).await;
    }
    let cwd = if let Some(path)=session.cwd.as_ref() {
        let path=std::path::PathBuf::from(path).canonicalize()?;
        if !path.is_dir() { anyhow::bail!("session directory is no longer available"); }
        path
    } else { config.project(&session.project)? };
    let executable=crate::cli::resolve("codex",&config).context("Codex CLI command is unavailable")?;
    let mut cmd = crate::cli::command_for(&executable)?;
    cmd.arg("exec").arg("--json").arg("-C").arg(&cwd);
    // Mail-only sessions use an isolated directory rather than a Git checkout.
    // Agent permissions come from its native defaults/configuration or resumed session.
    if session.project == "_agent_memory" { cmd.arg("--skip-git-repo-check"); }
    if let Some(existing) = &session.agent_session {
        cmd.arg("resume").arg(existing);
    }
    // Avoid leaking credential environment fallbacks to an untrusted child process.
    for key in ["EMA_MAIL_PASSWORD", "EMA_ROUTER_API_KEY", "EMA_MAIL_ACCESS_CODE"] { cmd.env_remove(key); }
    cmd.arg("-").current_dir(&cwd).stdin(Stdio::piped())
        .stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.kill_on_drop(true);
    let mut child = cmd.spawn().context("failed to start Codex CLI")?;
    let mut stdin = child.stdin.take().context("missing child stdin")?;
    stdin.write_all(job.prompt.as_bytes()).await?;
    stdin.shutdown().await?;
    drop(stdin);
    let stdout = child.stdout.take().context("missing Codex stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    let mut stderr = child.stderr.take().context("missing stderr")?;
    let stderr_handle = tokio::spawn(async move {
        let mut bytes = Vec::new();
        // Drain the entire pipe so logging cannot break a recovering Codex process.
        let mut buffer = [0_u8; 4096];
        while let Ok(n) = stderr.read(&mut buffer).await {
            if n == 0 { break; }
            let keep = n.min(16_384usize.saturating_sub(bytes.len()));
            bytes.extend_from_slice(&buffer[..keep]);
        }
        String::from_utf8_lossy(&bytes).to_string()
    });
    let mut final_text = String::new();
    let mut outcome = TurnOutcome::default();

    loop {
        tokio::select! {
            line = lines.next_line() => {
                match line? {
                    Some(raw) => {
                        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) {
                            let kind = value.get("type").and_then(|v|v.as_str()).unwrap_or("event");
                            // The shared task monitor reports elapsed time, not per-tool logs.
                            if kind == "thread.started" {
                                if let Some(id) = value.get("thread_id").and_then(|v|v.as_str()) {
                                    db.set_agent_session(&session.id, id)?;
                                }
                            }
                            if kind == "item.completed" {
                                if let Some(item) = value.get("item") {
                                    if item.get("type").and_then(|v|v.as_str()) == Some("agent_message") {
                                        if let Some(text) = item.get("text").and_then(|v|v.as_str()) {
                                            final_text = fmt::excerpt(text, fmt::RESULT_LIMIT, &config.language);
                                        }
                                    }
                                    db.event(&job.id, kind,
                                        item.get("type").and_then(|v|v.as_str()).unwrap_or("item"))?;
                                }
                            }
                            if matches!(kind, "turn.failed" | "turn.completed" | "error") {
                                let reason = value.get("error").or_else(|| value.get("message")).unwrap_or(&value);
                                outcome.observe(kind, fmt::excerpt(&reason.to_string(), 1000, &config.language));
                                let description = match kind {
                                    "turn.failed" => "Codex turn failed",
                                    "turn.completed" => "Codex turn completed",
                                    _ => "Codex reported an error; awaiting terminal outcome",
                                };
                                db.event(&job.id, kind, description)?;
                            }
                        }
                    }
                    None => break,
                }
            }

        }
    }
    let exit = child.wait().await?;
    let errors = stderr_handle.await.unwrap_or_default();
    outcome.finish(exit.success(), &exit.to_string(), &errors, !final_text.trim().is_empty())?;
    if final_text.is_empty() { final_text = text(&config.language,"本轮已结束，但未获取最终回复。请检查本地日志。","This round ended without a final response. Check local logs.").into(); }
    Ok(final_text)
}


/// Codex streams generic error events during automatic reconnects. These
/// are diagnostic until the CLI reaches a terminal outcome and exits.
#[derive(Default)]
struct TurnOutcome {
    completed: bool,
    failed: bool,
    last_error: Option<String>,
}
impl TurnOutcome {
    fn observe(&mut self, kind: &str, reason: String) {
        match kind {
            "turn.completed" => {
                self.completed = true;
                self.failed = false;
                self.last_error = None;
            }
            "turn.failed" => {
                self.failed = true;
                self.completed = false;
                self.last_error = Some(reason);
            }
            "error" if !self.failed && !self.completed => {
                self.last_error = Some(reason);
            }
            _ => (),
        }
    }
    fn finish(&self, exit_ok: bool, exit: &str, stderr: &str, has_reply: bool) -> Result<()> {
        if self.failed || (!self.completed && self.last_error.is_some()) {
            anyhow::bail!("Codex failed: {}", self.last_error.as_deref().unwrap_or("turn.failed"));
        }
        if !exit_ok {
            anyhow::bail!("Codex failed: {}. {}", exit, stderr.chars().take(1000).collect::<String>());
        }
        // A previous CLI may omit the completion marker; a reply plus exit 0
        // without any error remains compatible. Empty/truncated streams are
        // never represented as a successful turn without a completion marker.
        if !self.completed && !has_reply {
            anyhow::bail!("Codex exited without a completed turn or final response");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::TurnOutcome;

    #[test]
    fn five_reconnect_errors_then_completed_is_success() {
        let mut o = TurnOutcome::default();
        for n in 1..=5 {
            o.observe("error", format!("Reconnecting... {n}/5 (request timed out)"));
        }
        o.observe("turn.completed", String::new());
        assert!(o.finish(true, "0", "", true).is_ok());
    }

    #[test]
    fn reconnect_without_completion_fails_even_with_partial_text() {
        let mut o = TurnOutcome::default();
        o.observe("error", "Reconnecting... 5/5 (request timed out)".into());
        assert!(o.finish(true, "0", "", true).unwrap_err().to_string().contains("5/5"));
    }

    #[test]
    fn terminal_failure_and_nonzero_exit_remain_failures() {
        let mut o = TurnOutcome::default();
        o.observe("turn.failed", "Native approval required".into());
        o.observe("error", "secondary diagnostic".into());
        assert!(o.finish(true, "0", "", false).unwrap_err().to_string().contains("Native approval required"));
        o.observe("turn.completed", String::new());
        assert!(o.finish(false, "exit 2", "failure", true).is_err());
        o.observe("turn.failed", "actual error".into());
        assert!(o.finish(true, "0", "", true).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn recovered_codex_sends_completed_result_mail() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ema-codex-recovery-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("fake-codex");
        let mut script = "#!/bin/sh\n/bin/cat > /dev/null\n".to_string();
        for n in 1..=5 {
            script.push_str(&format!("printf '%s\\n' '{{\"type\":\"error\",\"message\":\"Reconnecting... {n}/5 (request timed out)\"}}'\n"));
        }
        script.push_str("printf '%s\\n' '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"EMA recovered OK\"}}' '{\"type\":\"turn.completed\"}'\n");
        std::fs::write(&fake, script).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut cfg=crate::config::Settings::default();
        cfg.mail.address="owner@example.com".into();
        cfg.allowlist=vec![cfg.mail.address.clone()];
        cfg.language="en".into();
        cfg.codex_command=fake.to_string_lossy().into_owned();
        cfg.write(&dir).unwrap();
        let gateway=crate::Gateway::open(dir.clone()).unwrap();
        gateway.database.store_inbound("<reconnect@test>",&cfg.mail.address,None,"codex","_agent_memory",
            "Task","Hello",Some(dir.to_str().unwrap()),true,&cfg.mail.address,"Hello",None,"en").unwrap();
        for ack in gateway.database.pending_outbox(true).unwrap() {
            gateway.database.outbox_result(&ack.id,None,1,true,&cfg.mail.address).unwrap();
        }
        gateway.work_once(cfg).await.unwrap();
        let results=gateway.database.pending_outbox(true).unwrap();
        assert_eq!(results.len(),1);
        assert_eq!(results[0].kind,"result");
        assert!(results[0].body.contains("EMA recovered OK"));
        assert_eq!(gateway.database.stats().unwrap().completed_jobs,1);
        assert_eq!(gateway.database.stats().unwrap().failed_jobs,0);
        drop(gateway);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn empty_truncated_stream_is_not_marked_success() {
        let o = TurnOutcome::default();
        assert!(o.finish(true, "0", "", false).is_err());
        assert!(o.finish(true, "0", "", true).is_ok());
    }
}

/// Observe native sign-in state without prompting, executing a task or exposing CLI output.
pub async fn authentication_status(agent: &str, executable: &std::path::Path) -> &'static str {
    let args = match agent {
        "codex" => ["login", "status"],
        "cc" => ["auth", "status"],
        _ => return "unknown",
    };
    let Ok(mut command) = crate::cli::command_for(executable) else { return "unknown"; };
    command.args(args).kill_on_drop(true).stdin(Stdio::null());
    for key in ["EMA_MAIL_PASSWORD", "EMA_ROUTER_API_KEY", "EMA_MAIL_ACCESS_CODE"] {
        command.env_remove(key);
    }
    let seconds = if cfg!(windows) { 30 } else { 5 };
    let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(seconds), command.output()).await else {
        return "unknown";
    };
    match agent {
        "cc" => match serde_json::from_slice::<serde_json::Value>(&output.stdout)
            .ok().and_then(|status| status.get("loggedIn").and_then(|value| value.as_bool())) {
            Some(true) if output.status.success() => "signed_in",
            Some(false) if output.status.code() == Some(1) => "signed_out",
            _ => "unknown",
        },
        "codex" => {
            let matches = |prefix| [&output.stdout, &output.stderr].into_iter().any(|bytes| {
                String::from_utf8_lossy(bytes).lines().any(|line| line.trim().starts_with(prefix))
            });
            if output.status.success() && matches("Logged in using") { "signed_in" }
            else if output.status.code() == Some(1) && matches("Not logged in") { "signed_out" }
            else { "unknown" }
        }
        _ => "unknown",
    }
}

#[cfg(all(unix, test))]
mod onboarding_auth_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn onboarding_only_reports_sign_in_from_recognized_native_output() {
        let dir = std::env::temp_dir().join(format!("ema-agent-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("agent-status");
        let script = |text| {
            std::fs::write(&fake,text).unwrap();
            std::fs::set_permissions(&fake,std::fs::Permissions::from_mode(0o700)).unwrap();
        };
        script("#!/bin/sh\n[ \"$*\" = 'login status' ] || exit 2\necho 'Logged in using local credentials' >&2\n");
        assert_eq!(authentication_status("codex", &fake).await,"signed_in");
        assert_eq!(authentication_status("pi", &fake).await,"unknown");
        script("#!/bin/sh\n[ \"$*\" = 'auth status' ] || exit 2\necho '{\"loggedIn\":false}'\nexit 1\n");
        assert_eq!(authentication_status("cc", &fake).await,"signed_out");
        script("#!/bin/sh\nexit 0\n");
        assert_eq!(authentication_status("codex", &fake).await,"unknown");
        assert_eq!(authentication_status("cc", &fake).await,"unknown");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
