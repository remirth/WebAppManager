use clap::{Parser, Subcommand};
use directories::{BaseDirs, ProjectDirs};
use eyre::{eyre, Result, WrapErr};
use inquire::{Confirm, Text};
use regex::Regex;
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};
use url::Url;

#[derive(Parser, Debug)]
#[command(name = "WebAppOpener")]
#[command(about = "Install and launch web apps (PWAs) on Linux")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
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
        name: String,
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
    desktop_prefix: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Registry {
    apps: BTreeMap<String, AppEntry>, // key: lowercased name
}

fn main() -> Result<()> {
    color_eyre::install().ok(); // no-op if unavailable
    let cli = Cli::parse();
    match cli.command {
        Commands::Install { url, timeout, name } => install_flow(url, timeout, name)?,
        Commands::Launch { name } => launch_flow(name)?,
        Commands::List => list_flow()?,
        Commands::Remove { name } => remove_flow(name)?,
    }
    Ok(())
}

fn install_flow(
    url_opt: Option<String>,
    timeout_secs: u64,
    name_opt: Option<String>,
) -> Result<()> {
    let url = match url_opt {
        Some(u) => u,
        None => Text::new("Enter URL to install:").prompt()?,
    };
    let url = normalize_url(&url)?;

    let client = http_client();
    // Fetch HTML once and reuse
    let html = client
        .get(&url)
        .send()
        .wrap_err("GET page")?
        .error_for_status()
        .wrap_err("HTTP status")?
        .text()
        .wrap_err("read body")?;

    // Detect browser
    let browser =
        detect_browser()?.ok_or_else(|| eyre!("No supported Chromium-based browser found"))?;
    eprintln!(
        "Using browser: {} ({})",
        browser.name,
        browser.exe.display()
    );

    // Check manifest using cached HTML
    let manifest = discover_manifest_from_html(&client, &url, &html).ok();
    let has_manifest = manifest.is_some();

    // Derive app name
    let suggested = if let Some(m) = &manifest {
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

    if has_manifest && browser.policy_dir.is_some() {
        // We prefer managed policy path when manifest and policy dir present
        if can_write_policy(&browser) {
            eprintln!(
                "Valid manifest found. Installing via managed policy (WebAppInstallForceList)."
            );
            let child = managed_install(&browser, &app_name, &url)?;
            let entry = finalize_after_install(
                &browser,
                &app_name,
                &url,
                AppKind::ManagedPwa,
                None,
                Duration::from_secs(timeout_secs),
                Some(child),
            )?;
            save_entry(entry)?;
        } else {
            // Verify that we truly cannot write the policy dir and ask for elevation
            let dir = browser.policy_dir.as_ref().unwrap();
            eprintln!(
                "Managed install requires root write access to {}",
                dir.display()
            );
            let consent = Confirm::new("Elevate privileges now to proceed with managed install?")
                .with_default(true)
                .prompt()?;
            if consent {
                // Re-exec self with sudo/pkexec, passing computed name and timeout
                reexec_as_root(&url, &app_name, timeout_secs)?;
                return Ok(());
            } else {
                return Err(eyre!(
                    "Managed install requested but root access not granted; aborting."
                ));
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
        let entry =
            create_user_desktop_app_with_cached_html(&browser, &client, &app_name, &url, &html)?;
        save_entry(entry)?;
    }

    eprintln!("Done.");
    Ok(())
}

fn launch_flow(name_opt: Option<String>) -> Result<()> {
    let name = match name_opt {
        Some(n) => n,
        None => Text::new("App name to launch:").prompt()?,
    };
    let reg_path = registry_path()?;
    if !reg_path.exists() {
        return Err(eyre!("No registry at {}", reg_path.display()));
    }
    let data = fs::read_to_string(&reg_path)?;
    let reg: Registry = serde_json::from_str(&data)?;
    let key = name.to_lowercase();
    let Some(app) = reg.apps.get(&key) else {
        return Err(eyre!("App not found: {}", name));
    };

    eprintln!("Launching {}", app.name);
    let parts = shlex_split(&app.exec)?;
    let exe = parts
        .get(0)
        .ok_or_else(|| eyre!("Malformed exec command"))?
        .to_string();
    let args = parts.iter().skip(1).cloned().collect::<Vec<_>>();

    let status = Command::new(exe).args(args).spawn()?.wait()?;
    if !status.success() {
        return Err(eyre!("Launch failed with status {}", status));
    }
    Ok(())
}

fn list_flow() -> Result<()> {
    let reg_path = registry_path()?;
    if !reg_path.exists() {
        println!("No apps installed.");
        return Ok(());
    }
    let data = fs::read_to_string(&reg_path)?;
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

fn remove_flow(name: String) -> Result<()> {
    let key = name.to_lowercase();
    let reg_path = registry_path()?;
    if !reg_path.exists() {
        return Err(eyre!("Registry not found"));
    }
    let mut reg: Registry = serde_json::from_str(&fs::read_to_string(&reg_path)?)?;
    let Some(entry) = reg.apps.remove(&key) else {
        return Err(eyre!("App not found"));
    };

    if let Some(df) = entry.desktop_file {
        let _ = fs::remove_file(df);
    }
    fs::write(&reg_path, serde_json::to_vec_pretty(&reg)?)?;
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

fn http_client() -> Client {
    let mut headers = HeaderMap::new();
    headers.insert(
        USER_AGENT,
        HeaderValue::from_static(
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/121.0.0.0 Safari/537.36",
        ),
    );
    Client::builder()
        .default_headers(headers)
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .expect("client")
}

#[derive(Debug, Clone, Default)]
struct ManifestInfo {
    name: Option<String>,
    short_name: Option<String>,
    start_url: Option<String>,
}

fn discover_manifest_from_html(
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
        .wrap_err("GET manifest")?
        .error_for_status()
        .wrap_err("manifest HTTP status")?
        .text()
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

    if name.is_none() && short_name.is_none() {
        return Err(eyre!("Manifest missing name/short_name"));
    }

    Ok(ManifestInfo {
        name,
        short_name,
        start_url,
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
    if title.is_empty() {
        None
    } else {
        Some(title)
    }
}

fn detect_browser() -> Result<Option<Browser>> {
    let default = Command::new("xdg-settings")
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

    let mut candidates = vec![
        Browser {
            name: "Google Chrome".into(),
            exe: which::which("google-chrome")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/google-chrome")),
            policy_dir: Some(PathBuf::from("/etc/opt/chrome/policies/managed")),
            desktop_prefix: "google-chrome-".into(),
        },
        Browser {
            name: "Chromium".into(),
            exe: which::which("chromium").unwrap_or_else(|_| PathBuf::from("/usr/bin/chromium")),
            policy_dir: Some(PathBuf::from("/etc/chromium/policies/managed")),
            desktop_prefix: "chromium-".into(),
        },
        Browser {
            name: "Brave".into(),
            exe: which::which("brave-browser")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/brave-browser")),
            policy_dir: Some(PathBuf::from("/etc/brave/policies/managed")),
            desktop_prefix: "brave-".into(),
        },
        Browser {
            name: "Vivaldi".into(),
            exe: which::which("vivaldi-stable")
                .unwrap_or_else(|_| PathBuf::from("/usr/bin/vivaldi-stable")),
            policy_dir: Some(PathBuf::from("/etc/vivaldi/policies/managed")),
            desktop_prefix: "vivaldi-".into(),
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
        } else if def_l.contains("chromium") {
            if let Some(b) = candidates.iter().find(|b| b.name.contains("Chromium")) {
                return Ok(Some(b.clone()));
            }
        } else if def_l.contains("brave") {
            if let Some(b) = candidates.iter().find(|b| b.name.contains("Brave")) {
                return Ok(Some(b.clone()));
            }
        } else if def_l.contains("vivaldi") {
            if let Some(b) = candidates.iter().find(|b| b.name.contains("Vivaldi")) {
                return Ok(Some(b.clone()));
            }
        }
    }

    for pref in ["Chromium", "Google Chrome", "Brave", "Vivaldi"] {
        if let Some(b) = candidates.iter().find(|b| b.name == pref) {
            return Ok(Some(b.clone()));
        }
    }

    Ok(candidates.first().cloned())
}

fn can_write_policy(browser: &Browser) -> bool {
    if let Some(dir) = &browser.policy_dir {
        // Try to create the directory if it doesn't exist; if this fails with
        // permission denied, we know elevation is required.
        if fs::create_dir_all(dir).is_err() {
            return false;
        }
        // Try to write a temp file to verify actual write permission
        let test_path = dir.join(".wao-permcheck.tmp");
        match fs::write(&test_path, b"{}") {
            Ok(_) => {
                let _ = fs::remove_file(&test_path);
                true
            }
            Err(_) => false,
        }
    } else {
        false
    }
}

fn managed_install(browser: &Browser, _app_name: &str, url: &str) -> Result<Child> {
    let dir = browser
        .policy_dir
        .as_ref()
        .ok_or_else(|| eyre!("No policy dir"))?;
    fs::create_dir_all(dir).wrap_err("mkdir policy dir")?;
    let policy_file = dir.join("webappopener.json");

    let policy = serde_json::json!({
        "WebAppInstallForceList": [
            {
                "url": url,
                "default_launch_container": "window"
            }
        ]
    });
    fs::write(&policy_file, serde_json::to_vec_pretty(&policy)?).wrap_err("write policy file")?;
    eprintln!("Wrote policy: {}", policy_file.display());

    // Start browser to apply policy and trigger install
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

fn finalize_after_install(
    browser: &Browser,
    app_name: &str,
    url: &str,
    kind: AppKind,
    user_desktop: Option<PathBuf>,
    timeout: Duration,
    mut browser_child: Option<Child>,
) -> Result<AppEntry> {
    let base = BaseDirs::new().ok_or_else(|| eyre!("Cannot resolve base dirs"))?;
    let desktop_dir = base.data_dir().join("applications");

    let deadline = Instant::now() + timeout;
    // Real-world desktop entry names look like:
    // chrome-<appId>-Profile_*.desktop or chromium-... etc.
    let re = Regex::new(r"^(chrome|google-chrome|chromium|brave|vivaldi)-.*\\.desktop$")?;

    let mut found: Option<PathBuf> = None;
    let spinner = ["-", "\\", "|", "/"];
    let mut spin_i = 0usize;
    eprint!("Waiting for desktop entry in {} ", desktop_dir.display());
    let _ = io::stderr().flush();
    while Instant::now() < deadline {
        eprint!(
            "\rWaiting for desktop entry in {} {}",
            desktop_dir.display(),
            spinner[spin_i % spinner.len()]
        );
        let _ = io::stderr().flush();
        spin_i = (spin_i + 1) % spinner.len();
        if let Ok(entries) = fs::read_dir(&desktop_dir) {
            for e in entries.flatten() {
                let name = e.file_name();
                let name_s = name.to_string_lossy();
                if re.is_match(&name_s) {
                    let p = e.path();
                    if let Ok(txt) = fs::read_to_string(&p) {
                        if txt.contains(&format!("Name={}", app_name))
                            || txt.contains(url)
                            || txt.contains("--app-id=")
                        {
                            found = Some(p.clone());
                            break;
                        }
                    }
                }
            }
        }
        if found.is_some() {
            break;
        }
        sleep(Duration::from_millis(250));
    }
    eprintln!("");

    // Best-effort shutdown of the browser we spawned
    if let Some(mut child) = browser_child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }

    let (exec_cmd, desktop_file) = if let Some(p) = found {
        let exec = extract_exec_from_desktop(&p)?;
        (exec, Some(p))
    } else if let Some(p) = user_desktop {
        let exec = extract_exec_from_desktop(&p)?;
        (exec, Some(p))
    } else {
        return Err(eyre!(
            "Failed to find installed desktop entry for '{}'",
            app_name
        ));
    };

    Ok(AppEntry {
        name: app_name.to_string(),
        url: url.to_string(),
        exec: exec_cmd,
        desktop_file,
        browser: browser.name.clone(),
        kind,
    })
}

fn extract_exec_from_desktop(path: &Path) -> Result<String> {
    let txt = fs::read_to_string(path)?;
    for line in txt.lines() {
        if line.starts_with("Exec=") {
            let cmd = line.trim_start_matches("Exec=").trim().to_string();
            return Ok(cmd);
        }
    }
    Err(eyre!("No Exec= in {}", path.display()))
}

fn save_entry(entry: AppEntry) -> Result<()> {
    let mut reg = load_registry()?;
    reg.apps.insert(entry.name.to_lowercase(), entry.clone());
    let path = registry_path()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(&path, serde_json::to_vec_pretty(&reg)?)?;
    eprintln!("Saved registry: {}", path.display());
    Ok(())
}

fn load_registry() -> Result<Registry> {
    let path = registry_path()?;
    if path.exists() {
        let data = fs::read_to_string(&path)?;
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

fn create_user_desktop_app_with_cached_html(
    browser: &Browser,
    client: &Client,
    app_name: &str,
    url: &str,
    html: &str,
) -> Result<AppEntry> {
    let base = BaseDirs::new().ok_or_else(|| eyre!("No base dirs"))?;
    let home = base.home_dir();
    let profiles_dir = home.join(".config").join("webappopener").join("profiles");
    fs::create_dir_all(&profiles_dir)?;

    let sanitized = sanitize_name(app_name);
    let profile_dir = profiles_dir.join(&sanitized);

    let exec_cmd = format!(
        "{} --user-data-dir={} --no-first-run --no-default-browser-check --class={} --app={}",
        shell_escape(browser.exe.display()),
        shell_escape(profile_dir.display()),
        sanitized,
        url
    );

    let icon_path = try_fetch_site_icon_from_html(client, url, html).ok();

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
            .unwrap_or_else(|| "".to_string())
    );

    let desktop_dir = base.data_dir().join("applications");
    fs::create_dir_all(&desktop_dir)?;
    let desktop_file = desktop_dir.join(format!("wao-{}.desktop", sanitized));
    fs::write(&desktop_file, desktop_contents)?;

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

fn try_fetch_site_icon_from_html(client: &Client, page_url: &str, html: &str) -> Result<PathBuf> {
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
    let bytes = client
        .get(icon_url.as_str())
        .send()
        .wrap_err("GET icon")?
        .error_for_status()
        .wrap_err("icon HTTP status")?
        .bytes()
        .wrap_err("icon body")?;
    let base = BaseDirs::new().ok_or_else(|| eyre!("No base dirs"))?;
    let icons_dir = base.data_dir().join("webappopener").join("icons");
    fs::create_dir_all(&icons_dir)?;
    let name = icon_url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or("icon.png");
    let path = icons_dir.join(name);
    fs::write(&path, &bytes)?;
    Ok(path)
}

fn reexec_as_root(url: &str, app_name: &str, timeout: u64) -> Result<()> {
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
        // Use double quotes for .desktop Exec fields per XDG spec
        // and escape embedded quotes.
        format!("\"{}\"", s.replace('"', "\\\""))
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
