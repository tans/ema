use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{fs, path::{Path, PathBuf}};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MailSettings {
    pub provider: String,
    pub address: String,
    pub username: String,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
}
impl Default for MailSettings {
    fn default() -> Self {
        Self { provider: "custom".into(), address: String::new(), username: String::new(), imap_host: String::new(),
            imap_port: 993, smtp_host: String::new(), smtp_port: 465 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RouterSettings {
    pub base_url: String,
    pub model: String,
}
impl Default for RouterSettings {
    fn default() -> Self {
        Self { base_url: "https://api.openai.com/v1".into(), model: String::new() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub alias: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentRoute {
    pub agent: String,
    pub prefix: String,
    #[serde(default = "route_on")]
    pub enabled: bool,
}
pub const DEFAULT_AGENT_CONCURRENCY: u32 = 3;
fn route_on() -> bool { true }
pub fn default_routes() -> Vec<AgentRoute> {
    vec![
    AgentRoute { agent: "codex".into(), prefix: "codex".into(), enabled: true },
    AgentRoute { agent: "cc".into(), prefix: "cc".into(), enabled: true },
    AgentRoute { agent: "opencode".into(), prefix: "opencode".into(), enabled: true },
    AgentRoute { agent: "pi".into(), prefix: "pi".into(), enabled: true },
    AgentRoute { agent: "omp".into(), prefix: "omp".into(), enabled: true },
    AgentRoute { agent: "zcode".into(), prefix: "zcode".into(), enabled: true },
    AgentRoute { agent: "kimi".into(), prefix: "kimi".into(), enabled: true },
    AgentRoute { agent: "dsh".into(), prefix: "dsh".into(), enabled: true },
    AgentRoute { agent: "hermes".into(), prefix: "hermes".into(), enabled: true },
    AgentRoute { agent: "openclaw".into(), prefix: "openclaw".into(), enabled: true },
    AgentRoute { agent: "gemini".into(), prefix: "gemini".into(), enabled: true }
    ]
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: String,
    pub mail: MailSettings,
    pub router: RouterSettings,
    pub allowlist: Vec<String>,
    /// Explicit subset of allowed senders permitted to query all local mailbox tasks.
    pub task_query_admins: Vec<String>,
    pub agent_routes: Vec<AgentRoute>,
    /// Per-Agent maximum running tasks; absent routes inherit three slots.
    pub agent_concurrency: std::collections::BTreeMap<String,u32>,
    pub projects: Vec<Project>,
    pub codex_command: String,
    /// Legacy setting retained for config round trips; Agent permissions are native.
    pub workspace_write: bool,
    pub poll_seconds: u64,
    pub progress_minutes: Vec<u64>,
    /// Legacy compatibility field; receiving is automatic once mail is configured.
    pub enabled: bool,
    pub onboarding_completed: bool,
    /// Pauses IMAP polling and leaves already accepted work running.
    pub receiving_paused: bool,
    /// Empty recipient means device reporting is disabled. Never expands the allowlist.
    pub presence_recipient: String,
    pub device_name: String,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            language: "zh-CN".into(), mail: MailSettings::default(), router: RouterSettings::default(),
            allowlist: Vec::new(), task_query_admins: Vec::new(), agent_routes: default_routes(), agent_concurrency: Default::default(), projects: Vec::new(), codex_command: "codex".into(),
            workspace_write: false, poll_seconds: 30, progress_minutes: vec![5, 20, 60],
            enabled: true, onboarding_completed: false, receiving_paused: false,
            presence_recipient: String::new(), device_name: String::new(),
        }
    }
}
impl Settings {
    pub fn read(dir: &Path) -> Result<Self> {
        let path = dir.join("config.json");
        if !path.exists() { return Ok(Self::default()); }
        let bytes = fs::read(path)?;
        let mut settings: Self = serde_json::from_slice(&bytes)?;
        // Migrate the previous shipped defaults, but preserve explicit custom schedules.
        if settings.progress_minutes == vec![10, 30, 60] {
            settings.progress_minutes = vec![5, 20, 60];
        }
        // Existing configured users should not be forced through new onboarding.
        let json: serde_json::Value = serde_json::from_slice(&bytes)?;
        if json.get("onboarding_completed").is_none()
            && !settings.mail.address.trim().is_empty() && !settings.allowlist.is_empty() {
            settings.onboarding_completed = true;
        }
        settings.enabled = true;
        Ok(settings)
    }
    pub fn validate(&self) -> Result<()> {
        if !["zh-CN", "en"].contains(&self.language.as_str()) { bail!("unsupported language"); }
        if !["qq", "gmail", "custom"].contains(&self.mail.provider.as_str()) { bail!("unsupported mail provider"); }
        if self.mail.provider == "qq" && (self.mail.imap_host != "imap.qq.com"
            || self.mail.imap_port != 993 || self.mail.smtp_host != "smtp.qq.com"
            || self.mail.smtp_port != 465 || self.mail.username != self.mail.address) {
            bail!("QQ Mail requires the preset TLS hosts and full mailbox as username");
        }
        if self.mail.provider == "gmail" && (self.mail.imap_host != "imap.gmail.com"
            || self.mail.imap_port != 993 || self.mail.smtp_host != "smtp.gmail.com"
            || self.mail.smtp_port != 465 || self.mail.username != self.mail.address) {
            bail!("Gmail requires the preset TLS hosts and full mailbox as username");
        }
        if self.poll_seconds < 15 || self.poll_seconds > 3600 {
            bail!("poll_seconds must be between 15 and 3600");
        }
        if self.codex_command.trim().is_empty() { bail!("Codex executable is required"); }
        if self.allowlist.iter().any(|v| !v.contains('@') || (v.contains('\r') || v.contains('\n'))) {
            bail!("allowlist must contain valid email addresses");
        }
        if self.task_query_admins.iter().any(|v| !self.is_allowed(v)){bail!("Task query admins must be explicitly allowlisted");}
        if !self.presence_recipient.is_empty() {
            if self.presence_recipient.trim()!=self.presence_recipient
                || self.presence_recipient.parse::<lettre::Address>().is_err()
                || !self.is_allowed(&self.presence_recipient) {
                bail!("Device report recipient must be a saved allowed sender");
            }
            if self.device_name.trim().is_empty() || self.device_name.chars().count()>64
                || self.device_name.chars().any(char::is_control) {
                bail!("Device name must contain 1–64 printable characters");
            }
        }
        let mut prefixes = std::collections::HashSet::new();
        let mut agents = std::collections::HashSet::new();
        for route in &self.agent_routes {
            let prefix = route.prefix.trim().to_ascii_lowercase();
            // Keep custom route configuration valid; check execution adapter
            // support and installation when a task is received.
            if prefix.is_empty() || route.prefix != route.prefix.trim() || prefix.chars().any(|c| c.is_whitespace() || c.is_control()) {
                bail!("agent prefix must be a non-empty single token");
            }
            if !prefixes.insert(prefix) || !agents.insert(route.agent.as_str()) { bail!("duplicate agent or prefix"); }
        }
        for (agent, limit) in &self.agent_concurrency {
            if !self.agent_routes.iter().any(|route| &route.agent == agent) || *limit == 0 {
                bail!("Agent concurrency must be a positive integer for a configured Agent");
            }
        }
        let mut aliases = std::collections::HashSet::new();
        for p in &self.projects {
            if p.alias.is_empty() || !p.alias.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                bail!("project alias must be alphanumeric, hyphen or underscore");
            }
            if !aliases.insert(&p.alias) { bail!("duplicate project alias"); }
            // Retain legacy aliases even if their directories moved; resolve at execution time.
        }
        Ok(())
    }
    /// Incomplete settings can be saved; background mail waits until all fields exist.
    pub fn mail_configured(&self) -> bool {
        [&self.mail.address, &self.mail.username, &self.mail.imap_host, &self.mail.smtp_host]
            .iter().all(|value| !value.trim().is_empty())
            && self.mail.imap_port != 0 && self.mail.smtp_port != 0
    }
    /// Connection tests require a complete mailbox, but never an approved sender.
    pub fn validate_mail(&self) -> Result<()> {
        self.validate()?;
        if !self.mail_configured() { bail!("Configure mailbox address, login, IMAP and SMTP hosts and ports first"); }
        Ok(())
    }
    pub fn write(&self, dir: &Path) -> Result<()> {
        self.validate()?;
        fs::create_dir_all(dir)?;
        let tmp = dir.join("config.json.tmp");
        let mut settings = self.clone();
        settings.enabled = true;
        fs::write(&tmp, serde_json::to_vec_pretty(&settings)?)?;
        fs::rename(tmp, dir.join("config.json"))?;
        Ok(())
    }
    pub fn project(&self, alias: &str) -> Result<PathBuf> {
        if alias == "_agent_memory" {
            return std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from).filter(|p| p.is_dir())
                .context("home directory unavailable for agent-native context");
        }
        let project = self.projects.iter().find(|p| p.alias == alias)
            .context("project is not authorized")?;
        let path = project.path.canonicalize()?;
        if !path.is_dir() { bail!("project directory unavailable"); }
        Ok(path)
    }
    pub fn agent_limit(&self, agent: &str) -> u32 {
        self.agent_concurrency.get(agent).copied().unwrap_or(DEFAULT_AGENT_CONCURRENCY).max(1)
    }
    pub fn is_allowed(&self, sender: &str) -> bool {
        self.allowlist.iter().any(|s| s.eq_ignore_ascii_case(sender))
    }
}

fn secrets_path() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
        .context("home directory unavailable for credentials")?;
    Ok(PathBuf::from(home).join(".ema").join("secrets.json"))
}

pub fn secret(name: &str) -> Result<String> {
    let env_name = match name {
        "mail" => "EMA_MAIL_PASSWORD", "llm" => "EMA_ROUTER_API_KEY",
        "access" => "EMA_MAIL_ACCESS_CODE", _ => bail!("unsupported secret"),
    };
    if let Ok(value) = std::env::var(env_name) {
        if !value.is_empty() { return Ok(value); }
    }
    let path = secrets_path()?;
    let data = fs::read(&path).context("no accessible saved credentials; enter the mailbox password in settings")?;
    let values: std::collections::BTreeMap<String, String> = serde_json::from_slice(&data)?;
    values.get(name).filter(|value| !value.is_empty()).cloned()
        .ok_or_else(|| anyhow::anyhow!("secret '{}' not found", name))
}

pub(crate) fn stored_mail_secret() -> Result<Option<String>> {
    let data = match fs::read(secrets_path()?) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let values: std::collections::BTreeMap<String, String> = serde_json::from_slice(&data)?;
    Ok(values.get("mail").cloned())
}

pub fn save_secret(name: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() { bail!("secret cannot be empty"); }
    write_secret(name, Some(value))
}

pub(crate) fn write_secret(name: &str, value: Option<&str>) -> Result<()> {
    if !["mail", "llm", "access"].contains(&name) { bail!("unsupported secret"); }
    let path = secrets_path()?;
    let dir = path.parent().context("credentials directory unavailable")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    #[cfg(not(unix))]
    fs::create_dir_all(dir)?;

    let mut values: std::collections::BTreeMap<String, String> = match fs::read(&path) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(err) => return Err(err.into()),
    };
    if let Some(value) = value { values.insert(name.to_owned(), value.to_owned()); }
    else { values.remove(name); }
    let data = serde_json::to_vec_pretty(&values)?;
    let tmp = dir.join(format!(".secrets-{}.tmp", uuid::Uuid::new_v4()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = (|| -> Result<()> {
        use std::io::Write;
        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &path)?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(&tmp); }
    result
}

#[cfg(test)]
mod agent_concurrency_tests {
    use super::*;
    #[test]
    fn legacy_defaults_and_bounds() {
        let mut cfg:Settings=serde_json::from_str("{}").unwrap();
        assert_eq!(cfg.agent_limit("codex"),3);
        assert_eq!(cfg.agent_limit("pi"),3);
        cfg.agent_concurrency.insert("pi".into(),1);
        assert_eq!(cfg.agent_limit("pi"),1);
        cfg.agent_concurrency.insert("codex".into(),3);
        cfg.validate().unwrap();
        let encoded=serde_json::to_string(&cfg).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&encoded).unwrap().agent_limit("codex"),3);
        cfg.agent_concurrency.insert("codex".into(),0);
        assert!(cfg.validate().is_err());
        cfg.agent_concurrency.insert("codex".into(),32);
        cfg.validate().unwrap();
        assert_eq!(cfg.agent_limit("codex"),32);
        cfg.agent_concurrency.insert("codex".into(),1);
        cfg.agent_concurrency.insert("not-configured".into(),1);
        assert!(cfg.validate().is_err());
    }
}
