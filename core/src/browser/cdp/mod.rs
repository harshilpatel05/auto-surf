//! Chrome DevTools Protocol (CDP) client modules.

pub mod connection;
pub mod endpoint;
pub mod error;
pub mod protocol;
pub mod transport;

pub use endpoint::{discover_endpoint, CdpEndpoint, DiscoveryConfig};
pub use error::CdpError;
pub use protocol::{parse_message, CdpCommand, CdpErrorPayload, CdpEvent, CdpMessage, CdpResponse};
pub use protocol::{
    parse_message, CdpCommand, CdpErrorPayload, CdpEvent, CdpMessage, CdpResponse,
};
pub use transport::WebSocketTransport;
