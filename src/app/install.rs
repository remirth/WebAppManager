//! Install use case - orchestrates web app installation.

use eyre::{Result, eyre};
use inquire::Text;
use reqwest::Client;
use tracing::debug;

use crate::domain::{
    guess_title_from_html, normalize_url, sanitize_name, AppEntry, Browser, ManifestInfo,
};
use crate::infra::{
    fetch_page_html, make_user_agent, http_client, save_entry,
};

/// Context for installation operations.
pub struct InstallContext<'a> {
    pub browser: &'a Browser,
    pub client: &'a Client,
    pub app_name: &'a str,
    pub url: &'a str,
    pub html: &'a str,
    pub manifest: Option<&'a ManifestInfo>,
    pub has_manifest: bool,
    pub timeout_secs: u64,
}

/// Collects initial inputs for installation.
pub fn collect_install_inputs(url_opt: Option<String>) -> Result<(String, String)> {
    let url_input = match url_opt {
        Some(u) => u,
        None => Text::new("Enter URL to install:").prompt()?,
    };
    let url = normalize_url(&url_input);
    debug!("Install requested for URL: {}", url);
    Ok((url_input, url))
}

/// Resolves the app name from manifest, override, or HTML.
pub async fn resolve_app_name(
    manifest: Option<&ManifestInfo>,
    app_name_override: Option<&str>,
    html: &str,
    url: &str,
    name_opt: Option<String>,
) -> Result<String> {
    let suggested = if let Some(name) = app_name_override {
        name.to_string()
    } else if let Some(m) = manifest {
        // Try name/short_name first, then extract from HTML
        if let Some(name) = m.name.clone().or_else(|| m.short_name.clone()) {
            name
        } else {
            guess_title_from_html(html.to_string()).await
                .unwrap_or_else(|| url.to_string())
        }
    } else {
        guess_title_from_html(html.to_string()).await
            .unwrap_or_else(|| url.to_string())
    };

    let app_name = if let Some(n) = name_opt {
        n
    } else {
        Text::new("App name:")
            .with_initial_value(&suggested)
            .prompt()?
    };
    Ok(sanitize_name(&app_name))
}

/// Fetches HTML for install, with error handling.
pub async fn fetch_install_html(client: &Client, url: &str) -> String {
    match fetch_page_html(client, url).await {
        Ok(t) => t,
        Err(e) => {
            eprintln!("\n⚠️  Warning: Could not automatically fetch page content.");
            eprintln!("   This may be due to authentication requirements or bot protection.");
            debug!("   Error details: {}", e);
            String::new()
        }
    }
}
