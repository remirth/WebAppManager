//! Browser representation for web application management.
//!
//! Defines the Browser struct which holds information about
//! a detected Chromium-based browser installation.

use std::path::PathBuf;

/// Represents a detected web browser installation.
#[derive(Debug, Clone)]
pub struct Browser {
    /// Human-readable browser name (e.g., "Chrome", "Chromium")
    pub name: String,
    /// Path to the browser executable
    pub exe: PathBuf,
    /// Directory for managed policies (if applicable)
    pub policy_dir: Option<PathBuf>,
}
