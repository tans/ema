//! Deterministic read-only email commands. This module never invokes an Agent.
use crate::email_format::{self as fmt,text};

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Query { Active, One(i64), History(Option<i64>), Invalid }

fn number(s:&str)->Option<i64>{
    let raw=s.strip_prefix('#').unwrap_or(s);
    if raw.is_empty() || !raw.bytes().all(|b|b.is_ascii_digit()){return None;}
    raw.parse::<i64>().ok().filter(|v|*v>0)
}
pub fn parse(subject:&str)->Option<Query>{
    let normalized=subject.split_whitespace().map(str::to_ascii_lowercase).collect::<Vec<_>>();
    let parts=normalized.iter().map(String::as_str).collect::<Vec<_>>();
    match parts.as_slice(){
        ["ema","tasks"]|["ema","status"]=>Some(Query::Active),
        ["ema","tasks","history"]=>Some(Query::History(None)),
        ["ema","tasks","history","before",n]=>Some(number(n).map(|n|Query::History(Some(n))).unwrap_or(Query::Invalid)),
        ["ema","task",n]=>Some(number(n).map(Query::One).unwrap_or(Query::Invalid)),
        ["ema","status",n] if number(n).is_some()=>number(n).map(Query::One),
        // UUID device-status syntax is handled by the existing device route.
        ["ema","status",n] if uuid::Uuid::parse_str(n).is_ok()=>None,
        ["ema","task",..]|["ema","tasks",..]|["ema","status",..]=>Some(Query::Invalid),
        _=>None,
    }
}
pub struct Row {
    pub number:i64,pub agent:String,pub subject:String,pub state:String,
    pub created:Option<i64>,pub started:Option<i64>,pub finished:Option<i64>,
    pub result_delivery:Option<String>,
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
pub fn render(language:&str,query:Query,rows:&[Row],counts:(i64,i64,i64,i64,i64,i64),now:i64)->String{
    if query==Query::Invalid{
        return text(language,"查询格式：EMA Tasks / EMA Task 12 / EMA Tasks History [before 12]","Commands: EMA Tasks / EMA Task 12 / EMA Tasks History [before 12]").into();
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
        body.push_str(&format!("\n\n#{} · {} · {}{elapsed}\n{}",row.number,fmt::single_line(&row.agent.to_ascii_uppercase(),40),status(language,&row.state),fmt::single_line(&row.subject,120)));
        if matches!(query,Query::One(_)){
            body.push_str(&format!("\n{}: {}\n{}: {}\n{}: {}",text(language,"受理","Received"),timestamp(row.created),text(language,"开始","Started"),timestamp(row.started),text(language,"结束","Ended"),timestamp(row.finished)));
            if let Some(delivery)=&row.result_delivery{
                body.push_str(&format!("\n{}: {}",text(language,"结果邮件","Result email"),fmt::single_line(delivery,32)));
            }
            if row.state=="failed" || row.state=="interrupted"{
                body.push_str(text(language,"\n失败/中断的详细原因见原任务结果邮件；不会自动重试。","\nSee the original result email for failure/interruption details; no automatic retry."));
            }
        }
    }
    if rows.len()>20 && matches!(query,Query::History(_)){
        body.push_str(&format!("\n\nEMA Tasks History before {}",rows[19].number));
    }else if rows.len()>20{
        body.push_str(text(language,"\n\n只显示前 20 条；使用 EMA Tasks History 查看历史。","\n\nShowing 20 tasks; use EMA Tasks History for history."));
    }
    body
}
#[cfg(test)]
mod tests{
    use super::*;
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
