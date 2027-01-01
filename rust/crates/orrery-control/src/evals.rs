//! The daemon's experiments (#2474, incubating flag `evals`; docs/adr/0017-evals.md). From
//! packages/daemon/src/evals. The table of the methods is orrery-server's.

pub mod access;
pub mod document;
pub mod service;
pub mod suites;
mod views;

pub use access::EvalsCaller;
pub use service::{EvalsHost, EvalsService, EvalsSource};
pub use suites::EvalSuitesService;
