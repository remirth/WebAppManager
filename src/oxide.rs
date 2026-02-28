use chromiumoxide::Page;
use chromiumoxide::browser::{Browser, BrowserConfig};
use eyre::{Result, eyre};
use futures::StreamExt;
use std::path::PathBuf;
use std::time::Duration;

const CHROME_FLAGS: &[&str] = &[
    "--disable-gpu",
    "--disable-dev-shm-usage",
    "--no-sandbox",
    "--disable-blink-features=AutomationControlled",
    "--no-first-run",
    "--no-default-browser-check",
];

pub async fn launch_browser(
    exe: PathBuf,
    extra_args: &[String],
    headless: bool,
) -> Result<(Browser, tokio::task::JoinHandle<()>)> {
    let mut builder = BrowserConfig::builder().chrome_executable(exe);
    if !headless {
        builder = builder.with_head();
    }
    for flag in CHROME_FLAGS {
        builder = builder.arg(*flag);
    }
    for arg in extra_args {
        builder = builder.arg(arg);
    }
    let config = builder.build().map_err(|e| eyre!("{}", e))?;
    let (browser, mut handler) = Browser::launch(config).await?;
    let handle = tokio::spawn(async move {
        while let Some(event) = handler.next().await {
            if event.is_err() {
                break;
            }
        }
    });
    Ok((browser, handle))
}

pub async fn co_fetch_html(url: &str, exe: PathBuf, extra_args: &[String]) -> Result<String> {
    let (mut browser, handle) = launch_browser(exe, extra_args, true).await?;
    let page = browser.new_page(url).await?;
    page.wait_for_navigation().await?;
    let html = page.content().await?;
    browser.close().await?;
    handle.abort();
    Ok(html)
}

pub async fn co_find_manifest_href(
    url: &str,
    exe: PathBuf,
    extra_args: &[String],
    timeout_secs: u64,
) -> Result<(String, String)> {
    let (mut browser, handle) = launch_browser(exe, extra_args, true).await?;
    let page = browser.new_page(url).await?;
    page.wait_for_navigation().await?;

    let expr = r#"(() => { const l = document.querySelector("link[rel='manifest']"); return l ? l.getAttribute('href') : ""; })()"#;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
    let mut href = String::new();

    while tokio::time::Instant::now() < deadline {
        if let Ok(result) = page.evaluate_expression(expr).await
            && let Some(val) = result.value()
            && let Some(s) = val.as_str()
            && !s.is_empty()
        {
            href = s.to_string();
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    if href.is_empty() {
        browser.close().await?;
        handle.abort();
        return Err(eyre!("manifest href not found"));
    }

    let final_url_result = page.evaluate_expression("location.href").await?;
    let final_url = final_url_result
        .value()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| url.to_string());

    browser.close().await?;
    handle.abort();
    Ok((final_url, href))
}

pub async fn co_fetch_manifest_json(
    manifest_url: &str,
    exe: PathBuf,
    extra_args: &[String],
) -> Result<String> {
    let (mut browser, handle) = launch_browser(exe, extra_args, true).await?;
    let page = browser.new_page(manifest_url).await?;
    page.wait_for_navigation().await?;
    let body = page.evaluate_expression("document.body.innerText").await?;
    let json = body
        .value()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .ok_or_else(|| eyre!("no body text"))?;
    browser.close().await?;
    handle.abort();
    Ok(json)
}

pub async fn co_interactive_find_manifest(
    url: &str,
    exe: PathBuf,
    timeout_secs: u64,
) -> Result<(String, String)> {
    let extra = vec![
        format!("--app={}", url),
        "--remote-debugging-port=9222".to_string(),
        "--remote-debugging-address=127.0.0.1".to_string(),
    ];
    let (mut browser, handle) = launch_browser(exe, &extra, false).await?;
    let page: Page = browser.new_page(url).await?;
    page.wait_for_navigation().await?;

    let expr = r#"(() => { const l = document.querySelector("link[rel='manifest']"); return l ? l.getAttribute('href') : ""; })()"#;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
    let mut href = String::new();

    while tokio::time::Instant::now() < deadline {
        if let Ok(result) = page.evaluate_expression(expr).await
            && let Some(val) = result.value()
            && let Some(s) = val.as_str()
            && !s.is_empty()
        {
            href = s.to_string();
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    let final_url_result = page.evaluate_expression("location.href").await?;
    let final_url = final_url_result
        .value()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| url.to_string());

    browser.close().await?;
    handle.abort();

    if href.is_empty() {
        return Err(eyre!("manifest href not found in interactive mode"));
    }
    Ok((final_url, href))
}
