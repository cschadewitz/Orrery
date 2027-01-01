//! What the operator reads allow and answer. From packages/protocol/src/operator-reads.ts.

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

/// The legacy `scope.permissions` field: the held permissions an earlier client's schema has room for.
pub fn legacy_permissions<'a>(all: &[&'a str]) -> Vec<&'a str> {
    let known = |permission: &&str| !PERMISSIONS_ADDED_AFTER_2_194.contains(permission);
    all.iter().copied().filter(known).collect()
}

/// What a discovering client holds: `scope.allPermissions` from 2.195 on, else `scope.permissions`.
pub fn discovered_permissions(discovery: &OperatorDiscovery) -> &[String] {
    let scope = &discovery.scope;
    scope.all_permissions.as_ref().unwrap_or(&scope.permissions)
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
