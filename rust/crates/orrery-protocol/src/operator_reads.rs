//! What the operator reads allow and answer. From packages/protocol/src/operator-reads.ts.

pub use crate::generated::operator_reads::*;

/// The legacy `operations` field: the permitted methods an earlier client knows.
pub fn legacy_operations(all: &[String]) -> Vec<String> {
    let known = |method: &&String| !DISCOVERY_ADDED_AFTER_2_36.contains(&method.as_str());
    all.iter().filter(known).cloned().collect()
}

/// What a discovering client may call: `allOperations` from 2.37 on, else `operations`.
pub fn discovered_operations(discovery: &OperatorDiscovery) -> &[String] {
    discovery.all_operations.as_ref().unwrap_or(&discovery.operations)
}

/// Page filters added in protocol 2.84 (#1882), and the collections that take each. A daemon
/// refuses one given to any other collection, and all of them while its `coordinator` flag is off.
pub const OPERATOR_PAGE_FILTERS_2_84: &[(&str, &[OperatorCollection])] = &[
    ("status", &[OperatorCollection::Runs]),
    (
        "planId",
        &[
            OperatorCollection::Plans,
            OperatorCollection::PlanItems,
            OperatorCollection::Schedule,
        ],
    ),
    ("itemId", &[OperatorCollection::Schedule]),
];
