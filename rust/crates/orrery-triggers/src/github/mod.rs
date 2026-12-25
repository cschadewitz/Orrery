//! GitHub over REST (#1852): the transport (one endpoint, token read per request, classified
//! failures with retry guidance, conditional requests) and the read-only client on it. Write
//! clients build on `GitHubTransport` too. The reconciler scans one repository into the intake
//! journal; the poller runs it for every enrolled repository under one lease.

pub mod poller;
pub mod read_client;
pub mod reconciler;
pub mod transport;
mod wire;
pub mod write_client;

pub use poller::*;
pub use read_client::*;
pub use reconciler::*;
pub use transport::*;
pub use write_client::*;
