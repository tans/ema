//! Official lifecycle hooks, verified against rust-v0.169.1 and local 0.168.0.
use super::*;
use crate::util::{shell_quote, surgical_write, MARKER};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{path::PathBuf, process::Command, sync::OnceLock};
use toml_edit::{value, DocumentMut, Item, Table};

// Do not infer support from a major/minor cutoff. Unknown versions retain legacy notify.
pub(super) fn supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        let mut found = false;
        for bin in [
            "codex",
            "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex",
        ] {
            let output = match Command::new(bin).arg("--version").output() {
                Ok(output) if output.status.success() => output,
                Ok(_) => return false,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return false,
            };
            let version = String::from_utf8_lossy(&output.stdout);
            if !matches!(version.trim(), "codex-cli 0.168.0" | "codex-cli 0.169.1") {
                return false;
            }
            found = true;
        }
        found
    })
}

fn command(shim: &Path) -> String {
    format!("{} codex", shell_quote(&shim.to_string_lossy()))
}
fn marker(shim: &Path) -> String {
    format!("{MARKER}: {}", shim.display())
}
fn group(shim: &Path) -> Value {
    json!({"hooks":[{"type":"command", "command":command(shim), "timeout":5,
        "async":false, "statusMessage":marker(shim)}]})
}
fn fingerprint(shim: &Path) -> String {
    // discovery.rs::hook_hash -> fingerprint.rs::version_for_toml. None fields
    // are omitted by the intermediate TOML value, then JSON keys are sorted.
    let mut identity = group(shim);
    identity["event_name"] = json!("stop");
    identity.sort_all_objects();
    format!(
        "sha256:{:x}",
        Sha256::digest(serde_json::to_vec(&identity).unwrap())
    )
}
fn key(dir: &Path, index: usize) -> String {
    format!("{}:stop:{index}:0", dir.join("config.toml").display())
}
fn parse(bytes: &[u8]) -> Result<(DocumentMut, Value)> {
    let text = std::str::from_utf8(bytes)?;
    // Do not include config content (possibly secrets) in errors.
    let doc = text
        .parse()
        .map_err(|_| anyhow::anyhow!("Codex config unparseable; preserving"))?;
    let semantic = toml_edit::de::from_str(text)
        .map_err(|_| anyhow::anyhow!("Codex config incompatible; preserving"))?;
    Ok((doc, semantic))
}
fn entries(v: &Value) -> &[Value] {
    v["hooks"]["Stop"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
}
fn owned_index(v: &Value, shim: &Path) -> Option<usize> {
    entries(v).iter().position(|g| {
        g["hooks"]
            .as_array()
            .is_some_and(|hs| hs.iter().any(|h| h["statusMessage"] == marker(shim)))
    })
}
fn disabled(v: &Value) -> bool {
    v["features"]["hooks"] == false
        || v["features"]["hooks"]["enabled"] == false
        || v["features"]["codex_hooks"] == false
}
fn receipt(dir: &Path) -> PathBuf {
    dir.join("ema-stop-hook.json")
}
fn disabled_path(shim: &Path) -> PathBuf {
    shim.with_file_name("codex.disabled")
}
fn legacy_owned(v: &Value, shim: &Path) -> bool {
    v["notify"] == json!([shim.to_string_lossy(), "codex"])
}

pub(super) fn install(dir: &Path, shim: &Path) -> Result<InstallOutcome> {
    if !dir.is_dir() || disabled_path(shim).exists() {
        return Ok(InstallOutcome::Skipped);
    }
    let dir = dir.canonicalize()?;
    let file = dir.join("config.toml");
    let acted = std::cell::Cell::new(false);
    surgical_write(&file, &|bytes| {
        let (mut doc, v) = parse(bytes)?;
        if disabled(&v) {
            return Ok(None);
        }
        if doc.get("hooks").is_some_and(|h| !h.is_table())
            || (!v["hooks"]["state"].is_null() && !v["hooks"]["state"].is_object())
        {
            anyhow::bail!("Codex hooks config incompatible; preserving");
        }
        if let Some(i) = owned_index(&v, shim) {
            // External edits, disables, lost trust, and index moves are never re-approved.
            let state = &v["hooks"]["state"][key(&dir, i)];
            if entries(&v)[i] == group(shim)
                && state["trusted_hash"] == fingerprint(shim)
                && state["enabled"] != false
                && legacy_owned(&v, shim)
            {
                doc.as_table_mut().remove("notify");
                acted.set(true);
                return Ok(Some(doc.to_string().into_bytes()));
            }
            return Ok(None);
        }
        // A receipt prevents recreating a user-removed or unmarked registration.
        if receipt(&dir).exists() {
            return Ok(None);
        }
        let index = entries(&v).len();
        if !v["hooks"]["Stop"].is_null() && !v["hooks"]["Stop"].is_array() {
            anyhow::bail!("Codex Stop config incompatible; preserving");
        }
        let state_key = key(&dir, index);
        // Never take over an existing state slot, including explicit disabled state.
        if !v["hooks"]["state"][&state_key].is_null() {
            return Ok(None);
        }
        let generated: DocumentMut = format!(
            "[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = {}\ntimeout = 5\nasync = false\nstatusMessage = {}\n",
            serde_json::to_string(&command(shim))?, serde_json::to_string(&marker(shim))?
        ).parse()?;
        let mut new_group = generated["hooks"]["Stop"]
            .as_array_of_tables()
            .unwrap()
            .get(0)
            .unwrap()
            .clone();
        // Cloned table positions belong to the generated document. Place both
        // tables after existing user tables so serialization keeps group boundaries.
        new_group.set_position(usize::MAX - 1);
        new_group["hooks"]
            .as_array_of_tables_mut()
            .unwrap()
            .get_mut(0)
            .unwrap()
            .set_position(usize::MAX);
        if doc.get("hooks").is_none() {
            doc["hooks"] = Item::Table(Table::new());
        }
        if doc["hooks"].get("Stop").is_none() {
            doc["hooks"]["Stop"] = Item::ArrayOfTables(toml_edit::ArrayOfTables::new());
        }
        if let Some(groups) = doc["hooks"]["Stop"].as_array_of_tables_mut() {
            groups.push(new_group);
        } else if let Some(groups) = doc["hooks"]["Stop"].as_array_mut() {
            groups.push(new_group.into_inline_table());
        } else {
            anyhow::bail!("Codex Stop config incompatible; preserving");
        }
        if doc["hooks"].get("state").is_none() {
            doc["hooks"]["state"] = Item::Table(Table::new());
        }
        let mut state = Table::new();
        state["trusted_hash"] = value(fingerprint(shim));
        doc["hooks"]["state"]
            .as_table_like_mut()
            .ok_or_else(|| anyhow::anyhow!("Codex hook state incompatible; preserving"))?
            .insert(
                &state_key,
                Item::Value(toml_edit::Value::InlineTable(state.into_inline_table())),
            );
        if legacy_owned(&v, shim) {
            doc.as_table_mut().remove("notify");
        }
        acted.set(true);
        Ok(Some(doc.to_string().into_bytes()))
    })?;
    if acted.get() {
        // Recovery from a crash between the config and receipt write is idempotent:
        // an existing marker is sufficient to avoid a second declaration.
        crate::util::owned_file(
            &receipt(&dir),
            &json!({"owner":MARKER,"command":command(shim)}).to_string(),
        )?;
    }
    Ok(if acted.get() {
        InstallOutcome::Synced
    } else {
        InstallOutcome::Skipped
    })
}

pub(super) fn verify(dir: &Path, shim: &Path) -> HookStatus {
    if !dir.is_dir() {
        return HookStatus::Absent;
    }
    if disabled_path(shim).exists() {
        return HookStatus::Denied;
    }
    let Ok(dir) = dir.canonicalize() else {
        return HookStatus::Unreadable;
    };
    let Ok(bytes) = fs::read(dir.join("config.toml")) else {
        return HookStatus::Drifted;
    };
    let Ok((_, v)) = parse(&bytes) else {
        return HookStatus::Unreadable;
    };
    if disabled(&v) {
        return HookStatus::Denied;
    }
    let Some(i) = owned_index(&v, shim) else {
        return HookStatus::Drifted;
    };
    let state = &v["hooks"]["state"][key(&dir, i)];
    if state["enabled"] == false {
        return HookStatus::Denied;
    }
    if entries(&v)[i] != group(shim) || state["trusted_hash"] != fingerprint(shim) {
        return HookStatus::Drifted;
    }
    HookStatus::Installed
}

pub(super) fn uninstall(dir: &Path, shim: &Path) -> Result<()> {
    // Persist opt-out so the normal startup/minute reconciliation respects uninstall.
    if let Some(parent) = shim.parent() {
        fs::create_dir_all(parent)?;
    }
    crate::util::atomic_write(&disabled_path(shim), b"EMA-MANAGED-HOOK: codex disabled\n")?;
    if !dir.is_dir() {
        return Ok(());
    }
    let dir = dir.canonicalize()?;
    let file = dir.join("config.toml");
    if !file.is_file() {
        return Ok(());
    }
    let removed = std::cell::Cell::new(false);
    surgical_write(&file, &|bytes| {
        let (mut doc, v) = parse(bytes)?;
        let Some(i) = owned_index(&v, shim) else {
            return Ok(None);
        };
        if entries(&v)[i] != group(shim) {
            return Ok(None);
        }
        // Keep an empty group: removing it would shift later user hooks' trust keys.
        let empty: Item = "hooks = []".parse::<DocumentMut>()?["hooks"].clone();
        if let Some(groups) = doc["hooks"]["Stop"].as_array_of_tables_mut() {
            groups.get_mut(i).unwrap()["hooks"] = empty;
        } else if let Some(groups) = doc["hooks"]["Stop"].as_array_mut() {
            groups
                .get_mut(i)
                .unwrap()
                .as_inline_table_mut()
                .unwrap()
                .insert("hooks", toml_edit::Value::Array(toml_edit::Array::new()));
        }
        let state_key = key(&dir, i);
        let state = &v["hooks"]["state"][&state_key];
        if state["trusted_hash"] == fingerprint(shim)
            && state.as_object().is_some_and(|s| s.len() == 1)
        {
            if let Some(states) = doc["hooks"]["state"].as_table_like_mut() {
                states.remove(&state_key);
            }
        }
        removed.set(true);
        Ok(Some(doc.to_string().into_bytes()))
    })?;
    if removed.get() {
        if let Ok(bytes) = fs::read(receipt(&dir)) {
            if serde_json::from_slice::<Value>(&bytes).ok()
                == Some(json!({"owner":MARKER,"command":command(shim)}))
            {
                fs::remove_file(receipt(&dir))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("ema-stop-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn coexist_idempotence_trust_and_uninstall() {
        let t = Temp::new();
        let shim = t.0.join("hooks/emit.sh");
        let file = t.0.join("config.toml");
        let original="notify = [\"/computer-use\", \"turn-ended\"] # keep\n[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = \"true\"\n";
        fs::write(&file, original).unwrap();
        install(&t.0, &shim).unwrap();
        let first = fs::read(&file).unwrap();
        let (_, parsed) = parse(&first).unwrap();
        assert_eq!(entries(&parsed)[1], group(&shim));
        assert_eq!(
            parsed["hooks"]["state"][key(&t.0.canonicalize().unwrap(), 1)]["trusted_hash"],
            fingerprint(&shim)
        );
        assert_eq!(verify(&t.0, &shim), HookStatus::Installed);
        install(&t.0, &shim).unwrap();
        assert_eq!(first, fs::read(&file).unwrap());
        assert!(String::from_utf8_lossy(&first).contains("# keep"));
        uninstall(&t.0, &shim).unwrap();
        let (_, v) = parse(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(v["notify"], json!(["/computer-use", "turn-ended"]));
        assert_eq!(entries(&v)[0]["hooks"][0]["command"], "true");
        install(&t.0, &shim).unwrap();
        assert_eq!(verify(&t.0, &shim), HookStatus::Denied);
    }
    #[test]
    fn inline_arrays_and_user_disables_are_preserved() {
        let t = Temp::new();
        let shim = t.0.join("emit ' quoted.sh");
        let file = t.0.join("config.toml");
        fs::write(
            &file,
            "[hooks]\nStop = [{ hooks = [{ type = \"command\", command = \"true\" }] }]\n",
        )
        .unwrap();
        install(&t.0, &shim).unwrap();
        assert_eq!(verify(&t.0, &shim), HookStatus::Installed);
        let text = fs::read_to_string(&file).unwrap();
        let edited = format!("[features]\nhooks = false\n{text}");
        fs::write(&file, &edited).unwrap();
        install(&t.0, &shim).unwrap();
        assert_eq!(verify(&t.0, &shim), HookStatus::Denied);
        assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    }
    #[test]
    fn removed_marker_and_invalid_config_are_not_replaced() {
        let t = Temp::new();
        let shim = t.0.join("emit.sh");
        let file = t.0.join("config.toml");
        fs::write(&file, "").unwrap();
        install(&t.0, &shim).unwrap();
        let edited = fs::read_to_string(&file)
            .unwrap()
            .replace(MARKER, "USER-EDITED");
        fs::write(&file, &edited).unwrap();
        install(&t.0, &shim).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), edited);
        fs::write(&file, "not valid = [").unwrap();
        assert!(install(&t.0, &shim).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "not valid = [");
    }
    #[test]
    fn explicit_state_disable_is_never_reapproved() {
        let t = Temp::new();
        let shim = t.0.join("emit.sh");
        let file = t.0.join("config.toml");
        fs::write(&file, "").unwrap();
        install(&t.0, &shim).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        let edited = text.replace("trusted_hash =", "enabled = false, trusted_hash =");
        fs::write(&file, &edited).unwrap();
        install(&t.0, &shim).unwrap();
        assert_eq!(verify(&t.0, &shim), HookStatus::Denied);
        assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    }
    #[test]
    fn migration_and_external_edits() {
        let t = Temp::new();
        let shim = t.0.join("emit.sh");
        let file = t.0.join("config.toml");
        fs::write(
            &file,
            format!(
                "notify = [{}, \"codex\"]\n",
                serde_json::to_string(&shim.to_string_lossy()).unwrap()
            ),
        )
        .unwrap();
        install(&t.0, &shim).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("notify"));
        let edited = text.replace("timeout = 5", "timeout = 7");
        fs::write(&file, &edited).unwrap();
        install(&t.0, &shim).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), edited);
        assert_eq!(verify(&t.0, &shim), HookStatus::Drifted);
        uninstall(&t.0, &shim).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    }
}
