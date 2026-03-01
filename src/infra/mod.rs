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

// Re-export commonly used functions
pub use desktop::{collect_desktop_candidates, filter_matching_desktops, find_matching_desktop};
pub use filesystem::application_dirs;
pub use http::{download_icon_png, fetch_dashboard_icon, fetch_page_html, http_client, make_user_agent};
pub use registry::{load_registry, registry_path, save_entry};
