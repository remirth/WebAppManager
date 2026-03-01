//! Application kind enumeration.
//!
//! Defines the two types of web application installations:
//! - Managed PWAs (installed via browser policy)
//! - Simple app windows (launched with --app flag)

use serde::{Deserialize, Serialize};

/// Represents the type of web application installation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppKind {
    /// Managed PWA installed via browser policy
    ManagedPwa,
    /// Simple --app window shortcut
    AppWindow,
}
