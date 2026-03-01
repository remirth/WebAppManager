//! Application layer - business logic orchestration.
//!
//! This module contains:
//! - Use case implementations (install, launch, list, remove)
//! - Traits (ports) for infrastructure dependencies
//! - Orchestration logic that coordinates domain types and infrastructure
//!
//! Functions here should be pure logic; I/O happens through ports.

pub mod install;
pub mod launch;
pub mod list;
pub mod ports;
pub mod remove;
