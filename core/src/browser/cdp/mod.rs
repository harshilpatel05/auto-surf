//! Chrome DevTools Protocol (CDP) client modules.

pub mod connection;
pub mod endpoint;
pub mod error;

pub use endpoint::{discover_endpoint, CdpEndpoint, DiscoveryConfig};
pub use error::CdpError;
