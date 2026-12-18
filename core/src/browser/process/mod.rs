//! Chromium process management.

pub mod launcher;

pub use launcher::{ChromiumProcess, LaunchConfig, ProcessError};
