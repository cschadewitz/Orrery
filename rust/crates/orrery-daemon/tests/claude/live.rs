//! Answers a person gives through Orrery's live answer path, from the run's open inputs to the model.

use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Promise, Result, json};
use orrery_contracts::agents::registry::AgentRegistry;
use orrery_control::control::{AnswerCall, ControlModel, ControlModelOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{WorkflowRegistry, parse_workflow};
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{Value, stringify, to_value};
use orrery_model::elicitation::{ElicitationAnswer, encode_elicitation_answer};
use orrery_model::{MutationActor, RunState, RunStatus};
use orrery_protocol::generated::inputs::InputKind;
use orrery_protocol::{InputsAnswerParams, InputsListParams, OpenInputView};
use orrery_reads::ReadModel;
use orrery_run::live_input::{LiveAnswerAuthority, LiveDecisionTarget, LiveExecution, LiveHumanInput};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::memory_stores;
use pretty_assertions::assert_eq;

use crate::model::{bash, call};
use crate::place::{Place, local_host, real, says, sessions};

/// `{ port, executionSignal }`: live input without the daemon's checks around it.
struct Live(Rc<LiveHumanInput>);

#[async_trait(?Send)]
impl LiveExecution for Live {
    fn port(&self) -> &Rc<LiveHumanInput> {
        &self.0
    }
    fn execution_signal(&self, _run_id: &str) -> AbortSignal {
        AbortSignal::never()
    }
}

/// A person whose authority is not in question.
struct Alice(MutationActor);

#[async_trait(?Send)]
impl LiveAnswerAuthority for Alice {
    fn actor(&self) -> &MutationActor {
        &self.0
    }
    async fn authorize(&self, _target: &LiveDecisionTarget, _standing: bool) -> Result<()> {
        Ok(())
    }
}

/// A run of one Claude turn that waits for a person.
struct Waiting {
    live: Rc<Live>,
    control: ControlModel,
    input: OpenInputView,
    done: Promise<Result<RunState>>,
}

impl Waiting {
    /// Starts a run whose prompt is `text`, and waits until it asks.
    async fn on(p: &Place, text: &str) -> Waiting {
        let mut workflows = WorkflowRegistry::default();
        let text = stringify(&Value::from(text));
        let workflow = format!(
            "
id: one
name: one
start: s
nodes:
  s: {{type: start}}
  work: {{type: agent, agent: claude, prompt: {text}}}
  end: {{type: end}}
edges: [{{from: s, to: work}}, {{from: work, to: end}}]
"
        );
        workflows.register(parse_workflow(&workflow, "<inline>").unwrap());
        let agents = AgentRegistry::new(orrery_base::system_clock());
        agents.add_host(local_host()).unwrap();
        agents.add_agent(p.agent(json!({}))).unwrap();
        std::fs::create_dir(p.dir.join("runs")).unwrap();
        let live = Rc::new(Live(Rc::new(LiveHumanInput::new("boot").unwrap())));
        let orchestrator = Orchestrator::new(OrchestratorOptions {
            workspace_provider: Some(Rc::new(LocalWorkspaceProvider::new(p.at("runs")))),
            live_input: Some(live.clone()),
            ..OrchestratorOptions::new(
                memory_stores(None),
                Rc::new(agents),
                Rc::new(workflows),
                Rc::new(TemplateRegistry::default()),
                Rc::new(sessions(&p.at("orrery"))),
            )
        });
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
        let start = StartRunOptions {
            workflow_id: Some("one".to_owned()),
            ..StartRunOptions::default()
        };
        let run_id = orchestrator.start_run(start, None).await.unwrap();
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
                if let Some(ended) = done.peek() {
                    panic!(
                        "the run ended without asking: {:?}",
                        ended.map(|state| to_value(&state.run))
                    );
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let input = tokio::time::timeout(Duration::from_secs(60), asked).await;
        Waiting {
            live,
            input: input.expect("what the run asks"),
            control: ControlModel::new(ControlModelOptions {
                orchestrator,
                reads,
                generations: None,
                permissions_file: None,
                config: None,
                clock: None,
            }),
            done,
        }
    }

    /// Alice answers, and the run goes on to its end.
    async fn answer(self, option: &str, note: Option<&str>) {
        let alice = MutationActor::new("alice".to_owned());
        let params = InputsAnswerParams {
            run_id: Some(self.input.run_id.clone()),
            live: self.input.live.as_ref().map(|live| live.target.clone()),
            note: note.map(str::to_owned),
            ..InputsAnswerParams::new(self.input.id.clone(), option.to_owned())
        };
        let call = AnswerCall {
            actor: Some(alice.clone()),
            authority: Some(Rc::new(Alice(alice))),
            expected: None,
        };
        self.control.answer_input(params, call).await.expect("the answer taken");
        let state = self.done.await.expect("the run");
        assert_eq!(state.run.status, RunStatus::Completed);
        self.live.0.close();
    }
}

/// #1122.
#[test]
fn tells_the_model_a_persons_decline_note_given_through_orrerys_live_answer_path() {
    real(async |p| {
        const NOTE: &str = "orrery-1122-note: use make clean instead";
        let run = Waiting::on(p, &bash(&format!("echo x > {}", p.at("declined-1122.txt")))).await;
        let decline = run.input.options.iter().find(|option| option.destructive == Some(true));
        let decline = decline.expect("a way to decline").id.clone();
        let before = p.model.count();
        run.answer(&decline, Some(NOTE)).await;
        // The declined command did not run, and the model was told the person's note with the decline.
        assert!(!p.exists("declined-1122.txt"));
        says(
            &p.model.told(before),
            &format!("The person declined this tool call. Their note: {NOTE}"),
        );
    });
}

/// #1135.
#[test]
fn puts_claudes_question_to_the_person_and_gives_the_model_their_answer() {
    real(async |p| {
        const QUESTION: &str = "Which database should the service use?";
        let ask = json!({
            "questions": [{
                "question": QUESTION,
                "header": "Database",
                "multiSelect": false,
                "options": [
                    { "label": "Postgres", "description": "Relational" },
                    { "label": "SQLite", "description": "Embedded" },
                ],
            }],
        });
        let run = Waiting::on(p, &call("AskUserQuestion", ask)).await;
        assert_eq!(run.input.kind, InputKind::Question);
        let context = to_value(&run.input.context);
        let fields = context["elicitation"]["fields"].as_array().expect("a form");
        let fields: Vec<_> = fields.iter().map(|field| [&field["key"], &field["kind"]]).collect();
        assert_eq!(fields, [["question_0", "choice"], ["question_0_custom", "text"]]);
        let before = p.model.count();
        let content = [("question_0", "Postgres"), ("question_0_custom", "with pgvector")];
        let answer = ElicitationAnswer::Accept {
            content: content.map(|(key, value)| (key.to_owned(), json!(value))).into(),
        };
        run.answer(&encode_elicitation_answer(&answer), None).await;
        // Claude Code's own tool result for the answer, as the model reads it.
        let told = p.model.told(before);
        says(&told, &format!(r#"\"{QUESTION}\"=\"Postgres\""#));
        says(&told, "with pgvector");
    });
}
