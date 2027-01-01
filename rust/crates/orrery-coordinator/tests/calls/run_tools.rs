//! coordinator-run-tools-1893.test.ts, the admit field at the gateway (#1893): the checks of the field
//! itself are in crates/orrery-control/tests/admit_field.rs.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::json;
use orrery_coordinator::gateway::{
    ActionApproval, CoordinatorApprovals, CoordinatorGateway, CoordinatorGatewayOptions, Due, ReadApproval,
};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::gate::{assert_not_made, due, execute, lapsed, lapses_once_asked, object, via};
use crate::support::{actor, coordinator_on, discovery, invoke, not_supported, target};

#[test]
fn is_never_sent_by_the_gateway_the_daemon_records_it_from_via_the_same_call_on_every_retry() {
    local(async {
        let _on = coordinator_on();
        let made = Rc::new(RefCell::new(Vec::new()));
        let calls = made.clone();
        let reads = invoke(async |call| match call.method.as_str() {
            "operator.discover" => Ok(discovery(&["operator.discover"])),
            method => Err(not_supported(method)),
        });
        let gateway = CoordinatorGateway::new(CoordinatorGatewayOptions {
            approvals: Some(Rc::new(|| {
                Some(CoordinatorApprovals {
                    read: ReadApproval::Allow,
                    run: Some(ActionApproval::Ask),
                    ..CoordinatorApprovals::default()
                })
            })),
            may_act: Some(Rc::new(|_, _| true)),
            execute: Some(execute(async move |call| {
                calls.borrow_mut().push(call.params);
                Ok(json!({
                    "state": "resolved",
                    "operationId": "retry_00000000-0000-4000-8000-000000000000",
                    "replayed": calls.borrow().len() > 1,
                    "result": { "state": "accepted", "admissionId": "adm", "runId": "run-1" },
                }))
            })),
            ..CoordinatorGatewayOptions::new(reads)
        });
        let approver = actor("owner", "cred");
        let command = json!({
            "workflowId": "program",
            "workflowVersion": "1",
            "expectedWorkflowRevision": "rev",
            "expectedConfigGeneration": "gen",
            "vars": {},
        });
        let args = object(json!({ "command": command }));
        let start = async |due: Due| {
            let via = via("thr_01JZ0000000000000000000000", "act_1");
            gateway
                .execute(&approver, "start_workflow", Some(&args), via, due)
                .await
        };
        let first = start(due()).await;
        assert!(first.made, "{first:?}");
        // Exactly the public command the person approved: no coordinator record rides along.
        let sent = json!({
            "target": target(),
            "command": command,
            "retry": { "idempotencyKey": "coordinator:act_1" },
        });
        assert_eq!(*made.borrow(), std::slice::from_ref(&sent));
        start(due()).await;
        start(due()).await;
        // A retry of the same action sends exactly the same call, so admission replays it.
        assert_eq!(*made.borrow(), [sent.clone(), sent.clone(), sent]);
        // An approval that lapsed before the dispatch admits nothing (#1885).
        assert_not_made(&start(lapsed()).await, "lapsed");
        assert_not_made(&start(lapses_once_asked()).await, "lapsed");
        assert_eq!(made.borrow().len(), 3);
    });
}
