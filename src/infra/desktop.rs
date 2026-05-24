//! Desktop file operations for the `waman` application.

use directories::BaseDirs;
use eyre::{Result, WrapErr, eyre};
use inquire::{Select, Text};
use reqwest::Client;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime};
use tokio::fs;
use tokio::process::Child;
use tracing::debug;

use crate::domain::{
    AppEntry, AppKind, Browser, DesktopCandidate, desktop_file_matches, infer_kind_from_exec,
    is_pwa_desktop_filename, sanitize_name,
};
use crate::infra::http::{download_icon_png, try_fetch_site_icon_from_html};
use crate::infra::{SystemLimits, application_dirs, shell_escape};

// ---------------------------------------------------------------------------
// Low-level desktop file I/O
// ---------------------------------------------------------------------------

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

    results.into_iter().flatten().collect()
}

// ---------------------------------------------------------------------------
// Desktop file text extraction
// ---------------------------------------------------------------------------

/// Extracts the Exec= value from a desktop file text blob.
pub fn exec_from_text(txt: &str) -> Option<String> {
    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("Exec=") {
            return Some(rest.trim().to_string());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Desktop selection helpers
// ---------------------------------------------------------------------------

/// Prompts the user to choose from multiple desktop candidates.
pub fn prompt_choose_desktop(cands: &[&DesktopCandidate]) -> Option<PathBuf> {
    let mut labels = Vec::new();
    for c in cands {
        let exec = exec_from_text(&c.text).unwrap_or_default();
        let short_exec = if exec.len() > 80 {
            format!("{}...", &exec[..80])
        } else {
            exec
        };
        labels.push(format!("{} | Exec: {}", c.path.display(), short_exec));
    }
    let choice = Select::new("Multiple desktop entries found. Choose one:", labels)
        .prompt()
        .ok()?;
    let idx = cands.iter().position(|c| {
        let exec = exec_from_text(&c.text).unwrap_or_default();
        let short_exec = if exec.len() > 80 {
            format!("{}...", &exec[..80])
        } else {
            exec
        };
        choice == format!("{} | Exec: {}", c.path.display(), short_exec)
    })?;
    Some(cands[idx].path.clone())
}

/// Selects best candidate from a group, handling ties.
pub fn select_from_group(
    candidates: &[&DesktopCandidate],
    pb: &indicatif::ProgressBar,
) -> Option<PathBuf> {
    if candidates.is_empty() {
        return None;
    }

    let mut sorted: Vec<_> = candidates.to_vec();
    sorted.sort_by_key(|c| c.modified);
    let latest = sorted.last()?.modified;

    let latest_group: Vec<_> = sorted
        .into_iter()
        .filter(|c| c.modified == latest)
        .collect();

    if latest_group.len() == 1 {
        let sel = latest_group[0];
        debug!("Selected desktop: {}", sel.path.display());
        return Some(sel.path.clone());
    }

    // Multiple candidates - prompt user
    pb.finish_and_clear();
    prompt_choose_desktop(&latest_group).inspect(|choice| {
        debug!("User selected desktop: {}", choice.display());
    })
}

// ---------------------------------------------------------------------------
// Desktop polling and discovery
// ---------------------------------------------------------------------------

/// Attempts a single scan and selection of desktop file.
pub async fn try_select_desktop(
    app_dirs: &[PathBuf],
    app_name: &str,
    url: &str,
    expected_app_id: Option<&str>,
    start_time: SystemTime,
    pb: &indicatif::ProgressBar,
) -> Option<PathBuf> {
    let cands = collect_desktop_candidates(app_dirs).await;
    let matches: Vec<&DesktopCandidate> = cands
        .iter()
        .filter(|c| {
            let (_, _, _, _, ok) = desktop_file_matches(&c.text, app_name, url, expected_app_id);
            ok
        })
        .collect();

    if matches.is_empty() {
        return None;
    }

    let newer: Vec<&DesktopCandidate> = matches
        .iter()
        .copied()
        .filter(|c| c.modified >= start_time)
        .collect();
    let candidates = if newer.is_empty() { matches } else { newer };

    select_from_group(&candidates, pb)
}

/// Polls for desktop files until timeout or match found.
pub async fn poll_for_desktop_file(
    app_dirs: &[PathBuf],
    app_name: &str,
    url: &str,
    expected_app_id: Option<&str>,
    timeout: Duration,
    start_time: SystemTime,
) -> Option<PathBuf> {
    use indicatif::{ProgressBar, ProgressStyle};

    let deadline = Instant::now() + timeout;
    let pb = ProgressBar::new_spinner();
    let Ok(style) = ProgressStyle::with_template("{spinner} {msg}") else {
        return None;
    };
    pb.set_style(style.tick_chars("-\\|/ "));
    pb.set_message("Waiting for desktop entry in application dirs".to_string());
    pb.enable_steady_tick(Duration::from_millis(120));

    while Instant::now() < deadline {
        pb.tick();

        if let Some(found) =
            try_select_desktop(app_dirs, app_name, url, expected_app_id, start_time, &pb).await
        {
            pb.finish_and_clear();
            return Some(found);
        }

        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    pb.finish_and_clear();
    None
}

/// Shuts down browser process gracefully.
pub async fn shutdown_browser_process(mut child: Option<Child>) {
    if let Some(mut c) = child.take() {
        let _ = c.kill().await;
        let _ = c.wait().await;
    }
}

/// Choose the best candidate by modified time, preferring files modified after `start_time`.
pub async fn pick_best_candidate(paths: &[PathBuf], start_time: SystemTime) -> Option<PathBuf> {
    use futures::stream::{self, StreamExt};

    // Read metadata concurrently
    let concurrency = SystemLimits::recommended_io_concurrency().min(paths.len().max(1));

    let results: Vec<_> = stream::iter(paths.iter().cloned())
        .map(|p| async move {
            fs::metadata(&p)
                .await
                .ok()?
                .modified()
                .ok()
                .map(|mt| (p, mt))
        })
        .buffer_unordered(concurrency)
        .filter_map(|r| async { r })
        .collect()
        .await;

    // Partition into newer and all
    let (newer, all): (Vec<_>, Vec<_>) = results.into_iter().partition(|(_, mt)| *mt >= start_time);

    let pick = |mut v: Vec<(PathBuf, SystemTime)>| {
        v.sort_by_key(|(_, t)| *t);
        v.into_iter().map(|(p, _)| p).next_back()
    };
    pick(newer).or_else(|| pick(all))
}

/// Fallback search for desktop file after polling fails.
pub async fn fallback_desktop_search(
    app_dirs: &[PathBuf],
    app_name: &str,
    url: &str,
    expected_app_id: Option<&str>,
    start_time: SystemTime,
) -> Option<PathBuf> {
    use futures::stream::StreamExt;

    // Collect all desktop files from all directories first
    let mut all_paths = vec![];
    for dir in app_dirs {
        if let Ok(mut entries) = fs::read_dir(dir).await {
            while let Ok(Some(e)) = entries.next_entry().await {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("desktop") {
                    all_paths.push(p);
                }
            }
        }
    }

    // Process files concurrently
    let concurrency = SystemLimits::recommended_io_concurrency().min(all_paths.len().max(1));

    let results: Vec<_> = futures::stream::iter(all_paths)
        .map(|p| async move {
            if let Ok(txt) = fs::read_to_string(&p).await {
                let (_, _, _, _, ok) = desktop_file_matches(&txt, app_name, url, expected_app_id);
                if ok {
                    return Some(p);
                }
            }
            None
        })
        .buffer_unordered(concurrency)
        .filter_map(|r| async { r })
        .collect()
        .await;

    pick_best_candidate(&results, start_time)
        .await
        .inspect(|best| {
            debug!("Fallback picked candidate: {}", best.display());
        })
}

/// Determines which desktop file to use.
pub async fn resolve_desktop_file(
    found: Option<PathBuf>,
    user_desktop: Option<PathBuf>,
) -> Result<(String, Option<PathBuf>), ()> {
    match (found, user_desktop) {
        (Some(p), _) => {
            let exec = extract_exec_from_desktop(&p).await.map_err(|_| ())?;
            debug!("Extracted Exec from managed desktop: {}", exec);
            Ok((exec, Some(p)))
        }
        (None, Some(p)) => {
            let exec = extract_exec_from_desktop(&p).await.map_err(|_| ())?;
            debug!("Extracted Exec from user desktop: {}", exec);
            Ok((exec, Some(p)))
        }
        (None, None) => Err(()),
    }
}

/// Patches a desktop file to use the user's chosen name instead of the URL or manifest name.
pub async fn patch_desktop_file(path: &Path, user_name: &str) -> Result<()> {
    let content = fs::read_to_string(path).await?;
    let mut lines: Vec<String> = content
        .lines()
        .map(std::string::ToString::to_string)
        .collect();
    let mut modified = false;

    for line in &mut lines {
        if line.starts_with("Name=") && !line.starts_with("Name[") {
            // Replace the Name field with the user's chosen name
            let current = line.trim_start_matches("Name=");
            // Only patch if the current name looks like a URL or is different from user_name
            if current.starts_with("http://")
                || current.starts_with("https://")
                || current != user_name
            {
                debug!(
                    "[patch] Updating Name from '{}' to '{}'",
                    current, user_name
                );
                *line = format!("Name={user_name}");
                modified = true;
            }
            break; // Only patch the first Name= line
        }
    }

    if modified {
        fs::write(path, lines.join("\n")).await?;
        debug!("[patch] Updated desktop file: {}", path.display());
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Finalize after install
// ---------------------------------------------------------------------------

/// Context for finalizing installation.
pub struct FinalizeContext<'a> {
    pub browser: &'a Browser,
    pub app_name: &'a str,
    pub url: &'a str,
    pub kind: AppKind,
    pub user_desktop: Option<PathBuf>,
    pub timeout: Duration,
    pub browser_child: Option<Child>,
    pub expected_app_id: Option<&'a str>,
}

/// Finalizes the installation after managed policy has been written.
///
/// Handles polling for the desktop file, fallback search, browser shutdown,
/// and patching the desktop file with the final app name.
pub async fn finalize_after_install(ctx: FinalizeContext<'_>) -> Result<AppEntry> {
    let app_dirs = application_dirs();
    let start_time = SystemTime::now();

    debug!(
        "Scanning application dirs: {}",
        app_dirs
            .iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );

    // Phase 1: Poll for desktop file
    let found = poll_for_desktop_file(
        &app_dirs,
        ctx.app_name,
        ctx.url,
        ctx.expected_app_id,
        ctx.timeout,
        start_time,
    )
    .await;

    // Phase 2 & 3: Shutdown browser AND do fallback search concurrently
    // These operations are independent - browser shutdown doesn't affect file search
    let (found, ()) = tokio::join!(
        async {
            if found.is_none() {
                fallback_desktop_search(
                    &app_dirs,
                    ctx.app_name,
                    ctx.url,
                    ctx.expected_app_id,
                    start_time,
                )
                .await
            } else {
                found
            }
        },
        shutdown_browser_process(ctx.browser_child)
    );

    // Phase 4: Resolve desktop file and build entry
    let Ok((exec_cmd, desktop_file)) = resolve_desktop_file(found, ctx.user_desktop).await else {
        return Err(eyre!(
            "Failed to find installed desktop entry for '{}'",
            ctx.app_name
        ));
    };

    // Phase 5: Patch desktop file
    if let Some(ref path) = desktop_file
        && let Err(e) = patch_desktop_file(path, ctx.app_name).await
    {
        debug!("Warning: failed to patch desktop file: {}", e);
    }

    Ok(AppEntry {
        name: ctx.app_name.to_string(),
        url: ctx.url.to_string(),
        exec: exec_cmd,
        desktop_file,
        browser: ctx.browser.name.clone(),
        kind: ctx.kind,
    })
}

// ---------------------------------------------------------------------------
// Scan for existing desktop entries
// ---------------------------------------------------------------------------

/// Selects a desktop entry from a list of candidates that matches the expected name and URL.
pub fn select_desktop_entry<'a>(
    candidates: &'a [DesktopCandidate],
    expected_name: &str,
    expected_url: &str,
    start_time: SystemTime,
) -> Option<&'a DesktopCandidate> {
    if expected_name.trim().is_empty() || expected_url.trim().is_empty() {
        return None;
    }

    let mut newer: Vec<&DesktopCandidate> = vec![];
    let mut all: Vec<&DesktopCandidate> = vec![];

    for c in candidates {
        let (_, _, _, _, ok) = desktop_file_matches(&c.text, expected_name, expected_url, None);
        if ok {
            all.push(c);
            if c.modified >= start_time {
                newer.push(c);
            }
        }
    }
    if !newer.is_empty() {
        newer.sort_by_key(|c| c.modified);
        return newer.last().copied();
    }
    if all.is_empty() {
        None
    } else {
        all.sort_by_key(|c| c.modified);
        all.last().copied()
    }
}

/// Scan all application dirs for an existing matching desktop entry for this app.
/// Uses concurrent file processing for better performance.
pub async fn scan_existing_desktop(expected_name: &str, expected_url: &str) -> Option<PathBuf> {
    use futures::stream::{self, StreamExt};

    // Collect all desktop file paths first
    let mut all_paths = Vec::new();
    for dir in application_dirs() {
        if let Ok(mut entries) = fs::read_dir(&dir).await {
            while let Ok(Some(e)) = entries.next_entry().await {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("desktop") {
                    all_paths.push(p);
                }
            }
        }
    }

    // Process files concurrently
    let concurrency = SystemLimits::recommended_io_concurrency().min(all_paths.len().max(1));

    let candidates: Vec<DesktopCandidate> = stream::iter(all_paths)
        .map(|p| async move {
            // Read file content and metadata concurrently
            let (txt_result, meta_result) = tokio::join!(fs::read_to_string(&p), fs::metadata(&p));

            if let (Ok(txt), Ok(meta)) = (txt_result, meta_result)
                && let Ok(mt) = meta.modified()
            {
                return Some(DesktopCandidate {
                    path: p,
                    text: txt,
                    modified: mt,
                });
            }
            None
        })
        .buffer_unordered(concurrency)
        .filter_map(|r| async { r })
        .collect()
        .await;

    let sel = select_desktop_entry(
        &candidates,
        expected_name,
        expected_url,
        SystemTime::UNIX_EPOCH,
    )?;
    Some(sel.path.clone())
}

/// Extracts the Exec line from a desktop file.
pub async fn extract_exec_from_desktop(path: &Path) -> Result<String> {
    let txt = fs::read_to_string(path).await?;
    for line in txt.lines() {
        if line.starts_with("Exec=") {
            let cmd = line.trim_start_matches("Exec=").trim().to_string();
            return Ok(cmd);
        }
    }
    Err(eyre!("No Exec= in {}", path.display()))
}

/// Extracts the app name (Name field) from a desktop file.
pub async fn extract_app_name_from_desktop(path: &Path) -> Option<String> {
    let txt = fs::read_to_string(path).await.ok()?;
    for line in txt.lines() {
        if line.starts_with("Name=") {
            return Some(line.trim_start_matches("Name=").trim().to_string());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// PWA desktop file discovery
// ---------------------------------------------------------------------------

/// Checks if a file is a valid PWA desktop candidate.
pub async fn check_pwa_desktop_candidate(
    path: &Path,
    start_time: SystemTime,
) -> Option<(PathBuf, SystemTime)> {
    // Check if it's a .desktop file with valid name
    let filename = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if path.extension().and_then(|s| s.to_str()) != Some("desktop")
        || !is_pwa_desktop_filename(filename)
    {
        return None;
    }

    // Check modification time
    let meta = fs::metadata(path).await.ok()?;
    let modified = meta.modified().ok()?;
    if modified < start_time {
        return None;
    }

    // Check if it has --app-id in Exec line
    let content = fs::read_to_string(path).await.ok()?;
    if !content.contains("--app-id=") {
        return None;
    }

    Some((path.to_path_buf(), modified))
}

/// Polls for new PWA desktop files created after `start_time`.
pub async fn find_new_desktop_file(start_time: SystemTime) -> Option<PathBuf> {
    let base = BaseDirs::new()?;
    let home = base.home_dir();

    let dirs_to_check = [
        home.join("Desktop"),
        home.join(".local/share/applications"),
        home.join("Desktop/shortcuts"),
    ];

    let mut candidates: Vec<(PathBuf, SystemTime)> = Vec::new();

    for dir in dirs_to_check {
        let Ok(mut entries) = fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            if let Some(candidate) = check_pwa_desktop_candidate(&entry.path(), start_time).await {
                candidates.push(candidate);
            }
        }
    }

    // Sort by modification time (newest first) and return best match
    candidates.sort_by_key(|(_, time)| *time);
    candidates.reverse();

    candidates.into_iter().map(|(path, _)| path).next()
}

// ---------------------------------------------------------------------------
// Manual install flow
// ---------------------------------------------------------------------------

/// Manual PWA installation flow for sites that require authentication.
/// Spawns a headful browser and waits for user to complete installation.
/// If `app_name` is `None`, extracts it from the discovered desktop file.
pub async fn manual_install_flow(
    browser: &Browser,
    url: &str,
    app_name: Option<&str>,
) -> Result<Option<AppEntry>> {
    use tokio::process::Command as TokioCommand;

    eprintln!("\nManual PWA Installation");
    eprintln!("======================");
    eprintln!("A browser window will open. Please:");
    eprintln!("1. Sign in if required");
    eprintln!("2. Install the PWA (usually via the address bar icon or menu)");
    eprintln!("3. Press Enter here when done, or close the browser to cancel\n");

    let start_time = SystemTime::now();

    // Spawn headful browser
    debug!("Spawning browser: {}", browser.exe.display());
    let mut child = TokioCommand::new(&browser.exe)
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .wrap_err("Failed to spawn browser for manual install")?;

    // Create channel for user completion signal
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);

    // Spawn task to wait for user input
    let tx_clone = tx.clone();
    tokio::task::spawn_blocking(move || {
        if Text::new("Press Enter when you have completed the installation")
            .prompt()
            .is_ok()
        {
            eprintln!(); // Add newline for clean formatting
            let _ = tx_clone.try_send(());
        }
    });

    // Poll for new desktop files concurrently
    let poll_handle = tokio::spawn(async move {
        let max_duration = Duration::from_mins(15); // 15 minutes max
        let poll_interval = Duration::from_millis(300);
        let start = Instant::now();

        while start.elapsed() < max_duration {
            if let Some(desktop_path) = find_new_desktop_file(start_time).await {
                return Some(desktop_path);
            }
            tokio::time::sleep(poll_interval).await;
        }
        None
    });

    // Wait for either user signal, browser exit, or Ctrl+C
    let result = tokio::select! {
        // User pressed Enter
        _ = rx.recv() => {
            debug!("User indicated installation complete");
            let _ = child.kill().await;
            let _ = child.wait().await;
            poll_handle.await.ok().flatten()
        }

        // Browser process exited
        status = child.wait() => {
            match status {
                Ok(_) => debug!("Browser process exited"),
                Err(e) => debug!("Browser process error: {}", e),
            }
            poll_handle.await.ok().flatten()
        }

        // Ctrl+C signal
        _ = tokio::signal::ctrl_c() => {
            eprintln!("\nInterrupted");
            let _ = child.kill().await;
            let _ = child.wait().await;
            poll_handle.abort();
            return Err(eyre!("Interrupted"));
        }
    };

    if let Some(desktop_path) = result {
        eprintln!("Found installed PWA: {}", desktop_path.display());

        // Extract exec command
        let exec = extract_exec_from_desktop(&desktop_path).await?;

        // Extract app name from desktop file or use provided name
        let final_app_name = if let Some(name) = app_name {
            name.to_string()
        } else {
            extract_app_name_from_desktop(&desktop_path)
                .await
                .unwrap_or_else(|| url.to_string())
        };

        // Patch the desktop file with the final name
        if let Err(e) = patch_desktop_file(&desktop_path, &final_app_name).await {
            debug!("Warning: failed to patch desktop file name: {}", e);
        }

        let kind = infer_kind_from_exec(&exec);

        Ok(Some(AppEntry {
            name: final_app_name,
            url: url.to_string(),
            exec,
            desktop_file: Some(desktop_path),
            browser: browser.name.clone(),
            kind,
        }))
    } else {
        Ok(None)
    }
}

/// Creates a user desktop app with optional custom icon.
pub async fn create_user_desktop_app_with_icon(
    browser: &Browser,
    app_name: &str,
    url: &str,
    icon_path: Option<PathBuf>,
) -> Result<AppEntry> {
    let base = BaseDirs::new().ok_or_else(|| eyre!("No base dirs"))?;

    let sanitized = sanitize_name(app_name);

    let exec_cmd = format!(
        "{} --no-first-run --no-default-browser-check --class={} --app={}",
        shell_escape(browser.exe.display()),
        sanitized,
        url
    );
    debug!("Exec command for user desktop: {}", exec_cmd);

    let desktop_contents = format!(
        "[Desktop Entry]\n\
Type=Application\n\
Name={}\n\
Exec={}\n\
Terminal=false\n\
StartupWMClass={}\n\
Icon={}\n\
Categories=Network;\n",
        app_name,
        exec_cmd,
        sanitized,
        icon_path
            .as_ref()
            .map_or_else(|| "web-browser".to_string(), |p| p.display().to_string())
    );

    let desktop_dir = base.data_dir().join("applications");
    fs::create_dir_all(&desktop_dir).await?;
    let desktop_file = desktop_dir.join(format!("waman-{sanitized}.desktop"));
    fs::write(&desktop_file, desktop_contents).await?;
    debug!("Wrote desktop file: {}", desktop_file.display());

    Ok(AppEntry {
        name: app_name.to_string(),
        url: url.to_string(),
        exec: exec_cmd,
        desktop_file: Some(desktop_file),
        browser: browser.name.clone(),
        kind: AppKind::AppWindow,
    })
}

/// Creates a user desktop app with cached HTML (attempts to fetch an icon from the page).
pub async fn create_user_desktop_app_with_cached_html(
    browser: &Browser,
    client: &Client,
    app_name: &str,
    url: &str,
    html: &str,
) -> Result<AppEntry> {
    let base = BaseDirs::new().ok_or_else(|| eyre!("No base dirs"))?;

    let sanitized = sanitize_name(app_name);

    let exec_cmd = format!(
        "{} --no-first-run --no-default-browser-check --class={} --app={}",
        shell_escape(browser.exe.display()),
        sanitized,
        url
    );
    debug!("Exec command for user desktop: {}", exec_cmd);

    let icon_path = try_fetch_site_icon_from_html(client, url, html).await.ok();

    let desktop_contents = format!(
        "[Desktop Entry]\n\
Type=Application\n\
Name={}\n\
Exec={}\n\
Terminal=false\n\
StartupWMClass={}\n\
{}\n\
Categories=Network;\n",
        app_name,
        exec_cmd,
        sanitized,
        icon_path
            .as_ref()
            .map(|p| format!("Icon={}", p.display()))
            .unwrap_or_default()
    );

    let desktop_dir = base.data_dir().join("applications");
    fs::create_dir_all(&desktop_dir).await?;
    let desktop_file = desktop_dir.join(format!("waman-{sanitized}.desktop"));
    fs::write(&desktop_file, desktop_contents).await?;
    debug!("Wrote desktop file: {}", desktop_file.display());

    // No need to launch the browser for per-user --app entries.
    // We can record the registry entry immediately since we control the desktop file.
    Ok(AppEntry {
        name: app_name.to_string(),
        url: url.to_string(),
        exec: exec_cmd,
        desktop_file: Some(desktop_file),
        browser: browser.name.clone(),
        kind: AppKind::AppWindow,
    })
}

/// Prompt user for options when manual install doesn't find a desktop file.
pub async fn prompt_manual_install_options(
    browser: &Browser,
    url: &str,
    app_name: &str,
    client: &Client,
) -> Result<Option<AppEntry>> {
    eprintln!("\nNo PWA installation detected.");

    let options = vec![
        "Install as --app link instead",
        "Retry manual installation",
        "Exit without installing",
    ];

    let choice = Select::new("What would you like to do?", options).prompt()?;

    match choice {
        "Install as --app link instead" => {
            eprintln!("Creating per-user --app desktop entry...");
            eprintln!("Tip: You can find icons at https://dashboardicons.com");

            let icon_url = Text::new("Icon URL (optional, press Enter to skip):").prompt()?;

            // Download icon if provided (PNG only)
            let icon_path = if icon_url.is_empty() {
                None
            } else {
                download_icon_png(client, &icon_url).await.ok()
            };

            // Create --app desktop entry
            let entry =
                create_user_desktop_app_with_icon(browser, app_name, url, icon_path).await?;

            Ok(Some(entry))
        }
        "Retry manual installation" => {
            // Recursively call manual install again with the provided app name
            manual_install_flow(browser, url, Some(app_name)).await
        }
        _ => {
            eprintln!("Exiting without installing.");
            Ok(None)
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_scan_desktop_directory_handles_missing_dir() {
        let result = scan_desktop_directory(PathBuf::from("/nonexistent/path")).await;
        assert!(result.is_empty());
    }
}
