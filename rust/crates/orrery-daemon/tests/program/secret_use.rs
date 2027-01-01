//! The secret use decision across a restart (#336): each start of the daemon decides from the same files,
//! which are the run's durable owner and that owner's credentials now, so a restart neither loses a grant
//! nor keeps a revoked one.
//!
//! From packages/cli/test/local-secret-use-336.test.ts, for the decision as `serve` wires it. What the OS
//! user may do without a credentials file is the command line's alone.

use orrery_admission::launch::{LaunchSelection, Launches as _};
use orrery_auth::EngineSource;
use orrery_auth::bootstrap::{AuthDirectory, open_auth_directory};
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Permission, PresetName};
use orrery_base::{Json, json};
use orrery_daemon::bootstrap::{App, bootstrap};
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::launch::Launch;
use orrery_daemon::models::decide_uses;
use orrery_daemon::store_opening::StoreOpening;
use orrery_guards::secrets::secret_host_binding;
use orrery_js::json::{from_value, parse};
use orrery_model::{LocalHost, RunState, RunStatus};
use orrery_run::orchestrator::{AnswerInput, Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_store::StoreBackend;
use orrery_testkit::{Lines, TempWorkspace, local};
use pretty_assertions::assert_eq;

/// Synthetic: no real credential.
const VALUE: &str = "local-value-that-must-not-be-audited";
const AUDIT: &str = "auth/audit.jsonl";
/// The agent's own file, one line for each start of it with the value.
const OPENED: &str = "opened";

const GATED: &str = r#"
id: gated
name: Gated
start: s
nodes:
  s: { type: start }
  g: { type: gate, question: Go?, options: [go] }
  work: { type: agent, agent: { role: coder }, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: g }, { from: g, to: work }, { from: work, to: e }]
"#;

/// An ACP agent that notes that it was started with `TOKEN` as its value.
const AGENT: &str = r#"
const fs = require("node:fs");
if (process.env.TOKEN === process.argv[1]) fs.appendFileSync(process.argv[2], "token\n");
require("node:readline").createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) return;
  const results = {
    initialize: { protocolVersion: params.protocolVersion, agentCapabilities: {}, agentInfo: { name: "coder", version: "0" } },
    "session/new": { sessionId: "s1" },
    "session/prompt": { stopReason: "end_turn" },
  };
  process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id, result: results[method] ?? {} }) + "\n");
});
"#;

struct Files(TempWorkspace);

impl Files {
    fn new() -> Self {
        let files = TempWorkspace::new();
        files.write("workflows/gated.yaml", GATED);
        files.write("token", VALUE);
        files.write(OPENED, "");
        Files(files)
    }

    fn auth(&self) -> AuthDirectory {
        open_auth_directory(&self.0.join("auth")).unwrap()
    }

    /// One start of the daemon: its own stores, engine and decision over the shared files.
    async fn start(&self) -> App {
        let at = |relative: &str| self.0.join(relative).to_str().unwrap().to_owned();
        let config = json!({
            "workflows": [at("workflows/*.yaml")],
            "templates": [],
            "humanInput": { "mode": "pause" },
            "secrets": { "token": { "host": "local", "provider": "file", "path": at("token") } },
            "agents": [{
                "id": "claude",
                "command": "node",
                "args": ["-e", AGENT, VALUE, at(OPENED)],
                "roles": ["coder"],
                "env": { "TOKEN": { "secret": "token" } },
            }],
        });
        let loaded = LoadedConfig {
            config: parse_config(&config).unwrap(),
            config_dir: self.0.path().to_str().unwrap().to_owned(),
            config_file: None,
        };
        let store = StoreOpening {
            backend: StoreBackend::File,
            read_only: false,
            writer: None,
            registration: None,
            status: None,
        };
        let app = bootstrap(&loaded, &Launch::default(), &store, Lines::new())
            .await
            .unwrap();
        let engine = EngineSource::new(app.orchestrator.clone());
        decide_uses(&app, Some(&self.auth()), engine).unwrap();
        app
    }

    /// Start a run in one daemon and park it at the gate; answer and resume it in the next.
    async fn park_then_resume(&self, owner: Option<&str>) -> RunState {
        let first = self.start().await;
        let selection = LaunchSelection::workflow("gated");
        let launch = first.generations.capture_launch(selection).await.unwrap();
        let run_id = launch.start_run(StartRunOptions::default()).await.unwrap();
        if let Some(owner) = owner {
            let auth = self.auth();
            auth.ownership.record(&run_id, owner).unwrap();
            auth.ownership.flush(&run_id).await.unwrap();
        }
        let parked = first.orchestrator.run(&run_id).await.unwrap();
        assert_eq!(parked.run.status, RunStatus::Paused);
        first.close().await;

        let second = self.start().await;
        let engine = second.orchestrator.clone();
        let asked = engine.pending_inputs(Some(&run_id), None).await.unwrap();
        let answer = AnswerInput {
            request_id: asked[0].id.clone(),
            answer: "go".to_owned(),
            run_id: Some(run_id.clone()),
            ..AnswerInput::default()
        };
        engine.answer(answer).await.unwrap();
        let state = engine.resume(&run_id).await.unwrap();
        second.close().await;
        state
    }

    /// How often an agent had the value.
    fn opened(&self) -> usize {
        self.0.read(OPENED).lines().count()
    }

    fn audited(&self) -> Vec<Json> {
        self.0.read(AUDIT).lines().map(|line| parse(line).unwrap()).collect()
    }
}

#[test]
fn uses_the_owners_current_grant_after_a_restart_and_a_revocation_stops_the_next_one() {
    local(async {
        let files = Files::new();
        let here = secret_host_binding(&LocalHost::new("local".to_owned()).into());
        let grant = json!([{ "secret": "token", "provider": "file", "host": "local", "binding": here }]);
        let mut permissions = PresetName::Client.permissions();
        permissions.push(Permission::SecretsUse);
        let options = IssueOptions {
            principal: "ci-bot".to_owned(),
            permissions: Some(permissions),
            scope: Some(PresetName::Client.scope()),
            secrets: Some(from_value(grant).unwrap()),
            ..IssueOptions::default()
        };
        let issued = files.auth().credentials.issue(options).await.unwrap();
        let granted = files.park_then_resume(Some("ci-bot")).await;
        assert_eq!(granted.run.status, RunStatus::Completed, "{:?}", granted.run.error);
        assert_eq!(files.opened(), 1);

        assert!(files.auth().credentials.revoke(&issued.credential.id).await.unwrap());
        let revoked = files.park_then_resume(Some("ci-bot")).await;
        assert_eq!(revoked.run.status, RunStatus::Failed);
        assert_eq!(files.opened(), 1);

        let outcomes: Vec<Json> = files.audited().iter().map(|line| line["outcome"].clone()).collect();
        assert_eq!(outcomes, ["succeeded", "denied"]);
        assert!(!files.0.read(AUDIT).contains(VALUE));
    });
}

#[test]
fn refuses_a_run_that_nothing_admitted_which_has_no_recorded_owner() {
    local(async {
        let files = Files::new();
        let orphan = files.park_then_resume(None).await;
        assert_eq!(orphan.run.status, RunStatus::Failed);
        assert_eq!(files.opened(), 0);
        assert!(files.0.read(AUDIT).contains("run has no recorded owner"));
    });
}
