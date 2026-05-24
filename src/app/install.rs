//! Install use case - orchestrates web app installation.
//!
//! Contains the complete install flow: CLI flag storage, input collection,
//! manifest discovery, name resolution, policy management, and
//! all supporting helpers.

use eyre::{Result, WrapErr, eyre};
use inquire::{Confirm, Select, Text};
use reqwest::Client;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::process::Command;
use tracing::debug;
use url::Url;

use crate::domain::{
    AppEntry, AppKind, Browser, ManifestInfo, derive_base_url_from_manifest, guess_title_from_html,
    infer_kind_from_exec, is_likely_manifest_url, is_local_file_path, normalize_url,
};
use crate::infra::{
    FinalizeContext, RegistryCache, can_write_policy, create_user_desktop_app_with_cached_html,
    detect_browser, discover_manifest_from_html, extract_exec_from_desktop, fetch_page_html,
    finalize_after_install, find_policy_duplicates, http_client, is_browser_running,
    make_user_agent, manual_install_flow, prompt_manual_install_options, scan_existing_desktop,
    spawn_managed_browser, try_fetch_default_manifest, try_fetch_manifest_directly,
    write_managed_policy,
};

// ---------------------------------------------------------------------------
// Global CLI flags
// ---------------------------------------------------------------------------

/// Global CLI flags accessible throughout the application.
pub static CLI_FLAGS: OnceLock<CliFlags> = OnceLock::new();

/// Stores global CLI flags for access during execution.
#[derive(Debug, Clone, Copy)]
pub struct CliFlags {
    pub non_interactive: bool,
}

// ---------------------------------------------------------------------------
// Interactive helpers
// ---------------------------------------------------------------------------

/// Checks if running in non-interactive mode.
pub fn is_non_interactive() -> bool {
    CLI_FLAGS.get().is_some_and(|f| f.non_interactive)
}

/// Requires input in non-interactive mode, returning an error if not provided.
///
/// This function validates that required input is present when running in non-interactive mode.
/// In interactive mode, it returns None to signal that the caller should prompt the user.
pub fn require_input<T>(value: Option<T>, name: &str) -> Result<Option<T>> {
    match value {
        Some(v) => Ok(Some(v)),
        None if is_non_interactive() => Err(eyre!(
            "--non-interactive mode: {} must be provided via CLI argument",
            name
        )),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------------
// Elevation
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Manifest discovery
// ---------------------------------------------------------------------------

/// Discovers manifest through multiple methods concurrently.
pub async fn discover_manifest(
    client: &Client,
    url: &str,
    html: &str,
) -> (Option<ManifestInfo>, bool) {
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

// ---------------------------------------------------------------------------
// Manual manifest input
// ---------------------------------------------------------------------------

/// Handles manual manifest URL input when auto-discovery fails.
pub async fn handle_manual_manifest_input(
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

// ---------------------------------------------------------------------------
// App name resolution
// ---------------------------------------------------------------------------

/// Resolves the app name from manifest, override, or HTML.
pub async fn resolve_app_name(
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

// ---------------------------------------------------------------------------
// Existing installation check
// ---------------------------------------------------------------------------

/// Checks for existing installation and offers to reuse.
pub async fn check_existing_installation(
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

// ---------------------------------------------------------------------------
// Install URL resolution
// ---------------------------------------------------------------------------

/// Resolves the install URL from manifest `start_url`.
pub fn resolve_install_url(url: &str, manifest: Option<&ManifestInfo>) -> String {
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

// ---------------------------------------------------------------------------
// Policy duplicates
// ---------------------------------------------------------------------------

/// Prompts user about policy duplicates and returns true to proceed.
pub fn confirm_policy_duplicates(dups: &[(PathBuf, usize)]) -> Result<bool> {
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
pub async fn check_and_handle_duplicates(browser: &Browser, install_url: &str) -> Result<()> {
    if let Some(dir) = &browser.policy_dir {
        let dups = find_policy_duplicates(dir, install_url).await?;
        if !dups.is_empty() && !confirm_policy_duplicates(&dups)? {
            return Err(eyre!("User cancelled managed install"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Managed install
// ---------------------------------------------------------------------------

/// Resolves the managed app name from manifest or falls back to provided name.
pub fn resolve_managed_name(app_name: &str, manifest: Option<&ManifestInfo>) -> String {
    let managed_name = manifest
        .and_then(|m| m.name.clone().or(m.short_name.clone()))
        .unwrap_or_else(|| app_name.to_string());

    if managed_name != app_name {
        eprintln!(
            "Managed install uses manifest name '{managed_name}'; \
             overriding provided name '{app_name}'."
        );
    }
    managed_name
}

/// Performs managed policy installation.
pub async fn perform_managed_install(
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
pub async fn handle_managed_elevation(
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
pub async fn perform_fallback_install(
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
            "Manifest found, but cannot write managed policy (no root or no policy dir). \
             Falling back to per-user --app desktop entry."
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

// ---------------------------------------------------------------------------
// Execute installation
// ---------------------------------------------------------------------------

/// Context for installation execution.
pub struct InstallContext<'a> {
    pub browser: &'a Browser,
    pub client: &'a Client,
    pub app_name: &'a str,
    pub url: &'a str,
    pub html: &'a str,
    pub manifest: Option<&'a ManifestInfo>,
    pub has_manifest: bool,
    pub timeout_secs: u64,
    pub cache: &'a RegistryCache,
}

/// Executes the appropriate installation method based on manifest and permissions.
pub async fn execute_installation(ctx: InstallContext<'_>) -> Result<()> {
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

// ---------------------------------------------------------------------------
// Manual manifest flow orchestration
// ---------------------------------------------------------------------------

/// State for manifest discovery during installation.
pub struct ManifestDiscoveryState<'a> {
    pub manifest: &'a mut Option<ManifestInfo>,
    pub has_manifest: &'a mut bool,
    pub app_name_override: &'a mut Option<String>,
}

/// Handles manual manifest flow when auto-discovery fails.
pub async fn handle_manual_flow(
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

/// Discovers manifest and handles manual flow.
pub async fn discover_and_handle_manual_flow(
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

// ---------------------------------------------------------------------------
// Validation and name resolution
// ---------------------------------------------------------------------------

/// Validates installation preconditions and returns app name if valid.
/// Returns Ok(None) if the installation should be aborted.
pub async fn validate_and_resolve_app_name(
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
        if handle_no_data_installation(cache).await? {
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
pub async fn handle_no_data_installation(cache: &RegistryCache) -> Result<bool> {
    eprintln!("\n\u{26a0}\u{fe0f}  Could not fetch manifest or page content.");
    eprintln!("   This may be due to authentication requirements or bot protection.");
    eprintln!("   Try providing the manifest URL directly or use a different URL.");

    // Save an empty entry to indicate we tried
    cache.flush().await?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// Complete installation
// ---------------------------------------------------------------------------

/// Input data for installation completion.
pub struct InstallationInput {
    pub base_url: String,
    pub html: String,
    pub manifest_opt: Option<ManifestInfo>,
}

/// Options for installation completion.
pub struct InstallationOptions {
    pub name_opt: Option<String>,
    pub dry_run: bool,
    pub timeout_secs: u64,
}

/// Completes the installation process after manifest discovery.
pub async fn complete_installation(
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
pub fn print_dry_run_info(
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
pub async fn handle_manifest_url(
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
pub async fn fetch_install_html(client: &Client, url: &str) -> String {
    match fetch_page_html(client, url).await {
        Ok(t) => t,
        Err(e) => {
            eprintln!("\n\u{26a0}\u{fe0f}  Warning: Could not automatically fetch page content.");
            eprintln!("   This may be due to authentication requirements or bot protection.");
            debug!("   Error details: {}", e);
            String::new()
        }
    }
}

// ---------------------------------------------------------------------------
// Top-level install entry point
// ---------------------------------------------------------------------------

/// Collects initial inputs for installation.
/// Returns `(raw_input, normalized_url_or_path)` where the second value
/// is the normalized URL for remote installs, or the raw path for local files.
pub fn collect_install_inputs(url_opt: Option<String>) -> Result<(String, String)> {
    let url_input = match require_input(url_opt, "URL")? {
        Some(u) => u,
        None => Text::new("Enter URL or path to manifest:").prompt()?,
    };
    if is_local_file_path(&url_input) {
        debug!("Local manifest file detected: {}", url_input);
        Ok((url_input.clone(), url_input))
    } else {
        let url = normalize_url(&url_input);
        debug!("Install requested for URL: {}", url);
        Ok((url_input, url))
    }
}

/// Handles a local manifest file: reads JSON from disk, parses it,
/// and resolves the app URL from the provided `app_url` or manifest `start_url`.
/// Returns (`html_content`, manifest, `base_url`).
pub async fn handle_local_manifest(
    file_path: &str,
    app_url: Option<&str>,
) -> Result<(String, Option<ManifestInfo>, String)> {
    let content = tokio::fs::read_to_string(file_path)
        .await
        .wrap_err_with(|| format!("failed to read manifest file: {file_path}"))?;
    let manifest_info = crate::infra::http::parse_manifest_json(content)
        .await
        .wrap_err("failed to parse local manifest JSON")?;

    if manifest_info.name.is_none() && manifest_info.short_name.is_none() {
        return Err(eyre!(
            "Invalid manifest: missing required 'name' or 'short_name' field"
        ));
    }

    let base_url = if let Some(url) = app_url {
        normalize_url(url)
    } else if let Some(ref start_url) = manifest_info.start_url
        && start_url.starts_with("http")
    {
        start_url.clone()
    } else {
        return Err(eyre!(
            "Cannot determine app URL from local manifest. \
             Provide --app-url <URL> or ensure the manifest has an absolute start_url."
        ));
    };

    eprintln!("Using local manifest: {file_path}");
    eprintln!("  App URL: {base_url}");

    Ok((String::new(), Some(manifest_info), base_url))
}

/// Main install flow entry point.
pub async fn install_flow(
    url_opt: Option<String>,
    timeout_secs: u64,
    name_opt: Option<String>,
    dry_run: bool,
    app_url: Option<String>,
) -> Result<()> {
    // Phase 1: Collect input
    let (url_input, url) = collect_install_inputs(url_opt)?;

    // Phase 2: Determine source (local manifest, remote manifest, or standard page)
    let (html, manifest_opt, base_url) = if is_local_file_path(&url_input) {
        handle_local_manifest(&url_input, app_url.as_deref()).await?
    } else {
        // Remote: need HTTP client up front
        let (browser, ua) = detect_browser_and_ua().await?;
        let client = http_client(&ua)?;

        if is_likely_manifest_url(&url) {
            let result = handle_manifest_url(&client, &url).await?;
            return complete_installation(
                client,
                browser,
                InstallationInput {
                    base_url: result.2,
                    html: result.0,
                    manifest_opt: result.1,
                },
                InstallationOptions {
                    name_opt,
                    dry_run,
                    timeout_secs,
                },
            )
            .await;
        }

        let html = fetch_install_html(&client, &url).await;
        return complete_installation(
            client,
            browser,
            InstallationInput {
                base_url: url.clone(),
                html,
                manifest_opt: None,
            },
            InstallationOptions {
                name_opt,
                dry_run,
                timeout_secs,
            },
        )
        .await;
    };

    // Phase 3: Setup for local manifest (browser detection deferred until now)
    let (browser, ua) = detect_browser_and_ua().await?;
    let client = http_client(&ua)?;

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

/// Detects the browser and creates a user agent string.
async fn detect_browser_and_ua() -> Result<(Browser, String)> {
    let browser = detect_browser()
        .await?
        .ok_or_else(|| eyre!("No supported Chromium-based browser found"))?;
    eprintln!(
        "Using browser: {} ({})",
        browser.name,
        browser.exe.display()
    );
    let ua = make_user_agent(&browser).await;
    Ok((browser, ua))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ManifestInfo;

    #[test]
    fn require_input_returns_some_when_provided() {
        let result = require_input(Some(42), "test");
        assert_eq!(result.unwrap(), Some(42));
    }

    #[test]
    fn require_input_returns_none_in_interactive_mode() {
        // Default mode (CLI_FLAGS not set) is interactive
        let result = require_input(None::<i32>, "test");
        assert_eq!(result.unwrap(), None);
    }

    #[test]
    fn resolve_managed_name_uses_manifest_name() {
        let manifest = ManifestInfo {
            name: Some("ManifestName".into()),
            short_name: None,
            start_url: None,
            app_id: None,
        };
        assert_eq!(
            resolve_managed_name("ProvidedName", Some(&manifest)),
            "ManifestName"
        );
    }

    #[test]
    fn resolve_managed_name_uses_short_name_fallback() {
        let manifest = ManifestInfo {
            name: None,
            short_name: Some("ShortName".into()),
            start_url: None,
            app_id: None,
        };
        assert_eq!(
            resolve_managed_name("ProvidedName", Some(&manifest)),
            "ShortName"
        );
    }

    #[test]
    fn resolve_managed_name_falls_back_to_app_name() {
        assert_eq!(resolve_managed_name("ProvidedName", None), "ProvidedName");
    }

    #[tokio::test]
    async fn handle_no_data_installation_returns_ok_true() {
        let cache = crate::infra::RegistryCache::load().await.unwrap();
        let result = handle_no_data_installation(&cache).await;
        assert!(result.is_ok());
        assert!(result.unwrap());
    }

    #[tokio::test]
    async fn handle_local_manifest_reads_valid_json() -> Result<()> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("waman-local-manifest-{ts}"));
        tokio::fs::create_dir_all(&dir).await?;
        let path = dir.join("manifest.json");
        tokio::fs::write(
            &path,
            r#"{"name": "TestApp", "start_url": "https://example.com/app"}"#,
        )
        .await?;

        let path_str = path.to_string_lossy().to_string();
        let (_html, manifest, base_url) = handle_local_manifest(&path_str, None).await?;

        assert_eq!(
            manifest.as_ref().and_then(|m| m.name.as_deref()),
            Some("TestApp")
        );
        assert_eq!(base_url, "https://example.com/app");

        let _ = tokio::fs::remove_dir_all(&dir).await;
        Ok(())
    }

    #[tokio::test]
    async fn handle_local_manifest_with_app_url_override() -> Result<()> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("waman-local-manifest-{ts}"));
        tokio::fs::create_dir_all(&dir).await?;
        let path = dir.join("manifest.json");
        tokio::fs::write(&path, r#"{"name": "TestApp"}"#).await?;

        let path_str = path.to_string_lossy().to_string();
        let (_html, manifest, base_url) =
            handle_local_manifest(&path_str, Some("https://custom.example")).await?;

        assert_eq!(
            manifest.as_ref().and_then(|m| m.name.as_deref()),
            Some("TestApp")
        );
        assert_eq!(base_url, "https://custom.example");

        let _ = tokio::fs::remove_dir_all(&dir).await;
        Ok(())
    }

    #[tokio::test]
    async fn handle_local_manifest_missing_name_errors() -> Result<()> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("waman-local-manifest-{ts}"));
        tokio::fs::create_dir_all(&dir).await?;
        let path = dir.join("manifest.json");
        tokio::fs::write(&path, r#"{"start_url": "https://example.com"}"#).await?;

        let path_str = path.to_string_lossy().to_string();
        let result = handle_local_manifest(&path_str, None).await;
        assert!(result.is_err());

        let _ = tokio::fs::remove_dir_all(&dir).await;
        Ok(())
    }

    #[tokio::test]
    async fn handle_local_manifest_nonexistent_file_errors() {
        let result = handle_local_manifest("/nonexistent/manifest.json", None::<&str>).await;
        assert!(result.is_err());
    }
}
