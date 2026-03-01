/// Represents information extracted from a web app manifest.
#[derive(Debug, Clone, Default)]
pub struct ManifestInfo {
    /// Full name of the application
    pub name: Option<String>,
    /// Short name for limited space
    pub short_name: Option<String>,
    /// Start URL for the application
    pub start_url: Option<String>,
    /// Application ID from the manifest
    pub app_id: Option<String>,
}
