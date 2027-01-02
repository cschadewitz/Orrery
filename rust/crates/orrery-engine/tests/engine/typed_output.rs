//! A typed step result through a run (#1172): a step with `output` asks its session for a final answer
//! of that shape, the engine checks the answer, records it as a JSON artifact the next step reads, and
//! fails the step on an answer of another shape or a session that cannot ask. From
//! packages/engine/test/typed-output-1172.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, JsonObject, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{CodeReviewTarget, OpenSessionOptions, PromptOptions, TurnResult};
use orrery_core::workflow::{ValidationContext, validate_workflow};
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::{Artifact, RunState, RunStatus};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::ArtifactQuery;
use orrery_testkit::{FakeSession, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::sessions::{Sessions, assert_completed, engine, said, session};
use crate::support::{Engine, workflow};

const TYPED: &str = r#"
id: typed
name: Typed
start: s
nodes:
  s: { type: start }
  verdict:
    type: agent
    agent: { role: coder }
    prompt: "judge it"
    output:
      kind: decision
      schema:
        type: object
        properties: { approve: { type: boolean }, reason: { type: string } }
        required: [approve, reason]
        additionalProperties: false
  next:
    type: agent
    agent: { role: coder }
    prompt: "approve={{ inputs.verdict.data.approve }} reason={{ inputs.verdict.data.reason }}"
    inputs: [{ name: verdict }]
  e: { type: end }
edges: [{ from: s, to: verdict }, { from: verdict, to: next }, { from: next, to: e }]
"#;

const PROPERTIES: &str = "properties: { approve: { type: boolean }, reason: { type: string } }";

/// A made-up secret value, standing in for one a session of the run read (#336).
const SECRET: &str = "ghp_typed-output-synthetic-secret-1172";
/// One whose JSON form differs from the value: a quote and a backslash are escaped (#1137 review).
const QUOTED_SECRET: &str = r#"dummy"secret\1137"#;

/// How a session was opened.
pub struct Opened {
    pub output_schema: Option<JsonObject>,
    pub read_only: bool,
}

/// What a session was asked. The first session is number 1.
pub struct Asked {
    pub session: usize,
    pub text: String,
    pub output_schema: Option<JsonObject>,
    pub review: Option<CodeReviewTarget>,
}

/// One workflow, on one agent whose sessions the test plays.
pub struct Lab {
    pub engine: Engine,
    pub sessions: Rc<Sessions>,
    pub opened: Rc<RefCell<Vec<Opened>>>,
    pub prompts: Rc<RefCell<Vec<Asked>>>,
}

impl Lab {
    /// Each session reads `secrets`, can do what `able` lets it, and ends a turn as `answer` says for
    /// the prompt, whose number comes with it, from 1.
    pub fn new(
        source: &str,
        session_mode: &str,
        secrets: &[&str],
        able: impl Fn(&OpenSessionOptions, &mut FakeSession) + 'static,
        answer: impl Fn(&PromptOptions, usize) -> TurnResult + 'static,
    ) -> Self {
        let secrets: Vec<String> = secrets.iter().map(|&secret| secret.to_owned()).collect();
        let opened = Rc::new(RefCell::new(Vec::new()));
        let prompts = Rc::new(RefCell::new(Vec::new()));
        let answer = Rc::new(answer);
        let (opens, prompted) = (opened.clone(), prompts.clone());
        let sessions = Sessions::new(move |options, n| {
            if let Some(tell) = &options.on_secret_values {
                tell(&secrets);
            }
            opens.borrow_mut().push(Opened {
                output_schema: options.output_schema.clone(),
                read_only: options.read_only,
            });
            let mut session = session(options, n);
            able(options, &mut session);
            let (prompted, answer) = (prompted.clone(), answer.clone());
            session.on_prompt = Some(Box::new(move |input, options| {
                let mut prompted = prompted.borrow_mut();
                prompted.push(Asked {
                    session: n,
                    text: said(&input),
                    output_schema: options.output_schema.clone(),
                    review: options.review.clone(),
                });
                let result = answer(&options, prompted.len());
                Box::pin(async { Ok(result) })
            }));
            Ok(session)
        });
        let agent = json!([{ "id": "codex", "command": "unused", "roles": ["coder"], "sessionMode": session_mode }]);
        let engine = engine(source, agent, &sessions, |options| {
            options.secret_use = Some(Rc::new(|_, _| Box::pin(async { Ok(()) })));
        });
        Lab {
            engine,
            sessions,
            opened,
            prompts,
        }
    }

    /// The artifacts of a run with this name.
    pub async fn named(&self, state: &RunState, name: &str) -> Vec<Artifact> {
        let query = ArtifactQuery {
            run_id: Some(state.run.id.clone()),
            name: Some(name.to_owned()),
            ..ArtifactQuery::default()
        };
        self.engine.orchestrator.stores().artifacts.list(query).await.unwrap()
    }

    pub async fn content(&self, artifact: &Artifact) -> String {
        let stores = self.engine.orchestrator.stores();
        stores.artifacts.content(&artifact.id).await.unwrap()
    }
}

/// That the run failed, with this error.
#[track_caller]
pub fn assert_failed(state: &RunState, code: ErrorCode, message: &str) {
    assert_eq!(state.run.status, RunStatus::Failed);
    let error = state.run.error.as_ref().unwrap();
    assert_eq!(error.code, code.as_str(), "{}", error.message);
    assert!(error.message.contains(message), "{}", error.message);
}

/// The errors of a workflow, by message.
pub fn errors(source: &str) -> Vec<String> {
    let checked = validate_workflow(&workflow(source), &ValidationContext::default());
    checked.errors.into_iter().map(|error| error.message).collect()
}

/// Sessions that answer a prompt for a shape with `answer`. The first turn ends with `first`: a cancelled one is
/// ended by its time limit.
fn answering(source: &str, answer: Option<&str>, first: StopReason) -> Lab {
    let answer = answer.map(str::to_owned);
    Lab::new(
        source,
        "per-step",
        &[SECRET, QUOTED_SECRET],
        |_, session| session.structured_output = true,
        move |options, n| {
            let mut result = TurnResult::new(if n == 1 { first.clone() } else { StopReason::EndTurn }, 1);
            result.timed_out = result.stop_reason == StopReason::Cancelled;
            result.final_answer = answer.clone().filter(|_| options.output_schema.is_some());
            result
        },
    )
}

async fn run(lab: &Lab) -> RunState {
    lab.engine.start_and_run("typed", json!({})).await
}

/// That nothing was recorded for the typed step, and that the step after it never ran.
async fn assert_nothing_recorded(lab: &Lab, state: &RunState) {
    assert_eq!(lab.prompts.borrow().len(), 1);
    assert_eq!(lab.named(state, "verdict").await, []);
}

#[test]
fn asks_for_the_shape_records_the_matching_answer_as_json_and_the_next_step_reads_it() {
    local(async {
        let answer = r#"{"approve":true,"reason":"tests pass"}"#;
        let lab = answering(TYPED, Some(answer), StopReason::EndTurn);
        let state = run(&lab).await;
        assert_completed(&state);
        let prompts = lab.prompts.take();
        let schema = Json::from(prompts[0].output_schema.clone().unwrap());
        assert_includes(&schema, json!({ "type": "object", "required": ["approve", "reason"] }));
        // The step that declares no output asks for no shape.
        assert_eq!(prompts[1].output_schema, None);
        let text = &prompts[1].text;
        assert!(text.contains("approve=true reason=tests pass"), "{text}");
        assert_includes(
            &to_value(&lab.named(&state, "verdict").await[0]),
            json!({
                "kind": "decision",
                "mediaType": "application/json",
                "data": { "approve": true, "reason": "tests pass" },
            }),
        );
    });
}

#[test]
fn fails_the_step_on_an_answer_of_another_shape_on_text_that_is_not_json_and_on_no_answer() {
    local(async {
        for (answer, message) in [
            (Some(r#"{"approve":"yes"}"#), "does not match the output schema"),
            (Some("Looks good to me."), "is not JSON"),
            (None, "gave no final answer"),
        ] {
            let lab = answering(TYPED, answer, StopReason::EndTurn);
            let state = run(&lab).await;
            assert_failed(&state, ErrorCode::ArtifactInvalid, message);
            assert_nothing_recorded(&lab, &state).await;
        }
    });
}

#[test]
fn stores_the_redacted_answer_when_it_still_matches_so_no_secret_value_reaches_the_artifact() {
    local(async {
        let answer = json!({ "approve": true, "reason": format!("token {SECRET} works") }).to_string();
        let lab = answering(TYPED, Some(&answer), StopReason::EndTurn);
        let state = run(&lab).await;
        assert_completed(&state);
        let artifacts = lab.named(&state, "verdict").await;
        let data = to_value(&artifacts[0].data);
        assert_eq!(data["approve"], true);
        assert!(!data.to_string().contains(SECRET), "{data}");
        let body = lab.content(&artifacts[0]).await;
        assert!(!body.contains(SECRET), "{body}");
        // The stored bytes are JSON that still matches the schema.
        assert_eq!(parse(&body).unwrap(), data);
    });
}

#[test]
fn takes_no_answer_from_a_turn_that_was_refused_or_cut_off_even_one_that_matches() {
    local(async {
        for (stop, name) in [(StopReason::Refusal, "refusal"), (StopReason::MaxTokens, "max_tokens")] {
            let lab = answering(TYPED, Some(r#"{"approve":true,"reason":"fine"}"#), stop);
            let state = run(&lab).await;
            assert_failed(&state, ErrorCode::ArtifactInvalid, &format!("ended with {name}"));
            assert_nothing_recorded(&lab, &state).await;
        }
    });
}

#[test]
fn takes_no_answer_from_a_turn_over_its_time_limit_also_with_a_required_deliverable() {
    // #2671
    let with_file = TYPED.replace(
        "    prompt: \"judge it\"\n",
        "    prompt: \"judge it\"\n    \
         produces: [{ kind: generic, name: notes, path: \"never-written-2671.md\" }]\n    \
         completion: { mode: turn-end, maxFollowUps: 2, maxAttempts: 1, timeoutMs: 5000 }\n",
    );
    assert_ne!(with_file, TYPED);
    local(async {
        let answer = r#"{"approve":true,"reason":"fine"}"#;
        let lab = answering(&with_file, Some(answer), StopReason::Cancelled);
        let state = run(&lab).await;
        assert_failed(&state, ErrorCode::StepTimeout, "went over its time limit of 5000 ms");
        assert_eq!(lab.prompts.borrow().len(), 1);
        assert_eq!(state.artifacts.len(), 0);
    });
}

#[test]
fn stops_at_a_refused_typed_turn_with_no_collection_no_follow_up_and_no_retry() {
    // An ordinary deliverable the agent did not write, with room for follow-ups and retries: a refusal
    // must reach none of them.
    let with_file = TYPED.replace(
        "    prompt: \"judge it\"\n",
        "    prompt: \"judge it\"\n    \
         produces: [{ kind: generic, name: notes, path: \"never-written-1137.md\" }]\n    \
         completion: { mode: turn-end, maxFollowUps: 2, maxAttempts: 3 }\n",
    );
    assert_ne!(with_file, TYPED);
    local(async {
        let answer = r#"{"approve":true,"reason":"fine"}"#;
        let lab = answering(&with_file, Some(answer), StopReason::Refusal);
        let state = run(&lab).await;
        assert_failed(&state, ErrorCode::ArtifactInvalid, "ended with refusal");
        // One prompt only: no follow-up about the missing file, and no second attempt.
        assert_eq!(lab.prompts.borrow().len(), 1);
        assert_eq!(state.artifacts.len(), 0);
        assert_eq!(lab.named(&state, "").await, []);
        let verdicts = state.steps.values().filter(|step| step.node_id == "verdict");
        assert_eq!(verdicts.count(), 1);
    });
}

#[test]
fn redacts_the_parsed_answer_keys_and_nested_fields_included_before_it_becomes_json() {
    let open = TYPED.replace(
        PROPERTIES,
        "properties: { approve: { type: boolean }, reason: { type: string }, notes: { type: object, \
         additionalProperties: { type: object, additionalProperties: { type: string } } } }",
    );
    assert_ne!(open, TYPED);
    let mut notes = JsonObject::new();
    notes.insert(
        format!("key {QUOTED_SECRET}"),
        json!({ "deeper": format!("and {QUOTED_SECRET} again"), "plain": SECRET }),
    );
    let answer = json!({ "approve": true, "reason": format!("quoted {QUOTED_SECRET} here"), "notes": notes });
    let answer = stringify(&answer);
    // The JSON text spells the secret escaped, so redacting the text alone would miss it.
    assert!(!answer.contains(QUOTED_SECRET));
    let escaped = stringify(&json!(QUOTED_SECRET));
    let escaped = &escaped[1..escaped.len() - 1];
    assert!(answer.contains(escaped));
    local(async {
        let lab = answering(&open, Some(&answer), StopReason::EndTurn);
        let state = run(&lab).await;
        assert_completed(&state);
        let artifacts = lab.named(&state, "verdict").await;
        let data = to_value(&artifacts[0].data);
        let body = lab.content(&artifacts[0]).await;
        let stored = parse(&body).unwrap();
        for text in [&body, &stringify(&stored), &stringify(&data)] {
            assert!(!text.contains(SECRET), "{text}");
            assert!(!text.contains(escaped), "{text}");
            assert!(!text.contains("secret"), "{text}");
        }
        assert_eq!(
            stored,
            json!({
                "approve": true,
                "reason": "quoted [REDACTED] here",
                "notes": { "key [REDACTED]": { "deeper": "and [REDACTED] again", "plain": "[REDACTED]" } },
            }),
        );
        assert_eq!(data, stored);
    });
}

#[test]
fn fails_the_step_recording_nothing_when_the_redacted_answer_no_longer_matches() {
    let pinned = TYPED.replace(
        PROPERTIES,
        r#"properties: { approve: { type: boolean }, reason: { type: string, pattern: "^ghp_" } }"#,
    );
    assert_ne!(pinned, TYPED);
    local(async {
        let answer = json!({ "approve": true, "reason": SECRET }).to_string();
        let lab = answering(&pinned, Some(&answer), StopReason::EndTurn);
        let state = run(&lab).await;
        let why = "once Orrery redacts it the answer no longer matches";
        assert_failed(&state, ErrorCode::ArtifactInvalid, why);
        let error = stringify(&to_value(&state.run.error));
        assert!(!error.contains(SECRET), "{error}");
        assert_nothing_recorded(&lab, &state).await;
    });
}

/// The TypeScript test counts the redactor's calls. Here the secrets themselves tell how often the
/// answer went through it: each one holds the mark of the one before, so that every pass takes one more
/// word off the text. The answer is redacted once as data and once as text, and the schema takes the
/// answer itself and what these two leave of it. A result checked and then redacted once more, or once
/// less, would not match it.
#[test]
fn checks_the_bytes_the_store_keeps_with_one_redaction_at_the_write() {
    let pinned = TYPED.replace(
        PROPERTIES,
        "properties: { approve: { type: boolean }, \
         reason: { type: string, pattern: \"^one two (three ghp_|.REDACTED.$)\" } }",
    );
    assert_ne!(pinned, TYPED);
    local(async {
        let answer = json!({ "approve": true, "reason": format!("one two three {SECRET}") }).to_string();
        let lab = Lab::new(
            &pinned,
            "per-step",
            &[SECRET, "three [REDACTED]", "two [REDACTED]", "one [REDACTED]"],
            |_, session| session.structured_output = true,
            move |options, _| {
                let mut result = TurnResult::new(StopReason::EndTurn, 1);
                result.final_answer = options.output_schema.is_some().then(|| answer.clone());
                result
            },
        );
        let state = run(&lab).await;
        assert_completed(&state);
        let artifacts = lab.named(&state, "verdict").await;
        let kept = json!({ "approve": true, "reason": "one two [REDACTED]" });
        assert_eq!(parse(&lab.content(&artifacts[0]).await).unwrap(), kept);
        assert_eq!(to_value(&artifacts[0].data), kept);
    });
}

#[test]
fn refuses_the_step_before_any_turn_when_the_session_cannot_ask_for_a_shape() {
    local(async {
        let lab = Lab::new(
            TYPED,
            "per-step",
            &[],
            |_, _| {},
            |_, _| TurnResult::new(StopReason::EndTurn, 1),
        );
        let state = run(&lab).await;
        let why = "only the claude-agent-sdk and codex-app-server drivers can";
        assert_failed(&state, ErrorCode::NotSupported, why);
        assert_eq!(lab.prompts.borrow().len(), 0);
    });
}

#[test]
fn refuses_an_output_schema_orrery_cannot_use_when_the_workflow_is_validated() {
    let check = |output: &str, completion: &str| {
        errors(&format!(
            r#"
id: bad
name: Bad
start: s
nodes:
  s: {{ type: start }}
  a: {{ type: agent, agent: {{ role: coder }}, prompt: "x", output: {output}{completion} }}
  e: {{ type: end }}
edges: [{{ from: s, to: a }}, {{ from: a, to: e }}]
"#
        ))
    };
    let array = check("{ schema: { type: array } }", "");
    let why = "the output schema's root must be 'type: object'";
    assert!(array.iter().any(|error| error == why), "{array:?}");
    let watched = check(
        "{ schema: { type: object } }",
        ", completion: { mode: artifact-present }",
    );
    let why = "a step with a typed result (output) needs completion.mode 'turn-end'";
    assert!(watched.iter().any(|error| error == why), "{watched:?}");
    assert_eq!(check("{ schema: { type: object } }", ""), Vec::<String>::new());
}
