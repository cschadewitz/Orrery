//! Enrollment params and the daemon's own `list_daemons` row, against the answers recorded from the
//! TypeScript (rust/vectors/protocol/remotes.rec.mjs).

use orrery_js::json::Value;
use orrery_protocol::linked_daemons::linked_daemons_of;
use orrery_protocol::{LINKED_DAEMONS_RESULT_SCHEMA, OperatorDiscovery, REMOTES_ENROLL_PARAMS_SCHEMA};
use orrery_vectors::{Answer, load};
use serde_json::json;

#[test]
fn enrollment_params() {
    load("protocol/remotes.enroll").check(|case| {
        Answer::json(&match REMOTES_ENROLL_PARAMS_SCHEMA.safe_parse(&case.input::<Value>()) {
            Ok(data) => json!({ "data": data }),
            Err(error) => json!({ "issues": error.issues }),
        })
    });
}

#[test]
fn the_daemon_answering_is_the_only_row_from_its_discovery() {
    load("protocol/remotes.linked-daemons").check(|case| {
        let result = linked_daemons_of(&case.input::<OperatorDiscovery>());
        assert!(LINKED_DAEMONS_RESULT_SCHEMA.accepts(&serde_json::to_value(&result).unwrap()));
        Answer::json(&result)
    });
}
