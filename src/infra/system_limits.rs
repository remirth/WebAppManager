//! System resource limit detection for safe concurrency.
//!
//! This module provides utilities to detect system resource limits
//! and recommend safe concurrency levels for I/O operations.

#![allow(dead_code)]

use std::fmt::Debug;
use std::future::Future;
use tracing::warn;

/// System resource limits and recommendations.
pub struct SystemLimits;

impl SystemLimits {
    /// Get the file descriptor limit (soft limit).
    #[cfg(unix)]
    pub fn file_descriptor_limit() -> Option<usize> {
        use nix::sys::resource::{getrlimit, Resource};
        getrlimit(Resource::RLIMIT_NOFILE)
            .ok()
            .and_then(|(soft, _)| soft.try_into().ok())
    }

    #[cfg(not(unix))]
    pub fn file_descriptor_limit() -> Option<usize> {
        None
    }

    /// Get the number of CPU cores.
    pub fn cpu_cores() -> usize {
        num_cpus::get()
    }

    /// Calculate recommended concurrency for I/O operations.
    ///
    /// This is conservative to avoid hitting file descriptor limits
    /// while still providing good parallelism.
    pub fn recommended_io_concurrency() -> usize {
        const MIN_CONCURRENT: usize = 10;
        const MAX_CONCURRENT: usize = 100;
        const HEADROOM: usize = 20; // Reserve FDs for other operations

        match Self::file_descriptor_limit() {
            Some(limit) if limit > HEADROOM * 2 => {
                let available = limit.saturating_sub(HEADROOM);
                // Use half of available FDs for our operations
                let calculated = available / 2;
                calculated.clamp(MIN_CONCURRENT, MAX_CONCURRENT)
            }
            _ => MIN_CONCURRENT,
        }
    }

    /// Calculate recommended concurrency for CPU-bound operations.
    pub fn recommended_cpu_concurrency() -> usize {
        let cores = Self::cpu_cores();
        // Use 2x cores for I/O-bound work, 1x for CPU-bound
        cores * 2
    }
}

/// Result of a concurrent operation collection.
#[derive(Debug)]
pub struct ConcurrentResults<T, E> {
    pub successes: Vec<T>,
    pub failures: Vec<E>,
}

/// Process items concurrently and collect all results.
///
/// This function processes items concurrently with a specified concurrency limit,
/// collecting both successes and failures.
pub async fn process_concurrent<T, F, Fut, R, E>(
    items: Vec<T>,
    concurrency: usize,
    processor: F,
) -> ConcurrentResults<R, E>
where
    T: Clone + Send + 'static,
    F: Fn(T) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<R, E>> + Send,
    R: Send + 'static,
    E: Send + Debug + 'static,
{
    use futures::stream::{self, StreamExt};

    let results: Vec<_> = stream::iter(items)
        .map(processor)
        .buffer_unordered(concurrency)
        .collect()
        .await;

    let mut successes = Vec::new();
    let mut failures = Vec::new();

    for result in results {
        match result {
            Ok(r) => successes.push(r),
            Err(e) => failures.push(e),
        }
    }

    ConcurrentResults {
        successes,
        failures,
    }
}

/// Spawn tasks for each item and collect results.
///
/// Similar to `process_concurrent` but uses `tokio::spawn`.
/// Best for CPU-bound or blocking work.
pub async fn spawn_concurrent<T, F, R, E>(
    items: Vec<T>,
    processor: F,
) -> ConcurrentResults<R, (T, E)>
where
    T: Clone + Send + Debug + 'static,
    F: Fn(T) -> Result<R, E> + Send + Sync + 'static,
    R: Send + 'static,
    E: Send + 'static,
{
    use std::sync::Arc;
    
    let processor = Arc::new(processor);
    let handles: Vec<_> = items
        .into_iter()
        .map(|item| {
            let item_clone = item.clone();
            let proc = Arc::clone(&processor);
            tokio::task::spawn_blocking(move || {
                (item_clone, proc(item))
            })
        })
        .collect();

    let mut successes = Vec::new();
    let mut failures = Vec::new();

    for handle in handles {
        match handle.await {
            Ok((_item, Ok(result))) => successes.push(result),
            Ok((item, Err(e))) => {
                warn!("Task failed for item: {:?}", item);
                failures.push((item, e));
            }
            Err(e) => {
                warn!("Task panicked: {}", e);
                // We lose the item here, but we can't recover it
            }
        }
    }

    ConcurrentResults {
        successes,
        failures,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cpu_cores_is_reasonable() {
        let cores = SystemLimits::cpu_cores();
        assert!(cores > 0);
        assert!(cores < 1024); // Sanity check
    }

    #[test]
    fn test_recommended_io_concurrency_is_reasonable() {
        let concurrency = SystemLimits::recommended_io_concurrency();
        assert!(concurrency >= 10);
        assert!(concurrency <= 100);
    }

    #[tokio::test]
    async fn test_process_concurrent_collects_all_results() {
        let items: Vec<i32> = vec![1, 2, 3, 4, 5];
        
        let results = process_concurrent(
            items,
            3,
            |item| async move {
                if item % 2 == 0 {
                    Ok(item * 2)
                } else {
                    Err(format!("Odd number: {}", item))
                }
            }
        ).await;

        assert_eq!(results.successes.len(), 2); // 2, 4
        assert_eq!(results.failures.len(), 3);  // 1, 3, 5
        assert!(results.successes.contains(&4));
        assert!(results.successes.contains(&8));
    }
}
