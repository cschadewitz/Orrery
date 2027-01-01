//! Workflow drafts, by the scripts of the TypeScript's own tests, and what a script cannot hold.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_config::workflow_drafts::Bind;
use orrery_config::{DryRunBound, DryRunControl, workflow_draft_methods};
use orrery_model::{MutationActor, WorkflowDefinition};
use orrery_protocol::{WorkflowDraftDryRunParams, WorkflowDraftDryRunResult};
use orrery_sys::NodeError;
use orrery_sys::fs::faults;
use orrery_testkit::{local, settle};
use orrery_vectors::{load, recorded_here};
use pretty_assertions::assert_eq;
use tokio::sync::oneshot;

use crate::workspace;

#[test]
fn drafts_do_what_the_typescript_does() {
    if !recorded_here("config/workflow-drafts") {
        return;
    }
    load("config/workflow-drafts.scripts").check_values(workspace::answer);
}

const CONFIG: &str = "workflows: ['workflows/*.yaml']\ntemplates: []\n";
const TINY: &str = "id: tiny
name: Tiny
version: '1'
start: start
nodes:
  start: { type: start }
  done: { type: end }
edges:
  - { from: start, to: done }
";

/// Windows does not remove a file that somebody has open.
#[test]
fn says_which_file_it_could_not_remove_when_undoing_a_failed_publish() {
    local(async {
        let (_top, stage) = workspace::set_up(&json!({
            "files": { "orrery.config.yaml": CONFIG, "workflows/tiny.yaml": TINY },
            "host": { "on": { "activate": { "refuse": "activation failed" } } },
        }))
        .await;
        let fresh = json!({ "workflowId": "fresh", "expectedRevision": 0 });
        stage
            .clone()
            .played(
                vec![
                    json!({ "call": "create", "params": { "workflowId": "fresh", "name": "Fresh" } }),
                    json!({ "call": "review", "params": fresh }),
                ],
                false,
            )
            .await;

        let stuck = Path::new(&stage.dir).join("workflows").join("fresh.yaml");
        let path = stuck.clone();
        let guard = faults::on(move |call| {
            (call.syscall == "unlink" && Path::new(call.path) == path).then(|| NodeError::of("EBUSY", "unlink"))
        });
        let params = json!({ "workflowId": "fresh", "expectedRevision": 0, "reviewToken": "<review.reviewToken>" });
        let refused = stage
            .clone()
            .call("publish", &json!({ "params": params }))
            .await
            .unwrap_err();
        let told = "Publishing failed (activation failed) and could not undo its own writes: \
                    workflows/fresh.yaml (EBUSY";
        assert!(refused.message().starts_with(told), "{refused}");
        drop(guard);

        // The layout it wrote was still removed, and the draft is kept for a retry.
        assert!(stuck.exists());
        assert!(!Path::new(&stage.dir).join("workflows/.layout/fresh.json").exists());
        let listed = stage.clone().call("listNew", &json!({})).await.unwrap();
        assert_eq!(listed["drafts"][0]["workflowId"], "fresh");
    });
}

#[test]
fn admits_a_dry_run_under_the_drafts_lock_and_holds_it_until_the_run_is_made() {
    local(async {
        let (_top, stage) = workspace::set_up(&json!({
            "files": { "orrery.config.yaml": CONFIG, "workflows/tiny.yaml": TINY },
        }))
        .await;
        let call = |name: &'static str, params| {
            let stage = stage.clone();
            async move { stage.call(name, &json!({ "params": params })).await }
        };
        call("open", json!({ "workflowId": "tiny" })).await.unwrap();
        let source = stage.dry_run_source("tiny", 0).await.unwrap();

        let (made, making) = oneshot::channel::<()>();
        let (entered, inside) = oneshot::channel::<()>();
        let admitted = tokio::task::spawn_local((source.admit)(Box::new(move |bind: Bind| {
            Box::pin(async move {
                bind()?;
                entered.send(()).unwrap();
                making.await.unwrap();
                Ok(())
            })
        })));
        inside.await.unwrap();

        // An editor's write waits for the admission to finish.
        let edited = Rc::new(Cell::new(false));
        let edit = tokio::task::spawn_local({
            let edited = edited.clone();
            let rename = json!({
                "workflowId": "tiny",
                "expectedRevision": 0,
                "ops": [{ "op": "setWorkflow", "name": "Renamed" }],
            });
            let edit = call("apply", rename);
            async move {
                let view = edit.await.unwrap();
                edited.set(true);
                view
            }
        });
        settle().await;
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        assert!(!edited.get());
        made.send(()).unwrap();
        admitted.await.unwrap().unwrap();
        assert_eq!(edit.await.unwrap()["revision"], 1);
    });
}

struct Control;

#[async_trait(?Send)]
impl DryRunControl for Control {
    async fn dry_run(
        &self,
        _definition: WorkflowDefinition,
        _draft_revision: i64,
        _params: WorkflowDraftDryRunParams,
        _actor: Option<MutationActor>,
        _bound: DryRunBound,
    ) -> Result<WorkflowDraftDryRunResult> {
        Err(OrreryError::new(ErrorCode::NotSupported, "not in this test"))
    }
}

#[test]
fn a_read_only_daemon_has_only_the_reads() {
    let names = |control| {
        let methods = workflow_draft_methods(None, None, control, None);
        methods.into_keys().collect::<Vec<_>>()
    };
    assert_eq!(names(None), ["workflowDrafts.get", "workflowDrafts.listNew"]);
    assert_eq!(
        names(Some(Rc::new(Control))),
        [
            "workflowDrafts.get",
            "workflowDrafts.listNew",
            "workflowDrafts.open",
            "workflowDrafts.create",
            "workflowDrafts.apply",
            "workflowDrafts.undo",
            "workflowDrafts.redo",
            "workflowDrafts.review",
            "workflowDrafts.publish",
            "workflowDrafts.dryRun",
            "workflowDrafts.discard",
            "workflowDrafts.deleteWorkflow",
            "workflowDrafts.renameWorkflow",
        ]
    );
}
