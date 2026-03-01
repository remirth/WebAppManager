//! Filesystem operations for the web_app_opener application.

use std::path::PathBuf;

/// Returns all application directories to search for .desktop files.
///
/// This function checks standard XDG directories as well as Snap and Flatpak
/// locations. It deduplicates the list and only returns directories that exist.
pub fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    // XDG_DATA_HOME
    if let Ok(xdg_home) = std::env::var("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(xdg_home).join("applications"));
    } else if let Some(base) = directories::BaseDirs::new() {
        dirs.push(base.data_dir().join("applications"));
    }

    // XDG_DATA_DIRS (colon-separated)
    let xdg_dirs = std::env::var("XDG_DATA_DIRS")
        .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
    for p in xdg_dirs.split(':') {
        if !p.trim().is_empty() {
            dirs.push(PathBuf::from(p).join("applications"));
        }
    }

    // Snap and Flatpak common locations
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    if let Some(base) = directories::BaseDirs::new() {
        dirs.push(
            base.home_dir()
                .join(".local/share/flatpak/exports/share/applications"),
        );
    }

    // Deduplicate and retain existing
    dirs.sort();
    dirs.dedup();
    dirs.retain(|d| d.exists());
    dirs
}
