//! From packages/protocol/src/maintenance.ts.

use serde_json::Value;

fn none(value: &Value, field: &str) -> bool {
    value.get(field).and_then(Value::as_array).is_none_or(Vec::is_empty)
}

fn outcome(value: &Value) -> Option<&str> {
    value.get("outcome").and_then(Value::as_str)
}

/// Held/released proof must be idle.
pub fn is_idle_proof(value: &Value) -> bool {
    outcome(value) == Some("blocked") || none(value, "active")
}

/// Held drain proof must be quiescent.
pub fn is_quiescent_drain(value: &Value) -> bool {
    outcome(value) != Some("held")
        || (none(value, "active")
            && none(value, "unfinished")
            && value.get("truncated").and_then(Value::as_bool) != Some(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_proof_of_idleness_names_no_activity() {
        assert!(is_idle_proof(&json!({ "outcome": "blocked", "active": ["rpc"] })));
        assert!(is_idle_proof(&json!({ "outcome": "held", "active": [] })));
        assert!(!is_idle_proof(&json!({ "outcome": "held", "active": ["rpc"] })));
        assert!(!is_idle_proof(&json!({ "outcome": "released", "active": ["rpc"] })));
    }

    #[test]
    fn a_held_drain_has_nothing_left() {
        let drain = |outcome: &str, active: Value, unfinished: Value, truncated: bool| {
            is_quiescent_drain(&json!({
                "outcome": outcome, "active": active, "unfinished": unfinished, "truncated": truncated,
            }))
        };
        assert!(drain("held", json!([]), json!([]), false));
        assert!(!drain("held", json!(["rpc"]), json!([]), false));
        assert!(!drain(
            "held",
            json!([]),
            json!([{ "status": "paused", "count": 1 }]),
            false
        ));
        assert!(!drain("held", json!([]), json!([]), true));
        assert!(drain("draining", json!(["rpc"]), json!([]), true));
    }
}
