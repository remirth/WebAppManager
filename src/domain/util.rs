//! Pure utility functions for domain logic.
//!
//! These functions have no side effects and operate only on their inputs.

use eyre::Result;
use scraper::{Html, Selector};

/// Normalizes a URL by adding https:// if no scheme is present.
pub fn normalize_url(input: &str) -> Result<String> {
    if input.starts_with("http://") || input.starts_with("https://") {
        Ok(input.to_string())
    } else {
        Ok(format!("https://{}", input))
    }
}

/// Sanitizes a name for use in filenames and identifiers.
pub fn sanitize_name(name: &str) -> String {
    let mut s = name.to_string();
    s.retain(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if s.is_empty() {
        s = "app".into();
    }
    s
}

/// Merges a URL into WebAppInstallForceList policy JSON.
pub fn upsert_force_list_policy(
    existing_json: Option<&str>,
    url: &str,
    app_id: Option<&str>,
) -> Result<String> {
    assert!(!url.trim().is_empty(), "policy url must be non-empty");
    let mut root: serde_json::Value = if let Some(txt) = existing_json {
        serde_json::from_str(txt).unwrap_or_else(|_| serde_json::json!({}))
    } else {
        serde_json::json!({})
    };
    // Ensure array exists
    if !root
        .get("WebAppInstallForceList")
        .map(|v| v.is_array())
        .unwrap_or(false)
    {
        root["WebAppInstallForceList"] = serde_json::json!([]);
    }
    let arr = root["WebAppInstallForceList"]
        .as_array_mut()
        .expect("array");
    // Check for existing URL
    let mut found = false;
    for item in arr.iter_mut() {
        if let Some(u) = item.get("url").and_then(|x| x.as_str())
            && u == url
        {
            // Ensure default_launch_container is window
            if item.get("default_launch_container").is_none() {
                item["default_launch_container"] = serde_json::json!("window");
            }
            found = true;
            break;
        }
    }
    if !found {
        let mut entry = serde_json::json!({
            "url": url,
            "default_launch_container": "window"
        });
        // Include app_id if provided from manifest
        if let Some(id) = app_id {
            entry["app_id"] = serde_json::json!(id);
        }
        arr.push(entry);
    }
    Ok(serde_json::to_string_pretty(&root)?)
}

/// Checks if a desktop file matches expected app name, URL, and optional app_id.
///
/// Returns a tuple: (name_ok, matched_url, matched_appid, matched_expected_app_id, overall_ok)
pub fn desktop_file_matches(
    txt: &str,
    app_name: &str,
    url: &str,
    expected_app_id: Option<&str>,
) -> (bool, bool, bool, bool, bool) {
    assert!(
        !app_name.trim().is_empty(),
        "expected_name must be non-empty"
    );
    assert!(!url.trim().is_empty(), "expected_url must be non-empty");

    // Name can be localized: Name[xx]=, so allow both
    let mut name_ok = false;
    let mut name_contains_url = false;
    let mut exec_line: Option<String> = None;
    let mut startup_wm_class: Option<String> = None;
    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("Name=") {
            let trimmed = rest.trim();
            if trimmed == app_name {
                name_ok = true;
            }
            // Chrome puts the URL in Name field for managed PWAs
            if trimmed.to_lowercase().contains(&url.to_lowercase()) {
                name_contains_url = true;
            }
        } else if line.starts_with("Name[")
            && let Some(eq_idx) = line.find('=')
        {
            let val = &line[eq_idx + 1..];
            let trimmed = val.trim();
            if trimmed == app_name {
                name_ok = true;
            }
            if trimmed.to_lowercase().contains(&url.to_lowercase()) {
                name_contains_url = true;
            }
        }
        if let Some(rest) = line.strip_prefix("Exec=") {
            exec_line = Some(rest.trim().to_string());
        }
        if let Some(rest) = line.strip_prefix("StartupWMClass=") {
            startup_wm_class = Some(rest.trim().to_string());
        }
    }

    // URL may not be present for managed PWAs; still check for textual presence
    let matched_url = txt.contains(url);

    // Check for app_id match if we have an expected app_id
    let mut matched_expected_app_id = false;
    if let Some(expected_id) = expected_app_id {
        // Check in Exec line for --app-id=expected_id
        if let Some(ref exec) = exec_line
            && exec.contains(&format!("--app-id={}", expected_id))
        {
            matched_expected_app_id = true;
        }
        // Check in StartupWMClass for crx_expected_id
        if let Some(ref wm_class) = startup_wm_class
            && wm_class == &format!("crx_{}", expected_id)
        {
            matched_expected_app_id = true;
        }
    }

    let matched_appid = exec_line
        .as_ref()
        .map(|e| e.contains("--app-id="))
        .unwrap_or(false);
    let bad_default_profile = exec_line
        .as_ref()
        .map(|e| e.contains("--profile-directory=Default"))
        .unwrap_or(false);
    // Accept if: name matches OR name contains URL (Chrome managed PWA pattern) OR app_id matches
    let overall_ok = (name_ok || name_contains_url || matched_expected_app_id)
        && (matched_url || matched_appid || matched_expected_app_id)
        && !bad_default_profile;
    (
        name_ok,
        matched_url,
        matched_appid,
        matched_expected_app_id,
        overall_ok,
    )
}

/// Extracts a title from HTML content.
pub fn guess_title_from_html(html: &str) -> Option<String> {
    let doc = Html::parse_document(html);
    let sel = Selector::parse("title").ok()?;
    let title = doc
        .select(&sel)
        .next()?
        .text()
        .collect::<String>()
        .trim()
        .to_string();
    if title.is_empty() { None } else { Some(title) }
}

/// Checks if a desktop filename matches Chrome/Chromium PWA patterns.
pub fn is_pwa_desktop_filename(filename: &str) -> bool {
    let prefixes = ["chrome-", "chromium-", "brave-", "vivaldi-", "google-chrome-"];

    prefixes.iter().any(|prefix| {
        filename.starts_with(prefix)
            && filename.contains("-Profile_")
            && filename.ends_with(".desktop")
    })
}

/// Determines the AppKind based on an exec command.
pub fn infer_kind_from_exec(exec: &str) -> super::AppKind {
    if exec.contains("--app-id=") {
        super::AppKind::ManagedPwa
    } else {
        super::AppKind::AppWindow
    }
}
