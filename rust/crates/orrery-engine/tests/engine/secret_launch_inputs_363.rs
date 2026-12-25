//! `secret` launch inputs (#363): the launcher names a configured secret, and a step hands it to its
//! agent only as an environment variable (`secretEnv`). The session gets a reference, read on the
//! agent's host at open under the run owner's grant; the prompt and the record hold the id only. From
//! packages/engine/test/secret-launch-inputs-363.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, OrreryError, Promise, Result, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::registry::AgentRegistryConfig;
use orrery_contracts::agents::{
    AgentRegistry, AgentSession, OpenSessionOptions, PromptInput, SessionLayer, TurnResult,
};
use orrery_core::workflow::{ValidationContext, parse_workflow, validate_workflow};
use orrery_js::json::to_value;
use orrery_js::regexp;
use orrery_model::config::parse_orrery_config;
use orrery_model::{OrreryEventInput, OrreryEventPayload, RunState, RunStatus, VarsSet};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_testkit::{FakeSession, local, until};
use pretty_assertions::assert_eq;

use crate::agents::{Machine, Opening, loud_executors};
use crate::support::{Engine, starting, workflow};

const DEPLOY: &str = r#"
id: deploy
name: Deploy
version: "1"
inputSchema:
  fields:
    token: { type: secret, required: true }
    other: { type: secret }
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: { role: coder }
    prompt: "deploy using {{ vars.token }}"
    secretEnv: { DEPLOY_TOKEN: token }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

/// Two steps, each with a secret of its own.
const DEPLOY_TWICE: &str = r#"
id: deploy
name: Deploy
version: "1"
inputSchema:
  fields:
    token: { type: secret, required: true }
    other: { type: secret }
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: { role: coder }
    prompt: "deploy using {{ vars.token }}"
    secretEnv: { DEPLOY_TOKEN: token }
  again:
    type: agent
    agent: { role: coder }
    prompt: "again"
    secretEnv: { DEPLOY_TOKEN: other }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: again }, { from: again, to: e }]
"#;

struct Setup<'a> {
    workflow: &'a str,
    /// Further workflows to register beside the main one.
    also: &'a [&'a str],
    /// There is a check to use a secret under.
    use_check: bool,
    session_mode: Option<&'a str>,
    max_agent_sessions: Option<i64>,
}

impl Default for Setup<'_> {
    fn default() -> Self {
        Setup {
            workflow: DEPLOY,
            also: &[],
            use_check: true,
            session_mode: None,
            max_agent_sessions: None,
        }
    }
}

/// What became of the sessions, each named by when it opened, from 1.
#[derive(Default)]
struct Sessions {
    opened: RefCell<Vec<OpenSessionOptions>>,
    prompts: RefCell<Vec<(usize, String)>>,
    shut: RefCell<Vec<usize>>,
}

/// A session whose process is gone once it is closed.
struct Session {
    inner: Rc<dyn AgentSession>,
    number: usize,
    sessions: Rc<Sessions>,
}

#[async_trait(?Send)]
impl SessionLayer for Session {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.inner
    }

    fn terminated(&self) -> Option<Promise<Result<()>>> {
        let closed = self.inner.closed();
        Some(Promise::spawn(async move {
            closed.await;
            Ok(())
        }))
    }

    async fn close(&self) -> Result<()> {
        self.sessions.shut.borrow_mut().push(self.number);
        self.inner.close().await
    }
}

impl Sessions {
    fn open(self: &Rc<Self>, options: OpenSessionOptions) -> Rc<dyn AgentSession> {
        let agent_id = options.agent.id.clone();
        let cwd = options.cwd.clone();
        let number = {
            let mut opened = self.opened.borrow_mut();
            opened.push(options);
            opened.len()
        };
        let mut session = FakeSession::new(&format!("sess_{number}"), &agent_id);
        session.cwd = cwd;
        let sessions = self.clone();
        session.on_prompt = Some(Box::new(move |prompt, _| {
            let PromptInput::Text(text) = prompt else {
                panic!("expected a text prompt")
            };
            sessions.prompts.borrow_mut().push((number, text));
            Box::pin(async { Ok(TurnResult::new(StopReason::EndTurn, 1)) })
        }));
        Rc::new(Session {
            inner: Rc::new(session),
            number,
            sessions: self.clone(),
        })
    }

    /// What each session's agent was given as `DEPLOY_TOKEN`.
    fn deploy_tokens(&self) -> Vec<Json> {
        let opened = self.opened.borrow();
        opened.iter().map(deploy_token).collect()
    }
}

fn deploy_token(options: &OpenSessionOptions) -> Json {
    to_value(&options.agent.env.get("DEPLOY_TOKEN"))
}

struct Made {
    engine: Engine,
    sessions: Rc<Sessions>,
}

fn made(setup: Setup<'_>) -> Made {
    let mut agent = json!({
        "id": "claude", "command": "unused", "roles": ["coder"], "env": { "LOG_LEVEL": "info" },
    });
    if let Some(mode) = setup.session_mode {
        agent["sessionMode"] = json!(mode);
    }
    let config = parse_orrery_config(&json!({
        "hosts": [
            { "id": "local", "type": "local" },
            { "id": "build-box", "type": "ssh", "host": "build-box.invalid" },
        ],
        "secrets": {
            "deploy-a": { "host": "local", "provider": "env", "name": "DEPLOY_A" },
            "deploy-b": { "host": "local", "provider": "env", "name": "DEPLOY_B" },
            "remote": { "host": "build-box", "provider": "env", "name": "REMOTE" },
        },
        "agents": [agent],
    }))
    .unwrap();
    let config = AgentRegistryConfig {
        hosts: config.hosts,
        agents: config.agents,
        roles: config.roles,
        capabilities: config.capabilities,
        secrets: config.secrets,
    };
    let agents = AgentRegistry::from_config(config, orrery_base::system_clock(), None, |spec| Rc::new(Machine(spec)));
    let sessions = Rc::<Sessions>::default();
    let opens = sessions.clone();
    let workflows = [setup.workflow].into_iter().chain(setup.also.iter().copied());
    let engine = Engine::with(workflows.map(workflow), |options| {
        options.clock = None;
        options.agents = Rc::new(agents.unwrap());
        options.executors = Some(loud_executors());
        options.secret_use = setup
            .use_check
            .then(|| -> orrery_engine::orchestrator::SecretUseCheck { Rc::new(|_, _| Box::pin(async { Ok(()) })) });
        options.max_agent_sessions = setup.max_agent_sessions;
        options.session_factory = Rc::new(Opening(move |options| opens.open(options)));
    });
    Made { engine, sessions }
}

impl Made {
    async fn launch(&self, vars: Json) -> RunState {
        let state = self.engine.start_and_run("deploy", vars).await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        state
    }

    /// A launch that is refused, with nothing written and nothing opened.
    async fn refusal(&self, vars: Json) -> OrreryError {
        let orchestrator = &self.engine.orchestrator;
        let refused = orchestrator.start_run(starting("deploy", vars), None).await;
        let error = refused.unwrap_err();
        assert!(
            error.is(ErrorCode::ConfigInvalid) || error.is(ErrorCode::WorkflowInputInvalid),
            "{error}"
        );
        assert_eq!(self.sessions.opened.borrow().len(), 0);
        let stores = orchestrator.stores();
        assert!(stores.events.list_runs().await.unwrap().is_empty());
        assert!(stores.workflows.versions("deploy").await.unwrap().is_empty());
        error
    }

    /// Every slot was given back.
    async fn slots_are_free(&self) {
        let slots = &self.engine.orchestrator.session_slots;
        until(|| slots.view().in_use.total == 0).await;
    }
}

fn reason(error: &OrreryError) -> &str {
    error.details().unwrap()["reason"].as_str().unwrap()
}

#[test]
fn hands_the_agent_a_reference_to_the_named_secret_as_an_env_variable_and_only_the_id_to_the_prompt() {
    local(async {
        let made = made(Setup::default());
        made.launch(json!({ "token": "deploy-a" })).await;
        let opened = made.sessions.opened.borrow();
        assert_eq!(
            to_value(&opened[0].agent.env),
            json!({ "LOG_LEVEL": "info", "DEPLOY_TOKEN": { "secret": "deploy-a" } })
        );
        // The session reads it like any other reference: on its host, under the use decision.
        assert!(opened[0].authorize_secret_use.is_some());
        assert!(opened[0].secrets.as_ref().unwrap().contains_key("deploy-a"));
        let (_, prompt) = &made.sessions.prompts.borrow()[0];
        assert!(prompt.contains("deploy using deploy-a"), "{prompt}");
    });
}

#[test]
fn refuses_before_anything_is_written_when_the_input_is_not_a_secret_id_unknown_or_bound_to_another_host() {
    local(async {
        let refusal = async |token: Json| made(Setup::default()).refusal(json!({ "token": token })).await;
        let not_an_id = refusal(json!({ "value": "x" })).await;
        assert!(not_an_id.message().contains("token"), "{not_an_id}");
        assert_eq!(reason(&refusal(json!("no-such")).await), "not-found");
        assert_eq!(reason(&refusal(json!("remote")).await), "wrong-host");
    });
}

#[test]
fn refuses_where_there_is_no_use_check_to_deliver_it_under() {
    local(async {
        let made = made(Setup {
            use_check: false,
            ..Setup::default()
        });
        let refused = made.refusal(json!({ "token": "deploy-a" })).await;
        assert_eq!(reason(&refused), "unauthorized");
    });
}

#[test]
fn opens_a_fresh_per_run_session_for_a_step_that_maps_another_secret() {
    local(async {
        let made = made(Setup {
            workflow: DEPLOY_TWICE,
            session_mode: Some("per-run"),
            ..Setup::default()
        });
        made.launch(json!({ "token": "deploy-a", "other": "deploy-b" })).await;
        assert_eq!(
            made.sessions.deploy_tokens(),
            [json!({ "secret": "deploy-a" }), json!({ "secret": "deploy-b" })]
        );
    });
}

#[test]
fn under_a_one_session_cap_retires_the_runs_idle_pool_for_a_secret_step_and_pools_again_after_it() {
    local(async {
        let made = made(Setup {
            workflow: r#"
id: deploy
name: Deploy
version: "1"
inputSchema:
  fields:
    token: { type: secret, required: true }
start: s
nodes:
  s: { type: start }
  before: { type: agent, agent: { role: coder }, prompt: "prepare" }
  work:
    type: agent
    agent: { role: coder }
    prompt: "deploy"
    secretEnv: { DEPLOY_TOKEN: token }
  after: { type: agent, agent: { role: coder }, prompt: "verify" }
  again: { type: agent, agent: { role: coder }, prompt: "verify again" }
  e: { type: end }
edges: [{ from: s, to: before }, { from: before, to: work }, { from: work, to: after }, { from: after, to: again }, { from: again, to: e }]
"#,
            session_mode: Some("per-run"),
            max_agent_sessions: Some(1),
            ..Setup::default()
        });
        made.launch(json!({ "token": "deploy-a" })).await;
        // The ordinary pool (1) was retired for the secret step (2), whose own session closed with it;
        // the ordinary steps after it share a new pool (3).
        assert_eq!(
            made.sessions.deploy_tokens(),
            [Json::Null, json!({ "secret": "deploy-a" }), Json::Null]
        );
        assert_eq!(made.sessions.shut.borrow()[..2], [1, 2]);
        assert_eq!(made.sessions.prompts.borrow().len(), 4);
        made.slots_are_free().await;
    });
}

#[test]
fn under_a_one_session_cap_runs_parallel_secret_steps_one_after_the_other() {
    local(async {
        let branch = |name: &str| {
            let graph = "{ graph: { start: s, nodes: { s: { type: start }, w: { type: agent, agent: { role: coder }, prompt: \"NAME\", secretEnv: { DEPLOY_TOKEN: token } }, e: { type: end } }, edges: [{ from: s, to: w }, { from: w, to: e }] } }";
            format!("      {name}: {}", graph.replace("NAME", name))
        };
        let parallel = r#"
id: deploy
name: Deploy
version: "1"
inputSchema:
  fields:
    token: { type: secret, required: true }
start: s
nodes:
  s: { type: start }
  fan:
    type: parallel
    branches:
BRANCHES
  e: { type: end }
edges: [{ from: s, to: fan }, { from: fan, to: e }]
"#;
        let made = made(Setup {
            workflow: &parallel.replace("BRANCHES", &[branch("left"), branch("right")].join("\n")),
            session_mode: Some("per-run"),
            max_agent_sessions: Some(1),
            ..Setup::default()
        });
        made.launch(json!({ "token": "deploy-a" })).await;
        let token = json!({ "secret": "deploy-a" });
        assert_eq!(made.sessions.deploy_tokens(), [token.clone(), token]);
        // Neither held the slot past its step, so the second could open once the first closed.
        assert_eq!(*made.sessions.shut.borrow(), [1, 2]);
        made.slots_are_free().await;
    });
}

#[test]
fn keeps_an_inline_graphs_secret_to_the_launchs_choice_while_a_registered_child_keeps_its_own() {
    // #363
    local(async {
        let made = made(Setup {
            workflow: r#"
id: deploy
name: Deploy
version: "1"
inputSchema:
  fields:
    token: { type: secret, required: true }
start: s
nodes:
  s: { type: start }
  fan:
    type: parallel
    branches:
      inline: { graph: { start: s, nodes: { s: { type: start }, w: { type: agent, agent: { role: coder }, prompt: "inline", secretEnv: { DEPLOY_TOKEN: token } }, e: { type: end } }, edges: [{ from: s, to: w }, { from: w, to: e }] } }
      registered: { workflow: child-deploy }
  e: { type: end }
edges: [{ from: s, to: fan }, { from: fan, to: e }]
"#,
            also: &[r#"
id: child-deploy
name: Child deploy
version: "1"
inputSchema:
  fields:
    token: { type: secret, required: true }
start: s
nodes:
  s: { type: start }
  w: { type: agent, agent: { role: coder }, prompt: "registered", secretEnv: { DEPLOY_TOKEN: token } }
  e: { type: end }
edges: [{ from: s, to: w }, { from: w, to: e }]
"#],
            ..Setup::default()
        });
        let orchestrator = &made.engine.orchestrator;
        let stores = orchestrator.stores();
        let launch = starting("deploy", json!({ "token": "deploy-a" }));
        let run_id = orchestrator.start_run(launch, None).await.unwrap();
        // The working vars name another secret after admission: what a step may emit.
        let vars = VarsSet {
            vars: IndexMap::from_iter([("token".to_owned(), json!("deploy-b"))]),
        };
        let emitted = OrreryEventInput {
            run_id: run_id.clone(),
            payload: OrreryEventPayload::from(vars),
            execution_payload_ref: None,
            journal: None,
        };
        stores.events.append(emitted).await.unwrap();
        let state = orchestrator.run(&run_id).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        let token_of = |branch: &str| {
            let prompts = made.sessions.prompts.borrow();
            let session = prompts.iter().find(|(_, prompt)| prompt.contains(branch));
            made.sessions.deploy_tokens()[session.unwrap().0 - 1].clone()
        };
        // The inline graph is this launch: it gets the sealed choice, whatever the working vars say.
        assert_eq!(token_of("inline"), json!({ "secret": "deploy-a" }));
        // A registered child is admitted on its own: its launch checked and sealed what it was given.
        assert_eq!(token_of("registered"), json!({ "secret": "deploy-b" }));
        let mut sealed = Vec::new();
        for child in state.steps.values().flat_map(|step| &step.child_run_ids) {
            let inputs = stores.execution.get_inputs(child).await.unwrap();
            sealed.push(inputs.unwrap().vars["token"].as_str().unwrap().to_owned());
        }
        sealed.sort();
        assert_eq!(sealed, ["deploy-a", "deploy-b"]);
    });
}

#[test]
fn validates_that_a_steps_secret_env_names_a_secret_launch_input() {
    let bad = workflow(&DEPLOY.replace("DEPLOY_TOKEN: token", "DEPLOY_TOKEN: missing"));
    let context = ValidationContext::default();
    let errors = validate_workflow(&bad, &context).errors;
    let [error] = &errors[..] else {
        panic!("not one error: {errors:?}")
    };
    assert!(
        regexp!(r"nodes\.work.*\.secretEnv\.DEPLOY_TOKEN$").test(&error.path),
        "{}",
        error.path
    );
    let message = &error.message;
    assert!(
        message.contains("'missing' is not a launch input of type 'secret'"),
        "{message}"
    );
    assert_eq!(validate_workflow(&workflow(DEPLOY), &context).errors, []);
}

#[test]
fn refuses_a_secret_input_below_the_top_level() {
    let nested = r"
id: nested
name: Nested
inputSchema:
  fields:
    creds: { type: object, properties: { token: { type: secret } } }
start: s
nodes: { s: { type: start }, e: { type: end } }
edges: [{ from: s, to: e }]
";
    parse_workflow(nested, "workflow").unwrap_err();
}
