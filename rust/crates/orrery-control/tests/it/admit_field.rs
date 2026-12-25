//! From packages/daemon/test/coordinator-run-tools-1893.test.ts, "the admit field's checks (#1893)".

use orrery_control::admit_field::coordinator_to_record;
use orrery_model::features::only_features;
use orrery_model::{
    CoordinatorVia, HookVia, MutationActor, RunCoordinator, RunCoordinatorAttribution, RunCoordinatorStatement,
};
use orrery_protocol::wire_error;
use pretty_assertions::assert_eq;

const WORKSPACE: &str = "6f1c8f0e-8f5e-4c0c-9d8b-2f5f7a3f3f10";
const ELSEWHERE: &str = "b0a3c0a2-55c7-4b8a-8a41-0f0a4d1f9c77";

fn own() -> RunCoordinatorStatement {
    RunCoordinatorStatement {
        workspace_id: WORKSPACE.to_owned(),
        thread_id: "thr_01JZ0000000000000000000000".to_owned(),
        action_id: "act_1".to_owned(),
    }
}

fn caller(principal: &str, credential: &str) -> MutationActor {
    let mut actor = MutationActor::new(principal.to_owned());
    actor.credential_id = Some(credential.to_owned());
    actor
}

fn approver() -> MutationActor {
    let via = CoordinatorVia {
        coordinator: own().thread_id,
        action: own().action_id,
        mandate: None,
    };
    let mut approver = caller("owner", "cred");
    approver.via = Some(via.into());
    approver
}

fn recorded(statement: RunCoordinatorStatement, attribution: RunCoordinatorAttribution) -> RunCoordinator {
    RunCoordinator {
        workspace_id: statement.workspace_id,
        thread_id: statement.thread_id,
        action_id: statement.action_id,
        attribution,
    }
}

fn code(field: Option<&RunCoordinatorStatement>, actor: &MutationActor, workspace_id: Option<&str>) -> String {
    wire_error(&coordinator_to_record(field, Some(actor), workspace_id).unwrap_err()).code
}

#[test]
fn fills_in_and_pins_the_record_for_a_call_made_for_a_coordinator_action_as_verified() {
    let _flags = only_features(&["coordinator"]);
    let approver = approver();
    let verified = Some(recorded(own(), RunCoordinatorAttribution::Verified));
    for field in [None, Some(&own())] {
        assert_eq!(
            coordinator_to_record(field, Some(&approver), Some(WORKSPACE)).unwrap(),
            verified
        );
    }
    let others = [
        RunCoordinatorStatement {
            action_id: "act_2".to_owned(),
            ..own()
        },
        RunCoordinatorStatement {
            thread_id: "thr_01JZ0000000000000000000001".to_owned(),
            ..own()
        },
        RunCoordinatorStatement {
            workspace_id: ELSEWHERE.to_owned(),
            ..own()
        },
    ];
    for other in &others {
        assert_eq!(code(Some(other), &approver, Some(WORKSPACE)), "AUTH_FORBIDDEN");
    }
    assert_eq!(code(None, &approver, None), "NOT_SUPPORTED");
}

#[test]
fn records_any_other_callers_statement_as_caller_reported_never_verified() {
    let _flags = only_features(&["coordinator"]);
    let caller = caller("linked", "cred-linked");
    let linked = RunCoordinatorStatement {
        workspace_id: ELSEWHERE.to_owned(),
        ..own()
    };
    let reported = Some(recorded(linked.clone(), RunCoordinatorAttribution::CallerReported));
    // A statement cannot claim verification: the type has no attribution, and reading one drops it.
    let claimed = orrery_js::json::parse(&format!(
        r#"{{"workspaceId":"{ELSEWHERE}","threadId":"{}","actionId":"act_1","attribution":"verified"}}"#,
        linked.thread_id
    ));
    let claimed: RunCoordinatorStatement = orrery_js::json::from_value(claimed.unwrap()).unwrap();
    for field in [&linked, &claimed] {
        assert_eq!(
            coordinator_to_record(Some(field), Some(&caller), Some(WORKSPACE)).unwrap(),
            reported
        );
    }
    // Without its own workspace id the daemon still records only a report, never a verified record.
    assert_eq!(
        coordinator_to_record(Some(&linked), Some(&caller), None).unwrap(),
        reported
    );
    assert_eq!(code(Some(&own()), &caller, Some(WORKSPACE)), "AUTH_FORBIDDEN");
    assert_eq!(
        coordinator_to_record(None, Some(&caller), Some(WORKSPACE)).unwrap(),
        None
    );
}

#[test]
fn is_never_taken_from_a_hook() {
    let _flags = only_features(&["coordinator"]);
    let mut hook = caller("owner", "cred");
    let via = HookVia {
        hook: "notify".to_owned(),
        delivery: "dlv_1".to_owned(),
    };
    hook.via = Some(via.into());
    assert_eq!(code(None, &hook, Some(WORKSPACE)), "AUTH_FORBIDDEN");
}

#[test]
fn is_not_taken_with_the_flag_off() {
    let _flags = only_features(&[]);
    let owner = MutationActor::new("owner".to_owned());
    assert_eq!(code(Some(&own()), &owner, Some(ELSEWHERE)), "NOT_SUPPORTED");
    assert_eq!(
        coordinator_to_record(None, Some(&approver()), Some(WORKSPACE)).unwrap(),
        None
    );
}
