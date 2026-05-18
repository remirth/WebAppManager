//! Browser detection and management operations.
//!
//! This module handles:
//! - Detecting installed Chromium-based browsers
//! - Managing browser processes
//! - Policy directory resolution

use std::fmt;
use std::path::PathBuf;
use std::process::Stdio;

use eyre::{Result, WrapErr};
use tokio::fs;
use tokio::process::{Child, Command};
use tracing::debug;

use crate::domain::Browser;

/// Gets the default browser from xdg-settings.
pub fn get_xdg_default_browser() -> Option<String> {
    let default = std::process::Command::new("xdg-settings")
        .arg("get")
        .arg("default-web-browser")
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
            } else {
                None
            }
        });

    if let Some(ref d) = default {
        debug!("xdg default browser: {}", d);
    }

    default
}

/// Browser definition for concurrent checking.
#[derive(Clone)]
pub struct BrowserDef {
    pub name: &'static str,
    pub exe_name: &'static str,
    pub fallback_path: &'static str,
    pub policy_dir: &'static str,
}

/// Browser definitions in preference order.
pub const BROWSER_DEFINITIONS: &[BrowserDef] = &[
    BrowserDef {
        name: "Chromium",
        exe_name: "chromium",
        fallback_path: "/usr/bin/chromium",
        policy_dir: "/etc/chromium/policies/managed",
    },
    BrowserDef {
        name: "Chromium (browser)",
        exe_name: "chromium-browser",
        fallback_path: "/usr/bin/chromium-browser",
        policy_dir: "/etc/chromium/policies/managed",
    },
    BrowserDef {
        name: "Google Chrome",
        exe_name: "google-chrome",
        fallback_path: "/usr/bin/google-chrome",
        policy_dir: "/etc/opt/chrome/policies/managed",
    },
    BrowserDef {
        name: "Google Chrome (stable)",
        exe_name: "google-chrome-stable",
        fallback_path: "/usr/bin/google-chrome-stable",
        policy_dir: "/etc/opt/chrome/policies/managed",
    },
    BrowserDef {
        name: "Google Chrome (beta)",
        exe_name: "google-chrome-beta",
        fallback_path: "/usr/bin/google-chrome-beta",
        policy_dir: "/etc/opt/chrome/policies/managed",
    },
    BrowserDef {
        name: "Google Chrome (unstable)",
        exe_name: "google-chrome-unstable",
        fallback_path: "/usr/bin/google-chrome-unstable",
        policy_dir: "/etc/opt/chrome/policies/managed",
    },
    BrowserDef {
        name: "Brave",
        exe_name: "brave-browser",
        fallback_path: "/usr/bin/brave-browser",
        policy_dir: "/etc/brave/policies/managed",
    },
    BrowserDef {
        name: "Vivaldi",
        exe_name: "vivaldi-stable",
        fallback_path: "/usr/bin/vivaldi-stable",
        policy_dir: "/etc/vivaldi/policies/managed",
    },
    BrowserDef {
        name: "Microsoft Edge",
        exe_name: "microsoft-edge",
        fallback_path: "/usr/bin/microsoft-edge",
        policy_dir: "/etc/opt/microsoft/edge/policies/managed",
    },
    BrowserDef {
        name: "Microsoft Edge (msedge)",
        exe_name: "msedge",
        fallback_path: "/usr/bin/msedge",
        policy_dir: "/etc/opt/edge/policies/managed",
    },
    BrowserDef {
        name: "Opera",
        exe_name: "opera",
        fallback_path: "/usr/bin/opera",
        policy_dir: "/etc/opera/policies/managed",
    },
    BrowserDef {
        name: "Opera (stable)",
        exe_name: "opera-stable",
        fallback_path: "/usr/bin/opera-stable",
        policy_dir: "/etc/opera/policies/managed",
    },
    BrowserDef {
        name: "Iridium",
        exe_name: "iridium-browser",
        fallback_path: "/usr/bin/iridium-browser",
        policy_dir: "/etc/iridium-browser/policies/managed",
    },
    BrowserDef {
        name: "Yandex Browser",
        exe_name: "yandex-browser",
        fallback_path: "/usr/bin/yandex-browser",
        policy_dir: "/etc/yandex-browser/policies/managed",
    },
];

/// Checks a single browser definition.
fn check_browser(def: &BrowserDef) -> Option<Browser> {
    let exe = which::which(def.exe_name).unwrap_or_else(|_| PathBuf::from(def.fallback_path));

    if exe.exists() {
        Some(Browser {
            name: def.name.to_string(),
            exe,
            policy_dir: Some(PathBuf::from(def.policy_dir)),
        })
    } else {
        None
    }
}

/// Creates browser candidates list concurrently.
pub async fn create_browser_candidates() -> Vec<Browser> {
    // Spawn all browser checks concurrently
    let handles: Vec<_> = BROWSER_DEFINITIONS
        .iter()
        .map(|def| {
            let def = def.clone();
            tokio::task::spawn_blocking(move || check_browser(&def))
        })
        .collect();

    // Collect results (order is preserved from input)
    let mut candidates = Vec::new();
    for handle in handles {
        if let Ok(Some(browser)) = handle.await {
            candidates.push(browser);
        }
    }

    candidates
}

/// Selects browser based on xdg default preference.
pub fn select_by_xdg_default(candidates: &[Browser], default: &str) -> Option<Browser> {
    let def_l = default.to_lowercase();

    if def_l.contains("chrome") {
        return candidates
            .iter()
            .find(|b| b.name.contains("Chrome"))
            .cloned();
    }

    if def_l.contains("chromium") {
        return candidates
            .iter()
            .find(|b| b.name.contains("Chromium"))
            .cloned();
    }

    if def_l.contains("brave") {
        return candidates
            .iter()
            .find(|b| b.name.contains("Brave"))
            .cloned();
    }

    if def_l.contains("vivaldi") {
        return candidates
            .iter()
            .find(|b| b.name.contains("Vivaldi"))
            .cloned();
    }

    None
}

/// Selects browser by preference order.
pub fn select_by_preference(candidates: &[Browser]) -> Option<Browser> {
    let preferences = [
        "Chromium",
        "Chromium (browser)",
        "Google Chrome",
        "Google Chrome (stable)",
        "Google Chrome (beta)",
        "Google Chrome (unstable)",
        "Brave",
        "Vivaldi",
        "Microsoft Edge",
        "Microsoft Edge (msedge)",
        "Opera",
    ];

    for pref in preferences {
        if let Some(b) = candidates.iter().find(|b| b.name == pref) {
            return Some(b.clone());
        }
    }

    candidates.first().cloned()
}

/// Detects an installed Chromium-based browser.
pub async fn detect_browser() -> Result<Option<Browser>> {
    let default = get_xdg_default_browser();
    let candidates = create_browser_candidates().await;

    if candidates.is_empty() {
        return Ok(None);
    }

    // Try to match xdg default browser
    if let Some(def) = default
        && let Some(browser) = select_by_xdg_default(&candidates, &def)
    {
        return Ok(Some(browser));
    }

    // Fall back to preference order
    Ok(select_by_preference(&candidates))
}

/// Tests whether we can write to the browser's policy directory.
pub async fn can_write_policy(browser: &Browser) -> bool {
    if let Some(dir) = &browser.policy_dir {
        // Try to create the directory if it doesn't exist; if this fails with
        // permission denied, we know elevation is required.
        if fs::create_dir_all(dir).await.is_err() {
            debug!("create_dir_all failed for policy dir: {}", dir.display());
            return false;
        }
        // Try to write a temp file to verify actual write permission
        let test_path = dir.join(".waman-permcheck.tmp");
        match fs::write(&test_path, b"{}").await {
            Ok(()) => {
                let _ = fs::remove_file(&test_path).await;
                debug!("Policy dir writable: {}", dir.display());
                true
            }
            Err(e) => {
                debug!("Policy dir not writable ({}): {}", dir.display(), e);
                false
            }
        }
    } else {
        false
    }
}

/// Spawns a headless browser to trigger policy application.
pub fn spawn_managed_browser(browser: &Browser) -> Result<Child> {
    debug!(
        "Spawning browser to apply policy: {}",
        browser.exe.display()
    );
    Command::new(&browser.exe)
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .wrap_err("spawn browser to apply policy")
}

/// Checks whether a browser instance is already running by scanning /proc.
pub fn is_browser_running(browser: &Browser) -> bool {
    let Some(exe_name) = browser.exe.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let comm_path = entry.path().join("comm");
            if let Ok(comm) = std::fs::read_to_string(&comm_path)
                && comm.trim() == exe_name
            {
                debug!("Browser already running: {}", exe_name);
                return true;
            }
        }
    }
    false
}

/// Shell-escapes a value for use in .desktop Exec fields.
pub fn shell_escape<D: fmt::Display>(d: D) -> String {
    let s = d.to_string();
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "/:._-".contains(c))
    {
        s
    } else {
        // Use double quotes for .desktop Exec fields per XDG spec,
        // and replace embedded double quotes with single quotes.
        format!("\"{}\"", s.replace('"', "'"))
    }
}

/// Minimal shlex-like splitter for Exec lines.
pub fn shlex_split(cmd: &str) -> Vec<String> {
    let mut args = vec![];
    let mut cur = String::new();
    let mut in_s = false;
    let mut in_d = false;
    for c in cmd.chars() {
        match c {
            '\'' if !in_d => in_s = !in_s,
            '"' if !in_s => in_d = !in_d,
            ' ' | '\t' if !in_s && !in_d => {
                if !cur.is_empty() {
                    args.push(cur.clone());
                    cur.clear();
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}
