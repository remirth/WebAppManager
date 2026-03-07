//! Desktop file operations for the `web_app_opener` application.

use std::path::PathBuf;
use tokio::fs;

use crate::domain::DesktopCandidate;
use crate::infra::SystemLimits;

/// Attempts to read a desktop file and create a `DesktopCandidate`.
async fn try_read_desktop_file(path: PathBuf) -> Option<DesktopCandidate> {
    // Validate it's a .desktop file
    if path.extension().and_then(|s| s.to_str()) != Some("desktop") {
        return None;
    }

    // Read file content
    let text = fs::read_to_string(&path).await.ok()?;

    // Get modification time
    let meta = fs::metadata(&path).await.ok()?;
    let modified = meta.modified().ok()?;

    Some(DesktopCandidate {
        path,
        text,
        modified,
    })
}

/// Scans a single directory for desktop files.
async fn scan_desktop_directory(dir: PathBuf) -> Vec<DesktopCandidate> {
    let mut candidates = Vec::new();

    let Ok(mut entries) = fs::read_dir(&dir).await else {
        return candidates;
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        if let Some(candidate) = try_read_desktop_file(entry.path()).await {
            candidates.push(candidate);
        }
    }

    candidates
}

/// Collects all desktop file candidates from application directories concurrently.
pub async fn collect_desktop_candidates(app_dirs: &[PathBuf]) -> Vec<DesktopCandidate> {
    use futures::stream::{self, StreamExt};

    let concurrency = SystemLimits::recommended_io_concurrency();

    let results = stream::iter(app_dirs.iter().cloned())
        .map(|dir| async move { scan_desktop_directory(dir).await })
        .buffer_unordered(concurrency)
        .collect::<Vec<_>>()
        .await;

    // Flatten results
    results.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_scan_desktop_directory_handles_missing_dir() {
        let result = scan_desktop_directory(PathBuf::from("/nonexistent/path")).await;
        assert!(result.is_empty());
    }
}
