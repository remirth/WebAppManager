use clap::{Parser, Subcommand};
use directories::BaseDirs;
use eyre::{Result, WrapErr, eyre};
use inquire::{Confirm, Select, Text};
use reqwest::Client;
use scraper::{Html, Selector};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::SystemTime;
use std::time::{Duration, Instant};
use tokio::fs;
use tokio::process::{Child, Command};
use tracing::{debug, info};
use url::Url;

mod app;
mod domain;
mod infra;

use domain::{
    AppEntry, AppKind, Browser, DesktopCandidate, ManifestInfo, derive_base_url_from_manifest,
    desktop_file_matches, guess_title_from_html, infer_kind_from_exec, is_likely_manifest_url,
    is_pwa_desktop_filename, normalize_url, sanitize_name, upsert_force_list_policy,
};
use infra::{
    RegistryCache, application_dirs, collect_desktop_candidates, download_icon_png,
    fetch_page_html, http_client, make_user_agent,
};

#[derive(Parser, Debug)]
#[command(name = "WebAppOpener")]
#[command(about = "Install and launch web apps (PWAs) on Linux")]
#[command(version)]
#[allow(clippy::struct_excessive_bools)]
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

    let env_dev = std::env::var("WAO_DEV")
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

/// Global CLI flags accessible throughout the application.
static CLI_FLAGS: std::sync::OnceLock<CliFlags> = std::sync::OnceLock::new();

/// Stores global CLI flags for access during execution.
#[derive(Debug, Clone, Copy)]
struct CliFlags {
    non_interactive: bool,
}

/// Dispatches CLI commands to appropriate handlers.
async fn dispatch_command(command: Commands) -> Result<()> {
    match command {
        Commands::Install {
            url,
            timeout,
            name,
            dry_run,
        } => install_flow(url, timeout, name, dry_run).await,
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
        eprintln!("Usage: wao <COMMAND>");
        eprintln!("\nCommands:");
        eprintln!("  install  Install a web app");
        eprintln!("  launch   Launch an installed web app");
        eprintln!("  list     List installed web apps");
        eprintln!("  remove   Remove an installed web app");
        eprintln!("\nUse --help for more information");
        Ok(())
    }
}

/// Collects initial inputs for installation.
fn collect_install_inputs(url_opt: Option<String>) -> Result<(String, String)> {
    let url_input = match require_input(url_opt, "URL")? {
        Some(u) => u,
        None => Text::new("Enter URL to install:").prompt()?,
    };
    let url = normalize_url(&url_input);
    debug!("Install requested for URL: {}", url);
    Ok((url_input, url))
}

/// Discovers manifest through multiple methods concurrently.
async fn discover_manifest(client: &Client, url: &str, html: &str) -> (Option<ManifestInfo>, bool) {
    // Run both discovery methods concurrently
    let html_discovery = discover_manifest_from_html(client, url, html);
    let default_fetch = try_fetch_default_manifest(client, url);

    // Use tokio::join! to run both concurrently and get results
    let (html_result, default_result) = tokio::join!(html_discovery, default_fetch);

    // Track which method succeeded before consuming results
    let html_succeeded = html_result.is_ok();

    // Prefer HTML discovery result, fall back to default
    let manifest = html_result.ok().or_else(|| default_result.ok());
    let has_manifest = manifest.is_some();

    if has_manifest {
        debug!(
            "Manifest detected via {}",
            if html_succeeded {
                "HTML discovery"
            } else {
                "default path"
            }
        );
    } else {
        debug!("No manifest detected via either method");
    }

    (manifest, has_manifest)
}

/// Handles manual manifest URL input when auto-discovery fails.
async fn handle_manual_manifest_input(
    client: &Client,
    browser: &Browser,
    url: &str,
    name_opt: Option<String>,
    cache: &RegistryCache,
) -> Result<Option<(ManifestInfo, Option<String>)>> {
    eprintln!("\nNo manifest found automatically.");

    let manifest_url = Text::new("Manifest URL (press Enter to skip):")
        .with_initial_value(&format!("{}/manifest.json", url.trim_end_matches('/')))
        .prompt()?;

    if manifest_url.is_empty() {
        return Ok(None);
    }

    match try_fetch_manifest_directly(client, &manifest_url).await {
        Ok(m) => {
            eprintln!("Manifest fetched successfully!");
            let name_override = m.name.clone();
            Ok(Some((m, name_override)))
        }
        Err(e) => {
            eprintln!("Could not fetch manifest: {e}");
            eprintln!(
                "Manifest may require authentication. Proceeding with manual installation...\n"
            );

            if let Some(entry) = manual_install_flow(browser, url, name_opt.as_deref()).await? {
                cache.save_entry(entry).await;
                eprintln!("Done.");
                Ok(None) // Signal completion
            } else {
                // Manual install didn't find desktop file, prompt for app name
                let manual_name = name_opt.unwrap_or_else(|| {
                    Text::new("App name:")
                        .with_initial_value(url)
                        .prompt()
                        .unwrap_or_else(|_| url.to_string())
                });
                if let Some(entry) =
                    prompt_manual_install_options(browser, url, &manual_name, client).await?
                {
                    cache.save_entry(entry).await;
                    eprintln!("Done.");
                    Ok(None) // Signal completion
                } else {
                    Ok(None) // Signal completion
                }
            }
        }
    }
}

/// Resolves the app name from manifest, override, or HTML.
async fn resolve_app_name(
    manifest: Option<&ManifestInfo>,
    app_name_override: Option<&str>,
    html: &str,
    url: &str,
    name_opt: Option<String>,
) -> Result<String> {
    // If name is provided via CLI, use it directly
    if let Some(name) = name_opt {
        debug!("Using provided app name: {}", name);
        return Ok(name);
    }

    // Calculate the suggested name
    let suggested = if let Some(name) = app_name_override {
        name.to_string()
    } else if let Some(m) = manifest {
        // Try name/short_name first, then extract from HTML
        if let Some(name) = m.name.clone().or_else(|| m.short_name.clone()) {
            name
        } else {
            guess_title_from_html(html.to_string())
                .await
                .unwrap_or_else(|| url.to_string())
        }
    } else {
        guess_title_from_html(html.to_string())
            .await
            .unwrap_or_else(|| url.to_string())
    };

    // Check if we can prompt (have TTY and not in non-interactive mode)
    let can_prompt = !is_non_interactive() && std::io::stdin().is_terminal();

    if can_prompt {
        // Interactive mode - prompt for confirmation/editing
        let app_name = Text::new("App name:")
            .with_initial_value(&suggested)
            .prompt()?;
        debug!("Resolved app name: {}", app_name);
        Ok(app_name)
    } else {
        // Non-interactive mode or no TTY - use suggested name directly
        debug!("Auto-using suggested app name: {}", suggested);
        Ok(suggested)
    }
}

/// Checks for existing installation and offers to reuse.
async fn check_existing_installation(
    app_name: &str,
    url: &str,
    browser: &Browser,
    cache: &RegistryCache,
) -> Result<Option<AppEntry>> {
    if let Some(existing) = scan_existing_desktop(app_name, url).await {
        eprintln!(
            "An existing desktop entry for '{}' was found: {}",
            app_name,
            existing.display()
        );

        // Check if we can prompt (interactive mode with TTY)
        let can_prompt = !is_non_interactive() && std::io::stdin().is_terminal();
        let should_reinstall = if can_prompt {
            Confirm::new("Reinstall it anyway?")
                .with_default(false)
                .prompt()?
        } else {
            // Non-interactive or no TTY: default to reinstalling since user explicitly ran install
            eprintln!("Non-interactive mode: proceeding with reinstall");
            true
        };

        if !should_reinstall {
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
            cache.save_entry(entry.clone()).await;
            eprintln!("Reused existing installation.");
            eprintln!("Done.");
            return Ok(Some(entry));
        }
    }
    Ok(None)
}

/// Resolves the install URL from manifest `start_url`.
fn resolve_install_url(url: &str, manifest: Option<&ManifestInfo>) -> String {
    if let Some(m) = manifest
        && let Some(start_url) = &m.start_url
        && let Ok(base) = Url::parse(url)
    {
        if let Ok(resolved) = base.join(start_url) {
            debug!("Using manifest start_url: {}", resolved);
            return resolved.to_string();
        }
        debug!("Failed to resolve start_url, using base URL");
    }
    url.to_string()
}

/// Prompts user about policy duplicates and returns true to proceed.
fn confirm_policy_duplicates(dups: &[(PathBuf, usize)]) -> Result<bool> {
    eprintln!("Found existing policy entries for this URL in:");
    for (p, count) in dups {
        eprintln!(
            " - {} ({} match{})",
            p.display(),
            count,
            if *count == 1 { "" } else { "es" }
        );
    }

    // Check if we can prompt (interactive mode with TTY)
    let can_prompt = !is_non_interactive() && std::io::stdin().is_terminal();
    if !can_prompt {
        // Non-interactive or no TTY: proceed automatically
        eprintln!("Non-interactive mode: proceeding with reinstall automatically");
        return Ok(true);
    }

    Ok(Confirm::new("Proceed with reinstall via managed policy?")
        .with_default(true)
        .prompt()?)
}

/// Checks for and handles policy duplicates.
async fn check_and_handle_duplicates(browser: &Browser, install_url: &str) -> Result<()> {
    if let Some(dir) = &browser.policy_dir {
        let dups = find_policy_duplicates(dir, install_url).await?;
        if !dups.is_empty() && !confirm_policy_duplicates(&dups)? {
            return Err(eyre!("User cancelled managed install"));
        }
    }
    Ok(())
}

/// Resolves the managed app name from manifest or falls back to provided name.
fn resolve_managed_name(app_name: &str, manifest: Option<&ManifestInfo>) -> String {
    let managed_name = manifest
        .and_then(|m| m.name.clone().or(m.short_name.clone()))
        .unwrap_or_else(|| app_name.to_string());

    if managed_name != app_name {
        eprintln!(
            "Managed install uses manifest name '{managed_name}'; overriding provided name '{app_name}'."
        );
    }
    managed_name
}

/// Performs managed policy installation.
async fn perform_managed_install(
    browser: &Browser,
    app_name: &str,
    install_url: &str,
    manifest: Option<&ManifestInfo>,
    timeout_secs: u64,
    cache: &RegistryCache,
) -> Result<AppEntry> {
    eprintln!("Valid manifest found. Installing via managed policy (WebAppInstallForceList).");
    debug!(
        "Proceeding with managed install and waiting up to {}s",
        timeout_secs
    );

    check_and_handle_duplicates(browser, install_url).await?;

    let app_id = manifest.and_then(|m| m.app_id.as_deref());
    write_managed_policy(browser, install_url, app_id).await?;

    let browser_child = if is_browser_running(browser) {
        eprintln!("Browser is already running; policy will be picked up automatically.");
        None
    } else {
        Some(spawn_managed_browser(browser)?)
    };

    let managed_name = resolve_managed_name(app_name, manifest);

    let entry = finalize_after_install(FinalizeContext {
        browser,
        app_name: &managed_name,
        url: install_url,
        kind: AppKind::ManagedPwa,
        user_desktop: None,
        timeout: Duration::from_secs(timeout_secs),
        browser_child,
        expected_app_id: manifest.and_then(|m| m.app_id.as_deref()),
    })
    .await?;

    cache.save_entry(entry.clone()).await;
    Ok(entry)
}

/// Handles elevation request for managed install.
async fn handle_managed_elevation(
    browser: &Browser,
    url: &str,
    app_name: &str,
    timeout_secs: u64,
    html: &str,
    client: &Client,
    cache: &RegistryCache,
) -> Result<()> {
    let Some(dir) = browser.policy_dir.as_ref() else {
        return Err(eyre!("No policy directory configured"));
    };

    eprintln!(
        "Managed install requires root write access to {}",
        dir.display()
    );
    debug!("Policy dir not writable: {}", dir.display());

    // Check if we can prompt (interactive mode with TTY)
    let can_prompt = !is_non_interactive() && std::io::stdin().is_terminal();
    if can_prompt {
        let consent = Confirm::new("Elevate privileges now to proceed with managed install?")
            .with_default(true)
            .prompt()?;

        if consent {
            reexec_as_root(url, app_name, timeout_secs).await?;
            return Ok(());
        }

        // Offer fallback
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
            debug!("Creating per-user desktop entry");
            let entry =
                create_user_desktop_app_with_cached_html(browser, client, app_name, url, html)
                    .await?;
            cache.save_entry(entry).await;
        } else {
            return Err(eyre!(
                "Managed install requested but root access not granted; user chose to exit."
            ));
        }
    } else {
        // Non-interactive or no TTY: automatically fall back to per-user install
        eprintln!(
            "Non-interactive mode: falling back to per-user --app desktop entry (no root required)."
        );
        debug!("Creating per-user desktop entry");
        let entry =
            create_user_desktop_app_with_cached_html(browser, client, app_name, url, html).await?;
        cache.save_entry(entry).await;
    }

    Ok(())
}

/// Performs fallback --app installation.
async fn perform_fallback_install(
    browser: &Browser,
    client: &Client,
    app_name: &str,
    url: &str,
    html: &str,
    has_manifest: bool,
    cache: &RegistryCache,
) -> Result<AppEntry> {
    if has_manifest {
        eprintln!(
            "Manifest found, but cannot write managed policy (no root or no policy dir). Falling back to per-user --app desktop entry."
        );
    } else {
        eprintln!("No manifest found. Creating per-user --app desktop entry.");
    }
    debug!("Creating per-user desktop entry");

    let entry =
        create_user_desktop_app_with_cached_html(browser, client, app_name, url, html).await?;
    cache.save_entry(entry.clone()).await;
    Ok(entry)
}

/// Context for installation execution.
struct InstallContext<'a> {
    browser: &'a Browser,
    client: &'a Client,
    app_name: &'a str,
    url: &'a str,
    html: &'a str,
    manifest: Option<&'a ManifestInfo>,
    has_manifest: bool,
    timeout_secs: u64,
    cache: &'a RegistryCache,
}

/// Executes the appropriate installation method based on manifest and permissions.
async fn execute_installation(ctx: InstallContext<'_>) -> Result<()> {
    if ctx.has_manifest && ctx.browser.policy_dir.is_some() {
        let install_url = resolve_install_url(ctx.url, ctx.manifest);

        if can_write_policy(ctx.browser).await {
            perform_managed_install(
                ctx.browser,
                ctx.app_name,
                &install_url,
                ctx.manifest,
                ctx.timeout_secs,
                ctx.cache,
            )
            .await?;
        } else {
            handle_managed_elevation(
                ctx.browser,
                ctx.url,
                ctx.app_name,
                ctx.timeout_secs,
                ctx.html,
                ctx.client,
                ctx.cache,
            )
            .await?;
        }
    } else {
        perform_fallback_install(
            ctx.browser,
            ctx.client,
            ctx.app_name,
            ctx.url,
            ctx.html,
            ctx.has_manifest,
            ctx.cache,
        )
        .await?;
    }
    Ok(())
}

/// State for manifest discovery during installation.
struct ManifestDiscoveryState<'a> {
    manifest: &'a mut Option<ManifestInfo>,
    has_manifest: &'a mut bool,
    app_name_override: &'a mut Option<String>,
}

/// Handles manual manifest flow when auto-discovery fails.
async fn handle_manual_flow(
    client: &Client,
    browser: &Browser,
    url: &str,
    name_opt: Option<String>,
    state: &mut ManifestDiscoveryState<'_>,
    cache: &RegistryCache,
) -> Result<bool> {
    if *state.has_manifest || !url.is_empty() {
        return Ok(false);
    }

    if let Some((m, name_override)) =
        handle_manual_manifest_input(client, browser, url, name_opt, cache).await?
    {
        *state.manifest = Some(m);
        *state.has_manifest = true;
        *state.app_name_override = name_override;
        Ok(false)
    } else {
        if state.manifest.is_none() && url.is_empty() {
            eprintln!(
                "Skipping manifest. Will create desktop shortcut with provided information..."
            );
        }
        Ok(true)
    }
}

/// Checks if running in non-interactive mode.
fn is_non_interactive() -> bool {
    CLI_FLAGS.get().is_some_and(|f| f.non_interactive)
}

/// Requires input in non-interactive mode, returning an error if not provided.
///
/// This function validates that required input is present when running in non-interactive mode.
/// In interactive mode, it returns None to signal that the caller should prompt the user.
fn require_input<T>(value: Option<T>, name: &str) -> Result<Option<T>> {
    match value {
        Some(v) => Ok(Some(v)),
        None if is_non_interactive() => Err(eyre!(
            "--non-interactive mode: {} must be provided via CLI argument",
            name
        )),
        None => Ok(None),
    }
}

async fn install_flow(
    url_opt: Option<String>,
    timeout_secs: u64,
    name_opt: Option<String>,
    dry_run: bool,
) -> Result<()> {
    // Phase 1-3: Setup
    let (_url_input, url) = collect_install_inputs(url_opt)?;
    let browser = detect_browser()
        .await?
        .ok_or_else(|| eyre!("No supported Chromium-based browser found"))?;
    eprintln!(
        "Using browser: {} ({})",
        browser.name,
        browser.exe.display()
    );
    let ua = make_user_agent(&browser).await;
    let client = http_client(&ua);

    // Check if URL is a direct manifest URL
    let (html, manifest_opt, base_url) = if is_likely_manifest_url(&url) {
        handle_manifest_url(&client, &url).await?
    } else {
        // Standard HTML page path
        let html = fetch_install_html(&client, &url).await;
        (html, None, url.clone())
    };

    // Phase 4-9: Complete the installation process with discovered manifest
    let input = InstallationInput {
        base_url,
        html,
        manifest_opt,
    };
    let options = InstallationOptions {
        name_opt,
        dry_run,
        timeout_secs,
    };
    complete_installation(client, browser, input, options).await
}

/// Discovers manifest and handles manual flow.
async fn discover_and_handle_manual_flow(
    client: &Client,
    browser: &Browser,
    base_url: &str,
    html: &str,
    manifest_opt: Option<ManifestInfo>,
    name_opt: Option<String>,
    cache: &RegistryCache,
) -> Result<Option<(Option<ManifestInfo>, bool, Option<String>)>> {
    let (mut manifest, mut has_manifest): (Option<ManifestInfo>, bool) =
        if let Some(m) = manifest_opt {
            (Some(m), true)
        } else {
            discover_manifest(client, base_url, html).await
        };
    let mut app_name_override: Option<String> = None;

    let mut state = ManifestDiscoveryState {
        manifest: &mut manifest,
        has_manifest: &mut has_manifest,
        app_name_override: &mut app_name_override,
    };
    if handle_manual_flow(client, browser, base_url, name_opt, &mut state, cache).await? {
        return Ok(None); // Signal completion
    }

    Ok(Some((manifest, has_manifest, app_name_override)))
}

/// Validates installation preconditions and returns app name if valid.
/// Returns Ok(None) if the installation should be aborted.
async fn validate_and_resolve_app_name(
    manifest: Option<&ManifestInfo>,
    html: &str,
    app_name_override: Option<&String>,
    base_url: &str,
    name_opt: Option<String>,
    browser: &Browser,
    cache: &RegistryCache,
) -> Result<Option<String>> {
    // Check if both manifest and HTML fetching failed - handle no-data case
    if manifest.is_none() && html.is_empty() && app_name_override.is_none() {
        if handle_no_data_installation(browser, cache).await? {
            return Ok(None);
        }
        // User chose to exit
        return Ok(None);
    }

    let app_name = resolve_app_name(
        manifest,
        app_name_override.map(String::as_str),
        html,
        base_url,
        name_opt,
    )
    .await?;

    if check_existing_installation(&app_name, base_url, browser, cache)
        .await?
        .is_some()
    {
        return Ok(None);
    }

    Ok(Some(app_name))
}

/// Handles the case when neither manifest nor HTML could be fetched.
/// Returns true if the flow should exit after this handling.
async fn handle_no_data_installation(_browser: &Browser, cache: &RegistryCache) -> Result<bool> {
    eprintln!("\n⚠️  Could not fetch manifest or page content.");
    eprintln!("   This may be due to authentication requirements or bot protection.");
    eprintln!("   Try providing the manifest URL directly or use a different URL.");

    // Save an empty entry to indicate we tried
    cache.flush().await?;
    Ok(true)
}

/// Input data for installation completion.
struct InstallationInput {
    base_url: String,
    html: String,
    manifest_opt: Option<ManifestInfo>,
}

/// Options for installation completion.
struct InstallationOptions {
    name_opt: Option<String>,
    dry_run: bool,
    timeout_secs: u64,
}

/// Completes the installation process after manifest discovery.
async fn complete_installation(
    client: Client,
    browser: Browser,
    input: InstallationInput,
    options: InstallationOptions,
) -> Result<()> {
    let cache = RegistryCache::load().await?;

    // Phase 4-5: Manifest discovery and manual flow
    let Some((manifest, has_manifest, app_name_override)) = discover_and_handle_manual_flow(
        &client,
        &browser,
        &input.base_url,
        &input.html,
        input.manifest_opt,
        options.name_opt.clone(),
        &cache,
    )
    .await?
    else {
        cache.flush().await?;
        return Ok(());
    };

    // Phase 6-8: Validation and app name resolution
    let Some(app_name) = validate_and_resolve_app_name(
        manifest.as_ref(),
        &input.html,
        app_name_override.as_ref(),
        &input.base_url,
        options.name_opt,
        &browser,
        &cache,
    )
    .await?
    else {
        cache.flush().await?;
        return Ok(());
    };

    // Phase 9: Installation
    if options.dry_run {
        print_dry_run_info(
            &input.base_url,
            &app_name,
            &browser,
            manifest.as_ref(),
            options.timeout_secs,
        );
        return Ok(());
    }

    execute_installation(InstallContext {
        browser: &browser,
        client: &client,
        app_name: &app_name,
        url: &input.base_url,
        html: &input.html,
        manifest: manifest.as_ref(),
        has_manifest,
        timeout_secs: options.timeout_secs,
        cache: &cache,
    })
    .await?;

    cache.flush().await?;
    eprintln!("Done.");
    Ok(())
}

/// Prints dry-run information for installation.
fn print_dry_run_info(
    base_url: &str,
    app_name: &str,
    browser: &Browser,
    manifest: Option<&ManifestInfo>,
    timeout_secs: u64,
) {
    eprintln!("\n[DRY RUN] Would perform the following actions:");
    eprintln!("  URL: {base_url}");
    eprintln!("  App name: {app_name}");
    eprintln!("  Browser: {} ({})", browser.name, browser.exe.display());
    if let Some(m) = manifest {
        eprintln!(
            "  Manifest: found (name: {:?}, start_url: {:?})",
            m.name, m.start_url
        );
    } else {
        eprintln!("  Manifest: not found");
    }
    eprintln!("  Timeout: {timeout_secs} seconds");
    eprintln!("\n  Actions:");
    eprintln!("    - Create desktop entry in ~/.local/share/applications/");
    eprintln!("    - Save entry to registry");
    eprintln!("\n  No changes were made (dry run mode).");
}

/// Handles direct manifest URL installation path.
/// Returns (`html_content`, manifest, `base_url`) where html is empty for manifest URLs.
async fn handle_manifest_url(
    client: &Client,
    url: &str,
) -> Result<(String, Option<ManifestInfo>, String)> {
    let manifest_url = url.to_string();
    let manifest_info = try_fetch_manifest_directly(client, &manifest_url)
        .await
        .wrap_err("Failed to fetch manifest from the provided URL")?;

    // Validate the manifest has required fields
    if manifest_info.name.is_none() && manifest_info.short_name.is_none() {
        return Err(eyre!(
            "Invalid manifest: missing required 'name' or 'short_name' field"
        ));
    }

    // Derive the base application URL
    let derived_url =
        derive_base_url_from_manifest(&manifest_url, manifest_info.start_url.as_deref())
            .ok_or_else(|| {
                eyre!("Could not determine base application URL from manifest location")
            })?;

    eprintln!("Detected direct manifest URL");
    eprintln!("  Manifest: {manifest_url}");
    eprintln!("  Base URL: {derived_url}");

    Ok((String::new(), Some(manifest_info), derived_url))
}

/// Fetches HTML for install, with error handling.
async fn fetch_install_html(client: &Client, url: &str) -> String {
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

/// Resolves which app to launch, prompting user if needed.
fn resolve_app_to_launch(name_opt: Option<String>, cache: &RegistryCache) -> Result<String> {
    if let Some(n) = name_opt {
        Ok(n)
    } else {
        let apps = cache.get_all();
        if apps.is_empty() {
            return Err(eyre!("No apps installed."));
        }
        let options: Vec<_> = apps.into_iter().map(|a| a.name).collect();
        Ok(Select::new("Select app to launch:", options).prompt()?)
    }
}

/// Builds launch command parts from exec string.
fn build_launch_command(exec: &str) -> Result<(String, Vec<String>)> {
    let parts = shlex_split(exec);
    let exe = parts
        .first()
        .ok_or_else(|| eyre!("Malformed exec command"))?
        .clone();
    let args = parts.iter().skip(1).cloned().collect::<Vec<_>>();
    Ok((exe, args))
}

async fn launch_flow(name_opt: Option<String>) -> Result<()> {
    let cache = RegistryCache::load().await?;
    let name = resolve_app_to_launch(name_opt, &cache)?;

    let Some(app) = cache.get(&name) else {
        return Err(eyre!("App not found: {}", name));
    };

    eprintln!("Launching {}", app.name);
    debug!("Exec command: {}", app.exec);

    let (exe, args) = build_launch_command(&app.exec)?;
    let status = Command::new(exe).args(args).spawn()?.wait().await?;

    if !status.success() {
        return Err(eyre!("Launch failed with status {}", status));
    }
    Ok(())
}

async fn list_flow() -> Result<()> {
    let cache = RegistryCache::load().await?;
    let apps = cache.get_all();
    if apps.is_empty() {
        println!("No apps installed.");
        return Ok(());
    }
    for app in apps {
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

/// Resolves which app to remove, prompting user if needed.
fn resolve_app_to_remove(name_opt: Option<String>, cache: &RegistryCache) -> Result<String> {
    if let Some(n) = name_opt {
        Ok(n)
    } else {
        let apps = cache.get_all();
        if apps.is_empty() {
            return Err(eyre!("No apps installed."));
        }
        let options: Vec<_> = apps.into_iter().map(|a| a.name).collect();
        Ok(Select::new("Select app to remove:", options).prompt()?)
    }
}

/// Reports the result of policy URL removal.
fn report_policy_removal(changed: usize, dir: &Path) {
    if changed > 0 {
        eprintln!(
            "Removed policy entry for URL ({} file{} updated)",
            changed,
            if changed == 1 { "" } else { "s" }
        );
    } else {
        debug!(
            "No matching policy entries found to remove in {}",
            dir.display()
        );
    }
}

/// Attempts to remove policy URL for a managed PWA.
async fn remove_managed_policy(entry: &AppEntry) {
    if !matches!(entry.kind, AppKind::ManagedPwa) {
        return;
    }

    let Some(dir) = policy_dir_for_browser_name(&entry.browser) else {
        debug!("No known policy dir for browser: {}", entry.browser);
        return;
    };

    match remove_policy_url(&dir, &entry.url).await {
        Ok(changed) => report_policy_removal(changed, &dir),
        Err(e) => eprintln!("Warning: failed to update managed policy: {e}"),
    }
}

async fn remove_flow(name_opt: Option<String>) -> Result<()> {
    let cache = RegistryCache::load().await?;
    let name = resolve_app_to_remove(name_opt, &cache)?;

    let Some(entry) = cache.remove(&name).await else {
        return Err(eyre!("App not found"));
    };

    // Remove managed policy if applicable (before consuming desktop_file)
    remove_managed_policy(&entry).await;

    // Remove desktop file
    if let Some(df) = entry.desktop_file {
        debug!("Removing desktop file: {}", df.display());
        let _ = fs::remove_file(df).await;
    }

    // Save updated registry
    cache.flush().await?;
    println!("Removed {}", entry.name);
    Ok(())
}

/// Parses manifest JSON into `ManifestInfo`.
/// Parses manifest JSON asynchronously to avoid blocking the runtime.
async fn parse_manifest_json(json: String) -> Result<ManifestInfo> {
    // Use spawn_blocking for CPU-intensive JSON parsing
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

/// Extracts manifest URL from HTML document asynchronously.
/// Uses `spawn_blocking` to avoid blocking the async runtime during HTML parsing.
async fn extract_manifest_url(html: String, page_url: String) -> Result<String> {
    tokio::task::spawn_blocking(move || {
        let doc = Html::parse_document(&html);
        let sel = Selector::parse(r#"link[rel="manifest"]"#).unwrap();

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

async fn discover_manifest_from_html(
    client: &Client,
    page_url: &str,
    html: &str,
) -> Result<ManifestInfo> {
    // Clone strings for async operations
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

    // Use async JSON parsing to avoid blocking
    parse_manifest_json(resp).await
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

    // Use async JSON parsing to avoid blocking
    parse_manifest_json(resp).await
}

/// Gets the default browser from xdg-settings.
fn get_xdg_default_browser() -> Option<String> {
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
        debug!("xdg default browser: {}", d);
    }

    default
}

/// Browser definition for concurrent checking.
#[derive(Clone)]
struct BrowserDef {
    name: &'static str,
    exe_name: &'static str,
    fallback_path: &'static str,
    policy_dir: &'static str,
}

/// Browser definitions in preference order.
const BROWSER_DEFINITIONS: &[BrowserDef] = &[
    BrowserDef {
        name: "Chromium",
        exe_name: "chromium",
        fallback_path: "/usr/bin/chromium",
        policy_dir: "/etc/chromium/policies/managed",
    },
    BrowserDef {
        name: "Chromium (browser)",
        exe_name: "chromium-browser",
        fallback_path: "/usr/bin/chromium-browser",
        policy_dir: "/etc/chromium/policies/managed",
    },
    BrowserDef {
        name: "Google Chrome",
        exe_name: "google-chrome",
        fallback_path: "/usr/bin/google-chrome",
        policy_dir: "/etc/opt/chrome/policies/managed",
    },
    BrowserDef {
        name: "Google Chrome (stable)",
        exe_name: "google-chrome-stable",
        fallback_path: "/usr/bin/google-chrome-stable",
        policy_dir: "/etc/opt/chrome/policies/managed",
    },
    BrowserDef {
        name: "Google Chrome (beta)",
        exe_name: "google-chrome-beta",
        fallback_path: "/usr/bin/google-chrome-beta",
        policy_dir: "/etc/opt/chrome/policies/managed",
    },
    BrowserDef {
        name: "Google Chrome (unstable)",
        exe_name: "google-chrome-unstable",
        fallback_path: "/usr/bin/google-chrome-unstable",
        policy_dir: "/etc/opt/chrome/policies/managed",
    },
    BrowserDef {
        name: "Brave",
        exe_name: "brave-browser",
        fallback_path: "/usr/bin/brave-browser",
        policy_dir: "/etc/brave/policies/managed",
    },
    BrowserDef {
        name: "Vivaldi",
        exe_name: "vivaldi-stable",
        fallback_path: "/usr/bin/vivaldi-stable",
        policy_dir: "/etc/vivaldi/policies/managed",
    },
    BrowserDef {
        name: "Microsoft Edge",
        exe_name: "microsoft-edge",
        fallback_path: "/usr/bin/microsoft-edge",
        policy_dir: "/etc/opt/microsoft/edge/policies/managed",
    },
    BrowserDef {
        name: "Microsoft Edge (msedge)",
        exe_name: "msedge",
        fallback_path: "/usr/bin/msedge",
        policy_dir: "/etc/opt/edge/policies/managed",
    },
    BrowserDef {
        name: "Opera",
        exe_name: "opera",
        fallback_path: "/usr/bin/opera",
        policy_dir: "/etc/opera/policies/managed",
    },
    BrowserDef {
        name: "Opera (stable)",
        exe_name: "opera-stable",
        fallback_path: "/usr/bin/opera-stable",
        policy_dir: "/etc/opera/policies/managed",
    },
    BrowserDef {
        name: "Iridium",
        exe_name: "iridium-browser",
        fallback_path: "/usr/bin/iridium-browser",
        policy_dir: "/etc/iridium-browser/policies/managed",
    },
    BrowserDef {
        name: "Yandex Browser",
        exe_name: "yandex-browser",
        fallback_path: "/usr/bin/yandex-browser",
        policy_dir: "/etc/yandex-browser/policies/managed",
    },
];

/// Checks a single browser definition.
fn check_browser(def: &BrowserDef) -> Option<Browser> {
    let exe = which::which(def.exe_name).unwrap_or_else(|_| PathBuf::from(def.fallback_path));

    if exe.exists() {
        Some(Browser {
            name: def.name.to_string(),
            exe,
            policy_dir: Some(PathBuf::from(def.policy_dir)),
        })
    } else {
        None
    }
}

/// Creates browser candidates list concurrently.
async fn create_browser_candidates() -> Vec<Browser> {
    // Spawn all browser checks concurrently
    let handles: Vec<_> = BROWSER_DEFINITIONS
        .iter()
        .map(|def| {
            let def = def.clone();
            tokio::task::spawn_blocking(move || check_browser(&def))
        })
        .collect();

    // Collect results (order is preserved from input)
    let mut candidates = Vec::new();
    for handle in handles {
        if let Ok(Some(browser)) = handle.await {
            candidates.push(browser);
        }
    }

    candidates
}

/// Selects browser based on xdg default preference.
fn select_by_xdg_default(candidates: &[Browser], default: &str) -> Option<Browser> {
    let def_l = default.to_lowercase();

    if def_l.contains("chrome") {
        return candidates
            .iter()
            .find(|b| b.name.contains("Chrome"))
            .cloned();
    }

    if def_l.contains("chromium") {
        return candidates
            .iter()
            .find(|b| b.name.contains("Chromium"))
            .cloned();
    }

    if def_l.contains("brave") {
        return candidates
            .iter()
            .find(|b| b.name.contains("Brave"))
            .cloned();
    }

    if def_l.contains("vivaldi") {
        return candidates
            .iter()
            .find(|b| b.name.contains("Vivaldi"))
            .cloned();
    }

    None
}

/// Selects browser by preference order.
fn select_by_preference(candidates: &[Browser]) -> Option<Browser> {
    let preferences = [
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
    ];

    for pref in preferences {
        if let Some(b) = candidates.iter().find(|b| b.name == pref) {
            return Some(b.clone());
        }
    }

    candidates.first().cloned()
}

async fn detect_browser() -> Result<Option<Browser>> {
    let default = get_xdg_default_browser();
    let candidates = create_browser_candidates().await;

    if candidates.is_empty() {
        return Ok(None);
    }

    // Try to match xdg default browser
    if let Some(def) = default
        && let Some(browser) = select_by_xdg_default(&candidates, &def)
    {
        return Ok(Some(browser));
    }

    // Fall back to preference order
    Ok(select_by_preference(&candidates))
}

async fn can_write_policy(browser: &Browser) -> bool {
    if let Some(dir) = &browser.policy_dir {
        // Try to create the directory if it doesn't exist; if this fails with
        // permission denied, we know elevation is required.
        if fs::create_dir_all(dir).await.is_err() {
            debug!("create_dir_all failed for policy dir: {}", dir.display());
            return false;
        }
        // Try to write a temp file to verify actual write permission
        let test_path = dir.join(".wao-permcheck.tmp");
        match fs::write(&test_path, b"{}").await {
            Ok(()) => {
                let _ = fs::remove_file(&test_path).await;
                debug!("Policy dir writable: {}", dir.display());
                true
            }
            Err(e) => {
                debug!("Policy dir not writable ({}): {}", dir.display(), e);
                false
            }
        }
    } else {
        false
    }
}

async fn write_managed_policy(browser: &Browser, url: &str, app_id: Option<&str>) -> Result<()> {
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
    let merged: String = upsert_force_list_policy(existing_text.as_deref(), url, app_id)?;
    fs::write(&policy_file, merged.as_bytes())
        .await
        .wrap_err("write policy file")?;
    eprintln!("Updated policy: {}", policy_file.display());
    debug!("Policy JSON: {}", merged);

    Ok(())
}

/// Spawns a headless browser to trigger policy application.
fn spawn_managed_browser(browser: &Browser) -> Result<Child> {
    debug!(
        "Spawning browser to apply policy: {}",
        browser.exe.display()
    );
    Command::new(&browser.exe)
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .wrap_err("spawn browser to apply policy")
}

/// Checks whether a browser instance is already running by scanning /proc.
fn is_browser_running(browser: &Browser) -> bool {
    let Some(exe_name) = browser.exe.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let comm_path = entry.path().join("comm");
            if let Ok(comm) = std::fs::read_to_string(&comm_path)
                && comm.trim() == exe_name
            {
                debug!("Browser already running: {}", exe_name);
                return true;
            }
        }
    }
    false
}

/// Polls for desktop files until timeout or match found.
async fn poll_for_desktop_file(
    app_dirs: &[PathBuf],
    app_name: &str,
    url: &str,
    expected_app_id: Option<&str>,
    timeout: Duration,
    start_time: SystemTime,
) -> Option<PathBuf> {
    use indicatif::{ProgressBar, ProgressStyle};

    let deadline = Instant::now() + timeout;
    let pb = ProgressBar::new_spinner();
    let style = ProgressStyle::with_template("{spinner} {msg}")
        .unwrap()
        .tick_chars("-\\|/ ");
    pb.set_style(style);
    pb.set_message("Waiting for desktop entry in application dirs".to_string());
    pb.enable_steady_tick(Duration::from_millis(120));

    while Instant::now() < deadline {
        pb.tick();

        if let Some(found) =
            try_select_desktop(app_dirs, app_name, url, expected_app_id, start_time, &pb).await
        {
            pb.finish_and_clear();
            return Some(found);
        }

        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    pb.finish_and_clear();
    None
}

/// Attempts a single scan and selection of desktop file.
async fn try_select_desktop(
    app_dirs: &[PathBuf],
    app_name: &str,
    url: &str,
    expected_app_id: Option<&str>,
    start_time: SystemTime,
    pb: &indicatif::ProgressBar,
) -> Option<PathBuf> {
    let cands = collect_desktop_candidates(app_dirs).await;
    let matches: Vec<&DesktopCandidate> = cands
        .iter()
        .filter(|c| {
            let (_, _, _, _, ok) = desktop_file_matches(&c.text, app_name, url, expected_app_id);
            ok
        })
        .collect();

    if matches.is_empty() {
        return None;
    }

    let newer: Vec<&DesktopCandidate> = matches
        .iter()
        .copied()
        .filter(|c| c.modified >= start_time)
        .collect();
    let candidates = if newer.is_empty() { matches } else { newer };

    select_from_group(&candidates, pb)
}

/// Selects best candidate from a group, handling ties.
fn select_from_group(
    candidates: &[&DesktopCandidate],
    pb: &indicatif::ProgressBar,
) -> Option<PathBuf> {
    if candidates.is_empty() {
        return None;
    }

    let mut sorted: Vec<_> = candidates.to_vec();
    sorted.sort_by_key(|c| c.modified);
    let latest = sorted.last()?.modified;

    let latest_group: Vec<_> = sorted
        .into_iter()
        .filter(|c| c.modified == latest)
        .collect();

    if latest_group.len() == 1 {
        let sel = latest_group[0];
        debug!("Selected desktop: {}", sel.path.display());
        return Some(sel.path.clone());
    }

    // Multiple candidates - prompt user
    pb.finish_and_clear();
    prompt_choose_desktop(&latest_group).inspect(|choice| {
        debug!("User selected desktop: {}", choice.display());
    })
}

/// Shuts down browser process gracefully.
async fn shutdown_browser_process(mut child: Option<Child>) {
    if let Some(mut c) = child.take() {
        let _ = c.kill().await;
        let _ = c.wait().await;
    }
}

/// Fallback search for desktop file after polling fails.
async fn fallback_desktop_search(
    app_dirs: &[PathBuf],
    app_name: &str,
    url: &str,
    expected_app_id: Option<&str>,
    start_time: SystemTime,
) -> Option<PathBuf> {
    use crate::infra::SystemLimits;
    use futures::stream::{self, StreamExt};

    // Collect all desktop files from all directories first
    let mut all_paths = vec![];
    for dir in app_dirs {
        if let Ok(mut entries) = fs::read_dir(dir).await {
            while let Ok(Some(e)) = entries.next_entry().await {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("desktop") {
                    all_paths.push(p);
                }
            }
        }
    }

    // Process files concurrently
    let concurrency = SystemLimits::recommended_io_concurrency().min(all_paths.len().max(1));

    let results: Vec<_> = stream::iter(all_paths)
        .map(|p| async move {
            if let Ok(txt) = fs::read_to_string(&p).await {
                let (_, _, _, _, ok) = desktop_file_matches(&txt, app_name, url, expected_app_id);
                if ok {
                    return Some(p);
                }
            }
            None
        })
        .buffer_unordered(concurrency)
        .filter_map(|r| async { r })
        .collect()
        .await;

    pick_best_candidate(&results, start_time)
        .await
        .inspect(|best| {
            debug!("Fallback picked candidate: {}", best.display());
        })
}

/// Determines which desktop file to use.
async fn resolve_desktop_file(
    found: Option<PathBuf>,
    user_desktop: Option<PathBuf>,
) -> Result<(String, Option<PathBuf>), ()> {
    match (found, user_desktop) {
        (Some(p), _) => {
            let exec = extract_exec_from_desktop(&p).await.map_err(|_| ())?;
            debug!("Extracted Exec from managed desktop: {}", exec);
            Ok((exec, Some(p)))
        }
        (None, Some(p)) => {
            let exec = extract_exec_from_desktop(&p).await.map_err(|_| ())?;
            debug!("Extracted Exec from user desktop: {}", exec);
            Ok((exec, Some(p)))
        }
        (None, None) => Err(()),
    }
}

/// Context for finalizing installation.
struct FinalizeContext<'a> {
    browser: &'a Browser,
    app_name: &'a str,
    url: &'a str,
    kind: AppKind,
    user_desktop: Option<PathBuf>,
    timeout: Duration,
    browser_child: Option<Child>,
    expected_app_id: Option<&'a str>,
}

async fn finalize_after_install(ctx: FinalizeContext<'_>) -> Result<AppEntry> {
    let app_dirs = application_dirs();
    let start_time = SystemTime::now();

    debug!(
        "Scanning application dirs: {}",
        app_dirs
            .iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );

    // Phase 1: Poll for desktop file
    let found = poll_for_desktop_file(
        &app_dirs,
        ctx.app_name,
        ctx.url,
        ctx.expected_app_id,
        ctx.timeout,
        start_time,
    )
    .await;

    // Phase 2 & 3: Shutdown browser AND do fallback search concurrently
    // These operations are independent - browser shutdown doesn't affect file search
    let (found, ()) = tokio::join!(
        async {
            if found.is_none() {
                fallback_desktop_search(
                    &app_dirs,
                    ctx.app_name,
                    ctx.url,
                    ctx.expected_app_id,
                    start_time,
                )
                .await
            } else {
                found
            }
        },
        shutdown_browser_process(ctx.browser_child)
    );

    // Phase 4: Resolve desktop file and build entry
    let Ok((exec_cmd, desktop_file)) = resolve_desktop_file(found, ctx.user_desktop).await else {
        return Err(eyre!(
            "Failed to find installed desktop entry for '{}'",
            ctx.app_name
        ));
    };

    // Phase 5: Patch desktop file
    if let Some(ref path) = desktop_file
        && let Err(e) = patch_desktop_file(path, ctx.app_name).await
    {
        debug!("Warning: failed to patch desktop file: {}", e);
    }

    Ok(AppEntry {
        name: ctx.app_name.to_string(),
        url: ctx.url.to_string(),
        exec: exec_cmd,
        desktop_file,
        browser: ctx.browser.name.clone(),
        kind: ctx.kind,
    })
}

/// Patches a desktop file to use the user's chosen name instead of the URL or manifest name
async fn patch_desktop_file(path: &Path, user_name: &str) -> Result<()> {
    let content = fs::read_to_string(path).await?;
    let mut lines: Vec<String> = content
        .lines()
        .map(std::string::ToString::to_string)
        .collect();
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
                debug!(
                    "[patch] Updating Name from '{}' to '{}'",
                    current, user_name
                );
                *line = format!("Name={user_name}");
                modified = true;
            }
            break; // Only patch the first Name= line
        }
    }

    if modified {
        fs::write(path, lines.join("\n")).await?;
        debug!("[patch] Updated desktop file: {}", path.display());
    }

    Ok(())
}

/// Manual PWA installation flow for sites that require authentication
/// Spawns a headful browser and waits for user to complete installation
/// If `app_name` is `None`, extracts it from the discovered desktop file
async fn manual_install_flow(
    browser: &Browser,
    url: &str,
    app_name: Option<&str>,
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
    debug!("Spawning browser: {}", browser.exe.display());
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
        let max_duration = Duration::from_mins(15); // 15 minutes max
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
            debug!("User indicated installation complete");
            // Kill browser gracefully
            let _ = child.kill().await;
            let _ = child.wait().await;
            poll_handle.await.ok().flatten()
        }

        // Browser process exited
        status = child.wait() => {
            match status {
                Ok(_) => debug!("Browser process exited"),
                Err(e) => debug!("Browser process error: {}", e),
            }
            poll_handle.await.ok().flatten()
        }
    };

    if let Some(desktop_path) = result {
        eprintln!("Found installed PWA: {}", desktop_path.display());

        // Extract exec command
        let exec = extract_exec_from_desktop(&desktop_path).await?;

        // Extract app name from desktop file or use provided name
        let final_app_name = if let Some(name) = app_name {
            name.to_string()
        } else {
            extract_app_name_from_desktop(&desktop_path)
                .await
                .unwrap_or_else(|| url.to_string())
        };

        // Patch the desktop file with the final name
        if let Err(e) = patch_desktop_file(&desktop_path, &final_app_name).await {
            debug!("Warning: failed to patch desktop file name: {}", e);
        }

        let kind = infer_kind_from_exec(&exec);

        Ok(Some(AppEntry {
            name: final_app_name,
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

/// Poll for new desktop files created after `start_time`
/// Checks if a file is a valid PWA desktop candidate.
async fn check_pwa_desktop_candidate(
    path: &Path,
    start_time: SystemTime,
) -> Option<(PathBuf, SystemTime)> {
    // Check if it's a .desktop file with valid name
    let filename = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if path.extension().and_then(|s| s.to_str()) != Some("desktop")
        || !is_pwa_desktop_filename(filename)
    {
        return None;
    }

    // Check modification time
    let meta = fs::metadata(path).await.ok()?;
    let modified = meta.modified().ok()?;
    if modified < start_time {
        return None;
    }

    // Check if it has --app-id in Exec line
    let content = fs::read_to_string(path).await.ok()?;
    if !content.contains("--app-id=") {
        return None;
    }

    Some((path.to_path_buf(), modified))
}

async fn find_new_desktop_file(start_time: SystemTime) -> Option<PathBuf> {
    let base = BaseDirs::new()?;
    let home = base.home_dir();

    let dirs_to_check = [
        home.join("Desktop"),
        home.join(".local/share/applications"),
        home.join("Desktop/shortcuts"),
    ];

    let mut candidates: Vec<(PathBuf, SystemTime)> = Vec::new();

    for dir in dirs_to_check {
        let Ok(mut entries) = fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            if let Some(candidate) = check_pwa_desktop_candidate(&entry.path(), start_time).await {
                candidates.push(candidate);
            }
        }
    }

    // Sort by modification time (newest first) and return best match
    candidates.sort_by_key(|(_, time)| *time);
    candidates.reverse();

    candidates.into_iter().map(|(path, _)| path).next()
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
            eprintln!("Tip: You can find icons at https://dashboardicons.com");

            let icon_url = Text::new("Icon URL (optional, press Enter to skip):").prompt()?;

            // Download icon if provided (PNG only)
            let icon_path = if icon_url.is_empty() {
                None
            } else {
                download_icon_png(client, &icon_url).await.ok()
            };

            // Create --app desktop entry
            let entry =
                create_user_desktop_app_with_icon(browser, app_name, url, icon_path).await?;

            Ok(Some(entry))
        }
        "Retry manual installation" => {
            // Recursively call manual install again with the provided app name
            manual_install_flow(browser, url, Some(app_name)).await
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

/// Extracts the app name (Name field) from a desktop file.
async fn extract_app_name_from_desktop(path: &Path) -> Option<String> {
    let txt = fs::read_to_string(path).await.ok()?;
    for line in txt.lines() {
        if line.starts_with("Name=") {
            return Some(line.trim_start_matches("Name=").trim().to_string());
        }
    }
    None
}

// Scan all application dirs for an existing matching desktop entry for this app.
// Now uses concurrent file processing for better performance.
async fn scan_existing_desktop(expected_name: &str, expected_url: &str) -> Option<PathBuf> {
    use crate::infra::SystemLimits;
    use futures::stream::{self, StreamExt};

    // Collect all desktop file paths first
    let mut all_paths = Vec::new();
    for dir in application_dirs() {
        if let Ok(mut entries) = fs::read_dir(&dir).await {
            while let Ok(Some(e)) = entries.next_entry().await {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("desktop") {
                    all_paths.push(p);
                }
            }
        }
    }

    // Process files concurrently
    let concurrency = SystemLimits::recommended_io_concurrency().min(all_paths.len().max(1));

    let candidates: Vec<DesktopCandidate> = stream::iter(all_paths)
        .map(|p| async move {
            // Read file content and metadata concurrently
            let (txt_result, meta_result) = tokio::join!(fs::read_to_string(&p), fs::metadata(&p));

            if let (Ok(txt), Ok(meta)) = (txt_result, meta_result)
                && let Ok(mt) = meta.modified()
            {
                return Some(DesktopCandidate {
                    path: p,
                    text: txt,
                    modified: mt,
                });
            }
            None
        })
        .buffer_unordered(concurrency)
        .filter_map(|r| async { r })
        .collect()
        .await;

    let sel = select_desktop_entry(
        &candidates,
        expected_name,
        expected_url,
        SystemTime::UNIX_EPOCH,
    )?;
    Some(sel.path.clone())
}

// Look for duplicate WebAppInstallForceList entries pointing to the same URL in policy dir
// Now processes policy files concurrently for better performance.
async fn find_policy_duplicates(dir: &Path, url: &str) -> Result<Vec<(PathBuf, usize)>> {
    use crate::infra::SystemLimits;
    use futures::stream::{self, StreamExt};

    // Collect JSON file paths first
    let mut paths = vec![];
    let mut entries = fs::read_dir(dir).await.wrap_err("read policy dir")?;
    while let Ok(Some(e)) = entries.next_entry().await {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) == Some("json") {
            paths.push(p);
        }
    }

    // Process files concurrently
    let concurrency = SystemLimits::recommended_io_concurrency().min(paths.len().max(1));

    let results: Vec<_> = stream::iter(paths)
        .map(|p| async move {
            let txt = fs::read_to_string(&p).await.ok()?;
            let v: serde_json::Value = serde_json::from_str(&txt).ok()?;
            let list = v.get("WebAppInstallForceList").and_then(|x| x.as_array())?;

            let count = list
                .iter()
                .filter(|item| item.get("url").and_then(|x| x.as_str()) == Some(url))
                .count();

            if count > 0 { Some((p, count)) } else { None }
        })
        .buffer_unordered(concurrency)
        .filter_map(|r| async { r })
        .collect()
        .await;

    Ok(results)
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

// Process a single policy file to remove URL
async fn process_policy_file(p: PathBuf, url: &str) -> Option<usize> {
    let txt = fs::read_to_string(&p).await.ok()?;
    let mut v: serde_json::Value = serde_json::from_str(&txt).ok()?;

    let arr = v.get_mut("WebAppInstallForceList")?.as_array_mut()?;

    let before = arr.len();
    arr.retain(|item| item.get("url").and_then(|x| x.as_str()) != Some(url));

    if arr.len() == before {
        return Some(0usize); // No changes
    }

    // Write updated content
    let content = serde_json::to_string_pretty(&v).ok()?;
    fs::write(&p, content).await.ok()?;
    Some(1usize)
}

// Remove the given URL from all policy JSON files inside dir; returns number of files changed
async fn remove_policy_url(dir: &Path, url: &str) -> Result<usize> {
    use crate::infra::SystemLimits;
    use futures::stream::{self, StreamExt};

    // Collect JSON file paths first
    let mut paths = vec![];
    let mut entries = fs::read_dir(dir).await.wrap_err("read policy dir")?;
    while let Ok(Some(e)) = entries.next_entry().await {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) == Some("json") {
            paths.push(p);
        }
    }

    // Process files concurrently
    let concurrency = SystemLimits::recommended_io_concurrency().min(paths.len().max(1));

    let results: Vec<_> = stream::iter(paths)
        .map(|p| process_policy_file(p, url))
        .buffer_unordered(concurrency)
        .filter_map(|r| async move { r })
        .collect()
        .await;

    Ok(results.into_iter().sum())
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
    debug!("Exec command for user desktop: {}", exec_cmd);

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
            .map_or_else(|| "web-browser".to_string(), |p| p.display().to_string())
    );

    let desktop_dir = base.data_dir().join("applications");
    fs::create_dir_all(&desktop_dir).await?;
    let desktop_file = desktop_dir.join(format!("wao-{sanitized}.desktop"));
    fs::write(&desktop_file, desktop_contents).await?;
    debug!("Wrote desktop file: {}", desktop_file.display());

    Ok(AppEntry {
        name: app_name.to_string(),
        url: url.to_string(),
        exec: exec_cmd,
        desktop_file: Some(desktop_file),
        browser: browser.name.clone(),
        kind: AppKind::AppWindow,
    })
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
    debug!("Exec command for user desktop: {}", exec_cmd);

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
    let desktop_file = desktop_dir.join(format!("wao-{sanitized}.desktop"));
    fs::write(&desktop_file, desktop_contents).await?;
    debug!("Wrote desktop file: {}", desktop_file.display());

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
    let icons_dir = base.data_dir().join("webappopener").join("icons");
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
fn shlex_split(cmd: &str) -> Vec<String> {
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
    args
}

// Choose the best candidate by modified time, preferring files modified after start_time
async fn pick_best_candidate(paths: &[PathBuf], start_time: SystemTime) -> Option<PathBuf> {
    use crate::infra::SystemLimits;
    use futures::stream::{self, StreamExt};

    // Read metadata concurrently
    let concurrency = SystemLimits::recommended_io_concurrency().min(paths.len().max(1));

    let results: Vec<_> = stream::iter(paths.iter().cloned())
        .map(|p| async move {
            fs::metadata(&p)
                .await
                .ok()?
                .modified()
                .ok()
                .map(|mt| (p, mt))
        })
        .buffer_unordered(concurrency)
        .filter_map(|r| async { r })
        .collect()
        .await;

    // Partition into newer and all
    let (newer, all): (Vec<_>, Vec<_>) = results.into_iter().partition(|(_, mt)| *mt >= start_time);

    let pick = |mut v: Vec<(PathBuf, SystemTime)>| {
        v.sort_by_key(|(_, t)| *t);
        v.into_iter().map(|(p, _)| p).next_back()
    };
    pick(newer).or_else(|| pick(all))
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
    for c in cands {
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
        use std::time::{SystemTime, UNIX_EPOCH};

        // Create unique temp dir for mock applications
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base_tmp = std::env::temp_dir().join(format!("wao-test-{}", timestamp));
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
            .unwrap()
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("wao-patch-test-{}", timestamp));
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
