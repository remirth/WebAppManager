//! Desktop file operations for the web_app_opener application.

use std::path::PathBuf;
use tokio::fs;
use tracing::warn;

use crate::domain::DesktopCandidate;
use crate::infra::SystemLimits;

/// Attempts to read a desktop file and create a DesktopCandidate.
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
    
    Some(DesktopCandidate { path, text, modified })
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
        .map(|dir| async move {
            let candidates = scan_desktop_directory(dir).await;
            candidates
        })
        .buffer_unordered(concurrency)
        .collect::<Vec<_>>()
        .await;
    
    // Flatten results
    results.into_iter().flatten().collect()
}

/// Concurrently processes desktop files with the given matcher function.
pub async fn process_desktop_files_concurrent<T, F, Fut>(
    paths: Vec<PathBuf>,
    processor: F,
) -> Vec<T>
where
    F: Fn(PathBuf) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = Option<T>> + Send,
    T: Send,
{
    use futures::stream::{self, StreamExt};
    
    let concurrency = SystemLimits::recommended_io_concurrency().min(paths.len().max(1));
    
    let results: Vec<_> = stream::iter(paths)
        .map(|path| async {
            match processor(path.clone()).await {
                Some(result) => Ok(result),
                None => Err(path),
            }
        })
        .buffer_unordered(concurrency)
        .collect()
        .await;
    
    // Log failures and collect successes
    let mut successes = Vec::new();
    for result in results {
        match result {
            Ok(t) => successes.push(t),
            Err(path) => {
                warn!("Failed to process desktop file: {:?}", path);
            }
        }
    }
    
    successes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_scan_desktop_directory_handles_missing_dir() {
        let result = scan_desktop_directory(PathBuf::from("/nonexistent/path")).await;
        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn test_process_desktop_files_concurrent_handles_empty() {
        let paths: Vec<PathBuf> = vec![];
        let results = process_desktop_files_concurrent(paths, |p| async move {
            Some(p)
        }).await;
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn test_process_desktop_files_concurrent_processes_all() {
        let paths: Vec<PathBuf> = vec![
            PathBuf::from("/tmp/test1"),
            PathBuf::from("/tmp/test2"),
            PathBuf::from("/tmp/test3"),
        ];
        
        let results = process_desktop_files_concurrent(paths.clone(), |p| async move {
            Some(p.to_string_lossy().to_string())
        }).await;
        
        assert_eq!(results.len(), 3);
    }
}
