//! Domain types and data structures for the web_app_opener application.
//! 
//! This module contains pure data structures with no side effects.
//! All business logic operates on these types.

pub mod app_kind;
pub mod browser;
pub mod desktop_candidate;
pub mod manifest;
pub mod registry;

// Re-export commonly used types
pub use app_kind::AppKind;
pub use browser::Browser;
pub use desktop_candidate::DesktopCandidate;
pub use manifest::ManifestInfo;
pub use registry::{AppEntry, Registry};
