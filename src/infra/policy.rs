//! Chrome policy management operations.
//!
//! This module handles:
//! - Reading and writing managed policy files
//! - Finding duplicate policy entries
//! - Removing URLs from force-list policies

use eyre::{Result, WrapErr};
use std::path::{Path, PathBuf};
use tokio::fs;

use crate::domain::{Browser, upsert_force_list_policy};
use crate::infra::SystemLimits;

/// Reports the result of policy URL removal.
pub fn report_policy_removal(changed: usize, dir: &Path) {
    if changed > 0 {
        eprintln!(
            "Removed policy entry for URL ({} file{} updated)",
            changed,
            if changed == 1 { "" } else { "s" }
        );
    } else {
        tracing::debug!(
            "No matching policy entries found to remove in {}",
            dir.display()
        );
    }
}

pub async fn write_managed_policy(
    browser: &Browser,
    url: &str,
    app_id: Option<&str>,
) -> Result<()> {
    let dir = browser
        .policy_dir
        .as_ref()
        .ok_or_else(|| eyre::eyre!("No policy dir"))?;
    fs::create_dir_all(dir).await.wrap_err("mkdir policy dir")?;
    let policy_file = dir.join("waman.json");

    // Merge into existing policy file instead of overwriting
    let existing_text = if policy_file.exists() {
        fs::read_to_string(&policy_file).await.ok()
    } else {
        None
    };
    let merged: String = upsert_force_list_policy(existing_text.as_deref(), url, app_id)?;
    fs::write(&policy_file, merged.as_bytes())
        .await
        .wrap_err("write policy file")?;
    eprintln!("Updated policy: {}", policy_file.display());
    tracing::debug!("Policy JSON: {}", merged);

    Ok(())
}

// Look for duplicate WebAppInstallForceList entries pointing to the same URL in policy dir
// Now processes policy files concurrently for better performance.
pub async fn find_policy_duplicates(dir: &Path, url: &str) -> Result<Vec<(PathBuf, usize)>> {
    use futures::stream::{self, StreamExt};

    // Collect JSON file paths first
    let mut paths = vec![];
    let mut entries = fs::read_dir(dir).await.wrap_err("read policy dir")?;
    while let Ok(Some(e)) = entries.next_entry().await {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) == Some("json") {
            paths.push(p);
        }
    }

    // Process files concurrently
    let concurrency = SystemLimits::recommended_io_concurrency().min(paths.len().max(1));

    let results: Vec<_> = stream::iter(paths)
        .map(|p| async move {
            let txt = fs::read_to_string(&p).await.ok()?;
            let v: serde_json::Value = serde_json::from_str(&txt).ok()?;
            let list = v.get("WebAppInstallForceList").and_then(|x| x.as_array())?;

            let count = list
                .iter()
                .filter(|item| item.get("url").and_then(|x| x.as_str()) == Some(url))
                .count();

            if count > 0 { Some((p, count)) } else { None }
        })
        .buffer_unordered(concurrency)
        .filter_map(|r| async { r })
        .collect()
        .await;

    Ok(results)
}

// Map browser name to known managed policy directory
pub fn policy_dir_for_browser_name(name: &str) -> Option<PathBuf> {
    let n = name.to_ascii_lowercase();
    if n.contains("chrome") && !n.contains("chromium") {
        Some(PathBuf::from("/etc/opt/chrome/policies/managed"))
    } else if n.contains("chromium") {
        Some(PathBuf::from("/etc/chromium/policies/managed"))
    } else if n.contains("brave") {
        Some(PathBuf::from("/etc/brave/policies/managed"))
    } else if n.contains("vivaldi") {
        Some(PathBuf::from("/etc/vivaldi/policies/managed"))
    } else if n.contains("edge") {
        // Try common Edge locations
        for p in [
            "/etc/opt/microsoft/edge/policies/managed",
            "/etc/opt/edge/policies/managed",
            "/etc/microsoft/edge/policies/managed",
        ] {
            let pb = PathBuf::from(p);
            if pb.exists() {
                return Some(pb);
            }
        }
        Some(PathBuf::from("/etc/opt/microsoft/edge/policies/managed"))
    } else if n.contains("opera") {
        Some(PathBuf::from("/etc/opera/policies/managed"))
    } else if n.contains("iridium") {
        Some(PathBuf::from("/etc/iridium-browser/policies/managed"))
    } else if n.contains("yandex") {
        Some(PathBuf::from("/etc/yandex-browser/policies/managed"))
    } else {
        None
    }
}

// Process a single policy file to remove URL
pub async fn process_policy_file(p: PathBuf, url: &str) -> Option<usize> {
    let txt = fs::read_to_string(&p).await.ok()?;
    let mut v: serde_json::Value = serde_json::from_str(&txt).ok()?;

    let arr = v.get_mut("WebAppInstallForceList")?.as_array_mut()?;

    let before = arr.len();
    arr.retain(|item| item.get("url").and_then(|x| x.as_str()) != Some(url));

    if arr.len() == before {
        return Some(0usize); // No changes
    }

    // Write updated content
    let content = serde_json::to_string_pretty(&v).ok()?;
    fs::write(&p, content).await.ok()?;
    Some(1usize)
}

// Remove the given URL from all policy JSON files inside dir; returns number of files changed
pub async fn remove_policy_url(dir: &Path, url: &str) -> Result<usize> {
    use futures::stream::{self, StreamExt};

    // Collect JSON file paths first
    let mut paths = vec![];
    let mut entries = fs::read_dir(dir).await.wrap_err("read policy dir")?;
    while let Ok(Some(e)) = entries.next_entry().await {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) == Some("json") {
            paths.push(p);
        }
    }

    // Process files concurrently
    let concurrency = SystemLimits::recommended_io_concurrency().min(paths.len().max(1));

    let results: Vec<_> = stream::iter(paths)
        .map(|p| process_policy_file(p, url))
        .buffer_unordered(concurrency)
        .filter_map(|r| async move { r })
        .collect()
        .await;

    Ok(results.into_iter().sum())
}
