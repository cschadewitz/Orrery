//! Scoped capabilities where sessions open: which MCP servers and skills reach a step's session and
//! its prompts, who is asked before they do and how often, and which pooled session a step may take.
//! From packages/engine/test/capabilities.test.ts; its launch refusals are in `preflight`, and what
//! needs no orchestrator is in orrery-admission. The secrets a launch names are from
//! secret-launch-inputs-363.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json, system_clock};
use orrery_contracts::agents::{
    AgentRegistry, AgentRegistryConfig, AgentSession, OpenSessionOptions, PromptInput, SessionPromptCapabilities,
};
use orrery_core::config::parse_orrery_config;
use orrery_engine::orchestrator::OrchestratorOptions;
use orrery_guards::capability_use::CapabilityUse;
use orrery_js::json::to_value;
use orrery_model::{HumanInputRequest, OrreryEventType, RunState, RunStatus};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{
    AnswerInput, Orchestrator as _, OrchestratorControl as _, SessionFactory, SessionOrigin,
};
use orrery_store::{Stores, memory_stores};
use orrery_testkit::{FakeSession, local};
use pretty_assertions::assert_eq;

use crate::sessions::{assert_completed, payloads, said, session};
use crate::support::{Engine, workflow};

const FLOW: &str = "
id: flow
name: Flow
capabilities: { mcpServers: { disable: [files] } }
start: s
nodes:
  s: { type: start }
  plan: { type: agent, agent: { role: planner }, prompt: plan }
  build:
    type: agent
    agent: { role: planner }
    prompt: build
    capabilities: { mcpServers: { enable: [files] } }
  e: { type: end }
edges: [{ from: s, to: plan }, { from: plan, to: build }, { from: build, to: e }]
";

/// A nested graph is part of its workflow's file.
const NESTED: &str = "
id: nested
name: Nested
capabilities: { mcpServers: { disable: [files] } }
start: s
nodes:
  s: { type: start }
  loop:
    type: loop
    mode: until
    condition: 'true'
    maxIterations: 1
    body:
      graph:
        start: s
        nodes:
          s: { type: start }
          a: { type: agent, agent: claude, prompt: a }
          g: { type: gate, question: go on? }
          b: { type: agent, agent: claude, prompt: b, capabilities: { mcpServers: { disable: [shell] } } }
          e: { type: end }
        edges: [{ from: s, to: a }, { from: a, to: g }, { from: g, to: b }, { from: b, to: e }]
  sub: { type: subworkflow, workflow: plain }
  e: { type: end }
edges: [{ from: s, to: loop }, { from: loop, to: sub }, { from: sub, to: e }]
";

/// A registered child workflow is not part of it.
const PLAIN: &str = "
id: plain
name: Plain
start: s
nodes: { s: { type: start }, c: { type: agent, agent: claude, prompt: c }, e: { type: end } }
edges: [{ from: s, to: c }, { from: c, to: e }]
";

fn catalog() -> Json {
    json!({
        "mcpServers": {
            "github": { "command": "gh-mcp", "env": { "GITHUB_TOKEN": "ghp_secretsecretsecretsecret" } },
            "db": { "command": "db-mcp" },
        },
        "skills": {},
    })
}

fn inline_servers() -> Json {
    json!([
        { "name": "notes", "command": "notes-mcp", "env": { "NOTES_TOKEN": "notes-credential" } },
        { "name": "files", "command": "files-mcp" },
        { "name": "shell", "command": "shell-mcp" },
    ])
}

/// The catalog, and the agent `claude` with its own servers, which may take the catalog's.
fn config(session_mode: &str) -> Json {
    json!({
        "capabilities": catalog(),
        "agents": [{
            "id": "claude",
            "command": "unused",
            "roles": ["planner"],
            "sessionMode": session_mode,
            "mcpServers": inline_servers(),
            "capabilities": { "mcpServers": { "available": ["github", "db"] } },
        }],
    })
}

/// The agents, catalog and secrets of a configuration, on this machine.
pub fn registry(config: &Json) -> Rc<AgentRegistry> {
    let config = parse_orrery_config(config).unwrap();
    let config = AgentRegistryConfig {
        hosts: config.hosts,
        agents: config.agents,
        roles: config.roles,
        capabilities: config.capabilities,
        secrets: config.secrets,
    };
    Rc::new(AgentRegistry::from_config(config, system_clock(), None, orrery_hosts::create_host).unwrap())
}

/// What a session was opened with.
struct Opened {
    /// The names, the variables and the commands of its MCP servers.
    mcp: Vec<String>,
    env_names: Vec<Vec<String>>,
    #[cfg_attr(
        not(unix),
        allow(dead_code, reason = "its one reader has a stand-in for `gh` on Unix only")
    )]
    commands: Vec<String>,
    /// `agent.env`.
    env: Json,
    origin: SessionOrigin,
    /// Its agent must take skills.
    needs_embedded_context: bool,
    session: Rc<FakeSession>,
}

/// Opens sessions, and keeps what they were given.
struct Agent {
    embedded_context: Cell<bool>,
    opened: RefCell<Vec<Opened>>,
    prompts: Rc<RefCell<Vec<PromptInput>>>,
    /// Happens once the agent's process is up, before it is given its servers.
    on_ready: RefCell<Option<Box<dyn Fn()>>>,
    /// Happens as a prompt arrives.
    on_prompt: Rc<RefCell<Option<Box<dyn Fn()>>>>,
}

#[async_trait(?Send)]
impl SessionFactory for Agent {
    async fn open(&self, options: OpenSessionOptions, origin: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let ready = self.on_ready.borrow().as_ref().map(|on_ready| on_ready());
        if ready.is_some() {
            options.authorize_capability_delivery.as_ref().expect("a use decision")().await?;
        }
        let mut session = session(&options, self.opened.borrow().len() + 1);
        session.prompt_capabilities = Some(SessionPromptCapabilities {
            embedded_context: self.embedded_context.get(),
        });
        let (prompts, on_prompt, answer) = (self.prompts.clone(), self.on_prompt.clone(), session.on_prompt.take());
        session.on_prompt = Some(Box::new(move |input, options| {
            if let Some(on_prompt) = &*on_prompt.borrow() {
                on_prompt();
            }
            prompts.borrow_mut().push(input.clone());
            answer.as_ref().unwrap()(input, options)
        }));
        let session = Rc::new(session);
        let servers = &options.agent.mcp_servers;
        self.opened.borrow_mut().push(Opened {
            mcp: servers.iter().map(|server| server.name.clone()).collect(),
            env_names: servers
                .iter()
                .map(|server| server.env.keys().cloned().collect())
                .collect(),
            commands: servers.iter().map(|server| server.command.clone()).collect(),
            env: to_value(&options.agent.env),
            origin: origin.expect("a run's session"),
            needs_embedded_context: options.require_embedded_context.is_some(),
            session: session.clone(),
        });
        Ok(session)
    }
}

struct App {
    engine: Engine,
    agent: Rc<Agent>,
}

impl App {
    fn new(config: &Json, source: &str) -> Self {
        Self::with(config, &[source], |_| {})
    }

    fn with(config: &Json, sources: &[&str], change: impl FnOnce(&mut OrchestratorOptions)) -> Self {
        let agent = Rc::new(Agent {
            embedded_context: Cell::new(true),
            opened: RefCell::default(),
            prompts: Rc::default(),
            on_ready: RefCell::default(),
            on_prompt: Rc::default(),
        });
        let engine = Engine::with(sources.iter().map(|source| workflow(source)), |options| {
            options.agents = registry(config);
            options.session_factory = agent.clone();
            change(options);
        });
        App { engine, agent }
    }

    /// A process over these stores. `pause`: a gate parks its run.
    fn over(stores: &Stores, config: &Json, sources: &[&str], pause: bool) -> Self {
        Self::with(config, sources, |options| {
            options.clock = stores.leases.clock();
            options.stores = stores.clone();
            if pause {
                options.human_input = Some(Rc::new(PausingHumanInput));
            }
        })
    }

    async fn run(&self) -> RunState {
        self.engine.start_and_run("flow", json!({})).await
    }

    /// The names of the servers each session was opened with.
    fn mcp(&self) -> Vec<Vec<String>> {
        self.agent
            .opened
            .borrow()
            .iter()
            .map(|opened| opened.mcp.clone())
            .collect()
    }

    /// The prompts, as text.
    fn prompts(&self) -> Vec<String> {
        self.agent.prompts.borrow().iter().map(said).collect()
    }

    /// How often each session was closed.
    fn closes(&self) -> Vec<usize> {
        let opened = self.agent.opened.borrow();
        opened.iter().map(|opened| opened.session.closes.get()).collect()
    }

    /// The one question that waits.
    async fn question(&self) -> HumanInputRequest {
        let mut pending = self.engine.orchestrator.pending_inputs(None, None).await.unwrap();
        assert_eq!(pending.len(), 1);
        pending.remove(0)
    }

    /// Approve it, and go on with its run.
    async fn approve(&self, question: &HumanInputRequest) -> RunState {
        let answer = AnswerInput {
            request_id: question.id.clone(),
            answer: "approve".to_owned(),
            run_id: Some(question.run_id.clone()),
            ..AnswerInput::default()
        };
        self.engine.orchestrator.answer(answer).await.unwrap();
        self.engine.orchestrator.resume(&question.run_id).await.unwrap()
    }
}

/// The current authority of a run's owner.
#[derive(Default)]
struct Authority {
    /// What it was asked about, each time.
    asked: RefCell<Vec<Vec<CapabilityUse>>>,
    /// The first question, counted from 1, that it refuses. `None`: it refuses nothing.
    refuses_from: Cell<Option<usize>>,
}

impl Authority {
    fn revoke(&self) {
        self.refuses_from.set(Some(0));
    }

    fn revoke_at(&self, question: usize) {
        self.refuses_from.set(Some(question));
    }

    fn times_asked(&self) -> usize {
        self.asked.borrow().len()
    }

    /// Have this one decide the uses of an orchestrator.
    fn decide(self: &Rc<Self>, options: &mut OrchestratorOptions) {
        let authority = self.clone();
        options.capability_use = Some(Rc::new(move |_, uses| {
            authority.asked.borrow_mut().push(uses);
            let refuses_from = authority.refuses_from.get();
            let refused = refuses_from.is_some_and(|first| authority.times_asked() >= first);
            Box::pin(async move {
                if refused {
                    let error = OrreryError::new(ErrorCode::ConfigInvalid, "not granted");
                    return Err(error.with_details(json!({ "reason": "unauthorized" })));
                }
                Ok(())
            })
        }));
    }
}

mod at_session_open {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn passes_each_step_exactly_its_resolved_servers() {
        local(async {
            let app = App::new(&config("per-step"), FLOW);
            assert_completed(&app.run().await);
            // The workflow drops `files`; `build` turns it back on, which its agent permits.
            assert_eq!(app.mcp(), [vec!["notes", "shell"], vec!["notes", "shell", "files"]]);
            let opened = app.agent.opened.borrow();
            assert_eq!(opened[0].env_names, [vec!["NOTES_TOKEN"], vec![]]);
        });
    }

    #[test]
    fn keeps_the_servers_of_an_agent_without_capabilities_exactly_as_they_are() {
        local(async {
            let agent = json!({
                "id": "claude", "command": "x", "roles": ["planner"], "mcpServers": inline_servers(),
            });
            let source = "
id: flow
name: Flow
start: s
nodes: { s: { type: start }, a: { type: agent, agent: claude, prompt: hi }, e: { type: end } }
edges: [{ from: s, to: a }, { from: a, to: e }]
";
            let app = App::new(&json!({ "agents": [agent] }), source);
            assert_completed(&app.run().await);
            assert_eq!(app.mcp(), [["notes", "files", "shell"]]);
        });
    }

    #[test]
    fn does_not_reuse_a_per_run_session_for_a_step_with_a_different_scope() {
        local(async {
            let app = App::new(&config("per-run"), FLOW);
            assert_completed(&app.run().await);
            assert_eq!(app.mcp(), [vec!["notes", "shell"], vec!["notes", "shell", "files"]]);
        });
    }

    #[test]
    fn reuses_a_per_run_session_when_consecutive_steps_resolve_the_same() {
        local(async {
            let same = FLOW.replace("    capabilities: { mcpServers: { enable: [files] } }\n", "");
            assert_ne!(same, FLOW);
            let app = App::new(&config("per-run"), &same);
            assert_completed(&app.run().await);
            assert_eq!(app.mcp(), [["notes", "shell"]]);
            assert_eq!(app.prompts().len(), 2);
        });
    }
}

mod in_child_runs {
    use indexmap::IndexMap;
    use orrery_admission::configuration_generation::ConfigurationGenerations;
    use orrery_admission::launch::{LaunchSelection, Launches as _};
    use orrery_engine::dry_run::{DryRunRequest, start_dry_run};
    use orrery_model::WorkflowDefinition;
    use orrery_model::capabilities::capability_manifest_key;
    use orrery_run::orchestrator::StartRunOptions;
    use orrery_sys::crypto::sha256_hex;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::generations;

    #[test]
    fn a_nested_graph_keeps_its_workflows_scope_after_a_resume_too_and_a_registered_child_has_its_own() {
        local(async {
            let stores = memory_stores(None);
            let sources = [NESTED, PLAIN];
            let first = App::over(&stores, &config("per-step"), &sources, true);
            let parked = first.engine.start_and_run("nested", json!({})).await;
            assert_eq!(parked.run.status, RunStatus::Paused);
            // The inline child is admitted: the workflow's `disable: [files]` holds.
            assert_eq!(first.mcp(), [["notes", "shell"]]);

            // A new process over the same store makes the child again from the stored definition.
            let second = App::over(&stores, &config("per-step"), &sources, false);
            let question = second.question().await;
            assert_completed(&second.approve(&question).await);
            assert_eq!(
                second.mcp(),
                [
                    // `b` in the nested graph: the workflow scope still applies, and its own narrowing.
                    vec!["notes"],
                    // The registered `plain` child: its own (empty) scope, so `files` is back.
                    vec!["notes", "files", "shell"],
                ]
            );
        });
    }

    /// [`App::over`], with generations of the configuration.
    async fn with_generations(stores: &Stores, config: &Json, pause: bool) -> (App, Rc<ConfigurationGenerations>) {
        let app = App::over(stores, config, &[NESTED, PLAIN], pause);
        let workflows = [workflow(NESTED), workflow(PLAIN)];
        let generations = generations::boot(&app.engine, &workflows, config, "rev").await;
        (app, generations)
    }

    async fn launch(generations: &ConfigurationGenerations) -> String {
        let launch = generations.capture_launch(LaunchSelection::workflow("nested")).await;
        launch.unwrap().start_run(StartRunOptions::default()).await.unwrap()
    }

    /// What a run's launch record says of the capabilities of each step.
    async fn recorded(app: &App, run_id: &str) -> IndexMap<String, Json> {
        let state = app.engine.orchestrator.get_state(run_id).await.unwrap();
        let selections = state.run.provenance.unwrap().selections;
        let selections = selections.into_iter();
        selections
            .map(|step| (step.node_id, to_value(&step.capabilities)))
            .collect()
    }

    fn servers(capabilities: &Json) -> Vec<&str> {
        let servers = capabilities["mcpServers"].as_array().unwrap();
        servers.iter().map(|server| server["id"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_nested_step_is_previewed_under_a_qualified_id_just_as_its_child_run_prepares_and_records_it() {
        local(async {
            let stores = memory_stores(None);
            let (first, generations) = with_generations(&stores, &config("per-step"), true).await;
            let id = launch(&generations).await;
            let preview = recorded(&first, &id).await;
            assert_eq!(preview.len(), 2);
            assert_eq!(servers(&preview["loop::a"]), ["notes", "shell"]);
            assert_eq!(servers(&preview["loop::b"]), ["notes"]);

            let parked = first.engine.orchestrator.run(&id).await.unwrap();
            assert_eq!(parked.run.status, RunStatus::Paused);
            assert_eq!(first.mcp(), [servers(&preview["loop::a"])]);
            let question = first.question().await;
            let child = first.engine.orchestrator.get_state(&question.run_id).await.unwrap();
            assert_eq!(child.run.parent_run_id.as_ref(), Some(&id));
            // The child's own launch record agrees with the root's preview of the same step.
            assert_eq!(recorded(&first, &question.run_id).await["b"], preview["loop::b"]);

            let (second, _generations) = with_generations(&stores, &config("per-step"), false).await;
            assert_completed(&second.approve(&question).await);
            assert_eq!(
                second.mcp(),
                [servers(&preview["loop::b"]), vec!["notes", "files", "shell"]]
            );
        });
    }

    /// The fingerprint that a dry run of `definition` is bound to (#335, #183).
    async fn fingerprint(app: &App, definition: WorkflowDefinition) -> String {
        let request = DryRunRequest::new(definition);
        let dry = start_dry_run(app.engine.orchestrator.clone(), request).await.unwrap();
        dry.cancel(None).await.unwrap();
        let _ = dry.done.clone().await;
        dry.dry_run.capabilities.clone()
    }

    #[test]
    fn a_dry_run_fingerprints_exactly_the_manifests_the_launch_preview_records_nested_steps_included() {
        local(async {
            let stores = memory_stores(None);
            let (app, generations) = with_generations(&stores, &config("per-step"), true).await;
            let id = launch(&generations).await;
            let root = app.engine.orchestrator.get_state(&id).await.unwrap();
            let selections = root.run.provenance.unwrap().selections;
            let keys = selections.iter().filter_map(|step| {
                let manifest = step.capabilities.as_ref()?;
                Some(format!("{}={}", step.node_id, capability_manifest_key(manifest)))
            });
            let mut preview = Vec::from_iter(keys);
            preview.sort();
            assert_eq!(preview.len(), 2);
            let fingerprinted = fingerprint(&app, workflow(NESTED)).await;
            let digest = sha256_hex(preview.join("\n").as_bytes());
            assert_eq!(fingerprinted, format!("sha256:{digest}"));
            // Another scope has another fingerprint, so a dry run cannot vouch for another set.
            let narrowed = NESTED.replace("disable: [shell]", "disable: [shell, notes]");
            assert_ne!(fingerprint(&app, workflow(&narrowed)).await, fingerprinted);
        });
    }

    fn judged_by(credential: &str) -> (Json, Json) {
        let review = json!({
            "plainRules": { "judge": { "provider": { "kind": "anthropic" }, "credential": credential } },
        });
        let mut config = config("per-step");
        config["review"] = review.clone();
        (config, review)
    }

    #[test]
    fn a_session_opens_with_the_judge_of_its_runs_generation_after_a_restart_under_other_settings_too() {
        local(async {
            let stores = memory_stores(None);
            let ((config_a, review_a), (config_b, review_b)) = (judged_by("a"), judged_by("b"));
            let (first, generations) = with_generations(&stores, &config_a, true).await;
            let id = launch(&generations).await;
            let parked = first.engine.orchestrator.run(&id).await.unwrap();
            assert_eq!(parked.run.status, RunStatus::Paused);
            // The first session is the nested child run's, bound to the same generation as its root.
            let generation = {
                let opened = first.agent.opened.borrow();
                let origin = &opened[0].origin;
                assert_eq!(to_value(&origin.review), review_a);
                assert!(!origin.signal.as_ref().unwrap().aborted());
                origin.generation_id.clone().unwrap()
            };

            // A new daemon over the same store with other judge settings: the run keeps its own.
            let (second, generations) = with_generations(&stores, &config_b, false).await;
            assert_eq!(generations.effective_config()["review"], review_b);
            assert_completed(&second.approve(&second.question().await).await);
            let opened = second.agent.opened.borrow();
            assert_eq!(opened.len(), 2);
            for session in opened.iter() {
                assert_eq!(session.origin.generation_id.as_ref(), Some(&generation));
                assert_eq!(to_value(&session.origin.review), review_a);
            }
        });
    }

    #[test]
    fn a_session_of_a_run_without_a_generation_names_no_judge_but_still_carries_the_runs_cancellation() {
        local(async {
            let app = App::new(&judged_by("a").0, FLOW);
            assert_completed(&app.run().await);
            let opened = app.agent.opened.borrow();
            let origin = &opened[0].origin;
            assert_eq!(origin.review, None);
            assert_eq!(origin.generation_id, None);
            assert!(origin.signal.is_some());
        });
    }
}

#[cfg(unix)]
mod delivering_catalog_servers {
    use std::fs::{Permissions, set_permissions};
    use std::os::unix::fs::PermissionsExt;

    use indexmap::IndexMap;
    use orrery_contracts::agents::{AgentHealthState, HostSpec};
    use orrery_guards::capability_use::{McpServerUse, mcp_server_definition_digest};
    use orrery_guards::secrets::secret_host_binding;
    use orrery_js::json::from_value;
    use orrery_testkit::TempWorkspace;
    use pretty_assertions::assert_eq;

    use super::*;

    struct Deliverable {
        app: App,
        authority: Rc<Authority>,
        /// The command of the server `github`, as configured, and the program it stands for.
        command: String,
        program: String,
        env: Json,
        _dirs: [TempWorkspace; 2],
    }

    /// How the catalog's server is configured.
    #[derive(Clone, Copy, PartialEq)]
    enum Command {
        /// By the path of a program.
        Path,
        /// By a name to be found on its `PATH`.
        Name,
        /// By a path that nothing is at.
        Missing,
    }

    /// Both steps select `github`, so a session of the run is shared by them.
    fn deliverable(command: Command, session_mode: &str) -> Deliverable {
        // Under a directory that everyone may write to, as under /tmp, whatever mode that one has.
        let shared = TempWorkspace::new();
        set_permissions(shared.path(), Permissions::from_mode(0o1777)).unwrap();
        let dir = TempWorkspace::within(shared.path());
        let program = dir.join("gh-mcp").to_str().unwrap().to_owned();
        if command != Command::Missing {
            dir.script("gh-mcp", "exit 0");
        }
        let mut env = json!({ "GITHUB_TOKEN": "ghp_secretsecretsecretsecret" });
        let mut configured = program.clone();
        if command == Command::Name {
            env["PATH"] = json!(dir.path());
            configured = "gh-mcp".to_owned();
        }
        let mut config = config(session_mode);
        config["capabilities"]["mcpServers"]["github"] = json!({ "command": configured, "env": env });
        let source = FLOW
            .replace("disable: [files]", "enable: [github]")
            .replace("enable: [files]", "enable: [github]");
        let authority = Rc::<Authority>::default();
        let app = App::with(&config, &[&source], |options| authority.decide(options));
        Deliverable {
            app,
            authority,
            command: configured,
            program,
            env,
            _dirs: [dir, shared],
        }
    }

    impl Deliverable {
        async fn assert_fails(&self) -> String {
            let state = self.app.run().await;
            assert_eq!(state.run.status, RunStatus::Failed);
            state.run.id
        }
    }

    #[test]
    fn gives_a_granted_server_to_the_session_asking_about_exactly_it_on_the_agents_host() {
        local(async {
            let made = deliverable(Command::Path, "per-step");
            assert_completed(&made.app.run().await);
            let servers = ["notes", "files", "shell", "github"];
            assert_eq!(made.app.mcp(), [servers, servers]);
            // Secret-bearing env stays in the session's hands; nothing of the value reaches the
            // decision.
            let env: IndexMap<_, _> = from_value(made.env.clone()).unwrap();
            let host: HostSpec = from_value(json!({ "id": "local", "type": "local" })).unwrap();
            let asked = |trusted_executable: bool| {
                vec![CapabilityUse::McpServer(McpServerUse {
                    id: "github".to_owned(),
                    host_id: "local".to_owned(),
                    host_binding: secret_host_binding(&host),
                    definition: mcp_server_definition_digest(&made.command, &[], &env),
                    trusted_executable,
                })]
            };
            // For each step: before probing (an absolute command taken at its word), then with what the
            // probe found (a temporary file is not a trusted executable), after the slot wait, at
            // `session/new` (these sessions have none), and before the prompt.
            let step = [asked(true), asked(false), asked(false), asked(false)];
            assert_eq!(*made.authority.asked.borrow(), [step.clone(), step].concat());
            assert!(!format!("{:?}", made.authority.asked.borrow()).contains("ghp_"));
        });
    }

    #[test]
    fn hands_the_agent_the_executable_it_resolved_not_a_name_to_search_for_again() {
        local(async {
            let made = deliverable(Command::Name, "per-step");
            assert_completed(&made.app.run().await);
            assert_eq!(
                made.app.agent.opened.borrow()[0].commands,
                ["notes-mcp", "files-mcp", "shell-mcp", &made.program]
            );
            // A name found on PATH is not an absolute command: only a "*" grant covers it.
            let asked = made.authority.asked.borrow();
            let CapabilityUse::McpServer(server) = &asked[0][0] else {
                panic!("{asked:?}")
            };
            assert_eq!((&*server.id, server.trusted_executable), ("github", false));
        });
    }

    #[test]
    fn refuses_a_step_whose_server_is_not_granted_before_anything_starts() {
        local(async {
            let made = deliverable(Command::Path, "per-step");
            made.authority.revoke();
            made.assert_fails().await;
            assert!(made.app.mcp().is_empty());
        });
    }

    #[test]
    fn refuses_a_step_whose_servers_command_is_not_on_the_agents_host_naming_the_step_and_the_server() {
        local(async {
            let made = deliverable(Command::Missing, "per-step");
            let run_id = made.assert_fails().await;
            assert!(made.app.mcp().is_empty());
            let failed = payloads(&made.app.engine, &run_id, OrreryEventType::StepFailed).await;
            let message = failed[0]["error"]["message"].as_str().unwrap();
            let step = message.find("step 'plan'").unwrap_or_else(|| panic!("{message}"));
            let server = "MCP server 'github' cannot start on host 'local'";
            assert!(message[step..].contains(server), "{message}");
        });
    }

    #[test]
    fn asks_again_at_every_step_so_a_pooled_session_does_not_outlive_a_revoked_grant() {
        local(async {
            let made = deliverable(Command::Path, "per-run");
            // The grant is revoked while the first step runs.
            let authority = made.authority.clone();
            *made.app.agent.on_prompt.borrow_mut() = Some(Box::new(move || authority.revoke()));
            made.assert_fails().await;
            assert_eq!(made.app.mcp().len(), 1);
            // Four decisions for the first step; the second step's first one refuses it.
            assert_eq!(made.authority.times_asked(), 5);
            assert_eq!(made.app.prompts().len(), 1);
        });
    }

    #[test]
    fn asks_again_after_the_slot_wait_so_authority_revoked_while_waiting_starts_nothing() {
        local(async {
            let made = deliverable(Command::Path, "per-step");
            // Decisions 1 and 2 come before the slot; 3 is right after it.
            made.authority.revoke_at(3);
            made.assert_fails().await;
            assert!(made.app.mcp().is_empty());
            assert_eq!(made.authority.times_asked(), 3);
        });
    }

    #[test]
    fn asks_again_immediately_before_session_new_and_a_denial_there_is_not_the_agents_health() {
        local(async {
            let made = deliverable(Command::Path, "per-step");
            // The process is up and initialized: revoked now, the servers are not handed over.
            let authority = made.authority.clone();
            *made.app.agent.on_ready.borrow_mut() = Some(Box::new(move || authority.revoke()));
            made.assert_fails().await;
            assert!(made.app.mcp().is_empty());
            let agents = made.app.engine.orchestrator.agents();
            assert_ne!(agents.health.get("claude").state, AgentHealthState::Down);
        });
    }

    #[test]
    fn asks_again_before_a_pooled_sessions_next_prompt_and_retires_it_when_refused() {
        local(async {
            let made = deliverable(Command::Path, "per-run");
            // The second step takes the pooled session (decisions 5 and 6), then is revoked before its
            // prompt (decision 7): it waited after taking the session, and must not use it.
            made.authority.revoke_at(7);
            let run_id = made.assert_fails().await;
            assert_eq!(made.app.closes(), [1]);
            assert_eq!(made.authority.times_asked(), 7);
            assert_eq!(made.app.prompts().len(), 1);
            let closed = payloads(&made.app.engine, &run_id, OrreryEventType::AgentSessionClosed);
            assert_eq!(closed.await.len(), 1);
        });
    }
}

/// The folder of a skill is refused everywhere but on Linux, where alone it can be read safely.
#[cfg(target_os = "linux")]
mod delivering_skills {
    use orrery_admission::capabilities::skills::skill_digest;
    use orrery_guards::capability_use::SkillUse;
    use orrery_testkit::TempWorkspace;
    use pretty_assertions::assert_eq;

    use super::*;

    const TEXT: &str = "# Review\nreview carefully";

    struct Skilled {
        app: App,
        authority: Rc<Authority>,
        dir: TempWorkspace,
    }

    /// `plan` selects no skill; `build` selects `review`.
    fn with_skill(session_mode: &str) -> Skilled {
        let dir = TempWorkspace::new();
        dir.write("review/SKILL.md", TEXT);
        dir.write("review/checklist.txt", "- tests\n");
        let mut config = config(session_mode);
        config["capabilities"]["skills"] = json!({ "review": { "path": dir.join("review"), "version": "1" } });
        config["agents"][0]["capabilities"] = json!({ "skills": { "available": ["review"] } });
        let source = FLOW.replace(
            "capabilities: { mcpServers: { enable: [files] } }",
            "capabilities: { skills: { enable: [review] } }",
        );
        let authority = Rc::<Authority>::default();
        let app = App::with(&config, &[&source], |options| authority.decide(options));
        Skilled { app, authority, dir }
    }

    impl Skilled {
        /// The run fails, and nobody was sent the skill.
        async fn assert_sends_nothing(&self) -> String {
            let state = self.app.run().await;
            assert_eq!(state.run.status, RunStatus::Failed);
            let prompts = self.app.prompts();
            assert!(!prompts.concat().contains("review carefully"), "{prompts:?}");
            state.run.id
        }
    }

    #[test]
    fn puts_a_granted_skills_files_in_each_prompt_of_its_step_inline_and_named_by_digest() {
        local(async {
            let made = with_skill("per-step");
            assert_completed(&made.app.run().await);
            let digest = skill_digest(made.dir.join("review").to_str().unwrap(), None).unwrap();
            let prompts = made.app.agent.prompts.borrow();
            assert_eq!(prompts.len(), 2);
            assert!(matches!(&prompts[0], PromptInput::Text(_)));
            let PromptInput::Blocks(build) = &prompts[1] else {
                panic!("a prompt without its skill")
            };
            let build = to_value(build);
            let file = |name: &str, media_type: &str, text: &str| {
                json!({
                    "type": "resource",
                    "resource": {
                        "uri": format!("orrery-skill://review/{name}?digest={digest}"),
                        "mimeType": media_type,
                        "text": text,
                    },
                })
            };
            assert_eq!(build[0], file("SKILL.md", "text/markdown", TEXT));
            assert_eq!(build[1], file("checklist.txt", "text/plain", "- tests\n"));
            assert_eq!(build[2]["type"], "text");
            // Before and after the (empty) probe, after the slot wait, and before the prompt.
            let id = "review".to_owned();
            let asked = vec![CapabilityUse::Skill(SkillUse { id, digest })];
            assert_eq!(*made.authority.asked.borrow(), vec![asked; 4]);
        });
    }

    #[test]
    fn asks_again_before_the_prompt_so_a_skill_revoked_while_its_step_waits_is_not_sent() {
        local(async {
            let made = with_skill("per-step");
            // Decisions 1 to 3 open the session; the 4th is right before the prompt.
            made.authority.revoke_at(4);
            made.assert_sends_nothing().await;
            assert_eq!(made.authority.times_asked(), 4);
            // Only `plan`'s prompt was sent.
            assert_eq!(made.app.prompts().len(), 1);
        });
    }

    #[test]
    fn refuses_the_step_when_its_skill_is_not_granted_before_any_session_opens() {
        local(async {
            let made = with_skill("per-step");
            made.authority.revoke();
            made.assert_sends_nothing().await;
            assert_eq!(made.app.mcp().len(), 1);
            assert_eq!(made.app.prompts().len(), 1);
        });
    }

    #[test]
    fn refuses_the_step_when_the_agent_does_not_take_embedded_context_and_never_pastes_the_skill_in() {
        local(async {
            let made = with_skill("per-step");
            made.app.agent.embedded_context.set(false);
            let run_id = made.assert_sends_nothing().await;
            let failed = payloads(&made.app.engine, &run_id, OrreryEventType::StepFailed).await;
            let message = failed[0]["error"]["message"].as_str().unwrap();
            let refusal = "agent 'claude' does not accept embedded context";
            let refused = message.find(refusal).unwrap_or_else(|| panic!("{message}"));
            assert!(message[refused..].contains("skill 'review'"), "{message}");
        });
    }

    #[test]
    fn asks_startup_to_refuse_such_an_agent_and_retires_a_pooled_session_that_was_not_refused() {
        local(async {
            let made = with_skill("per-run");
            // These sessions ignore the requirement, as an integration without ACP might.
            made.app.agent.embedded_context.set(false);
            let run_id = made.assert_sends_nothing().await;
            // `plan` selects no skill; `build` does, so its open carries the requirement.
            let required = {
                let opened = made.app.agent.opened.borrow();
                Vec::from_iter(opened.iter().map(|session| session.needs_embedded_context))
            };
            assert_eq!(required, [false, true]);
            // Both pooled sessions were closed: plan's when build needed other capabilities, and
            // build's own when it could not take the skill, rather than kept in the pool.
            assert_eq!(made.app.closes(), [1, 1]);
            // Closed as the step is refused, never kept pooled for another step.
            let types = made.app.engine.types(&run_id).await;
            let last = types.iter().rposition(|kind| *kind == "agent.session.opened").unwrap();
            assert_eq!(
                types[last..],
                [
                    "agent.session.opened",
                    "agent.session.closed",
                    "step.failed",
                    "run.failed"
                ]
            );
        });
    }

    #[test]
    fn refuses_a_skill_that_is_not_utf_8_text_rather_than_sending_part_of_it() {
        local(async {
            let made = with_skill("per-step");
            std::fs::write(made.dir.join("review/logo.bin"), [0xff, 0xfe, 0x00]).unwrap();
            made.assert_sends_nothing().await;
        });
    }
}

mod a_secret_that_the_launch_names {
    use orrery_model::VarsSet;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::support::starting;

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
  again:
    type: agent
    agent: { role: coder }
    prompt: "again"
    secretEnv: { DEPLOY_TOKEN: other }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: again }, { from: again, to: e }]
"#;

    #[test]
    fn reaches_its_step_as_a_reference_in_the_environment_of_a_session_of_its_own() {
        local(async {
            let config = json!({
                "secrets": {
                    "deploy-a": { "host": "local", "provider": "env", "name": "DEPLOY_A" },
                    "deploy-b": { "host": "local", "provider": "env", "name": "DEPLOY_B" },
                },
                "agents": [{
                    "id": "claude",
                    "command": "unused",
                    "roles": ["coder"],
                    "env": { "LOG_LEVEL": "info" },
                    "sessionMode": "per-run",
                }],
            });
            let app = App::with(&config, &[DEPLOY], |options| {
                options.secret_use = Some(Rc::new(|_, _| Box::pin(async { Ok(()) })));
            });
            let vars = json!({ "token": "deploy-a", "other": "deploy-b" });
            let orchestrator = &app.engine.orchestrator;
            let run_id = orchestrator.start_run(starting("deploy", vars), None).await.unwrap();
            // What a step may do to the working vars after the launch was checked changes nothing.
            let vars = [("token".to_owned(), json!("deploy-b"))].into_iter().collect();
            app.engine.record(&run_id, VarsSet { vars }).await;
            assert_completed(&orchestrator.run(&run_id).await.unwrap());
            let opened = app.agent.opened.borrow();
            let env: Vec<&Json> = opened.iter().map(|session| &session.env).collect();
            let given = |secret: &str| json!({ "LOG_LEVEL": "info", "DEPLOY_TOKEN": { "secret": secret } });
            assert_eq!(env, [&given("deploy-a"), &given("deploy-b")]);
        });
    }
}
