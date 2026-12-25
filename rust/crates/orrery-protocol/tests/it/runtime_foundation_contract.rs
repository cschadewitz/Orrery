//! Errors as clients read them out of a response (#328, #330).
//!
//! From packages/protocol/test/runtime-foundation-contract.test.ts.

use orrery_base::{ErrorCode, OrreryError};
use orrery_js::json::{stringify, to_value};
use orrery_protocol::{
    AUTH_ERROR_CODES, ProtocolFault, ProtocolOnlyErrorCode, parse_message, protocol_error, wire_error,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// `response` as a client gets it: written, then parsed.
fn received(response: &Value) -> Value {
    to_value(&parse_message(&stringify(response)).expect("a message"))
}

#[test]
fn keeps_launch_input_diagnostics_distinct_from_workflow_definition_errors() {
    let details = json!({
        "errors": [{ "path": "vars.count", "message": "Expected a number" }],
        "warnings": [{ "path": "vars.extra", "message": "Undeclared input is preserved" }],
    });
    let error = OrreryError::new(ErrorCode::WorkflowInputInvalid, "Workflow inputs are invalid")
        .with_details(details.as_object().unwrap().clone());
    let error = wire_error(&error);
    let response = json!({ "kind": "response", "id": "input-check", "ok": false, "error": to_value(&error) });
    assert_eq!(received(&response), response);
    assert_eq!(response["error"]["details"], details);
    let definition = protocol_error(ErrorCode::WorkflowInvalid.as_str(), "Invalid definition", None);
    assert_ne!(definition.code, error.code);
}

#[test]
fn carries_each_auth_code_through_the_existing_fault_and_response_envelope() {
    let codes = [
        ProtocolOnlyErrorCode::AuthRequired,
        ProtocolOnlyErrorCode::AuthInvalid,
        ProtocolOnlyErrorCode::AuthForbidden,
    ];
    assert_eq!(codes.map(|code| code.as_str()), AUTH_ERROR_CODES);
    for code in codes {
        let fault: OrreryError = ProtocolFault::new(code, "Generic security refusal").into();
        let error = to_value(&wire_error(&fault));
        assert_eq!(
            error,
            json!({ "code": code.as_str(), "message": "Generic security refusal" })
        );
        let response = json!({ "kind": "response", "id": 1, "ok": false, "error": error });
        assert_eq!(received(&response), response);
    }
}

#[test]
fn retains_forward_compatible_parsing_of_error_codes() {
    let error = json!({ "code": "FUTURE_ERROR", "message": "Newer daemon" });
    let response = json!({ "kind": "response", "id": 1, "ok": false, "error": error });
    assert_eq!(received(&response), response);
}
