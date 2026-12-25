//! What a client reads from `operator.discover`. From packages/protocol/src/operator-reads.ts.

pub use crate::generated::operator_reads::*;

/// The legacy `operations` field: the permitted methods an earlier client knows.
pub fn legacy_operations<'a>(all: &[&'a str]) -> Vec<&'a str> {
    let known = |method: &&str| !DISCOVERY_ADDED_AFTER_2_36.contains(method);
    all.iter().copied().filter(known).collect()
}

/// What a discovering client may call: `allOperations` from 2.37 on, else `operations`.
pub fn discovered_operations(discovery: &OperatorDiscovery) -> &[String] {
    discovery.all_operations.as_ref().unwrap_or(&discovery.operations)
}
