pub(crate) mod steer;
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::{path::Path, sync::Mutex};
use uuid::Uuid;
use crate::email_format::{self as fmt, text};

#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub owner: String,
    pub agent: String,
    pub project: String,
    pub cwd: Option<String>,
    pub agent_session: Option<String>,
    pub subject: String,
    pub root_mid: String,
    pub last_mid: String,
}
#[derive(Debug, Clone)]
pub struct Job {
    pub id: String,
    pub session_id: String,
    pub prompt: String,
}
#[derive(Debug, Clone)]
pub struct Outbound {
    pub id: String,
    pub message_id: String,
    pub recipient: String,
    pub subject: String,
    pub in_reply_to: String,
    pub references: String,
    pub body: String,
    pub attempts: i64,
    pub kind: String,
}
#[derive(Debug)]
pub struct HookReport {
    pub message_id: String,
    pub subject: String,
    pub body: String,
    pub agent: String,
    pub native_session: String,
    pub cwd: Option<String>,
}
#[derive(Debug, Serialize)]
pub struct MailRecord {
    pub id: String,
    pub message_id: String,
    pub direction: String,
    pub sender: String,
    pub mailbox: String,
    pub recipient: String,
    pub cc: String,
    pub references: String,
    pub original_date: String,
    pub subject: String,
    pub body: String,
    pub status: String,
    pub detail: String,
    pub archive_note: String,
    pub created_at: Option<i64>,
    pub sent_at: Option<i64>,
    pub attempts: Option<i64>,
    pub kind: String,
    pub unread: bool,
}
#[derive(Debug, Serialize)]
pub struct FirstMailProgress {
    pub inbound: String,
    pub task: Option<String>,
    pub started: bool,
    pub ack: Option<String>,
    pub ack_attempts: Option<i64>,
    pub result: Option<String>,
    pub result_attempts: Option<i64>,
    pub task_number: Option<i64>,
    pub session_number: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Stats {
    pub hook_reports: i64,
    pub hook_sent: i64,
    pub hook_pending: i64,
    pub total_sessions: i64,
    pub completed_jobs: i64,
    pub failed_jobs: i64,
    pub pending_jobs: i64,
    pub running_jobs: i64,
    pub received_messages: i64,
    pub last_activity: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct TaskSummary {
    pub id:String, pub number:Option<i64>, pub mailbox:String, pub agent:String,
    pub subject:String, pub state:String, pub cwd:Option<String>,
    pub created_at:Option<i64>, pub started_at:Option<i64>, pub completed_at:Option<i64>,
    pub result_delivery:Option<String>,
    pub session_id: String,
    pub session_number: Option<i64>,
}
#[derive(Debug, Serialize)]
pub struct TaskPage {
    pub rows:Vec<TaskSummary>, pub running:i64, pub queued:i64, pub waiting:i64,
    pub completed:i64, pub failed:i64, pub interrupted:i64,
}
#[derive(Debug, Serialize)]
pub struct TaskMailEvent {
    pub record_id:String, pub kind:String, pub state:String,
    pub body:String, pub created_at:Option<i64>, pub sent_at:Option<i64>, pub attempts:i64,
}
#[derive(Debug, Serialize)]
pub struct TaskDetail {
    pub task:TaskSummary, pub instruction:String, pub result:Option<String>,
    pub reply_record_id:Option<String>, pub mail:Vec<TaskMailEvent>,
    pub related:Vec<TaskSummary>,
    pub steer_events: Vec<steer::SteerEvent>,
    pub can_steer: bool,
}
// Keep UUIDs internal; queries are constrained to the current local mailbox.
#[derive(Debug, Serialize)]
pub struct TaskGroup {
    pub latest: TaskSummary,
    pub subject: String,
}

#[derive(Debug, Serialize)]
pub struct TaskGroupPage {
    pub groups: Vec<TaskGroup>,
    pub has_more: bool,
    pub counts: TaskCounts,
}

#[derive(Debug, Serialize)]
pub struct TaskCounts {
    pub running: i64, pub queued: i64, pub waiting: i64,
    pub completed: i64, pub failed: i64, pub interrupted: i64,
}

const TASK_COLUMNS:&str="j.id,j.display_no,j.task_mailbox,s.agent,
    CASE WHEN j.task_subject<>'' THEN j.task_subject ELSE s.subject END,
    j.state,s.cwd,j.created_at,j.started_at,j.completed_at,
    (SELECT o.state FROM outbox o WHERE o.job_id=j.id AND o.kind='result' ORDER BY o.rowid DESC LIMIT 1),j.session_id,sn.display_no";
const TASK_SOURCE: &str = "jobs j JOIN sessions s ON s.id=j.session_id
    LEFT JOIN session_numbers sn ON sn.session_id=j.session_id AND sn.mailbox=j.task_mailbox";
const TASK_MATCH: &str = "(?2='' OR (?3 IS NULL AND ?5 IS NULL AND instr(lower(j.task_subject||' '||s.subject||' '||s.agent),lower(?2))>0)
        OR j.display_no=?3 OR sn.display_no=?5)
    AND (?4='all' OR (?4='active' AND j.state IN ('running','queued','awaiting_directory'))
         OR (?4='history' AND j.state NOT IN ('running','queued','awaiting_directory'))
         OR (?4='failed' AND j.state IN ('failed','interrupted')) OR j.state=?4)";
const TASK_PRIORITY: &str = "CASE j.state WHEN 'running' THEN 0 WHEN 'awaiting_directory' THEN 1 WHEN 'queued' THEN 2 ELSE 3 END";

fn map_task(r:&rusqlite::Row<'_>)->rusqlite::Result<TaskSummary>{
    Ok(TaskSummary{id:r.get(0)?,number:r.get(1)?,mailbox:r.get(2)?,agent:r.get(3)?,
        subject:r.get(4)?,state:r.get(5)?,cwd:r.get(6)?,created_at:r.get(7)?,
        started_at:r.get(8)?,completed_at:r.get(9)?,result_delivery:r.get(10)?,session_id:r.get(11)?,session_number:r.get(12)?})
}
pub fn interrupt_reason(language:&str)->&'static str{
    text(language,"用户已发出中断指令。已执行的操作不会自动撤销；独立启动的进程可能仍在运行。",
        "Task interrupt requested by user. Prior actions are not rolled back; detached processes may still be running.")
}
pub struct Database(pub Mutex<Connection>, tokio::sync::Notify);
impl Database {
    pub fn notify_mail_changed(&self) { self.1.notify_one(); }
    pub async fn mail_changed(&self) { self.1.notified().await; }
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() { std::fs::create_dir_all(parent)?; }
        let mut c = Connection::open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        c.busy_timeout(std::time::Duration::from_secs(3))?;
        c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::backup_before_session_numbers(&tx, path)?;
        tx.execute_batch(r#"
            CREATE TABLE IF NOT EXISTS sessions (
              id TEXT PRIMARY KEY, owner TEXT NOT NULL, agent TEXT NOT NULL,
              project TEXT NOT NULL, agent_session TEXT, subject TEXT NOT NULL,
              root_mid TEXT NOT NULL, last_mid TEXT NOT NULL, created_at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS messages (
              message_id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id),
              direction TEXT NOT NULL, created_at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS jobs (
              id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id),
              prompt TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'queued',
              started_at INTEGER, completed_at INTEGER, result TEXT);
            CREATE TABLE IF NOT EXISTS events (
              id INTEGER PRIMARY KEY AUTOINCREMENT, job_id TEXT NOT NULL REFERENCES jobs(id),
              created_at INTEGER NOT NULL, kind TEXT NOT NULL, summary TEXT);
            CREATE TABLE IF NOT EXISTS outbox (
              id TEXT PRIMARY KEY, message_id TEXT NOT NULL UNIQUE,
              recipient TEXT NOT NULL, subject TEXT NOT NULL,
              in_reply_to TEXT NOT NULL, refs TEXT NOT NULL,
              body TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'queued',
              attempts INTEGER NOT NULL DEFAULT 0, next_attempt INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS mail_inbox (
              mailbox TEXT NOT NULL, uid_validity INTEGER NOT NULL, uid INTEGER NOT NULL,
              message_id TEXT NOT NULL, sender TEXT NOT NULL, recipient TEXT NOT NULL,
              cc TEXT NOT NULL, refs TEXT NOT NULL, original_date TEXT NOT NULL, subject TEXT NOT NULL,
              body TEXT NOT NULL, status TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '',
              archive_note TEXT NOT NULL DEFAULT '',
              created_at INTEGER NOT NULL,
              PRIMARY KEY(mailbox, uid_validity, uid));
            CREATE TABLE IF NOT EXISTS outbox_attempts (
              id INTEGER PRIMARY KEY AUTOINCREMENT, outbox_id TEXT NOT NULL REFERENCES outbox(id),
              attempted_at INTEGER NOT NULL, state TEXT NOT NULL, error TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS device_identity (
              singleton INTEGER PRIMARY KEY CHECK(singleton=1), id TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS device_report_events (
              event_id TEXT PRIMARY KEY, created_at INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS jobs_pending ON jobs(state);
            CREATE INDEX IF NOT EXISTS outbox_pending ON outbox(state, next_attempt);
        "#)?;
        #[cfg(unix)]
        for suffix in ["-wal", "-shm"] {
            use std::os::unix::fs::PermissionsExt;
            let mut name=path.as_os_str().to_os_string();
            name.push(suffix);
            if let Err(error)=std::fs::set_permissions(name, std::fs::Permissions::from_mode(0o600)) {
                if error.kind() != std::io::ErrorKind::NotFound { return Err(error.into()); }
            }
        }
        let mut column_stmt=tx.prepare("PRAGMA table_info(sessions)")?;
        let columns=column_stmt.query_map([], |r| r.get::<_,String>(1))?.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(column_stmt);
        if !columns.iter().any(|name| name == "cwd") { tx.execute("ALTER TABLE sessions ADD COLUMN cwd TEXT", [])?; }
        tx.execute_batch("CREATE TABLE IF NOT EXISTS mail_cursors (mailbox TEXT PRIMARY KEY, last_uid INTEGER NOT NULL, uid_validity INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS local_replies (
                message_id TEXT PRIMARY KEY, sender TEXT NOT NULL, mailbox TEXT NOT NULL,
                refs TEXT NOT NULL, subject TEXT NOT NULL, body TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'processing', detail TEXT NOT NULL DEFAULT '',
                kind TEXT NOT NULL, created_at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS hook_events (fingerprint TEXT PRIMARY KEY, created_at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS routing_replies (incoming_mid TEXT PRIMARY KEY, created_at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS hook_context (message_id TEXT PRIMARY KEY, agent TEXT NOT NULL, native_session TEXT NOT NULL, cwd TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS message_aliases (
              alias_mid TEXT PRIMARY KEY, ema_mid TEXT NOT NULL, session_id TEXT,
              created_at INTEGER NOT NULL);
        ")?;
        let has_poll_time = tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('mail_cursors') WHERE name='last_successful_poll')",
            [], |row| row.get::<_, bool>(0))?;
        if !has_poll_time { tx.execute("ALTER TABLE mail_cursors ADD COLUMN last_successful_poll INTEGER", [])?; }
        let mut outbox_stmt=tx.prepare("PRAGMA table_info(outbox)")?;
        let outbox_cols=outbox_stmt.query_map([], |r|r.get::<_,String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(outbox_stmt);
        if !outbox_cols.iter().any(|name|name=="source") {
            tx.execute("ALTER TABLE outbox ADD COLUMN source TEXT NOT NULL DEFAULT 'task'",[])?;
        }
        for (name, definition) in [
            ("sender", "TEXT NOT NULL DEFAULT ''"),
            ("created_at", "INTEGER"),
            ("sent_at", "INTEGER"),
            ("last_error", "TEXT NOT NULL DEFAULT ''"),
            ("kind", "TEXT NOT NULL DEFAULT ''"),
            ("job_id", "TEXT"),
        ] {
            if !outbox_cols.iter().any(|column| column == name) {
                tx.execute(&format!("ALTER TABLE outbox ADD COLUMN {name} {definition}"), [])?;
            }
        }
        // Classify legacy outbox rows by source so history badges keep working after the kind migration.
        tx.execute("UPDATE outbox SET kind='hook' WHERE kind='' AND source='hook'", [])?;
        tx.execute("UPDATE outbox SET kind='test' WHERE kind='' AND source='test'", [])?;
        tx.execute("UPDATE outbox SET kind='result' WHERE kind='' AND source='task'", [])?;
        let mut inbox_stmt=tx.prepare("PRAGMA table_info(mail_inbox)")?;
        let inbox_cols=inbox_stmt.query_map([], |r|r.get::<_,String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(inbox_stmt);
        if !inbox_cols.iter().any(|name|name=="kind") {
            tx.execute("ALTER TABLE mail_inbox ADD COLUMN kind TEXT NOT NULL DEFAULT 'unrelated'",[])?;
        }
        // Older threaded replies have a creation time in messages; other old rows do not.
        tx.execute("UPDATE outbox SET created_at=(SELECT created_at FROM messages WHERE messages.message_id=outbox.message_id) WHERE created_at IS NULL", [])?;
        // A test interrupted after SMTP acceptance cannot safely be sent again automatically.
        tx.execute("UPDATE outbox SET state='unknown' WHERE source='test' AND state='sending'", [])?;
        let mut jobs_stmt=tx.prepare("PRAGMA table_info(jobs)")?;
        let jobs_cols=jobs_stmt.query_map([], |r|r.get::<_,String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(jobs_stmt);
        if !jobs_cols.iter().any(|name|name=="ack_outbox_id") {
            tx.execute("ALTER TABLE jobs ADD COLUMN ack_outbox_id TEXT",[])?;
        }
        if !jobs_cols.iter().any(|name|name=="cancel_requested") {
            tx.execute("ALTER TABLE jobs ADD COLUMN cancel_requested INTEGER NOT NULL DEFAULT 0",[])?;
        }
        if !jobs_cols.iter().any(|name|name=="interruption_receipt_pending") {
            tx.execute("ALTER TABLE jobs ADD COLUMN interruption_receipt_pending INTEGER NOT NULL DEFAULT 0",[])?;
        }
        // Preserve existing task numbers and mailbox ownership.
        for (name,definition) in [("display_no","INTEGER"),("task_mailbox","TEXT NOT NULL DEFAULT ''"),("task_owner","TEXT NOT NULL DEFAULT ''"),("task_subject","TEXT NOT NULL DEFAULT ''"),("created_at","INTEGER")]{
            if !jobs_cols.iter().any(|column|column==name){
                tx.execute(&format!("ALTER TABLE jobs ADD COLUMN {name} {definition}"),[])?;
            }
        }
        tx.execute_batch("CREATE TABLE IF NOT EXISTS task_sequences(mailbox TEXT PRIMARY KEY, high_water INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS task_query_events(mailbox TEXT NOT NULL, incoming_mid TEXT NOT NULL, PRIMARY KEY(mailbox,incoming_mid));
            CREATE UNIQUE INDEX IF NOT EXISTS job_display_no ON jobs(task_mailbox,display_no);
            CREATE INDEX IF NOT EXISTS jobs_owner_and_number ON jobs(task_mailbox,task_owner,display_no);")?;
        tx.execute("UPDATE jobs SET task_mailbox=COALESCE((SELECT lower(trim(o.sender)) FROM outbox o WHERE o.id=jobs.ack_outbox_id AND (EXISTS(SELECT 1 FROM mail_inbox i WHERE i.message_id=o.in_reply_to AND lower(i.mailbox)=lower(o.sender) AND lower(i.sender)=lower(o.recipient)) OR EXISTS(SELECT 1 FROM local_replies l WHERE l.message_id=o.in_reply_to AND lower(l.mailbox)=lower(o.sender) AND lower(l.sender)=lower(o.recipient)))),''),
            task_owner=COALESCE((SELECT lower(s.owner) FROM sessions s WHERE s.id=jobs.session_id),''),
            task_subject=COALESCE((SELECT s.subject FROM sessions s WHERE s.id=jobs.session_id),''),
            created_at=COALESCE((SELECT o.created_at FROM outbox o WHERE o.id=jobs.ack_outbox_id),started_at,completed_at)
            WHERE display_no IS NULL",[])?;
        // Only known mailbox history is eligible for remote disclosure. Unknown old rows
        // receive a private local sequence; they cannot appear in any mailbox query.
        let legacy={
            let mut st=tx.prepare("SELECT id,task_mailbox FROM jobs WHERE display_no IS NULL ORDER BY rowid")?;
            let rows=st.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.execute("INSERT INTO task_sequences(mailbox,high_water) SELECT task_mailbox,MAX(display_no) FROM jobs WHERE display_no IS NOT NULL GROUP BY task_mailbox
            ON CONFLICT(mailbox) DO UPDATE SET high_water=MAX(high_water,excluded.high_water)",[])?;
        for (id,mailbox) in legacy{
            let number=Self::next_task_no(&tx,&mailbox)?;
            tx.execute("UPDATE jobs SET display_no=?1 WHERE id=?2",params![number,id])?;
        }
        tx.execute_batch("CREATE TABLE IF NOT EXISTS session_sequences(
            mailbox TEXT PRIMARY KEY, high_water INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS session_numbers(
            mailbox TEXT NOT NULL, session_id TEXT NOT NULL REFERENCES sessions(id),
            display_no INTEGER NOT NULL, PRIMARY KEY(mailbox,session_id), UNIQUE(mailbox,display_no));
            CREATE INDEX IF NOT EXISTS jobs_mailbox_session_number ON jobs(task_mailbox,session_id,display_no DESC);")?;
        // The original foreign key is the only source of session identity.
        let unmapped = {
            let mut st = tx.prepare("SELECT j.task_mailbox,j.session_id
                FROM jobs j JOIN sessions s ON s.id=j.session_id
                LEFT JOIN session_numbers n ON n.mailbox=j.task_mailbox AND n.session_id=j.session_id
                WHERE n.session_id IS NULL
                GROUP BY j.task_mailbox,j.session_id ORDER BY s.created_at,s.rowid")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (mailbox, session_id) in unmapped {
            Self::session_no(&tx, &mailbox, &session_id)?;
        }
        // Mark only newly interrupted jobs for a one-time receipt, not historical ones.
        // Never replay an interrupted agent run without human intervention.
        tx.execute_batch(steer::SCHEMA)?;
        Self::close_steer_in(&tx,None,crate::steer::Status::Disconnected)?;
        tx.execute("UPDATE jobs SET state='interrupted',completed_at=strftime('%s','now'),interruption_receipt_pending=1 WHERE state='running'",[])?;
        // A historical or unsent progress report is not a current observation after restart.
        tx.execute("UPDATE outbox SET state='cancelled' WHERE kind='progress' AND state='queued'", [])?;
        tx.commit()?;
        // Atomic migration: existing rows start read; future inserts default unread.
        // This flag belongs only to EMA and never changes IMAP Seen.
        c.execute_batch("BEGIN IMMEDIATE")?;
        for table in ["mail_inbox", "outbox"] {
            let columns = c.prepare(&format!("PRAGMA table_info({table})"))?
                .query_map([], |r| r.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if !columns.iter().any(|name| name == "ema_read") {
                c.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN ema_read INTEGER NOT NULL DEFAULT 0;
                    UPDATE {table} SET ema_read=1;"))?;
            }
        }
        // The list indicator and total use this same view. Echoes never participate.
        // Repeated IMAP copies of a Message-ID contribute only one local unread item.
        c.execute_batch("CREATE INDEX IF NOT EXISTS mail_inbox_message_id ON mail_inbox(message_id);
            CREATE INDEX IF NOT EXISTS mail_inbox_subject ON mail_inbox(mailbox,subject);
            CREATE INDEX IF NOT EXISTS outbox_first_mail_ack ON outbox(in_reply_to) WHERE kind='new_task_ack';
            CREATE INDEX IF NOT EXISTS outbox_job_result ON outbox(job_id) WHERE kind='result';
            CREATE VIEW IF NOT EXISTS ema_unread AS
            SELECT 'in:'||i.mailbox||':'||i.uid_validity||':'||i.uid AS id FROM mail_inbox i
            WHERE i.ema_read=0 AND i.kind IN ('new_task','resume_task','invalid')
              AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.message_id=i.message_id)
              AND NOT EXISTS (SELECT 1 FROM mail_inbox p WHERE p.message_id=i.message_id AND p.rowid<i.rowid)
            UNION ALL
            SELECT 'out:'||id FROM outbox WHERE ema_read=0 AND state='sent'
              AND kind IN ('new_task_ack','resume_ack','progress','result','error','hook');
            COMMIT;")?;
        Ok(Self(Mutex::new(c), tokio::sync::Notify::new()))
    }
    fn backup_before_session_numbers(tx: &rusqlite::Transaction<'_>, path: &Path) -> Result<()> {
        let has_jobs: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='jobs')",
            [], |r| r.get(0),
        )?;
        let migrated: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_numbers')",
            [], |r| r.get(0),
        )?;
        if !has_jobs || migrated || !tx.query_row("SELECT EXISTS(SELECT 1 FROM jobs)", [], |r| r.get::<_, bool>(0))? {
            return Ok(());
        }
        // Read the committed WAL snapshot through a second connection while the
        // immediate transaction holds the writer lock, before any schema changes.
        let source = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let backup = path.with_extension(format!("before-session-numbers-{}.sqlite3", Uuid::new_v4()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        drop(options.open(&backup)?);
        if let Err(error) = source.execute("VACUUM INTO ?1", [backup.to_string_lossy().as_ref()]) {
            let _ = std::fs::remove_file(&backup);
            return Err(error).context("back up EMA history before numbering migration");
        }
        Ok(())
    }

    fn session_no(tx: &rusqlite::Transaction<'_>, mailbox: &str, session_id: &str) -> Result<i64> {
        if let Some(number) = tx.query_row(
            "SELECT display_no FROM session_numbers WHERE mailbox=?1 AND session_id=?2",
            params![mailbox, session_id], |r| r.get(0),
        ).optional()? {
            return Ok(number);
        }
        let number: i64 = tx.query_row(
            "INSERT INTO session_sequences(mailbox,high_water) VALUES(?1,1)
             ON CONFLICT(mailbox) DO UPDATE SET high_water=high_water+1 RETURNING high_water",
            [mailbox], |r| r.get(0),
        )?;
        tx.execute("INSERT INTO session_numbers(mailbox,session_id,display_no) VALUES(?1,?2,?3)",
            params![mailbox, session_id, number])?;
        Ok(number)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.0.lock().map_err(|_| anyhow::anyhow!("database mutex poisoned"))
    }
    fn next_task_no(tx:&rusqlite::Transaction<'_>,mailbox:&str)->Result<i64>{
        tx.execute("INSERT OR IGNORE INTO task_sequences(mailbox,high_water) VALUES(?1,0)",[mailbox])?;
        tx.execute("UPDATE task_sequences SET high_water=high_water+1 WHERE mailbox=?1",[mailbox])?;
        Ok(tx.query_row("SELECT high_water FROM task_sequences WHERE mailbox=?1",[mailbox],|r|r.get(0))?)
    }
    fn map_session(r: &rusqlite::Row<'_>) -> rusqlite::Result<Session> {
        Ok(Session { id:r.get(0)?, owner:r.get(1)?, agent:r.get(2)?,
            project:r.get(3)?,agent_session:r.get(4)?,subject:r.get(5)?,
            root_mid:r.get(6)?,last_mid:r.get(7)?,cwd:r.get(8)? })
    }
    pub fn find_by_references(&self, refs: &[String]) -> Result<Option<Session>> {
        let c = self.lock()?;
        for mid in refs {
            let resolved = self.resolve_message_id(&c, mid)?;
            let result = c.query_row(
                "SELECT s.id,s.owner,s.agent,s.project,s.agent_session,s.subject,s.root_mid,s.last_mid,s.cwd
                FROM messages m JOIN sessions s ON m.session_id=s.id WHERE m.message_id=?1",
                [resolved], Self::map_session).optional()?;
            if result.is_some() { return Ok(result); }
        }
        Ok(None)
    }
    /// QQ Mail rewrites Message-IDs of outbound mail (`<tencent_...@qq.com>`), so a real
    /// reply references the rewritten ID, not the `<ema-...>` ID we stored. Resolve through
    /// the alias table recorded when our own outbound mail came back as an echo.
    fn resolve_message_id(&self, c: &rusqlite::Connection, mid: &str) -> Result<String> {
        let ema: Option<String> = c.query_row(
            "SELECT ema_mid FROM message_aliases WHERE alias_mid=?1", [mid],
            |r| r.get(0)).optional()?;
        Ok(ema.unwrap_or_else(|| mid.to_string()))
    }
    /// Record that `<alias_mid>` (e.g. a tencent-rewritten Message-ID) actually refers to
    /// `<ema_mid>` (the original id we generated). session_id fills in where known.
    pub fn record_alias(&self, alias_mid: &str, ema_mid: &str) -> Result<()> {
        if alias_mid == ema_mid || alias_mid.trim().is_empty() { return Ok(()); }
        let session_id: Option<String> = self.lock()?.query_row(
            "SELECT session_id FROM messages WHERE message_id=?1", [ema_mid],
            |r| r.get(0)).optional()?;
        self.lock()?.execute(
            "INSERT OR IGNORE INTO message_aliases(alias_mid,ema_mid,session_id,created_at)
             VALUES(?1,?2,?3,strftime('%s','now'))",
            params![alias_mid, ema_mid, session_id])?;
        Ok(())
    }
    pub fn set_inbound_kind(&self, message_id: &str, kind: &str) -> Result<()> {
        self.lock()?.execute("UPDATE mail_inbox SET kind=?2 WHERE message_id=?1",
            params![message_id, kind])?;
        self.1.notify_one();
        Ok(())
    }
    pub fn is_outbound(&self, mid: &str) -> Result<bool> {
        Ok(self.lock()?.query_row("SELECT EXISTS(SELECT 1 FROM outbox WHERE message_id=?1)",
            [mid], |r|r.get::<_,i64>(0))? != 0)
    }
    pub fn find_hook_report(&self, refs: &[String]) -> Result<Option<HookReport>> {
        let c = self.lock()?;
        for mid in refs {
            let resolved = self.resolve_message_id(&c, mid)?;
            let row: Option<(String,String,Option<String>,Option<String>,Option<String>)> = c.query_row(
                "SELECT o.subject,o.body,h.agent,h.native_session,h.cwd FROM outbox o
                 LEFT JOIN hook_context h ON h.message_id=o.message_id
                 WHERE o.message_id=?1 AND o.source='hook'",
                [resolved], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
            if let Some((subject,body,agent,native_session,cwd))=row {
                let field=|key:&str| body.lines().find_map(|line|line.strip_prefix(key))
                    .unwrap_or("").trim().to_string();
                return Ok(Some(HookReport { message_id:mid.clone(), subject,
                    agent:agent.unwrap_or_else(||field("Agent: ")),
                    native_session:native_session.unwrap_or_else(||field("Session: ")),
                    cwd:cwd.filter(|p|!p.is_empty()), body }));
            }
        }
        Ok(None)
    }
    pub fn session(&self, id: &str) -> Result<Session> {
        self.lock()?.query_row(
            "SELECT id,owner,agent,project,agent_session,subject,root_mid,last_mid,cwd FROM sessions WHERE id=?1",
            [id], Self::map_session).with_context(|| format!("session not found: {id}"))
    }
    pub fn store_inbound(&self, mid: &str, owner: &str, existing: Option<&Session>,
        agent: &str, project: &str, subject: &str, prompt: &str, cwd: Option<&str>, enqueue: bool,
        mailbox: &str, task: &str, hook: Option<&HookReport>, language: &str) -> Result<Option<String>> {
        let mut c = self.lock()?;
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let session_id = existing.map(|s| s.id.clone()).unwrap_or_else(|| Uuid::new_v4().to_string());
        if existing.is_none() {
            let root=hook.map(|report|report.message_id.as_str()).unwrap_or(mid);
            let original_subject=hook.map(|report|report.subject.as_str()).unwrap_or(subject);
            tx.execute("INSERT INTO sessions(id,owner,agent,project,subject,root_mid,last_mid,created_at,cwd,agent_session)
                VALUES(?1,?2,?3,?4,?5,?6,?6,strftime('%s','now'),?7,?8)",
                params![session_id, owner,agent,project,original_subject,root,cwd,hook.map(|report|report.native_session.as_str())])?;
            if hook.is_some() {
                tx.execute("INSERT INTO messages(message_id,session_id,direction,created_at)
                    VALUES (?1,?2,'out',strftime('%s','now'))",params![root,session_id])?;
            }
        }
        let added = tx.execute("INSERT OR IGNORE INTO messages(message_id,session_id,direction,created_at)
            VALUES (?1,?2,'in',strftime('%s','now'))", params![mid,session_id])?;
        if added == 0 { tx.rollback()?; return Ok(None); }
        // Mail classification: a message that reaches this point is a task — either the
        // start of a new session or a continuation of an existing one.
        tx.execute("UPDATE mail_inbox SET kind=?2 WHERE message_id=?1",
            params![mid, if existing.is_some() || hook.is_some() {"resume_task"} else {"new_task"}])?;
        tx.execute("UPDATE sessions SET last_mid=?1 WHERE id=?2",params![mid,session_id])?;
        let job_id=Uuid::new_v4().to_string();
        let task_mailbox=mailbox.trim().to_ascii_lowercase();
        let task_owner=owner.trim().to_ascii_lowercase();
        let session_no=Self::session_no(&tx,&task_mailbox,&session_id)?;
        let display_no=Self::next_task_no(&tx,&task_mailbox)?;
        let task_subject=fmt::single_line(&crate::mail::redact_access_codes(subject),120);
        let outbox_id=Uuid::new_v4().to_string();
        let status = if enqueue { text(language, "已排队", "Queued") } else { text(language, "待补充信息，尚未执行", "Awaiting input; not started") };
        let native = existing.and_then(|s| s.agent_session.clone()).or_else(|| hook.map(|r| r.native_session.clone()));
        let session = Session { id: session_id.clone(), owner: owner.into(), agent: agent.into(), project: project.into(),
            cwd: cwd.map(str::to_owned), agent_session: native, subject: subject.into(), root_mid: String::new(), last_mid: String::new() };
        let next = if enqueue { "" }
            else { text(language, "请回复项目名称，或在首行写 工作目录：绝对路径。", "Reply with the project name, or put EMA-Cwd: absolute path on the first line.") };
        let body = fmt::task_report(language, &session, &job_id, text(language, "已收到本次指令。", "Your instruction has been received."), status,
            &[(text(language, "本次指令", "Instruction"), &fmt::excerpt(task, fmt::TASK_LIMIT, language))], next);
        let body=format!("S{session_no} · T{display_no} · {body}");
        let domain=mailbox.split('@').nth(1).unwrap_or("localhost");
        let out_mid=format!("<ema-{}@{}>",Uuid::new_v4(),domain);
        let root=existing.map(|s|s.root_mid.as_str())
            .or_else(||hook.map(|report|report.message_id.as_str())).unwrap_or(mid);
        let refs=if root==mid {root.to_string()} else {format!("{root} {mid}")};
        let ack_kind=if existing.is_some() || hook.is_some() {"resume_ack"} else {"new_task_ack"};
        let subject = fmt::thread_subject(existing.map(|s|s.subject.as_str())
            .or_else(||hook.map(|r|r.subject.as_str())).unwrap_or(subject));
        tx.execute("INSERT INTO outbox(id,message_id,recipient,subject,in_reply_to,refs,body,sender,created_at,kind)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,strftime('%s','now'),?9)",
            params![outbox_id,out_mid,owner,subject,mid,refs,fmt::envelope(ack_kind,&out_mid,&body),mailbox,ack_kind])?;
        tx.execute("INSERT INTO messages(message_id,session_id,direction,created_at)
            VALUES(?1,?2,'out',strftime('%s','now'))",params![out_mid,session_id])?;
        tx.execute("UPDATE sessions SET last_mid=?1 WHERE id=?2",params![out_mid,session_id])?;
        tx.execute("INSERT INTO jobs(id,session_id,prompt,state,ack_outbox_id,display_no,task_mailbox,task_owner,task_subject,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,strftime('%s','now'))",
            params![job_id,session_id,prompt,if enqueue {"queued"} else {"awaiting_directory"},outbox_id,display_no,task_mailbox,task_owner,task_subject])?;
        tx.commit()?;
        Ok(Some(session_id))
    }
    pub fn pending_prompt(&self, session_id:&str) -> Result<Option<String>> {
        let c=self.lock()?;
        Ok(c.query_row("SELECT prompt FROM jobs WHERE session_id=?1 AND state='awaiting_directory' ORDER BY rowid LIMIT 1",
            [session_id],|r|r.get(0)).optional()?)
    }
    pub fn resolve_pending(&self, session_id:&str)->Result<()> {
        self.lock()?.execute("UPDATE jobs SET state='resolved' WHERE session_id=?1 AND state='awaiting_directory'",[session_id])?;
        Ok(())
    }
    pub fn update_cwd(&self, session_id: &str, cwd: &str) -> Result<()> {
        self.lock()?.execute("UPDATE sessions SET cwd=?1 WHERE id=?2 AND cwd IS NULL", params![cwd,session_id])?;
        Ok(())
    }
    pub fn known_workspaces(&self) -> Result<Vec<String>> {
        let c=self.lock()?;
        let mut st=c.prepare("SELECT DISTINCT cwd FROM sessions WHERE cwd IS NOT NULL")?;
        let rows=st.query_map([],|r|r.get::<_,String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn cursor(&self, mailbox: &str) -> Result<(u32,u32)> {
        Ok(self.lock()?.query_row("SELECT last_uid,uid_validity FROM mail_cursors WHERE mailbox=?1", [mailbox], |r|Ok((r.get(0)?,r.get(1)?))).optional()?.unwrap_or((0,0)))
    }
    pub fn set_cursor(&self, mailbox:&str, uid:u32, validity:u32) -> Result<()> {
        self.lock()?.execute("INSERT INTO mail_cursors(mailbox,last_uid,uid_validity) VALUES(?1,?2,?3) ON CONFLICT(mailbox) DO UPDATE SET last_uid=excluded.last_uid,uid_validity=excluded.uid_validity",params![mailbox,uid,validity])?;
        Ok(())
    }
    pub fn mark_mail_poll_success(&self, mailbox: &str) -> Result<()> {
        self.lock()?.execute("UPDATE mail_cursors SET last_successful_poll=strftime('%s','now') WHERE mailbox=?1", [mailbox])?;
        Ok(())
    }
    pub fn last_successful_mail_poll(&self, mailbox: &str) -> Result<Option<i64>> {
        Ok(self.lock()?.query_row("SELECT last_successful_poll FROM mail_cursors WHERE mailbox=?1", [mailbox],
            |row| row.get::<_, Option<i64>>(0)).optional()?.flatten())
    }
    pub fn record_incoming(&self, mailbox: &str, validity: u32, mail: &crate::mail::FetchedMail) -> Result<()> {
        self.lock()?.execute("INSERT OR IGNORE INTO mail_inbox
            (mailbox,uid_validity,uid,message_id,sender,recipient,cc,refs,original_date,subject,body,status,archive_note,kind,created_at)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'processing',?12,'unrelated',strftime('%s','now'))",
            params![mailbox,validity,mail.uid,mail.message_id,mail.sender,mail.recipient,mail.cc,
                mail.references,mail.original_date,mail.subject,mail.body,mail.archive_note])?;
        Ok(())
    }
    pub fn incoming_result(&self, mailbox: &str, validity: u32, uid: u32, status: &str, detail: &str) -> Result<()> {
        let (kind, reason) = match status {
            "echo" => (Some("echo"), "EMA-generated message; no task or reply"),
            "steer_unauthorized" => (Some("invalid"), "Steer sender is not allowlisted in the current mailbox"),
            "device_status" => (Some("device"), "Device status inquiry; no task was created"),
            "wrong_device" => (Some("invalid"), "Message targets another device"),
            "ordinary" => (Some("unrelated"), "No recognized Agent prefix or known conversation reference"),
            "automated" => (Some("unrelated"), "Automated or bulk message"),
            "unauthorized" => (Some("unrelated"), "Sender is not allowlisted"),
            "empty" | "access_denied" | "owner_mismatch" | "unsupported"
                | "not_installed" | "unsupported_runner" | "unavailable_runner" | "missing_session" | "malformed"
                | "too_large_for_task" | "unavailable" => (Some("invalid"), status),
            _ => (None, status),
        };
        let detail = if detail.is_empty() { reason } else { detail };
        self.lock()?.execute("UPDATE mail_inbox SET status=?4,detail=?5,kind=COALESCE(?6,kind) WHERE mailbox=?1 AND uid_validity=?2 AND uid=?3 AND status IN ('processing','retry')",
            params![mailbox,validity,uid,status,detail,kind])?;
        self.1.notify_one();
        Ok(())
    }
    /// Follow one exact first-mail attempt through its inbound UID, ack and result.
    pub fn first_mail_progress(&self, mailbox: &str, sender: &str, subject: &str, agent: &str) -> Result<Option<FirstMailProgress>> {
        Ok(self.lock()?.query_row(
            "SELECT i.status, j.state, j.started_at IS NOT NULL, a.state, a.attempts,
                    r.state, r.attempts, j.display_no, sn.display_no
             FROM mail_inbox i
             LEFT JOIN outbox a ON a.in_reply_to=i.message_id AND a.kind='new_task_ack'
                 AND a.sender=i.mailbox COLLATE NOCASE AND a.recipient=i.sender COLLATE NOCASE
             LEFT JOIN jobs j ON j.ack_outbox_id=a.id AND j.task_mailbox=lower(i.mailbox)
                 AND j.task_owner=lower(i.sender) AND j.task_subject=i.subject
                 AND EXISTS(SELECT 1 FROM sessions s WHERE s.id=j.session_id AND s.agent=?4 AND s.root_mid=i.message_id)
             LEFT JOIN session_numbers sn ON sn.session_id=j.session_id AND sn.mailbox=j.task_mailbox
             LEFT JOIN outbox r ON r.id=(SELECT o.id FROM outbox o
                 WHERE o.job_id=j.id AND o.kind='result' ORDER BY o.rowid DESC LIMIT 1)
             WHERE i.mailbox=?1 AND i.sender=?2 COLLATE NOCASE AND i.subject=?3
             ORDER BY j.id IS NOT NULL DESC, i.rowid LIMIT 1",
            params![mailbox,sender,subject,agent], |row| Ok(FirstMailProgress {
                inbound: row.get(0)?, task: row.get(1)?, started: row.get(2)?,
                ack: row.get(3)?, ack_attempts: row.get(4)?,
                result: row.get(5)?, result_attempts: row.get(6)?,
                task_number: row.get(7)?, session_number: row.get(8)?,
            })).optional()?)
    }

    pub fn unread_count(&self) -> Result<i64> {
        Ok(self.lock()?.query_row("SELECT COUNT(*) FROM ema_unread", [], |r| r.get(0))?)
    }
    /// Number of tasks actually running on this installation, not queued jobs or unread mail.
    pub fn running_task_count(&self) -> Result<i64> {
        Ok(self.lock()?.query_row("SELECT COUNT(*) FROM jobs WHERE state='running'", [], |r| r.get(0))?)
    }
    pub fn mark_mail_read(&self, id: &str) -> Result<()> {
        // Match opaque history IDs in SQL rather than parsing mailbox names containing colons.
        let mut c = self.lock()?;
        let tx = c.transaction()?;
        tx.execute("UPDATE mail_inbox SET ema_read=1 WHERE message_id IN
            (SELECT message_id FROM mail_inbox WHERE 'in:'||mailbox||':'||uid_validity||':'||uid=?1)", [id])?;
        tx.execute("UPDATE outbox SET ema_read=1 WHERE 'out:'||id=?1", [id])?;
        tx.commit()?;
        self.1.notify_one();
        Ok(())
    }
    /// Local task workspace: use job identity, not subject or email threads.
    /// Unattributed legacy rows remain visible locally but are never remotely queryable.
    fn task_counts(c: &Connection, scope: &str) -> Result<TaskCounts> {
        Ok(c.query_row("SELECT
            COUNT(CASE WHEN state='running' THEN 1 END),COUNT(CASE WHEN state='queued' THEN 1 END),
            COUNT(CASE WHEN state='awaiting_directory' THEN 1 END),COUNT(CASE WHEN state='completed' THEN 1 END),
            COUNT(CASE WHEN state='failed' THEN 1 END),COUNT(CASE WHEN state='interrupted' THEN 1 END)
            FROM jobs WHERE task_mailbox=?1 OR task_mailbox=''", [scope], |r| Ok(TaskCounts {
                running:r.get(0)?,queued:r.get(1)?,waiting:r.get(2)?,
                completed:r.get(3)?,failed:r.get(4)?,interrupted:r.get(5)?,
            }))?)
    }

    pub fn task_list(&self,mailbox:&str,search:&str,filter:&str,offset:i64)->Result<TaskPage>{
        let c=self.lock()?;
        let scope=mailbox.trim().to_ascii_lowercase();
        let search=search.trim();
        let number=crate::task_query::task_number(search);
        let session=crate::task_query::session_number(search);
        let TaskCounts{running,queued,waiting,completed,failed,interrupted}=Self::task_counts(&c,&scope)?;
        let sql=format!("SELECT {TASK_COLUMNS} FROM {TASK_SOURCE}
           WHERE (j.task_mailbox=?1 OR j.task_mailbox='') AND {TASK_MATCH}
           ORDER BY {TASK_PRIORITY},j.created_at IS NULL,j.created_at DESC,j.rowid DESC LIMIT 51 OFFSET ?6");
        let mut st=c.prepare(&sql)?;
        let rows=st.query_map(params![scope,search,number,filter,session,offset.max(0)],map_task)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(TaskPage{rows,running,queued,waiting,completed,failed,interrupted})
    }

    pub fn task_groups(&self,mailbox:&str,search:&str,filter:&str,offset:i64)->Result<TaskGroupPage>{
        let c=self.lock()?;
        let scope=mailbox.trim().to_ascii_lowercase();
        let search=search.trim();
        let sql=format!("WITH selected AS (
            SELECT j.session_id,j.task_mailbox,MIN({TASK_PRIORITY}) AS priority,MAX(j.rowid) AS activity
            FROM {TASK_SOURCE}
            WHERE (j.task_mailbox=?1 OR j.task_mailbox='') AND {TASK_MATCH}
            GROUP BY j.session_id,j.task_mailbox
            ORDER BY priority,activity DESC LIMIT 51 OFFSET ?6
        )
        SELECT {TASK_COLUMNS},s.subject FROM {TASK_SOURCE}
        JOIN selected g ON g.session_id=j.session_id AND g.task_mailbox=j.task_mailbox
        WHERE j.rowid=(SELECT latest.rowid FROM jobs latest
            WHERE latest.session_id=g.session_id AND latest.task_mailbox=g.task_mailbox
            ORDER BY latest.display_no DESC,latest.rowid DESC LIMIT 1)
        ORDER BY g.priority,g.activity DESC");
        let mut st=c.prepare(&sql)?;
        let mut groups=st.query_map(params![scope,search,crate::task_query::task_number(search),filter,
            crate::task_query::session_number(search),offset.max(0)],|r|Ok(TaskGroup{latest:map_task(r)?,subject:r.get(13)?}))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let has_more=groups.len()>50;
        groups.truncate(50);
        Ok(TaskGroupPage{groups,has_more,counts:Self::task_counts(&c,&scope)?})
    }

    pub fn session_tasks(&self, mailbox: &str, anchor_task: &str, search: &str, filter: &str, offset: i64) -> Result<Vec<TaskSummary>> {
        let c=self.lock()?;
        let scope=mailbox.trim().to_ascii_lowercase();
        let search=search.trim();
        let sql=format!("SELECT {TASK_COLUMNS} FROM {TASK_SOURCE}
            JOIN jobs anchor ON anchor.session_id=j.session_id AND anchor.task_mailbox=j.task_mailbox
            WHERE anchor.id=?1 AND (j.task_mailbox=?7 OR j.task_mailbox='') AND {TASK_MATCH}
            ORDER BY j.display_no DESC,j.rowid DESC LIMIT 51 OFFSET ?6");
        let mut st=c.prepare(&sql)?;
        let rows=st.query_map(params![anchor_task,search,crate::task_query::task_number(search),filter,
            crate::task_query::session_number(search),offset.max(0),scope],map_task)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Resolve the stable human task number only within the current mailbox.
    pub fn task_id_for_number(&self, mailbox: &str, number: i64) -> Result<Option<String>> {
        if number <= 0 || mailbox.trim().is_empty() { return Ok(None); }
        let c = self.lock()?;
        Ok(c.query_row("SELECT id FROM jobs WHERE task_mailbox=?1 AND display_no=?2",
            params![mailbox.trim().to_ascii_lowercase(), number], |r| r.get(0)).optional()?)
    }
    pub fn task_detail(&self,mailbox:&str,id:&str)->Result<Option<TaskDetail>>{
        let c=self.lock()?;
        let scope=mailbox.trim().to_ascii_lowercase();
        let sql=format!("SELECT {TASK_COLUMNS},j.prompt,j.result,j.ack_outbox_id
           FROM {TASK_SOURCE}
           WHERE j.id=?1 AND (j.task_mailbox=?2 OR j.task_mailbox='')");
        let Some((task,instruction,result,ack))=c.query_row(&sql,params![id,scope],|r|Ok((
            map_task(r)?,r.get::<_,String>(13)?,r.get::<_,Option<String>>(14)?,r.get::<_,Option<String>>(15)?
        ))).optional()? else{return Ok(None);};
        let mut st=c.prepare("SELECT 'out:'||o.id,o.kind,o.state,o.body,o.created_at,o.sent_at,o.attempts
           FROM outbox o WHERE (o.id=?1 OR o.job_id=?2) AND o.kind IN ('new_task_ack','resume_ack','progress','result')
           AND NOT (o.kind='progress' AND o.state='cancelled')
           ORDER BY o.created_at IS NULL,o.created_at,o.rowid")?;
        let mail=st.query_map(params![ack,id],|r|Ok(TaskMailEvent{
            record_id:r.get(0)?,kind:r.get(1)?,state:r.get(2)?,body:r.get(3)?,
            created_at:r.get(4)?,sent_at:r.get(5)?,attempts:r.get(6)?
        }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        // Only a verified receipt in the current mailbox is a safe reply anchor.
        let reply_record_id=if !task.mailbox.is_empty() && task.mailbox==scope {
            ack.as_ref().and_then(|ack|{
                mail.iter().find(|m|m.record_id==format!("out:{ack}")).map(|m|m.record_id.clone())
            })
        }else{None};
        let related_sql=format!("SELECT {TASK_COLUMNS} FROM {TASK_SOURCE}
             WHERE j.session_id=?1 AND j.id<>?2 AND j.task_mailbox=?3
             ORDER BY j.display_no DESC LIMIT 20");
        let mut related_st=c.prepare(&related_sql)?;
        let related=related_st.query_map(params![task.session_id,id,task.mailbox],map_task)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let steer_events = Self::steer_events(&c,id)?;
        Ok(Some(TaskDetail{task,instruction,result,reply_record_id,mail,related,steer_events,can_steer:false}))
    }
    pub fn mail_history(&self, search: &str, offset: i64) -> Result<Vec<MailRecord>> {
        self.mail_history_filtered(search, offset, &[])
    }
    pub fn mail_history_filtered(&self, search: &str, offset: i64, hidden_kinds: &[String]) -> Result<Vec<MailRecord>> {
        self.mail_records(search, offset, "", hidden_kinds)
    }
    pub fn mail_record(&self, id: &str) -> Result<Option<MailRecord>> {
        Ok(self.mail_records("", 0, id, &[])?.into_iter().next())
    }
    fn mail_records(&self, search: &str, offset: i64, id: &str, hidden_kinds: &[String]) -> Result<Vec<MailRecord>> {
        let c = self.lock()?;
        let mut stmt = c.prepare("SELECT id,message_id,direction,sender,mailbox,recipient,cc,refs,original_date,subject,body,status,detail,archive_note,created_at,sent_at,attempts,kind,EXISTS(SELECT 1 FROM ema_unread u WHERE u.id=history.id) FROM (
            SELECT 'in:'||mailbox||':'||uid_validity||':'||uid AS id,message_id,'in' AS direction,
              sender,mailbox,recipient,cc,refs,original_date,subject,body,status,detail,archive_note,created_at,NULL AS sent_at,0 AS attempts,kind
              FROM mail_inbox
            UNION ALL
            SELECT 'out:'||id,message_id,'out',sender,'',recipient,'',refs,'',subject,body,state,last_error,'',created_at,sent_at,
              CASE WHEN state='sent' AND sent_at IS NULL THEN NULL ELSE attempts END,kind FROM outbox
            UNION ALL
            SELECT 'local:'||message_id,message_id,'in',sender,mailbox,mailbox,'',refs,'',subject,body,status,detail,'local_reply',created_at,NULL,0,kind FROM local_replies
            UNION ALL
            SELECT 'legacy:'||m.message_id,m.message_id,'in',s.owner,'','','','','','','','legacy','','legacy',m.created_at,NULL,0,'legacy'
              FROM messages m JOIN sessions s ON m.session_id=s.id
              WHERE m.direction='in' AND NOT EXISTS (SELECT 1 FROM mail_inbox i WHERE i.message_id=m.message_id)
                AND NOT EXISTS (SELECT 1 FROM local_replies l WHERE l.message_id=m.message_id)
            ) AS history WHERE (?3='' OR id=?3) AND (?1='' OR instr(lower(message_id||' '||sender||' '||mailbox||' '||recipient||' '||cc||' '||refs||' '||subject||' '||body),lower(?1))>0)
            AND NOT EXISTS (SELECT 1 FROM json_each(?4) WHERE value=history.kind)
            ORDER BY created_at IS NULL,created_at DESC,id DESC LIMIT 51 OFFSET ?2")?;
        let rows=stmt.query_map(params![search.trim(),offset.max(0),id,serde_json::to_string(hidden_kinds)?],|r|Ok(MailRecord {
            id:r.get(0)?,message_id:r.get(1)?,direction:r.get(2)?,sender:r.get(3)?,mailbox:r.get(4)?,
            recipient:r.get(5)?,cc:r.get(6)?,references:r.get(7)?,original_date:r.get(8)?,
            subject:r.get(9)?,body:r.get(10)?,status:r.get(11)?,detail:r.get(12)?,archive_note:r.get(13)?,
            created_at:r.get(14)?,sent_at:r.get(15)?,attempts:r.get(16)?,kind:r.get(17)?,unread:r.get(18)?,
        }))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn record_local_reply(&self, mid:&str, sender:&str, mailbox:&str, reference:&str, subject:&str, body:&str) -> Result<()> {
        let c=self.lock()?;
        c.execute("INSERT OR IGNORE INTO local_replies(message_id,sender,mailbox,refs,subject,body,kind,created_at)
            VALUES(?1,?2,?3,?4,?5,?6,'resume_task',strftime('%s','now'))",params![mid,sender,mailbox,reference,subject,body])?;
        let same:bool=c.query_row("SELECT sender=?2 AND mailbox=?3 AND refs=?4 AND body=?5 FROM local_replies WHERE message_id=?1",
            params![mid,sender,mailbox,reference,body],|r|r.get(0))?;
        anyhow::ensure!(same,"Reply request ID was already used for another instruction");
        Ok(())
    }
    pub fn local_reply_result(&self, mid:&str, status:&str, detail:&str) -> Result<()> {
        self.lock()?.execute("UPDATE local_replies SET status=?2,detail=?3,kind=CASE WHEN ?2 IN ('queued','duplicate','awaiting_directory') THEN 'resume_task' ELSE 'invalid' END WHERE message_id=?1",params![mid,status,detail])?;
        Ok(())
    }
    pub fn claim(&self) -> Result<Option<Job>> {
        self.claim_with_limits(&std::collections::BTreeMap::new())
    }
    /// Claim an eligible task atomically. A blocked Agent or session must not
    /// head-of-line block an independent task, and its quota is counted across
    /// all running tasks, not only those started by the current loop.
    pub fn claim_with_limits(&self, limits: &std::collections::BTreeMap<String,u32>) -> Result<Option<Job>> {
        let mut c = self.lock()?;
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let found = {
            let mut st = tx.prepare("SELECT j.id,j.session_id,j.prompt,s.agent,
                (SELECT COUNT(*) FROM jobs active JOIN sessions a ON a.id=active.session_id
                 WHERE active.state='running' AND a.agent=s.agent)
                FROM jobs j JOIN sessions s ON s.id=j.session_id
                WHERE j.state='queued'
                AND (j.ack_outbox_id IS NULL OR EXISTS(SELECT 1 FROM outbox o WHERE o.id=j.ack_outbox_id AND o.state='sent'))
                AND NOT EXISTS(SELECT 1 FROM jobs prior WHERE prior.session_id=j.session_id
                    AND (prior.state='running' OR (prior.state='queued' AND prior.rowid<j.rowid)))
                ORDER BY j.rowid ASC")?;
            let rows = st.query_map([], |r| Ok((Job{id:r.get(0)?,session_id:r.get(1)?,prompt:r.get(2)?},r.get::<_,String>(3)?,r.get::<_,i64>(4)?)))?;
            let mut candidate=None;
            for row in rows {
                let (job,agent,running)=row?;
                let limit=i64::from(limits.get(&agent).copied().unwrap_or(crate::config::DEFAULT_AGENT_CONCURRENCY).max(1));
                if running<limit { candidate=Some(job); break; }
            }
            candidate
        };
        if let Some(ref job)=found {
            let changed=tx.execute("UPDATE jobs SET state='running',started_at=strftime('%s','now') WHERE id=?1 AND state='queued'", [&job.id])?;
            anyhow::ensure!(changed==1,"queued job was already claimed");
        }
        tx.commit()?;
        Ok(found)
    }
    pub fn set_agent_session(&self, session_id: &str, agent_session: &str) -> Result<()> {
        self.lock()?.execute("UPDATE sessions SET agent_session=?1 WHERE id=?2",params![agent_session,session_id])?;
        Ok(())
    }
    pub fn event(&self, job_id: &str, kind: &str, summary: &str) -> Result<()> {
        self.lock()?.execute("INSERT INTO events(job_id,created_at,kind,summary)
            VALUES(?1,strftime('%s','now'),?2,?3)",params![job_id,kind,summary])?;
        Ok(())
    }
    /// Cancellation and normal completion linearize in the same database.
    /// An in-flight job retains its running slot until the worker has stopped.
    fn interrupt_in(tx:&rusqlite::Transaction<'_>, id:&str, mailbox:&str, owner:Option<&str>, reason:&str)->Result<&'static str>{
        let scope=mailbox.trim().to_ascii_lowercase();
        if scope.is_empty(){return Ok("not_found");}
        let own=owner.map(|v|v.trim().to_ascii_lowercase());
        let found:Option<(String,String)>=tx.query_row(
            "SELECT j.state,s.agent FROM jobs j JOIN sessions s ON s.id=j.session_id
             WHERE j.id=?1 AND j.task_mailbox=?2 AND (?3 IS NULL OR j.task_owner=?3)",
             params![id,scope,own],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((state,agent))=found else{return Ok("not_found");};
        if state=="running" {
            // The Alma bridge may leave a remote thread running after its local process exits.
            if agent=="alma"{return Ok("unsupported");}
            tx.execute("UPDATE jobs SET cancel_requested=1,result=?2 WHERE id=?1 AND cancel_requested=0",params![id,reason])?;
            tx.execute("UPDATE outbox SET state='cancelled' WHERE job_id=?1 AND kind='progress' AND state='queued'",[id])?;
            return Ok("requested");
        }
        if matches!(state.as_str(),"queued"|"awaiting_directory"){
            tx.execute("UPDATE jobs SET state='interrupted',cancel_requested=1,completed_at=strftime('%s','now'),
                result=?2,interruption_receipt_pending=1 WHERE id=?1",params![id,reason])?;
            tx.execute("UPDATE outbox SET state='cancelled' WHERE state='queued' AND (id=(SELECT ack_outbox_id FROM jobs WHERE id=?1)
                OR (job_id=?1 AND kind='progress'))",[id])?;
            return Ok("interrupted");
        }
        Ok("terminal")
    }
    pub fn request_interrupt(&self,id:&str,mailbox:&str,reason:&str)->Result<&'static str>{
        let mut c=self.lock()?;
        let tx=c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let result=Self::interrupt_in(&tx,id,mailbox,None,reason)?;
        tx.commit()?;
        Ok(result)
    }
    pub fn cancellation_requested(&self,id:&str)->Result<bool>{
        Ok(self.lock()?.query_row("SELECT cancel_requested FROM jobs WHERE id=?1",[id],|r|r.get(0))?)
    }
    pub fn outbox_is_queued(&self,id:&str)->Result<bool>{
        Ok(self.lock()?.query_row("SELECT EXISTS(SELECT 1 FROM outbox WHERE id=?1 AND state='queued')",[id],|r|r.get(0))?)
    }
    /// Returns true when an explicit interrupt won the race with completion.
    pub fn finish(&self, job_id: &str, ok: bool, result: &str) -> Result<bool> {
        let mut c=self.lock()?;
        let tx=c.transaction()?;
        let cancelled:bool=tx.query_row("SELECT cancel_requested FROM jobs WHERE id=?1",[job_id],|r|r.get(0))?;
        if cancelled {
            tx.execute("UPDATE jobs SET state='interrupted',completed_at=strftime('%s','now'),interruption_receipt_pending=1
                WHERE id=?1 AND state='running'",[job_id])?;
        } else {
            tx.execute("UPDATE jobs SET state=?1,completed_at=strftime('%s','now'),result=?2
                WHERE id=?3 AND state='running'",params![if ok {"completed"}else{"failed"},result,job_id])?;
        }
        tx.execute("UPDATE outbox SET state='cancelled' WHERE kind='progress' AND job_id=?1 AND state='queued'",[job_id])?;
        tx.commit()?;
        Ok(cancelled)
    }
    /// Record one failure receipt per incoming Message-ID, even across IMAP retries.
    /// No Agent session is created for unknown/missing execution adapters.
    pub fn queue_route_error(&self, mid:&str, recipient:&str, mailbox:&str,
        _agent:&str, _language:&str, error:&str, references:&[String], subject:&str) -> Result<bool> {
        let mut c=self.lock()?;
        let tx=c.transaction()?;
        let added=tx.execute(
            "INSERT OR IGNORE INTO routing_replies(incoming_mid,created_at) VALUES(?1,strftime('%s','now'))",
            [mid])?;
        if added == 0 {tx.rollback()?;return Ok(false);}
        let domain=mailbox.split('@').nth(1).unwrap_or("localhost");
        let reply_mid=format!("<ema-error-{}@{}>",Uuid::new_v4(),domain);
        let refs=references.iter().take(20).map(String::as_str).chain(std::iter::once(mid)).collect::<Vec<_>>().join(" ");
        tx.execute("INSERT INTO outbox(id,message_id,recipient,subject,in_reply_to,refs,body,source,sender,created_at,kind)
            VALUES(?1,?2,?3,?4,?5,?6,?7,'task',?8,strftime('%s','now'),'error')",
            params![Uuid::new_v4().to_string(),reply_mid,recipient,
                fmt::thread_subject(subject),mid,refs,fmt::envelope("error",&reply_mid,error),mailbox])?;
        tx.commit()?;
        Ok(true)
    }
    pub fn queue_reply(&self, session_id: &str, mailbox: &str, body: &str, kind: &str, language: &str) -> Result<()> {
        self.queue_reply_for_job(session_id,mailbox,body,kind,language,None,false)
    }
    pub fn queue_progress_reply(&self,job_id:&str,session_id:&str,mailbox:&str,body:&str,language:&str)->Result<()> {
        self.queue_reply_for_job(session_id,mailbox,body,"progress",language,Some(job_id),false)
    }
    pub fn interrupted_jobs(&self,mailbox:&str)->Result<Vec<Job>>{
        let c=self.lock()?;
        // An old task must never be reported using a newly switched mailbox.
        let mut st=c.prepare("SELECT j.id,j.session_id,j.prompt FROM jobs j JOIN outbox a ON a.id=j.ack_outbox_id
            WHERE j.state='interrupted' AND j.interruption_receipt_pending=1 AND lower(trim(a.sender))=lower(trim(?1)) AND (a.state='sent' OR j.cancel_requested=1) ORDER BY j.rowid")?;
        let rows=st.query_map([mailbox],|r|Ok(Job{id:r.get(0)?,session_id:r.get(1)?,prompt:r.get(2)?}))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn queue_interruption_reply(&self,job_id:&str,session_id:&str,mailbox:&str,body:&str,language:&str)->Result<()>{
        self.queue_reply_for_job(session_id,mailbox,body,"result",language,Some(job_id),true)
    }
    pub fn queue_completed_reply(&self,job_id:&str,session_id:&str,mailbox:&str,body:&str,language:&str)->Result<()>{
        self.queue_reply_for_job(session_id,mailbox,body,"result",language,Some(job_id),false)
    }
    pub fn progress_is_current(&self,outbox_id:&str)->Result<bool>{
        let c=self.lock()?;
        let active=c.query_row("SELECT EXISTS(SELECT 1 FROM outbox o JOIN jobs j ON j.id=o.job_id WHERE o.id=?1 AND o.kind='progress' AND o.state='queued' AND j.state='running' AND j.cancel_requested=0)",[outbox_id],|r|r.get::<_,bool>(0))?;
        if !active { c.execute("UPDATE outbox SET state='cancelled' WHERE id=?1 AND kind='progress' AND state='queued'",[outbox_id])?; }
        Ok(active)
    }
    fn queue_reply_for_job(&self, session_id: &str, mailbox: &str, body: &str, kind: &str, _language: &str, job_id:Option<&str>, interrupted:bool) -> Result<()> {
        anyhow::ensure!(fmt::KINDS.contains(&kind), "invalid outbound mail kind: {kind}");
        let mut c = self.lock()?;
        let tx = c.transaction()?;
        if let Some(job)=job_id {
            if kind=="progress" {
                let active=tx.query_row("SELECT EXISTS(SELECT 1 FROM jobs WHERE id=?1 AND session_id=?2 AND state='running' AND cancel_requested=0)",params![job,session_id],|r|r.get::<_,bool>(0))?;
                if !active {return Ok(());}
                // Do not accumulate an SMTP backlog of stale progress updates.
                tx.execute("UPDATE outbox SET state='cancelled' WHERE kind='progress' AND job_id=?1 AND state='queued'",[job])?;
            } else if kind=="result" && interrupted {
                // Clearing the pending flag and enqueuing the receipt share the same transaction.
                if tx.execute("UPDATE jobs SET interruption_receipt_pending=0 WHERE id=?1 AND session_id=?2 AND state='interrupted' AND interruption_receipt_pending=1",params![job,session_id])?==0 {return Ok(());}
            }
        }
        let session = tx.query_row(
            "SELECT id,owner,agent,project,agent_session,subject,root_mid,last_mid,cwd FROM sessions WHERE id=?1",
            [session_id], Self::map_session)?;
        let domain = mailbox.split('@').nth(1).unwrap_or("localhost");
        let mid = format!("<ema-{}@{}>",Uuid::new_v4(), domain);
        // Anchor to the actual incoming message, not an EMA ID that QQ may rewrite.
        // The job-specific receipt provides its original incoming Message-ID.
        let anchor:Option<String>=if let Some(job)=job_id {
            tx.query_row("SELECT o.in_reply_to FROM jobs j JOIN outbox o ON o.id=j.ack_outbox_id WHERE j.id=?1 AND j.session_id=?2",params![job,session_id],|r|r.get(0)).optional()?
        } else {
            tx.query_row("SELECT message_id FROM messages WHERE session_id=?1 AND direction='in' ORDER BY rowid DESC LIMIT 1",[session_id],|r|r.get(0)).optional()?
        };
        let anchor=anchor.unwrap_or_else(||session.root_mid.clone());
        let labels = if let Some(job) = job_id {
            tx.query_row(
                "SELECT sn.display_no,j.display_no FROM jobs j
                 JOIN session_numbers sn ON sn.session_id=j.session_id AND sn.mailbox=j.task_mailbox
                 WHERE j.id=?1 AND j.session_id=?2 AND j.task_mailbox=?3",
                params![job, session_id, mailbox.trim().to_ascii_lowercase()],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            ).optional()?
        } else { None };
        let body = labels.map(|(s,t)| format!("S{s} · T{t} · {body}")).unwrap_or_else(|| body.to_owned());
        let refs = if session.root_mid == anchor { session.root_mid.clone() }
            else { format!("{} {}",session.root_mid,anchor) };
        tx.execute("INSERT INTO outbox(id,message_id,recipient,subject,in_reply_to,refs,body,sender,created_at,kind,job_id)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,strftime('%s','now'),?9,?10)",
            params![Uuid::new_v4().to_string(),mid,session.owner,fmt::thread_subject(&session.subject),
                anchor, refs,fmt::envelope(kind,&mid,&body),mailbox,kind,job_id])?;
        tx.execute("INSERT INTO messages(message_id,session_id,direction,created_at)
            VALUES(?1,?2,'out',strftime('%s','now'))",params![mid,session_id])?;
        // A coalesced progress mail may never be sent. Keep final replies anchored
        // to the last real task/ack, not a cancelled progress message.
        if kind!="progress" || job_id.is_none(){
            tx.execute("UPDATE sessions SET last_mid=?1 WHERE id=?2",params![mid,session_id])?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn is_ema_agent_session(&self, agent:&str, native_id:&str) -> Result<bool> {
        let agent=if agent=="claude" {"cc"} else {agent};
        Ok(self.lock()?.query_row(
            // ponytail: a short grace window catches asynchronously delivered hooks;
            // native run IDs can replace it if all providers expose them.
            "SELECT EXISTS(SELECT 1 FROM sessions s WHERE s.agent=?1 AND s.agent_session=?2
              AND (NOT EXISTS(SELECT 1 FROM outbox o WHERE o.message_id=s.root_mid AND o.source='hook')
                OR EXISTS(SELECT 1 FROM jobs j WHERE j.session_id=s.id AND
                  (j.state='running' OR (j.state IN ('completed','failed') AND j.completed_at>=strftime('%s','now')-10)))))",
            params![agent,native_id],|r|r.get::<_,i64>(0))? != 0)
    }
    pub fn queue_hook_report(&self, fingerprint:&str, recipient:&str,
        subject:&str, body:&str, agent:&str, native_session:&str, cwd:&str) -> Result<bool> {
        if recipient.trim().is_empty() { return Ok(false); }
        let mut c=self.lock()?;
        let tx=c.transaction()?;
        let inserted=tx.execute(
            "INSERT OR IGNORE INTO hook_events(fingerprint,created_at) VALUES(?1,strftime('%s','now'))",
            [fingerprint])?;
        if inserted == 0 { tx.rollback()?;return Ok(false); }
        let domain=recipient.split('@').nth(1).unwrap_or("localhost");
        let message_id=format!("<ema-hook-{}@{}>",Uuid::new_v4(),domain);
        tx.execute("INSERT INTO outbox(id,message_id,recipient,subject,in_reply_to,refs,body,source,sender,created_at,kind)
            VALUES(?1,?2,?3,?4,'','',?5,'hook',?3,strftime('%s','now'),'hook')",
            params![Uuid::new_v4().to_string(),message_id,recipient,fmt::single_line(subject,100),fmt::envelope("hook",&message_id,body)])?;
        tx.execute("INSERT INTO hook_context(message_id,agent,native_session,cwd) VALUES(?1,?2,?3,?4)",
            params![message_id,agent,native_session,cwd])?;
        tx.commit()?;
        Ok(true)
    }
    pub fn device_id(&self) -> Result<String> {
        let c=self.lock()?;
        c.execute("INSERT OR IGNORE INTO device_identity(singleton,id) VALUES(1,?1)",
            [Uuid::new_v4().to_string()])?;
        Ok(c.query_row("SELECT id FROM device_identity WHERE singleton=1",[],|r|r.get(0))?)
    }
    /// A report is a non-task outbox message; event IDs prevent duplicate status replies.
    pub fn queue_device_report(&self, event_id:&str, mailbox:&str, recipient:&str,
        subject:&str, body:&str, reply_to:&str) -> Result<bool> {
        let mut c=self.lock()?;
        let tx=c.transaction()?;
        if tx.execute("INSERT OR IGNORE INTO device_report_events VALUES(?1,strftime('%s','now'))",[event_id])?==0 {
            return Ok(false);
        }
        // Only the newest startup report matters; do not send a stale queued hello after restart.
        if reply_to.is_empty(){
            tx.execute("UPDATE outbox SET state='cancelled' WHERE source='device' AND in_reply_to='' AND state='queued'",[])?;
        }
        let domain=mailbox.split('@').nth(1).unwrap_or("localhost");
        let mid=format!("<ema-device-{}@{}>",Uuid::new_v4(),domain);
        tx.execute("INSERT INTO outbox(id,message_id,recipient,subject,in_reply_to,refs,body,source,sender,created_at,kind)
            VALUES(?1,?2,?3,?4,?5,?5,?6,'device',?7,strftime('%s','now'),'device')",
            params![Uuid::new_v4().to_string(),mid,recipient,fmt::single_line(subject,150),reply_to,fmt::envelope("device",&mid,body),mailbox])?;
        tx.commit()?;
        Ok(true)
    }
    /// Verify the destination and originating mailbox again immediately before delivery.
    pub fn device_report_current(&self,id:&str,mailbox:&str,recipient:&str,enabled:bool)->Result<bool>{
        let c=self.lock()?;
        let valid=enabled && !recipient.is_empty() && c.query_row(
            "SELECT EXISTS(SELECT 1 FROM outbox WHERE id=?1 AND state='queued' AND source='device' AND sender=?2 AND recipient=?3)",
            params![id,mailbox,recipient],|r|r.get::<_,bool>(0))?;
        if !valid{c.execute("UPDATE outbox SET state='cancelled' WHERE id=?1 AND source='device' AND state='queued'",[id])?;}
        Ok(valid)
    }
    pub fn cancel_device_reports(&self)->Result<()>{
        self.lock()?.execute("UPDATE outbox SET state='cancelled' WHERE source='device' AND state='queued'",[])?;
        Ok(())
    }
    /// Query and enqueue are one transaction; retrying an IMAP UID/Message-ID cannot
    /// create duplicate receipts and the query never creates a job.
    pub fn queue_task_query(&self, incoming_mid:&str, mailbox:&str, recipient:&str, subject:&str,
        query:crate::task_query::Query, admin:bool, language:&str)->Result<bool>{
        use crate::task_query::{Query,Row};
        let scope=mailbox.trim().to_ascii_lowercase();
        let owner=recipient.trim().to_ascii_lowercase();
        anyhow::ensure!(!scope.is_empty(),"task query requires a mailbox");
        let mut c=self.lock()?;
        let tx=c.transaction()?;
        if tx.execute("INSERT OR IGNORE INTO task_query_events(mailbox,incoming_mid) VALUES(?1,?2)",params![scope,incoming_mid])?==0{return Ok(false);}
        let counts=tx.query_row("SELECT
            COUNT(CASE WHEN state='running' THEN 1 END),COUNT(CASE WHEN state='queued' THEN 1 END),
            COUNT(CASE WHEN state='awaiting_directory' THEN 1 END),COUNT(CASE WHEN state='completed' THEN 1 END),
            COUNT(CASE WHEN state='failed' THEN 1 END),COUNT(CASE WHEN state='interrupted' THEN 1 END)
            FROM jobs WHERE task_mailbox=?1 AND (?2 OR task_owner=?3)",params![scope,admin,owner],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?;
        let (one,before,session)=match query {
            Query::One(n)=>(Some(n),None,None),
            Query::History(n)=>(None,n,None),
            Query::Session(n)=>(None,None,Some(n)),
            _=>(None,None,None),
        };
        let rows=if query==Query::Invalid{Vec::new()}else{
            let mut st=tx.prepare("SELECT j.display_no,s.agent,j.task_subject,j.state,j.created_at,j.started_at,j.completed_at,
                (SELECT o.state FROM outbox o WHERE o.job_id=j.id AND o.kind='result' ORDER BY o.rowid DESC LIMIT 1),
                i.original_date,i.created_at,a.sent_at,r.created_at,r.sent_at,sn.display_no
                FROM jobs j JOIN sessions s ON s.id=j.session_id
                LEFT JOIN session_numbers sn ON sn.session_id=j.session_id AND sn.mailbox=j.task_mailbox
                LEFT JOIN outbox a ON a.id=j.ack_outbox_id
                LEFT JOIN mail_inbox i ON i.rowid=(SELECT mi.rowid FROM mail_inbox mi
                    WHERE lower(mi.mailbox)=j.task_mailbox AND mi.message_id=a.in_reply_to
                    ORDER BY mi.created_at,mi.rowid LIMIT 1)
                LEFT JOIN outbox r ON r.id=(SELECT ro.id FROM outbox ro WHERE ro.job_id=j.id AND ro.kind='result' ORDER BY ro.rowid DESC LIMIT 1)
                WHERE j.task_mailbox=?1 AND (?2 OR j.task_owner=?3) AND j.display_no IS NOT NULL
                AND (?4 IS NULL OR j.display_no=?4) AND (?5 IS NULL OR j.display_no<?5) AND (?7 IS NULL OR sn.display_no=?7)
                ORDER BY CASE WHEN ?6 AND j.state IN ('running','queued','awaiting_directory') THEN 0 ELSE 1 END, j.display_no DESC LIMIT 21")?;
            let mapped=st.query_map(params![scope,admin,owner,one,before,query==Query::Active,session],|r|Ok(Row{
                number:r.get(0)?,session_number:r.get(13)?,agent:r.get(1)?,subject:r.get(2)?,state:r.get(3)?,created:r.get(4)?,started:r.get(5)?,finished:r.get(6)?,result_delivery:r.get(7)?,
                sender_date:r.get::<_,Option<String>>(8)?.and_then(|v|chrono::DateTime::parse_from_rfc2822(&v).ok()).map(|v|v.timestamp()),
                received:r.get(9)?,ack_sent:r.get(10)?,result_queued:r.get(11)?,result_sent:r.get(12)?
            }))?;
            mapped.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let body=crate::task_query::render(language,query,&rows,counts,chrono::Utc::now().timestamp());
        let domain=mailbox.split('@').nth(1).unwrap_or("localhost");
        let mid=format!("<ema-query-{}@{}>",Uuid::new_v4(),domain);
        tx.execute("INSERT INTO outbox(id,message_id,recipient,subject,in_reply_to,refs,body,source,sender,created_at,kind)
          VALUES(?1,?2,?3,?4,?5,?5,?6,?7,?8,strftime('%s','now'),'query')",
          params![Uuid::new_v4().to_string(),mid,recipient,fmt::thread_subject(subject),incoming_mid,fmt::envelope("query",&mid,&body),
            if admin{"task_query_admin"}else{"task_query"},mailbox])?;
        tx.execute("UPDATE mail_inbox SET kind='task_query' WHERE message_id=?1 AND lower(mailbox)=?2",params![incoming_mid,scope])?;
        tx.commit()?;
        Ok(true)
    }
    /// Commands never invoke an Agent. Check the owner and mailbox, interrupt,
    /// deduplicate and queue the command reply in one transaction.
    pub fn queue_interrupt_command(&self,incoming_mid:&str,mailbox:&str,recipient:&str,subject:&str,
        number:Option<i64>,language:&str)->Result<bool>{
        let scope=mailbox.trim().to_ascii_lowercase();
        let owner=recipient.trim().to_ascii_lowercase();
        anyhow::ensure!(!scope.is_empty(),"interrupt requires a mailbox");
        let mut c=self.lock()?;
        let tx=c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if tx.execute("INSERT OR IGNORE INTO task_query_events(mailbox,incoming_mid) VALUES(?1,?2)",params![scope,incoming_mid])?==0{return Ok(false);}
        let body=if let Some(n)=number{
            let task:Option<(String,Option<i64>)>=tx.query_row("SELECT j.id,sn.display_no FROM jobs j
                LEFT JOIN session_numbers sn ON sn.session_id=j.session_id AND sn.mailbox=j.task_mailbox
                WHERE j.task_mailbox=?1 AND j.task_owner=?2 AND j.display_no=?3",
                params![scope,owner,n],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
            let result=if let Some((id,_))=&task{
                Self::interrupt_in(&tx,id,mailbox,Some(recipient),interrupt_reason(language))?
            }else{"not_found"};
            let status=match result{
                "requested"=>text(language,"已请求中断；待本机 Agent 进程停止后另发结果。","Interrupt requested; a result follows when the local Agent stops."),
                "interrupted"=>text(language,"已中断，任务未执行。","Interrupted; the task did not run."),
                "terminal"=>text(language,"任务已结束，无需中断。","Task already ended; no change."),
                "unsupported"=>text(language,"此运行中的远程会话不支持安全中断，请到 Agent 内停止。","This running remote session cannot be interrupted safely; stop it in the Agent."),
                _=>text(language,"未找到你在本设备邮箱中的任务。","No matching task owned by you in this device mailbox."),
            };
            match task.and_then(|(_,session)|session) {
                Some(s) => format!("S{s} · T{n} · {status}"),
                None => format!("T{n} · {status}"),
            }
        }else{text(language,"未执行。请发送主题 EMA Cancel T<任务号>，正文第一行 EMA-Device: <设备ID>。","No action taken. Use subject EMA Cancel T<task number> and first body line EMA-Device: <device ID>.").to_owned()};
        let domain=mailbox.split('@').nth(1).unwrap_or("localhost");
        let mid=format!("<ema-cancel-{}@{}>",Uuid::new_v4(),domain);
        tx.execute("INSERT INTO outbox(id,message_id,recipient,subject,in_reply_to,refs,body,source,sender,created_at,kind)
            VALUES(?1,?2,?3,?4,?5,?5,?6,'task_query',?7,strftime('%s','now'),'query')",
            params![Uuid::new_v4().to_string(),mid,recipient,fmt::thread_subject(subject),incoming_mid,fmt::envelope("query",&mid,&body),mailbox])?;
        tx.execute("UPDATE mail_inbox SET kind='task_query' WHERE message_id=?1 AND lower(mailbox)=?2",params![incoming_mid,scope])?;
        tx.commit()?;
        Ok(true)
    }
    pub fn task_query_current(&self,id:&str,mailbox:&str,allowed:bool,admin:bool)->Result<bool>{
        let c=self.lock()?;
        let valid=allowed && c.query_row("SELECT EXISTS(SELECT 1 FROM outbox WHERE id=?1 AND state='queued' AND kind='query' AND lower(sender)=lower(?2) AND (source='task_query' OR (source='task_query_admin' AND ?3)))",params![id,mailbox,admin],|r|r.get::<_,bool>(0))?;
        if !valid{c.execute("UPDATE outbox SET state='cancelled' WHERE id=?1 AND kind='query' AND state='queued'",[id])?;}
        Ok(valid)
    }
    pub fn pending_outbox(&self, include_task:bool) -> Result<Vec<Outbound>> {
        let c=self.lock()?;
        let mut st=c.prepare("SELECT id,message_id,recipient,subject,in_reply_to,refs,body,attempts,kind
            FROM outbox WHERE state='queued' AND next_attempt <= strftime('%s','now')
                AND (?1=1 OR source='hook')
            ORDER BY rowid LIMIT 20")?;
        let rows=st.query_map([include_task],|r| Ok(Outbound {id:r.get(0)?,message_id:r.get(1)?,
            recipient:r.get(2)?,subject:r.get(3)?,in_reply_to:r.get(4)?,
            references:r.get(5)?,body:r.get(6)?,attempts:r.get(7)?,kind:r.get(8)?}))?;
        let outgoing=rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(outgoing)
    }
    pub fn queue_connection_test(&self, mailbox: &str, recipient: &str, language: &str) -> Result<Outbound> {
        let domain=mailbox.split('@').nth(1).unwrap_or("localhost");
        let mut outgoing=Outbound {
            id:Uuid::new_v4().to_string(), message_id:format!("<ema-test-{}@{}>",Uuid::new_v4(),domain),
            recipient:recipient.to_string(), subject:text(language,"[连接测试] 邮件发送验证","[Connection test] Email delivery check").into(),
            in_reply_to:String::new(), references:String::new(),
            body:fmt::render(language, text(language,"这是 EMA 邮件发送测试，未创建 Agent 任务。","This is an EMA delivery test. No Agent task was created."),
                &[(text(language,"发送时间","Sent at"), &chrono::Utc::now().to_rfc3339())],
                &[(text(language,"验证范围","Scope"),text(language,"收到此邮件可确认本次 SMTP 投递；不代表入站轮询或 Agent 执行已验证。","Receipt confirms this SMTP delivery only. Inbound polling and Agent execution are not verified."))],
                "", &[]), attempts:0,
            kind:"test".to_string(),
        };
        outgoing.body=fmt::envelope("test",&outgoing.message_id,&outgoing.body);
        self.lock()?.execute("INSERT INTO outbox(id,message_id,recipient,subject,in_reply_to,refs,body,source,sender,state,created_at,kind)
            VALUES(?1,?2,?3,?4,'','',?5,'test',?6,'sending',strftime('%s','now'),'test')",
            params![outgoing.id,outgoing.message_id,outgoing.recipient,outgoing.subject,outgoing.body,mailbox])?;
        Ok(outgoing)
    }
    pub fn outbox_result(&self,id:&str,error:Option<&str>,attempts:i64,retry:bool,mailbox:&str)->Result<()> {
        let mut c=self.lock()?;
        let tx=c.transaction()?;
        if error.is_none() {
            tx.execute("UPDATE outbox SET state='sent',attempts=attempts+1,sent_at=strftime('%s','now'),sender=?2 WHERE id=?1",params![id,mailbox])?;
        } else if !retry {
            tx.execute("UPDATE outbox SET state='failed',attempts=attempts+1,last_error=?2,sender=?3 WHERE id=?1",params![id,error,mailbox])?;
        } else {
            let delay=60_i64.saturating_mul(1_i64 << attempts.min(6));
            tx.execute("UPDATE outbox SET attempts=attempts+1,
                next_attempt=strftime('%s','now')+?2,last_error=?3,sender=?4 WHERE id=?1",params![id,delay,error,mailbox])?;
        }
        tx.execute("INSERT INTO outbox_attempts(outbox_id,attempted_at,state,error) VALUES(?1,strftime('%s','now'),?2,?3)",
            params![id,if error.is_none() {"sent"} else {"failed"},error.unwrap_or("")])?;
        tx.commit()?;
        self.1.notify_one();
        Ok(())
    }
    pub fn stats(&self)->Result<Stats> {
        let c=self.lock()?;
        Ok(Stats{
            hook_reports:c.query_row("SELECT COUNT(*) FROM hook_events",[],|r|r.get(0))?,
            hook_sent:c.query_row("SELECT COUNT(*) FROM outbox WHERE source='hook' AND state='sent'",[],|r|r.get(0))?,
            hook_pending:c.query_row("SELECT COUNT(*) FROM outbox WHERE source='hook' AND state='queued'",[],|r|r.get(0))?,
            total_sessions:c.query_row("SELECT COUNT(*) FROM sessions",[],|r|r.get(0))?,
            completed_jobs:c.query_row("SELECT COUNT(*) FROM jobs WHERE state='completed'",[],|r|r.get(0))?,
            failed_jobs:c.query_row("SELECT COUNT(*) FROM jobs WHERE state IN ('failed','interrupted')",[],|r|r.get(0))?,
            pending_jobs:c.query_row("SELECT COUNT(*) FROM jobs WHERE state='queued'",[],|r|r.get(0))?,
            running_jobs:c.query_row("SELECT COUNT(*) FROM jobs WHERE state='running'",[],|r|r.get(0))?,
            received_messages:c.query_row("SELECT COUNT(*) FROM messages WHERE direction='in'",[],|r|r.get(0))?,
            last_activity:c.query_row("SELECT MAX(time) FROM (SELECT created_at AS time FROM messages UNION ALL SELECT created_at AS time FROM hook_events)",[],|r|r.get(0))?,
        })
    }
}

#[cfg(test)]
mod concurrency_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn fixture(db:&Database,session:&str,agent:&str,job:&str,ack:bool){
        let c=db.lock().unwrap();
        c.execute("INSERT OR IGNORE INTO sessions(id,owner,agent,project,subject,root_mid,last_mid,created_at) VALUES(?1,'tester@example.com',?2,'test','fixture',?1,?1,0)",params![session,agent]).unwrap();
        let ack_id=if ack{None}else{Some(format!("ack-{job}"))};
        if let Some(ref id)=ack_id{
            c.execute("INSERT INTO outbox(id,message_id,recipient,subject,in_reply_to,refs,body,state) VALUES(?1,?1,'tester@example.com','ack','','','','queued')",[id]).unwrap();
        }
        c.execute("INSERT INTO jobs(id,session_id,prompt,state,ack_outbox_id,task_mailbox,task_owner,task_subject) VALUES(?1,?2,'fixture','queued',?3,'test@example.com','tester@example.com','fixture')",params![job,session,ack_id]).unwrap();
    }

    #[test]
    fn running_task_count_tracks_only_running_jobs() {
        let dir=std::env::temp_dir().join(format!("ema-tray-running-count-{}",Uuid::new_v4()));
        let db=Database::open(&dir.join("ema.db")).unwrap();
        fixture(&db,"s1","codex","j1",true);
        fixture(&db,"s2","pi","j2",true);
        fixture(&db,"s3","pi","j3",true);
        assert_eq!(db.running_task_count().unwrap(),0);
        {
            let c=db.lock().unwrap();
            c.execute("UPDATE jobs SET state='awaiting_directory' WHERE id='j3'",[]).unwrap();
        }
        let limits=BTreeMap::new();
        assert!(db.claim_with_limits(&limits).unwrap().is_some());
        assert_eq!(db.running_task_count().unwrap(),1);
        assert!(db.claim_with_limits(&limits).unwrap().is_some());
        assert_eq!(db.running_task_count().unwrap(),2);
        assert!(db.claim_with_limits(&limits).unwrap().is_none());
        db.finish("j1",true,"ok").unwrap();
        assert_eq!(db.running_task_count().unwrap(),1);
        db.finish("j2",false,"failed").unwrap();
        assert_eq!(db.running_task_count().unwrap(),0);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn default_three_slots_per_agent() {
        let dir=std::env::temp_dir().join(format!("ema-default-concurrency-{}",Uuid::new_v4()));
        let db=Database::open(&dir.join("ema.db")).unwrap();
        for n in 1..=4 {
            fixture(&db,&format!("s{n}"),"codex",&format!("j{n}"),true);
        }
        fixture(&db,"pi-session","pi","pi-job",true);
        let limits=BTreeMap::new();
        for n in 1..=3 {
            assert_eq!(db.claim_with_limits(&limits).unwrap().unwrap().id,format!("j{n}"));
        }
        assert_eq!(db.claim_with_limits(&limits).unwrap().unwrap().id,"pi-job");
        assert!(db.claim_with_limits(&limits).unwrap().is_none());
        db.finish("j1",true,"ok").unwrap();
        assert_eq!(db.claim_with_limits(&limits).unwrap().unwrap().id,"j4");
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn more_than_sixteen_independent_tasks_can_be_claimed(){
        let dir=std::env::temp_dir().join(format!("ema-large-concurrency-{}",Uuid::new_v4()));
        let db=Database::open(&dir.join("ema.db")).unwrap();
        for n in 0..35 {fixture(&db,&format!("s{n}"),"codex",&format!("j{n}"),true);}
        let limits=BTreeMap::from([("codex".to_owned(),32)]);
        for _ in 0..32 {assert!(db.claim_with_limits(&limits).unwrap().is_some());}
        assert!(db.claim_with_limits(&limits).unwrap().is_none());
        drop(db);std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn per_agent_concurrency_respects_session_order_and_ack() {
        let dir=std::env::temp_dir().join(format!("ema-concurrency-{}",Uuid::new_v4()));
        let db=Database::open(&dir.join("ema.db")).unwrap();
        fixture(&db,"s1","codex","j1",true);
        fixture(&db,"s1","codex","j2",true);
        fixture(&db,"s2","codex","j3",true);
        fixture(&db,"s3","pi","j4",true);
        fixture(&db,"s4","codex","j5",false);
        fixture(&db,"s4","codex","j6",true);
        let mut limits=BTreeMap::from([("codex".to_owned(),2)]);
        let claim=|limits:&BTreeMap<String,u32>|db.claim_with_limits(limits).unwrap().map(|job|job.id);
        assert_eq!(claim(&limits).as_deref(),Some("j1"));
        assert_eq!(claim(&limits).as_deref(),Some("j3")); // same session waits
        assert_eq!(claim(&limits).as_deref(),Some("j4")); // independent Pi
        assert_eq!(claim(&limits),None);
        limits.insert("codex".into(),1);
        db.finish("j1",true,"ok").unwrap();
        assert_eq!(claim(&limits),None); // lowering does not stop j3
        db.finish("j3",true,"ok").unwrap();
        assert_eq!(claim(&limits).as_deref(),Some("j2"));
        db.finish("j2",true,"ok").unwrap();
        assert_eq!(claim(&limits),None); // unsent ACK blocks prior and later turn
        db.outbox_result("ack-j5",None,0,true,"test@example.com").unwrap();
        assert_eq!(claim(&limits).as_deref(),Some("j5"));
        db.finish("j5",true,"ok").unwrap();
        assert_eq!(claim(&limits).as_deref(),Some("j6"));
        db.finish("j6",true,"ok").unwrap();
        db.finish("j4",true,"ok").unwrap();
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
