use clap::{Parser, Subcommand};
use eyre::Result;
use tracing::info;

mod app;
mod domain;
mod infra;

use app::install::{CLI_FLAGS, CliFlags};
use app::{install_flow, launch_flow, list_flow, remove_flow};

#[derive(Parser, Debug)]
#[command(name = "waman")]
#[command(about = "Install and launch web apps (PWAs) on Linux")]
#[command(version)]
struct Cli {
    /// Enable verbose output (overrides automatic dev-mode verbosity)
    #[arg(short, long, global = true)]
    verbose: bool,

    /// Non-interactive mode (fail if user input required)
    #[arg(long, global = true)]
    non_interactive: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    Install {
        url: Option<String>,
        #[arg(long, value_name = "SECONDS", default_value_t = 45)]
        timeout: u64,
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        /// Show what would be installed without making changes
        #[arg(long)]
        dry_run: bool,
        /// App URL (required when installing from a local manifest file)
        #[arg(long, value_name = "URL")]
        app_url: Option<String>,
    },
    Launch {
        name: Option<String>,
    },
    List,
    Remove {
        name: Option<String>,
    },
}

/// Initializes tracing with appropriate log level based on CLI arguments.
fn init_tracing(cli: &Cli) {
    use tracing_subscriber::{EnvFilter, fmt};

    let env_dev = std::env::var("WAMAN_DEV")
        .ok()
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    let dev_build = cfg!(debug_assertions);
    let verbose = cli.verbose || env_dev || dev_build;

    let filter = if verbose {
        // Enable debug for our app but suppress html5ever/scraper parser noise
        EnvFilter::new("debug,html5ever=error,selectors=error")
    } else {
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))
    };

    fmt::Subscriber::builder()
        .with_env_filter(filter)
        .with_target(false)
        .with_thread_ids(false)
        .with_file(false)
        .with_line_number(false)
        .with_level(true)
        .init();

    if verbose {
        info!(
            "Verbose mode enabled (dev_build={}, env_dev={}, cli={})",
            dev_build, env_dev, cli.verbose
        );
    }
}

/// Dispatches CLI commands to appropriate handlers.
async fn dispatch_command(command: Commands) -> Result<()> {
    match command {
        Commands::Install {
            url,
            timeout,
            name,
            dry_run,
            app_url,
        } => install_flow(url, timeout, name, dry_run, app_url).await,
        Commands::Launch { name } => launch_flow(name).await,
        Commands::List => list_flow().await,
        Commands::Remove { name } => remove_flow(name).await,
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    color_eyre::install().ok();
    let cli = Cli::parse();
    init_tracing(&cli);

    // Store global flags
    CLI_FLAGS
        .set(CliFlags {
            non_interactive: cli.non_interactive,
        })
        .expect("CLI flags should only be set once");

    // If no subcommand provided, show help
    if let Some(cmd) = cli.command {
        dispatch_command(cmd).await
    } else {
        eprintln!("Usage: waman <COMMAND>");
        eprintln!("\nCommands:");
        eprintln!("  install  Install a web app");
        eprintln!("  launch   Launch an installed web app");
        eprintln!("  list     List installed web apps");
        eprintln!("  remove   Remove an installed web app");
        eprintln!("\nUse --help for more information");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use eyre::Result;
    use tokio::fs;

    use crate::app::install::resolve_install_url;
    use crate::app::launch::build_launch_command;
    use crate::domain::{
        DesktopCandidate, ManifestInfo, desktop_file_matches, upsert_force_list_policy,
    };
    use crate::infra::desktop::{
        exec_from_text, patch_desktop_file, pick_best_candidate, select_desktop_entry,
    };
    use crate::infra::http::parse_manifest_json;
    use crate::infra::{policy_dir_for_browser_name, shell_escape, shlex_split};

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
        use std::time::{SystemTime, UNIX_EPOCH};

        // Create unique temp dir for mock applications
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before UNIX epoch")
            .as_nanos();
        let base_tmp = std::env::temp_dir().join(format!("waman-test-{}", timestamp));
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

        // Cleanup
        let _ = fs::remove_dir_all(&base_tmp).await;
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
        use std::time::{SystemTime, UNIX_EPOCH};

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
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before UNIX epoch")
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("waman-patch-test-{}", timestamp));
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
        let older_time = start
            .checked_sub(Duration::from_secs(5))
            .expect("valid sub");
        let newer_time = start
            .checked_add(Duration::from_secs(5))
            .expect("valid add");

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
        assert!(arr2.iter().any(|it| it["url"] == "https://a.example"));
        assert!(arr2.iter().any(|it| it["url"] == "https://b.example"));
        Ok(())
    }

    // --- shell_escape ---

    #[test]
    fn shell_escape_simple_path() {
        assert_eq!(shell_escape("/usr/bin/chromium"), "/usr/bin/chromium");
    }

    #[test]
    fn shell_escape_with_spaces() {
        assert_eq!(
            shell_escape("C:\\Program Files\\App"),
            "\"C:\\Program Files\\App\""
        );
    }

    #[test]
    fn shell_escape_with_quotes() {
        // Inner double quotes are replaced with single quotes, result is wrapped in double quotes
        let result = shell_escape("path with \"quotes\"");
        assert!(result.starts_with('"'));
        assert!(result.ends_with('"'));
        // Only two double-quote chars (the wrapping ones), no inner ones
        assert_eq!(result.chars().filter(|&c| c == '"').count(), 2);
        assert!(result.contains('\''));
    }

    // --- shlex_split ---

    #[test]
    fn shlex_split_simple() {
        assert_eq!(
            shlex_split("/usr/bin/chromium --app=https://example.com"),
            ["/usr/bin/chromium", "--app=https://example.com"]
        );
    }

    #[test]
    fn shlex_split_single_quoted() {
        assert_eq!(
            shlex_split("echo 'hello world' foo"),
            ["echo", "hello world", "foo"]
        );
    }

    #[test]
    fn shlex_split_double_quoted() {
        assert_eq!(
            shlex_split("echo \"hello world\" foo"),
            ["echo", "hello world", "foo"]
        );
    }

    #[test]
    fn shlex_split_mixed_quotes() {
        assert_eq!(shlex_split("x 'a b' \"c d\" e"), ["x", "a b", "c d", "e"]);
    }

    #[test]
    fn shlex_split_tabs() {
        assert_eq!(shlex_split("chrome\t--app=url"), ["chrome", "--app=url"]);
    }

    // --- exec_from_text ---

    #[test]
    fn exec_from_text_finds_exec() {
        let txt = "[Desktop Entry]\nName=App\nExec=/usr/bin/chromium --app-id=abc\n";
        assert_eq!(
            exec_from_text(txt),
            Some("/usr/bin/chromium --app-id=abc".to_string())
        );
    }

    #[test]
    fn exec_from_text_no_exec() {
        assert_eq!(exec_from_text("[Desktop Entry]\nName=App\n"), None);
    }

    #[test]
    fn exec_from_text_skips_exec_prefix() {
        let txt = "Exec=sh -c 'echo hello'\n";
        assert_eq!(exec_from_text(txt), Some("sh -c 'echo hello'".to_string()));
    }

    // --- resolve_install_url ---

    #[test]
    fn resolve_install_url_uses_start_url() {
        let manifest = ManifestInfo {
            name: Some("Test".into()),
            short_name: None,
            start_url: Some("/app/start".to_string()),
            app_id: None,
        };
        assert_eq!(
            resolve_install_url("https://example.com", Some(&manifest)),
            "https://example.com/app/start"
        );
    }

    #[test]
    fn resolve_install_url_no_manifest() {
        assert_eq!(
            resolve_install_url("https://example.com", None),
            "https://example.com"
        );
    }

    #[test]
    fn resolve_install_url_absolute_start_url() {
        let manifest = ManifestInfo {
            name: Some("Test".into()),
            short_name: None,
            start_url: Some("https://other.com/path".to_string()),
            app_id: None,
        };
        assert_eq!(
            resolve_install_url("https://example.com", Some(&manifest)),
            "https://other.com/path"
        );
    }

    // --- policy_dir_for_browser_name ---

    #[test]
    fn policy_dir_for_chromium() {
        let dir = policy_dir_for_browser_name("Chromium").unwrap();
        assert_eq!(dir, PathBuf::from("/etc/chromium/policies/managed"));
    }

    #[test]
    fn policy_dir_for_google_chrome() {
        let dir = policy_dir_for_browser_name("Google Chrome").unwrap();
        assert_eq!(dir, PathBuf::from("/etc/opt/chrome/policies/managed"));
    }

    #[test]
    fn policy_dir_for_brave() {
        let dir = policy_dir_for_browser_name("Brave").unwrap();
        assert_eq!(dir, PathBuf::from("/etc/brave/policies/managed"));
    }

    #[test]
    fn policy_dir_for_vivaldi() {
        let dir = policy_dir_for_browser_name("Vivaldi").unwrap();
        assert_eq!(dir, PathBuf::from("/etc/vivaldi/policies/managed"));
    }

    #[test]
    fn policy_dir_for_unknown_browser() {
        assert!(policy_dir_for_browser_name("Firefox").is_none());
    }

    // --- build_launch_command ---

    #[test]
    fn build_launch_command_simple() {
        let (exe, args) = build_launch_command("/usr/bin/chromium --app=url").unwrap();
        assert_eq!(exe, "/usr/bin/chromium");
        assert_eq!(args, vec!["--app=url"]);
    }

    #[test]
    fn build_launch_command_empty_exec() {
        assert!(build_launch_command("").is_err());
    }

    // --- parse_manifest_json ---

    #[tokio::test]
    async fn parse_manifest_json_with_name() {
        let json = r#"{"name": "My App", "start_url": "/app"}"#;
        let info = parse_manifest_json(json.to_string()).await.unwrap();
        assert_eq!(info.name.as_deref(), Some("My App"));
        assert_eq!(info.start_url.as_deref(), Some("/app"));
    }

    #[tokio::test]
    async fn parse_manifest_json_with_short_name_only() {
        let json = r#"{"short_name": "App"}"#;
        let info = parse_manifest_json(json.to_string()).await.unwrap();
        assert_eq!(info.short_name.as_deref(), Some("App"));
        assert!(info.name.is_none());
    }

    #[tokio::test]
    async fn parse_manifest_json_missing_name_errors() {
        let json = r#"{"start_url": "/app"}"#;
        assert!(parse_manifest_json(json.to_string()).await.is_err());
    }

    #[tokio::test]
    async fn parse_manifest_json_invalid_json_errors() {
        assert!(parse_manifest_json("not json".to_string()).await.is_err());
    }

    #[tokio::test]
    async fn parse_manifest_json_with_app_id() {
        let json = r#"{"name": "App", "id": "myappid"}"#;
        let info = parse_manifest_json(json.to_string()).await.unwrap();
        assert_eq!(info.app_id.as_deref(), Some("myappid"));
    }
}
