//! Desktop file operations for the web_app_opener application.

use std::path::PathBuf;
use std::time::SystemTime;
use tokio::fs;

use crate::domain::DesktopCandidate;
use crate::desktop_file_matches;

/// Collects all desktop file candidates from application directories.
pub async fn collect_desktop_candidates(app_dirs: &[PathBuf]) -> Vec<DesktopCandidate> {
    let mut cands = Vec::new();
    
    for desktop_dir in app_dirs {
        if let Ok(mut entries) = fs::read_dir(desktop_dir).await {
            while let Ok(Some(e)) = entries.next_entry().await {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) != Some("desktop") {
                    continue;
                }
                
                let txt = match fs::read_to_string(&p).await {
                    Ok(t) => t,
                    _ => continue,
                };
                
                let meta = match fs::metadata(&p).await {
                    Ok(m) => m,
                    _ => continue,
                };
                
                let modified = match meta.modified() {
                    Ok(m) => m,
                    _ => continue,
                };
                
                cands.push(DesktopCandidate {
                    path: p,
                    text: txt,
                    modified,
                });
            }
        }
    }
    
    cands
}

/// Filters desktop candidates to only those matching the expected app.
pub fn filter_matching_desktops<'a>(
    candidates: &'a [DesktopCandidate],
    app_name: &str,
    url: &str,
    expected_app_id: Option<&str>,
) -> Vec<&'a DesktopCandidate> {
    candidates
        .iter()
        .filter(|c| {
            let (_, _, _, _, ok) = desktop_file_matches(&c.text, app_name, url, expected_app_id);
            ok
        })
        .collect()
}

/// Selects the best candidate from matching desktops.
/// Prefers newer files, handles ties by prompting user.
pub fn select_best_desktop(candidates: &[&DesktopCandidate]) -> Option<PathBuf> {
    if candidates.is_empty() {
        return None;
    }

    let mut sorted: Vec<_> = candidates.iter().copied().collect();
    sorted.sort_by_key(|c| c.modified);
    
    let latest = sorted.last()?.modified;
    let latest_group: Vec<_> = sorted.into_iter()
        .filter(|c| c.modified == latest)
        .collect();

    if latest_group.len() == 1 {
        Some(latest_group[0].path.clone())
    } else {
        // Multiple candidates with same timestamp - would need user prompt
        // For now, just return the first one
        // TODO: Integrate with prompt_choose_desktop from main.rs
        Some(latest_group[0].path.clone())
    }
}

/// Finds the newest matching desktop file in a single scan.
pub async fn find_matching_desktop(
    app_dirs: &[PathBuf],
    app_name: &str,
    url: &str,
    expected_app_id: Option<&str>,
    start_time: Option<SystemTime>,
) -> Option<PathBuf> {
    let cands = collect_desktop_candidates(app_dirs).await;
    let matches = filter_matching_desktops(&cands, app_name, url, expected_app_id);
    
    if matches.is_empty() {
        return None;
    }

    // Prefer files modified after start_time if provided
    let candidates = if let Some(start) = start_time {
        let newer: Vec<_> = matches.iter().filter(|c| c.modified >= start).copied().collect();
        if newer.is_empty() { matches } else { newer }
    } else {
        matches
    };
    
    select_best_desktop(&candidates)
}
