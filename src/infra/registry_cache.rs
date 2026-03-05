//! Registry caching for improved performance.
//!
//! This module provides a cached registry that minimizes file I/O
//! by keeping the registry in memory and batching writes.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;

use dashmap::DashMap;
use eyre::{Result, eyre};
use tokio::fs;
use tokio::sync::RwLock;
use tracing::{debug, warn};

use crate::domain::{AppEntry, Registry};

/// Thread-safe cached registry with automatic persistence.
pub struct RegistryCache {
    /// In-memory storage of app entries
    apps: Arc<DashMap<String, AppEntry>>,
    /// Tracks whether cache has unsaved changes
    dirty: Arc<RwLock<bool>>,
    /// Path to the registry file
    path: PathBuf,
}

impl RegistryCache {
    /// Load or create a new registry cache.
    pub async fn load() -> Result<Self> {
        let path = Self::registry_path()?;
        
        let apps = if path.exists() {
            debug!("Loading registry from {}", path.display());
            let data = fs::read_to_string(&path).await?;
            let reg: Registry = serde_json::from_str(&data)?;
            Arc::new(DashMap::from_iter(reg.apps))
        } else {
            debug!("Creating new registry");
            Arc::new(DashMap::new())
        };
        
        Ok(Self {
            apps,
            dirty: Arc::new(RwLock::new(false)),
            path,
        })
    }
    
    /// Get the registry file path.
    fn registry_path() -> Result<PathBuf> {
        use directories::ProjectDirs;
        let proj = ProjectDirs::from("dev", "WebAppOpener", "WebAppOpener")
            .ok_or_else(|| eyre!("Could not resolve config dir"))?;
        Ok(proj.config_dir().join("registry.json"))
    }

    /// Load or create a new registry cache from a specific path (for testing).
    #[cfg(test)]
    async fn load_at(path: PathBuf) -> Result<Self> {
        let apps = if path.exists() {
            debug!("Loading registry from {}", path.display());
            let data = fs::read_to_string(&path).await?;
            let reg: Registry = serde_json::from_str(&data)?;
            Arc::new(DashMap::from_iter(reg.apps))
        } else {
            debug!("Creating new registry");
            Arc::new(DashMap::new())
        };

        Ok(Self {
            apps,
            dirty: Arc::new(RwLock::new(false)),
            path,
        })
    }
    
    /// Save a single entry to the cache (marks as dirty).
    pub async fn save_entry(&self, entry: AppEntry) {
        let key = entry.name.to_lowercase();
        self.apps.insert(key, entry);
        *self.dirty.write().await = true;
        debug!("Entry saved to cache (dirty flag set)");
    }
    
    /// Get an entry by name (case-insensitive).
    pub fn get(&self, name: &str) -> Option<AppEntry> {
        self.apps.get(&name.to_lowercase()).map(|e| e.clone())
    }
    
    /// Remove an entry by name.
    pub async fn remove(&self, name: &str) -> Option<AppEntry> {
        let result = self.apps.remove(&name.to_lowercase()).map(|(_, v)| v);
        if result.is_some() {
            *self.dirty.write().await = true;
            debug!("Entry removed from cache (dirty flag set)");
        }
        result
    }
    
    /// Get all entries.
    pub fn get_all(&self) -> Vec<AppEntry> {
        self.apps.iter().map(|e| e.clone()).collect()
    }
    
    /// Check if cache has unsaved changes.
    pub async fn is_dirty(&self) -> bool {
        *self.dirty.read().await
    }
    
    /// Flush changes to disk if dirty.
    pub async fn flush(&self) -> Result<()> {
        if !self.is_dirty().await {
            return Ok(());
        }
        
        debug!("Flushing registry to disk...");
        
        // Collect entries
        let reg = Registry {
            apps: self.apps.iter().map(|e| (e.key().clone(), e.clone())).collect(),
        };
        
        // Ensure directory exists
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).await?;
        }
        
        // Write to file
        fs::write(&self.path, serde_json::to_vec_pretty(&reg)?).await?;
        
        *self.dirty.write().await = false;
        debug!("Registry flushed successfully");
        
        Ok(())
    }
    
    /// Force reload from disk.
    pub async fn reload(&self) -> Result<()> {
        debug!("Reloading registry from disk...");
        
        if !self.path.exists() {
            self.apps.clear();
            *self.dirty.write().await = false;
            return Ok(());
        }
        
        let data = fs::read_to_string(&self.path).await?;
        let reg: Registry = serde_json::from_str(&data)?;
        
        self.apps.clear();
        for (k, v) in reg.apps {
            self.apps.insert(k, v);
        }
        
        *self.dirty.write().await = false;
        debug!("Registry reloaded successfully");
        
        Ok(())
    }
}

impl Drop for RegistryCache {
    fn drop(&mut self) {
        // Note: We can't do async work in Drop, but we can warn if dirty
        // In practice, the cache should be explicitly flushed before dropping
        if let Ok(dirty) = self.dirty.try_read()
            && *dirty {
                warn!("RegistryCache dropped with unsaved changes!");
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::AppKind;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Generate a unique test registry path to avoid conflicts between tests.
    fn test_registry_path() -> PathBuf {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("wao-test-cache-{}.json", timestamp))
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
        let _ = tokio::fs::remove_file(&cache.path).await;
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
