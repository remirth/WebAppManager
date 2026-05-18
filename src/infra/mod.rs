//! Infrastructure layer - handles all I/O operations.
//!
//! This module contains adapters for:
//! - File system operations
//! - HTTP client
//! - Browser process management
//! - Registry persistence
//!
//! All side effects are isolated here.

pub mod browser;
pub mod desktop;
pub mod filesystem;
pub mod http;
pub mod policy;
pub mod registry_cache;
pub mod system_limits;

// Re-export commonly used functions
pub use browser::{
    can_write_policy, detect_browser, is_browser_running, shell_escape, shlex_split,
    spawn_managed_browser,
};
pub use desktop::{
    FinalizeContext, create_user_desktop_app_with_cached_html, extract_exec_from_desktop,
    finalize_after_install, manual_install_flow, prompt_manual_install_options,
    scan_existing_desktop,
};
pub use filesystem::application_dirs;
pub use http::{
    discover_manifest_from_html, fetch_page_html, http_client, make_user_agent,
    try_fetch_default_manifest, try_fetch_manifest_directly,
};
pub use policy::{
    find_policy_duplicates, policy_dir_for_browser_name, remove_policy_url, report_policy_removal,
    write_managed_policy,
};
pub use registry_cache::RegistryCache;
pub use system_limits::SystemLimits;
