use super::*;
use crate::steer::{Request, Status};

#[derive(Debug, Serialize)]
pub struct SteerEvent {
    pub request_id: String,
    pub state: Status,
    pub created_at: i64,
}

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS steer_requests (
        mailbox TEXT NOT NULL, request_id TEXT NOT NULL, job_id TEXT REFERENCES jobs(id),
        task_number INTEGER, session_number INTEGER, recipient TEXT, subject TEXT,
        body TEXT NOT NULL, language TEXT NOT NULL, state TEXT NOT NULL,
        PRIMARY KEY(mailbox, request_id)
    );
    CREATE INDEX IF NOT EXISTS steer_requests_job ON steer_requests(job_id,state);
    CREATE TABLE IF NOT EXISTS steer_events (
        mailbox TEXT NOT NULL, request_id TEXT NOT NULL, state TEXT NOT NULL, created_at INTEGER NOT NULL,
        FOREIGN KEY(mailbox,request_id) REFERENCES steer_requests(mailbox,request_id)
    );";

pub(crate) struct Submission<'a> {
    pub mailbox: &'a str,
    pub request_id: &'a str,
    pub number: Option<i64>,
    pub local_id: Option<&'a str>,
    pub sender: Option<(&'a str, &'a str)>,
    pub body: &'a str,
    pub language: &'a str,
    pub error: Option<Status>,
}

impl Database {
    pub(crate) fn add_steer(
        &self,
        input: Submission<'_>,
        ready: impl FnOnce(&str, &str) -> bool,
    ) -> Result<Status> {
        let mailbox = input.mailbox.trim().to_ascii_lowercase();
        anyhow::ensure!(!mailbox.is_empty(), "steer requires a mailbox");
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let previous: Option<(String, Option<String>, String)> = tx
            .query_row(
                "SELECT state,job_id,body FROM steer_requests WHERE mailbox=?1 AND request_id=?2",
                params![mailbox, input.request_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((state, job, body)) = previous {
            if let Some(id) = input.local_id {
                anyhow::ensure!(
                    job.as_deref().is_none_or(|job| job == id) && body == input.body,
                    "Steer request ID already submitted with different input"
                );
            }
            return Status::parse(&state);
        }

        let owner = input
            .sender
            .map(|(sender, _)| sender.trim().to_ascii_lowercase());
        let mut id = None;
        let mut number = input.number;
        let mut session = None;
        let status = if let Some(error) = input.error {
            error
        } else {
            let target = tx.query_row(
                "SELECT j.id,j.state,j.cancel_requested,s.agent,j.display_no,sn.display_no,j.task_owner
                 FROM jobs j JOIN sessions s ON s.id=j.session_id
                 LEFT JOIN session_numbers sn ON sn.session_id=j.session_id AND sn.mailbox=j.task_mailbox
                 WHERE j.task_mailbox=?1 AND (?2 IS NULL OR j.task_owner=?2)
                   AND ((?3 IS NOT NULL AND j.display_no=?3) OR j.id=?4)",
                params![mailbox,owner,input.number,input.local_id],
                |r| Ok((r.get::<_, String>(0)?,r.get::<_, String>(1)?,r.get::<_, bool>(2)?,
                    r.get::<_, String>(3)?,r.get::<_, Option<i64>>(4)?,r.get::<_, Option<i64>>(5)?,
                    r.get::<_, String>(6)?)),
            ).optional()?;
            if let Some((job, state, cancelled, agent, task_no, session_no, task_owner)) = target {
                number = task_no;
                session = session_no;
                let status = if cancelled {
                    Status::Ended
                } else if matches!(state.as_str(), "queued" | "awaiting_directory") {
                    Status::NotRunning
                } else if state != "running" {
                    Status::Ended
                } else if !crate::steer::enabled(&agent) {
                    Status::Unsupported
                } else if !ready(&job, &task_owner) {
                    Status::Unavailable
                } else {
                    Status::Received
                };
                id = Some(job);
                status
            } else {
                Status::NoTask
            }
        };

        let (recipient, subject) = input.sender.unzip();
        tx.execute("INSERT INTO steer_requests(mailbox,request_id,job_id,task_number,session_number,recipient,subject,body,language,state)
                    VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![mailbox,input.request_id,id,number,session,recipient,subject,input.body,input.language,status.as_str()])?;
        if input.sender.is_some() {
            tx.execute(
                "UPDATE mail_inbox SET kind='steer' WHERE message_id=?1 AND lower(mailbox)=?2",
                params![input.request_id, mailbox],
            )?;
        }
        Self::record_steer(&tx, &mailbox, input.request_id, status)?;
        tx.commit()?;
        Ok(status)
    }

    fn record_steer(
        tx: &rusqlite::Transaction<'_>,
        mailbox: &str,
        id: &str,
        status: Status,
    ) -> Result<()> {
        tx.execute(
            "INSERT INTO steer_events VALUES(?1,?2,?3,strftime('%s','now'))",
            params![mailbox, id, status.as_str()],
        )?;
        if status == Status::Sending {
            return Ok(());
        }
        let (recipient, subject, number, session, job, language) = tx.query_row(
            "SELECT recipient,subject,task_number,session_number,job_id,language FROM steer_requests
             WHERE mailbox=?1 AND request_id=?2", params![mailbox,id],
            |r| Ok((r.get::<_, Option<String>>(0)?,r.get::<_, Option<String>>(1)?,r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,r.get::<_, Option<String>>(4)?,r.get::<_, String>(5)?)),
        )?;
        if let (Some(recipient), Some(subject)) = (recipient, subject) {
            let label = match (session, number) {
                (Some(s), Some(t)) => format!("S{s} · T{t} · "),
                (None, Some(t)) => format!("T{t} · "),
                _ => String::new(),
            };
            let mid = format!(
                "<ema-steer-{}@{}>",
                Uuid::new_v4(),
                mailbox.split('@').nth(1).unwrap_or("localhost")
            );
            let body = format!(
                "{label}{}\n\n{} {id}",
                status.message(&language),
                text(&language, "请求 ID", "Request ID")
            );
            tx.execute("INSERT INTO outbox(id,message_id,recipient,subject,in_reply_to,refs,body,source,sender,created_at,kind,job_id)
                        VALUES(?1,?2,?3,?4,?5,?5,?6,'steer',?7,strftime('%s','now'),'steer',?8)",
                params![Uuid::new_v4().to_string(),mid,recipient,fmt::thread_subject(&subject),id,
                    fmt::envelope("steer",&mid,&body),mailbox,job])?;
            if let Some(job) = job {
                tx.execute(
                    "INSERT INTO messages(message_id,session_id,direction,created_at)
                    SELECT ?1,session_id,'out',strftime('%s','now') FROM jobs WHERE id=?2",
                    params![mid, job],
                )?;
            }
        }
        Ok(())
    }

    pub(crate) fn claim_steer(&self, job: &str) -> Result<Option<Request>> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let next = tx.query_row(
            "SELECT r.mailbox,r.request_id,r.body FROM steer_requests r JOIN jobs j ON j.id=r.job_id
             WHERE r.job_id=?1 AND r.state='received' AND j.state='running' AND j.cancel_requested=0
             ORDER BY r.rowid LIMIT 1", [job],
            |r| Ok(Request { mailbox:r.get(0)?,id:r.get(1)?,body:r.get(2)? }),
        ).optional()?;
        if let Some(req) = &next {
            Self::transition_steer(&tx, &req.mailbox, &req.id, Status::Sending)?;
        }
        tx.commit()?;
        Ok(next)
    }

    fn transition_steer(
        tx: &rusqlite::Transaction<'_>,
        mailbox: &str,
        id: &str,
        status: Status,
    ) -> Result<()> {
        let changed = tx.execute(
            "UPDATE steer_requests SET state=?3 WHERE mailbox=?1 AND request_id=?2
             AND state IN ('received','sending','accepted') AND state<>?3",
            params![mailbox, id, status.as_str()],
        )?;
        if changed == 1 {
            Self::record_steer(tx, mailbox, id, status)?;
        }
        Ok(())
    }

    pub(crate) fn update_steer(&self, req: &Request, status: Status) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::transition_steer(&tx, &req.mailbox, &req.id, status)?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn close_steer_in(
        tx: &rusqlite::Transaction<'_>,
        job: Option<&str>,
        status: Status,
    ) -> Result<()> {
        let mut rows = tx.prepare(
            "SELECT mailbox,request_id,state FROM steer_requests
            WHERE (?1 IS NULL OR job_id=?1) AND state IN ('received','sending','accepted')",
        )?;
        let pending = rows
            .query_map([job], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (mailbox, id, previous) in pending {
            let terminal = if previous == "accepted" && status == Status::Ended {
                Status::Unconfirmed
            } else {
                status
            };
            Self::transition_steer(tx, &mailbox, &id, terminal)?;
        }
        Ok(())
    }

    pub(crate) fn close_steer(&self, job: &str, status: Status) -> Result<()> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::close_steer_in(&tx, Some(job), status)?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn steer_events(conn: &Connection, job: &str) -> Result<Vec<SteerEvent>> {
        let mut stmt = conn.prepare(
            "SELECT e.request_id,e.state,e.created_at FROM steer_events e
            JOIN steer_requests r USING(mailbox,request_id)
            WHERE r.job_id=?1 AND e.state<>'sending' ORDER BY e.rowid",
        )?;
        let rows = stmt
            .query_map([job], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(request_id, state, created_at)| {
                Ok(SteerEvent {
                    request_id,
                    state: Status::parse(&state)?,
                    created_at,
                })
            })
            .collect()
    }

    pub(crate) fn steer_receipt_current(
        &self,
        id: &str,
        mailbox: &str,
        allowed: bool,
    ) -> Result<bool> {
        let conn = self.lock()?;
        let valid = allowed && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM outbox WHERE id=?1 AND kind='steer' AND state='queued' AND lower(sender)=lower(?2))",
            params![id,mailbox], |r| r.get::<_,bool>(0),
        )?;
        if !valid {
            conn.execute("UPDATE outbox SET state='cancelled' WHERE id=?1 AND kind='steer' AND state='queued'",[id])?;
        }
        Ok(valid)
    }
}
