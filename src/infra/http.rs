//! HTTP client operations for the web_app_opener application.

use eyre::{Result, WrapErr};
use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};
use std::sync::atomic::Ordering;

use crate::domain::Browser;
use crate::domain::ManifestInfo;
use crate::TRACE_FETCH;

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
pub fn make_user_agent(browser: &Browser) -> String {
    // Try to extract version from '<name> <version>' output
    let output = std::process::Command::new(&browser.exe)
        .arg("--version")
        .output()
        .ok();
    let ver = output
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
                        .map(|c| c.is_ascii_digit())
                        .unwrap_or(false)
                })
                .map(|t| t.to_string())
        })
        .unwrap_or_else(|| "121.0.0.0".to_string());
    // Build a Chromium UA
    format!(
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{} Safari/537.36",
        ver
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
                Some(format!("{},en;q=0.9", tag))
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
        if TRACE_FETCH.load(Ordering::Relaxed) {
            // Attempt to read body for debugging
            let body = resp.text().await.unwrap_or_default();
            let preview = if body.len() > 2048 {
                format!("{}…", &body[..2048])
            } else {
                body
            };
            eprintln!(
                "fetch_page_html non-success status {} for url {}\nBody preview: {}",
                status,
                url,
                preview
            );
        }
        return Err(eyre::eyre!("HTTP {} for {}", status, url));
    }

    resp.text().await.wrap_err("read body")
}

/// Fetches icon URL from dashboardicons.com.
pub async fn fetch_dashboard_icon(client: &Client, app_name: &str) -> Result<String> {
    use scraper::{Html, Selector};

    // Search for icon
    let search_url = format!(
        "https://dashboardicons.com/icons?q={}",
        app_name.replace(' ', "+")
    );
    crate::vprintln!("Searching dashboardicons.com: {}", search_url);

    let search_html = client.get(&search_url).send().await?.text().await?;

    // Parse first result link
    let doc = Html::parse_document(&search_html);
    let selector = Selector::parse(".icon-grid a").map_err(|_| eyre::eyre!("Invalid selector"))?;

    let first_result = doc
        .select(&selector)
        .next()
        .and_then(|el| el.value().attr("href"))
        .ok_or_else(|| eyre::eyre!("No icons found on dashboardicons.com"))?;

    // Fetch icon page
    let icon_page_url = format!("https://dashboardicons.com{}", first_result);
    crate::vprintln!("Fetching icon page: {}", icon_page_url);

    let icon_page_html = client.get(&icon_page_url).send().await?.text().await?;

    // Extract PNG image URL
    let doc = Html::parse_document(&icon_page_html);
    let selector = Selector::parse("img[src*='.png']").map_err(|_| eyre::eyre!("Invalid selector"))?;

    let png_url = doc
        .select(&selector)
        .next()
        .and_then(|el| el.value().attr("src"))
        .ok_or_else(|| eyre::eyre!("No PNG icon found"))?;

    // Convert to absolute URL if needed
    if png_url.starts_with("http") {
        Ok(png_url.to_string())
    } else {
        Ok(format!("https://dashboardicons.com{}", png_url))
    }
}

/// Downloads an icon and validates it's a PNG.
pub async fn download_icon_png(client: &Client, icon_url: &str) -> Result<std::path::PathBuf> {
    use directories::BaseDirs;
    use tokio::fs;

    crate::vprintln!("Downloading icon: {}", icon_url);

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
        .last()
        .unwrap_or("icon.png")
        .to_string();
    let icon_path = icons_dir.join(filename);

    fs::write(&icon_path, &bytes).await?;
    crate::vprintln!("Saved icon to: {}", icon_path.display());

    Ok(icon_path)
}
