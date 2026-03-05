//! HTTP client operations for the `web_app_opener` application.

use std::path::PathBuf;
use std::sync::OnceLock;

use dashmap::DashMap;
use eyre::{Result, WrapErr};
use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};

use crate::domain::Browser;
use tracing::debug;

/// Global cache for browser versions to avoid repeated process spawns.
static VERSION_CACHE: OnceLock<DashMap<PathBuf, String>> = OnceLock::new();

/// Get or initialize the version cache.
fn get_version_cache() -> &'static DashMap<PathBuf, String> {
    VERSION_CACHE.get_or_init(DashMap::new)
}

/// Creates an HTTP client with the given user agent.
pub fn http_client(ua: &str) -> Client {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_str(ua).expect("user-agent"));

    reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .expect("client")
}

/// Creates a user agent string for the given browser.
/// Now async to avoid blocking the runtime during process execution.
/// Uses caching to avoid repeated version lookups.
pub async fn make_user_agent(browser: &Browser) -> String {
    let exe = browser.exe.clone();
    let cache = get_version_cache();
    
    // Check cache first
    if let Some(cached) = cache.get(&exe) {
        let cached_version = cached.value().clone();
        drop(cached);
        debug!("Using cached browser version for {}", browser.name);
        return format!(
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{cached_version} Safari/537.36"
        );
    }
    
    // Clone exe for caching later
    let exe_for_cache = exe.clone();
    
    // Spawn the process execution in a blocking thread
    let version_result = tokio::task::spawn_blocking(move || {
        let output = std::process::Command::new(&exe)
            .arg("--version")
            .output()
            .ok();
        
        output
            .as_ref()
            .and_then(|o| {
                if o.status.success() {
                    Some(String::from_utf8_lossy(&o.stdout).to_string())
                } else {
                    None
                }
            })
            .and_then(|s| {
                s.split_whitespace()
                    .find(|t| {
                        t.chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_digit())
                    })
                    .map(std::string::ToString::to_string)
            })
    }).await.ok().flatten();
    
    let ver = version_result.unwrap_or_else(|| "121.0.0.0".to_string());
    
    // Cache the version for future use
    cache.insert(exe_for_cache, ver.clone());
    debug!("Cached browser version for {}", browser.name);
    
    // Build a Chromium UA
    format!(
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{ver} Safari/537.36"
    )
}

/// Fetches the HTML content of a page.
pub async fn fetch_page_html(client: &Client, url: &str) -> Result<String> {
    // Accept-Language from environment
    let al = std::env::var("LC_ALL")
        .ok()
        .or_else(|| std::env::var("LANG").ok())
        .and_then(|l| {
            let lang = l.split('.').next().unwrap_or("");
            if lang.is_empty() {
                None
            } else {
                let parts: Vec<_> = lang.split('_').collect();
                let tag = if parts.len() == 2 {
                    format!("{}-{}", parts[0], parts[1])
                } else {
                    parts[0].to_string()
                };
                Some(format!("{tag},en;q=0.9"))
            }
        })
        .unwrap_or_else(|| "en-US,en;q=0.9".to_string());

    // Build request with more browser-like headers
    let req = client
        .get(url)
        .header(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
        )
        .header("Upgrade-Insecure-Requests", "1")
        .header("Accept-Language", al)
        .header("Referer", url);

    let resp = req.send().await.wrap_err("GET page")?;
    let status = resp.status();
    if !status.is_success() {
        // Log error details at debug level
        let body = resp.text().await.unwrap_or_default();
        let preview = if body.len() > 2048 {
            format!("{}…", &body[..2048])
        } else {
            body
        };
        debug!(
            "fetch_page_html non-success status {} for url {}\nBody preview: {}",
            status,
            url,
            preview
        );
        return Err(eyre::eyre!("HTTP {} for {}", status, url));
    }

    resp.text().await.wrap_err("read body")
}

/// Downloads an icon and validates it's a PNG.
pub async fn download_icon_png(client: &Client, icon_url: &str) -> Result<std::path::PathBuf> {
    use directories::BaseDirs;
    use tokio::fs;

    tracing::debug!("Downloading icon: {}", icon_url);

    let resp = client.get(icon_url).send().await?;
    let bytes = resp.bytes().await?;

    // Validate PNG magic bytes
    if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err(eyre::eyre!("Downloaded file is not a valid PNG"));
    }

    let base = BaseDirs::new().ok_or_else(|| eyre::eyre!("No base dirs"))?;
    let icons_dir = base.data_dir().join("wao/icons");
    fs::create_dir_all(&icons_dir).await?;

    // Generate filename from URL
    let filename = icon_url
        .split('/')
        .next_back()
        .unwrap_or("icon.png")
        .to_string();
    let icon_path = icons_dir.join(filename);

    fs::write(&icon_path, &bytes).await?;
    tracing::debug!("Saved icon to: {}", icon_path.display());

    Ok(icon_path)
}
