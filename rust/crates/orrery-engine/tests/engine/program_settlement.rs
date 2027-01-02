//! A Request settles as its program run ended, and what comes back is the document that was stored.
//! From packages/engine/test/program-settlement.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_admission::program::{ProgramOptions, ProgramService};
use orrery_model::generated::model_request::SubmissionCommand;
use orrery_model::{Request, RequestStatus};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{AnswerInput, Orchestrator as _, OrchestratorControl as _};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{Engine, workflow};

fn program(end: &str) -> (Engine, ProgramService) {
    programmed(&format!(
        "id: program\nname: Program\nstart: s\nnodes:\n  s: {{ type: start }}\n  end: {end}\nedges: [{{ from: s, to: end }}]"
    ))
}

fn programmed(yaml: &str) -> (Engine, ProgramService) {
    let definition = workflow(yaml);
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

#[test]
fn settles_a_request_whose_run_a_plain_resume_finished_and_tells_its_listener_once() {
    local(async {
        let (engine, program) = programmed(
            r#"id: program
name: Program
start: s
nodes:
  s: { type: start }
  ask: { type: gate, question: "Continue?", options: [yes, no] }
  done: { type: end, outcome: success }
edges: [{ from: s, to: ask }, { from: ask, to: done }]"#,
        );
        let orchestrator = &engine.orchestrator;
        // As `orrery serve` wires it (#2808).
        let settles = program.clone();
        orchestrator.request_run_finished.set(Some(Rc::new(move |state| {
            let settles = settles.clone();
            Box::pin(async move { settles.settle(&state).await.map(drop) })
        })));
        let told = Rc::new(RefCell::new(Vec::new()));
        let heard = told.clone();
        program.set_on_settled(Some(Rc::new(move |request| heard.borrow_mut().push(request.status))));
        let result = program.submit_and_run(command()).await.unwrap();
        assert_eq!(result.request.status, RequestStatus::Decomposing);
        assert!(told.borrow().is_empty());
        // The daemon answers and resumes with the orchestrator itself, not with `ProgramService::resume`.
        let run_id = result.state.run.id.clone();
        let [pending] = orchestrator
            .pending_inputs(Some(&run_id), None)
            .await
            .unwrap()
            .try_into()
            .unwrap();
        let answer = AnswerInput {
            request_id: pending.id.clone(),
            answer: "yes".to_owned(),
            run_id: Some(run_id.clone()),
            ..AnswerInput::default()
        };
        orchestrator.answer(answer).await.unwrap();
        orchestrator.resume(&run_id).await.unwrap();
        let request = stored(&engine, &result.request).await.unwrap();
        assert_eq!(request.status, RequestStatus::Completed);
        assert_eq!(*told.borrow(), [RequestStatus::Completed]);
        // Settling it again, as a caller that drove the run itself does, tells nobody again.
        let state = orchestrator.get_state(&run_id).await.unwrap();
        program.settle(&state).await.unwrap();
        assert_eq!(*told.borrow(), [RequestStatus::Completed]);
    });
}
