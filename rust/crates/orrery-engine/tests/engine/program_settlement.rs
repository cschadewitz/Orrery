//! A Request settles as its program run ended, and what comes back is the document that was stored.
//! From packages/engine/test/program-settlement.test.ts.

use std::rc::Rc;

use orrery_admission::program::{ProgramOptions, ProgramService};
use orrery_model::generated::model_request::SubmissionCommand;
use orrery_model::{Request, RequestStatus};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{Engine, workflow};

fn program(end: &str) -> (Engine, ProgramService) {
    let definition = workflow(&format!(
        "id: program\nname: Program\nstart: s\nnodes:\n  s: {{ type: start }}\n  end: {end}\nedges: [{{ from: s, to: end }}]"
    ));
    let engine = Engine::with([definition], |options| {
        options.human_input = Some(Rc::new(PausingHumanInput));
    });
    let program = ProgramService::new(engine.orchestrator.clone(), ProgramOptions::default()).unwrap();
    (engine, program)
}

fn command() -> SubmissionCommand {
    SubmissionCommand::new("Request".to_owned(), "Task".to_owned())
}

async fn stored(engine: &Engine, request: &Request) -> Option<Request> {
    let stores = engine.orchestrator.stores();
    stores.requests.get(&request.id).await.unwrap()
}

/// Submit to a program with this last node and drive it.
fn assert_settles(end: &str, expected: RequestStatus) {
    local(async {
        let (engine, program) = program(end);
        let result = program.submit_and_run(command()).await.unwrap();
        assert_eq!(result.request.status, expected);
        assert_eq!(stored(&engine, &result.request).await, Some(result.request));
    });
}

#[test]
fn settles_success_as_completed() {
    assert_settles("{ type: end, outcome: success }", RequestStatus::Completed);
}

#[test]
fn settles_failure_as_failed() {
    assert_settles("{ type: end, outcome: failure }", RequestStatus::Failed);
}

#[test]
fn settles_a_step_that_could_not_run_as_failed() {
    assert_settles(
        r#"{ type: agent, agent: missing, prompt: "work" }"#,
        RequestStatus::Failed,
    );
}

#[test]
fn leaves_a_paused_request_as_it_was() {
    let gate = r#"{ type: gate, question: "Continue?", options: [yes, no] }"#;
    assert_settles(gate, RequestStatus::Decomposing);
}

#[test]
fn settles_cancelled_as_cancelled() {
    local(async {
        let (engine, program) = program("{ type: end, outcome: success }");
        let admitted = program.submit(command(), Default::default()).await.unwrap();
        let reason = Some("operator cancelled".to_owned());
        let orchestrator = &engine.orchestrator;
        orchestrator.cancel(&admitted.run_id, reason, None, None).await.unwrap();
        let state = orchestrator.get_state(&admitted.run_id).await.unwrap();
        let updated = program.settle(&state).await.unwrap();
        assert_eq!(updated.as_ref().unwrap().status, RequestStatus::Cancelled);
        assert_eq!(updated, stored(&engine, &admitted.request).await);
    });
}
