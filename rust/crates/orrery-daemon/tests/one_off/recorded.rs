//! The workflow a one-off run leaves in the workflow-version store: only its own approved action starts it,
//! and nobody is shown it who may not see it.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::launch::{LaunchPurpose, LaunchSelection, Launches as _};
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Grant, Permission, ResourceScope, RunScope};
use orrery_base::{ErrorCode, Json, JsonObject, Result, json};
use orrery_coordinator::one_off_start::OneOffStartInput;
use orrery_core::workflow::one_off_workflow_id;
use orrery_js::json::from_value;
use orrery_model::admission_retry::RetryOptions;
use orrery_model::submission::{DirectAdmissionAuthority, DirectAdmissionCommand};
use orrery_model::{EvalTrial, MutationActor, RunCoordinator, RunCoordinatorAttribution, RunOneOff, RunStatus};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::enabled;
use crate::world::{LOOKALIKE, Served, WORKSPACE_ID, World, configuration, over_child, quick, via};

/// A daemon that ran one, and answers clients.
struct Started {
    world: World,
    daemon: Served,
    token: String,
    input: OneOffStartInput,
    /// The recorded workflow's.
    id: String,
}

async fn started() -> Started {
    let world = World::new(&configuration()).await;
    let (token, approver) = world.owner().await;
    let input = world.approved(&approver, &quick());
    world.started(&input).await;
    world.drives(1).await;
    Started {
        daemon: world.serve().await,
        id: one_off_workflow_id(&via().action, &input.graph_revision),
        world,
        token,
        input,
    }
}

/// `runs.admit` of the workflow with these fields, under this key.
fn with(at: &Json, more: Json) -> Json {
    let mut fields = at.as_object().unwrap().clone();
    fields.extend(more.as_object().unwrap().clone());
    fields.into()
}

fn vars() -> JsonObject {
    JsonObject::from_iter([("area".to_owned(), json!("app"))])
}

const NO_OTHER_WAY: &str = "starts no other way";

#[test]
fn it_starts_no_other_way_over_the_wire() {
    let _on = enabled();
    local(async {
        let Started {
            world,
            daemon,
            token,
            input,
            id,
        } = started().await;
        let parents = world.roots().await;
        let at = json!({ "workflowId": id, "workflowVersion": "1", "vars": vars() });
        let origin = json!({
            "workspaceId": "00000000-0000-4000-8000-000000000009",
            "runId": "run_00000000-0000-4000-8000-000000000009",
        });
        for (method, params) in [
            ("runs.start", at.clone()),
            ("runs.admit", with(&at, json!({ "idempotencyKey": "a" }))),
            (
                "runs.admit",
                with(&at, json!({ "idempotencyKey": "b", "origin": origin })),
            ),
        ] {
            let refused = daemon.refusal(&token, method, params).await;
            assert!(refused.message.contains(NO_OTHER_WAY), "{refused:?}");
        }
        // Nor by saying it is one.
        let one_off = json!({ "oneOff": { "task": "Tidy up", "graphRevision": input.graph_revision } });
        for method in ["runs.start", "runs.admit"] {
            let refused = daemon.refusal(&token, method, with(&at, one_off.clone())).await;
            assert_eq!(refused.message, format!("invalid params for '{method}'"));
        }
        assert_eq!(world.roots().await, parents);
        daemon.close().await;
    });
}

/// Someone who may do everything but start a one-off workflow.
struct Anyone(MutationActor);

#[async_trait(?Send)]
impl DirectAdmissionAuthority for Anyone {
    fn workspace_id(&self) -> &str {
        WORKSPACE_ID
    }
    fn actor(&self) -> &MutationActor {
        &self.0
    }
    async fn authorize(&self, _: &DirectAdmissionCommand) -> Result<()> {
        Ok(())
    }
    async fn on_run_admitted(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

#[test]
fn it_starts_no_other_way_inside_the_daemon() {
    let _on = enabled();
    local(async {
        let Started { world, input, id, .. } = started().await;
        let parents = world.roots().await;
        let engine = &world.app.orchestrator;
        let at = StartRunOptions {
            workflow_id: Some(id.clone()),
            workflow_version: Some("1".to_owned()),
            vars: Some(vars()),
            ..StartRunOptions::default()
        };
        let trial = json!({ "experimentId": "e", "trialId": "t", "caseId": "c", "variantId": "v", "repeat": 1 });
        let trial: EvalTrial = from_value(trial).unwrap();
        let below = StartRunOptions {
            parent_run_id: Some(parents[0].clone()),
            ..at.clone()
        };
        for options in [at.clone(), below] {
            let refused = engine.start_run(options, None).await.unwrap_err();
            assert!(refused.message().contains(NO_OTHER_WAY), "{refused:?}");
        }
        let tried = StartRunOptions {
            eval_trial: Some(trial.clone()),
            ..at.clone()
        };
        let refused = engine.validate_start_run(&tried, None).await.err().unwrap();
        assert!(refused.message().contains(NO_OTHER_WAY), "{refused:?}");
        for purpose in [LaunchPurpose::Workflow, LaunchPurpose::Request] {
            let selection = LaunchSelection {
                purpose,
                workflow_version: Some("1".to_owned()),
                ..LaunchSelection::workflow(&id)
            };
            let launch = world.app.generations.capture_launch(selection).await.unwrap();
            let options = StartRunOptions {
                actor: Some(input.approver.clone()),
                vars: Some(vars()),
                ..StartRunOptions::default()
            };
            let refused = launch.start_run(options).await.unwrap_err();
            assert!(refused.message().contains(NO_OTHER_WAY), "{refused:?}");
        }

        // The marker passes the guard only with the action whose id the workflow has.
        let one_off = RunOneOff {
            task: "Tidy up".to_owned(),
            graph_revision: input.graph_revision.clone(),
        };
        let coordinator = |action: &str| RunCoordinator {
            workspace_id: WORKSPACE_ID.to_owned(),
            thread_id: via().coordinator,
            action_id: action.to_owned(),
            attribution: RunCoordinatorAttribution::Verified,
        };
        let marked = StartRunOptions {
            one_off: Some(one_off.clone()),
            ..at
        };
        for coordinator in [Some(coordinator("other")), None] {
            let options = StartRunOptions {
                coordinator,
                ..marked.clone()
            };
            let refused = engine.start_run(options, None).await.unwrap_err();
            assert!(refused.is(ErrorCode::RunState), "{refused:?}");
        }
        // Nor is a one-off run also an eval trial.
        let own = coordinator(&via().action);
        let both = StartRunOptions {
            coordinator: Some(own.clone()),
            eval_trial: Some(trial),
            ..marked
        };
        let refused = engine.validate_start_run(&both, None).await.err().unwrap();
        assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
        // An admission that names one needs the authority of its action.
        let command = DirectAdmissionCommand {
            workflow_id: id,
            workflow_version: Some("1".to_owned()),
            vars: Some(vars()),
            one_off: Some(one_off),
            coordinator: Some(own),
            ..DirectAdmissionCommand::default()
        };
        let retry = RetryOptions {
            idempotency_key: Some("c".to_owned()),
        };
        let authority = Rc::new(Anyone(input.approver.clone()));
        let refused = world.app.direct_admissions.admit_run(&command, retry, authority).await;
        assert!(refused.as_ref().unwrap_err().is(ErrorCode::RunState), "{refused:?}");
        assert_eq!(world.roots().await, parents);
    });
}

#[test]
fn it_does_not_stop_a_persons_workflow_whose_id_looks_like_one() {
    let _on = enabled();
    local(async {
        let Started {
            world, daemon, token, ..
        } = started().await;
        let params = json!({ "workflowId": LOOKALIKE, "idempotencyKey": "mine" });
        let answer = daemon.call(&token, "runs.admit", params).await.unwrap();
        assert_eq!(answer["state"], json!("accepted"), "{answer}");
        world.drives(2).await;
        let run_id = answer["runId"].as_str().unwrap();
        let summary = world.app.orchestrator.get_summary(run_id).await.unwrap();
        assert_eq!((summary.status, summary.one_off), (RunStatus::Completed, None));
        daemon.close().await;
    });
}

#[test]
fn it_is_not_taken_for_a_persons_workflow_that_is_registered_under_the_same_id() {
    let _on = enabled();
    local(async {
        let world = World::new(&configuration()).await;
        let (token, approver) = world.owner().await;
        let mut other = (**world.app.generations.current().workflows.get(LOOKALIKE).unwrap()).clone();
        "2".clone_into(&mut other.version);
        other.vars.clear();
        other.vars.insert("other".to_owned(), json!(1));
        let engine = &world.app.orchestrator;
        engine.stores().workflows.put(&other).await.unwrap();
        let daemon = world.serve().await;
        let stored = json!({ "workflowId": LOOKALIKE, "workflowVersion": "2" });
        for (method, params) in [
            ("runs.start", stored.clone()),
            ("runs.admit", with(&stored, json!({ "idempotencyKey": "a" }))),
        ] {
            let refused = daemon.refusal(&token, method, params).await;
            assert!(refused.message.contains(NO_OTHER_WAY), "{refused:?}");
        }
        let options = StartRunOptions {
            workflow_id: Some(LOOKALIKE.to_owned()),
            workflow_version: Some("2".to_owned()),
            actor: Some(approver),
            ..StartRunOptions::default()
        };
        let refused = engine.start_run(options, None).await.unwrap_err();
        assert!(refused.message().contains(NO_OTHER_WAY), "{refused:?}");
        assert_eq!(world.runs().await, [""; 0]);
        // The registered one starts, with and without its version.
        for params in [
            json!({ "workflowId": LOOKALIKE, "idempotencyKey": "b" }),
            json!({ "workflowId": LOOKALIKE, "workflowVersion": "1", "idempotencyKey": "c" }),
        ] {
            let answer = daemon.call(&token, "runs.admit", params).await.unwrap();
            assert_eq!(answer["state"], json!("accepted"), "{answer}");
        }
        world.drives(2).await;
        daemon.close().await;
    });
}

#[test]
fn it_is_hidden_with_everything_it_runs_from_a_credential_limited_to_named_workflows() {
    let _on = enabled();
    local(async {
        let world = World::new(&configuration()).await;
        let input = world.approved(&world.owner().await.1, &over_child());
        world.started(&input).await;
        world.drives(1).await;
        let runs = world.runs().await;
        assert_eq!(runs.len(), 3);
        let daemon = world.serve().await;
        let limited = world.issue(IssueOptions {
            principal: "limited".to_owned(),
            permissions: Some(vec![
                Permission::RunsRead,
                Permission::RunsStart,
                Permission::WorkflowsRead,
            ]),
            scope: Some(ResourceScope {
                workflows: Grant::Only(vec!["child".to_owned(), "inner".to_owned()]),
                runs: RunScope::All,
                plans: None,
            }),
            ..IssueOptions::default()
        });
        let (token, _) = limited.await;
        let listed = daemon.call(&token, "runs.list", json!({})).await.unwrap();
        assert_eq!(listed["runs"], json!([]));
        for run_id in runs {
            daemon.refusal(&token, "runs.get", json!({ "runId": run_id })).await;
        }
        let id = one_off_workflow_id(&via().action, &input.graph_revision);
        let at = json!({ "workflowId": id, "workflowVersion": "1" });
        for (method, params) in [
            ("runs.start", at.clone()),
            ("runs.admit", with(&at, json!({ "idempotencyKey": "x" }))),
            ("workflows.get", json!({ "id": id, "version": "1" })),
        ] {
            let refused = daemon.refusal(&token, method, params).await;
            assert_eq!(refused.code, "WORKFLOW_NOT_FOUND", "{method}");
        }
        daemon.close().await;
    });
}
