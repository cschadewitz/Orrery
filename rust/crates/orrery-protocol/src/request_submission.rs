//! From packages/protocol/src/request-submission.ts.

use serde_json::Value;

/// The receipt a client gets: a failure's run id stands last.
pub fn submit_result(mut receipt: Value) -> Value {
    if let Some(fields) = receipt.as_object_mut()
        && fields.get("state").and_then(Value::as_str) == Some("recoverable-failure")
        && let Some(run_id) = fields.shift_remove("runId")
    {
        fields.insert("runId".to_owned(), run_id);
    }
    receipt
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_failure_keeps_every_identity() {
        let failure = json!({ "code": "WORKSPACE", "message": "m", "recovery": "reconcile" });
        let receipt = submit_result(json!({
            "state": "recoverable-failure", "admissionId": "a", "requestId": "q", "runId": "r", "failure": failure,
        }));
        assert_eq!(
            orrery_js::json::stringify(&receipt),
            orrery_js::json::stringify(&json!({
                "state": "recoverable-failure", "admissionId": "a", "requestId": "q", "failure": failure, "runId": "r",
            })),
        );
    }
}
