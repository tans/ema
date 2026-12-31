use crate::{config::{self, Settings}, email_format::text, mail, Gateway};
use anyhow::Result;
use serde::Serialize;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct MailHealth {
    revision: u64,
    imap: Option<bool>,
    smtp: Option<(&'static str, Instant)>,
    smtp_delivery_failed: bool,
}

impl MailHealth {
    pub(crate) fn reset(&mut self) {
        *self = Self { revision: self.revision.wrapping_add(1), ..Self::default() };
    }
}

#[derive(Serialize)]
pub struct ReceivingStatus {
    pub paused: bool,
    pub configured: bool,
    pub trusted_sender: bool,
    pub imap: Option<bool>,
    pub smtp: Option<&'static str>,
    pub smtp_delivery_failed: bool,
    pub last_successful_poll: Option<i64>,
    pub running_tasks: i64,
}

impl Gateway {
    pub fn receiving_status(&self) -> Result<ReceivingStatus> {
        let health = self.health.lock().expect("mail health lock");
        let cfg = self.settings();
        Ok(ReceivingStatus {
            paused: cfg.receiving_paused,
            configured: cfg.mail_configured() && config::secret("mail").is_ok(),
            trusted_sender: !cfg.allowlist.is_empty(),
            imap: health.imap,
            smtp: health.smtp.map(|(status, _)| status),
            smtp_delivery_failed: health.smtp_delivery_failed,
            last_successful_poll: self.last_successful_mail_poll(&cfg.mail.address),
            running_tasks: self.database.running_task_count()?,
        })
    }

    pub async fn save_desktop_settings(&self, settings: Settings, password: Option<String>) -> Result<()> {
        settings.validate()?;
        let previous = self.settings();
        if previous.mail == settings.mail && password.is_none() {
            let _poll = self.mail_poll_lock.lock().await;
            anyhow::ensure!(self.settings().mail == settings.mail, "Mailbox settings changed; reload and retry.");
            return self.save(settings);
        }

        // Keep the saved connection and credential paired while receiving and sending.
        let _activity = tokio::time::timeout(Duration::from_secs(2), self.activity.clone().write_owned()).await
            .map_err(|_| anyhow::anyhow!("{}", text(&settings.language,
                "邮件或 Agent 正在运行，请稍后重试保存。", "Mail or Agent work is active. Retry saving shortly.")))?;
        let _poll = self.mail_poll_lock.lock().await;
        let previous = self.settings();
        if let Some(password) = password {
            settings.validate_mail()?;
            if let Ok(env_password) = std::env::var("EMA_MAIL_PASSWORD") {
                anyhow::ensure!(env_password.is_empty() || env_password == password,
                    "The running EMA uses a different EMA_MAIL_PASSWORD. Update the environment and restart EMA.");
            }
            let old_password = config::stored_mail_secret()?;
            config::save_secret("mail", &password)?;
            if let Err(error) = self.save(settings) {
                config::write_secret("mail", old_password.as_deref())?;
                return Err(error);
            }
            self.health.lock().expect("mail health lock").reset();
            drop(_poll);
            drop(_activity);
            self.mail_settings_changed.notify_one();
            self.outbox_ready.notify_one();
            return Ok(());
        }
        anyhow::ensure!(!settings.mail_configured() || previous.mail == settings.mail,
            "Enter an app password or authorization code for the changed mailbox.");
        self.save(settings)
    }

    pub async fn set_receiving_paused(&self, paused: bool) -> Result<()> {
        let _poll = self.mail_poll_lock.lock().await;
        let mut cfg = self.settings();
        cfg.receiving_paused = paused;
        if !paused { self.health.lock().expect("mail health lock").reset(); }
        self.save(cfg)
    }

    pub(crate) async fn poll_and_record(&self, force_smtp_check: bool) -> Result<Settings> {
        let _activity = self.begin_activity()?;
        let _poll = self.mail_poll_lock.lock().await;
        let (cfg, revision, check_smtp) = {
            let health = self.health.lock().expect("mail health lock");
            (self.settings(), health.revision, health.smtp.is_none_or(|(status, at)| {
                at.elapsed() >= Duration::from_secs(if status == "ok" { 300 } else { 30 })
            }))
        };
        anyhow::ensure!(!cfg.receiving_paused, "{}", text(&cfg.language,
            "收件已暂停。", "Receiving is paused."));
        cfg.validate_mail()?;
        let password = config::secret("mail")?;
        let result = self.poll_once(cfg.clone(), &password).await;
        {
            let mut health = self.health.lock().expect("mail health lock");
            if health.revision == revision { health.imap = Some(result.is_ok()); }
        }
        result?;
        if check_smtp || force_smtp_check {
            let mail = cfg.mail.clone();
            let probe = tokio::task::spawn_blocking(move || match mail::check_smtp(&mail, &password) {
                Ok(()) => "ok",
                Err(error) if error.to_string() == "credentials" => "credentials",
                Err(_) => "connect",
            }).await.unwrap_or("connect");
            let mut health = self.health.lock().expect("mail health lock");
            if health.revision == revision { health.smtp = Some((probe, Instant::now())); }
        }
        Ok(cfg)
    }

    pub(crate) fn smtp_delivery_observed(&self, mail: &config::MailSettings, accepted: bool) {
        let mut health = self.health.lock().expect("mail health lock");
        if &self.settings().mail == mail {
            health.smtp_delivery_failed = !accepted;
            if accepted { health.smtp = Some(("ok", Instant::now())); }
        }
    }
}
