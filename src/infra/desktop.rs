//! Desktop file operations for the web_app_opener application.

use std::path::PathBuf;
use tokio::fs;

use crate::domain::DesktopCandidate;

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

/// Collects all desktop file candidates from application directories.
pub async fn collect_desktop_candidates(app_dirs: &[PathBuf]) -> Vec<DesktopCandidate> {
    let mut candidates = Vec::new();
    
    for desktop_dir in app_dirs {
        let Ok(mut entries) = fs::read_dir(desktop_dir).await else {
            continue;
        };
        
        while let Ok(Some(entry)) = entries.next_entry().await {
            if let Some(candidate) = try_read_desktop_file(entry.path()).await {
                candidates.push(candidate);
            }
        }
    }
    
    candidates
}
