//! `packages/daemon/test/audit-origin.test.ts`.
//!
//! #883: a caller-stated run origin never enters an audit target, on any operation or outcome.

use orrery_auth::audit::target_of;
use orrery_base::json;

#[test]
fn leaves_a_stated_origin_out_of_audit_targets() {
    const WORKSPACE: &str = "0b6f3c1e-4a1d-4c7e-9a52-2d6f0f8f9a11";
    const RUN: &str = "run_01JD0000000000000000000000";
    const STEP: &str = "step_01JD0000000000000000000000";
    const PRIVATE: &str = "private-token-value";
    let origin = |step: &str| json!({ "workspaceId": WORKSPACE, "runId": RUN, "stepRunId": step });
    for params in [
        json!({ "workflowId": "remote-task", "origin": origin(STEP) }),
        json!({ "workflowId": "remote-task", "origin": origin(PRIVATE) }),
        json!({ "runId": "run_01JD0000000000000000000009", "origin": origin(STEP) }),
    ] {
        let target = target_of(Some(&params), &[]).unwrap_or_default();
        let target = orrery_js::json::stringify(&target);
        for value in [WORKSPACE, RUN, STEP, PRIVATE, "origin"] {
            assert!(!target.contains(value), "{target}");
        }
    }
    let params = json!({ "workflowId": "remote-task", "origin": origin(STEP) });
    let target = target_of(Some(&params), &[]).unwrap();
    assert_eq!(
        target.into_iter().collect::<Vec<_>>(),
        [("workflowId".to_owned(), "remote-task".to_owned())]
    );
}
