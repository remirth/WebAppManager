//! Registry persistence operations.

use std::path::PathBuf;

use directories::ProjectDirs;
use eyre::{Result, eyre};
use tokio::fs;

use crate::domain::{AppEntry, Registry};

/// Returns the path to the registry file.
pub fn registry_path() -> Result<PathBuf> {
    let proj = ProjectDirs::from("dev", "WebAppOpener", "WebAppOpener")
        .ok_or_else(|| eyre!("Could not resolve config dir"))?;
    Ok(proj.config_dir().join("registry.json"))
}

/// Loads the registry from disk.
pub async fn load_registry() -> Result<Registry> {
    let path = registry_path()?;
    if path.exists() {
        let data = fs::read_to_string(&path).await?;
        Ok(serde_json::from_str(&data)?)
    } else {
        Ok(Registry::default())
    }
}

/// Saves an entry to the registry.
pub async fn save_entry(entry: AppEntry) -> Result<()> {
    let mut reg = load_registry().await?;
    reg.apps.insert(entry.name.to_lowercase(), entry.clone());
    let path = registry_path()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).await?;
    }
    fs::write(&path, serde_json::to_vec_pretty(&reg)?).await?;
    tracing::info!("Saved registry: {}", path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AppEntry, AppKind, Browser};

    #[test]
    fn test_registry_path_returns_valid_path() {
        let path = registry_path();
        assert!(path.is_ok());
        let path = path.unwrap();
        // Should end with registry.json
        assert!(path.to_string_lossy().ends_with("registry.json"));
    }

    #[tokio::test]
    async fn test_save_and_load_registry_roundtrip() {
        // Create a test entry
        let entry = AppEntry {
            name: "TestApp".to_string(),
            url: "https://example.com".to_string(),
            exec: "chrome --app=https://example.com".to_string(),
            desktop_file: None,
            browser: "chrome".to_string(),
            kind: AppKind::AppWindow,
        };

        // Save entry
        let result = save_entry(entry.clone()).await;
        assert!(result.is_ok());

        // Load registry and verify
        let reg = load_registry().await.unwrap();
        assert!(reg.apps.contains_key("testapp"));
        
        // Cleanup
        let path = registry_path().unwrap();
        let _ = tokio::fs::remove_file(path).await;
    }
}
