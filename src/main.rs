use clap::{Parser, Subcommand};
use directories::{BaseDirs, ProjectDirs};
use eyre::{Result, WrapErr, eyre};
use indicatif::{ProgressBar, ProgressStyle};
use inquire::{Confirm, Select, Text};
use regex::Regex;
use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;
use std::time::{Duration, Instant};
use tokio::fs;
use tokio::process::{Child, Command};
use url::Url;

// Return all application directories to search for .desktop files
fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    // XDG_DATA_HOME
    if let Ok(xdg_home) = std::env::var("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(xdg_home).join("applications"));
    } else if let Some(base) = BaseDirs::new() {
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
    if let Some(base) = BaseDirs::new() {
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

#[derive(Parser, Debug)]
#[command(name = "WebAppOpener")]
#[command(about = "Install and launch web apps (PWAs) on Linux")]
struct Cli {
    /// Enable verbose output (overrides automatic dev-mode verbosity)
    #[arg(short, long, global = true)]
    verbose: bool,

    /// Trace HTTP fetches (dump response body on errors)
    #[arg(long, global = true)]
    trace_fetch: bool,

    /// Trace DevTools protocol (dump CDP HTTP/WS traffic)
    #[arg(long, global = true)]
    trace_devtools: bool,

    #[command(subcommand)]
    command: Commands,
}

pub static VERBOSE: AtomicBool = AtomicBool::new(false);
static TRACE_FETCH: AtomicBool = AtomicBool::new(false);
static TRACE_DEVTOOLS: AtomicBool = AtomicBool::new(false);

#[macro_export]
macro_rules! vprintln {
    ($($t:tt)*) => {
        if $crate::VERBOSE.load(Ordering::Relaxed) {
            eprintln!($($t)*);
        }
    }
}

#[derive(Subcommand, Debug)]
enum Commands {
    Install {
        url: Option<String>,
        #[arg(long, value_name = "SECONDS", default_value_t = 45)]
        timeout: u64,
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
    },
    Launch {
        name: Option<String>,
    },
    List,
    Remove {
        name: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AppEntry {
    name: String,
    url: String,
    exec: String,
    desktop_file: Option<PathBuf>,
    browser: String,
    kind: AppKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AppKind {
    ManagedPwa,
    AppWindow,
}

#[derive(Debug, Clone)]
struct Browser {
    name: String,
    exe: PathBuf,
    policy_dir: Option<PathBuf>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Registry {
    apps: BTreeMap<String, AppEntry>, // key: lowercased name
}

#[tokio::main]
async fn main() -> Result<()> {
    color_eyre::install().ok(); // no-op if unavailable
    let cli = Cli::parse();
    // Auto-enable verbose when built in debug or when WAO_DEV/WAO_VERBOSE env is set
    let env_verbose = std::env::var("WAO_VERBOSE")
        .ok()
        .map(|v| {
            let vl = v.to_ascii_lowercase();
            vl == "1" || vl == "true" || vl == "yes"
        })
        .unwrap_or(false);
    let env_dev = std::env::var("WAO_DEV")
        .ok()
        .map(|v| {
            let vl = v.to_ascii_lowercase();
            vl == "1" || vl == "true" || vl == "yes"
        })
        .unwrap_or(false);
    let dev_build = cfg!(debug_assertions);
    VERBOSE.store(
        cli.verbose || env_verbose || env_dev || dev_build,
        Ordering::Relaxed,
    );
    TRACE_FETCH.store(cli.trace_fetch, Ordering::Relaxed);
    TRACE_DEVTOOLS.store(cli.trace_devtools, Ordering::Relaxed);
    if VERBOSE.load(Ordering::Relaxed) {
        eprintln!(
            "[wao] Verbose mode enabled (dev_build={}, env_dev={}, env_verbose={}, cli={})",
            dev_build, env_dev, env_verbose, cli.verbose
        );
    }
    match cli.command {
        Commands::Install { url, timeout, name } => install_flow(url, timeout, name).await?,
        Commands::Launch { name } => launch_flow(name).await?,
        Commands::List => list_flow().await?,
        Commands::Remove { name } => remove_flow(name).await?,
    }
    Ok(())
}

async fn install_flow(
    url_opt: Option<String>,
    timeout_secs: u64,
    name_opt: Option<String>,
) -> Result<()> {
    let url = match url_opt {
        Some(u) => u,
        None => Text::new("Enter URL to install:").prompt()?,
    };
    let url = normalize_url(&url)?;
    vprintln!("Install requested for URL: {}", url);

    // Detect browser first to build UA
    let browser =
        detect_browser()?.ok_or_else(|| eyre!("No supported Chromium-based browser found"))?;
    eprintln!(
        "Using browser: {} ({})",
        browser.name,
        browser.exe.display()
    );
    vprintln!("Policy dir: {:?}", browser.policy_dir);

    let ua = make_user_agent(&browser);
    vprintln!("UA: {}", ua);
    let client = http_client(&ua);
    let html = match fetch_page_html(&client, &url).await {
        Ok(t) => t,
        Err(e) => {
            eprintln!("\n⚠️  Warning: Could not automatically fetch page content.");
            eprintln!("   This may be due to authentication requirements or bot protection.");
            vprintln!("   Error details: {}", e);
            String::new() // Empty HTML - will prompt user for manual input
        }
    };

    // Check manifest using cached HTML
    let mut manifest = discover_manifest_from_html(&client, &url, &html).await.ok();
    // Check default /manifest.json first (fast-path)
    if manifest.is_none()
        && let Ok(mi) = try_fetch_default_manifest(&client, &url).await
    {
        manifest = Some(mi);
    }

    let mut has_manifest = manifest.is_some();
    vprintln!("Manifest detected: {}", has_manifest);

    // If no manifest found and HTML is empty, prompt user for manual input FIRST
    let mut app_name_override = None;
    if manifest.is_none() && html.is_empty() {
        eprintln!("\nNo manifest found automatically.");

        // Ask for manifest URL directly
        let manifest_url = Text::new("Manifest URL (press Enter to skip):")
            .with_initial_value(&format!("{}/manifest.json", url.trim_end_matches('/')))
            .prompt()?;

        if !manifest_url.is_empty() {
            // Try to fetch manifest with reqwest
            match try_fetch_manifest_directly(&client, &manifest_url).await {
                Ok(m) => {
                    manifest = Some(m);
                    has_manifest = true;
                    eprintln!("Manifest fetched successfully!");
                    // Use manifest name as default but still ask user
                    if let Some(ref m) = manifest
                        && let Some(ref name) = m.name
                    {
                        app_name_override = Some(name.clone());
                    }
                }
                Err(e) => {
                    eprintln!("Could not fetch manifest: {}", e);
                    eprintln!(
                        "Manifest may require authentication. Proceeding with manual installation...\n"
                    );

                    // Need to get app name first for manual install
                    let manual_name = if let Some(n) = name_opt.clone() {
                        n
                    } else {
                        Text::new("App name:").with_initial_value(&url).prompt()?
                    };

                    // Launch manual install flow
                    match manual_install_flow(&browser, &url, &manual_name).await? {
                        Some(entry) => {
                            save_entry(entry).await?;
                            eprintln!("Done.");
                            return Ok(());
                        }
                        None => {
                            // No desktop file found, show options
                            match prompt_manual_install_options(
                                &browser,
                                &url,
                                &manual_name,
                                &client,
                            )
                            .await?
                            {
                                Some(entry) => {
                                    save_entry(entry).await?;
                                    eprintln!("Done.");
                                    return Ok(());
                                }
                                None => return Ok(()),
                            }
                        }
                    }
                }
            }
        } else {
            // User skipped manifest URL - will create --app link below
            eprintln!(
                "Skipping manifest. Will create desktop shortcut with provided information..."
            );
        }
    }

    // Derive app name
    let suggested = if let Some(ref name) = app_name_override {
        name.clone()
    } else if let Some(ref m) = manifest {
        m.name
            .clone()
            .or_else(|| m.short_name.clone())
            .unwrap_or_else(|| guess_title_from_html(&html).unwrap_or_else(|| url.clone()))
    } else {
        guess_title_from_html(&html).unwrap_or_else(|| url.clone())
    };
    let app_name = if let Some(n) = name_opt {
        n
    } else {
        Text::new("App name:")
            .with_initial_value(&suggested)
            .prompt()?
    };
    vprintln!("Resolved app name: {}", app_name);

    // If user skipped manifest URL earlier, create --app link now
    if manifest.is_none() && html.is_empty() && app_name_override.is_none() {
        eprintln!("\nCreating desktop shortcut with provided information...\n");

        // Try to fetch icon from dashboardicons.com in the background
        let suggested_icon = fetch_dashboard_icon(&client, &app_name).await.ok();

        let icon_url = Text::new("Icon URL (optional, press Enter to skip):")
            .with_initial_value(&suggested_icon.unwrap_or_default())
            .prompt()?;

        // Download icon if provided (PNG only)
        let icon_path = if !icon_url.is_empty() {
            download_icon_png(&client, &icon_url).await.ok()
        } else {
            None
        };

        // Create --app desktop entry
        let entry = create_user_desktop_app_with_icon(&browser, &app_name, &url, icon_path).await?;

        save_entry(entry).await?;
        eprintln!("Created desktop shortcut for '{}'.", app_name);
        return Ok(());
    }

    // Pre-flight: if a matching desktop entry already exists, offer to reuse instead of reinstalling
    if let Some(existing) = scan_existing_desktop(&app_name, &url).await {
        eprintln!(
            "An existing desktop entry for '{}' was found: {}",
            app_name,
            existing.display()
        );
        if !Confirm::new("Reinstall it anyway?")
            .with_default(false)
            .prompt()?
        {
            let exec = extract_exec_from_desktop(&existing).await?;
            let kind = infer_kind_from_exec(&exec);
            let entry = AppEntry {
                name: app_name.to_string(),
                url: url.to_string(),
                exec,
                desktop_file: Some(existing),
                browser: browser.name.clone(),
                kind,
            };
            save_entry(entry).await?;
            eprintln!("Reused existing installation.");
            eprintln!("Done.");
            return Ok(());
        }
    }

    if has_manifest && browser.policy_dir.is_some() {
        // We prefer managed policy path when manifest and policy dir present
        // Use start_url from manifest if available, otherwise fall back to base URL
        let install_url = if let Some(ref m) = manifest {
            if let Some(ref start_url) = m.start_url {
                // Resolve start_url against the base URL
                match Url::parse(&url) {
                    Ok(base) => match base.join(start_url) {
                        Ok(resolved) => {
                            vprintln!("Using manifest start_url: {}", resolved);
                            resolved.to_string()
                        }
                        Err(_) => {
                            vprintln!("Failed to resolve start_url, using base URL");
                            url.clone()
                        }
                    },
                    Err(_) => url.clone(),
                }
            } else {
                url.clone()
            }
        } else {
            url.clone()
        };

        if can_write_policy(&browser).await {
            eprintln!(
                "Valid manifest found. Installing via managed policy (WebAppInstallForceList)."
            );
            vprintln!(
                "Proceeding with managed install and waiting up to {}s",
                timeout_secs
            );
            // Check duplicates in the managed policies directory before writing
            if let Some(dir) = &browser.policy_dir {
                let dups = find_policy_duplicates(dir, &install_url).await?;
                if !dups.is_empty() {
                    eprintln!("Found existing policy entries for this URL in:");
                    for (p, count) in &dups {
                        eprintln!(
                            " - {} ({} match{})",
                            p.display(),
                            count,
                            if *count == 1 { "" } else { "es" }
                        );
                    }
                    if !Confirm::new("Proceed with reinstall via managed policy?")
                        .with_default(true)
                        .prompt()?
                    {
                        return Ok(());
                    }
                }
            }
            let child = managed_install(
                &browser,
                &app_name,
                &install_url,
                manifest.as_ref().and_then(|m| m.app_id.as_deref()),
            )
            .await?;
            // Use manifest-provided name to match created desktop file, if available
            let managed_name = manifest
                .as_ref()
                .and_then(|m| m.name.clone().or(m.short_name.clone()))
                .unwrap_or_else(|| app_name.clone());
            if managed_name != app_name {
                eprintln!(
                    "Managed install uses manifest name '{}'; overriding provided name '{}'.",
                    managed_name, app_name
                );
            }
            let entry = finalize_after_install(
                &browser,
                &managed_name,
                &install_url,
                AppKind::ManagedPwa,
                None,
                Duration::from_secs(timeout_secs),
                Some(child),
                manifest.as_ref().and_then(|m| m.app_id.as_deref()),
            )
            .await?;
            save_entry(entry).await?;
        } else {
            // Verify that we truly cannot write the policy dir and ask for elevation
            let Some(dir) = browser.policy_dir.as_ref() else {
                unreachable!(
                    "policy_dir should be Some when has_manifest && policy_dir.is_some() was true"
                );
            };
            eprintln!(
                "Managed install requires root write access to {}",
                dir.display()
            );
            vprintln!("Policy dir not writable: {}", dir.display());
            let consent = Confirm::new("Elevate privileges now to proceed with managed install?")
                .with_default(true)
                .prompt()?;
            if consent {
                // Re-exec self with sudo/pkexec, passing computed name and timeout
                reexec_as_root(&url, &app_name, timeout_secs).await?;
                return Ok(());
            } else {
                // Offer a fallback to per-user --app installation or exit
                let choice = Select::new(
                    "Managed install not possible without root. What would you like to do?",
                    vec![
                        "Install per-user app window instead (recommended)",
                        "Exit without installing",
                    ],
                )
                .prompt()?;

                if choice.starts_with("Install per-user") {
                    eprintln!("Falling back to per-user --app desktop entry (no root required).");
                    vprintln!("Creating per-user desktop entry");
                    let entry = create_user_desktop_app_with_cached_html(
                        &browser, &client, &app_name, &url, &html,
                    )
                    .await?;
                    save_entry(entry).await?;
                } else {
                    return Err(eyre!(
                        "Managed install requested but root access not granted; user chose to exit."
                    ));
                }
            }
        }
    } else {
        if has_manifest {
            eprintln!(
                "Manifest found, but cannot write managed policy (no root or no policy dir). Falling back to per-user --app desktop entry."
            );
        } else {
            eprintln!("No manifest found. Creating per-user --app desktop entry.");
        }
        vprintln!("Creating per-user desktop entry");
        let entry =
            create_user_desktop_app_with_cached_html(&browser, &client, &app_name, &url, &html)
                .await?;
        save_entry(entry).await?;
    }

    eprintln!("Done.");
    Ok(())
}

async fn launch_flow(name_opt: Option<String>) -> Result<()> {
    let reg_path = registry_path()?;
    if !reg_path.exists() {
        return Err(eyre!("No registry at {}", reg_path.display()));
    }
    let data = fs::read_to_string(&reg_path).await?;
    let reg: Registry = serde_json::from_str(&data)?;

    let name = match name_opt {
        Some(n) => n,
        None => {
            if reg.apps.is_empty() {
                return Err(eyre!("No apps installed."));
            }
            let options = reg
                .apps
                .values()
                .map(|a| a.name.clone())
                .collect::<Vec<_>>();
            Select::new("Select app to launch:", options).prompt()?
        }
    };

    let key = name.to_lowercase();
    let Some(app) = reg.apps.get(&key) else {
        return Err(eyre!("App not found: {}", name));
    };

    eprintln!("Launching {}", app.name);
    vprintln!("Exec command: {}", app.exec);
    let parts = shlex_split(&app.exec)?;
    let exe = parts
        .first()
        .ok_or_else(|| eyre!("Malformed exec command"))?
        .to_string();
    let args = parts.iter().skip(1).cloned().collect::<Vec<_>>();

    let status = Command::new(exe).args(args).spawn()?.wait().await?;
    if !status.success() {
        return Err(eyre!("Launch failed with status {}", status));
    }
    Ok(())
}

async fn list_flow() -> Result<()> {
    let reg_path = registry_path()?;
    if !reg_path.exists() {
        println!("No apps installed.");
        return Ok(());
    }
    let data = fs::read_to_string(&reg_path).await?;
    let reg: Registry = serde_json::from_str(&data)?;
    for app in reg.apps.values() {
        println!(
            "{}  [{}]  -> {}",
            app.name,
            match app.kind {
                AppKind::ManagedPwa => "managed-pwa",
                AppKind::AppWindow => "--app",
            },
            app.exec
        );
    }
    Ok(())
}

async fn remove_flow(name_opt: Option<String>) -> Result<()> {
    let reg_path = registry_path()?;
    if !reg_path.exists() {
        return Err(eyre!("Registry not found"));
    }
    let mut reg: Registry = serde_json::from_str(&fs::read_to_string(&reg_path).await?)?;

    let name = match name_opt {
        Some(n) => n,
        None => {
            if reg.apps.is_empty() {
                return Err(eyre!("No apps installed."));
            }
            let options = reg
                .apps
                .values()
                .map(|a| a.name.clone())
                .collect::<Vec<_>>();
            Select::new("Select app to remove:", options).prompt()?
        }
    };

    let key = name.to_lowercase();
    let Some(entry) = reg.apps.remove(&key) else {
        return Err(eyre!("App not found"));
    };

    if let Some(df) = entry.desktop_file {
        vprintln!("Removing desktop file: {}", df.display());
        let _ = fs::remove_file(df).await?;
    }
    // If this was a managed PWA, also remove the URL from managed policy
    if matches!(entry.kind, AppKind::ManagedPwa) {
        if let Some(dir) = policy_dir_for_browser_name(&entry.browser) {
            match remove_policy_url(&dir, &entry.url).await {
                Ok(changed) => {
                    if changed > 0 {
                        eprintln!(
                            "Removed policy entry for URL ({} file{} updated)",
                            changed,
                            if changed == 1 { "" } else { "s" }
                        );
                    } else {
                        vprintln!(
                            "No matching policy entries found to remove in {}",
                            dir.display()
                        );
                    }
                }
                Err(e) => {
                    eprintln!("Warning: failed to update managed policy: {}", e);
                }
            }
        } else {
            vprintln!("No known policy dir for browser: {}", entry.browser);
        }
    }
    fs::write(&reg_path, serde_json::to_vec_pretty(&reg)?).await?;
    println!("Removed {}", entry.name);
    Ok(())
}

fn normalize_url(input: &str) -> Result<String> {
    if input.starts_with("http://") || input.starts_with("https://") {
        Ok(input.to_string())
    } else {
        Ok(format!("https://{}", input))
    }
}

fn http_client(ua: &str) -> Client {
    let mut headers = HeaderMap::new();
    headers.insert(
        USER_AGENT,
        HeaderValue::from_str(ua).unwrap_or_else(|_| HeaderValue::from_static(
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/121.0.0.0 Safari/537.36"
        )),
    );
    Client::builder()
        .cookie_store(true)
        .default_headers(headers)
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .expect("client")
}

fn make_user_agent(browser: &Browser) -> String {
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

async fn fetch_page_html(client: &Client, url: &str) -> Result<String> {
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
            eprintln!("[trace-fetch] Status: {}", status);
            eprintln!("[trace-fetch] Body preview:\n{}", preview);
        }
        return Err(eyre!("HTTP status: {}", status));
    }
    let text = resp.text().await.wrap_err("read body")?;
    Ok(text)
}

#[derive(Debug, Clone, Default)]
struct ManifestInfo {
    name: Option<String>,
    short_name: Option<String>,
    start_url: Option<String>,
    app_id: Option<String>,
}

async fn discover_manifest_from_html(
    client: &Client,
    page_url: &str,
    html: &str,
) -> Result<ManifestInfo> {
    let doc = Html::parse_document(html);
    let sel = Selector::parse(r#"link[rel="manifest"]"#).unwrap();
    let Some(link) = doc.select(&sel).next() else {
        return Err(eyre!("No <link rel=\"manifest\">"));
    };
    let href = link
        .value()
        .attr("href")
        .ok_or_else(|| eyre!("manifest link missing href"))?;
    let base = Url::parse(page_url)?;
    let manifest_url = base.join(href)?;
    let text = client
        .get(manifest_url.as_str())
        .send()
        .await
        .wrap_err("GET manifest")?
        .error_for_status()
        .wrap_err("manifest HTTP status")?
        .text()
        .await
        .wrap_err("manifest read")?;
    let v: serde_json::Value = serde_json::from_str(&text).wrap_err("parse manifest json")?;
    let name = v
        .get("name")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let short_name = v
        .get("short_name")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let start_url = v
        .get("start_url")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let app_id = v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string());

    if name.is_none() && short_name.is_none() {
        return Err(eyre!("Manifest missing name/short_name"));
    }

    Ok(ManifestInfo {
        name,
        short_name,
        start_url,
        app_id,
    })
}

// Attempt to fetch /manifest.json directly at site root
async fn try_fetch_default_manifest(client: &Client, page_url: &str) -> Result<ManifestInfo> {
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
    let v: serde_json::Value = serde_json::from_str(&resp)?;
    let name = v
        .get("name")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let short_name = v
        .get("short_name")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let start_url = v
        .get("start_url")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let app_id = v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string());
    Ok(ManifestInfo {
        name,
        short_name,
        start_url,
        app_id,
    })
}

// Fetch manifest directly from a given URL
async fn try_fetch_manifest_directly(client: &Client, manifest_url: &str) -> Result<ManifestInfo> {
    let resp = client
        .get(manifest_url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let v: serde_json::Value = serde_json::from_str(&resp)?;
    let name = v
        .get("name")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let short_name = v
        .get("short_name")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let start_url = v
        .get("start_url")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    let app_id = v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string());

    if name.is_none() && short_name.is_none() {
        return Err(eyre!("Manifest missing name/short_name"));
    }

    Ok(ManifestInfo {
        name,
        short_name,
        start_url,
        app_id,
    })
}

fn guess_title_from_html(html: &str) -> Option<String> {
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

fn detect_browser() -> Result<Option<Browser>> {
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
        vprintln!("xdg default browser: {}", d);
    }

    let mut candidates = vec![
        Browser {
            name: "Google Chrome".into(),
            exe: which::which("google-chrome")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/google-chrome")),
            policy_dir: Some(PathBuf::from("/etc/opt/chrome/policies/managed")),
        },
        Browser {
            name: "Google Chrome (stable)".into(),
            exe: which::which("google-chrome-stable")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/google-chrome-stable")),
            policy_dir: Some(PathBuf::from("/etc/opt/chrome/policies/managed")),
        },
        Browser {
            name: "Google Chrome (beta)".into(),
            exe: which::which("google-chrome-beta")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/google-chrome-beta")),
            policy_dir: Some(PathBuf::from("/etc/opt/chrome/policies/managed")),
        },
        Browser {
            name: "Google Chrome (unstable)".into(),
            exe: which::which("google-chrome-unstable")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/google-chrome-unstable")),
            policy_dir: Some(PathBuf::from("/etc/opt/chrome/policies/managed")),
        },
        Browser {
            name: "Chromium".into(),
            exe: which::which("chromium").unwrap_or_else(|_| PathBuf::from("/usr/bin/chromium")),
            policy_dir: Some(PathBuf::from("/etc/chromium/policies/managed")),
        },
        Browser {
            name: "Chromium (browser)".into(),
            exe: which::which("chromium-browser")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/chromium-browser")),
            policy_dir: Some(PathBuf::from("/etc/chromium/policies/managed")),
        },
        Browser {
            name: "Brave".into(),
            exe: which::which("brave-browser")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/brave-browser")),
            policy_dir: Some(PathBuf::from("/etc/brave/policies/managed")),
        },
        Browser {
            name: "Vivaldi".into(),
            exe: which::which("vivaldi-stable")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/vivaldi-stable")),
            policy_dir: Some(PathBuf::from("/etc/vivaldi/policies/managed")),
        },
        Browser {
            name: "Microsoft Edge".into(),
            exe: which::which("microsoft-edge")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/microsoft-edge")),
            policy_dir: Some(PathBuf::from("/etc/opt/microsoft/edge/policies/managed")),
        },
        Browser {
            name: "Microsoft Edge (msedge)".into(),
            exe: which::which("msedge").unwrap_or_else(|_| PathBuf::from("/usr/bin/msedge")),
            policy_dir: Some(PathBuf::from("/etc/opt/edge/policies/managed")),
        },
        Browser {
            name: "Opera".into(),
            exe: which::which("opera").unwrap_or_else(|_| PathBuf::from("/usr/bin/opera")),
            policy_dir: Some(PathBuf::from("/etc/opera/policies/managed")),
        },
        Browser {
            name: "Opera (stable)".into(),
            exe: which::which("opera-stable")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/opera-stable")),
            policy_dir: Some(PathBuf::from("/etc/opera/policies/managed")),
        },
        Browser {
            name: "Iridium".into(),
            exe: which::which("iridium-browser")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/iridium-browser")),
            policy_dir: Some(PathBuf::from("/etc/iridium-browser/policies/managed")),
        },
        Browser {
            name: "Yandex Browser".into(),
            exe: which::which("yandex-browser")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/yandex-browser")),
            policy_dir: Some(PathBuf::from("/etc/yandex-browser/policies/managed")),
        },
    ];

    candidates.retain(|b| b.exe.exists());

    if candidates.is_empty() {
        return Ok(None);
    }

    if let Some(def) = default {
        let def_l = def.to_lowercase();
        if def_l.contains("chrome") {
            if let Some(b) = candidates.iter().find(|b| b.name.contains("Chrome")) {
                return Ok(Some(b.clone()));
            }
        } else if def_l.contains("chromium")
            && let Some(b) = candidates.iter().find(|b| b.name.contains("Chromium"))
        {
            return Ok(Some(b.clone()));
        } else if def_l.contains("brave")
            && let Some(b) = candidates.iter().find(|b| b.name.contains("Brave"))
        {
            return Ok(Some(b.clone()));
        } else if def_l.contains("vivaldi")
            && let Some(b) = candidates.iter().find(|b| b.name.contains("Vivaldi"))
        {
            return Ok(Some(b.clone()));
        }
    }

    for pref in [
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
        "Opera (stable)",
        "Iridium",
        "Yandex Browser",
    ] {
        if let Some(b) = candidates.iter().find(|b| b.name == pref) {
            return Ok(Some(b.clone()));
        }
    }

    let chosen = candidates.first().cloned();
    if let Some(ref c) = chosen {
        vprintln!("Chose browser: {} ({})", c.name, c.exe.display());
    }
    Ok(chosen)
}

async fn can_write_policy(browser: &Browser) -> bool {
    if let Some(dir) = &browser.policy_dir {
        // Try to create the directory if it doesn't exist; if this fails with
        // permission denied, we know elevation is required.
        if fs::create_dir_all(dir).await.is_err() {
            vprintln!("create_dir_all failed for policy dir: {}", dir.display());
            return false;
        }
        // Try to write a temp file to verify actual write permission
        let test_path = dir.join(".wao-permcheck.tmp");
        match fs::write(&test_path, b"{}").await {
            Ok(_) => {
                let _ = fs::remove_file(&test_path).await;
                vprintln!("Policy dir writable: {}", dir.display());
                true
            }
            Err(e) => {
                vprintln!("Policy dir not writable ({}): {}", dir.display(), e);
                false
            }
        }
    } else {
        false
    }
}

async fn managed_install(
    browser: &Browser,
    _app_name: &str,
    url: &str,
    app_id: Option<&str>,
) -> Result<Child> {
    let dir = browser
        .policy_dir
        .as_ref()
        .ok_or_else(|| eyre!("No policy dir"))?;
    fs::create_dir_all(dir).await.wrap_err("mkdir policy dir")?;
    let policy_file = dir.join("webappopener.json");

    // Merge into existing policy file instead of overwriting
    let existing_text = if policy_file.exists() {
        fs::read_to_string(&policy_file).await.ok()
    } else {
        None
    };
    let merged = upsert_force_list_policy(existing_text.as_deref(), url, app_id)?;
    fs::write(&policy_file, merged.as_bytes())
        .await
        .wrap_err("write policy file")?;
    eprintln!("Updated policy: {}", policy_file.display());
    vprintln!("Policy JSON: {}", merged);

    // Start browser to apply policy and trigger install
    vprintln!(
        "Spawning browser to apply policy: {}",
        browser.exe.display()
    );
    let child = Command::new(&browser.exe)
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .wrap_err("spawn browser to apply policy")?;

    Ok(child)
}

// Pure function: merge the given URL into WebAppInstallForceList policy text
fn upsert_force_list_policy(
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

async fn finalize_after_install(
    browser: &Browser,
    app_name: &str,
    url: &str,
    kind: AppKind,
    user_desktop: Option<PathBuf>,
    timeout: Duration,
    mut browser_child: Option<Child>,
    expected_app_id: Option<&str>,
) -> Result<AppEntry> {
    // Collect candidate desktop entries across all known application dirs
    let app_dirs = application_dirs();

    // Capture start time to prefer new/updated entries
    let start_time = SystemTime::now();

    let deadline = Instant::now() + timeout;
    // Real-world desktop entry names look like:
    // chrome-<appId>-Profile_*.desktop or chromium-... etc.
    // NOTE: raw strings need only a single backslash to escape '.' in regex (unused now)
    let _re = Regex::new(r"^(chrome|google-chrome|chromium|brave|vivaldi)-.*\.desktop$")?;

    vprintln!(
        "Scanning application dirs: {}",
        app_dirs
            .iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );

    let mut found: Option<PathBuf> = None;
    let pb = ProgressBar::new_spinner();
    let style = ProgressStyle::with_template("{spinner} {msg}")
        .unwrap()
        .tick_chars("-\\|/ ");
    pb.set_style(style);
    pb.set_message("Waiting for desktop entry in application dirs".to_string());
    pb.enable_steady_tick(Duration::from_millis(120));
    while Instant::now() < deadline {
        pb.tick();
        // Build candidate list and use pure selector
        let mut cands: Vec<DesktopCandidate> = vec![];
        for desktop_dir in &app_dirs {
            if let Ok(mut entries) = fs::read_dir(desktop_dir).await {
                while let Ok(Some(e)) = entries.next_entry().await {
                    let p = e.path();
                    if p.extension().and_then(|s| s.to_str()) == Some("desktop")
                        && let (Ok(txt), Ok(meta)) =
                            (fs::read_to_string(&p).await, fs::metadata(&p).await)
                        && let Ok(mt) = meta.modified()
                    {
                        cands.push(DesktopCandidate {
                            path: p,
                            text: txt,
                            modified: mt,
                        });
                    }
                }
            }
        }
        // Find all matches first
        let mut matches: Vec<&DesktopCandidate> = cands
            .iter()
            .filter(|c| {
                let (_, _, _, _, ok) =
                    desktop_file_matches(&c.text, app_name, url, expected_app_id);
                ok
            })
            .collect();
        // Prefer newly modified
        let mut newer: Vec<&DesktopCandidate> = matches
            .iter()
            .copied()
            .filter(|c| c.modified >= start_time)
            .collect();
        let set = if !newer.is_empty() {
            &mut newer
        } else {
            &mut matches
        };
        if !set.is_empty() {
            // Find latest time among candidates
            set.sort_by_key(|c| c.modified);
            let latest = set.last().unwrap().modified;
            let latest_group: Vec<&DesktopCandidate> = set
                .iter()
                .copied()
                .filter(|c| c.modified == latest)
                .collect();
            if latest_group.len() == 1 {
                let sel = latest_group[0];
                vprintln!("Selected desktop: {}", sel.path.display());
                found = Some(sel.path.clone());
                break;
            } else {
                // Disambiguate by prompting user
                pb.finish_and_clear();
                if let Some(choice) = prompt_choose_desktop(&latest_group) {
                    vprintln!("User selected desktop: {}", choice.display());
                    found = Some(choice);
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    pb.finish_and_clear();

    // Best-effort shutdown of the browser we spawned
    if let Some(mut child) = browser_child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }

    // If not found during the loop, final fallback: pick newest matching candidate
    if found.is_none() {
        let mut paths = vec![];
        for desktop_dir in &app_dirs {
            if let Ok(mut entries) = fs::read_dir(desktop_dir).await {
                while let Ok(Some(e)) = entries.next_entry().await {
                    let p = e.path();
                    if p.extension().and_then(|s| s.to_str()) == Some("desktop")
                        && let Ok(txt) = fs::read_to_string(&p).await
                    {
                        let (_, _, _, _, ok) =
                            desktop_file_matches(&txt, app_name, url, expected_app_id);
                        if ok {
                            paths.push(p);
                        }
                    }
                }
            }
        }
        if let Some(best) = pick_best_candidate(&paths, start_time).await {
            vprintln!("Fallback picked candidate: {}", best.display());
            found = Some(best);
        }
    }

    let (exec_cmd, desktop_file) = if let Some(p) = found {
        let exec = extract_exec_from_desktop(&p).await?;
        vprintln!("Extracted Exec from managed desktop: {}", exec);
        (exec, Some(p))
    } else if let Some(p) = user_desktop {
        let exec = extract_exec_from_desktop(&p).await?;
        vprintln!("Extracted Exec from user desktop: {}", exec);
        (exec, Some(p))
    } else {
        return Err(eyre!(
            "Failed to find installed desktop entry for '{}'",
            app_name
        ));
    };

    // Patch the desktop file with the user's chosen name and additional metadata
    if let Some(ref desktop_path) = desktop_file
        && let Err(e) = patch_desktop_file(desktop_path, app_name).await
    {
        vprintln!("Warning: failed to patch desktop file: {}", e);
    }

    Ok(AppEntry {
        name: app_name.to_string(),
        url: url.to_string(),
        exec: exec_cmd,
        desktop_file,
        browser: browser.name.clone(),
        kind,
    })
}

/// Patches a desktop file to use the user's chosen name instead of the URL or manifest name
async fn patch_desktop_file(path: &Path, user_name: &str) -> Result<()> {
    let content = fs::read_to_string(path).await?;
    let mut lines: Vec<String> = content.lines().map(|s| s.to_string()).collect();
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
                vprintln!(
                    "[patch] Updating Name from '{}' to '{}'",
                    current,
                    user_name
                );
                *line = format!("Name={}", user_name);
                modified = true;
            }
            break; // Only patch the first Name= line
        }
    }

    if modified {
        fs::write(path, lines.join("\n")).await?;
        vprintln!("[patch] Updated desktop file: {}", path.display());
    }

    Ok(())
}

/// Manual PWA installation flow for sites that require authentication
/// Spawns a headful browser and waits for user to complete installation
async fn manual_install_flow(
    browser: &Browser,
    url: &str,
    app_name: &str,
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
    vprintln!("Spawning browser: {}", browser.exe.display());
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
        let max_duration = Duration::from_secs(15 * 60); // 15 minutes max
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

    // Wait for either user signal or browser exit
    let result = tokio::select! {
        // User pressed Enter
        _ = rx.recv() => {
            vprintln!("User indicated installation complete");
            // Kill browser gracefully
            let _ = child.kill().await;
            let _ = child.wait().await;
            poll_handle.await.ok().flatten()
        }

        // Browser process exited
        status = child.wait() => {
            match status {
                Ok(_) => vprintln!("Browser process exited"),
                Err(e) => vprintln!("Browser process error: {}", e),
            }
            poll_handle.await.ok().flatten()
        }
    };

    if let Some(desktop_path) = result {
        eprintln!("Found installed PWA: {}", desktop_path.display());

        // Extract exec command
        let exec = extract_exec_from_desktop(&desktop_path).await?;

        // Patch the desktop file with user's chosen name
        if let Err(e) = patch_desktop_file(&desktop_path, app_name).await {
            vprintln!("Warning: failed to patch desktop file name: {}", e);
        }

        let kind = infer_kind_from_exec(&exec);

        Ok(Some(AppEntry {
            name: app_name.to_string(),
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

/// Poll for new desktop files created after start_time
async fn find_new_desktop_file(start_time: SystemTime) -> Option<PathBuf> {
    // Directories to check
    let base = BaseDirs::new()?;
    let home = base.home_dir();

    let dirs_to_check = vec![
        Some(home.join("Desktop")),
        Some(home.join(".local/share/applications")),
        Some(home.join("Desktop/shortcuts")),
    ];

    let mut candidates: Vec<(PathBuf, SystemTime)> = vec![];

    for dir in dirs_to_check.into_iter().flatten() {
        if let Ok(mut entries) = fs::read_dir(&dir).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();

                // Check if it's a .desktop file
                if path.extension().and_then(|s| s.to_str()) != Some("desktop") {
                    continue;
                }

                // Check if filename matches Chrome/Chromium pattern
                let filename = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if !is_pwa_desktop_filename(filename) {
                    continue;
                }

                // Check modification time
                if let Ok(meta) = fs::metadata(&path).await
                    && let Ok(modified) = meta.modified()
                    && modified >= start_time
                {
                    // Check if it has --app-id in Exec line
                    if let Ok(content) = fs::read_to_string(&path).await
                        && content.contains("--app-id=")
                    {
                        candidates.push((path, modified));
                    }
                }
            }
        }
    }

    // Sort by modification time (newest first) and return best match
    candidates.sort_by_key(|(_, time)| *time);
    candidates.reverse();

    candidates.into_iter().map(|(path, _)| path).next()
}

/// Check if filename looks like a Chrome/Chromium PWA desktop file
fn is_pwa_desktop_filename(filename: &str) -> bool {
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

/// Prompt user for options when manual install doesn't find a desktop file
async fn prompt_manual_install_options(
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

            // Try to fetch icon from dashboardicons.com in the background
            let suggested_icon = fetch_dashboard_icon(client, app_name).await.ok();

            let icon_url = Text::new("Icon URL (optional, press Enter to skip):")
                .with_initial_value(&suggested_icon.unwrap_or_default())
                .prompt()?;

            // Download icon if provided (PNG only)
            let icon_path = if !icon_url.is_empty() {
                download_icon_png(client, &icon_url).await.ok()
            } else {
                None
            };

            // Create --app desktop entry
            let entry =
                create_user_desktop_app_with_icon(browser, app_name, url, icon_path).await?;

            Ok(Some(entry))
        }
        "Retry manual installation" => {
            // Recursively call manual install again
            manual_install_flow(browser, url, app_name).await
        }
        _ => {
            eprintln!("Exiting without installing.");
            Ok(None)
        }
    }
}

async fn extract_exec_from_desktop(path: &Path) -> Result<String> {
    let txt = fs::read_to_string(path).await?;
    for line in txt.lines() {
        if line.starts_with("Exec=") {
            let cmd = line.trim_start_matches("Exec=").trim().to_string();
            return Ok(cmd);
        }
    }
    Err(eyre!("No Exec= in {}", path.display()))
}

fn infer_kind_from_exec(exec: &str) -> AppKind {
    if exec.contains("--app-id=") {
        AppKind::ManagedPwa
    } else {
        AppKind::AppWindow
    }
}

// Scan all application dirs for an existing matching desktop entry for this app.
async fn scan_existing_desktop(expected_name: &str, expected_url: &str) -> Option<PathBuf> {
    let mut cands: Vec<DesktopCandidate> = vec![];
    for dir in application_dirs() {
        if let Ok(mut entries) = fs::read_dir(&dir).await {
            while let Ok(Some(e)) = entries.next_entry().await {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("desktop")
                    && let (Ok(txt), Ok(meta)) =
                        (fs::read_to_string(&p).await, fs::metadata(&p).await)
                    && let Ok(mt) = meta.modified()
                {
                    cands.push(DesktopCandidate {
                        path: p,
                        text: txt,
                        modified: mt,
                    });
                }
            }
        }
    }
    let sel = select_desktop_entry(&cands, expected_name, expected_url, SystemTime::UNIX_EPOCH)?;
    Some(sel.path.clone())
}

// Look for duplicate WebAppInstallForceList entries pointing to the same URL in policy dir
async fn find_policy_duplicates(dir: &Path, url: &str) -> Result<Vec<(PathBuf, usize)>> {
    let mut hits = vec![];
    let mut entries = fs::read_dir(dir).await.wrap_err("read policy dir")?;
    while let Ok(Some(e)) = entries.next_entry().await {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(txt) = fs::read_to_string(&p).await else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) else {
            continue;
        };
        let Some(list) = v.get("WebAppInstallForceList").and_then(|x| x.as_array()) else {
            continue;
        };
        let mut count = 0usize;
        for item in list {
            if let Some(u) = item.get("url").and_then(|x| x.as_str())
                && u == url
            {
                count += 1;
            }
        }
        if count > 0 {
            hits.push((p, count));
        }
    }
    Ok(hits)
}

// Map browser name to known managed policy directory
fn policy_dir_for_browser_name(name: &str) -> Option<PathBuf> {
    let n = name.to_ascii_lowercase();
    if n.contains("chrome") && !n.contains("chromium") {
        Some(PathBuf::from("/etc/opt/chrome/policies/managed"))
    } else if n.contains("chromium") {
        Some(PathBuf::from("/etc/chromium/policies/managed"))
    } else if n.contains("brave") {
        Some(PathBuf::from("/etc/brave/policies/managed"))
    } else if n.contains("vivaldi") {
        Some(PathBuf::from("/etc/vivaldi/policies/managed"))
    } else if n.contains("edge") {
        // Try common Edge locations
        for p in [
            "/etc/opt/microsoft/edge/policies/managed",
            "/etc/opt/edge/policies/managed",
            "/etc/microsoft/edge/policies/managed",
        ] {
            let pb = PathBuf::from(p);
            if pb.exists() {
                return Some(pb);
            }
        }
        Some(PathBuf::from("/etc/opt/microsoft/edge/policies/managed"))
    } else if n.contains("opera") {
        Some(PathBuf::from("/etc/opera/policies/managed"))
    } else if n.contains("iridium") {
        Some(PathBuf::from("/etc/iridium-browser/policies/managed"))
    } else if n.contains("yandex") {
        Some(PathBuf::from("/etc/yandex-browser/policies/managed"))
    } else {
        None
    }
}

// Remove the given URL from all policy JSON files inside dir; returns number of files changed
async fn remove_policy_url(dir: &Path, url: &str) -> Result<usize> {
    let mut changed = 0usize;
    let mut entries = fs::read_dir(dir).await.wrap_err("read policy dir")?;
    while let Ok(Some(e)) = entries.next_entry().await {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(txt) = fs::read_to_string(&p).await else {
            continue;
        };
        let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&txt) else {
            continue;
        };
        if let Some(arr) = v
            .get_mut("WebAppInstallForceList")
            .and_then(|x| x.as_array_mut())
        {
            let before = arr.len();
            arr.retain(|item| item.get("url").and_then(|x| x.as_str()) != Some(url));
            if arr.len() != before {
                fs::write(&p, serde_json::to_string_pretty(&v)?).await?;
                changed += 1;
            }
        }
    }
    Ok(changed)
}

async fn save_entry(entry: AppEntry) -> Result<()> {
    let mut reg = load_registry().await?;
    reg.apps.insert(entry.name.to_lowercase(), entry.clone());
    let path = registry_path()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).await?;
    }
    fs::write(&path, serde_json::to_vec_pretty(&reg)?).await?;
    eprintln!("Saved registry: {}", path.display());
    Ok(())
}

async fn load_registry() -> Result<Registry> {
    let path = registry_path()?;
    if path.exists() {
        let data = fs::read_to_string(&path).await?;
        Ok(serde_json::from_str(&data)?)
    } else {
        Ok(Registry::default())
    }
}

fn registry_path() -> Result<PathBuf> {
    let proj = ProjectDirs::from("dev", "WebAppOpener", "WebAppOpener")
        .ok_or_else(|| eyre!("Could not resolve config dir"))?;
    Ok(proj.config_dir().join("registry.json"))
}

fn sanitize_name(name: &str) -> String {
    let mut s = name.to_string();
    s.retain(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if s.is_empty() {
        s = "app".into();
    }
    s
}

/// Creates a user desktop app with optional custom icon
async fn create_user_desktop_app_with_icon(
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
    vprintln!("Exec command for user desktop: {}", exec_cmd);

    let desktop_contents = format!(
        "[Desktop Entry]
Type=Application
Name={}
Exec={}
Terminal=false
StartupWMClass={}
Icon={}
Categories=Network;
",
        app_name,
        exec_cmd,
        sanitized,
        icon_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "web-browser".to_string())
    );

    let desktop_dir = base.data_dir().join("applications");
    fs::create_dir_all(&desktop_dir).await?;
    let desktop_file = desktop_dir.join(format!("wao-{}.desktop", sanitized));
    fs::write(&desktop_file, desktop_contents).await?;
    vprintln!("Wrote desktop file: {}", desktop_file.display());

    Ok(AppEntry {
        name: app_name.to_string(),
        url: url.to_string(),
        exec: exec_cmd,
        desktop_file: Some(desktop_file),
        browser: browser.name.clone(),
        kind: AppKind::AppWindow,
    })
}

/// Fetches icon URL from dashboardicons.com
async fn fetch_dashboard_icon(client: &Client, app_name: &str) -> Result<String> {
    // Search for icon
    let search_url = format!(
        "https://dashboardicons.com/icons?q={}",
        app_name.replace(' ', "+")
    );
    vprintln!("Searching dashboardicons.com: {}", search_url);

    let search_html = client.get(&search_url).send().await?.text().await?;

    // Parse first result link
    let doc = Html::parse_document(&search_html);
    let selector = Selector::parse(".icon-grid a").map_err(|_| eyre!("Invalid selector"))?;

    let first_result = doc
        .select(&selector)
        .next()
        .and_then(|el| el.value().attr("href"))
        .ok_or_else(|| eyre!("No icons found on dashboardicons.com"))?;

    // Fetch icon page
    let icon_page_url = format!("https://dashboardicons.com{}", first_result);
    vprintln!("Fetching icon page: {}", icon_page_url);

    let icon_page_html = client.get(&icon_page_url).send().await?.text().await?;

    // Extract PNG image URL
    let doc = Html::parse_document(&icon_page_html);
    let selector = Selector::parse("img[src*='.png']").map_err(|_| eyre!("Invalid selector"))?;

    let png_url = doc
        .select(&selector)
        .next()
        .and_then(|el| el.value().attr("src"))
        .ok_or_else(|| eyre!("No PNG icon found"))?;

    // Convert to absolute URL if needed
    if png_url.starts_with("http") {
        Ok(png_url.to_string())
    } else {
        Ok(format!("https://dashboardicons.com{}", png_url))
    }
}

/// Downloads icon and validates it's a PNG
async fn download_icon_png(client: &Client, icon_url: &str) -> Result<PathBuf> {
    vprintln!("Downloading icon: {}", icon_url);

    let bytes = client
        .get(icon_url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;

    // Validate PNG magic bytes
    if bytes.len() < 8 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return Err(eyre!("Downloaded file is not a valid PNG"));
    }

    let base = BaseDirs::new().ok_or_else(|| eyre!("No base dirs"))?;
    let icons_dir = base.data_dir().join("webappopener").join("icons");
    fs::create_dir_all(&icons_dir).await?;

    // Generate filename from URL
    let filename = format!("icon_{}.png", std::process::id());
    let path = icons_dir.join(filename);
    fs::write(&path, &bytes).await?;

    vprintln!("Saved icon to: {}", path.display());
    Ok(path)
}

async fn create_user_desktop_app_with_cached_html(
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
    vprintln!("Exec command for user desktop: {}", exec_cmd);

    let icon_path = try_fetch_site_icon_from_html(client, url, html).await.ok();

    let desktop_contents = format!(
        "[Desktop Entry]
Type=Application
Name={}
Exec={}
Terminal=false
StartupWMClass={}
{}
Categories=Network;
",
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
    let desktop_file = desktop_dir.join(format!("wao-{}.desktop", sanitized));
    fs::write(&desktop_file, desktop_contents).await?;
    vprintln!("Wrote desktop file: {}", desktop_file.display());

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

async fn try_fetch_site_icon_from_html(
    client: &Client,
    page_url: &str,
    html: &str,
) -> Result<PathBuf> {
    let doc = Html::parse_document(html);
    let sel = Selector::parse(r#"link[rel~="icon"]"#).unwrap();
    let base = Url::parse(page_url)?;
    let href = if let Some(el) = doc.select(&sel).next() {
        el.value().attr("href").map(|s| s.to_string())
    } else {
        None
    };
    let Some(href) = href else {
        return Err(eyre!("No icon link"));
    };
    let icon_url = base.join(&href)?;
    vprintln!("Fetching site icon: {}", icon_url);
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
    let icons_dir = base.data_dir().join("webappopener").join("icons");
    fs::create_dir_all(&icons_dir).await?;
    let name = icon_url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or("icon.png");
    let path = icons_dir.join(name);
    fs::write(&path, &bytes).await?;
    vprintln!("Saved icon to: {}", path.display());
    Ok(path)
}

async fn reexec_as_root(url: &str, app_name: &str, timeout: u64) -> Result<()> {
    use std::process::Stdio as _Stdio;
    let exe = std::env::current_exe().wrap_err("current_exe")?;
    let exe_str = exe.to_string_lossy().to_string();
    let args = vec![
        "install".to_string(),
        "--timeout".to_string(),
        timeout.to_string(),
        "--name".to_string(),
        app_name.to_string(),
        url.to_string(),
    ];

    if which::which("pkexec").is_ok() {
        let status = Command::new("pkexec")
            .arg(&exe_str)
            .args(&args)
            .stdin(_Stdio::inherit())
            .stdout(_Stdio::inherit())
            .stderr(_Stdio::inherit())
            .status()
            .await
            .wrap_err("pkexec failed")?;
        if !status.success() {
            return Err(eyre!("pkexec returned non-zero status: {}", status));
        }
        return Ok(());
    }

    if which::which("sudo").is_ok() {
        let status = Command::new("sudo")
            .arg("-E")
            .arg(&exe_str)
            .args(&args)
            .stdin(_Stdio::inherit())
            .stdout(_Stdio::inherit())
            .stderr(_Stdio::inherit())
            .status()
            .await
            .wrap_err("sudo failed")?;
        if !status.success() {
            return Err(eyre!("sudo returned non-zero status: {}", status));
        }
        return Ok(());
    }

    Err(eyre!(
        "Neither pkexec nor sudo is available to elevate permissions"
    ))
}

fn shell_escape<D: std::fmt::Display>(d: D) -> String {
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

// Minimal shlex-like splitter for Exec lines
fn shlex_split(cmd: &str) -> Result<Vec<String>> {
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
    Ok(args)
}

// Predicate used by finalize/install to decide if a desktop entry matches the app
fn desktop_file_matches(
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

// Choose the best candidate by modified time, preferring files modified after start_time
async fn pick_best_candidate(paths: &[PathBuf], start_time: SystemTime) -> Option<PathBuf> {
    let mut newer: Vec<(PathBuf, SystemTime)> = vec![];
    let mut all: Vec<(PathBuf, SystemTime)> = vec![];
    for p in paths {
        if let Ok(meta) = fs::metadata(p).await
            && let Ok(mt) = meta.modified()
        {
            all.push((p.clone(), mt));
            if mt >= start_time {
                newer.push((p.clone(), mt));
            }
        }
    }
    let pick = |mut v: Vec<(PathBuf, SystemTime)>| {
        v.sort_by_key(|(_, t)| *t);
        v.into_iter().map(|(p, _)| p).next_back()
    };
    pick(newer).or_else(|| pick(all))
}

#[derive(Debug, Clone)]
struct DesktopCandidate {
    path: PathBuf,
    text: String,
    modified: SystemTime,
}

fn exec_from_text(txt: &str) -> Option<String> {
    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("Exec=") {
            return Some(rest.trim().to_string());
        }
    }
    None
}

fn prompt_choose_desktop(cands: &[&DesktopCandidate]) -> Option<PathBuf> {
    let mut labels = Vec::new();
    for c in cands.iter() {
        let exec = exec_from_text(&c.text).unwrap_or_default();
        let short_exec = if exec.len() > 80 {
            format!("{}…", &exec[..80])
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
            format!("{}…", &exec[..80])
        } else {
            exec
        };
        choice == format!("{} | Exec: {}", c.path.display(), short_exec)
    })?;
    Some(cands[idx].path.clone())
}

fn select_desktop_entry<'a>(
    candidates: &'a [DesktopCandidate],
    expected_name: &str,
    expected_url: &str,
    start_time: SystemTime,
) -> Option<&'a DesktopCandidate> {
    assert!(
        !expected_name.trim().is_empty(),
        "expected_name must be non-empty"
    );
    assert!(
        !expected_url.trim().is_empty(),
        "expected_url must be non-empty"
    );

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

#[cfg(test)]
mod tests {
    use super::*;

    // Helper to write a desktop file
    async fn write_desktop(path: &Path, name: &str, exec: &str, extra: &str) -> Result<()> {
        let contents = format!(
            "[Desktop Entry]\nType=Application\nName={}\nExec={}\nTerminal=false\n{}\n",
            name, exec, extra
        );
        fs::write(path, contents).await?;
        Ok(())
    }

    #[tokio::test]
    async fn finalize_picks_new_desktop_with_exact_name() -> Result<()> {
        // Create temp dir for mock applications
        let base_tmp = std::env::temp_dir().join(format!("wao-test-{}", std::process::id()));
        let apps_dir = base_tmp.join("applications");
        fs::create_dir_all(&apps_dir).await?;

        // Preexisting older desktop with the same Name (should be skipped)
        let old_path = apps_dir.join("chrome-old-Profile_1.desktop");
        write_desktop(
            &old_path,
            "GitHub",
            "/usr/bin/chromium --app-id=oldappid",
            "StartupWMClass=crx_oldappid",
        )
        .await?;

        // Capture start_time after writing old file to simulate preexisting
        let start_time = SystemTime::now();

        // Give the finalize loop a moment, then create the new matching desktop
        tokio::time::sleep(Duration::from_millis(200)).await;
        let new_path = apps_dir.join("chrome-new-Profile_1.desktop");
        write_desktop(
            &new_path,
            "GitHub",
            "/usr/bin/chromium --app-id=newappid",
            "StartupWMClass=crx_newappid",
        )
        .await?;

        // Now gather candidates and pick best using our helper
        let mut cands = vec![];
        let mut entries = fs::read_dir(&apps_dir).await?;
        while let Ok(Some(e)) = entries.next_entry().await {
            let p = e.path();
            let txt = fs::read_to_string(&p).await?;
            let (_, _, _, _, ok) = desktop_file_matches(&txt, "GitHub", "https://github.com", None);
            if ok {
                cands.push(p);
            }
        }
        let best = pick_best_candidate(&cands, start_time).await.expect("best");
        assert_eq!(best, new_path);
        Ok(())
    }

    #[test]
    fn desktop_file_matches_accepts_realistic_chromium_entry() {
        let txt = r#"#!/usr/bin/env xdg-open
[Desktop Entry]
Version=1.0
Terminal=false
Type=Application
Name=GitHub
Exec=/usr/bin/chromium --user-data-dir=/tmp/org.chromium.Chromium.scoped_dir.XYZ --profile-directory=Profile_1 --app-id=mjoklplbddabcmpepnokjaffbmgbkkgg
Icon=chrome-mjoklplbddabcmpepnokjaffbmgbkkgg-Default
StartupWMClass=crx_mjoklplbddabcmpepnokjaffbmgbkkgg
"#;
        let (name_ok, matched_url, matched_appid, _matched_expected_app_id, ok) =
            desktop_file_matches(txt, "GitHub", "https://github.com", None);
        assert!(name_ok);
        assert!(!matched_url); // URL not present in managed entries
        assert!(matched_appid);
        assert!(ok);
    }

    #[test]
    fn desktop_file_matches_accepts_managed_pwa_with_url_in_name() {
        // Chrome puts the URL in the Name field for managed PWAs
        let txt = r#"[Desktop Entry]
Version=1.0
Terminal=false
Type=Application
Name=https://crunchyroll.com/
Exec=/usr/bin/chromium --profile-directory=Profile_1 --app-id=ihehdnlfgnppcchlalnajnnkhcaalgij
Icon=chrome-ihehdnlfgnppcchlalnajnnkhcaalgij-Default
StartupWMClass=crx_ihehdnlfgnppcchlalnajnnkhcaalgij
"#;
        // User typed "Crunchyroll" but Name field contains the URL
        let (name_ok, matched_url, matched_appid, _matched_expected_app_id, ok) =
            desktop_file_matches(txt, "Crunchyroll", "https://crunchyroll.com", None);
        assert!(!name_ok); // Name doesn't match app_name exactly
        assert!(matched_url); // URL is found in the file (in Name field)
        assert!(matched_appid);
        assert!(ok); // Accepted because Name contains URL and has app-id
    }

    #[test]
    fn desktop_file_matches_by_expected_app_id() {
        // Test matching by specific app_id from manifest
        let txt = r#"[Desktop Entry]
Version=1.0
Terminal=false
Type=Application
Name=Wrong Name
Exec=/usr/bin/chromium --profile-directory=Profile_1 --app-id=ihehdnlfgnppcchlalnajnnkhcaalgij
Icon=chrome-ihehdnlfgnppcchlalnajnnkhcaalgij-Default
StartupWMClass=crx_ihehdnlfgnppcchlalnajnnkhcaalgij
"#;
        // Even with wrong name and no URL match, should match by app_id
        let (name_ok, matched_url, matched_appid, matched_expected_app_id, ok) =
            desktop_file_matches(
                txt,
                "Crunchyroll",
                "https://example.com",
                Some("ihehdnlfgnppcchlalnajnnkhcaalgij"),
            );
        assert!(!name_ok); // Name doesn't match
        assert!(!matched_url); // URL doesn't match
        assert!(matched_appid); // Has some app-id
        assert!(matched_expected_app_id); // Matches our expected app_id
        assert!(ok); // Accepted because app_id matches
    }

    #[test]
    fn desktop_file_matches_by_expected_app_id_in_wmclass() {
        // Test matching by StartupWMClass
        let txt = r#"[Desktop Entry]
Version=1.0
Terminal=false
Type=Application
Name=Wrong Name
Exec=/usr/bin/chromium --profile-directory=Profile_1 --app-id=otherappid
StartupWMClass=crx_ihehdnlfgnppcchlalnajnnkhcaalgij
"#;
        // Even with wrong name and different app_id in Exec, should match by StartupWMClass
        let (name_ok, matched_url, _matched_appid, matched_expected_app_id, ok) =
            desktop_file_matches(
                txt,
                "Crunchyroll",
                "https://example.com",
                Some("ihehdnlfgnppcchlalnajnnkhcaalgij"),
            );
        assert!(!name_ok); // Name doesn't match
        assert!(!matched_url); // URL doesn't match
        assert!(matched_expected_app_id); // Matches our expected app_id in StartupWMClass
        assert!(ok); // Accepted because StartupWMClass matches
    }

    #[tokio::test]
    async fn patch_desktop_file_preserves_actions() -> Result<()> {
        // Test that patching only changes the Name field and preserves Actions
        let txt = r#"[Desktop Entry]
Name=Original Name
Exec=/usr/bin/chromium --app-id=test
Actions=Action1;Action2

[Desktop Action Action1]
Name=Action One
Exec=/usr/bin/chromium --app-id=test --action=1

[Desktop Action Action2]
Name=Action Two
Exec=/usr/bin/chromium --app-id=test --action=2
"#;
        let temp_dir = std::env::temp_dir().join(format!("wao-patch-test-{}", std::process::id()));
        fs::create_dir_all(&temp_dir).await?;
        let desktop_path = temp_dir.join("test.desktop");
        fs::write(&desktop_path, txt).await?;

        patch_desktop_file(&desktop_path, "New Name").await?;

        let patched = fs::read_to_string(&desktop_path).await?;
        assert!(patched.contains("Name=New Name"));
        assert!(!patched.contains("Name=Original Name"));
        assert!(patched.contains("Actions=Action1;Action2"));
        assert!(patched.contains("[Desktop Action Action1]"));
        assert!(patched.contains("[Desktop Action Action2]"));
        assert!(patched.contains("Name=Action One"));
        assert!(patched.contains("Name=Action Two"));

        // Cleanup
        let _ = fs::remove_dir_all(&temp_dir).await?;
        Ok(())
    }

    #[test]
    fn select_desktop_entry_prefers_newer_match() {
        let start = SystemTime::now();
        let older_time = start.checked_sub(Duration::from_secs(5)).unwrap();
        let newer_time = start.checked_add(Duration::from_secs(5)).unwrap();

        let txt_old = "[Desktop Entry]\nType=Application\nName=GitHub\nExec=/usr/bin/chromium --app-id=oldappid\n";
        let txt_new = "[Desktop Entry]\nType=Application\nName=GitHub\nExec=/usr/bin/chromium --app-id=newappid\n";
        let cands = vec![
            DesktopCandidate {
                path: PathBuf::from("/tmp/old.desktop"),
                text: txt_old.into(),
                modified: older_time,
            },
            DesktopCandidate {
                path: PathBuf::from("/tmp/new.desktop"),
                text: txt_new.into(),
                modified: newer_time,
            },
        ];
        let sel =
            select_desktop_entry(&cands, "GitHub", "https://github.com", start).expect("some");
        assert!(sel.text.contains("newappid"));
    }

    #[test]
    fn upsert_force_list_policy_adds_and_dedups() -> Result<()> {
        let initial = r#"{
  "WebAppInstallForceList": [
    { "url": "https://a.example", "default_launch_container": "window" }
  ]
}"#;
        // Add a new url
        let merged = upsert_force_list_policy(Some(initial), "https://b.example", None)?;
        let v: serde_json::Value = serde_json::from_str(&merged)?;
        let arr = v["WebAppInstallForceList"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert!(arr.iter().any(|it| it["url"] == "https://a.example"));
        assert!(arr.iter().any(|it| it["url"] == "https://b.example"));

        // Add an existing url -> no duplicate
        let merged2 = upsert_force_list_policy(Some(&merged), "https://a.example", None)?;
        let v2: serde_json::Value = serde_json::from_str(&merged2)?;
        let arr2 = v2["WebAppInstallForceList"].as_array().unwrap();
        assert_eq!(arr2.len(), 2);
        Ok(())
    }
}
