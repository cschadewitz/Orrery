//! `secret` launch inputs at the real secret-use boundary (#363): a real ACP agent process, opened by
//! `open_acp_session`, reads the secret on its host under the run owner's grant at every step. A
//! secret-bearing step gets a process of its own, so a denied grant, a grant revoked between steps and
//! a value rotated between steps each take effect at the next step. The selection is the one the launch
//! recorded, not the run's working vars. From
//! packages/engine/test/secret-launch-inputs-boundary-363.test.ts.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_acp::open_acp_session;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_contracts::agents::registry::AgentRegistryConfig;
use orrery_contracts::agents::{AgentRegistry, AgentSession, OpenSessionOptions};
use orrery_js::json::{stringify, to_value};
use orrery_model::config::parse_orrery_config;
use orrery_model::{OrreryEventInput, OrreryEventPayload, OrreryEventType, RunState, RunStatus, VarsSet};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{ArtifactQuery, Stores};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::agents::loud_executors;
use crate::support::{Engine, starting, workflow};

const VAR: &str = "ORRERY_363_DEPLOY_TOKEN";
const OTHER_VAR: &str = "ORRERY_363_OTHER_TOKEN";

const DEPLOY: &str = r#"
id: deploy
name: Deploy
version: "1"
inputSchema:
  fields:
    token: { type: secret, required: true }
start: s
nodes:
  s: { type: start }
  first:
    type: agent
    agent: { role: coder }
    prompt: "first deploy using {{ vars.token }}"
    secretEnv: { DEPLOY_TOKEN: token }
    produces: [{ kind: report, name: first, path: "out/first.md" }]
  second:
    type: agent
    agent: { role: coder }
    prompt: "second deploy using {{ vars.token }}"
    secretEnv: { DEPLOY_TOKEN: token }
    produces: [{ kind: report, name: second, path: "out/second.md" }]
  e: { type: end }
edges: [{ from: s, to: first }, { from: first, to: second }, { from: second, to: e }]
"#;

/// Runs `test`, the test of this name, in a process of its own whose environment holds the secrets.
/// Nothing sets a variable once a process runs.
fn with_secrets(name: &str, test: impl Future<Output = ()>) {
    if std::env::var_os(VAR).is_some() {
        return local(test);
    }
    let (_, module) = module_path!().split_once("::").unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::{name}"), "--nocapture"])
        .env(VAR, "rotate-v1-value")
        .env(OTHER_VAR, "other-secret-value")
        .output()
        .unwrap();
    let said = [child.stdout, child.stderr].map(|output| String::from_utf8_lossy(&output).into_owned());
    assert!(child.status.success(), "{}", said.join("\n"));
    assert!(said[0].contains("1 passed"), "{}", said[0]);
}

/// `openAcpSession`, the session factory the TypeScript engine has unless it is given another.
struct Acp;

#[async_trait(?Send)]
impl SessionFactory for Acp {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        open_acp_session(options).await
    }
}

/// The repository's scripted agent, from its sources.
fn scripted_agent() -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let root = root.canonicalize().unwrap();
    let at = |path: &str| root.join(path).to_str().unwrap().to_owned();
    vec![
        at("node_modules/tsx/dist/cli.mjs"),
        "--tsconfig".to_owned(),
        at("tsconfig.json"),
        at("packages/testing/src/scripted-agent/main.ts"),
    ]
}

/// A deployment whose use check is asked at every open.
struct Deployment {
    engine: Engine,
    work: TempWorkspace,
    asked: Rc<Cell<usize>>,
}

impl Deployment {
    /// `may_use` decides the use of a secret, given how many times it was asked, this time included.
    fn new(may_use: impl Fn(usize) -> Result<()> + 'static) -> Self {
        let from_env = |name: &str| json!({ "host": "local", "provider": "env", "name": name });
        Self::with_secret(from_env(VAR), may_use)
    }

    /// One whose `deploy-a` is this.
    fn with_secret(deploy_a: Json, may_use: impl Fn(usize) -> Result<()> + 'static) -> Self {
        let work = TempWorkspace::new();
        let playbook = json!({ "kinds": { "report": [{ "body": "token={env:DEPLOY_TOKEN}" }] } });
        let config = parse_orrery_config(&json!({
            "secrets": {
                "deploy-a": deploy_a,
                "deploy-b": { "host": "local", "provider": "env", "name": OTHER_VAR },
            },
            "agents": [{
                "id": "scripted",
                "command": "node",
                "args": scripted_agent(),
                "roles": ["coder"],
                // Per-run on purpose: a secret-bearing step must not reuse the pooled process.
                "sessionMode": "per-run",
                "permissions": { "default": "allow" },
                "env": { "ORRERY_PLAYBOOK_JSON": stringify(&playbook) },
            }],
        }))
        .unwrap();
        let config = AgentRegistryConfig {
            hosts: config.hosts,
            agents: config.agents,
            roles: config.roles,
            capabilities: config.capabilities,
            secrets: config.secrets,
        };
        let clock = orrery_base::system_clock();
        let agents = AgentRegistry::from_config(config, clock, None, orrery_hosts::create_host).unwrap();
        let asked = Rc::<Cell<usize>>::default();
        let count = asked.clone();
        let engine = Engine::with([workflow(DEPLOY)], |options| {
            options.clock = None;
            options.agents = Rc::new(agents);
            options.executors = Some(loud_executors());
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(work.path().to_str().unwrap())));
            options.session_factory = Rc::new(Acp);
            options.secret_use = Some(Rc::new(move |_, _| {
                count.set(count.get() + 1);
                let decided = may_use(count.get());
                Box::pin(async { decided })
            }));
        });
        Deployment { engine, work, asked }
    }

    fn stores(&self) -> &Stores {
        self.engine.orchestrator.stores()
    }

    async fn launch(&self) -> RunState {
        let vars = json!({ "token": "deploy-a" });
        self.engine.start_and_run("deploy", vars).await
    }

    /// What the agent process wrote on disk: its own environment, as it saw it.
    fn written(&self, name: &str) -> Option<String> {
        let files = self.work.list(".");
        let mut found = files.iter().filter(|file| Path::new(file).file_name().unwrap() == name);
        found.next().map(|file| self.work.read(file))
    }

    /// The run's public record: its log, its artifacts and their bodies.
    async fn record(&self, run_id: &str) -> String {
        let stores = self.stores();
        let query = ArtifactQuery {
            run_id: Some(run_id.to_owned()),
            ..ArtifactQuery::default()
        };
        let artifacts = stores.artifacts.list(query).await.unwrap();
        let mut bodies = Vec::new();
        for artifact in &artifacts {
            let bytes = stores.artifacts.bytes(&artifact.id).await.unwrap();
            bodies.push(orrery_js::buffer::to_utf8(&bytes));
        }
        let events = stores.events.read(run_id).await.unwrap();
        stringify(&json!([to_value(&events), to_value(&artifacts), bodies]))
    }

    async fn sessions_opened(&self, run_id: &str) -> usize {
        let events = self.stores().events.read(run_id).await.unwrap();
        let opened = events.iter().map(|event| event.payload.event_type());
        opened
            .filter(|r#type| *r#type == OrreryEventType::AgentSessionOpened)
            .count()
    }
}

fn denial() -> OrreryError {
    let message = "use of secret 'deploy-a' is not granted to this run";
    OrreryError::new(ErrorCode::ConfigInvalid, message)
}

#[track_caller]
fn assert_wrote(written: Option<String>, text: &str) {
    let written = written.expect("a report");
    assert!(written.contains(text), "{written}");
}

#[test]
fn reads_a_rotated_value_at_the_next_step_in_a_process_of_its_own() {
    // From a file: a secret in the daemon's own environment cannot be rotated while it runs.
    local(async {
        let vault = TempWorkspace::new();
        let secret: PathBuf = vault.write("deploy-a", "rotate-v1-value");
        let source = json!({ "host": "local", "provider": "file", "path": secret.to_str().unwrap() });
        let deployment = Deployment::with_secret(source, move |asked| {
            // Rotated after the first step's process read it, before the second step's opens.
            if asked == 2 {
                std::fs::write(&secret, "rotate-v2-value").unwrap();
            }
            Ok(())
        });
        let run = deployment.launch().await.run;
        assert_eq!(run.status, RunStatus::Completed, "{:?}", run.error);
        assert_eq!(deployment.asked.get(), 2);
        assert_wrote(deployment.written("first.md"), "token=rotate-v1-value");
        assert_wrote(deployment.written("second.md"), "token=rotate-v2-value");
        // Two processes, though the agent is per-run: neither secret-bearing session was pooled.
        assert_eq!(deployment.sessions_opened(&run.id).await, 2);
        let stored = deployment.record(&run.id).await;
        assert!(!stored.contains("rotate-v1-value"), "{stored}");
        assert!(!stored.contains("rotate-v2-value"), "{stored}");
    });
}

#[test]
fn stops_at_the_next_step_when_the_grant_is_revoked_between_steps() {
    with_secrets(
        "stops_at_the_next_step_when_the_grant_is_revoked_between_steps",
        async {
            let deployment = Deployment::new(|asked| if asked == 2 { Err(denial()) } else { Ok(()) });
            let run = deployment.launch().await.run;
            assert_eq!(run.status, RunStatus::Failed);
            assert_wrote(deployment.written("first.md"), "token=rotate-v1-value");
            // The second step's process never started, so nothing read the value for it.
            assert_eq!(deployment.written("second.md"), None);
            assert_eq!(deployment.sessions_opened(&run.id).await, 1);
            let stored = deployment.record(&run.id).await;
            assert!(stored.contains("is not granted to this run"), "{stored}");
            assert!(!stored.contains("rotate-v1-value"), "{stored}");
        },
    );
}

#[test]
fn starts_no_process_when_the_grant_is_denied() {
    with_secrets("starts_no_process_when_the_grant_is_denied", async {
        let deployment = Deployment::new(|_| Err(denial()));
        let run = deployment.launch().await.run;
        assert_eq!(run.status, RunStatus::Failed);
        assert_eq!(deployment.written("first.md"), None);
        assert_eq!(deployment.sessions_opened(&run.id).await, 0);
        let stored = deployment.record(&run.id).await;
        // It failed for the denial, not because the agent could not start.
        assert!(stored.contains("is not granted to this run"), "{stored}");
        assert!(!stored.contains("rotate-v1-value"), "{stored}");
    });
}

#[test]
fn uses_the_secret_the_launch_recorded_not_a_later_change_to_the_runs_vars() {
    with_secrets(
        "uses_the_secret_the_launch_recorded_not_a_later_change_to_the_runs_vars",
        async {
            let deployment = Deployment::new(|_| Ok(()));
            let orchestrator = &deployment.engine.orchestrator;
            let launch = starting("deploy", json!({ "token": "deploy-a" }));
            let run_id = orchestrator.start_run(launch, None).await.unwrap();
            // A working-vars change after admission (what a step may emit) names another secret.
            let vars = VarsSet {
                vars: IndexMap::from_iter([("token".to_owned(), json!("deploy-b"))]),
            };
            let emitted = OrreryEventInput {
                run_id: run_id.clone(),
                payload: OrreryEventPayload::from(vars),
                execution_payload_ref: None,
                journal: None,
            };
            deployment.stores().events.append(emitted).await.unwrap();
            let run = orchestrator.run(&run_id).await.unwrap().run;
            assert_eq!(run.status, RunStatus::Completed, "{:?}", run.error);
            let written = ["first.md", "second.md"].map(|name| deployment.written(name));
            for report in &written {
                assert_wrote(report.clone(), "token=rotate-v1-value");
            }
            assert!(!stringify(&json!(written)).contains("other-secret-value"));
        },
    );
}
