//! Chrome DevTools Protocol (CDP) client modules.

pub mod command;
pub mod connection;
pub mod dispatcher;
pub mod endpoint;
pub mod error;
pub mod pending;
pub mod protocol;
pub mod transport;

pub use command::CdpCommandSender;
pub use dispatcher::CdpResponseDispatcher;
pub use endpoint::{discover_endpoint, CdpEndpoint, DiscoveryConfig};
pub use error::CdpError;
pub use pending::{PendingRequestGuard, PendingRequests};
pub use transport::WebSocketTransport;
