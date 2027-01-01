//! The request and the work items of a run.

use orrery_base::{Clock as _, SystemClock, json};
use orrery_model::{Request, RunState, WorkItem};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_schema::Parse as _;
use orrery_store::Stores;

use crate::support::Engine;

/// `RequestSchema.parse({ id: "req_1", … })`, stored.
pub async fn put_request(stores: &Stores) {
    let now = SystemClock.iso_now();
    let request = json!({ "id": "req_1", "title": "Request", "body": "", "createdAt": now, "updatedAt": now });
    stores.requests.put(Request::parse(&request).unwrap()).await.unwrap();
}

/// `WorkItemSchema.parse({ id, slug, … })`, stored.
pub async fn put_work_item(stores: &Stores, id: &str, slug: &str) {
    let now = SystemClock.iso_now();
    let item = json!({
        "id": id, "slug": slug, "requestId": "req_1", "title": slug, "createdAt": now, "updatedAt": now,
    });
    stores.work_items.put(WorkItem::parse(&item).unwrap()).await.unwrap();
}

/// `startAndRun({ workflowId, requestId: "req_1" })`.
pub async fn run_for_request(engine: &Engine, workflow_id: &str) -> RunState {
    let options = StartRunOptions {
        workflow_id: Some(workflow_id.to_owned()),
        request_id: Some("req_1".to_owned()),
        ..StartRunOptions::default()
    };
    let run_id = engine.orchestrator.start_run(options, None).await.unwrap();
    engine.orchestrator.run(&run_id).await.unwrap()
}
