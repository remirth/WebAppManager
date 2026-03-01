use std::path::PathBuf;
use std::time::SystemTime;

/// Represents a candidate .desktop file found during scanning.
#[derive(Debug, Clone)]
pub struct DesktopCandidate {
    /// Path to the .desktop file
    pub path: PathBuf,
    /// Contents of the .desktop file
    pub text: String,
    /// Last modification time
    pub modified: SystemTime,
}
