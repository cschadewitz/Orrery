//! The model selected for a run reaches the agent (#187). Over the scripted agent: the override
//! arrives as `session/set_config_option` before the turn, a pooled per-run session whose agent
//! drifted off the model gets it again (and is reopened when it refuses), an agent with no model
//! option runs only on a model its configuration declares, and a model that nobody offers fails the
//! step before any turn. From packages/engine/test/model-selection.e2e.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::open_acp_session;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_contracts::agents::{AgentSession, ConfigOptionValue, OpenSessionOptions, SessionLayer};
use orrery_js::json::{from_value, to_value};
use orrery_model::{AgentSpecSessionMode, OrreryEventType, RunStatus, SessionConfigOption};
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_testkit::{ScriptedAgent, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::harness::Harness;
use crate::sessions::assert_completed;
use crate::support::{starting, workflow};

fn model() -> Json {
    json!([{
        "type": "select",
        "id": "model",
        "name": "Model",
        "category": "model",
        "currentValue": "sonnet",
        "options": [{ "value": "sonnet", "name": "Sonnet" }, { "value": "opus", "name": "Opus" }],
    }])
}

const TWO_STEPS: &str = r#"
id: two
name: two
version: "1"
start: start
nodes:
  start: { type: start }
  first:
    type: agent
    agent: { role: builder }
    prompt: "first"
    produces: [{ kind: first, path: ".orrery/first.md" }]
  second:
    type: agent
    agent: { role: reviewer }
    prompt: "second"
    produces: [{ kind: second, path: ".orrery/second.md" }]
  done: { type: end, outcome: success }
edges:
  - { from: start, to: first }
  - { from: first, to: second }
  - { from: second, to: done }
"#;

/// A session that refuses the second `setConfigOption` of all sessions.
struct RefusesSecond {
    session: Rc<dyn AgentSession>,
    sets: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl SessionLayer for RefusesSecond {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }
    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        self.sets.set(self.sets.get() + 1);
        if self.sets.get() == 2 {
            return Err(OrreryError::new(ErrorCode::AgentProtocol, "not now"));
        }
        self.session.set_config_option(config_id, value).await
    }
}

/// Opens real sessions and notes their ids.
#[derive(Default)]
struct Factory {
    opened: RefCell<Vec<String>>,
    refuse_second: bool,
    sets: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl SessionFactory for Factory {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let session = open_acp_session(options).await?;
        self.opened.borrow_mut().push(session.id().to_owned());
        if !self.refuse_second {
            return Ok(session);
        }
        let sets = self.sets.clone();
        Ok(Rc::new(RefusesSecond { session, sets }))
    }
}

/// What the test's agent `claude` is, beyond the scripted agent.
#[derive(Default)]
struct Claude {
    config_options: Option<Json>,
    session_mode: Option<AgentSpecSessionMode>,
    models: Option<Json>,
    default_model: Option<&'static str>,
    refuse_second: bool,
}

struct Setup {
    harness: Harness,
    factory: Rc<Factory>,
}

impl Setup {
    /// `claude` builds and reviews.
    fn new(playbook: &Json, claude: Claude) -> Self {
        let factory = Rc::new(Factory {
            refuse_second: claude.refuse_second,
            ..Factory::default()
        });
        let harness = Harness::with(ScriptedAgent::new(playbook.clone()), |options| {
            let mut workflows = WorkflowRegistry::default();
            workflows.register(workflow(TWO_STEPS));
            options.workflows = Rc::new(workflows);
            options.session_factory = factory.clone();
        });
        let setup = Setup { harness, factory };
        let agent = ScriptedAgent {
            config_options: claude.config_options.map(|options| from_value(options).unwrap()),
            session_mode: claude.session_mode,
            ..ScriptedAgent::new(playbook.clone())
        };
        setup.add("claude", agent, claude.models, claude.default_model);
        setup.map("builder", "claude");
        setup.map("reviewer", "claude");
        setup
    }

    /// Add an agent that writes to the same prompt log.
    fn add(&self, id: &str, agent: ScriptedAgent, models: Option<Json>, default_model: Option<&str>) {
        let workspace = &self.harness.workspace;
        let agent = ScriptedAgent {
            id: Some(id.to_owned()),
            state_file: Some(workspace.join(&format!(".orrery-test/{id}.json"))),
            prompt_log: Some(workspace.join(".orrery-test/prompts.jsonl")),
            ..agent
        };
        let mut spec = agent.spec();
        if let Some(models) = models {
            spec.models = from_value(models).unwrap();
        }
        spec.default_model = default_model.map(str::to_owned);
        self.harness.orchestrator.agents.add_agent(spec).unwrap();
    }

    fn map(&self, role: &str, agent_id: &str) {
        let agents = &self.harness.orchestrator.agents;
        agents.map_role(role.to_owned(), agent_id.to_owned()).unwrap();
    }

    /// `startAndRun({ workflowId: "two", overrides: { model } })`.
    async fn run(&self, model: Option<Json>) -> orrery_model::RunState {
        let overrides = model.map(|model| from_value(json!({ "model": model })).unwrap());
        let options = StartRunOptions {
            overrides,
            ..starting("two", json!({}))
        };
        self.harness.start_and_run(options).await
    }

    /// The payloads of a run's events of this type.
    async fn payloads(&self, run_id: &str, wanted: OrreryEventType) -> Vec<Json> {
        let mut events = self.harness.orchestrator.stores().events.read(run_id).await.unwrap();
        events.retain(|event| event.event_type() == wanted);
        events.iter().map(|event| to_value(event)["payload"].clone()).collect()
    }

    /// The models that the sessions of a run opened with.
    async fn models(&self, run_id: &str) -> Vec<Json> {
        let opened = self.payloads(run_id, OrreryEventType::AgentSessionOpened).await;
        opened.iter().map(|payload| payload["model"].clone()).collect()
    }

    /// The values that the agent was told to set, with the option's id.
    fn sets(&self) -> Vec<(Json, Json)> {
        let log = self.harness.log();
        let sets = log.iter().filter(|line| line.get("configId").is_some());
        sets.map(|line| (line["configId"].clone(), line["value"].clone()))
            .collect()
    }
}

fn offers_models() -> Claude {
    Claude {
        config_options: Some(model()),
        ..Claude::default()
    }
}

/// The turn of the first step switches the agent to sonnet by itself.
fn drifts() -> Json {
    json!({ "kinds": { "first": [{ "setConfig": { "configId": "model", "value": "sonnet" } }] } })
}

#[test]
fn sends_the_override_to_the_agent_as_session_set_config_option_before_the_first_turn() {
    local(async {
        let setup = Setup::new(&json!({}), offers_models());
        let state = setup.run(Some(json!("opus"))).await;
        assert_completed(&state);

        // Per-step sessions: each step's session is set, and before that session's turn.
        assert_eq!(
            setup.sets(),
            [(json!("model"), json!("opus")), (json!("model"), json!("opus"))]
        );
        let lines = setup.harness.log();
        for (at, set) in lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.get("configId").is_some())
        {
            let its_turn = |line: &Json| line["sessionId"] == set["sessionId"] && line.get("text").is_some();
            let turn = lines.iter().position(its_turn).expect("a turn of that session");
            assert!(at < turn);
        }
        assert_eq!(setup.models(&state.run.id).await, [json!("opus"), json!("opus")]);
    });
}

#[test]
fn records_the_agents_own_model_when_the_run_selects_none() {
    local(async {
        let setup = Setup::new(&json!({}), offers_models());
        let state = setup.run(None).await;
        assert_completed(&state);
        assert_eq!(setup.sets(), []);
        assert_eq!(setup.models(&state.run.id).await[0], json!("sonnet"));
    });
}

#[test]
fn uses_each_configured_agents_default_without_changing_the_other_agent() {
    local(async {
        let (opus, sonnet) = (
            json!({ "id": "opus", "name": "Opus" }),
            json!({ "id": "sonnet", "name": "Sonnet" }),
        );
        let claude = Claude {
            models: Some(json!([opus, sonnet])),
            default_model: Some("opus"),
            ..offers_models()
        };
        let setup = Setup::new(&json!({}), claude);
        let reviewer = ScriptedAgent {
            config_options: Some(from_value(model()).unwrap()),
            ..ScriptedAgent::new(json!({}))
        };
        setup.add("reviewer", reviewer, Some(json!([sonnet, opus])), Some("sonnet"));
        setup.map("reviewer", "reviewer");

        let mut configured = setup.harness.orchestrator.agents.list_agents();
        configured.retain(|agent| agent.id == "claude" || agent.id == "reviewer");
        let choices: Vec<_> = configured
            .iter()
            .map(|agent| {
                let models = agent.models.iter().flatten().map(|model| model.id.as_str());
                (agent.id.as_str(), models.collect::<Vec<_>>())
            })
            .collect();
        assert_eq!(
            choices,
            [("claude", vec!["opus", "sonnet"]), ("reviewer", vec!["sonnet", "opus"])]
        );

        let state = setup.run(None).await;
        assert_completed(&state);
        let opened = setup.payloads(&state.run.id, OrreryEventType::AgentSessionOpened).await;
        let opened: Vec<_> = opened
            .iter()
            .map(|payload| (&payload["agentId"], &payload["model"]))
            .collect();
        assert_eq!(
            opened,
            [
                (&json!("claude"), &json!("opus")),
                (&json!("reviewer"), &json!("sonnet"))
            ]
        );
        assert_eq!(setup.sets(), [(json!("model"), json!("opus"))]);
    });
}

#[test]
fn applies_the_model_again_on_a_pooled_per_run_session_the_agent_drifted_off() {
    local(async {
        let claude = Claude {
            session_mode: Some(AgentSpecSessionMode::PerRun),
            ..offers_models()
        };
        let setup = Setup::new(&drifts(), claude);
        let state = setup.run(Some(json!("opus"))).await;
        assert_completed(&state);
        assert_eq!(setup.factory.opened.borrow().len(), 1);
        assert_eq!(
            setup.sets(),
            [(json!("model"), json!("opus")), (json!("model"), json!("opus"))]
        );
        let updates = setup.payloads(&state.run.id, OrreryEventType::AgentUpdate).await;
        let texts: Vec<_> = updates
            .iter()
            .filter_map(|payload| payload["update"]["text"].as_str())
            .collect();
        let reapplied = texts.iter().find(|text| text.contains("re-applied"));
        assert_eq!(reapplied, Some(&"model re-applied: opus (was sonnet)"), "{texts:?}");
    });
}

#[test]
fn reopens_a_pooled_session_whose_agent_refuses_to_be_set_again() {
    local(async {
        let claude = Claude {
            session_mode: Some(AgentSpecSessionMode::PerRun),
            refuse_second: true,
            ..offers_models()
        };
        let setup = Setup::new(&drifts(), claude);
        let state = setup.run(Some(json!("opus"))).await;
        assert_completed(&state);
        assert_eq!(setup.factory.opened.borrow().len(), 2);
        let closed = setup.payloads(&state.run.id, OrreryEventType::AgentSessionClosed).await;
        assert!(!closed.is_empty());
        assert_eq!(setup.models(&state.run.id).await, [json!("opus"), json!("opus")]);
    });
}

#[test]
fn fails_the_step_before_any_turn_when_no_agent_offers_the_model() {
    local(async {
        let setup = Setup::new(&json!({}), offers_models());
        let state = setup.run(Some(json!("gpt-9"))).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        // Not tried again, and the agent never got a prompt.
        let first: Vec<_> = state.steps.values().filter(|step| step.node_id == "first").collect();
        assert_eq!(first.len(), 1);
        assert_includes(&first[0].error, json!({ "code": "AGENT_MODEL_NOT_FOUND" }));
        let message = &first[0].error.as_ref().unwrap().message;
        assert!(message.contains("sonnet, opus"), "{message}");
        assert_eq!(setup.harness.prompts(), Vec::<String>::new());
        let turns = setup.payloads(&state.run.id, OrreryEventType::AgentTurnStarted).await;
        assert_eq!(turns, Vec::<Json>::new());
    });
}

#[test]
fn runs_an_agent_with_no_model_option_only_on_a_model_its_config_declares() {
    local(async {
        let declares = || Claude {
            models: Some(json!([{ "id": "m1", "name": "Model one" }])),
            ..Claude::default()
        };
        let ok = Setup::new(&json!({}), declares());
        let done = ok.run(Some(json!({ "claude": "m1" }))).await;
        assert_completed(&done);
        assert_eq!(ok.models(&done.run.id).await[0], json!("m1"));

        let bad = Setup::new(&json!({}), declares());
        let failed = bad.run(Some(json!("m2"))).await;
        assert_eq!(failed.run.status, RunStatus::Failed);
        let first = failed.steps.values().find(|step| step.node_id == "first").unwrap();
        assert_includes(&first.error, json!({ "code": "AGENT_MODEL_NOT_FOUND" }));
        let message = &first.error.as_ref().unwrap().message;
        assert!(message.contains("m1"), "{message}");
    });
}
