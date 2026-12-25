//! `packages/daemon/test/sensitive-release-canaries.test.ts`: the release canary audit (#363) over the
//! authenticated wire. Rendered prompt previews, launch refusals and preflight never carry a sensitive
//! value over HTTP or live and replayed sockets. Every canary is synthetic. The fake agent is the
//! authorized execution boundary.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::future::join_all;
use orrery_base::{Json, Result, json, system_clock};
use orrery_config::WorkflowInputsModel;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentRegistryConfig, PromptInput, TurnResult};
use orrery_core::config::parse_orrery_config;
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{stringify, to_value};
use orrery_model::RunStatus;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, AgentSession, OpenSessionOptions, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::file_stores;
use orrery_testkit::{FakeSession, assert_includes};
use pretty_assertions::assert_eq;

use crate::security_harness::Served;
use crate::support::run;

// Every third tail character is i/l/o/u: no ULID or hex digest can contain a window of it.
const TOKEN: &str = "SYNTHETIC-CANARY-WIRETOKEN-c6uP1lW8oJ4iN7uZ";
const PEM: &str = "SYNTHETIC-CANARY-WIREPEM-x9iR3oB6lF2uM5iQ";
const DEFAULT: &str = "SYNTHETIC-CANARY-WIREDEFAULT-t2oK7uV4iC9lH1oS";

/// The canary from its last hyphen on.
fn tail(canary: &str) -> &str {
    canary.rsplit('-').next().unwrap()
}

/// Any six-character window of a canary's tail, ignoring case, is a disclosure.
fn exposed(value: &Json) -> Vec<String> {
    let text = stringify(value).to_lowercase();
    let windows = [TOKEN, PEM, DEFAULT].into_iter().flat_map(|canary| {
        let tail = tail(canary).to_lowercase();
        (0..tail.len() - 5)
            .map(move |at| tail[at..at + 6].to_owned())
            .collect::<Vec<_>>()
    });
    windows.filter(|window| text.contains(window)).collect()
}

fn workflow() -> String {
    let pad = "p".repeat(400 - (TOKEN.len() - tail(TOKEN).len()) - 10);
    format!(
        r#"
id: wire
name: Wire
version: "1"
inputSchema:
  fields:
    token: {{ type: string, sensitive: true, pattern: "^SYNTHETIC-" }}
    config:
      type: object
      sensitive: true
      additionalProperties: false
      properties:
        pem: {{ type: string }}
    fallback: {{ type: string, sensitive: true, default: {DEFAULT} }}
start: s
nodes:
  s: {{ type: start }}
  cut: {{ type: agent, agent: {{ role: builder }}, prompt: "{pad}{{{{vars.token}}}}" }}
  yaml: {{ type: agent, agent: {{ role: builder }}, prompt: "Use {{{{vars.config}}}} or {{{{vars.fallback}}}}" }}
  e: {{ type: end, outcome: success }}
edges: [{{ from: s, to: cut }}, {{ from: cut, to: yaml }}, {{ from: yaml, to: e }}]
"#
    )
}

/// Opens an agent that ends each turn at once and keeps the prompts it was given.
struct Prompted(Rc<RefCell<Vec<String>>>);

#[async_trait(?Send)]
impl SessionFactory for Prompted {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let prompts = self.0.clone();
        let mut session = FakeSession::new("fake", &options.agent.id);
        session.cwd = options.cwd;
        session.on_prompt = Some(Box::new(move |input, _| {
            prompts.borrow_mut().push(match input {
                PromptInput::Text(text) => text,
                PromptInput::Blocks(blocks) => stringify(&to_value(&blocks)),
            });
            Box::pin(async { Ok(TurnResult::new(StopReason::EndTurn, 0)) })
        }));
        Ok(Rc::new(session))
    }
}

fn completed(frame: &Json) -> bool {
    frame["method"] == json!("event.appended") && frame["params"]["event"]["type"] == json!("run.completed")
}

#[test]
fn serves_withheld_previews_value_free_refusals_and_value_free_preflight() {
    // A run whose driver is gone answers nobody, so without a limit a failure here would never end.
    run(async {
        let audit = tokio::time::timeout(Duration::from_secs(10), audit());
        audit.await.expect("the run was not driven to its end");
    });
}

async fn audit() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let mut workflows = WorkflowRegistry::default();
    workflows.register(parse_workflow(&workflow(), "<inline>").unwrap());
    let agents = json!([{ "id": "fake", "command": "unused" }]);
    let config = json!({ "agents": agents, "roles": { "builder": "fake" } });
    let config = parse_orrery_config(&config).unwrap();
    let config = AgentRegistryConfig {
        hosts: config.hosts,
        agents: config.agents,
        roles: config.roles,
        capabilities: config.capabilities,
        secrets: config.secrets,
    };
    let agents = AgentRegistry::from_config(config, system_clock(), None, orrery_hosts::create_host).unwrap();
    let prompts = Rc::<RefCell<Vec<String>>>::default();
    let mut options = OrchestratorOptions::new(
        file_stores(cwd, None, None).unwrap(),
        Rc::new(agents),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(Prompted(prompts.clone())),
    );
    options.human_input = Some(Rc::new(PausingHumanInput));
    options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(cwd)));
    let orchestrator = Orchestrator::new(options);
    let served = Served::new(orchestrator.clone(), "canary-test", |sources| {
        let engine = orchestrator.clone();
        sources.workflow_inputs = Some(Rc::new(WorkflowInputsModel::new(Rc::new(move |id, version| {
            let engine = engine.clone();
            Box::pin(async move { engine.select_definition(&id, version.as_deref(), None).await })
        }))));
    })
    .await;

    let mut live = served.socket().await;
    live.subscribe(json!({})).await;
    let vars = json!({ "token": TOKEN, "config": { "pem": format!("{PEM}\n{PEM}") } });
    let started = served
        .rpc("runs.start", json!({ "workflowId": "wire", "vars": vars }))
        .await;
    assert_eq!(started["ok"], json!(true), "{started:?}");
    let run_id = started["result"]["runId"].as_str().unwrap();
    let ended = orchestrator.run(run_id).await.unwrap();
    assert_eq!(ended.run.status, RunStatus::Completed);
    live.wait_until(completed).await;
    // The agent got exact values; every public reader gets a withheld preview.
    let given = prompts.borrow().join("\n");
    assert!(given.contains(TOKEN));
    assert!(given.contains(DEFAULT));
    let events = served.rpc("runs.events", json!({ "runId": run_id })).await;
    assert_eq!(events["ok"], json!(true));
    let text = stringify(&events);
    let previews = text.split(r#""promptPreview":""#).skip(1);
    let previews: Vec<&str> = previews.map(|rest| rest.split('"').next().unwrap()).collect();
    assert_eq!(previews, ["[REDACTED]", "[REDACTED]"]);
    let mut replay = served.socket().await;
    replay.subscribe(json!({ "runId": run_id, "since": 0 })).await;
    replay.wait_until(completed).await;

    // Malformed sensitive input is refused without values, patterns or keys.
    let malformed = [
        json!({ "token": format!("x{TOKEN}") }),
        json!({ "token": 7 }),
        json!({ "token": TOKEN, "config": { "pem": TOKEN, PEM: DEFAULT } }),
        json!({ "token": TOKEN, "config": [PEM] }),
    ];
    let launches = malformed.map(|vars| served.rpc("runs.start", json!({ "workflowId": "wire", "vars": vars })));
    let refusals = join_all(launches).await;
    for refused in &refusals {
        assert_eq!(refused["ok"], json!(false));
        assert_eq!(refused["error"]["code"], json!("WORKFLOW_INPUT_INVALID"));
        assert!(!stringify(refused).contains("^SYNTHETIC-"));
    }
    let vars = json!({ "token": PEM, "config": { TOKEN: PEM } });
    let preflight = json!({ "workflowId": "wire", "vars": vars });
    let preflight = served.rpc("workflows.validateInputs", preflight).await;
    assert_eq!(preflight["ok"], json!(true), "{preflight:?}");
    assert_includes(&preflight["result"], json!({ "validation": { "ok": false } }));

    let replies = json!({
        "started": started,
        "events": events,
        "view": served.rpc("runs.get", json!({ "runId": run_id })).await,
        "list": served.rpc("runs.list", json!({})).await,
        "workflow": served.rpc("workflows.get", json!({ "id": "wire" })).await,
        "refusals": refusals,
        "preflight": preflight,
        "live": live.frames,
        "replay": replay.frames,
    });
    assert_eq!(exposed(&replies), [""; 0]);
    let log = dir.path().join("runs").join(format!("{run_id}.jsonl"));
    assert_eq!(exposed(&json!(std::fs::read_to_string(log).unwrap())), [""; 0]);
    served.daemon.close().await.unwrap();
}
