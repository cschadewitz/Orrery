//! The operator's store-wide pages leave eval trials out (#2465), and answer for one that is named.
//! The last test of packages/daemon/test/eval-trials-2465.test.ts asks it of runs and inputs only.

use std::rc::Rc;

use orrery_auth::principal::{Permission, RunScope};
use orrery_base::{Json, json};
use orrery_model::{Request, WorkItem};
use orrery_reads::operator_read_model::{
    AllowsRun, EventCollections, LinkedDocuments, OperatorReadModel, OperatorReadOptions, operator_event_collections,
    operator_linked_document_collections,
};
use orrery_schema::Parse as _;
use orrery_store::{DocumentStore as _, EventStore as _, InMemoryDocumentStore, InMemoryEventStore};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::mcp_operator_reads::{Caller, credential, ids, options, page, target, with};
use crate::support::event;

const AT: &str = "2026-12-25T00:00:00.000Z";

/// Runs `real` and `trial`, each at a gate, for a request and an item of its own.
async fn model() -> OperatorReadModel {
    let events = InMemoryEventStore::default();
    let requests = InMemoryDocumentStore::<Request>::default();
    let items = InMemoryDocumentStore::<WorkItem>::default();
    for run_id in ["real", "trial"] {
        let (request_id, item_id) = (format!("req-{run_id}"), format!("item-{run_id}"));
        let mut created = json!({
            "workflowId": "wf", "workflowVersion": "1", "vars": {}, "workspace": { "hostId": "local", "cwd": "/w" },
            "requestId": request_id, "workItemId": item_id,
        });
        if run_id == "trial" {
            created["evalTrial"] = json!({
                "experimentId": "exp_1", "trialId": "trial_1", "caseId": "null-check", "variantId": "baseline", "repeat": 1,
            });
        }
        let gate = json!({
            "requestId": format!("gate-{run_id}"), "stepRunId": "step", "kind": "decision", "question": "Continue?",
            "options": [{ "id": "yes", "label": "Yes" }], "context": {},
        });
        events.append(event(run_id, "run.created", created)).await.unwrap();
        events.append(event(run_id, "human.requested", gate)).await.unwrap();
        let request = json!({
            "id": request_id, "title": "T", "body": "B", "createdAt": AT, "updatedAt": AT,
        });
        let item = json!({
            "id": item_id, "requestId": request_id, "slug": "s", "title": "T", "createdAt": AT, "updatedAt": AT,
        });
        requests.put(Request::parse(&request).unwrap()).await.unwrap();
        items.put(WorkItem::parse(&item).unwrap()).await.unwrap();
    }
    let allows_run: AllowsRun = Rc::new(|_, _| Box::pin(async { Ok(true) }));
    let events = Rc::new(events);
    let mut collections = operator_event_collections(EventCollections {
        events: events.clone(),
        leases: None,
        allows_run: allows_run.clone(),
        live: None,
    });
    collections.extend(operator_linked_document_collections(&LinkedDocuments {
        events,
        requests: Rc::new(requests),
        items: Rc::new(items),
    }));
    let permissions = [Permission::RunsRead, Permission::PlanRead, Permission::WorkflowsRead];
    let owner = Caller::new(credential("owner", RunScope::All, &permissions));
    OperatorReadModel::new(OperatorReadOptions {
        allows_run,
        coordinator_reads: true,
        ..options(&owner, collections)
    })
    .unwrap()
}

#[test]
fn keeps_trials_out_of_the_operator_collections_except_by_name() {
    local(async {
        let model = model().await;
        let read = async |collection: &str, more: Json| {
            let params = json!({ "target": target(), "collection": collection, "limit": 50 });
            page(&model, with(params, more)).await.unwrap()
        };
        for (collection, real, trial) in [
            ("runs", "real", "trial"),
            ("inputs", "gate-real", "gate-trial"),
            ("requests", "req-real", "req-trial"),
            ("items", "item-real", "item-trial"),
        ] {
            assert_eq!(ids(&read(collection, json!({})).await), [real], "{collection}");
            let named = read(collection, json!({ "runId": "trial" })).await;
            assert_eq!(ids(&named), [trial], "{collection} of the trial");
        }
        // A request that is asked for by its id is found whatever run works on it.
        let request = read("requests", json!({ "requestId": "req-trial" })).await;
        assert_eq!(ids(&request), ["req-trial"]);
        let of_it = read("items", json!({ "requestId": "req-trial" })).await;
        assert_eq!(ids(&of_it), [""; 0]);
    });
}
