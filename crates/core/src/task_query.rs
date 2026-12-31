//! Deterministic read-only email commands. This module never invokes an Agent.
use crate::email_format::{self as fmt,text};

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Query { Active, One(i64), Session(i64), History(Option<i64>), Invalid }

pub fn task_number(s: &str) -> Option<i64> {
    positive_number(s.strip_prefix(['#','T','t']).unwrap_or(s))
}

pub fn session_number(s: &str) -> Option<i64> {
    positive_number(s.strip_prefix(['S','s'])?)
}

fn positive_number(raw: &str) -> Option<i64> {
    if raw.is_empty() || !raw.bytes().all(|b|b.is_ascii_digit()){return None;}
    raw.parse::<i64>().ok().filter(|v|*v>0)
}
/// Some(None) reserves malformed interrupt subjects; never dispatch them to an Agent.
pub fn parse_interrupt(subject:&str)->Option<Option<i64>>{
    let parts=subject.split_whitespace().collect::<Vec<_>>();
    if parts.len()<2 || !parts[0].eq_ignore_ascii_case("ema") ||
        !(parts[1].eq_ignore_ascii_case("cancel")||parts[1].eq_ignore_ascii_case("interrupt")){return None;}
    Some(if parts.len()==3{task_number(parts[2])}else{None})
}
pub fn parse(subject:&str)->Option<Query>{
    let normalized=subject.split_whitespace().map(str::to_ascii_lowercase).collect::<Vec<_>>();
    let parts=normalized.iter().map(String::as_str).collect::<Vec<_>>();
    match parts.as_slice(){
        ["ema","tasks"]|["ema","status"]=>Some(Query::Active),
        ["ema","tasks","history"]=>Some(Query::History(None)),
        ["ema","tasks","history","before",n]=>Some(task_number(n).map(|n|Query::History(Some(n))).unwrap_or(Query::Invalid)),
        ["ema","task",n]=>Some(task_number(n).map(Query::One).unwrap_or(Query::Invalid)),
        ["ema","session",n]|["ema","status",n] if session_number(n).is_some()=>session_number(n).map(Query::Session),
        ["ema","status",n] if task_number(n).is_some()=>task_number(n).map(Query::One),
        // UUID device-status syntax is handled by the existing device route.
        ["ema","status",n] if uuid::Uuid::parse_str(n).is_ok()=>None,
        ["ema","task",..]|["ema","tasks",..]|["ema","session",..]|["ema","status",..]=>Some(Query::Invalid),
        _=>None,
    }
}
pub struct Row {
    pub number:i64,pub session_number:Option<i64>,pub agent:String,pub subject:String,pub state:String,
    pub created:Option<i64>,pub started:Option<i64>,pub finished:Option<i64>,
    pub result_delivery:Option<String>,
    pub sender_date:Option<i64>,pub received:Option<i64>,pub ack_sent:Option<i64>,
    pub result_queued:Option<i64>,pub result_sent:Option<i64>,
}
fn status<'a>(language:&str,state:&str)->&'a str{
    match state{
        "queued"=>text(language,"已排队","Queued"),"running"=>text(language,"运行中","Running"),
        "awaiting_directory"=>text(language,"待补充信息","Awaiting input"),
        "completed"=>text(language,"已完成","Completed"),"failed"=>text(language,"失败","Failed"),
        "interrupted"=>text(language,"已中断","Interrupted"),"resolved"=>text(language,"已续接","Resolved"),
        _=>text(language,"未知","Unknown")
    }
}
fn timestamp(v:Option<i64>)->String{
    v.and_then(|v|chrono::DateTime::<chrono::Utc>::from_timestamp(v,0))
        .map(|v|v.to_rfc3339()).unwrap_or_else(||"-".into())
}
fn interval(start:Option<i64>,end:Option<i64>)->String {
    start.zip(end).and_then(|(s,e)|e.checked_sub(s)).filter(|v|*v>=0)
        .map(|v|format!("{v}s")).unwrap_or_else(||"-".into())
}
fn render_timing(language:&str,row:&Row)->String {
    let mut body=String::from(text(language,"\n\n时间线（UTC）","\n\nTimeline (UTC)"));
    for (label,value) in [
        (text(language,"发件时间（邮件 Date，非可信时钟）","Sender time (unverified email Date)"),row.sender_date),
        (text(language,"EMA 收信（本机归档）","EMA received (local archive)"),row.received),
        (text(language,"受理 / 入队","Accepted / queued"),row.created),
        (text(language,"受理回执 SMTP 接受","Acknowledgment SMTP accepted"),row.ack_sent),
        (text(language,"开始执行","Execution started"),row.started),
        (text(language,"结束执行","Execution ended"),row.finished),
        (text(language,"结果回执入队","Result email queued"),row.result_queued),
        (text(language,"结果回执 SMTP 接受","Result SMTP accepted"),row.result_sent)
    ] {body.push_str(&format!("\n{label}: {}",timestamp(value)));}
    body.push_str(text(language,"\n\n耗时拆解","\n\nTiming breakdown"));
    for (label,start,end) in [
        (text(language,"邮件投递 + 轮询（估计）","Inbound delivery + polling (estimate)"),row.sender_date,row.received),
        (text(language,"本机受理","Local routing"),row.received,row.created),
        (text(language,"受理回执发送","Acknowledgment send"),row.created,row.ack_sent),
        (text(language,"回执后等待执行","Wait after acknowledgment"),row.ack_sent,row.started),
        (text(language,"Agent 执行","Agent execution"),row.started,row.finished),
        (text(language,"生成结果回执","Result preparation"),row.finished,row.result_queued),
        (text(language,"结果回执发送","Result delivery to SMTP"),row.result_queued,row.result_sent)
    ] {body.push_str(&format!("\n{label}: {}",interval(start,end)));}
    body.push_str(text(language,"\n- 表示未知或尚未发生。SMTP 接受不代表收件方已收到；发件时间可能受客户端时钟影响。","\n- means unknown or not yet occurred. SMTP acceptance does not guarantee recipient delivery; sender time may be affected by clock skew."));
    body
}
pub fn render(language:&str,query:Query,rows:&[Row],counts:(i64,i64,i64,i64,i64,i64),now:i64)->String{
    if query==Query::Invalid{
        return text(language,"查询格式：EMA Tasks / EMA Task T12 / EMA Session S2 / EMA Tasks History [before T12]","Commands: EMA Tasks / EMA Task T12 / EMA Session S2 / EMA Tasks History [before T12]").into();
    }
    let (running,queued,waiting,completed,failed,interrupted)=counts;
    let mut body=format!("{} · {}\n{} {running} · {} {queued} · {} {waiting} · {} {completed} · {} {failed} · {} {interrupted}",
        text(language,"EMA 任务状态","EMA task status"),timestamp(Some(now)),
        status(language,"running"),status(language,"queued"),status(language,"awaiting_directory"),
        status(language,"completed"),status(language,"failed"),status(language,"interrupted"));
    if rows.is_empty(){
        body.push_str(text(language,"\n\n没有可见的匹配任务。","\n\nNo visible matching tasks."));
    }
    for row in rows.iter().take(20){
        let elapsed=row.started.map(|s|row.finished.unwrap_or(now).saturating_sub(s).max(0)).map(|v|format!(" · {v}s")).unwrap_or_default();
        let label = match row.session_number {
            Some(s) => format!("S{s} · T{}", row.number),
            None => format!("T{}", row.number),
        };
        body.push_str(&format!("\n\n{label} · {} · {}{elapsed}\n{}",fmt::single_line(&row.agent.to_ascii_uppercase(),40),status(language,&row.state),fmt::single_line(&row.subject,120)));
        if matches!(query,Query::One(_)){
            body.push_str(&render_timing(language,row));
            if let Some(delivery)=&row.result_delivery{
                body.push_str(&format!("\n{}: {}",text(language,"结果邮件","Result email"),fmt::single_line(delivery,32)));
            }
            if row.state=="failed" || row.state=="interrupted"{
                body.push_str(text(language,"\n失败/中断的详细原因见原任务结果邮件；不会自动重试。","\nSee the original result email for failure/interruption details; no automatic retry."));
            }
        }
    }
    if rows.len()>20 && matches!(query,Query::History(_)){
        body.push_str(&format!("\n\nEMA Tasks History before T{}",rows[19].number));
    }else if rows.len()>20{
        body.push_str(text(language,"\n\n只显示前 20 条；使用 EMA Tasks History 查看历史。","\n\nShowing 20 tasks; use EMA Tasks History for history."));
    }
    body
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn timing_distinguishes_unknown_and_real_intervals(){
        let row=Row{number:15,session_number:Some(2),agent:"codex".into(),subject:"Test".into(),state:"completed".into(),
            sender_date:Some(1000),received:Some(1010),created:Some(1012),ack_sent:Some(1015),
            started:Some(1018),finished:Some(1058),result_queued:Some(1059),result_sent:Some(1064),
            result_delivery:Some("sent".into())};
        let output=render("en",Query::One(15),&[row],(0,0,0,1,0,0),1070);
        for value in ["Inbound delivery + polling (estimate): 10s","Local routing: 2s","Acknowledgment send: 3s",
            "Wait after acknowledgment: 3s","Agent execution: 40s","Result preparation: 1s","Result delivery to SMTP: 5s"]{
            assert!(output.contains(value),"{output}");
        }
        assert_eq!(interval(None,Some(2)),"-");
        assert_eq!(interval(Some(10),Some(9)),"-");
    }
    #[test] fn strict_commands(){
        assert_eq!(parse("EMA Tasks"),Some(Query::Active));
        assert_eq!(parse("ema task #12"),Some(Query::One(12)));
        assert_eq!(parse("EMA Status 12"),Some(Query::One(12)));
        assert_eq!(parse("EMA Tasks History before 4"),Some(Query::History(Some(4))));
        assert_eq!(parse("EMA Task 0"),Some(Query::Invalid));
        assert_eq!(parse("EMA Status 550e8400-e29b-41d4-a716-446655440000"),None);
        assert_eq!(parse("pi EMA Tasks"),None);
    }
}
