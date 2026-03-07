//! Registry caching for improved performance.
//!
//! This module provides a cached registry that minimizes file I/O
//! by keeping the registry in memory and batching writes.

use std::path::PathBuf;
use std::sync::Arc;

use dashmap::DashMap;
use eyre::{Result, eyre};
use tokio::fs;
use tokio::sync::RwLock;
use tracing::{debug, warn};

use crate::domain::{AppEntry, Registry};

/// Manages the dirty state of the cache.
#[derive(Debug, Clone)]
struct CacheState {
    dirty: Arc<RwLock<bool>>,
}

impl CacheState {
    /// Creates a new clean state.
    fn new() -> Self {
        Self {
            dirty: Arc::new(RwLock::new(false)),
        }
    }

    /// Marks the cache as dirty.
    async fn mark_dirty(&self) {
        *self.dirty.write().await = true;
    }

    /// Marks the cache as clean.
    async fn mark_clean(&self) {
        *self.dirty.write().await = false;
    }

    /// Checks if the cache has unsaved changes.
    async fn is_dirty(&self) -> bool {
        *self.dirty.read().await
    }

    /// Tries to check dirty state without blocking.
    fn try_is_dirty(&self) -> Option<bool> {
        self.dirty.try_read().ok().map(|guard| *guard)
    }
}

/// Handles file system operations for the registry.
#[derive(Debug, Clone)]
struct RegistryStorage {
    path: PathBuf,
}

// RegistryStorage is split into multiple impl blocks to keep cyclomatic complexity low.
// Each impl block focuses on a specific responsibility.

impl RegistryStorage {
    /// Creates a new storage instance with the given path.
    fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Checks if the registry file exists.
    fn exists(&self) -> bool {
        self.path.exists()
    }
}

impl RegistryStorage {
    /// Gets the default registry file path.
    fn default_path() -> Result<PathBuf> {
        use directories::ProjectDirs;
        let proj = ProjectDirs::from("dev", "WebAppOpener", "WebAppOpener")
            .ok_or_else(|| eyre!("Could not resolve config dir"))?;
        Ok(proj.config_dir().join("registry.json"))
    }
}

impl RegistryStorage {
    /// Loads the registry from disk.
    async fn load(&self) -> Result<Registry> {
        debug!("Loading registry from {}", self.path.display());
        let data = fs::read_to_string(&self.path).await?;
        let registry: Registry = serde_json::from_str(&data)?;
        Ok(registry)
    }
}

impl RegistryStorage {
    /// Saves the registry to disk.
    async fn save(&self, registry: &Registry) -> Result<()> {
        debug!("Saving registry to {}", self.path.display());

        // Ensure directory exists
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).await?;
        }

        // Write to file
        fs::write(&self.path, serde_json::to_vec_pretty(registry)?).await?;

        Ok(())
    }
}

/// Thread-safe cached registry with automatic persistence.
#[derive(Debug, Clone)]
pub struct RegistryCache {
    apps: Arc<DashMap<String, AppEntry>>,
    state: CacheState,
    storage: RegistryStorage,
}

// RegistryCache is split into multiple impl blocks to keep cyclomatic complexity low.
// Each impl block focuses on a specific responsibility.

impl RegistryCache {
    /// Load or create a new registry cache.
    pub async fn load() -> Result<Self> {
        let path = RegistryStorage::default_path()?;
        Self::load_at(path).await
    }

    /// Load or create a new registry cache from a specific path.
    async fn load_at(path: PathBuf) -> Result<Self> {
        let storage = RegistryStorage::new(path);

        let apps = if storage.exists() {
            let registry = storage.load().await?;
            Arc::new(DashMap::from_iter(registry.apps))
        } else {
            debug!("Creating new registry");
            Arc::new(DashMap::new())
        };

        Ok(Self {
            apps,
            state: CacheState::new(),
            storage,
        })
    }
}

impl RegistryCache {
    /// Saves a single entry to the cache (marks as dirty).
    pub async fn save_entry(&self, entry: AppEntry) {
        let key = entry.name.to_lowercase();
        self.apps.insert(key, entry);
        self.state.mark_dirty().await;
        debug!("Entry saved to cache (dirty flag set)");
    }

    /// Removes an entry by name.
    pub async fn remove(&self, name: &str) -> Option<AppEntry> {
        let result = self.apps.remove(&name.to_lowercase()).map(|(_, v)| v);
        if result.is_some() {
            self.state.mark_dirty().await;
            debug!("Entry removed from cache (dirty flag set)");
        }
        result
    }
}

impl RegistryCache {
    /// Gets an entry by name (case-insensitive).
    pub fn get(&self, name: &str) -> Option<AppEntry> {
        self.apps.get(&name.to_lowercase()).map(|e| e.clone())
    }

    /// Gets all entries.
    pub fn get_all(&self) -> Vec<AppEntry> {
        self.apps.iter().map(|e| e.clone()).collect()
    }

    /// Checks if cache has unsaved changes.
    pub async fn is_dirty(&self) -> bool {
        self.state.is_dirty().await
    }
}

impl RegistryCache {
    /// Flushes changes to disk if dirty.
    pub async fn flush(&self) -> Result<()> {
        if !self.is_dirty().await {
            return Ok(());
        }

        let registry = Registry {
            apps: self
                .apps
                .iter()
                .map(|e| (e.key().clone(), e.clone()))
                .collect(),
        };

        self.storage.save(&registry).await?;
        self.state.mark_clean().await;
        debug!("Registry flushed successfully");

        Ok(())
    }
}

impl Drop for RegistryCache {
    fn drop(&mut self) {
        // Note: We can't do async work in Drop, but we can warn if dirty
        // In practice, the cache should be explicitly flushed before dropping
        if let Some(true) = self.state.try_is_dirty() {
            warn!("RegistryCache dropped with unsaved changes!");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::AppKind;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Generates a unique test registry path to avoid conflicts between tests.
    fn test_registry_path() -> PathBuf {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("wao-test-cache-{timestamp}.json"))
    }

    fn create_test_entry(name: &str) -> AppEntry {
        AppEntry {
            name: name.to_string(),
            url: "https://example.com".to_string(),
            exec: "chrome --app=https://example.com".to_string(),
            desktop_file: None,
            browser: "chrome".to_string(),
            kind: AppKind::AppWindow,
        }
    }

    #[tokio::test]
    async fn test_cache_save_and_get() {
        let test_path = test_registry_path();
        let cache = RegistryCache::load_at(test_path).await.unwrap();
        let entry = create_test_entry("TestApp");

        cache.save_entry(entry.clone()).await;
        assert!(cache.is_dirty().await);

        let retrieved = cache.get("testapp");
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().name, "TestApp");

        // Cleanup
        let _ = tokio::fs::remove_file(&cache.storage.path).await;
    }

    #[tokio::test]
    async fn test_cache_flush_and_reload() {
        let test_path = test_registry_path();
        let cache = RegistryCache::load_at(test_path.clone()).await.unwrap();
        let entry = create_test_entry("FlushTest");

        cache.save_entry(entry).await;
        assert!(cache.is_dirty().await);

        cache.flush().await.unwrap();
        assert!(!cache.is_dirty().await);

        // Create new cache instance (simulates restart)
        let cache2 = RegistryCache::load_at(test_path.clone()).await.unwrap();
        let retrieved = cache2.get("flushtest");
        assert!(retrieved.is_some());

        // Cleanup
        let _ = tokio::fs::remove_file(&test_path).await;
    }

    #[tokio::test]
    async fn test_cache_remove() {
        let test_path = test_registry_path();
        let cache = RegistryCache::load_at(test_path.clone()).await.unwrap();
        let entry = create_test_entry("RemoveTest");

        cache.save_entry(entry).await;
        cache.flush().await.unwrap();

        let removed = cache.remove("removetest").await;
        assert!(removed.is_some());
        assert!(cache.is_dirty().await);

        assert!(cache.get("removetest").is_none());

        // Cleanup
        let _ = tokio::fs::remove_file(&test_path).await;
    }
}
