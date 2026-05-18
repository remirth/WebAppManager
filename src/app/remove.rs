//! Remove use case - removes installed web apps.

use eyre::{Result, eyre};
use inquire::Select;
use tokio::fs;

use crate::domain::{AppEntry, AppKind};
use crate::infra::{
    RegistryCache, policy_dir_for_browser_name, remove_policy_url, report_policy_removal,
};

pub fn resolve_app_to_remove(name_opt: Option<String>, cache: &RegistryCache) -> Result<String> {
    if let Some(n) = name_opt {
        Ok(n)
    } else {
        let apps = cache.get_all();
        if apps.is_empty() {
            return Err(eyre!("No apps installed."));
        }
        let options: Vec<_> = apps.into_iter().map(|a| a.name).collect();
        Ok(Select::new("Select app to remove:", options).prompt()?)
    }
}

pub async fn remove_managed_policy(entry: &AppEntry) {
    if !matches!(entry.kind, AppKind::ManagedPwa) {
        return;
    }

    let Some(dir) = policy_dir_for_browser_name(&entry.browser) else {
        tracing::debug!("No known policy dir for browser: {}", entry.browser);
        return;
    };

    match remove_policy_url(&dir, &entry.url).await {
        Ok(changed) => report_policy_removal(changed, &dir),
        Err(e) => eprintln!("Warning: failed to update managed policy: {e}"),
    }
}

pub async fn remove_flow(name_opt: Option<String>) -> Result<()> {
    let cache = RegistryCache::load().await?;
    let name = resolve_app_to_remove(name_opt, &cache)?;

    let Some(entry) = cache.remove(&name).await else {
        return Err(eyre!("App not found"));
    };

    remove_managed_policy(&entry).await;

    if let Some(df) = entry.desktop_file {
        tracing::debug!("Removing desktop file: {}", df.display());
        let _ = fs::remove_file(df).await;
    }

    cache.flush().await?;
    println!("Removed {}", entry.name);
    Ok(())
}
