//! packages/daemon/test/ui-data-method-1968.test.ts
//!
//! `ui.data.query`'s place in the protocol's lists and among the grants (#1968). The method at work,
//! over the fixture, is in `ui_data_method_1968_daemon`.

use orrery_auth::operations::{ResourceKind, operation};
use orrery_auth::principal::{Permission, UI_OWNER_PERMISSIONS, UI_PROPOSER_PERMISSIONS};
use orrery_protocol::generated::agent_ui::{
    UI_CATALOG_METHODS, UI_FEEDBACK_READ_METHODS, UI_MANAGE_METHODS, UI_PROPOSE_METHODS, UI_VIEW_READ_METHODS,
};
use orrery_protocol::*;
use pretty_assertions::assert_eq;

#[test]
fn is_declared_a_read_under_its_own_grant_ui_data_read_with_no_resource_of_its_own() {
    assert_eq!(UI_DATA_METHODS, ["ui.data.query"]);
    assert!(UI_READ_METHODS.contains(&UI_DATA_QUERY_METHOD));
    assert!(UI_METHODS.contains(&UI_DATA_QUERY_METHOD));
    let own = operation(UI_DATA_QUERY_METHOD).unwrap();
    assert_eq!(own.permission, Some(Permission::UiDataRead));
    assert_eq!(own.resource, ResourceKind::Nothing);
    assert!(own.additional_permissions.is_empty());
    assert_eq!(own.audit, None);
    // The viewer's grant is not the designer's: no method shares it, and a proposer does not hold it.
    let ui_read = [UI_CATALOG_METHODS, UI_VIEW_READ_METHODS, UI_FEEDBACK_READ_METHODS].concat();
    assert!(!ui_read.contains(&UI_DATA_QUERY_METHOD));
    assert!(!UI_PROPOSER_GRANTS.contains(&"ui.data.read"));
    assert!(!UI_PROPOSER_PERMISSIONS.contains(&Permission::UiDataRead));
    assert!(UI_OWNER_PERMISSIONS.contains(&Permission::UiDataRead));
    // `UI_METHOD_GRANTS`
    for (grant, methods) in [
        ("ui.read", &ui_read[..]),
        ("ui.propose", UI_PROPOSE_METHODS),
        ("ui.manage", UI_MANAGE_METHODS),
        ("ui.data.read", UI_DATA_METHODS),
    ] {
        for method in methods {
            let needed = operation(method).unwrap().permission.map(Permission::as_str);
            assert_eq!(needed, Some(grant), "{method}");
        }
    }
    assert!(DISCOVERY_ADDED_AFTER_2_36.contains(&UI_DATA_QUERY_METHOD));
    // Arrived in 2.142; the spine PRs after it move the minor on.
    assert_eq!(PROTOCOL_VERSION.major, 2);
    const { assert!(PROTOCOL_VERSION.minor >= 142) };
    // Every reason a whole call is refused for is one a client can branch on.
    let reasons = ["missing", "revision-missing", "spec", "binding-missing"];
    assert_eq!(UI_DATA_QUERY_REFUSALS, reasons);
    for reason in &UI_DATA_QUERY_REFUSALS[..3] {
        assert!(UI_VIEW_REFUSALS.contains(reason), "{reason}");
    }
}
