//! Application layer - business logic orchestration.
//!
//! This module contains:
//! - Use case implementations (install, launch, list, remove)
//! - Orchestration logic that coordinates domain types and infrastructure

pub mod install;
pub mod launch;
pub mod list;
pub mod remove;

pub use install::install_flow;
pub use launch::launch_flow;
pub use list::list_flow;
pub use remove::remove_flow;
