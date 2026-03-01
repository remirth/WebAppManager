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
