//! From packages/protocol/test/admission-retry.test.ts, without `newAdmissionIntent`, which only a
//! client calls.

use orrery_protocol::{
    ADMISSION_IN_PROGRESS_SCHEMA, RETRY_KEY_SCHEMA, RETRY_REQUESTS_SUBMIT_PARAMS_SCHEMA, RUNS_ADMIT_PARAMS_SCHEMA,
    RUNS_ADMIT_RESULT_SCHEMA,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const OPERATION: &str = "retry_00000000-0000-0000-0000-000000000001";

fn with(value: &Value, field: &str, more: impl Into<Value>) -> Value {
    let mut value = value.clone();
    value[field] = more.into();
    value
}

#[test]
fn accepts_additive_retry_keys_and_rejects_injected_authority_identities_and_callbacks() {
    let ask = json!({ "title": "ask", "body": "body", "idempotencyKey": "key" });
    let ask = RETRY_REQUESTS_SUBMIT_PARAMS_SCHEMA.safe_parse(&ask).unwrap();
    assert_eq!(ask["idempotencyKey"], "key");
    let admit = json!({ "workflowId": "program", "idempotencyKey": "key" });
    let admit = RUNS_ADMIT_PARAMS_SCHEMA.safe_parse(&admit).unwrap();
    assert_eq!(admit["vars"], json!({}));
    for field in ["actor", "principalId", "runId", "admissionId", "operation", "callback"] {
        let forged = with(&json!({ "workflowId": "program" }), field, "forged");
        assert!(!RUNS_ADMIT_PARAMS_SCHEMA.accepts(&forged), "{field}");
    }
    assert!(RETRY_KEY_SCHEMA.accepts(&"é".repeat(64).into()));
    assert!(!RETRY_KEY_SCHEMA.accepts(&"é".repeat(65).into()));
}

#[test]
fn requires_operation_id_for_every_successful_receipt_and_keeps_in_progress_out_of_success() {
    for receipt in [
        json!({ "state": "prepared", "admissionId": "admission" }),
        json!({ "state": "accepted", "admissionId": "admission", "runId": "run" }),
        json!({
            "state": "recoverable-failure",
            "admissionId": "admission",
            "failure": { "code": "RUN_STATE", "message": "recover", "recovery": "reconcile" },
        }),
    ] {
        assert!(!RUNS_ADMIT_RESULT_SCHEMA.accepts(&receipt), "{receipt}");
        let receipt = with(&receipt, "operationId", OPERATION);
        assert_eq!(RUNS_ADMIT_RESULT_SCHEMA.safe_parse(&receipt).unwrap(), receipt);
        let telling = with(&receipt, "idempotencyKey", "secret");
        assert!(!RUNS_ADMIT_RESULT_SCHEMA.accepts(&telling), "{telling}");
    }
    let pending = json!({ "state": "in-progress", "operationId": OPERATION, "recovery": "inspect-or-retry" });
    assert_eq!(ADMISSION_IN_PROGRESS_SCHEMA.safe_parse(&pending).unwrap(), pending);
    assert!(!RUNS_ADMIT_RESULT_SCHEMA.accepts(&pending));
}

#[test]
fn accepts_a_stable_expected_scope_but_refuses_credentials_and_transient_instances_in_it() {
    let scope = json!({ "principalId": "alice", "workspaceId": "00000000-0000-4000-8000-000000000001" });
    let params = |scope: &Value| json!({ "workflowId": "program", "expectedScope": scope });
    let parsed = RUNS_ADMIT_PARAMS_SCHEMA.safe_parse(&params(&scope)).unwrap();
    assert_eq!(parsed["expectedScope"], scope);
    for field in ["instanceId", "credentialId", "token"] {
        let more = params(&with(&scope, field, "no"));
        assert!(!RUNS_ADMIT_PARAMS_SCHEMA.accepts(&more), "{field}");
    }
}

/// 2.78, #1852
#[test]
fn takes_an_expected_git_ref_object_as_a_full_lowercase_object_id_and_never_a_ref_allowance() {
    let object = "a".repeat(40);
    let params = json!({ "workflowId": "program", "gitRef": "refs/heads/feature" });
    let expecting = |object: &str| with(&params, "expectedGitRefObject", object);
    let parsed = RUNS_ADMIT_PARAMS_SCHEMA.safe_parse(&expecting(&object)).unwrap();
    assert_eq!(parsed["expectedGitRefObject"], object.as_str());
    assert!(RUNS_ADMIT_PARAMS_SCHEMA.accepts(&expecting(&"b".repeat(64))));
    for bad in [
        "a".repeat(12),
        "A".repeat(40),
        format!("{object}\n"),
        "refs/heads/feature".to_owned(),
    ] {
        assert!(!RUNS_ADMIT_PARAMS_SCHEMA.accepts(&expecting(&bad)), "{bad:?}");
    }
    // The per-admission allowance is trusted composition only: the wire cannot name it.
    for field in ["gitRefAllowance", "allowedGitRef", "allowedRefs"] {
        for value in [
            json!("refs/heads/feature"),
            json!({ "ref": "refs/heads/feature", "object": object }),
        ] {
            let allowing = with(&params, field, value);
            assert!(!RUNS_ADMIT_PARAMS_SCHEMA.accepts(&allowing), "{allowing}");
        }
    }
}
