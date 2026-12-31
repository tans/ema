use super::*;
use crate::{mail, Gateway};
use std::sync::Arc;

const OWNER: &str = "owner@example.test";
const OTHER: &str = "other@example.test";
const MAILBOX: &str = "ema@example.test";

struct Fixture {
    gw: Arc<Gateway>,
    cfg: Settings,
    path: PathBuf,
}
impl Fixture {
    fn create() -> Self {
        let path = std::env::temp_dir().join(format!("ema-steer-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        let mut cfg = Settings::default();
        cfg.enabled = true;
        cfg.mail.address = MAILBOX.into();
        cfg.language = "en".into();
        cfg.allowlist = vec![OWNER.into(), OTHER.into()];
        cfg.write(&path).unwrap();
        let gw = Gateway::open(path.clone()).unwrap();
        Self { gw, cfg, path }
    }

    fn insert(&self, mid: &str, agent: &str, mailbox: &str, body: &str) -> String {
        self.gw
            .database
            .store_inbound(
                mid,
                OWNER,
                None,
                agent,
                "_agent_memory",
                "Test task",
                body,
                Some(self.path.to_str().unwrap()),
                true,
                mailbox,
                body,
                None,
                "en",
            )
            .unwrap();
        self.gw
            .database
            .find_by_references(&[mid.to_owned()])
            .unwrap()
            .unwrap()
            .id
    }

    fn acknowledge(&self) {
        for receipt in self.gw.database.pending_outbox(true).unwrap() {
            self.gw
                .database
                .outbox_result(&receipt.id, None, receipt.attempts, true, MAILBOX)
                .unwrap();
        }
    }

    fn mail(
        &self,
        id: &str,
        sender: &str,
        subject: &str,
        body: &str,
        references: &str,
    ) -> mail::Incoming {
        mail::parse(1,format!("From: {sender}\r\nTo: {MAILBOX}\r\nMessage-ID: <{id}@example.test>\r\nSubject: {subject}\r\nReferences: {references}\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n{body}").as_bytes()).unwrap()
    }

    async fn steer(&self, id: &str, sender: &str, target: &str, device: &str, text: &str) {
        let mail = self.mail(
            id,
            sender,
            &format!("EMA Steer {target}"),
            &format!("EMA-Device: {device}\r\n{text}"),
            "<task@example.test>",
        );
        assert_eq!(self.gw.on_message(&self.cfg, mail).await.unwrap(), "steer");
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exact_target_deduplication_and_end_race() {
    let mut fixture = Fixture::create();
    // Ordinary reply routing probes --version before queuing. The worker is
    // driven directly in this test, so no installed model is needed.
    fixture.cfg.codex_command = "/usr/bin/true".into();
    let f = Arc::new(fixture);
    let task = "<task@example.test>";
    f.insert(task, "codex", MAILBOX, "original");
    let id =
        f.gw.database
            .task_id_for_number(MAILBOX, 1)
            .unwrap()
            .unwrap();
    let device = f.gw.device_id().unwrap();
    f.steer("queued", OWNER, "T1", &device, "change").await;
    f.acknowledge();
    assert_eq!(
        f.gw.database
            .claim_with_limits(&f.cfg.agent_concurrency)
            .unwrap()
            .unwrap()
            .id,
        id
    );
    let active = f.gw.steer_runs.start(&id);
    assert!(f.gw.task_detail(&id).unwrap().unwrap().can_steer);
    f.steer("owner", OTHER, "T1", &device, "change").await;
    f.steer("device", OWNER, "T1", "other-device", "change")
        .await;
    f.steer("session", OWNER, "S1", &device, "change").await;
    f.steer("quote", OWNER, "T1", &device, "> change").await;
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let duplicate = {
        let (f, device, barrier) = (f.clone(), device.clone(), barrier.clone());
        tokio::spawn(async move {
            barrier.wait().await;
            f.steer("ok", OWNER, "T1", &device, "change").await;
        })
    };
    barrier.wait().await;
    f.steer("ok", OWNER, "T1", &device, "change").await;
    duplicate.await.unwrap();
    f.steer("last", OWNER, "T1", &device, "change again").await;
    let request = f.gw.database.claim_steer(&id).unwrap().unwrap();
    assert_eq!(request.id, "<ok@example.test>");
    assert_eq!(request.body, "change");
    f.gw.database
        .update_steer(&request, Status::Accepted)
        .unwrap();
    assert_eq!(f.gw.database.stats().unwrap().running_jobs, 1);
    assert_eq!(
        f.gw.database
            .task_list(MAILBOX, "", "all", 0)
            .unwrap()
            .rows
            .len(),
        1
    );

    let ordinary = f.mail(
        "ordinary",
        OWNER,
        "Re: EMA Steer T1",
        "EMA Steer T1\r\n> previous command",
        task,
    );
    assert_eq!(f.gw.on_message(&f.cfg, ordinary).await.unwrap(), "queued");
    assert_eq!(f.gw.database.stats().unwrap().pending_jobs, 1);
    assert!(f
        .gw
        .database
        .claim_with_limits(&f.cfg.agent_concurrency)
        .unwrap()
        .is_none());

    assert_eq!(f.gw.interrupt_task(&id).unwrap(), "requested");
    assert!(!f.gw.task_detail(&id).unwrap().unwrap().can_steer);
    assert!(f.gw.database.claim_steer(&id).unwrap().is_none());
    drop(active);
    f.gw.database.close_steer(&id, Status::Ended).unwrap();
    f.gw.database.finish(&id, false, "interrupted").unwrap();
    f.steer("ended", OWNER, "T1", &device, "too late").await;
    let detail = f.gw.task_detail(&id).unwrap().unwrap();
    assert_eq!(
        detail
            .steer_events
            .iter()
            .filter(|event| event.request_id == "<ok@example.test>")
            .map(|event| event.state)
            .collect::<Vec<_>>(),
        [Status::Received, Status::Accepted, Status::Unconfirmed]
    );
    assert!(detail
        .steer_events
        .iter()
        .any(|event| event.request_id == "<last@example.test>" && event.state == Status::Ended));
    assert!(!detail.steer_events.iter().any(|event| matches!(
        event.request_id.as_str(),
        "<owner@example.test>" | "<device@example.test>"
    )));
    let receipts = f.gw.database.pending_outbox(true).unwrap();
    assert!(receipts
        .iter()
        .any(|mail| mail.in_reply_to == "<owner@example.test>"
            && mail.body.contains("No matching task")));
    assert!(receipts
        .iter()
        .any(|mail| mail.in_reply_to == "<device@example.test>"
            && mail.body.contains("device ID does not match")));
    assert!(receipts
        .iter()
        .any(|mail| mail.in_reply_to == "<ended@example.test>" && mail.body.contains("ended")));
    f.acknowledge();
    let next =
        f.gw.database
            .claim_with_limits(&f.cfg.agent_concurrency)
            .unwrap()
            .unwrap();
    assert_eq!(next.session_id, detail.task.session_id);
    assert_ne!(next.id, id);
    assert_eq!(
        f.gw.database
            .task_id_for_number(MAILBOX, 2)
            .unwrap()
            .unwrap(),
        next.id
    );
}

#[tokio::test]
async fn unsupported_and_disconnected_requests_have_terminal_receipts() {
    let f = Fixture::create();
    f.insert("<unsupported-target@example.test>", "cc", MAILBOX, "test");
    f.insert("<disconnect-target@example.test>", "codex", MAILBOX, "test");
    f.acknowledge();
    let running =
        f.gw.database
            .claim_with_limits(&f.cfg.agent_concurrency)
            .unwrap()
            .unwrap();
    let device = f.gw.device_id().unwrap();
    f.steer("unsupported", OWNER, "T1", &device, "change").await;
    f.gw.database.finish(&running.id, true, "done").unwrap();
    let running =
        f.gw.database
            .claim_with_limits(&f.cfg.agent_concurrency)
            .unwrap()
            .unwrap();
    let _active = f.gw.steer_runs.start(&running.id);
    let request_id = uuid::Uuid::new_v4().to_string();
    for _ in 0..2 {
        assert_eq!(
            f.gw.steer_task(&running.id, &request_id, "desktop change")
                .unwrap(),
            Status::Received
        );
    }
    f.steer("disconnect", OWNER, "T2", &device, "mail change")
        .await;
    let request = f.gw.database.claim_steer(&running.id).unwrap().unwrap();
    assert_eq!(request.id, format!("desktop:{request_id}"));
    f.gw.database
        .update_steer(&request, Status::Accepted)
        .unwrap();
    f.gw.database
        .close_steer(&running.id, Status::Disconnected)
        .unwrap();
    let detail = f.gw.task_detail(&running.id).unwrap().unwrap();
    assert_eq!(
        detail
            .steer_events
            .iter()
            .filter(|event| event.state == Status::Received)
            .count(),
        2
    );
    assert_eq!(
        detail
            .steer_events
            .iter()
            .filter(|event| event.state == Status::Disconnected)
            .count(),
        2
    );
    let receipts = f.gw.database.pending_outbox(true).unwrap();
    assert!(receipts
        .iter()
        .any(|mail| mail.in_reply_to == "<unsupported@example.test>"
            && mail.body.contains("does not support")));
    assert!(receipts
        .iter()
        .any(|mail| mail.in_reply_to == "<disconnect@example.test>"
            && mail.body.contains("disconnected")));
    assert!(f.gw.database.claim_steer(&running.id).unwrap().is_none());
}

#[tokio::test]
#[ignore = "uses the installed model with its existing authorization"]
async fn live_mail_steers_one_native_run() {
    let f = Fixture::create();
    let agent = std::env::var("EMA_LIVE_STEER_AGENT").unwrap_or_else(|_| "codex".into());
    assert!(matches!(agent.as_str(), "codex" | "pi"));
    let marker = format!("EMA_CORRECTED_{}", uuid::Uuid::new_v4().simple());
    let original = f.insert("<live-task@example.test>",&agent,MAILBOX,
        "Use the shell tool exactly once to run sleep 15 and wait for it. Do not modify files or use external services. Output EMA_BASELINE_ONLY as your only final text unless corrected by a later user message.");
    f.acknowledge();
    let id =
        f.gw.database
            .task_id_for_number(MAILBOX, 1)
            .unwrap()
            .unwrap();
    let task = {
        let (gw, cfg) = (f.gw.clone(), f.cfg.clone());
        tokio::spawn(async move { gw.work_once(cfg).await })
    };
    tokio::time::timeout(Duration::from_secs(60),async {
        loop {
            assert!(!task.is_finished(),"Agent ended before the isolated long tool started: {:?}",
                f.gw.task_detail(&id).unwrap().unwrap().result);
            let conn = rusqlite::Connection::open(f.path.join("ema.db")).unwrap();
            let tool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE job_id=?1 AND kind='item.started' AND summary IN ('commandExecution','toolExecution'))",
                [&id], |r|r.get::<_,bool>(0)).unwrap();
            if tool && f.gw.task_detail(&id).unwrap().unwrap().can_steer { break; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.unwrap();
    let device = f.gw.device_id().unwrap();
    f.steer("live-change",OWNER,"T1",&device,&format!(
        "After the ongoing command finishes, output exactly {marker} and nothing else. Do not run another command.")).await;
    assert_eq!(f.gw.database.stats().unwrap().running_jobs, 1);
    tokio::time::timeout(Duration::from_secs(60), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let detail = f.gw.task_detail(&id).unwrap().unwrap();
    assert_eq!(detail.result.as_deref(), Some(marker.as_str()));
    assert_eq!(detail.task.state, "completed");
    assert_eq!(detail.task.session_id, original);
    assert_eq!(
        f.gw.database
            .task_list(MAILBOX, "", "all", 0)
            .unwrap()
            .rows
            .len(),
        1
    );
    assert_eq!(
        detail
            .steer_events
            .iter()
            .map(|event| event.state)
            .collect::<Vec<_>>(),
        [Status::Received, Status::Accepted, Status::Entered]
    );
    assert!(f
        .gw
        .database
        .pending_outbox(true)
        .unwrap()
        .iter()
        .any(|mail| mail.in_reply_to == "<live-change@example.test>"
            && mail.body.contains("original task's active native run")));
    println!("{agent}: S1/T1 completed with the correction and three receipts; no new task");

    let native =
        f.gw.database
            .session(&original)
            .unwrap()
            .agent_session
            .unwrap();
    let reply = f.mail(
        "live-continue",
        OWNER,
        "Re: Test task",
        "Repeat your last final response verbatim. Do not use any tools.",
        "<live-task@example.test>",
    );
    assert_eq!(f.gw.on_message(&f.cfg, reply).await.unwrap(), "queued");
    f.acknowledge();
    tokio::time::timeout(Duration::from_secs(60), f.gw.work_once(f.cfg.clone()))
        .await
        .unwrap()
        .unwrap();
    let continued =
        f.gw.database
            .task_id_for_number(MAILBOX, 2)
            .unwrap()
            .unwrap();
    let detail = f.gw.task_detail(&continued).unwrap().unwrap();
    assert_eq!(detail.result.as_deref(), Some(marker.as_str()));
    assert_eq!(detail.task.session_id, original);
    assert_eq!(
        detail.task.cwd.as_deref(),
        Some(f.path.canonicalize().unwrap().to_str().unwrap())
    );
    assert_eq!(
        f.gw.database
            .session(&original)
            .unwrap()
            .agent_session
            .as_deref(),
        Some(native.as_str())
    );

    let reply = f.mail(
        "live-interrupt",
        OWNER,
        "Re: Test task",
        "Run sleep 20 exactly once, then say DONE. Do not modify files.",
        "<live-task@example.test>",
    );
    assert_eq!(f.gw.on_message(&f.cfg, reply).await.unwrap(), "queued");
    f.acknowledge();
    let interrupted =
        f.gw.database
            .task_id_for_number(MAILBOX, 3)
            .unwrap()
            .unwrap();
    let task = {
        let (gw, cfg) = (f.gw.clone(), f.cfg.clone());
        tokio::spawn(async move { gw.work_once(cfg).await })
    };
    tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            assert!(
                !task.is_finished(),
                "Agent finished before interrupt could be tested"
            );
            if f.gw.task_detail(&interrupted).unwrap().unwrap().can_steer {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(f.gw.interrupt_task(&interrupted).unwrap(), "requested");
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        f.gw.task_detail(&interrupted).unwrap().unwrap().task.state,
        "interrupted"
    );
    assert_eq!(f.gw.database.stats().unwrap().running_jobs, 0);
    assert!(f
        .gw
        .database
        .pending_outbox(true)
        .unwrap()
        .iter()
        .any(|mail| mail.kind == "result" && mail.body.contains("S1 · T3")));
    println!(
        "{agent}: T2 resumed the same native session and cwd, T3 interrupted and released its slot"
    );
}

#[tokio::test]
#[ignore = "sends only to the explicitly selected existing QQ self-test mailbox"]
async fn live_codex_steer_over_qq() {
    let config_path = PathBuf::from(
        std::env::var_os("EMA_STEER_SELF_MAIL_CONFIG")
            .expect("select the authorized test mailbox config directory"),
    );
    let current = Settings::read(&config_path).unwrap();
    assert!(current
        .mail
        .address
        .to_ascii_lowercase()
        .ends_with("@qq.com"));
    assert!(current
        .mail
        .address
        .eq_ignore_ascii_case(&current.mail.username));
    assert!(current.is_allowed(&current.mail.address));
    let mut f = Fixture::create();
    f.cfg.mail = current.mail;
    f.cfg.allowlist = vec![f.cfg.mail.address.clone()];
    f.cfg.write(&f.path).unwrap();
    f.gw = Gateway::open(f.path.clone()).unwrap();
    let pass = crate::config::secret("mail").unwrap();
    let (_, cursor, validity) = mail::receive(&f.cfg.mail, &pass, 0, 0).unwrap();
    let mailbox = f.cfg.mail.address.clone();
    let change = format!("EMA_QQ_STEER_{}", uuid::Uuid::new_v4().simple());
    f.gw.database.store_inbound("<qq-steer-baseline@example.test>",&mailbox,None,"codex","_agent_memory",
        "EMA QQ steer smoke test","Use the shell tool exactly once to run sleep 50. Do not modify files or use external services. Output EMA_BASELINE_ONLY unless a later user message changes it.",
        Some(f.path.to_str().unwrap()),true,&mailbox,
        "Use the shell tool exactly once to run sleep 50. Do not modify files or use external services. Output EMA_BASELINE_ONLY unless a later user message changes it.",
        None,"en").unwrap();
    // T1 is seeded locally so the existing desktop receives only the command
    // addressed to the isolated device and the corresponding self receipts.
    for receipt in f.gw.database.pending_outbox(true).unwrap() {
        f.gw.database
            .outbox_result(&receipt.id, None, 0, true, &mailbox)
            .unwrap();
    }
    let id =
        f.gw.database
            .task_id_for_number(&mailbox, 1)
            .unwrap()
            .unwrap();
    let task = {
        let (gw, cfg) = (f.gw.clone(), f.cfg.clone());
        tokio::spawn(async move { gw.work_once(cfg).await })
    };
    tokio::time::timeout(Duration::from_secs(60),async {
        loop {
            assert!(!task.is_finished(),"Codex ended before it could receive the test message");
            let conn = rusqlite::Connection::open(f.path.join("ema.db")).unwrap();
            if conn.query_row("SELECT EXISTS(SELECT 1 FROM events WHERE job_id=?1 AND kind='item.started' AND summary='commandExecution')",
                [&id], |r|r.get::<_,bool>(0)).unwrap() { break; }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.unwrap();
    let device = f.gw.device_id().unwrap();
    let steer_body = format!("EMA-Device: {device}\n最终回复仅输出 {change}");
    mail::send_self_fixture(&f.cfg.mail, &pass, "EMA Steer T1", steer_body).unwrap();
    let incoming = tokio::time::timeout(Duration::from_secs(40), async {
        let mut next = cursor;
        loop {
            let (records, watermark, _) =
                mail::receive(&f.cfg.mail, &pass, next, validity).unwrap();
            next = watermark;
            if let Some(message) = records
                .into_iter()
                .filter_map(|record| record.message)
                .find(|message| {
                    message.subject == "EMA Steer T1"
                        && message.body.contains(&change)
                        && message.sender.eq_ignore_ascii_case(&mailbox)
                })
            {
                break message;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
    .await
    .expect("the isolated steer command did not reach QQ INBOX in time");
    assert_eq!(
        f.gw.on_message(&f.cfg, incoming.clone()).await.unwrap(),
        "steer"
    );
    assert_eq!(
        f.gw.on_message(&f.cfg, incoming.clone()).await.unwrap(),
        "steer"
    );
    assert_eq!(f.gw.database.stats().unwrap().running_jobs, 1);
    tokio::time::timeout(Duration::from_secs(80), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let detail = f.gw.task_detail(&id).unwrap().unwrap();
    assert_eq!(detail.task.state, "completed");
    assert_eq!(detail.result.as_deref(), Some(change.as_str()));
    assert_eq!(
        detail
            .steer_events
            .iter()
            .map(|event| event.state)
            .collect::<Vec<_>>(),
        [Status::Received, Status::Accepted, Status::Entered]
    );
    assert_eq!(
        f.gw.database
            .task_list(&mailbox, "", "all", 0)
            .unwrap()
            .rows
            .len(),
        1
    );
    let receipts: HashSet<String> =
        f.gw.database
            .pending_outbox(true)
            .unwrap()
            .into_iter()
            .filter(|mail| mail.kind == "steer" && mail.in_reply_to == incoming.message_id)
            .map(|mail| mail.message_id)
            .collect();
    assert_eq!(receipts.len(), 3);
    f.gw.flush_outbox(f.cfg.clone()).await.unwrap();
    let seen = tokio::time::timeout(Duration::from_secs(35), async {
        let mut next = cursor;
        let mut seen = HashSet::new();
        loop {
            let (records, watermark, _) =
                mail::receive(&f.cfg.mail, &pass, next, validity).unwrap();
            next = watermark;
            for message in records.into_iter().filter_map(|record| record.message) {
                if let Some(mid) = message
                    .ema_message_id
                    .as_deref()
                    .or_else(|| fmt::marker_id(&message.body))
                {
                    if receipts.contains(mid) {
                        assert_eq!(
                            f.gw.on_message(&f.cfg, message.clone()).await.unwrap(),
                            "echo"
                        );
                        seen.insert(mid.to_owned());
                    }
                }
            }
            if seen == receipts {
                break seen;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
    .await
    .expect("not all steer receipts reached QQ INBOX");
    println!("Codex: QQ SMTP/IMAP steer reached T1, result used correction, {} receipts delivered and recognized as echoes",seen.len());
}

#[tokio::test]
async fn steer_does_not_read_attached_mail_or_cross_mailboxes() {
    let f = Fixture::create();
    f.insert(
        "<foreign@example.test>",
        "codex",
        "elsewhere@example.test",
        "foreign task",
    );
    let device = f.gw.device_id().unwrap();
    let raw = format!("From: {OWNER}\r\nTo: {MAILBOX}\r\nMessage-ID: <attached@example.test>\r\nSubject: EMA Steer T1\r\nContent-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=old.txt\r\n\r\nEMA-Device: {device}\r\nOld command\r\n--x--\r\n");
    let attached = mail::parse(2, raw.as_bytes()).unwrap();
    assert!(attached.body.is_empty());
    assert_eq!(f.gw.on_message(&f.cfg, attached).await.unwrap(), "steer");
    f.steer("wrong-mailbox", OWNER, "T1", &device, "change")
        .await;
    assert!(f
        .gw
        .database
        .task_id_for_number(MAILBOX, 1)
        .unwrap()
        .is_none());
    let receipts = f.gw.database.pending_outbox(true).unwrap();
    assert!(receipts
        .iter()
        .any(|mail| mail.in_reply_to == "<wrong-mailbox@example.test>"
            && mail.body.contains("No matching task")));
    assert!(receipts
        .iter()
        .any(|mail| mail.in_reply_to == "<attached@example.test>"
            && mail.body.contains("first body line")));
    assert_eq!(f.gw.database.stats().unwrap().running_jobs, 0);
}
