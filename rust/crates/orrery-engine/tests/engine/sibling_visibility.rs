//! Which earlier siblings a child run's artifact visibility includes. A `loop` iteration, and a
//! sequential container's next child for the same work item, read what the earlier ones produced.
//! Fan-out branches (`parallel`) and children bound to different work items do not, even when one
//! starts only after the other has finished: item B's first build must not be handed item A's review as
//! feedback (`workflows/ai-sdlc.yaml`'s optional `review` input). From
//! packages/engine/test/sibling-visibility.test.ts.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;
use orrery_model::{ArtifactRef, ArtifactSpec, NodeDef, OrreryEventPayload, RunStatus, Workspace};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_run::step::{ChildTarget, RecordArtifact, RunChildOptions};
use orrery_run::workspace::{ProvisionInput, WorkspaceProvider};
use orrery_store::memory_stores;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::requests::{put_request, put_work_item, run_for_request};
use crate::support::{Custom, Engine, completed, executors, workflow};

/// The child workflow: resolve an optional `review` the way the SDLC build step does, then write one.
const ITEM: &str = r#"
id: item
name: item
start: m
nodes:
  m: { type: "custom:mark" }
  e: { type: end, outcome: success }
edges: [{ from: m, to: e }]
"#;

fn parent(container: &str) -> String {
    format!(
        "
id: parent
name: parent
vars:
  items:
    - {{ slug: a, id: wi_a, needs: [] }}
    - {{ slug: b, id: wi_b, needs: [a] }}
start: c
nodes:
  c: {container}
  e: {{ type: end, outcome: success }}
edges: [{{ from: c, to: e }}]
"
    )
}

/// Gives every run one directory, which nothing looks into.
struct Fake;

#[async_trait(?Send)]
impl WorkspaceProvider for Fake {
    fn name(&self) -> &str {
        "fake"
    }

    async fn provision(&self, _: ProvisionInput) -> Result<Workspace> {
        Ok(Workspace::new("local".to_owned(), "/tmp".to_owned()))
    }
}

/// What the two children of a container saw.
struct Seen {
    /// The `review` each resolved before writing its own, if any.
    first_saw: Option<String>,
    second_saw: Option<String>,
    first_review: String,
    versions: [i64; 2],
}

fn review_of(run_id: &str) -> String {
    format!("review by {run_id}")
}

async fn run(container: &str) -> Seen {
    let stores = memory_stores(None);
    put_request(&stores).await;
    for slug in ["a", "b"] {
        put_work_item(&stores, &format!("wi_{slug}"), slug).await;
    }
    // Child run id -> the `review` it resolved before writing its own, if any.
    let resolved: Rc<RefCell<HashMap<String, Option<String>>>> = Rc::default();
    let reads = resolved.clone();
    let mark = Custom::new("custom:mark", move |ctx| {
        let reads = reads.clone();
        async move {
            let review = Some("review".to_owned());
            let wanted = ArtifactRef {
                name: review.clone(),
                required: false,
                ..ArtifactRef::default()
            };
            let prior = ctx.resolve_inputs(&[wanted]).await?.remove(0);
            let run_id = ctx.run().id.clone();
            reads
                .borrow_mut()
                .insert(run_id.clone(), prior.map(|prior| prior.content));
            let spec = ArtifactSpec {
                name: review,
                ..ArtifactSpec::new("review".to_owned(), "review.md".to_owned())
            };
            ctx.record_artifact(&spec, &review_of(&run_id), RecordArtifact::default())
                .await?;
            Ok(completed())
        }
    });
    // A plugin container that runs its children one after another, bound to the listed work items.
    let sequence = Custom::new("custom:sequence", |ctx| async move {
        let NodeDef::Custom(node) = &**ctx.node() else {
            panic!("a node of the test's own")
        };
        for (index, item) in node.extra["workItems"].as_array().unwrap().iter().enumerate() {
            let item = item.as_str().filter(|item| !item.is_empty());
            let options = RunChildOptions {
                branch: Some(index.to_string()),
                work_item_id: item.map(str::to_owned),
                ..RunChildOptions::default()
            };
            ctx.run_child(ChildTarget::Workflow("item".to_owned()), options).await?;
        }
        Ok(completed())
    });
    let engine = Engine::with([workflow(ITEM), workflow(&parent(container))], |options| {
        options.stores = stores;
        options.executors = Some(executors([mark, sequence]));
        options.workspace_provider = Some(Rc::new(Fake));
    });
    let orchestrator = &engine.orchestrator;
    let state = run_for_request(&engine, "parent").await;
    assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
    let links = &state.steps[&state.step_order[0]].children;
    let children = Vec::from_iter(links.iter().map(|link| link.run_id.clone()));
    let [first, second]: [String; 2] = children.try_into().unwrap();
    // The second child was created only after the first had finished: by timing alone the first is its
    // earlier sibling, so only the container and the work items decide what it sees.
    let log = orchestrator.stores().events.read(&state.run.id).await.unwrap();
    let order = log.iter().filter_map(|event| {
        let child = match &event.payload {
            OrreryEventPayload::ChildSpawned(spawned) => &spawned.child_run_id,
            OrreryEventPayload::ChildFinished(finished) => &finished.child_run_id,
            _ => return None,
        };
        Some(format!("{}:{child}", event.event_type().as_str()))
    });
    assert_eq!(
        Vec::from_iter(order),
        [
            format!("child.spawned:{first}"),
            format!("child.finished:{first}"),
            format!("child.spawned:{second}"),
            format!("child.finished:{second}"),
        ]
    );
    let version = async |run_id: &str| {
        let state = orchestrator.get_state(run_id).await.unwrap();
        let review = state.artifacts.values().find(|artifact| artifact.name == "review");
        review.unwrap().version
    };
    let versions = [version(&first).await, version(&second).await];
    let mut resolved = resolved.borrow_mut();
    Seen {
        first_saw: resolved.remove(&first).unwrap(),
        second_saw: resolved.remove(&second).unwrap(),
        first_review: review_of(&first),
        versions,
    }
}

fn keeps_children_apart(container: &str) {
    local(async {
        let seen = run(container).await;
        assert_eq!(seen.first_saw, None);
        assert_eq!(seen.second_saw, None);
        // Nor does versioning count the other child's: each writes its own `review` v1.
        assert_eq!(seen.versions, [1, 1]);
    });
}

#[test]
fn keeps_parallel_branches_under_a_concurrency_limit_apart() {
    keeps_children_apart(
        "{ type: parallel, concurrency: 1, branches: { a: { workflow: item }, b: { workflow: item } } }",
    );
}

#[test]
fn keeps_a_parallel_for_each_branch_that_depends_on_another_apart() {
    keeps_children_apart(
        "{ type: parallel, forEach: { items: vars.items, key: item.slug, dependsOn: item.needs, body: { workflow: item } } }",
    );
}

#[test]
fn keeps_a_parallel_for_each_over_work_items_apart() {
    keeps_children_apart(
        "{ type: parallel, concurrency: 1, forEach: { items: vars.items, key: item.slug, workItemId: item.id, body: { workflow: item } } }",
    );
}

#[test]
fn keeps_a_sequential_containers_children_for_different_work_items_apart() {
    keeps_children_apart("{ type: custom:sequence, workItems: [wi_a, wi_b] }");
}

fn lets_a_child_see_the_earlier_one(container: &str) {
    local(async {
        let seen = run(container).await;
        assert_eq!(seen.first_saw, None);
        assert_eq!(seen.second_saw, Some(seen.first_review));
        assert_eq!(seen.versions, [1, 2]);
    });
}

#[test]
fn lets_loop_iterations_see_the_earlier_one() {
    lets_a_child_see_the_earlier_one(
        "{ type: loop, mode: while, condition: 'iteration < 2', maxIterations: 2, body: { workflow: item } }",
    );
}

#[test]
fn lets_a_sequential_containers_children_see_the_earlier_one() {
    lets_a_child_see_the_earlier_one("{ type: custom:sequence, workItems: ['', ''] }");
}

#[test]
fn lets_a_sequential_containers_children_for_the_same_work_item_see_the_earlier_one() {
    lets_a_child_see_the_earlier_one("{ type: custom:sequence, workItems: [wi_a, wi_a] }");
}
