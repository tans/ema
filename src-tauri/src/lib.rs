use std::sync::{Arc, Mutex};

#[derive(Default)]
struct UpdateGate(Mutex<Option<tokio::sync::OwnedRwLockWriteGuard<()>>>);

#[tauri::command]
fn prepare_app_update(state: tauri::State<'_, Arc<Gateway>>, gate: tauri::State<'_, UpdateGate>) -> Result<(), String> {
    let mut held = gate.0.lock().map_err(|e| e.to_string())?;
    if held.is_some() { return Err("Update installation already in progress / 更新安装已在进行".into()); }
    *held = Some(state.prepare_update().map_err(|e| e.to_string())?);
    Ok(())
}

#[tauri::command]
fn release_app_update(gate: tauri::State<'_, UpdateGate>) -> Result<(), String> {
    gate.0.lock().map_err(|e| e.to_string())?.take();
    Ok(())
}
use tauri::{Emitter, Manager, WindowEvent};
use ema_core::{config::{Settings,secret}, mail, Gateway};
use serde::Serialize;

#[derive(Serialize)]
struct AgentStatus {
    installed: bool,
    command: String,
}
#[tauri::command]
fn get_device_id(state: tauri::State<'_, Arc<Gateway>>) -> Result<String,String> {
    state.device_id().map_err(|e|e.to_string())
}
#[tauri::command]
fn get_settings(state: tauri::State<'_, Arc<Gateway>>) -> Settings {
    state.settings()
}
#[tauri::command]
async fn save_settings(state: tauri::State<'_, Arc<Gateway>>, settings: Settings, password: Option<String>) -> Result<(), String> {
    state.save_desktop_settings(settings, password).await.map_err(|e| e.to_string())
}
#[tauri::command]
fn has_mail_secret() -> bool {
    secret("mail").is_ok()
}
#[tauri::command]
fn get_stats(state: tauri::State<'_, Arc<Gateway>>) -> Result<ema_core::db::Stats,String> {
    state.stats().map_err(|e| e.to_string())
}
#[tauri::command]
fn get_task_list(state:tauri::State<'_,Arc<Gateway>>,search:String,filter:String,offset:i64)->Result<ema_core::db::TaskGroupPage,String>{
    let cfg=state.settings();
    state.database.task_groups(&cfg.mail.address,&search,&filter,offset).map_err(|e|e.to_string())
}
#[tauri::command]
fn get_session_tasks(state: tauri::State<'_, Arc<Gateway>>, anchor_task: String,
    search: String, filter: String, offset: i64) -> Result<Vec<ema_core::db::TaskSummary>, String> {
    let cfg = state.settings();
    state.database.session_tasks(&cfg.mail.address, &anchor_task, &search, &filter, offset).map_err(|e| e.to_string())
}
#[tauri::command]
fn get_task_detail(state:tauri::State<'_,Arc<Gateway>>,task_id:String)->Result<Option<ema_core::db::TaskDetail>,String>{
    state.task_detail(&task_id).map_err(|e|e.to_string())
}
#[tauri::command]
fn steer_task(state: tauri::State<'_, Arc<Gateway>>, task_id: String, request_id: String, body: String)
    -> Result<ema_core::SteerStatus, String> {
    state.steer_task(&task_id,&request_id,&body).map_err(|e| format!("{e:#}"))
}
#[tauri::command]
fn interrupt_task(state:tauri::State<'_,Arc<Gateway>>,task_id:String)->Result<String,String>{
    let result=state.interrupt_task(&task_id).map_err(|e|format!("{e:#}"))?;
    match result{
        "requested"|"interrupted"|"terminal"=>Ok(result.to_owned()),
        "unsupported"=>Err("This Agent runs a remote session. Stop it in the Agent itself.".into()),
        _=>Err("Task not found in the current mailbox.".into()),
    }
}
#[tauri::command]
fn get_mail_history(state: tauri::State<'_, Arc<Gateway>>, search: String, offset: i64, hidden_kinds: Option<Vec<String>>) -> Result<Vec<ema_core::db::MailRecord>, String> {
    state.database.mail_history_filtered(&search, offset, &hidden_kinds.unwrap_or_default()).map_err(|e| e.to_string())
}
#[tauri::command]
fn get_unread_count(state: tauri::State<'_, Arc<Gateway>>) -> Result<i64, String> {
    state.database.unread_count().map_err(|e| e.to_string())
}
#[tauri::command]
fn mark_mail_read(state: tauri::State<'_, Arc<Gateway>>, id: String) -> Result<(), String> {
    state.database.mark_mail_read(&id).map_err(|e| e.to_string())
}
#[tauri::command]
async fn receive_mail_now(state: tauri::State<'_, Arc<Gateway>>) -> Result<(), String> {
    state.inner().clone().receive_mail_now().await.map_err(|e| format!("{e:#}"))
}
#[tauri::command]
fn get_mail_reply_context(state: tauri::State<'_, Arc<Gateway>>, record_id: String) -> Result<Option<ema_core::ReplyContext>, String> {
    state.mail_reply_context(&record_id).map_err(|e|e.to_string())
}
#[tauri::command]
async fn reply_to_mail(state: tauri::State<'_, Arc<Gateway>>, record_id: String, request_id: String, body: String) -> Result<String, String> {
    state.inner().clone().reply_to_mail(&record_id,&request_id,&body).await.map_err(|e|format!("{e:#}"))
}
#[derive(Serialize)]
struct DetectedAgent {
    name: String,
    prefix: String,
    enabled: bool,
    installed: bool,
    supported: bool,
    available: bool,
    auth: &'static str,
}

#[tauri::command]
async fn detect_agents(state: tauri::State<'_, Arc<Gateway>>) -> Result<Vec<DetectedAgent>, String> {
    let settings = state.settings();
    let mut probes = tokio::task::JoinSet::new();
    for (index, route) in settings.agent_routes.iter().cloned().enumerate() {
        let executable = ema_core::cli::resolve(&route.agent, &settings);
        probes.spawn(async move {
            let supported = ema_core::cli::supports_execution(&route.agent) && route.agent != "alma";
            let installed = executable.is_some();
            let (available, auth) = if let Some(path) = executable.filter(|_| supported && route.enabled) {
                let available = ema_core::agent::availability(&path).await.is_ok();
                let auth = if available { ema_core::agent::authentication_status(&route.agent, &path).await } else { "unknown" };
                (available, auth)
            } else { (false, "unknown") };
            (index, DetectedAgent { name: route.agent, prefix: route.prefix, enabled: route.enabled, installed, supported, available, auth })
        });
    }
    let mut items = Vec::new();
    while let Some(item) = probes.join_next().await { items.push(item.map_err(|error| error.to_string())?); }
    items.sort_by_key(|(index, _)| *index);
    Ok(items.into_iter().map(|(_, item)| item).collect())
}

#[derive(Serialize)]
struct ConnectionChecks {
    imap: Option<String>,
    smtp: Option<String>,
}

#[tauri::command]
async fn check_mail(state: tauri::State<'_, Arc<Gateway>>, settings: Settings, password: Option<String>) -> Result<ConnectionChecks, String> {
    let _activity = state.begin_activity().map_err(|e| e.to_string())?;
    settings.validate_mail().map_err(|e| e.to_string())?;
    let pass = match password {
        Some(s) if !s.is_empty() => s,
        _ if settings.mail == state.settings().mail => secret("mail").map_err(|_| "missing_credentials".to_string())?,
        _ => return Err("missing_credentials".into()),
    };
    let smtp_config = settings.mail.clone();
    let smtp_password = pass.clone();
    let imap = tauri::async_runtime::spawn_blocking(move || mail::check_connection(&settings.mail, &pass));
    let smtp = tauri::async_runtime::spawn_blocking(move || mail::check_smtp(&smtp_config, &smtp_password));
    let (imap, smtp) = tokio::join!(imap, smtp);
    Ok(ConnectionChecks {
        imap: imap.map_err(|_| "IMAP check interrupted")?.err().map(|e| e.to_string()),
        smtp: smtp.map_err(|_| "SMTP check interrupted")?.err().map(|e| e.to_string()),
    })
}

#[tauri::command]
fn receiving_status(state: tauri::State<'_, Arc<Gateway>>) -> Result<ema_core::ReceivingStatus, String> {
    state.receiving_status().map_err(|error| error.to_string())
}

#[tauri::command]
async fn set_receiving_paused(state: tauri::State<'_, Arc<Gateway>>, paused: bool) -> Result<(), String> {
    state.set_receiving_paused(paused).await.map_err(|error| error.to_string())
}

#[tauri::command]
fn prepare_first_mail(state: tauri::State<'_, Arc<Gateway>>, sender: String,
    agent: String) -> Result<ema_core::first_mail::FirstMail, String> {
    state.prepare_first_mail(sender, &agent).map_err(|error| error.to_string())
}

#[tauri::command]
fn first_mail_progress(state: tauri::State<'_, Arc<Gateway>>, mailbox: String, sender: String,
    subject: String, agent: String) -> Result<Option<ema_core::db::FirstMailProgress>, String> {
    let cfg = state.settings();
    if cfg.mail.address != mailbox || !cfg.is_allowed(&sender) { return Ok(None); }
    state.database.first_mail_progress(&mailbox, &sender, &subject, &agent).map_err(|error| error.to_string())
}

/// SMTP test uses saved mailbox settings, not caller-provided destination policy.
#[tauri::command]
async fn send_test_mail(state: tauri::State<'_, Arc<Gateway>>, recipient: String) -> Result<(), String> {
    let _activity = state.begin_activity().map_err(|e| e.to_string())?;
    let cfg = state.settings();
    let address = recipient.trim().to_ascii_lowercase();
    if address.is_empty() || address.contains('\r') || address.contains('\n')
        || !cfg.is_allowed(&address) {
        return Err("Test recipient must be in the saved sender allowlist".into());
    }
    if cfg.mail.address.trim().is_empty() { return Err("Configure mailbox first".into()); }
    cfg.validate_mail().map_err(|e| e.to_string())?;
    let password = secret("mail").map_err(|e| e.to_string())?;
    let outgoing = state.database.queue_connection_test(&cfg.mail.address, &address, &cfg.language).map_err(|e|e.to_string())?;
    let id = outgoing.id.clone();
    let mail_config = cfg.mail.clone();
    let pass = password.clone();
    let result = tauri::async_runtime::spawn_blocking(move || mail::send(&mail_config, &pass, &outgoing)).await;
    let error = match result {
        Ok(Ok(())) => None,
        Ok(Err(err)) => Some(mail::redact_smtp_error(&format!("{err:#}"),&password)),
        Err(err) => Some(mail::redact_smtp_error(&err.to_string(),&password)),
    };
    state.database.outbox_result(&id,error.as_deref(),0,false,&cfg.mail.address).map_err(|e|e.to_string())?;
    match error { Some(err) => Err(err), None => Ok(()) }
}

#[tauri::command]
async fn agent_status(state: tauri::State<'_, Arc<Gateway>>) -> Result<AgentStatus, String> {
    let cfg = state.settings();
    let installed = match ema_core::cli::resolve("codex", &cfg) {
        Some(path) => ema_core::agent::availability(&path).await.is_ok(),
        None => false,
    };
    Ok(AgentStatus { installed, command: cfg.codex_command })
}

pub fn run() {
    tracing_subscriber::fmt::init();
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(UpdateGate::default())
        .setup(|app| {
            let dir=app.path().app_data_dir()?;
            let gateway=Gateway::open(dir.clone())?;
            app.manage(gateway.clone());
            let cli_gateway = gateway.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = ema_core::local_cli::serve(cli_gateway, dir).await {
                    tracing::warn!("local CLI unavailable: {e}");
                }
            });
            tauri::async_runtime::spawn(gateway.clone().run());
            let open=tauri::menu::MenuItem::with_id(app,"open","Open Settings",true,None::<&str>)?;
            let exit=tauri::menu::MenuItem::with_id(app,"quit","Quit EMA",true,None::<&str>)?;
            let running = tauri::menu::MenuItem::with_id(app,"running","EMA · 0 running tasks",false,None::<&str>)?;
            let menu=tauri::menu::Menu::with_items(app,&[&open,&running,&exit])?;
            let tray=tauri::tray::TrayIconBuilder::new()
                .icon(tauri::include_image!("icons/tray/32x32.png"))
                .icon_as_template(cfg!(target_os="macos"))
                .tooltip("Email Agent Gateway").menu(&menu)
                .on_menu_event(|app,event| {
                    match event.id().as_ref() {
                        "open" => {
                            if let Some(w)=app.get_webview_window("main") {
                                let _=w.show();
                                let _=w.set_focus();
                            }
                        }
                        "quit" => app.exit(0),
                        _ => {}
                    }
                }).build(app)?;
            // Mail history still receives unread-count events; it is independent of the tray task count.
            let handle = app.handle().clone();
            let mail_gateway = gateway.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    match mail_gateway.database.unread_count() {
                        Ok(count) => { let _ = handle.emit("ema-mail-changed", count); }
                        Err(error) => tracing::warn!("unread count failed: {error:#}"),
                    }
                    mail_gateway.database.mail_changed().await;
                }
            });
            // Backend-owned: refresh active jobs even when hidden or no email has changed.
            tauri::async_runtime::spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(2));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut previous = None;
                loop {
                    interval.tick().await;
                    match gateway.database.running_task_count() {
                        Ok(count) => {
                            let zh = gateway.settings().language != "en";
                            if previous == Some((count, zh)) { continue; }
                            let mut updated = true;
                            let tooltip = if zh { format!("EMA · {count} 个任务运行中") }
                                else { format!("EMA · {count} running tasks") };
                            if let Err(error) = running.set_text(&tooltip) {
                                tracing::warn!("tray running task menu update failed: {error}");
                                updated = false;
                            }
                            #[cfg(not(target_os="linux"))]
                            if let Err(error) = tray.set_tooltip(Some(&tooltip)) {
                                tracing::warn!("tray tooltip update failed: {error}");
                                updated = false;
                            }
                            #[cfg(any(target_os="macos", target_os="linux"))]
                            if let Err(error) = tray.set_title(Some(if count == 0 { String::new() } else { count.to_string() })) {
                                tracing::warn!("tray title update failed: {error}");
                                updated = false;
                            }
                            // Windows uses tooltip; Linux title depends on the panel,
                            // so the menu count remains available on every platform.
                            if updated { previous = Some((count, zh)); }
                        }
                        Err(error) => tracing::warn!("running task count failed: {error:#}"),
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            prepare_app_update,release_app_update,
            get_device_id,get_settings,save_settings,has_mail_secret,get_stats,agent_status,detect_agents,check_mail,send_test_mail,receiving_status,set_receiving_paused,prepare_first_mail,first_mail_progress,
            get_task_list,get_session_tasks,get_task_detail,interrupt_task,steer_task,
            get_mail_history,get_unread_count,mark_mail_read,receive_mail_now,get_mail_reply_context,reply_to_mail
        ])
        .on_window_event(|window,event| {
            if let WindowEvent::CloseRequested{api,..}=event {
                api.prevent_close();
                let _=window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("failed to start EMA");
}
