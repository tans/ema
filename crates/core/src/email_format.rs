//! Shared presentation and self-identification for every EMA outbound email.
use crate::db::Session;

pub const RESULT_LIMIT: usize = 12_000;
pub const TASK_LIMIT: usize = 2_000;
pub const KINDS: &[&str] = &[
    "new_task_ack",
    "resume_ack",
    "progress",
    "result",
    "error",
    "hook",
    "test",
    "device",
    "query",
    "steer",
];

pub fn text<'a>(language: &str, zh: &'a str, en: &'a str) -> &'a str {
    if language == "zh-CN" {
        zh
    } else {
        en
    }
}
pub fn excerpt(value: &str, limit: usize, language: &str) -> String {
    let clean: String = value
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect();
    let mut chars = clean.trim().chars();
    let mut result: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        result.push_str(text(language, "\n…（内容已截断）", "\n… (truncated)"));
    }
    result
}
pub fn single_line(value: &str, limit: usize) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect()
}
pub fn reply_subject(subject: &str) -> String {
    let mut subject = subject.trim();
    while subject
        .get(..3)
        .is_some_and(|s| s.eq_ignore_ascii_case("re:"))
    {
        subject = subject[3..].trim_start();
    }
    format!("Re: {}", single_line(subject, 100))
}
/// Keep the original subject intact so Gmail can thread replies.
pub fn thread_subject(subject: &str) -> String {
    let mut value = subject.trim();
    while value.get(..3).is_some_and(|s|s.eq_ignore_ascii_case("re:")) {
        value=value[3..].trim_start();
    }
    let clean:String=value.chars().filter(|c|!c.is_control()).collect();
    format!("Re: {clean}")
}
pub fn marker(kind: &str, mid: &str) -> String {
    format!("EMA-Message: v=1; kind={kind}; id={mid}")
}
/// Only a standalone first line is a marker. Quoted/embedded markers are user content.
pub fn marker_id(body: &str) -> Option<&str> {
    let line = body.lines().next()?;
    parse_marker(line)
}
fn parse_marker(line:&str)->Option<&str>{
    let rest = line.strip_prefix("EMA-Message: v=1; kind=")?;
    let (kind, mid) = rest.split_once("; id=")?;
    (KINDS.contains(&kind)
        && mid.starts_with("<ema-")
        && mid.ends_with('>')
        && !mid.chars().any(char::is_whitespace))
    .then_some(mid)
}
/// A footer is only considered an echo after checking the sender and stored outbound ID.
pub fn footer_marker_id(body:&str)->Option<&str>{
    let mut lines=body.trim_end().lines().rev();
    let line=lines.next()?;
    if lines.next()!=Some("------") || lines.next()!=Some(""){return None;}
    parse_marker(line)
}
pub fn envelope(kind: &str, mid: &str, body: &str) -> String {
    let body = crate::mail::redact_access_codes(body);
    let line = marker(kind, mid);
    if marker_id(&body)==Some(mid) || footer_marker_id(&body)==Some(mid) {
        body.to_owned()
    } else if matches!(kind,"new_task_ack"|"resume_ack"|"progress"|"result"|"error"|"query") {
        format!("{}\n\n------\n{line}",body.trim_end())
    } else {
        format!("{line}\n\n{body}")
    }
}
pub fn render(
    language: &str,
    summary: &str,
    fields: &[(&str, &str)],
    sections: &[(&str, &str)],
    next: &str,
    _trace: &[(&str, &str)],
) -> String {
    let separator = text(language, "：", ": ");
    // The Agent response is the payload of these emails: put it first, then a
    // divider, then the remaining metadata. This keeps the mailbox copy and the
    // EMA detail view identical (EMA only adds formatting, never rewrites or
    // drops content). Tracking identifiers are no longer emitted at all.
    let response_label = text(language, "Agent 回复", "Agent response");
    let response = sections
        .iter()
        .find(|(label, value)| *label == response_label && !value.trim().is_empty());
    let mut body = summary.trim().to_string();
    if let Some((label, value)) = response {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(&format!("{label}{separator}\n{value}"));
        body.push_str("\n\n------");
    }
    for (label, value) in fields.iter().filter(|(_, v)| !v.trim().is_empty()) {
        body.push_str(&format!("\n{label}{separator}{}", single_line(value, 2048)));
    }
    for (label, value) in sections
        .iter()
        .filter(|(label, v)| !v.trim().is_empty() && *label != response_label)
    {
        body.push_str(&format!("\n\n{label}{separator}\n{value}"));
    }
    if !next.trim().is_empty() {
        body.push_str(&format!(
            "\n\n{}{separator}\n{next}",
            text(language, "下一步", "Next step")
        ));
    }
    body
}
pub fn task_report(
    language: &str,
    session: &Session,
    job: &str,
    summary: &str,
    status: &str,
    sections: &[(&str, &str)],
    next: &str,
) -> String {
    let _=job;
    let agent=session.agent.to_ascii_uppercase();
    let mut body=format!("{} · {agent}",status.trim());
    if !summary.trim().is_empty() {
        body.push_str(&format!("\n\n{}",summary.trim()));
    }
    let separator=text(language,"：",": ");
    for (label,value) in sections.iter().filter(|(_,v)|!v.trim().is_empty()){
        body.push_str(&format!("\n\n{label}{separator}\n{value}"));
    }
    if !next.trim().is_empty(){
        body.push_str(&format!("\n\n{}{separator}\n{next}",text(language,"下一步","Next step")));
    }
    if let Some(cwd)=session.cwd.as_deref().filter(|v|!v.is_empty()){
        body.push_str(&format!("\n\n{}{separator}{}",text(language,"运行目录","Working directory"),single_line(cwd,2048)));
    }
    body
}
pub fn route_error(
    language: &str,
    agent: &str,
    session: &str,
    task: &str,
    code: &str,
    reason: &str,
    next: &str,
) -> String {
    render(
        language,
        text(
            language,
            "任务未受理，未启动 Agent。",
            "Task not accepted. No Agent was started.",
        ),
        &[
            ("Agent", agent),
            (text(language, "错误码", "Error code"), code),
        ],
        &[
            (text(language, "原因", "Reason"), reason),
            (
                text(language, "本次指令", "Instruction"),
                &excerpt(task, TASK_LIMIT, language),
            ),
        ],
        next,
        &[(text(language, "Agent 会话 ID", "Agent session ID"), session)],
    )
}

/// Structured subject tag for EMA's own replies: [folder][AGENT][status].
/// Threading is carried by In-Reply-To/References, so dropping the "Re:"
/// prefix is safe; the tag makes the list view self-describing.
pub fn tagged_subject(folder: &str, agent: &str, status: &str) -> String {
    let folder = single_line(folder, 40);
    let prefix = if folder.is_empty() {
        format!("[{}][{}]", agent.to_ascii_uppercase(), status)
    } else {
        format!("[{folder}][{}][{status}]", agent.to_ascii_uppercase())
    };
    single_line(&prefix, 100)
}

#[cfg(test)]
mod presentation_tests {
    use super::*;
    #[test]
    fn subject_and_envelope_roundtrip(){
        assert_eq!(thread_subject("Re: Re: codex  Check 邮件"),"Re: codex  Check 邮件");
        let id="<ema-test@example.com>";
        let rendered=envelope("result",id,"Completed · CODEX\n\nOK");
        assert!(rendered.starts_with("Completed · CODEX"));
        assert_eq!(footer_marker_id(&rendered),Some(id));
        assert_eq!(footer_marker_id(&rendered.replace("\n","\r\n")),Some(id));
        assert_eq!(marker_id(&rendered),None);
        assert_eq!(envelope("result",id,&rendered),rendered);
        assert_eq!(marker_id(&format!("{}\n\nOK",marker("result",id))),Some(id));
        assert_eq!(footer_marker_id(&format!("> {rendered}").replace("\n","\n> ")),None);
    }
}
