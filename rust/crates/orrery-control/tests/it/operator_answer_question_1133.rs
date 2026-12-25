//! From packages/daemon/test/operator-answer-question-1133.test.ts: an agent's question (#1133)
//! answered through the operator surface's live path. `operator.answer` hands `inputs.answer` the exact
//! target with kind "live", which matches a permission ask or an agent question held by the turn, and
//! nothing parked.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use indexmap::IndexMap;
use orrery_auth::method::{OperatorDecisionKind, OperatorDecisionTarget};
use orrery_base::{AbortSignal, Promise, Result, json};
use orrery_control::control::{AnswerCall, ControlModel};
use orrery_control::live_input_authority::LiveExecutionAuthorities;
use orrery_engine::executors::builtin_executors;
use orrery_model::elicitation::{ElicitationAnswer, encode_elicitation_answer};
use orrery_model::*;
use orrery_protocol::generated::inputs::InputKind;
use orrery_protocol::{InputsAnswerParams, InputsAnswerResult, InputsListParams, LiveInputViewState, OpenInputView};
use orrery_reads::ReadModel;
use orrery_run::live_input::{LiveExecution, LiveHumanInput};
use orrery_run::orchestrator::Orchestrator;
use orrery_schema::Parse;
use orrery_store::memory_stores;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::agent::Agent;
use crate::support::code;
use crate::support::people::Responder;
use crate::support::runs::{Runs, options, workflow};
use crate::support::runtime::control;

const ASK: &str = "
id: ask
name: ask
start: s
nodes:
  s: {type: start}
  work: {type: agent, agent: builder, prompt: Ask}
  end: {type: end}
edges: [{from: s, to: work}, {from: work, to: end}]
";

/// `{ port, executionSignal }`: live input without the daemon's checks around it.
struct Live {
    port: Rc<LiveHumanInput>,
    executions: LiveExecutionAuthorities,
}

impl LiveExecution for Live {
    fn port(&self) -> &Rc<LiveHumanInput> {
        &self.port
    }
    fn execution_signal(&self, run_id: &str) -> AbortSignal {
        self.executions.signal_for(run_id).unwrap()
    }
}

struct Fixture {
    live: Rc<Live>,
    control: ControlModel,
    run_id: String,
    input: OpenInputView,
    done: Promise<Result<RunState>>,
    answers: Rc<RefCell<Vec<Option<ElicitationAnswer>>>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.live.port.close();
        self.live.executions.close();
    }
}

async fn fixture() -> Fixture {
    let form = json!({
        "message": "Which database?",
        "fields": [{
            "key": "db", "kind": "choice", "required": true, "options": [{ "value": "pg", "label": "Postgres" }],
        }],
    });
    let form = Rc::new(ElicitationForm::parse(&form).unwrap());
    let live = Rc::new(Live {
        port: Rc::new(LiveHumanInput::new("boot-a").unwrap()),
        executions: LiveExecutionAuthorities::new(|_, _| Ok(true), Some(60_000.0)).unwrap(),
    });
    let answers: Rc<RefCell<Vec<_>>> = Rc::default();
    let given = answers.clone();
    let agent = Agent::new(move |turn| {
        let (form, given) = (form.clone(), given.clone());
        async move {
            let answer = turn.question(&form, "ask-1").await?;
            given.borrow_mut().push(answer);
            Ok(())
        }
    });
    let mut options = options(memory_stores(None), [workflow(ASK)]);
    let executors = builtin_executors();
    executors.register(agent);
    options.executors = Some(Rc::new(executors));
    options.live_input = Some(live.clone());
    let orchestrator = Runs::new(options);
    let reads = ReadModel::new(orchestrator.clone(), None);
    let run_id = orchestrator.start("ask", None).await.unwrap();
    live.executions
        .bind(&run_id, &MutationActor::new("alice".to_owned()))
        .unwrap();
    let done = {
        let (orchestrator, run_id) = (orchestrator.clone(), run_id.clone());
        Promise::spawn(async move { orchestrator.run(&run_id).await })
    };
    let asked = async {
        loop {
            let params = InputsListParams {
                run_id: Some(run_id.clone()),
                ..InputsListParams::default()
            };
            if let Some(input) = reads.inputs_list(&params, None).await.unwrap().inputs.pop() {
                return input;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    let input = tokio::time::timeout(Duration::from_secs(20), asked).await;
    Fixture {
        live,
        control: control(orchestrator),
        input: input.expect("the question"),
        run_id,
        done,
        answers,
    }
}

impl Fixture {
    /// What `operator.answer` sends for a decision of this kind.
    async fn answer(&self, answer: &ElicitationAnswer, kind: OperatorDecisionKind) -> Result<InputsAnswerResult> {
        let actor = MutationActor::new("alice".to_owned());
        let params = InputsAnswerParams {
            run_id: Some(self.run_id.clone()),
            live: self.input.live.as_ref().map(|live| live.target.clone()),
            ..InputsAnswerParams::new(self.input.id.clone(), encode_elicitation_answer(answer))
        };
        let expected = OperatorDecisionTarget {
            run_id: self.run_id.clone(),
            request_id: self.input.id.clone(),
            step_run_id: self.input.step_run_id.clone(),
            kind,
            guard: None,
        };
        let call = AnswerCall {
            actor: Some(actor.clone()),
            authority: Some(Responder::new(actor)),
            expected: Some(Rc::new(expected)),
        };
        self.control.answer_input(params, call).await
    }

    async fn completed(&self) {
        let state = self.done.clone().await.unwrap();
        assert_eq!(state.run.status, RunStatus::Completed);
    }
}

fn accept(db: &str) -> ElicitationAnswer {
    ElicitationAnswer::Accept {
        content: IndexMap::from([("db".to_owned(), json!(db))]),
    }
}

#[test]
fn takes_an_answer_that_fits_the_questions_form_into_the_live_turn() {
    local(async {
        let f = fixture().await;
        assert_eq!(f.input.kind, InputKind::Question);
        assert_eq!(f.input.live.as_ref().unwrap().state, LiveInputViewState::Pending);
        f.answer(&accept("pg"), OperatorDecisionKind::Live).await.unwrap();
        f.completed().await;
        assert_eq!(*f.answers.borrow(), [Some(accept("pg"))]);
    });
}

#[test]
fn takes_a_decline() {
    local(async {
        let f = fixture().await;
        f.answer(&ElicitationAnswer::Decline, OperatorDecisionKind::Live)
            .await
            .unwrap();
        f.completed().await;
        assert_eq!(*f.answers.borrow(), [Some(ElicitationAnswer::Decline)]);
    });
}

#[test]
fn refuses_content_that_does_not_fit_the_form_and_a_durable_decision_target_leaving_the_question_open() {
    local(async {
        let f = fixture().await;
        let live = OperatorDecisionKind::Live;
        assert!(f.answer(&accept("mysql"), live).await.is_err());
        let decision = f
            .answer(&ElicitationAnswer::Decline, OperatorDecisionKind::Decision)
            .await;
        assert_eq!(code(decision), "RUN_STATE");
        f.answer(&ElicitationAnswer::Decline, live).await.unwrap();
        f.completed().await;
        assert_eq!(*f.answers.borrow(), [Some(ElicitationAnswer::Decline)]);
    });
}
