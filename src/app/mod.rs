//! Application layer - business logic orchestration.
//!
//! This module contains:
//! - Use case implementations (install, launch, list, remove)
//! - Traits (ports) for infrastructure dependencies
//! - Orchestration logic that coordinates domain types and infrastructure

pub mod install;
pub mod launch;
pub mod list;
pub mod ports;
pub mod remove;

// Note: The main flow functions (install_flow, launch_flow, list_flow, remove_flow)
// remain in main.rs for now as moving them requires extensive refactoring.
// The app module provides helper functions and structure for future extraction.
