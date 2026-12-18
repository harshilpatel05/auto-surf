//! CDP error types.

use thiserror::Error;

/// Errors that can occur during CDP communication.
#[derive(Debug, Error)]
pub enum CdpError {
    /// Placeholder variant for unimplemented functionality.
    #[error("not yet implemented: {0}")]
    NotImplemented(&'static str),
}
