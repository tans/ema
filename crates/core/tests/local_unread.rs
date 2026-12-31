use ema_core::{db::Database, mail::FetchedMail};
use rusqlite::params;
use std::path::PathBuf;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ema-unread-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn open(&self) -> Database { Database::open(&self.0.join("test.db")).unwrap() }
}
impl Drop for Temp {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}
fn incoming(db: &Database, uid: u32, mid: &str, kind: &str) -> String {
    let mail = FetchedMail {
        uid, message_id: mid.into(), sender: "sender@example.com".into(), recipient: "me@example.com".into(),
        cc: String::new(), references: String::new(), original_date: String::new(),
        subject: "Original [subject]".into(), body: "Original body".into(), archive_note: String::new(),
        message: None, problem: "",
    };
    db.record_incoming("me@example.com", 1, &mail).unwrap();
    db.set_inbound_kind(mid, kind).unwrap();
    format!("in:me@example.com:1:{uid}")
}
fn outgoing(db: &Database, id: &str, kind: &str, state: &str) {
    db.0.lock().unwrap().execute("INSERT INTO outbox(id,message_id,recipient,subject,in_reply_to,refs,body,kind,state,created_at)
        VALUES(?1,?2,'me@example.com','Subject','','','Body',?3,?4,10)",
        params![id, format!("<{id}>"), kind, state]).unwrap();
}
fn consistent(db: &Database) {
    let rows = db.mail_history("", 0).unwrap();
    assert_eq!(db.unread_count().unwrap(), rows.iter().filter(|r| r.unread).count() as i64);
}

#[test]
fn migration_reads_old_rows_and_restart_preserves_only_explicit_reads() {
    let temp = Temp::new();
    {
        let db = temp.open();
        // Recreate the exact pre-unread schema, with both old sent and queued rows.
        db.0.lock().unwrap().execute_batch("DROP VIEW ema_unread;
            ALTER TABLE mail_inbox DROP COLUMN ema_read;
            ALTER TABLE outbox DROP COLUMN ema_read;").unwrap();
        incoming(&db, 1, "<old>", "new_task");
        outgoing(&db, "old-sent", "hook", "sent");
        outgoing(&db, "old-queued", "result", "queued");
    }
    let db = temp.open();
    assert_eq!(db.unread_count().unwrap(), 0);
    db.outbox_result("old-queued", None, 0, true, "me@example.com").unwrap();
    assert_eq!(db.unread_count().unwrap(), 0);
    let read = incoming(&db, 2, "<read>", "resume_task");
    let unread = incoming(&db, 3, "<unread>", "new_task");
    assert_eq!(db.unread_count().unwrap(), 2);
    db.mark_mail_read(&read).unwrap();
    db.mark_mail_read(&read).unwrap();
    db.set_inbound_kind("<read>", "resume_task").unwrap();
    assert_eq!(db.unread_count().unwrap(), 1);
    let record = db.mail_record(&read).unwrap().unwrap();
    assert!(!record.unread);
    assert_eq!(record.subject, "Original [subject]");
    assert_eq!(record.body, "Original body");
    drop(db);
    let db = temp.open();
    assert!(!db.mail_record(&read).unwrap().unwrap().unread);
    assert!(db.mail_record(&unread).unwrap().unwrap().unread);
    consistent(&db);
}

#[test]
fn kinds_echoes_duplicates_and_smtp_states_share_one_counting_rule() {
    let temp = Temp::new();
    let db = temp.open();
    for (uid, kind) in ["new_task", "resume_task", "invalid", "echo", "unrelated", "test"].iter().enumerate() {
        incoming(&db, uid as u32, &format!("<in-{kind}>"), kind);
    }
    assert_eq!(db.unread_count().unwrap(), 3);
    incoming(&db, 40, "<in-new_task>", "new_task");
    assert_eq!(db.unread_count().unwrap(), 3);
    db.mark_mail_read("in:me@example.com:1:40").unwrap();
    assert_eq!(db.unread_count().unwrap(), 2);
    db.record_local_reply("<local>", "me@example.com", "me@example.com", "", "Subject", "Body").unwrap();
    assert_eq!(db.unread_count().unwrap(), 2);
    for kind in ["new_task_ack", "resume_ack", "progress", "result", "error", "hook"] {
        outgoing(&db, kind, kind, "queued");
    }
    for state in ["queued", "sending", "failed", "unknown"] {
        outgoing(&db, &format!("state-{state}"), "hook", state);
    }
    outgoing(&db, "test", "test", "sent");
    assert_eq!(db.unread_count().unwrap(), 2);
    for kind in ["new_task_ack", "resume_ack", "progress", "result", "error", "hook"] {
        db.outbox_result(kind, None, 0, true, "me@example.com").unwrap();
    }
    assert_eq!(db.unread_count().unwrap(), 8);
    incoming(&db, 50, "<rewritten-echo>", "echo");
    db.record_alias("<rewritten-echo>", "<hook>").unwrap();
    incoming(&db, 51, "<hook>", "new_task"); // Defensive same-ID exclusion, even if misclassified.
    assert_eq!(db.unread_count().unwrap(), 8);
    db.mark_mail_read("out:hook").unwrap();
    db.outbox_result("hook", None, 1, true, "me@example.com").unwrap();
    assert_eq!(db.unread_count().unwrap(), 7);
    db.outbox_result("state-queued", Some("SMTP failure"), 0, false, "me@example.com").unwrap();
    assert_eq!(db.unread_count().unwrap(), 7);
    db.mark_mail_read("out:state-sending").unwrap();
    db.outbox_result("state-sending", None, 0, false, "me@example.com").unwrap();
    assert_eq!(db.unread_count().unwrap(), 7); // State updates never reset read state.
    consistent(&db);
}

#[test]
fn filters_are_applied_before_paging_and_queries_never_mark_read() {
    let temp = Temp::new();
    let db = temp.open();
    for uid in 1..=110 {
        incoming(&db, uid, &format!("<mail-{uid}>"), if uid % 2 == 0 { "echo" } else { "new_task" });
    }
    let hidden = vec!["echo".to_owned()];
    let first = db.mail_history_filtered("Original", 0, &hidden).unwrap();
    let second = db.mail_history_filtered("Original", 50, &hidden).unwrap();
    assert_eq!(first.len(), 51);
    assert_eq!(second.len(), 5);
    assert!(first.iter().chain(&second).all(|r| r.kind == "new_task" && r.unread));
    assert!(!first[..50].iter().any(|a| second.iter().any(|b| a.id == b.id)));
    assert_eq!(db.unread_count().unwrap(), 55);
    assert!(db.mail_history("no match", 0).unwrap().is_empty());
    assert_eq!(db.unread_count().unwrap(), 55);
}

#[tokio::test]
async fn mutations_notify_backend_without_a_frontend() {
    let temp = Temp::new();
    let db = temp.open();
    let id = incoming(&db, 1, "<notify>", "new_task");
    tokio::time::timeout(std::time::Duration::from_millis(100), db.mail_changed()).await.unwrap();
    db.mark_mail_read(&id).unwrap();
    tokio::time::timeout(std::time::Duration::from_millis(100), db.mail_changed()).await.unwrap();
    outgoing(&db, "notify-out", "result", "queued");
    db.outbox_result("notify-out", None, 0, false, "me@example.com").unwrap();
    tokio::time::timeout(std::time::Duration::from_millis(100), db.mail_changed()).await.unwrap();
    assert_eq!(db.unread_count().unwrap(), 1);
}
