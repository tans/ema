//! A first-mail check uses the normal sender, device, routing and Agent policies.
use crate::{cli, Gateway};
use anyhow::{Context, Result};
use serde::Serialize;

const TITLE: &str = "EMA first reply ";
pub(crate) const PROMPT: &str =
    "Reply with just EMA is working. Do not use tools or read, create, or modify files.";

#[derive(Serialize)]
pub struct FirstMail {
    pub mailbox: String,
    pub sender: String,
    pub agent: String,
    pub prefix: String,
    pub subject: String,
    pub body: String,
}

impl Gateway {
    pub fn prepare_first_mail(&self, sender: String, agent: &str) -> Result<FirstMail> {
        let cfg = self.settings();
        let health = self.receiving_status()?;
        anyhow::ensure!(health.configured && !health.paused && health.imap == Some(true)
            && health.smtp == Some("ok"), "Wait for the inbox poll and SMTP check.");
        anyhow::ensure!(cfg.is_allowed(&sender), "Choose a saved trusted sender.");
        let route = cfg.agent_routes.iter().find(|route| route.agent == agent && route.enabled)
            .context("Choose an enabled Agent route.")?;
        anyhow::ensure!(agent != "alma" && cli::supports_execution(agent) && cli::resolve(agent, &cfg).is_some(),
            "The selected Agent is unavailable.");
        Ok(FirstMail {
            mailbox: cfg.mail.address,
            sender,
            agent: agent.to_owned(),
            prefix: route.prefix.clone(),
            subject: format!("{} {}{}", route.prefix, TITLE, uuid::Uuid::new_v4().simple()),
            body: format!("EMA-Device: {}\n\n{}", self.device_id()?, PROMPT),
        })
    }
}

/// Match the exact self-contained prompt and unique title of a fresh, targeted test.
/// This only narrows workspace resolution after normal authorization and device checks.
pub(crate) fn matches(subject: &str, body: &str) -> bool {
    body.split_whitespace().eq(PROMPT.split_whitespace()) && subject.split_once(char::is_whitespace)
        .and_then(|(_, title)| title.strip_prefix(TITLE))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}
