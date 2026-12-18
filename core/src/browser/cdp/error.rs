//! CDP error types.

use std::path::PathBuf;
use std::time::Duration;
use thiserror::Error;

/// Errors that can occur during CDP endpoint discovery and communication.
#[derive(Debug, Error)]
pub enum CdpError {
    /// Placeholder variant for unimplemented functionality.
    #[error("not yet implemented: {0}")]
    NotImplemented(&'static str),

    /// Dynamic port discovery requires a configured `user_data_dir`.
    #[error("user_data_dir must be configured when remote_debugging_port is 0")]
    MissingUserDataDir,

    /// The `DevToolsActivePort` file was not found at the expected path.
    #[error("DevToolsActivePort file not found at: {0}")]
    EndpointFileNotFound(PathBuf),

    /// The `DevToolsActivePort` file contents were invalid or incomplete.
    #[error("invalid DevToolsActivePort file at {path}: {reason}")]
    InvalidEndpointFile { path: PathBuf, reason: String },

    /// Failed to connect to Chromium's HTTP debugging endpoint.
    #[error("HTTP connection to CDP endpoint failed: {0}")]
    HttpConnectionFailed(#[source] reqwest::Error),

    /// HTTP request to Chromium's debugging endpoint timed out.
    #[error("HTTP request to CDP endpoint timed out: {0}")]
    HttpTimeout(#[source] reqwest::Error),

    /// Failed to parse JSON from `/json/version`.
    #[error("invalid JSON response from /json/version: {0}")]
    InvalidJsonResponse(#[source] serde_json::Error),

    /// `/json/version` did not include `webSocketDebuggerUrl`.
    #[error("missing webSocketDebuggerUrl in /json/version response")]
    MissingWebSocketUrl,

    /// `webSocketDebuggerUrl` is not a valid WebSocket URL.
    #[error("invalid webSocketDebuggerUrl: {0}")]
    InvalidWebSocketUrl(String),

    /// Endpoint discovery did not succeed before the configured timeout.
    #[error("CDP endpoint discovery timed out after {timeout:?} (last error: {last_error:?})")]
    DiscoveryTimeout {
        timeout: Duration,
        last_error: Option<String>,
    },

    /// Generic I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Failed to establish a WebSocket connection.
    #[error("WebSocket connection failed: {0}")]
    WebSocketConnectFailed(#[source] tokio_tungstenite::tungstenite::Error),

    /// Failed to send a WebSocket message.
    #[error("WebSocket send failed: {0}")]
    WebSocketSendFailed(#[source] tokio_tungstenite::tungstenite::Error),

    /// Failed to receive a WebSocket message.
    #[error("WebSocket receive failed: {0}")]
    WebSocketReceiveFailed(#[source] tokio_tungstenite::tungstenite::Error),

    /// Operation attempted on a closed WebSocket connection.
    #[error("WebSocket connection is closed")]
    WebSocketClosed,

    /// Failed to serialize or deserialize a CDP protocol message.
    #[error("CDP protocol JSON error: {0}")]
    ProtocolParseError(#[source] serde_json::Error),

    /// Received an ambiguous, incomplete, or unsupported CDP message.
    #[error("invalid CDP protocol message: {0}")]
    InvalidProtocolMessage(String),

    /// Attempted to register a request ID that is already pending.
    #[error("duplicate CDP request ID: {0}")]
    DuplicateRequestId(u64),

    /// The response dispatcher has been closed or its connection terminated.
    #[error("CDP response dispatcher is closed")]
    DispatcherClosed,

    /// The pending response channel was dropped before a response arrived.
    #[error("CDP response channel dropped")]
    ResponseChannelDropped,

    /// Chromium returned a structured CDP error response.
    #[error("CDP error {}: {}", .0.code, .0.message)]
    CdpProtocolError(crate::browser::cdp::protocol::CdpErrorPayload),
}
