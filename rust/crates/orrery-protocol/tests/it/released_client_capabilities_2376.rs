//! #2376: a daemon's `hello.capabilities` must parse in the clients already released.
//!
//! That a client drops a name it does not know is in the recorded answers of
//! `protocol/wire.hello-result`.

use orrery_protocol::{
    DAEMON_CAPABILITIES, DaemonCapability, HELLO_RESULT_SCHEMA, PROTOCOL_VERSION, announced_capabilities,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// `DAEMON_CAPABILITIES` as v0.8.2 and v0.9.1 shipped it, which their `hello` parses as a closed list.
/// A released client cannot change: never edit this.
const RELEASED: &[&str] = &[
    "operator.discover",
    "operator.page",
    "operator.config",
    "operator.preflight",
    "operator.artifact",
    "operator.hostResources",
    "operator.submitRequest",
    "operator.admitRun",
    "operator.admission",
    "operator.reconcileAdmission",
    "operator.cancel",
    "operator.answer",
    "operator.continueRun",
    "operator.continuation",
    "operator.reconcileContinuation",
    "operator.revise",
    "inputs.live",
    "inputs.revise",
    "inputs.revisionPending",
    "inputs.replaceRevision",
    "runs.read",
    "runs.subscribe",
    "runs.admit",
    "admissions.get",
    "admissions.reconcile",
    "runs.continue",
    "continuations.get",
    "continuations.reconcile",
    "runs.control",
    "plan.read",
    "plan.write",
    "workflows.validateInputs",
];

#[test]
fn announces_only_names_every_released_client_knows() {
    let all = DAEMON_CAPABILITIES
        .iter()
        .map(|name| DaemonCapability::parse(name).unwrap());
    let announced: Vec<_> = announced_capabilities(all).iter().map(|name| name.as_str()).collect();
    assert_eq!(announced, RELEASED);
}

#[test]
fn still_refuses_a_list_that_is_not_one_of_names() {
    let hello = json!({ "protocol": PROTOCOL_VERSION, "orreryVersion": "0.10.0" });
    assert!(!HELLO_RESULT_SCHEMA.accepts(&hello), "no list");
    for capabilities in [
        Value::Null,
        json!("runs.read"),
        json!({}),
        json!([1]),
        json!(["runs.read", null]),
    ] {
        let mut hello = hello.clone();
        hello["capabilities"] = capabilities;
        assert!(!HELLO_RESULT_SCHEMA.accepts(&hello), "{hello}");
    }
}
