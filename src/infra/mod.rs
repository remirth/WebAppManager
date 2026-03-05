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
pub mod registry;
pub mod registry_cache;
pub mod system_limits;

// Re-export commonly used functions
pub use desktop::collect_desktop_candidates;
pub use filesystem::application_dirs;
pub use http::{download_icon_png, fetch_dashboard_icon, fetch_page_html, http_client, make_user_agent};
pub use registry::{registry_path, save_entry};
pub use system_limits::SystemLimits;
