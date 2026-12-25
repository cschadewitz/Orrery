//! What a client reads from `operator.discover`. From packages/protocol/src/operator-reads.ts.

pub use crate::generated::operator_reads::*;

/// What a discovering client may call: `allOperations` from 2.37 on, else `operations`.
pub fn discovered_operations(discovery: &OperatorDiscovery) -> &[String] {
    discovery.all_operations.as_ref().unwrap_or(&discovery.operations)
}
