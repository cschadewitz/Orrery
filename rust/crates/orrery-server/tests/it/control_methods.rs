//! The cases of `packages/daemon/test/control-methods.test.ts` that are about the whole method table: what `hello`
//! says of it, and what `agents.list` says of an agent that a run spoke to. The others are in orrery-control's
//! tests, and the frames of `agent.changed` in `change_feeds`.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::MethodContext;
use orrery_base::{Clock, FakeClock, Json, Result, json};
use orrery_config::{ConfigModel, ConfigModelOptions};
use orrery_contracts::acp::{SessionUpdate, StopReason};
use orrery_contracts::agents::summarize_update;
use orrery_contracts::agents::{
    AgentRegistry, AgentRegistryConfig, AgentSession, OpenSessionOptions, SessionUpdateEvent, TurnResult,
};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions, RunLeaseOptions};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_protocol::{
    CLAIMS_RELEASE_METHOD, CONTROL_METHODS, DEPENDENCIES_WAIVE_METHOD, DaemonCapability, HelloResult,
    PLAN_READ_METHODS, PROTOCOL_VERSION, RISKS_UPDATE_METHOD,
};
use orrery_reads::ReadModel;
use orrery_reads::agent_model::{AgentModel, AgentModelOptions};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_server::{MethodSources, dispatch, methods_for};
use orrery_store::memory_stores;
use orrery_testkit::{FakeSession, TempWorkspace};
use pretty_assertions::assert_eq;

use crate::support::{request, run};

const GATED: &str = r#"
id: gated
name: gated
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?", options: [ship, hold] }
  shipped: { type: end }
  held: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped, when: "choice == 'ship'" }
  - { from: gate, to: held }
"#;

const TALKY: &str = r#"
id: talky
name: talky
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: builder, prompt: "say something" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
"#;

const HANDSHAKE_MS: i64 = 250;

/// Opens sessions that cost `HANDSHAKE_MS` on the clock and speak one line when prompted. The line is the
/// point: it is what moves `lastSeenAt` without a second handshake.
struct Talking(FakeClock);

#[async_trait(?Send)]
impl SessionFactory for Talking {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.0.advance(HANDSHAKE_MS);
        let clock = self.0.clone();
        Ok(Rc::new_cyclic(|own: &std::rc::Weak<FakeSession>| {
            let own = own.clone();
            let mut session = FakeSession::new("session", &options.agent.id);
            session.cwd = options.cwd;
            session.on_prompt = Some(Box::new(move |_, _| {
                clock.advance(60_000);
                let said = SessionUpdate::agent_message("working on it".to_owned());
                own.upgrade().unwrap().updates.emit(&SessionUpdateEvent {
                    session_id: "session".to_owned(),
                    summary: summarize_update(&said),
                    raw: said,
                    at: clock.now(),
                });
                Box::pin(async { Ok(TurnResult::new(StopReason::EndTurn, 1)) })
            }));
            session
        }))
    }
}

struct Stand {
    orchestrator: Rc<Orchestrator>,
    dir: TempWorkspace,
}

fn stand() -> Stand {
    let clock = FakeClock::new();
    let shared: Rc<dyn Clock> = Rc::new(clock.clone());
    let config = json!({ "agents": [{ "id": "builder", "command": "x", "roles": ["build"] }] });
    let config = parse_orrery_config(&config).unwrap();
    let config = AgentRegistryConfig {
        hosts: config.hosts,
        agents: config.agents,
        ..AgentRegistryConfig::default()
    };
    let agents = AgentRegistry::from_config(config, shared.clone(), None, orrery_hosts::create_host).unwrap();
    let mut workflows = WorkflowRegistry::default();
    for text in [GATED, TALKY] {
        workflows.register(parse_workflow(text, "workflow").unwrap());
    }
    let orchestrator = Orchestrator::new(OrchestratorOptions {
        human_input: Some(Rc::new(PausingHumanInput)),
        workspace_provider: Some(Rc::new(LocalWorkspaceProvider::new("/tmp"))),
        clock: Some(shared.clone()),
        // The sessions move the clock by a minute, and nothing renews a lease on it.
        lease: RunLeaseOptions {
            ttl_ms: Some(120_000),
            ..RunLeaseOptions::default()
        },
        ..OrchestratorOptions::new(
            memory_stores(Some(shared)),
            Rc::new(agents),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            Rc::new(Talking(clock)),
        )
    });
    Stand {
        orchestrator,
        dir: TempWorkspace::new(),
    }
}

impl Stand {
    /// What `orrery serve` answers from over a store with runs and no plan in it.
    fn sources(&self) -> MethodSources {
        let engine = &self.orchestrator;
        let reads = Rc::new(ReadModel::new(engine.clone(), None));
        let opens = engine.clone();
        let agents = AgentModel::new(AgentModelOptions {
            orchestrator: engine.clone(),
            session_factory: Rc::new(move || opens.session_factory.get()),
            session_slots: engine.session_slots.clone(),
            logger: None,
            reads: Some(reads.clone()),
            clock: None,
            pools: None,
            remote_cap: None,
        });
        let control = ControlModel::new(ControlModelOptions {
            orchestrator: engine.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        });
        let config = ConfigModel::new(ConfigModelOptions {
            config_dir: self.dir.path().to_string_lossy().into_owned(),
            generations: None,
            config_file: None,
            permissions_file: None,
            clock: None,
        });
        let capabilities = vec![
            DaemonCapability::RunsRead,
            DaemonCapability::RunsSubscribe,
            DaemonCapability::RunsControl,
        ];
        MethodSources {
            reads: Some(reads),
            control: Some(Rc::new(control)),
            agents: Some(Rc::new(agents)),
            config: Some(config),
            ..MethodSources::new("0.4.0-test", capabilities)
        }
    }
}

/// The answer of a daemon that has these sources.
pub async fn call(sources: &Rc<MethodSources>, method: &str, params: Json) -> Json {
    let text = stringify(&request(3, method, params));
    to_value(&dispatch(&text, &methods_for(sources), MethodContext::default(), None).await)
}

pub async fn greeted(sources: &Rc<MethodSources>) -> HelloResult {
    let hello = json!({ "client": "test/1", "protocol": PROTOCOL_VERSION });
    let answer = call(sources, "hello", hello).await;
    from_value(answer["result"].clone()).unwrap()
}

#[track_caller]
pub fn assert_offers(hello: &HelloResult, methods: &[&str]) {
    let offered = hello.methods.as_ref().unwrap();
    for method in methods {
        assert!(offered.iter().any(|own| own == method), "{method}: {offered:?}");
    }
}

#[track_caller]
pub fn assert_withholds(hello: &HelloResult, methods: &[&str]) {
    let offered = hello.methods.as_ref().unwrap();
    for method in methods {
        assert!(!offered.iter().any(|own| own == method), "{method}: {offered:?}");
    }
}

fn has(hello: &HelloResult, capability: DaemonCapability) -> bool {
    hello.capabilities.contains(&capability)
}

#[test]
fn advertises_runs_control_and_the_control_methods_when_the_daemon_drives_runs() {
    run(async {
        let hello = greeted(&Rc::new(stand().sources())).await;
        assert!(has(&hello, DaemonCapability::RunsControl));
        // The four that drive runs. `CONTROL_METHODS` also holds the plan writes as of #169, and this stand
        // has no plan service: a method this daemon will not answer is a method it does not advertise,
        // which is the whole rule.
        assert_offers(&hello, &["runs.resume", "runs.cancel", "runs.start", "inputs.answer"]);
        assert_offers(&hello, &["agents.ping"]);
    });
}

/// `claims.release` is in `CONTROL_METHODS` on the wire, so a daemon advertising `runs.control` promises it. It
/// used to be gated on the plan's writes, which this stand (a store with runs and no plan in it, exactly what
/// `orrery serve` builds over one) does not have, so `hello` promised a method the table would answer "unknown
/// method" to (#169).
#[test]
fn serves_claims_release_without_a_plan_because_runs_control_is_what_it_is_behind() {
    run(async {
        let sources = Rc::new(stand().sources());
        assert!(sources.plan_control.is_none());
        let hello = greeted(&sources).await;
        assert_offers(&hello, &[CLAIMS_RELEASE_METHOD]);
        // The plan writes stay behind the plan, and are absent here.
        assert_withholds(&hello, &[DEPENDENCIES_WAIVE_METHOD, RISKS_UPDATE_METHOD]);

        // Reached, not refused as unknown: no such claim in this store is the right complaint.
        let release = json!({ "workItemId": "wi_nope", "force": false });
        let answer = call(&sources, CLAIMS_RELEASE_METHOD, release).await;
        assert_eq!(answer["ok"], json!(false));
        assert_eq!(answer["error"]["code"], json!("CLAIM_NOT_FOUND"));
    });
}

/// `hello.capabilities` and `hello.methods` are two answers to one question, and the CLI used to derive one and
/// hardcode the other: `orrery serve` advertised `plan.read`/`plan.write` whatever the store held. Whatever
/// builds the sources, the two have to agree.
#[test]
fn advertises_no_plan_capability_when_the_daemon_has_no_plan_behind_it() {
    run(async {
        let sources = Rc::new(stand().sources());
        let hello = greeted(&sources).await;
        let mut offered = hello.methods.clone().unwrap();
        offered.sort();
        let mut table: Vec<String> = methods_for(&sources).keys().cloned().collect();
        table.sort();
        assert_eq!(offered, table);
        assert_withholds(&hello, PLAN_READ_METHODS);
        assert!(!has(&hello, DaemonCapability::PlanRead));
        assert!(!has(&hello, DaemonCapability::PlanWrite));
    });
}

#[test]
fn a_read_only_daemon_has_no_control_methods_in_the_table_and_no_runs_control() {
    run(async {
        // What `orrery serve --read-only` builds: no control model, and the capability dropped.
        let sources = Rc::new(MethodSources {
            control: None,
            capabilities: vec![DaemonCapability::RunsRead, DaemonCapability::RunsSubscribe],
            ..stand().sources()
        });
        let hello = greeted(&sources).await;
        assert!(!has(&hello, DaemonCapability::RunsControl));
        assert_withholds(&hello, CONTROL_METHODS);

        // Absent, not present and refusing: a client can hide a button rather than discover at the moment
        // of pressing it that there is nothing behind it.
        let answer = json!({ "requestId": "hi-1", "optionId": "ship" });
        let answered = call(&sources, "inputs.answer", answer).await;
        assert_eq!(answered["ok"], json!(false));
        assert_eq!(answered["error"]["code"], json!("PROTOCOL_METHOD"));

        // The agent methods survive `--read-only`: neither touches a run, a lease or a log.
        assert_offers(&hello, &["agents.list", "agents.ping"]);
    });
}

#[test]
fn hello_has_the_daemon_wide_part_of_the_session_slots_873() {
    run(async {
        let hello = greeted(&Rc::new(stand().sources())).await;
        assert_eq!(to_value(&hello.session_slots), json!({ "inUse": 0, "queued": 0 }));
    });
}

#[test]
fn last_seen_at_advances_on_agent_output_while_last_handshake_at_stays_at_the_handshake() {
    run(async {
        let stand = stand();
        let talky = StartRunOptions {
            workflow_id: Some("talky".to_owned()),
            ..StartRunOptions::default()
        };
        let run_id = stand.orchestrator.start_run(talky, None).await.unwrap();
        stand.orchestrator.run(&run_id).await.unwrap();

        let listed = call(&Rc::new(stand.sources()), "agents.list", json!({})).await;
        let builder = &listed["result"]["agents"][0];
        assert_eq!(builder["id"], json!("builder"));
        // The fake session hands over a line a minute after the handshake. One timestamp would have to
        // choose between "the connection is a minute old" and "it spoke just now" (#227).
        assert_eq!(builder["state"], json!("ok"));
        let at = |field: &str| orrery_js::date::parse(builder[field].as_str().unwrap()).unwrap();
        assert_eq!(at("lastSeenAt") - at("lastHandshakeAt"), 60_000);
    });
}
