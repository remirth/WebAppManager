//! Registry types for tracking installed web applications.
//!
//! This module defines the `AppEntry` and Registry structs
//! used to persist information about installed applications.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::AppKind;

/// Represents a single installed web application entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppEntry {
    /// Display name of the application
    pub name: String,
    /// URL the application loads
    pub url: String,
    /// Command to execute to launch the application
    pub exec: String,
    /// Path to the .desktop file (if managed by this tool)
    pub desktop_file: Option<PathBuf>,
    /// Name of the browser used to launch
    pub browser: String,
    /// Type of installation (managed PWA or app window)
    pub kind: AppKind,
}

/// Registry of all installed applications.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Registry {
    /// Map of lowercased app names to their entries
    pub apps: BTreeMap<String, AppEntry>,
}
