//! Pure utility functions for domain logic.
//!
//! These functions have no side effects and operate only on their inputs.

use eyre::Result;
use scraper::{Html, Selector};

/// Normalizes a URL by adding https:// if no scheme is present.
pub fn normalize_url(input: &str) -> String {
    if input.starts_with("http://") || input.starts_with("https://") {
        input.to_string()
    } else {
        format!("https://{input}")
    }
}

/// Checks if the input is a local file path (not a URL).
pub fn is_local_file_path(input: &str) -> bool {
    !input.starts_with("http://") && !input.starts_with("https://") && {
        let p = std::path::Path::new(input);
        p.is_file()
    }
}

/// Checks if a URL is likely pointing directly to a web app manifest.
pub fn is_likely_manifest_url(url: &str) -> bool {
    std::path::Path::new(url).extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("json") || ext.eq_ignore_ascii_case("webmanifest")
    }) || url.contains("manifest.json")
        || url.contains("/manifest")
}

/// Derives the base application URL from a manifest URL and optional `start_url`.
///
/// Priority:
/// 1. Use manifest's `start_url` if present (resolve relative URLs against manifest URL)
/// 2. Fall back to parent directory of manifest.json file
pub fn derive_base_url_from_manifest(
    manifest_url: &str,
    start_url: Option<&str>,
) -> Option<String> {
    // If we have a start_url, use it (resolve if relative)
    if let Some(start) = start_url
        && let Ok(manifest_base) = url::Url::parse(manifest_url)
        && let Ok(resolved) = manifest_base.join(start)
    {
        return Some(resolved.to_string());
    }

    // Fall back to parent directory of manifest
    derive_parent_url(manifest_url)
}

/// Extracts the parent directory URL from a given URL.
/// For example: <https://example.com/app/manifest.json> -> <https://example.com/app/>
fn derive_parent_url(url: &str) -> Option<String> {
    if let Ok(parsed) = url::Url::parse(url) {
        let path = parsed.path();
        if let Some(last_slash) = path.rfind('/') {
            let parent_path = &path[..=last_slash];
            let mut parent = parsed.clone();
            parent.set_path(parent_path);
            parent.set_query(None);
            return Some(parent.to_string());
        }
    }
    None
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

/// Merges a URL into `WebAppInstallForceList` policy JSON.
pub fn upsert_force_list_policy(
    existing_json: Option<&str>,
    url: &str,
    app_id: Option<&str>,
) -> Result<String> {
    if url.trim().is_empty() {
        return Err(eyre::eyre!("policy url must be non-empty"));
    }
    let mut root: serde_json::Value = if let Some(txt) = existing_json {
        serde_json::from_str(txt).unwrap_or_else(|_| serde_json::json!({}))
    } else {
        serde_json::json!({})
    };
    // Ensure array exists
    if !root
        .get("WebAppInstallForceList")
        .is_some_and(serde_json::Value::is_array)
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

/// Extracts desktop entry fields from text.
fn parse_desktop_fields(txt: &str) -> (Option<String>, Option<String>) {
    let mut exec_line: Option<String> = None;
    let mut startup_wm_class: Option<String> = None;

    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("Exec=") {
            exec_line = Some(rest.trim().to_string());
        }
        if let Some(rest) = line.strip_prefix("StartupWMClass=") {
            startup_wm_class = Some(rest.trim().to_string());
        }
    }

    (exec_line, startup_wm_class)
}

/// Extracts and checks the Name field from desktop entry.
fn check_name_field(txt: &str, app_name: &str, url: &str) -> (bool, bool) {
    let mut name_ok = false;
    let mut name_contains_url = false;
    let url_lower = url.to_lowercase();

    for line in txt.lines() {
        let name = if let Some(rest) = line.strip_prefix("Name=") {
            rest.trim()
        } else if line.starts_with("Name[")
            && let Some(eq_idx) = line.find('=')
        {
            line[eq_idx + 1..].trim()
        } else {
            continue;
        };

        if name == app_name {
            name_ok = true;
        }
        // Chrome puts the URL in Name field for managed PWAs
        // Check both directions: name might be full URL or just domain+path
        let name_lower = name.to_lowercase();
        if name_lower.contains(&url_lower) || url_lower.contains(&name_lower) {
            name_contains_url = true;
        }
    }

    (name_ok, name_contains_url)
}

/// Checks for `app_id` match in Exec or `StartupWMClass`.
fn check_app_id_match(
    exec_line: Option<&str>,
    startup_wm_class: Option<&str>,
    expected_id: &str,
) -> bool {
    // Check in Exec line for --app-id=expected_id
    if let Some(exec) = exec_line
        && exec.contains(&format!("--app-id={expected_id}"))
    {
        return true;
    }
    // Check in StartupWMClass for crx_expected_id
    if let Some(wm_class) = startup_wm_class
        && wm_class == format!("crx_{expected_id}")
    {
        return true;
    }
    false
}

/// Checks if the exec line indicates a managed PWA.
fn has_managed_pwa_marker(exec_line: Option<&str>) -> bool {
    exec_line.is_some_and(|e| e.contains("--app-id="))
}

/// Checks if the exec line uses the default profile.
fn has_bad_profile(exec_line: Option<&str>) -> bool {
    exec_line.is_some_and(|e| e.contains("--profile-directory=Default"))
}

/// Checks if a desktop file matches expected app name, URL, and optional `app_id`.
///
/// Returns a tuple: (`name_ok`, `matched_url`, `matched_appid`, `matched_expected_app_id`, `overall_ok`)
pub fn desktop_file_matches(
    txt: &str,
    app_name: &str,
    url: &str,
    expected_app_id: Option<&str>,
) -> (bool, bool, bool, bool, bool) {
    if app_name.trim().is_empty() || url.trim().is_empty() {
        return (false, false, false, false, false);
    }

    let (name_ok, name_contains_url) = check_name_field(txt, app_name, url);
    let (exec_line, startup_wm_class) = parse_desktop_fields(txt);
    let matched_url = txt.contains(url);
    let matched_appid = has_managed_pwa_marker(exec_line.as_deref());
    let bad_default_profile = has_bad_profile(exec_line.as_deref());

    // Check for expected app_id if provided
    let matched_expected_app_id = expected_app_id.is_some_and(|id| {
        check_app_id_match(exec_line.as_deref(), startup_wm_class.as_deref(), id)
    });

    // Overall acceptance criteria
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

/// Extracts a title from HTML content asynchronously.
/// Uses `spawn_blocking` to avoid blocking the async runtime during HTML parsing.
pub async fn guess_title_from_html(html: String) -> Option<String> {
    tokio::task::spawn_blocking(move || {
        let doc = Html::parse_document(&html);
        let sel = Selector::parse("title").ok()?;
        let title = doc
            .select(&sel)
            .next()?
            .text()
            .collect::<String>()
            .trim()
            .to_string();
        if title.is_empty() { None } else { Some(title) }
    })
    .await
    .ok()
    .flatten()
}

/// Checks if a desktop filename matches Chrome/Chromium PWA patterns.
pub fn is_pwa_desktop_filename(filename: &str) -> bool {
    let prefixes = [
        "chrome-",
        "chromium-",
        "brave-",
        "vivaldi-",
        "google-chrome-",
    ];

    prefixes.iter().any(|prefix| {
        filename.starts_with(prefix)
            && filename.contains("-Profile_")
            && filename.ends_with(".desktop")
    })
}

/// Determines the `AppKind` based on an exec command.
pub fn infer_kind_from_exec(exec: &str) -> super::AppKind {
    if exec.contains("--app-id=") {
        super::AppKind::ManagedPwa
    } else {
        super::AppKind::AppWindow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_url_with_https() {
        assert_eq!(normalize_url("https://example.com"), "https://example.com");
    }

    #[test]
    fn test_normalize_url_with_http() {
        assert_eq!(normalize_url("http://example.com"), "http://example.com");
    }

    #[test]
    fn test_normalize_url_without_scheme() {
        assert_eq!(normalize_url("example.com"), "https://example.com");
    }

    #[test]
    fn test_sanitize_name_with_special_chars() {
        assert_eq!(sanitize_name("My App!"), "MyApp");
        assert_eq!(sanitize_name("test@123"), "test123");
        assert_eq!(sanitize_name("app-name_test"), "app-name_test");
    }

    #[test]
    fn test_sanitize_name_empty() {
        assert_eq!(sanitize_name("!!!"), "app");
        assert_eq!(sanitize_name(""), "app");
    }

    #[tokio::test]
    async fn test_guess_title_from_html() {
        let html = "<html><head><title>My Website</title></head><body></body></html>".to_string();
        assert_eq!(
            guess_title_from_html(html).await,
            Some("My Website".to_string())
        );
    }

    #[tokio::test]
    async fn test_guess_title_from_html_no_title() {
        let html = "<html><head></head><body></body></html>".to_string();
        assert_eq!(guess_title_from_html(html).await, None);
    }

    #[test]
    fn test_is_pwa_desktop_filename() {
        assert!(is_pwa_desktop_filename("chrome-abc123-Profile_1.desktop"));
        assert!(is_pwa_desktop_filename("chromium-def456-Profile_2.desktop"));
        assert!(!is_pwa_desktop_filename("firefox.desktop"));
        assert!(!is_pwa_desktop_filename("random.desktop"));
    }

    #[test]
    fn test_infer_kind_from_exec() {
        assert_eq!(
            infer_kind_from_exec("chrome --app-id=abc123"),
            super::super::AppKind::ManagedPwa
        );
        assert_eq!(
            infer_kind_from_exec("chrome --app=https://example.com"),
            super::super::AppKind::AppWindow
        );
    }

    #[test]
    fn test_upsert_force_list_policy_adds_new() {
        let result = upsert_force_list_policy(None, "https://example.com", None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v["WebAppInstallForceList"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["url"], "https://example.com");
        assert_eq!(arr[0]["default_launch_container"], "window");
    }

    #[test]
    fn test_upsert_force_list_policy_adds_new_with_app_id() {
        let result =
            upsert_force_list_policy(None, "https://example.com", Some("myappid")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v["WebAppInstallForceList"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["url"], "https://example.com");
        assert_eq!(arr[0]["app_id"], "myappid");
    }

    #[test]
    fn test_upsert_force_list_policy_dedups() {
        let existing = r#"{"WebAppInstallForceList": [{"url": "https://example.com", "default_launch_container": "window"}]}"#;
        let result = upsert_force_list_policy(Some(existing), "https://example.com", None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v["WebAppInstallForceList"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["url"], "https://example.com");
    }

    #[test]
    fn test_upsert_force_list_policy_merges_into_existing() {
        let existing = r#"{"WebAppInstallForceList": [{"url": "https://a.example", "default_launch_container": "window"}]}"#;
        let result = upsert_force_list_policy(Some(existing), "https://b.example", None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v["WebAppInstallForceList"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert!(arr.iter().any(|it| it["url"] == "https://a.example"));
        assert!(arr.iter().any(|it| it["url"] == "https://b.example"));
    }

    #[test]
    fn test_upsert_force_list_policy_updates_container_on_existing() {
        let existing = r#"{"WebAppInstallForceList": [{"url": "https://example.com"}]}"#;
        let result = upsert_force_list_policy(Some(existing), "https://example.com", None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&result).unwrap();
        let arr = v["WebAppInstallForceList"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["default_launch_container"], "window");
    }

    #[test]
    fn test_desktop_file_matches_by_name() {
        let txt = "Name=MyApp\nExec=chrome --app-id=abc123\n";
        let (name_ok, _, _, _, overall) =
            desktop_file_matches(txt, "MyApp", "https://example.com", None);
        assert!(name_ok);
        assert!(overall);
    }

    #[test]
    fn test_desktop_file_matches_by_url_in_name() {
        let txt = "Name=https://example.com\nExec=chrome --app-id=abc123\n";
        let (_, matched_url, _, _, overall) =
            desktop_file_matches(txt, "Test", "https://example.com", None);
        assert!(matched_url);
        assert!(overall);
    }

    #[test]
    fn test_desktop_file_matches_rejects_default_profile() {
        let txt = "Name=MyApp\nExec=chrome --app-id=abc123 --profile-directory=Default\n";
        let (_, _, _, _, overall) = desktop_file_matches(txt, "MyApp", "https://example.com", None);
        assert!(!overall);
    }

    #[test]
    fn test_is_likely_manifest_url_with_json_extension() {
        assert!(is_likely_manifest_url("https://example.com/manifest.json"));
        assert!(is_likely_manifest_url(
            "https://example.com/app.webmanifest"
        ));
        assert!(is_likely_manifest_url("https://example.com/data.json"));
    }

    #[test]
    fn test_is_likely_manifest_url_with_manifest_path() {
        assert!(is_likely_manifest_url("https://example.com/manifest.json"));
        assert!(is_likely_manifest_url(
            "https://example.com/path/manifest.json"
        ));
        assert!(is_likely_manifest_url("https://example.com/api/manifest"));
    }

    #[test]
    fn test_is_likely_manifest_url_not_manifest() {
        assert!(!is_likely_manifest_url("https://example.com/"));
        assert!(!is_likely_manifest_url("https://example.com/page.html"));
        assert!(!is_likely_manifest_url("https://example.com/app"));
    }

    #[test]
    fn test_derive_base_url_from_manifest_with_start_url() {
        // Absolute start_url
        let result = derive_base_url_from_manifest(
            "https://example.com/app/manifest.json",
            Some("https://example.com/app/start"),
        );
        assert_eq!(result, Some("https://example.com/app/start".to_string()));

        // Relative start_url
        let result = derive_base_url_from_manifest(
            "https://example.com/app/manifest.json",
            Some("./start.html"),
        );
        assert_eq!(
            result,
            Some("https://example.com/app/start.html".to_string())
        );

        // Root-relative start_url
        let result =
            derive_base_url_from_manifest("https://example.com/app/manifest.json", Some("/home"));
        assert_eq!(result, Some("https://example.com/home".to_string()));
    }

    #[test]
    fn test_derive_base_url_from_manifest_fallback_to_parent() {
        let result = derive_base_url_from_manifest("https://example.com/app/manifest.json", None);
        assert_eq!(result, Some("https://example.com/app/".to_string()));
    }

    #[test]
    fn test_derive_base_url_from_manifest_at_root() {
        let result = derive_base_url_from_manifest("https://example.com/manifest.json", None);
        assert_eq!(result, Some("https://example.com/".to_string()));
    }

    #[test]
    fn test_is_local_file_path_with_existing_file() {
        // Cargo.toml always exists relative to the project root
        assert!(is_local_file_path("Cargo.toml"));
    }

    #[test]
    fn test_is_local_file_path_with_nonexistent_file() {
        assert!(!is_local_file_path("/nonexistent/path/manifest.json"));
    }

    #[test]
    fn test_is_local_file_path_with_http_url() {
        assert!(!is_local_file_path("https://example.com/manifest.json"));
        assert!(!is_local_file_path("http://example.com/manifest.json"));
    }

    #[test]
    fn test_is_local_file_path_with_relative_path() {
        assert!(is_local_file_path("./Cargo.toml"));
    }
}
