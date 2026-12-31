//! Terminal executable bundled alongside EMA Desktop. No GUI or runtime startup.
use ema_core::local_cli::{self, Command, Response};
use serde_json::json;
use std::{path::Path, process::ExitCode, time::{Duration, Instant}};

const HELP: &str = "EMA local CLI
Usage:
  ema --version
  ema status [T<number>] [--json]
  ema agents list [--json]
  ema tasks list [--state active|all|history|queued|running|awaiting_directory|completed|failed|interrupted|resolved] [--search TEXT] [--offset N] [--json]
  ema tasks show T<number> [--json]
  ema tasks cancel T<number> [--json]
  ema tasks wait T<number> [--timeout SECONDS] [--json]
  ema --help
Task arguments also accept #number and bare numbers. List search accepts S<number>.
--output json is equivalent to --json. Start EMA Desktop before querying.
Exit codes: 0 success, 2 invalid request, 3 unavailable/other error, 4 wait timeout, 5 task failed/interrupted, 6 task not found.";

enum Action { Query(Command), Wait(i64,u64), Version, Help }
fn number(raw: &str) -> Result<i64,String> {
    ema_core::task_query::task_number(raw)
        .ok_or_else(|| "A positive task number is required".into())
}
fn parse(args: &[String]) -> Result<Action,String> {
    let words:Vec<&str>=args.iter().map(String::as_str).collect();
    match words.as_slice() {
        []|["--help"]|["-h"]|["help"] => Ok(Action::Help),
        ["--version"]|["version"] => Ok(Action::Version),
        ["status"] => Ok(Action::Query(Command::Status)),
        ["status",n] => Ok(Action::Query(Command::Show{number:number(n)?})),
        ["agents","list"] => Ok(Action::Query(Command::Agents)),
        ["tasks","show",n] => Ok(Action::Query(Command::Show{number:number(n)?})),
        ["tasks","cancel",n] => Ok(Action::Query(Command::Cancel{number:number(n)?})),
        ["tasks","wait",n] => Ok(Action::Wait(number(n)?,120)),
        ["tasks","wait",n,"--timeout",s] => {
            let sec=s.parse::<u64>().ok().filter(|x|(1..=3600).contains(x)).ok_or("Timeout must be 1-3600 seconds")?;
            Ok(Action::Wait(number(n)?,sec))
        }
        ["tasks","list",rest @ ..] => {
            let mut state="active".to_string();
            let mut search=String::new();
            let mut offset=0;
            let mut seen=std::collections::HashSet::new();
            let mut pairs=rest.chunks_exact(2);
            for pair in pairs.by_ref() {
                if !seen.insert(pair[0]) { return Err("Duplicate option".into()); }
                match pair[0] {
                    "--state"=>state=pair[1].to_string(),
                    "--search"=>search=pair[1].to_string(),
                    "--offset"=>offset=pair[1].parse::<i64>().ok().filter(|v|*v>=0).ok_or("Invalid offset")?,
                    _=>return Err("Unknown list option".into()),
                }
            }
            if !pairs.remainder().is_empty() {return Err("Missing option value".into());}
            Ok(Action::Query(Command::List{state,search,offset}))
        }
        _=>Err("Unknown command. See ema --help".into()),
    }
}
fn output(resp:&Response,machine:bool) {
    if machine { println!("{}",serde_json::to_string(resp).expect("serialize response")); }
    else if resp.ok {
        if let Some(data)=&resp.data {println!("{}",serde_json::to_string_pretty(data).expect("serialize response"))}
    } else if let Some(err)=&resp.error {
        eprintln!("{}: {}",err.code,err.message);
        if let Some(data)=&resp.data {println!("{}",serde_json::to_string_pretty(data).expect("serialize response"));}
    }
}
fn request(dir:&Path, cmd:Command)->Response {
    local_cli::request(dir,cmd).unwrap_or_else(|_|Response::failure("UNAVAILABLE","EMA is not responding. Start the desktop application (and verify both versions match)."))
}
fn code(resp:&Response)->u8 {
    if resp.ok {0}
    else { match resp.error.as_ref().map(|e|e.code.as_str()) {
        Some("INVALID_ARGUMENT")=>2,
        Some("WAIT_TIMEOUT")=>4,
        Some("TASK_FAILED")=>5,
        Some("TASK_NOT_FOUND")=>6,
        _=>3,
    }}
}
fn wait(dir:&Path, number:i64, seconds:u64)->Response {
    let start=Instant::now();
    let limit=Duration::from_secs(seconds);
    loop {
        let mut r=request(dir,Command::Show{number});
        if !r.ok {return r;}
        let state=r.data.as_ref().and_then(|d|d.get("state")).and_then(|s|s.as_str()).unwrap_or("");
        match state {
            "completed"|"resolved"=>return r,
            "failed"|"interrupted"=>{
                let mut f=Response::failure("TASK_FAILED","Task ended unsuccessfully");
                f.data=r.data.take();
                return f;
            }
            "queued"|"running"|"awaiting_directory"=>(),
            _=>return Response::failure("QUERY_FAILED","Unknown task state"),
        }
        let elapsed=start.elapsed();
        if elapsed>=limit {
            let mut f=Response::failure("WAIT_TIMEOUT","Task is not terminal; no task was started or retried");
            f.data=r.data.take();
            return f;
        }
        std::thread::sleep(Duration::from_secs(1).min(limit.saturating_sub(elapsed)));
    }
}
fn main()->ExitCode {
    let mut raw=std::env::args().skip(1).peekable();
    let mut args=Vec::new();
    let mut machine=false;
    while let Some(arg)=raw.next() {
        match arg.as_str() {
            "--json"=>machine=true,
            "--output" if raw.peek().map(String::as_str)==Some("json")=>{raw.next();machine=true;}
            _=>args.push(arg),
        }
    }
    let action=match parse(&args) {
        Ok(x)=>x,
        Err(e)=>{let r=Response::failure("INVALID_ARGUMENT",&e);output(&r,machine);return ExitCode::from(2);}
    };
    let r=match action {
        Action::Version=>{
            if !machine {println!("ema {}",env!("CARGO_PKG_VERSION"));return ExitCode::SUCCESS;}
            Response::success(json!({"version":env!("CARGO_PKG_VERSION")}))
        }
        Action::Help=>{
            if !machine {println!("{HELP}");return ExitCode::SUCCESS;}
            Response::success(json!({"help":HELP}))
        }
        other=>{
            let dir=match local_cli::default_data_dir(){
                Ok(d)=>d,
                Err(_)=>{let r=Response::failure("UNAVAILABLE","Application data directory not found");output(&r,machine);return ExitCode::from(3);}
            };
            match other {
                Action::Query(cmd)=>request(&dir,cmd),
                Action::Wait(n,t)=>wait(&dir,n,t),
                _=>unreachable!(),
            }
        }
    };
    output(&r,machine);
    ExitCode::from(code(&r))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(a:&[&str])->Vec<String>{a.iter().map(|s|s.to_string()).collect()}
    #[test]
    fn commands_validate_options(){
        assert!(matches!(parse(&args(&["tasks","show","#12"])),Ok(Action::Query(Command::Show{number:12}))));
        assert!(matches!(parse(&args(&["tasks","wait","12","--timeout","2"])),Ok(Action::Wait(12,2))));
        assert!(matches!(parse(&args(&["status","t12"])),Ok(Action::Query(Command::Show{number:12}))));
        assert!(matches!(parse(&args(&["tasks","cancel","T12"])),Ok(Action::Query(Command::Cancel{number:12}))));
        assert!(parse(&args(&["tasks","cancel","S12"])).is_err());
        assert!(parse(&args(&["tasks","submit"])).is_err());
        assert!(matches!(parse(&args(&["tasks","cancel","#12"])),Ok(Action::Query(Command::Cancel{number:12}))));
        assert!(parse(&args(&["tasks","cancel","0"])).is_err());
        assert!(parse(&args(&["tasks","wait","0"])).is_err());
        assert!(parse(&args(&["tasks","wait","1","--timeout","0"])).is_err());
        assert!(parse(&args(&["tasks","list","--offset","-1"])).is_err());
    }
}
