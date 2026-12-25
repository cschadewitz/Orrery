//! From packages/protocol/test/input-revision-restriction.test.ts: a read-only action restriction is
//! additive and never carries a revision capability.

use orrery_protocol::{OPEN_INPUT_VIEW_SCHEMA, OpenInputView};
use orrery_schema::Parse as _;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn input(restriction: Option<Value>) -> Value {
    let mut input = json!({
        "id": "ask",
        "kind": "decision",
        "question": "Continue?",
        "options": ["changes", "done"],
        "context": {},
        "runId": "run",
        "runName": "Run",
        "stepRunId": "step",
        "requestedAt": "2026-10-02T00:00:00Z",
        "waitingMs": 0,
        "artifacts": [],
    });
    if let Some(restriction) = restriction {
        input["revisionActionId"] = restriction;
    }
    input
}

#[test]
fn accepts_an_optional_restriction_without_inventing_revision_mutation_authority() {
    let open = OpenInputView::parse(&input(None)).unwrap();
    assert_eq!(open.revision_action_id, None);
    let restricted = OpenInputView::parse(&input(Some(json!("changes")))).unwrap();
    assert_eq!(restricted.revision_action_id.as_deref(), Some("changes"));
    assert_eq!(restricted.revision, None);
    assert!(!OPEN_INPUT_VIEW_SCHEMA.accepts(&input(Some(json!("")))));
    assert!(!OPEN_INPUT_VIEW_SCHEMA.accepts(&input(Some(json!({ "actionId": "changes" })))));
}
