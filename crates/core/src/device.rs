//! Opt-in device discovery over the existing mailbox, not an authorization protocol.
use crate::{cli, config::Settings};
use serde_json::json;

pub fn report_enabled(cfg:&Settings)->bool{
    cfg.enabled && !cfg.presence_recipient.is_empty()
        && cfg.is_allowed(&cfg.presence_recipient) && !cfg.device_name.trim().is_empty()
}
/// Do not send usernames, filesystem paths, host IP, credentials, or session contents.
/// Agent detection means executable found, not authenticated or proven runnable.
pub fn announcement(cfg:&Settings,id:&str)->String{
    let agents:Vec<_>=cfg.agent_routes.iter()
        .filter(|r|cli::resolve(&r.agent,cfg).is_some())
        .map(|r|json!({"agent":r.agent,"subject_prefix":r.prefix,"detected":true,"execution_adapter":matches!(r.agent.as_str(),"codex"|"cc"|"gemini"|"opencode"|"pi"|"omp"|"hermes")})).collect();
    let payload=json!({
        "schema":"ema.device.v1","device_id":id,"device_name":cfg.device_name.trim(),
        "task_mailbox":cfg.mail.address,"observed_at":chrono::Utc::now().to_rfc3339(),
        "os":std::env::consts::OS,"arch":std::env::consts::ARCH,
        "ema_version":env!("CARGO_PKG_VERSION"),"agents":agents,
        "state":"mailbox_polled","authorization":"existing_allowlist_and_native_agent_policy"
    });
    format!("EMA device observation. Confirms a recent mailbox poll, not continuous availability.\nVerify the device ID against EMA Settings before trusting this report; it does not authorize task execution.\n\n{}\n\nTo request status, send subject EMA Status {id}. To target a task, use its normal Agent subject, with first body line EMA-Device: {id}.\nUse a dedicated mailbox per device.",serde_json::to_string_pretty(&payload).expect("serialize device observation"))
}
/// If present, the first non-whitespace body line must match the local ID.
/// Never pass the transport marker or a wrongly addressed task to the Agent.
pub fn targeted_body<'a>(body:&'a str,id:&str)->Result<&'a str,()>{
    let trimmed=body.trim_start();
    let first=trimmed.lines().next().unwrap_or("");
    let Some(value)=first.strip_prefix("EMA-Device:") else{return Ok(body);};
    if value.trim()!=id{return Err(());}
    Ok(trimmed.split_once('\n').map(|(_,rest)|rest.trim_start()).unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn target_guard_preserves_legacy_and_strips_only_matching_marker(){
        let id="1234";
        assert_eq!(targeted_body("read project",id),Ok("read project"));
        assert_eq!(targeted_body("EMA-Device: 1234\r\n\r\nread project",id),Ok("read project"));
        assert_eq!(targeted_body("EMA-Device: other\nread project",id),Err(()));
    }
    #[test]
    fn report_is_opt_in_and_contains_no_credentials_or_local_command_path(){
        let mut cfg=Settings::default();
        cfg.mail.address="device@example.com".into();
        cfg.mail.username="private-user".into();
        cfg.codex_command="/private/path/to/codex".into();
        cfg.device_name="Lab Mac".into();
        cfg.presence_recipient="owner@example.com".into();
        assert!(!report_enabled(&cfg));
        cfg.allowlist.push(cfg.presence_recipient.clone());
        cfg.enabled=true;
        assert!(report_enabled(&cfg));
        let body=announcement(&cfg,"device-id");
        assert!(body.contains("Lab Mac")&&body.contains("device@example.com")&&body.contains("device-id"));
        assert!(!body.contains("private-user")&&!body.contains("/private/path"));
    }
}
