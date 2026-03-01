//! Infrastructure layer - handles all I/O operations.
//!
//! This module contains adapters for:
//! - File system operations
//! - HTTP client
//! - Browser process management
//! - Registry persistence
//!
//! All side effects are isolated here.

pub mod browser;
pub mod desktop;
pub mod filesystem;
pub mod http;
pub mod policy;
pub mod registry;
