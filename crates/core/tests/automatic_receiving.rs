use ema_core::{config::Settings, Gateway};
use std::path::PathBuf;

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ema-auto-receive-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn fresh_settings_are_enabled_and_can_be_saved_without_mail_or_senders() {
    let dir = temp_dir();
    let cfg = Settings::default();
    assert!(cfg.enabled);
    assert!(!cfg.mail_configured());
    assert!(cfg.validate_mail().is_err());
    cfg.validate().unwrap();
    cfg.write(&dir).unwrap();
    assert!(Settings::read(&dir).unwrap().enabled);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn legacy_disabled_config_is_enabled_on_read_without_rewriting_it() {
    let dir = temp_dir();
    let legacy = r#"{"enabled":false,"mail":{"address":"owner@example.com","username":"owner@example.com","imap_host":"imap.example.com","smtp_host":"smtp.example.com"},"allowlist":["owner@example.com"]}"#;
    std::fs::write(dir.join("config.json"), legacy).unwrap();
    let gateway = Gateway::open(dir.clone()).unwrap();
    assert!(gateway.settings().enabled);
    assert!(gateway.settings().mail_configured());
    gateway.settings().validate_mail().unwrap();
    assert!(gateway.settings().is_allowed("owner@example.com"));
    assert!(!gateway.settings().is_allowed("stranger@example.com"));
    assert_eq!(std::fs::read_to_string(dir.join("config.json")).unwrap(), legacy);
    drop(gateway);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn saving_a_mailbox_enables_receiving_in_memory_and_on_disk_even_for_old_clients() {
    let dir = temp_dir();
    let gateway = Gateway::open(dir.clone()).unwrap();
    let mut cfg = gateway.settings();
    cfg.enabled = false;
    cfg.mail.address = "owner@example.com".into();
    cfg.mail.username = cfg.mail.address.clone();
    cfg.mail.imap_host = "imap.example.com".into();
    cfg.mail.smtp_host = "smtp.example.com".into();
    // An empty allowlist is valid and continues to authorize nobody.
    cfg.validate_mail().unwrap();
    assert!(cfg.mail_configured());
    let mut partial = cfg.clone();
    partial.mail.smtp_host.clear();
    assert!(!partial.mail_configured());
    assert!(partial.validate_mail().is_err());
    partial.validate().unwrap();
    gateway.save(cfg).unwrap();
    assert!(gateway.settings().enabled);
    assert!(!gateway.settings().is_allowed("owner@example.com"));
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("config.json")).unwrap()).unwrap();
    assert_eq!(saved["enabled"], true);
    assert!(Settings::read(&dir).unwrap().enabled);
    drop(gateway);
    std::fs::remove_dir_all(dir).unwrap();
}
