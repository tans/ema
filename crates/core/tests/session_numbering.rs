use ema_core::db::{Database, Session};
use rusqlite::Connection;
use std::{
    path::Path,
    sync::{Arc, Barrier},
    thread,
};

const MAILBOX: &str = "mailbox@example.com";
const OTHER: &str = "other@example.com";
const OWNER: &str = "owner@example.com";

fn store(db: &Database, mid: &str, mailbox: &str, session: Option<&Session>) -> Option<String> {
    db.store_inbound(
        mid,
        OWNER,
        session,
        "codex",
        "_agent_memory",
        "codex Same subject",
        "Run the task",
        None,
        true,
        mailbox,
        "Run the task",
        None,
        "en",
    )
    .unwrap()
}

#[test]
fn session_numbering_migrates_wal_history_and_survives_a_new_process() {
    const CHILD_DB: &str = "EMA_TEST_SESSION_NUMBERING_CHILD_DB";
    if let Some(path) = std::env::var_os(CHILD_DB) {
        let db = Database::open(Path::new(&path)).unwrap();
        let original = db
            .find_by_references(&["<historical-first@test>".into()])
            .unwrap()
            .unwrap();
        let old_job = db.task_id_for_number(MAILBOX, 2).unwrap().unwrap();
        assert_eq!(
            db.task_detail(MAILBOX, &old_job)
                .unwrap()
                .unwrap()
                .task
                .session_number,
            Some(1)
        );
        assert_eq!(
            store(&db, "<after-restart@test>", MAILBOX, Some(&original)),
            Some(original.id)
        );
        let next = db.task_id_for_number(MAILBOX, 10).unwrap().unwrap();
        assert_eq!(
            db.task_detail(MAILBOX, &next)
                .unwrap()
                .unwrap()
                .task
                .session_number,
            Some(1)
        );
        store(&db, "<new-after-restart@test>", MAILBOX, None).unwrap();
        let next = db.task_id_for_number(MAILBOX, 11).unwrap().unwrap();
        assert_eq!(
            db.task_detail(MAILBOX, &next)
                .unwrap()
                .unwrap()
                .task
                .session_number,
            Some(3)
        );
        return;
    }

    let dir = std::env::temp_dir().join(format!("ema-session-history-{}", uuid::Uuid::new_v4()));
    let path = dir.join("ema.db");
    let db = Database::open(&path).unwrap();
    let first = store(&db, "<historical-first@test>", MAILBOX, None).unwrap();
    let session = db.session(&first).unwrap();
    let second = store(&db, "<historical-second@test>", MAILBOX, None).unwrap();
    store(&db, "<historical-reply@test>", MAILBOX, Some(&session)).unwrap();
    store(&db, "<historical-other@test>", OTHER, None).unwrap();
    store(&db, "<historical-unknown@test>", "", None).unwrap();
    let first_job = db.task_id_for_number(MAILBOX, 1).unwrap().unwrap();
    let reply_job = db.task_id_for_number(MAILBOX, 3).unwrap().unwrap();
    let old_outbox = db.pending_outbox(true).unwrap().len();
    // Recreate the 0.3.1 ledger with gaps and a high-water mark above its largest T.
    let old = Connection::open(&path).unwrap();
    old.execute_batch(
        "PRAGMA wal_autocheckpoint=0;
        DROP TABLE session_numbers;
        DROP TABLE session_sequences;
        DROP INDEX jobs_mailbox_session_number;
        UPDATE jobs SET display_no=7 WHERE task_mailbox='mailbox@example.com' AND display_no=3;
        UPDATE jobs SET display_no=4 WHERE task_mailbox='mailbox@example.com' AND display_no=2;
        UPDATE jobs SET display_no=2 WHERE task_mailbox='mailbox@example.com' AND display_no=1;
        UPDATE task_sequences SET high_water=9 WHERE mailbox='mailbox@example.com';",
    )
    .unwrap();
    drop(db);

    // Two independent writers contend to migrate the same WAL at startup.
    let barrier = Arc::new(Barrier::new(2));
    thread::scope(|scope| {
        for _ in 0..2 {
            let barrier = barrier.clone();
            let path = &path;
            scope.spawn(move || {
                barrier.wait();
                Database::open(path).unwrap();
            });
        }
    });
    let backups: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|p| p.to_string_lossy().contains("before-session-numbers-"))
        .collect();
    assert_eq!(backups.len(), 1);
    let backup = Connection::open(&backups[0]).unwrap();
    let number = backup
        .query_row(
            "SELECT display_no FROM jobs WHERE id=?1",
            [&reply_job],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(number, 7);
    let session_table = backup
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='session_numbers'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(session_table, 0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&backups[0]).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    drop(backup);
    drop(old);

    let db = Database::open(&path).unwrap();
    assert_eq!(db.pending_outbox(true).unwrap().len(), old_outbox);
    let a = db.task_detail(MAILBOX, &first_job).unwrap().unwrap().task;
    let b = db.task_detail(MAILBOX, &reply_job).unwrap().unwrap().task;
    assert_eq!(
        (&a.session_id, a.session_number, a.number),
        (&first, Some(1), Some(2))
    );
    assert_eq!(
        (&b.session_id, b.session_number, b.number),
        (&first, Some(1), Some(7))
    );
    let other_group = db.task_groups(MAILBOX, "S2", "all", 0).unwrap();
    assert_eq!(other_group.groups[0].latest.session_id, second);
    assert!(db.task_id_for_number(MAILBOX, 1).unwrap().is_none());
    let other = db.task_id_for_number(OTHER, 1).unwrap().unwrap();
    assert_eq!(
        db.task_detail(OTHER, &other)
            .unwrap()
            .unwrap()
            .task
            .session_number,
        Some(1)
    );
    assert!(db.task_detail(OTHER, &reply_job).unwrap().is_none());
    drop(db);

    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "session_numbering_migrates_wal_history_and_survives_a_new_process",
        ])
        .env(CHILD_DB, &path)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn session_numbering_allocates_once_per_command_under_concurrent_writers() {
    const WORKERS: usize = 8;
    let dir = std::env::temp_dir().join(format!("ema-session-concurrent-{}", uuid::Uuid::new_v4()));
    let path = dir.join("ema.db");
    let db = Database::open(&path).unwrap();
    let first = store(&db, "<original@test>", MAILBOX, None).unwrap();
    let first = db.session(&first).unwrap();
    let barrier = Arc::new(Barrier::new(WORKERS));
    thread::scope(|scope| {
        for i in 0..WORKERS {
            let db = Database::open(&path).unwrap();
            let barrier = barrier.clone();
            let first = &first;
            scope.spawn(move || {
                barrier.wait();
                assert_eq!(
                    store(&db, &format!("<follow-{i}@test>"), MAILBOX, Some(first)),
                    Some(first.id.clone())
                );
                store(&db, &format!("<new-{i}@test>"), MAILBOX, None).unwrap();
                store(&db, "<duplicated@test>", MAILBOX, None);
            });
        }
    });
    let groups = db.task_groups(MAILBOX, "", "all", 0).unwrap().groups;
    let mut sessions = groups
        .iter()
        .map(|g| g.latest.session_number.unwrap())
        .collect::<Vec<_>>();
    sessions.sort_unstable();
    assert_eq!(sessions, (1..=(WORKERS + 2) as i64).collect::<Vec<_>>());
    let mut tasks = db
        .task_list(MAILBOX, "", "all", 0)
        .unwrap()
        .rows
        .into_iter()
        .map(|r| r.number.unwrap())
        .collect::<Vec<_>>();
    tasks.sort_unstable();
    assert_eq!(tasks, (1..=(WORKERS * 2 + 2) as i64).collect::<Vec<_>>());
    let first_group = groups
        .iter()
        .find(|g| g.latest.session_number == Some(1))
        .unwrap();
    let replies = db
        .session_tasks(MAILBOX, &first_group.latest.id, "", "all", 0)
        .unwrap();
    assert_eq!(replies.len(), WORKERS + 1);
    assert!(replies.iter().all(|r| r.session_id == first.id));
    assert_eq!(db.pending_outbox(true).unwrap().len(), WORKERS * 2 + 2);
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}
