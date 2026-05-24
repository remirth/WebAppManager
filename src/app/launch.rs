//! Launch use case - orchestrates web app launching.

use eyre::{Result, eyre};
use inquire::Select;
use tokio::process::Command;

use crate::infra::{RegistryCache, shlex_split};

pub fn resolve_app_to_launch(name_opt: Option<String>, cache: &RegistryCache) -> Result<String> {
    if let Some(n) = name_opt {
        Ok(n)
    } else {
        let apps = cache.get_all();
        if apps.is_empty() {
            return Err(eyre!("No apps installed."));
        }
        let options: Vec<_> = apps.into_iter().map(|a| a.name).collect();
        Ok(Select::new("Select app to launch:", options).prompt()?)
    }
}

pub fn build_launch_command(exec: &str) -> Result<(String, Vec<String>)> {
    let parts = shlex_split(exec);
    let exe = parts
        .first()
        .ok_or_else(|| eyre!("Malformed exec command"))?
        .clone();
    let args = parts.iter().skip(1).cloned().collect::<Vec<_>>();
    Ok((exe, args))
}

pub async fn launch_flow(name_opt: Option<String>) -> Result<()> {
    let cache = RegistryCache::load().await?;
    let name = resolve_app_to_launch(name_opt, &cache)?;

    let Some(app) = cache.get(&name) else {
        return Err(eyre!("App not found: {}", name));
    };

    eprintln!("Launching {}", app.name);
    tracing::debug!("Exec command: {}", app.exec);

    let (exe, args) = build_launch_command(&app.exec)?;
    let mut child = Command::new(exe).args(args).spawn()?;

    let status = tokio::select! {
        status = child.wait() => status?,
        _ = tokio::signal::ctrl_c() => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(eyre!("Interrupted"));
        }
    };

    if !status.success() {
        return Err(eyre!("Launch failed with status {}", status));
    }
    Ok(())
}
