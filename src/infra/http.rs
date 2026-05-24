//! HTTP client operations for the `waman` application.

use std::path::PathBuf;
use std::sync::OnceLock;

use dashmap::DashMap;
use eyre::{Result, WrapErr, eyre};
use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};

use crate::domain::Browser;
use crate::domain::ManifestInfo;
use scraper::{Html, Selector};
use tracing::debug;
use url::Url;

/// Global cache for browser versions to avoid repeated process spawns.
static VERSION_CACHE: OnceLock<DashMap<PathBuf, String>> = OnceLock::new();

/// Get or initialize the version cache.
fn get_version_cache() -> &'static DashMap<PathBuf, String> {
    VERSION_CACHE.get_or_init(DashMap::new)
}

/// Creates an HTTP client with the given user agent.
pub fn http_client(ua: &str) -> Result<Client> {
    let mut headers = HeaderMap::new();
    let hv = HeaderValue::from_str(ua).map_err(|e| eyre!("invalid user-agent header: {e}"))?;
    headers.insert(USER_AGENT, hv);

    reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .wrap_err("failed to build HTTP client")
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
                    .find(|t| t.chars().next().is_some_and(|c| c.is_ascii_digit()))
                    .map(std::string::ToString::to_string)
            })
    })
    .await
    .ok()
    .flatten();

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
    let icons_dir = base.data_dir().join("waman/icons");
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

pub async fn parse_manifest_json(json: String) -> Result<ManifestInfo> {
    tokio::task::spawn_blocking(move || {
        let v: serde_json::Value = serde_json::from_str(&json).wrap_err("parse manifest json")?;

        let name = v
            .get("name")
            .and_then(|x| x.as_str())
            .map(std::string::ToString::to_string);
        let short_name = v
            .get("short_name")
            .and_then(|x| x.as_str())
            .map(std::string::ToString::to_string);
        let start_url = v
            .get("start_url")
            .and_then(|x| x.as_str())
            .map(std::string::ToString::to_string);
        let app_id = v
            .get("id")
            .and_then(|x| x.as_str())
            .map(std::string::ToString::to_string);

        if name.is_none() && short_name.is_none() {
            return Err(eyre!("Manifest missing name/short_name"));
        }

        Ok(ManifestInfo {
            name,
            short_name,
            start_url,
            app_id,
        })
    })
    .await?
}

pub async fn extract_manifest_url(html: String, page_url: String) -> Result<String> {
    tokio::task::spawn_blocking(move || {
        let doc = Html::parse_document(&html);
        let sel = Selector::parse(r#"link[rel="manifest"]"#)
            .map_err(|e| eyre!("invalid manifest selector: {e}"))?;

        let link = doc
            .select(&sel)
            .next()
            .ok_or_else(|| eyre!("No <link rel=\"manifest\">"))?;

        let href = link
            .value()
            .attr("href")
            .ok_or_else(|| eyre!("manifest link missing href"))?;

        let base = Url::parse(&page_url)?;
        Ok(base.join(href)?.to_string())
    })
    .await?
}

pub async fn discover_manifest_from_html(
    client: &Client,
    page_url: &str,
    html: &str,
) -> Result<ManifestInfo> {
    let html_owned = html.to_string();
    let page_url_owned = page_url.to_string();

    let manifest_url = extract_manifest_url(html_owned, page_url_owned).await?;

    let text = client
        .get(&manifest_url)
        .send()
        .await
        .wrap_err("GET manifest")?
        .error_for_status()
        .wrap_err("manifest HTTP status")?
        .text()
        .await
        .wrap_err("manifest read")?;

    parse_manifest_json(text).await
}

pub async fn try_fetch_default_manifest(client: &Client, page_url: &str) -> Result<ManifestInfo> {
    let mut base = Url::parse(page_url)?;
    base.set_path("/manifest.json");
    base.set_query(None);
    let resp = client
        .get(base.as_str())
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;

    parse_manifest_json(resp).await
}

pub async fn try_fetch_manifest_directly(
    client: &Client,
    manifest_url: &str,
) -> Result<ManifestInfo> {
    let resp = client
        .get(manifest_url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;

    parse_manifest_json(resp).await
}

pub async fn try_fetch_site_icon_from_html(
    client: &Client,
    page_url: &str,
    html: &str,
) -> Result<PathBuf> {
    use directories::BaseDirs;
    use tokio::fs;

    let doc = Html::parse_document(html);
    let sel =
        Selector::parse(r#"link[rel~="icon"]"#).map_err(|e| eyre!("invalid icon selector: {e}"))?;
    let base = Url::parse(page_url)?;
    let href = if let Some(el) = doc.select(&sel).next() {
        el.value()
            .attr("href")
            .map(std::string::ToString::to_string)
    } else {
        None
    };
    let Some(href) = href else {
        return Err(eyre!("No icon link"));
    };
    let icon_url = base.join(&href)?;
    debug!("Fetching site icon: {}", icon_url);
    let bytes = client
        .get(icon_url.as_str())
        .send()
        .await
        .wrap_err("GET icon")?
        .error_for_status()
        .wrap_err("icon HTTP status")?
        .bytes()
        .await
        .wrap_err("icon body")?;
    let base = BaseDirs::new().ok_or_else(|| eyre!("No base dirs"))?;
    let icons_dir = base.data_dir().join("waman").join("icons");
    fs::create_dir_all(&icons_dir).await?;
    let name = icon_url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or("icon.png");
    let path = icons_dir.join(name);
    fs::write(&path, &bytes).await?;
    debug!("Saved icon to: {}", path.display());
    Ok(path)
}
