//! Domain types and data structures for the `waman` application.
//!
//! This module contains pure data structures with no side effects.
//! All business logic operates on these types.

pub mod app_kind;
pub mod browser;
pub mod desktop_candidate;
pub mod manifest;
pub mod registry;
pub mod util;

// Re-export commonly used types
pub use app_kind::AppKind;
pub use browser::Browser;
pub use desktop_candidate::DesktopCandidate;
pub use manifest::ManifestInfo;
pub use registry::{AppEntry, Registry};
pub use util::{
    derive_base_url_from_manifest, desktop_file_matches, guess_title_from_html,
    infer_kind_from_exec, is_likely_manifest_url, is_local_file_path, is_pwa_desktop_filename,
    normalize_url, sanitize_name, upsert_force_list_policy,
};
