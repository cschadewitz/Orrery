//! From packages/engine/test/checkpoint-attempt.e2e.test.ts (#357 phase 2): who may start a checkpoint
//! attempt, and of what. Its other case is the shipped ai-sdlc workflow with an agent, which only the
//! engine itself can run.

#[path = "support/checkpoint.rs"]
mod checkpoint;

use std::rc::Rc;

use checkpoint::{Runs, fails};
use orrery_base::{ErrorCode, Json, json};
use orrery_core::workflow::parse_workflow;
use orrery_model::{MutationActor, OrreryEventPayload, RunState, RunStatus};
use orrery_run::orchestrator::{CheckpointAttemptOptions, Orchestrator, StartRunOptions};
use orrery_store::memory_stores;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

const FLOW: &str = r#"
id: flow
name: Flow
version: "1"
start: s
nodes:
  s: { type: start }
  plan: { type: set, vars: { planned: true } }
  build: { type: "custom:build" }
  done: { type: end, outcome: success }
edges: [{ from: s, to: plan }, { from: plan, to: build }, { from: build, to: done }]
"#;

fn person(id: &str) -> MutationActor {
    MutationActor {
        principal_id: id.to_owned(),
        credential_id: None,
        via: None,
    }
}

async fn start(runs: &Runs, actor: Option<MutationActor>) -> RunState {
    let options = StartRunOptions {
        workflow_id: Some("flow".to_owned()),
        actor,
        ..StartRunOptions::default()
    };
    runs.start_and_run(options).await
}

fn of(run_id: &str) -> CheckpointAttemptOptions {
    CheckpointAttemptOptions {
        run_id: run_id.to_owned(),
        checkpoint: None,
        actor: None,
        admission_run_id: None,
        direct_admission_id: None,
    }
}

/// The code and the blockers it is refused with.
async fn refusal(runs: &Rc<Runs>, options: CheckpointAttemptOptions) -> (ErrorCode, Vec<Json>) {
    let refused = runs.start_checkpoint_attempt(options).await.unwrap_err();
    let blockers = refused.details().and_then(|details| details["blockers"].as_array());
    (refused.code().clone(), blockers.cloned().unwrap_or_default())
}

#[test]
fn refuses_a_run_that_did_not_fail_another_principals_run_and_an_unknown_checkpoint_with_reasons() {
    local(async {
        let definition = parse_workflow(FLOW, "<inline>").unwrap();
        let runs = Runs::new(memory_stores(None), [definition], fails(1));
        let alice = person("alice");
        let failed = start(&runs, Some(alice.clone())).await;
        assert_eq!(failed.run.status, RunStatus::Failed);
        let completed = start(&runs, None).await;
        assert_eq!(completed.run.status, RunStatus::Completed);

        let (code, blockers) = refusal(&runs, of(&completed.run.id)).await;
        assert_eq!(code, ErrorCode::RecoveryBlocked);
        assert!(blockers.contains(&json!("not-failed")), "{blockers:?}");
        let bobs = CheckpointAttemptOptions {
            actor: Some(person("bob")),
            ..of(&failed.run.id)
        };
        let (code, blockers) = refusal(&runs, bobs).await;
        assert_eq!(code, ErrorCode::RecoveryBlocked);
        assert!(blockers.contains(&json!("cross-principal")), "{blockers:?}");
        let unknown = CheckpointAttemptOptions {
            checkpoint: Some("no-such-node".to_owned()),
            ..of(&failed.run.id)
        };
        assert_eq!(refusal(&runs, unknown).await.0, ErrorCode::ConfigInvalid);
        assert_eq!(refusal(&runs, of("run_missing")).await.0, ErrorCode::RunNotFound);
        assert_eq!(runs.attempts(&failed.run.id).await, [""; 0]);

        // Its own principal may, and the attempt records who started it.
        let own = CheckpointAttemptOptions {
            actor: Some(alice.clone()),
            ..of(&failed.run.id)
        };
        let attempt = runs.start_checkpoint_attempt(own).await.unwrap();
        let OrreryEventPayload::RunCreated(created) = runs.events(&attempt).await.remove(0).payload else {
            panic!("a run begins with run.created");
        };
        assert_eq!(created.actor, Some(alice));
        assert_eq!(created.checkpoint.unwrap().run_id, failed.run.id);
    });
}
