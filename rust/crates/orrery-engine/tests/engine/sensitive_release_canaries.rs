//! Synthetic sensitive launch values must not reach a public reader through Orrery's own rendering,
//! provenance, errors, logs or terminal formatting. Agents and executors are the authorized
//! execution boundary and still get exact values. Every canary here is synthetic. From
//! packages/engine/test/sensitive-release-canaries.test.ts.
//!
//! The TypeScript also looks at what the CLI prints. The CLI prints from the events, the state and
//! the pending questions, and each of those is looked at here in full.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_auth::notifications::notifications_for;
use orrery_base::{
    ErrorCode, Json, JsonObject, LogLevel, OrreryError, Promise, Result, ThrownKind, console_logger_to, json,
};
use orrery_js::json::{stringify, to_value};
use orrery_model::{OrreryEvent, OrreryEventPayload, RunOverrides, RunStatus, StepStatus, VarsSet, WorkflowDefinition};
use orrery_protocol::RunsGetParams;
use orrery_reads::read_model::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::EventDraft;
use orrery_run::orchestrator::{AnswerInput, Orchestrator as _, OrchestratorControl, StartRunOptions};
use orrery_run::step::{StepContext, StepOutcome};
use orrery_store::{EventFilter, execution_events};
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::generations::boot;
use crate::sessions::{Sessions, agents, assert_completed, end_turn, said, session};
use crate::support::{Custom, Engine, executors, starting, workflow};

// Every third character of a tail is one of i/l/o/u, which neither ULIDs nor hex contain, so a
// six-character window can only match the canary itself, in any letter case.
const TOKEN: &str = "SYNTHETIC-CANARY-TOKEN-q7uX9lM4oT8iW3uK";
const PEM_A: &str = "SYNTHETIC-CANARY-PEMA-h3iN6lC1oZ5uS0iY";
const PEM_B: &str = "SYNTHETIC-CANARY-PEMB-u8oF2iA7lW4uR9oV";
const ROUTE: &str = "SYNTHETIC-CANARY-ROUTE-k5lD1oS8uC3iH6lJ";
const KEY: &str = "SYNTHETIC-CANARY-KEY-b2uG7oT4iP9lE6uR";
const CANARIES: [&str; 5] = [TOKEN, PEM_A, PEM_B, ROUTE, KEY];

/// The six-character windows of a canary's unique tail that `value` shows, whatever their case.
fn exposed(value: &Json) -> Vec<String> {
    let text = stringify(value).to_lowercase();
    let tails = CANARIES.map(|canary| canary.rsplit_once('-').unwrap().1.to_lowercase());
    let windows = tails
        .iter()
        .flat_map(|tail| (0..=tail.len() - 6).map(|at| &tail[at..at + 6]));
    windows
        .filter(|window| text.contains(*window))
        .map(str::to_owned)
        .collect()
}

#[track_caller]
fn assert_hidden(value: &Json) {
    assert_eq!(exposed(value), Vec::<String>::new());
}

#[test]
fn a_canary_is_found_in_any_letter_case_and_when_it_is_cut() {
    assert_hidden(&json!({ "said": "SYNTHETIC-CANARY-TOKEN-" }));
    assert_eq!(exposed(&json!({ "Q7UX9L": 1 })), ["q7ux9l"]);
    for canary in CANARIES {
        assert!(!exposed(&json!([format!("..{canary}")])).is_empty());
    }
}

async fn events(engine: &Engine, run_id: &str) -> Vec<OrreryEvent> {
    engine.orchestrator.stores().events.read(run_id).await.unwrap()
}

async fn state(engine: &Engine, run_id: &str) -> Json {
    to_value(&engine.orchestrator.get_state(run_id).await.unwrap())
}

/// `runs.get`, as the daemon answers it.
async fn view(engine: &Engine, run_id: &str) -> Json {
    let orchestrator: Rc<dyn OrchestratorControl> = engine.orchestrator.clone();
    let read = ReadModel::new(orchestrator, None);
    to_value(&read.runs_get(&RunsGetParams::new(run_id.to_owned())).await.unwrap())
}

/// Every event that the engine appends from now on.
fn watched(engine: &Engine) -> Rc<RefCell<Vec<OrreryEvent>>> {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let events = seen.clone();
    let listener = Rc::new(move |event: &OrreryEvent| events.borrow_mut().push(event.clone()));
    let stores = engine.orchestrator.stores();
    stores.events.subscribe(listener, EventFilter::default()).detach();
    seen
}

mod rendered_prompt_previews {
    use pretty_assertions::assert_eq;

    use super::*;

    struct Previews {
        engine: Engine,
        prompts: Rc<RefCell<Vec<String>>>,
    }

    fn setup() -> Previews {
        // The preview is cut at 400 characters. This pad puts the cut ten characters into TOKEN's tail.
        let pad = "p".repeat(400 - TOKEN.rfind('-').unwrap() - 1 - 10);
        let parent = format!(
            r#"
id: preview
name: Preview
version: "1"
inputSchema:
  fields:
    token: {{ type: string, sensitive: true }}
    config:
      type: object
      properties:
        pem: {{ type: string, sensitive: true }}
start: s
nodes:
  s: {{ type: start }}
  cut: {{ type: agent, agent: {{ role: builder }}, prompt: "{pad}{{{{vars.token}}}}" }}
  yaml: {{ type: agent, agent: {{ role: builder }}, prompt: "Use {{{{vars.config}}}}" }}
  upper: {{ type: agent, agent: {{ role: builder }}, prompt: "Use {{{{ upper(vars.token) }}}}" }}
  child: {{ type: subworkflow, workflow: preview-child }}
  e: {{ type: end, outcome: success }}
edges:
  - {{ from: s, to: cut }}
  - {{ from: cut, to: yaml }}
  - {{ from: yaml, to: upper }}
  - {{ from: upper, to: child }}
  - {{ from: child, to: e }}
"#
        );
        // No input schema: sensitivity is inherited from the parent, never declared again.
        let one_step = |id: &str, var: &str| {
            workflow(&format!(
                r#"
id: {id}
name: {id}
version: "1"
start: s
nodes:
  s: {{ type: start }}
  cut: {{ type: agent, agent: {{ role: builder }}, prompt: "{pad}{{{{vars.{var}}}}}" }}
  e: {{ type: end, outcome: success }}
edges: [{{ from: s, to: cut }}, {{ from: cut, to: e }}]
"#
            ))
        };
        let workflows = [
            workflow(&parent),
            one_step("preview-child", "token"),
            one_step("ordinary", "label"),
        ];
        let prompts = Rc::new(RefCell::new(Vec::new()));
        let got = prompts.clone();
        let sessions = Sessions::new(move |options, n| {
            let mut session = session(options, n);
            let got = got.clone();
            session.on_prompt = Some(Box::new(move |input, _| {
                got.borrow_mut().push(said(&input));
                Box::pin(async { end_turn() })
            }));
            Ok(session)
        });
        let engine = Engine::with(workflows, |options| {
            options.agents = agents(json!([{ "id": "fake", "command": "unused", "roles": ["builder"] }]));
            options.session_factory = sessions;
        });
        Previews { engine, prompts }
    }

    /// The preview and the digest of each turn's prompt.
    fn turns(events: &[OrreryEvent]) -> Vec<(String, String)> {
        let turns = events.iter().filter_map(|event| match &event.payload {
            OrreryEventPayload::AgentTurnStarted(turn) => Some(turn),
            _ => None,
        });
        turns
            .map(|turn| (turn.prompt_preview.clone(), turn.prompt_hash.clone()))
            .collect()
    }

    #[test]
    fn are_withheld_for_sensitive_runs_where_cut_in_yaml_objects_in_function_output_and_in_children() {
        local(async {
            let Previews { engine, prompts } = setup();
            let pem = format!("{PEM_A}\n{PEM_B}");
            let vars = json!({ "token": TOKEN, "config": { "pem": pem } });
            let done = engine.start_and_run("preview", vars).await;
            assert_completed(&done);
            // The authorized execution boundary still receives exact values, in every rendering.
            let prompts = prompts.take();
            assert_eq!(prompts.len(), 4);
            assert!(prompts[0].contains(TOKEN), "{}", prompts[0]);
            assert!(prompts[1].contains(PEM_A), "{}", prompts[1]);
            assert!(prompts[2].contains(&TOKEN.to_uppercase()), "{}", prompts[2]);
            assert!(prompts[3].contains(TOKEN), "{}", prompts[3]);

            let child = done.steps.values().find(|step| step.node_id == "child").unwrap();
            let child_id = &child.child_run_ids[0];
            let parent_events = events(&engine, &done.run.id).await;
            let all = [parent_events.clone(), events(&engine, child_id).await].concat();
            // The digest keeps the turn's identity: it is the exact prompt the agent received.
            let withheld = prompts
                .iter()
                .map(|prompt| ("[REDACTED]".to_owned(), sha256_hex(prompt)));
            assert_eq!(turns(&all), withheld.collect::<Vec<_>>());
            let notifications = ["live", "replay"].map(|subscription| {
                let sent = all.iter().flat_map(|event| notifications_for(event, subscription));
                sent.map(|sent| to_value(&sent.into_message())).collect::<Vec<_>>()
            });
            assert!(notifications[0].len() > all.len());
            assert_hidden(&json!({
                "events": to_value(&all),
                "notifications": notifications,
                "state": state(&engine, &done.run.id).await,
                "child": state(&engine, child_id).await,
                "view": view(&engine, &done.run.id).await,
            }));
            // The encrypted original is unchanged for authoritative replay.
            let stores = engine.orchestrator.stores();
            let original = execution_events(parent_events, &*stores.execution).await.unwrap();
            assert_eq!(turns(&original)[0].0, prompts[0][..400]);
        });
    }

    #[test]
    fn are_kept_for_runs_without_sensitive_values() {
        local(async {
            let Previews { engine, prompts } = setup();
            let vars = json!({ "label": "visible-ordinary-label" });
            let done = engine.start_and_run("ordinary", vars).await;
            assert_completed(&done);
            let turns = turns(&events(&engine, &done.run.id).await);
            assert_eq!(turns[0].0, prompts.borrow()[0][..400]);
        });
    }
}

mod launch_provenance {
    use orrery_admission::configuration_generation::ConfigurationGenerations;
    use orrery_admission::launch::{CapturedLaunch, LaunchSelection, Launches as _};
    use pretty_assertions::assert_eq;

    use super::*;

    const FLOW: &str = r#"
id: flow
name: Flow
version: "1"
start: s
nodes: { s: { type: start }, e: { type: end } }
edges: [{ from: s, to: e }]
"#;

    fn dispatch(sensitive: bool) -> WorkflowDefinition {
        workflow(&format!(
            r#"
id: dispatch
name: Dispatch
version: "1"
inputSchema:
  fields:
    itemWorkflow: {{ type: string, sensitive: {sensitive} }}
start: s
nodes:
  s: {{ type: start }}
  gate: {{ type: gate, question: Continue?, options: [go] }}
  e: {{ type: end, outcome: success }}
edges: [{{ from: s, to: gate }}, {{ from: gate, to: e }}]
"#
        ))
    }

    struct Launched {
        engine: Engine,
        captured: Rc<dyn CapturedLaunch>,
        _generations: Rc<ConfigurationGenerations>,
    }

    impl Launched {
        async fn new(sensitive: bool) -> Self {
            let workflows = [dispatch(sensitive), workflow(FLOW)];
            let engine = Engine::with(workflows.clone(), |options| {
                options.human_input = Some(Rc::new(PausingHumanInput));
            });
            let generations = boot(&engine, &workflows, &json!({}), "saved").await;
            let captured = generations.capture_launch(LaunchSelection::workflow("dispatch"));
            Launched {
                captured: captured.await.unwrap(),
                engine,
                _generations: generations,
            }
        }

        async fn start(&self, options: StartRunOptions) -> String {
            self.captured.start_run(options).await.unwrap()
        }
    }

    fn item_workflow(value: &str) -> StartRunOptions {
        StartRunOptions {
            workflow_id: None,
            ..starting("dispatch", json!({ "itemWorkflow": value }))
        }
    }

    fn provenance_of(events: &[OrreryEvent]) -> Json {
        to_value(&events[0])["payload"]["provenance"].clone()
    }

    #[test]
    fn withholds_a_sensitive_item_workflow_and_keeps_its_source_and_the_private_original() {
        local(async {
            let launched = Launched::new(true).await;
            let engine = &launched.engine;
            let run_id = launched.start(item_workflow(ROUTE)).await;
            let parked = engine.orchestrator.run(&run_id).await.unwrap();
            assert_eq!(parked.run.status, RunStatus::Paused);
            let events = events(engine, &run_id).await;
            assert_includes(
                &provenance_of(&events),
                json!({
                    "configGeneration": launched.captured.generation_id(),
                    "inputs": [{ "name": "itemWorkflow", "source": "caller", "value": "[REDACTED]" }],
                    "itemWorkflow": { "value": "[REDACTED]", "source": "caller.vars.itemWorkflow" },
                }),
            );
            assert_hidden(&json!({
                "events": to_value(&events),
                "view": view(engine, &run_id).await,
                "state": state(engine, &run_id).await,
            }));
            let stores = engine.orchestrator.stores();
            let original = execution_events(events, &*stores.execution).await.unwrap();
            assert_eq!(provenance_of(&original)["itemWorkflow"]["value"], ROUTE);
            // Only what is public is redacted: restoring the pinned generation and resuming is not
            // affected.
            let pending = engine.orchestrator.pending_inputs(Some(&run_id), None).await.unwrap();
            let answer = AnswerInput {
                request_id: pending[0].id.clone(),
                answer: "go".to_owned(),
                run_id: Some(run_id.clone()),
                ..AnswerInput::default()
            };
            engine.orchestrator.answer(answer).await.unwrap();
            assert_completed(&engine.orchestrator.resume(&run_id).await.unwrap());
        });
    }

    #[test]
    fn keeps_ordinary_and_explicitly_overridden_item_workflows_visible() {
        local(async {
            let plain = Launched::new(false).await;
            let run_id = plain.start(item_workflow("flow")).await;
            assert_eq!(
                provenance_of(&events(&plain.engine, &run_id).await)["itemWorkflow"],
                json!({ "value": "flow", "source": "caller.vars.itemWorkflow" })
            );
            // An override is a selection, not an input value, even when the input is sensitive.
            let sensitive = Launched::new(true).await;
            let overridden = StartRunOptions {
                overrides: Some(RunOverrides {
                    item_workflow: Some("flow".to_owned()),
                    ..RunOverrides::default()
                }),
                ..item_workflow(ROUTE)
            };
            let run_id = sensitive.start(overridden).await;
            let events = events(&sensitive.engine, &run_id).await;
            assert_eq!(
                provenance_of(&events)["itemWorkflow"],
                json!({ "value": "flow", "source": "run.overrides.itemWorkflow" })
            );
            assert_hidden(&to_value(&events));
        });
    }
}

mod thrown_late_and_cancelled_results {
    use pretty_assertions::assert_eq;

    use super::*;

    const PROVIDER: &str = r#"
id: provider
name: Provider
version: "1"
inputSchema:
  fields:
    token: { type: string, sensitive: true }
    secrets:
      type: object
      properties:
        key: { type: string, sensitive: true }
start: s
nodes:
  s: { type: start }
  call: { type: custom:provider, retry: { maxAttempts: 1 } }
  e: { type: end }
edges: [{ from: s, to: call }, { from: call, to: e }]
"#;

    fn vars() -> Json {
        json!({ "token": TOKEN, "secrets": { "key": KEY } })
    }

    fn token(ctx: &Rc<dyn StepContext>) -> String {
        let state = ctx.run().state.borrow();
        state.run.vars["token"].as_str().unwrap().to_owned()
    }

    /// An engine whose provider does this, and what it writes to the default sink of the CLI and the
    /// daemon.
    fn make<F: Future<Output = Result<StepOutcome>> + 'static>(
        execute: impl Fn(Rc<dyn StepContext>) -> F + 'static,
    ) -> (Engine, Rc<RefCell<Vec<String>>>) {
        let out = Rc::new(RefCell::new(Vec::new()));
        let sink = out.clone();
        let engine = Engine::with([workflow(PROVIDER)], |options| {
            options.executors = Some(executors([Custom::new("custom:provider", execute)]));
            options.human_input = Some(Rc::new(PausingHumanInput));
            options.logger = Some(console_logger_to(LogLevel::Debug, move |line| {
                sink.borrow_mut().push(line.to_owned());
            }));
        });
        (engine, out)
    }

    /// What the provider fails with is in no event, no state and no log line.
    fn scrubs(failure: fn(&str) -> OrreryError) {
        local(async {
            let (engine, out) = make(move |ctx| async move {
                let token = token(&ctx);
                assert_eq!(token, TOKEN);
                let request = json!({ "request": { KEY: token } });
                ctx.logger().error(&format!("calling provider with {token}"), request);
                Err(failure(&token))
            });
            let events = watched(&engine);
            let state = engine.start_and_run("provider", vars()).await;
            let step = &state.steps[&state.step_order[1]];
            assert_eq!(step.status, StepStatus::Failed);
            // Diagnostics survive: the code and the message's text that is no secret are still there.
            let error = step.error.as_ref().unwrap();
            assert_eq!(error.code, "INTERNAL");
            assert!(
                error.message.contains("refused") || error.message.contains("provider call failed"),
                "{}",
                error.message
            );
            let out = out.take();
            assert_hidden(&json!({ "events": to_value(&events.take()), "state": to_value(&state), "out": out }));
            assert!(out.concat().contains("[REDACTED]"));
        });
    }

    #[test]
    fn a_provider_error_quoting_the_request_as_json_is_scrubbed() {
        scrubs(|token| {
            let request = json!({ "authorization": token, KEY: [token] });
            OrreryError::plain(format!("provider refused {}", stringify(&request)))
        });
    }

    #[test]
    fn an_orrery_error_with_secret_bearing_details_keys_and_lists_is_scrubbed() {
        scrubs(|token| {
            let details = json!({ "nested": { KEY: { "token": token } }, "list": [token, KEY] });
            OrreryError::new(ErrorCode::Internal, format!("refused {token}")).with_details(details)
        });
    }

    #[test]
    fn an_error_whose_cause_holds_the_value_is_scrubbed() {
        scrubs(|token| OrreryError::plain("provider call failed").with_cause(OrreryError::plain(token)));
    }

    #[test]
    fn a_thrown_value_that_is_no_error_is_scrubbed() {
        scrubs(|token| OrreryError::thrown(ThrownKind::Object, format!("refused {token}")));
    }

    #[test]
    fn a_late_result_and_late_logging_of_a_step_whose_run_was_cancelled_are_scrubbed() {
        local(async {
            let (started, entered) = Promise::with_resolver();
            let late: Rc<RefCell<Option<Promise<()>>>> = Rc::default();
            let answering = late.clone();
            let (engine, out) = make(move |ctx| {
                let (entered, answering) = (entered.clone(), answering.clone());
                async move {
                    let token = token(&ctx);
                    entered.resolve(());
                    ctx.signal().wait().await;
                    // A provider that answers after cancellation: log it, try to record it, then fail.
                    let (ctx, answer) = (ctx.clone(), token.clone());
                    *answering.borrow_mut() = Some(Promise::start(async move {
                        let said = format!("late provider answer {answer}");
                        ctx.logger().warn(&said, json!({ KEY: answer }));
                        let vars = VarsSet {
                            vars: [("late".to_owned(), json!(answer))].into_iter().collect(),
                        };
                        drop(ctx.emit(EventDraft::from(vars)).await);
                    }));
                    Err(OrreryError::plain(format!("late failure {token}")))
                }
            });
            let events = watched(&engine);
            let orchestrator = &engine.orchestrator;
            let run_id = orchestrator
                .start_run(starting("provider", vars()), None)
                .await
                .unwrap();
            let running = Promise::start({
                let (orchestrator, run_id) = (orchestrator.clone(), run_id.clone());
                async move { orchestrator.run(&run_id).await }
            });
            started.await;
            let reason = format!("operator cancelled {TOKEN}");
            orchestrator.cancel(&run_id, Some(reason), None, None).await.unwrap();
            let ended = running.await.unwrap();
            let late = late.take().unwrap();
            late.await;
            assert_eq!(ended.run.status, RunStatus::Cancelled);
            let out = out.take();
            assert!(out.concat().contains("late provider answer [REDACTED]"), "{out:?}");
            assert_hidden(&json!({
                "events": to_value(&events.take()),
                "stored": to_value(&super::events(&engine, &run_id).await),
                "state": to_value(&ended),
                "final": state(&engine, &run_id).await,
                "out": out,
            }));
        });
    }

    /// An unknown key under a non-sensitive object is reported by name to its submitter, by the
    /// validation contract (docs/workflow-inputs.md); beneath a sensitive one it is not.
    #[test]
    fn malformed_sensitive_input_is_refused_without_echoing_values_keys_patterns_or_enums() {
        local(async {
            let engine = Engine::new([workflow(&format!(
                r#"
id: strict
name: Strict
version: "1"
inputSchema:
  unknown: reject
  fields:
    token: {{ type: string, sensitive: true, pattern: "^{KEY}$", minLength: 50, enum: ["{ROUTE}"] }}
    secrets:
      type: object
      sensitive: true
      additionalProperties: false
      properties:
        key: {{ type: string }}
start: s
nodes: {{ s: {{ type: start }}, e: {{ type: end }} }}
edges: [{{ from: s, to: e }}]
"#
            ))]);
            for vars in [
                json!({ "token": TOKEN }),
                json!({ "token": 7 }),
                json!({ "token": [TOKEN] }),
                json!({ "token": ROUTE, "secrets": { "key": KEY, PEM_A: PEM_B } }),
                json!({ "token": ROUTE, "secrets": { "key": { PEM_A: TOKEN } } }),
            ] {
                let refused = engine.orchestrator.start_run(starting("strict", vars), None).await;
                let refused = refused.unwrap_err();
                assert_eq!(*refused.code(), ErrorCode::WorkflowInputInvalid);
                let details = refused.details().cloned().unwrap_or_else(JsonObject::new);
                assert_hidden(&json!({ "message": refused.message(), "details": details }));
            }
            let runs = engine.orchestrator.stores().events.list_runs().await.unwrap();
            assert_eq!(runs, Vec::<String>::new());
        });
    }
}

#[test]
fn a_paused_gate_asks_its_question_without_the_value() {
    local(async {
        let source = r#"
id: approve
name: Approve
version: "1"
inputSchema:
  fields:
    token: { type: string, sensitive: true }
    count: { type: integer, sensitive: true }
start: s
nodes:
  s: { type: start }
  g: { type: gate, question: "Ship with {{vars.token}} x{{vars.count}}?", options: [ship, stop] }
  e: { type: end }
edges: [{ from: s, to: g }, { from: g, to: e }]
"#;
        let engine = Engine::with([workflow(source)], |options| {
            options.human_input = Some(Rc::new(PausingHumanInput));
        });
        let parked = engine
            .start_and_run("approve", json!({ "token": TOKEN, "count": 4 }))
            .await;
        assert_eq!(parked.run.status, RunStatus::Paused);
        let run_id = parked.run.id;
        let orchestrator = &engine.orchestrator;
        let pending = orchestrator.pending_inputs(Some(&run_id), None).await.unwrap();
        assert_eq!(pending[0].question, "Ship with [REDACTED] x[REDACTED]?");
        assert_hidden(&to_value(&pending));
        let answer = AnswerInput {
            request_id: pending[0].id.clone(),
            answer: "ship".to_owned(),
            run_id: Some(run_id.clone()),
            ..AnswerInput::default()
        };
        orchestrator.answer(answer).await.unwrap();
        let resumed = orchestrator.resume(&run_id).await.unwrap();
        assert_completed(&resumed);
        let events = to_value(&events(&engine, &run_id).await);
        assert_hidden(&json!({ "events": events, "state": to_value(&resumed) }));
    });
}
