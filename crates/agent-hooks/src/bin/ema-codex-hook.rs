//! Manage only Codex registration; never starts mail workers or an agent task.
#[cfg(unix)]
fn main() -> anyhow::Result<()> {
    use agent_hooks::{adapter::AgentAdapter, adapters::Codex};
    use std::path::PathBuf;
    let mut args = std::env::args().skip(1);
    let action = args.next().unwrap_or_else(|| "status".into());
    let home =
        PathBuf::from(std::env::var_os("HOME").ok_or_else(|| anyhow::anyhow!("HOME is unset"))?);
    let root = args.next().map(PathBuf::from).unwrap_or_else(|| {
        #[cfg(target_os = "macos")]
        {
            home.join("Library/Application Support/xin.ema.gateway")
        }
        #[cfg(not(target_os = "macos"))]
        {
            home.join(".local/share/xin.ema.gateway")
        }
    });
    anyhow::ensure!(
        root.is_absolute() && args.next().is_none(),
        "usage: ema-codex-hook [install|uninstall|status] [absolute EMA data directory]"
    );
    let shim = root.join("hooks/emit.sh");
    match action.as_str() {
        "install" => {
            // Explicit install reverses only this installer's local uninstall marker.
            let disabled = shim.with_file_name("codex.disabled");
            if std::fs::read(&disabled).ok().as_deref()
                == Some(b"EMA-MANAGED-HOOK: codex disabled\n")
            {
                std::fs::remove_file(disabled)?;
            }
            agent_hooks::shim::install(&root, &agent_hooks::registry::agent_names())?;
            println!("{:?}", Codex.install(&home, &shim)?);
        }
        "uninstall" => Codex.uninstall(&home, &shim)?,
        "status" => {}
        _ => anyhow::bail!("unknown action; use install, uninstall or status"),
    }
    println!("{:?}", Codex.verify(&home, &shim));
    Ok(())
}
#[cfg(not(unix))]
fn main() {
    eprintln!("Codex command hooks require Unix");
    std::process::exit(1);
}
