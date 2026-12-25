//! End to end for #1133 and #1169: the scripted agent asks a question mid-turn over a real ACP session
//! (`elicitation/create`, in the shapes claude-agent-acp and codex-acp send), the run records it as an
//! agent `question` with its form, the answer reaches the agent, and the agent writes what it got back
//! into its deliverable. From packages/engine/test/agent-question-1133.e2e.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{Json, Promise, Result, json};
use orrery_js::json::{from_value, parse, stringify};
use orrery_model::elicitation::encode_elicitation_answer;
use orrery_model::{ELICITATION_DECLINE, OrreryEventType};
use orrery_run::human_input::{HumanAnswer, HumanInputPort, HumanInputQuery, auto_human_input};
use orrery_testkit::{ScriptedAgent, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::harness::{Harness, only_workflow};
use crate::sessions::assert_completed;
use crate::support::starting;

const WORKFLOW: &str = r#"
id: ask
name: Agent asks
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: "Write the note."
    produces:
      - { kind: note, path: "note.md" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
"#;

/// claude-agent-acp's `AskUserQuestion` form.
fn claude_ask() -> Json {
    json!({
        "message": "Which database should the service use?",
        "requestedSchema": {
            "type": "object",
            "properties": {
                "question_0": {
                    "type": "string",
                    "title": "Database",
                    "oneOf": [
                        { "const": "Postgres", "title": "Postgres" },
                        { "const": "SQLite", "title": "SQLite" },
                    ],
                },
                "question_0_custom": { "type": "string", "title": "Other" },
            },
        },
    })
}

/// codex-acp's `request_user_input` form.
fn codex_ask() -> Json {
    json!({
        "message": "Codex needs your input to continue.",
        "requestedSchema": {
            "type": "object",
            "properties": {
                "env": {
                    "type": "string",
                    "title": "Which environment?",
                    "oneOf": [{ "const": "staging", "title": "staging" }],
                },
                "env__note": { "type": "string", "title": "Additional answer or note" },
            },
            "required": ["env"],
        },
    })
}

/// Gives every question the same answer, and keeps the questions.
struct Answering {
    answer: String,
    asked: RefCell<Vec<Rc<HumanInputQuery>>>,
}

impl Answering {
    fn with(answer: &str) -> Rc<Self> {
        Rc::new(Answering {
            answer: answer.to_owned(),
            asked: RefCell::default(),
        })
    }

    fn accepting(content: Json) -> Rc<Self> {
        let answer = from_value(json!({ "action": "accept", "content": content })).unwrap();
        Self::with(&encode_elicitation_answer(&answer))
    }

    /// Each field of the form that the only question asked for, and whether an answer must fill it.
    #[track_caller]
    fn fields(&self) -> Vec<(String, bool)> {
        let asked = self.asked.borrow();
        assert_eq!(asked.len(), 1);
        let form = asked[0].elicitation.as_ref().unwrap();
        form.fields
            .iter()
            .map(|field| (field.key().to_owned(), field.required()))
            .collect()
    }
}

impl HumanInputPort for Answering {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        self.asked.borrow_mut().push(query);
        Ok(Promise::resolved(Ok(Some(self.answer.clone()))))
    }
}

/// What happened in a run whose agent asked.
struct Asked {
    /// The payloads of its `human.requested` and `human.answered` events.
    requested: Vec<Json>,
    answered: Vec<Json>,
    /// What the agent got back.
    answer: Json,
}

async fn run(elicit: Json, human_input: Rc<dyn HumanInputPort>) -> Asked {
    let playbook = json!({ "kinds": { "note": [{ "elicit": elicit, "body": "answer={answer}\n" }] } });
    let h = Harness::with(ScriptedAgent::new(playbook), |options| {
        only_workflow(WORKFLOW)(options);
        options.human_input = Some(human_input);
    });
    let state = h.start_and_run(starting("ask", json!({}))).await;
    assert_completed(&state);
    let note = state
        .artifacts
        .values()
        .find(|artifact| artifact.kind == "note")
        .unwrap();
    let note = std::fs::read_to_string(note.path.as_ref().unwrap()).unwrap();
    let answer = note.lines().find_map(|line| line.split_once("answer=")).unwrap().1;
    Asked {
        requested: h.payloads(&state.run.id, OrreryEventType::HumanRequested).await,
        answered: h.payloads(&state.run.id, OrreryEventType::HumanAnswered).await,
        answer: parse(answer).unwrap(),
    }
}

#[test]
fn reaches_the_person_with_its_form_and_the_answer_reaches_the_agent() {
    local(async {
        let accepted = json!({ "action": "accept", "content": { "question_0": "Postgres" } });
        let port = Answering::accepting(accepted["content"].clone());
        let asked = run(claude_ask(), port.clone()).await;
        let fields = port.fields();
        let keys: Vec<_> = fields.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["question_0", "question_0_custom"]);
        assert_includes(
            &asked.requested[0],
            json!({
                "kind": "question",
                "question": "Which database should the service use?",
                "options": [],
                "agent": { "id": "scripted", "hostId": "local" },
                "context": {
                    "elicitation": { "message": "Which database should the service use?" },
                    "toolCallId": "write-note-1",
                },
            }),
        );
        assert_eq!(asked.answered[0]["answer"], json!(stringify(&accepted)));
        assert_eq!(asked.answer, accepted);
    });
}

#[test]
fn delivers_the_question_of_codex_and_its_required_answer() {
    local(async {
        let port = Answering::accepting(json!({ "env": "staging" }));
        let asked = run(codex_ask(), port.clone()).await;
        let fields = [("env".to_owned(), true), ("env__note".to_owned(), false)];
        assert_eq!(port.fields(), fields);
        assert_eq!(
            asked.answer,
            json!({ "action": "accept", "content": { "env": "staging" } })
        );
    });
}

#[test]
fn tells_the_agent_when_the_person_declines() {
    local(async {
        let asked = run(claude_ask(), Answering::with(ELICITATION_DECLINE)).await;
        assert_eq!(asked.answer, json!({ "action": "decline" }));
    });
}

/// Even an automatic port that was told to pick an option does not fill an agent's form.
#[test]
fn asks_nobody_in_an_unattended_run_and_the_agent_hears_cancel() {
    local(async {
        let asked = run(claude_ask(), auto_human_input(Some("Postgres".to_owned()))).await;
        assert_eq!(asked.answer, json!({ "action": "cancel" }));
    });
}

#[test]
fn declines_a_form_that_asks_for_a_secret_before_anybody_sees_it() {
    local(async {
        let port = Answering::with(ELICITATION_DECLINE);
        let secret = json!({
            "message": "API key?",
            "requestedSchema": {
                "type": "object",
                "properties": { "key": { "type": "string", "_meta": { "codex": { "isSecret": true } } } },
            },
        });
        let asked = run(secret, port.clone()).await;
        assert!(port.asked.borrow().is_empty());
        assert_eq!(asked.requested, Vec::<Json>::new());
        assert_eq!(asked.answer, json!({ "action": "decline" }));
    });
}
