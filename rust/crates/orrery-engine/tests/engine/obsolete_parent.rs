//! A fenced parent must not create a child run or workspace after an awaited prerequisite. From
//! packages/engine/test/obsolete-parent.test.ts.

use orrery_base::{ErrorCode, Promise};
use orrery_engine::orchestrator::RunLeaseOptions;
use orrery_run::orchestrator::{Orchestrator as _, run_lease_resource};
use orrery_run::step::{ChildTarget, RunChildOptions};
use orrery_store::LeaseRequest;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::recovery::driving;
use crate::support::{Custom, Engine, completed, executors, workflow};

const PARENT: &str = r#"
id: parent
name: parent
start: parent
nodes: { parent: { type: "custom:parent" } }
edges: []
"#;

const CHILD: &str = "
id: child
name: child
start: done
nodes: { done: { type: end } }
edges: []
";

#[test]
fn refuses_child_creation_by_an_obsolete_parent_before_provisioning_or_appending_run_created() {
    local(async {
        let (entered, arrived) = Promise::with_resolver();
        let (barrier, finish) = Promise::with_resolver();
        let parent = Custom::new("custom:parent", move |ctx| {
            arrived.resolve(());
            let barrier = barrier.clone();
            async move {
                barrier.await;
                let options = RunChildOptions {
                    branch: Some("child".to_owned()),
                    ..RunChildOptions::default()
                };
                ctx.run_child(ChildTarget::Workflow("child".to_owned()), options)
                    .await?;
                Ok(completed())
            }
        });
        let engine = Engine::with([workflow(PARENT), workflow(CHILD)], |options| {
            options.executors = Some(executors([parent]));
            options.lease = RunLeaseOptions {
                ttl_ms: Some(60_000),
                renew_ms: Some(30_000),
                ..RunLeaseOptions::default()
            };
        });
        let stores = engine.orchestrator.stores();
        let run_id = engine.open("parent").await;
        let running = driving(&engine.orchestrator, &run_id);
        entered.await;
        let resource = run_lease_resource(&run_id);
        stores.leases.force_release(&resource).await.unwrap();
        let request = LeaseRequest {
            resource,
            holder: "successor".to_owned(),
            ..LeaseRequest::default()
        };
        let successor = stores.leases.acquire(request).await.unwrap();
        let before = stores.events.read(&run_id).await.unwrap();
        finish.resolve(());
        assert_eq!(*running.await.unwrap_err().code(), ErrorCode::RunLeased);
        assert_eq!(stores.events.list_runs().await.unwrap(), [&*run_id]);
        assert_eq!(stores.events.read(&run_id).await.unwrap(), before);
        let held = stores.leases.get(&successor.resource).await.unwrap();
        assert_eq!(held, Some(successor));
    });
}
