//! System resource limit detection for safe concurrency.
//!
//! This module provides utilities to detect system resource limits
//! and recommend safe concurrency levels for I/O operations.

/// System resource limits and recommendations.
pub struct SystemLimits;

impl SystemLimits {
    /// Get the file descriptor limit (soft limit).
    #[cfg(unix)]
    pub fn file_descriptor_limit() -> Option<usize> {
        use nix::sys::resource::{Resource, getrlimit};
        getrlimit(Resource::RLIMIT_NOFILE)
            .ok()
            .and_then(|(soft, _)| soft.try_into().ok())
    }

    #[cfg(not(unix))]
    pub fn file_descriptor_limit() -> Option<usize> {
        None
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_recommended_io_concurrency_is_reasonable() {
        let concurrency = SystemLimits::recommended_io_concurrency();
        assert!(concurrency >= 10);
        assert!(concurrency <= 100);
    }
}
