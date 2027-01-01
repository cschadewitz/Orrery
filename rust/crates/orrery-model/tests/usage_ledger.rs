//! The usage ledger's entry (#345), beside the checks of it in
//! packages/store/test/usage-ledger-345.test.ts.

use orrery_js::json::{Value, json};
use orrery_model::USAGE_ENTRY_SCHEMA;

fn entry(cost: Value) -> Value {
    json!({
        "id": "run_1#4",
        "at": "2026-12-01T10:00:00.000Z",
        "observedAt": "2026-12-01T10:00:05.000Z",
        "throughSeq": 9,
        "runId": "run_1",
        "workflowId": "build",
        "stepRunId": "step_1",
        "sessionId": "session_1",
        "agentId": "claude",
        "hostId": "local",
        "project": "orrery",
        "tokens": { "state": "unknown", "reason": "not-reported" },
        "cost": cost,
    })
}

#[test]
fn a_price_list_estimate_names_its_price_list() {
    let costs = json!([{ "currency": "USD", "amount": 0.25 }]);
    let estimated = |method: &str| json!({ "state": "estimated", "costs": costs, "method": method });
    let mut priced = estimated("price-list");

    let error = USAGE_ENTRY_SCHEMA.safe_parse(&entry(priced.clone())).unwrap_err();
    assert!(
        format!("{error:?}").contains("a price-list estimate names its price list"),
        "{error:?}"
    );

    priced["pricing"] = "2026-12".into();
    assert!(USAGE_ENTRY_SCHEMA.safe_parse(&entry(priced)).is_ok());
    // An agent does not name the list it used.
    assert!(USAGE_ENTRY_SCHEMA.safe_parse(&entry(estimated("agent"))).is_ok());
}
