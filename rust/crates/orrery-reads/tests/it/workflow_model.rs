//! `workflows.list` and `workflows.get` over the workflows that ship and a real orchestrator, from
//! packages/daemon/test/workflow-methods.test.ts. The view of each workflow is compared with the TypeScript's
//! in orrery-config, and the whole of `runs.get` in `read_model`; what is left is which definition an id and a
//! version name, and which edge a run took.

use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, FakeClock, Json, OrreryError, Result};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{load_workflows, parse_workflow};
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json;
use orrery_model::{DryRun, OrreryEvent, OrreryEventInput, RunCreated, WorkflowDefinition, Workspace};
use orrery_protocol::generated::workflows::{WORKFLOWS_GET_RESULT_SCHEMA, WORKFLOWS_LIST_RESULT_SCHEMA};
use orrery_protocol::{WorkflowView, WorkflowsGetParams, WorkflowsGetResult, WorkflowsListResult};
use orrery_reads::ReadModel;
use orrery_run::model::{AgentRegistry, EventDraft};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_store::memory_stores;
use orrery_testkit::local;
use orrery_vectors::{Answer, load};
use pretty_assertions::assert_eq;
use serde::Deserialize;
use serde_json::json;

struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("this test opens no agent"))
    }
}

pub fn yaml(text: &str) -> WorkflowDefinition {
    parse_workflow(text, "w.yaml").unwrap()
}

/// The workflow that the runs below say they were started against, at `version`.
fn sdlc(version: &str) -> WorkflowDefinition {
    yaml(&format!(
        r#"
id: sdlc
name: SSO delivery loop
version: "{version}"
start: start
nodes:
  start: {{ type: start }}
  build: {{ type: agent, agent: {{ role: builder }}, template: sdlc/build }}
  fanout: {{ type: parallel, branches: {{ "auth-ui": {{ workflow: sdlc-item }} }} }}
  done: {{ type: end }}
edges:
  - {{ from: start, to: build }}
  - {{ from: build, to: fanout }}
  - {{ from: fanout, to: done }}
"#
    ))
}

pub struct Daemon {
    pub orchestrator: Rc<Orchestrator>,
    reads: ReadModel,
    clock: FakeClock,
}

impl Daemon {
    /// The workflows that ship, as `serve` loads them, and these. Nothing has run.
    pub fn with(more: impl IntoIterator<Item = WorkflowDefinition>) -> Self {
        let clock = FakeClock::new();
        let shared: Rc<dyn Clock> = Rc::new(clock.clone());
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut workflows = load_workflows(&["workflows/*.yaml".to_owned()], root.to_str().unwrap()).unwrap();
        for def in more {
            workflows.register(def);
        }
        let mut options = OrchestratorOptions::new(
            memory_stores(Some(shared.clone())),
            Rc::new(AgentRegistry::new(shared.clone())),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        );
        options.clock = Some(shared.clone());
        let orchestrator = Orchestrator::new(options);
        Daemon {
            reads: ReadModel::new(orchestrator.clone(), Some(shared)),
            orchestrator,
            clock,
        }
    }

    /// With `sdlc` at version 2. Runs of it were started against versions 1 and 2, and one of `nightly`, which
    /// has no file here.
    async fn new() -> Self {
        let daemon = Self::with([sdlc("2")]);
        for (run_id, id, version) in [
            ("run_a", "sdlc", "2"),
            ("run_b", "sdlc", "1"),
            ("run_c", "nightly", "1"),
        ] {
            daemon.started(run_id, id, version, None).await;
        }
        daemon
    }

    async fn started(&self, run_id: &str, workflow_id: &str, version: &str, dry_run: Option<DryRun>) {
        let workspace = Workspace::new("local".to_owned(), "/work".to_owned());
        let mut created = RunCreated::new(workflow_id.to_owned(), version.to_owned(), workspace, IndexMap::new());
        created.dry_run = dry_run;
        let event = EventDraft::from(created).for_run(run_id);
        self.orchestrator.stores().events.append(event).await.unwrap();
    }

    pub async fn store(&self, def: &WorkflowDefinition) {
        self.orchestrator.stores().workflows.put(def).await.unwrap();
    }

    fn list(&self) -> WorkflowsListResult {
        let result = self.reads.workflows_list();
        let sent = json::to_value(&result);
        assert_eq!(
            WORKFLOWS_LIST_RESULT_SCHEMA.read::<WorkflowsListResult>(&sent).unwrap(),
            result
        );
        result
    }

    async fn get(&self, id: &str, version: Option<&str>) -> Result<WorkflowView> {
        let params = WorkflowsGetParams {
            version: version.map(str::to_owned),
            ..WorkflowsGetParams::new(id.to_owned())
        };
        let result = self.reads.workflows_get(&params).await?;
        let sent = json::to_value(&result);
        assert_eq!(
            WORKFLOWS_GET_RESULT_SCHEMA.read::<WorkflowsGetResult>(&sent).unwrap(),
            result
        );
        assert_eq!(result.as_of, self.clock.iso_now());
        Ok(result.workflow)
    }
}

fn node_ids(view: &WorkflowView) -> Vec<&str> {
    view.nodes.iter().map(|node| &*node.id).collect()
}

fn versions(view: &WorkflowView) -> Vec<&str> {
    view.versions.iter().flatten().map(|version| &**version).collect()
}

#[test]
fn lists_the_workflows_that_ship_by_id() {
    local(async {
        let daemon = Daemon::new().await;
        let listed = daemon.list();
        assert_eq!(listed.as_of, daemon.clock.iso_now());
        let ids: Vec<&str> = listed.workflows.iter().map(|its| &*its.id).collect();
        assert_eq!(
            ids,
            [
                "address-feedback",
                "ai-sdlc",
                "memory-consolidate",
                "plan-resume",
                "program",
                "sdlc"
            ]
        );
        // Nothing says where a workflow came from: a daemon keeps no path, and says so by leaving it out.
        let shown = json::to_value(&listed.workflows[0]);
        let mut keys: Vec<&String> = shown.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "description",
                "edgeCount",
                "id",
                "name",
                "nodeCount",
                "start",
                "version"
            ]
        );
    });
}

#[test]
fn a_nested_graph_is_found_by_its_own_id() {
    local(async {
        let daemon = Daemon::new().await;
        let program = daemon.get("program", None).await.unwrap();
        let decide = program.nodes.iter().find(|node| node.id == "decide").unwrap();
        let nested = &decide.nested.as_ref().unwrap()[0];
        assert_eq!(nested.id, "program::decide");
        assert_eq!(nested.versions, None);
        // The id the engine runs it under: a viewer that folded the node opens it with one call.
        let fetched = daemon.get("program::decide", None).await.unwrap();
        assert_eq!(node_ids(&fetched), ["start", "matrix", "resolve", "done"]);
        assert_eq!((&fetched.nodes, &fetched.edges), (&nested.nodes, &nested.edges));
        // It is stamped with its parent's version, and a run of it is recorded under its own id.
        assert_eq!(fetched.version, "2");
        assert_eq!(versions(&fetched), ["2"]);
        daemon.started("run_d", "program::decide", "1", None).await;
        let fetched = daemon.get("program::decide", None).await.unwrap();
        assert_eq!(versions(&fetched), ["1", "2"]);
        assert_eq!(versions(&daemon.get("program", None).await.unwrap()), ["2"]);
        let at_version = daemon.get("program::decide", Some("2")).await.unwrap();
        assert_eq!(at_version.nodes, fetched.nodes);
    });
}

#[test]
fn the_versions_are_those_on_disk_in_the_store_and_of_the_runs() {
    local(async {
        let daemon = Daemon::new().await;
        // The store kept no definition of version 1, only the run's record that it was there.
        let current = daemon.get("sdlc", None).await.unwrap();
        assert_eq!(versions(&current), ["1", "2"]);
        assert_eq!(current.pinned, Some(false));
        assert_eq!(daemon.get("sdlc", Some("2")).await.unwrap(), current);
        let gone = daemon.get("sdlc", Some("1")).await.unwrap_err();
        assert!(gone.is(ErrorCode::WorkflowVersionNotFound));
        assert_eq!(
            gone.message(),
            "workflow 'sdlc' version 1 is neither stored nor on disk; available: 2"
        );
        // A dry run names a draft that was never one to launch, and is not listed.
        let dry = DryRun::new("revision".to_owned(), "fixtures".to_owned(), "capabilities".to_owned());
        daemon.started("run_dry", "sdlc", "draft", Some(dry)).await;
        assert_eq!(versions(&daemon.get("sdlc", None).await.unwrap()), ["1", "2"]);
    });
}

#[test]
fn an_older_version_in_the_store_is_shown_as_pinned() {
    local(async {
        let daemon = Daemon::new().await;
        let mut old = sdlc("1");
        old.nodes.shift_remove("fanout");
        old.edges =
            json::from_value(json!([{ "from": "start", "to": "build" }, { "from": "build", "to": "done" }])).unwrap();
        daemon.store(&old).await;
        let shown = daemon.get("sdlc", Some("1")).await.unwrap();
        assert_eq!((&*shown.version, shown.pinned), ("1", Some(true)));
        assert_eq!(node_ids(&shown), ["start", "build", "done"]);
        assert_eq!(versions(&shown), ["1", "2"]);
        // What is asked for without a version is still the file.
        let current = daemon.get("sdlc", None).await.unwrap();
        assert_eq!((&*current.version, current.pinned), ("2", Some(false)));
    });
}

#[test]
fn a_definition_only_the_store_has_is_not_pinned() {
    local(async {
        let daemon = Daemon::new().await;
        let nightly = yaml(
            r#"
id: nightly
name: nightly
version: "1"
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges: [{ from: s, to: e }]
"#,
        );
        assert!(
            daemon
                .get("nightly", Some("1"))
                .await
                .unwrap_err()
                .is(ErrorCode::WorkflowVersionNotFound)
        );
        daemon.store(&nightly).await;
        let shown = daemon.get("nightly", Some("1")).await.unwrap();
        assert_eq!((&*shown.version, shown.pinned), ("1", Some(false)));
        // Without a version it is the file that is asked for, and there is none.
        assert!(
            daemon
                .get("nightly", None)
                .await
                .unwrap_err()
                .is(ErrorCode::WorkflowNotFound)
        );
    });
}

#[test]
fn an_id_there_is_no_graph_for_is_not_found() {
    local(async {
        let daemon = Daemon::new().await;
        // `plan` is a node of `ai-sdlc`, and has no graph of its own.
        for id in [
            "nope",
            "ai-sdlc::plan",
            "ai-sdlc::nope",
            "nope::decide",
            "program::decide::x",
            "",
        ] {
            let error = daemon.get(id, None).await.unwrap_err();
            assert!(error.is(ErrorCode::WorkflowNotFound), "{id}: {error}");
        }
    });
}

/// The log that the recorded calls are answered from, and the definitions that are not of the ones that ship.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Given {
    as_of: String,
    events: Vec<OrreryEvent>,
    workflow: String,
    stored: IndexMap<String, String>,
}

impl Given {
    /// The daemon over this log, whose store has these definitions too.
    async fn open(&self, stored: &[String]) -> Daemon {
        let daemon = Daemon::with([yaml(&self.workflow)]);
        let until = |at: &str| {
            daemon
                .clock
                .advance(orrery_js::date::parse(at).unwrap() - daemon.clock.now())
        };
        for event in &self.events {
            until(&event.at);
            let input = OrreryEventInput::new(event.run_id.clone(), event.payload.clone());
            let kept = daemon.orchestrator.stores().events.append(input).await.unwrap();
            assert_eq!((&kept.at, kept.seq), (&event.at, event.seq));
        }
        until(&self.as_of);
        for name in stored {
            daemon.store(&yaml(&self.stored[name])).await;
        }
        daemon
    }
}

/// The fields of an answer that the recorder keeps, of those that are there.
fn only(answer: &Json, fields: &[&str]) -> Json {
    let kept = fields
        .iter()
        .filter_map(|name| Some(((*name).to_owned(), answer.get(*name)?.clone())));
    kept.collect()
}

async fn answered(daemon: &Daemon, method: &str, params: &Json) -> Result<Json> {
    Ok(match method {
        "workflows.list" => json::to_value(&daemon.list()),
        "workflows.get" => {
            let (id, version) = (params["id"].as_str().unwrap(), params["version"].as_str());
            let whole = json::to_value(&daemon.get(id, version).await?);
            let mut workflow = only(&whole, &["id", "version", "pinned", "versions", "edges"]);
            let nodes = whole["nodes"].as_array().unwrap().iter();
            workflow["nodes"] = nodes.map(|node| node["id"].clone()).collect();
            json!({ "asOf": daemon.clock.iso_now(), "workflow": workflow })
        }
        "runs.get" => {
            let whole = daemon
                .reads
                .runs_get(&json::from_value(params.clone()).unwrap())
                .await?;
            let whole = json::to_value(&whole);
            let steps = whole["steps"].as_array().unwrap().iter();
            json!({
                "asOf": whole["asOf"],
                "run": only(&whole["run"], &["workflowVersion", "workflowPinned"]),
                "steps": steps.map(|step| only(step, &["id", "startedAt", "finishedAt"])).collect::<Json>(),
                "traversal": whole["traversal"],
            })
        }
        other => panic!("no method {other}"),
    })
}

/// Each before the store has any definition, and after: rust/vectors/config/workflow-methods.rec.mjs.
#[test]
fn an_id_and_a_version_name_the_definition_and_a_run_its_path_as_in_typescript() {
    #[derive(Deserialize)]
    struct Call {
        stored: Vec<String>,
        method: String,
        params: Json,
    }
    let given: Given = load("config/workflow-methods.given").cases()[0].answer.output();
    load("config/workflow-methods.calls").check_values(|case| {
        let Call { stored, method, params } = case.input();
        let told = local(async {
            let daemon = given.open(&stored).await;
            match answered(&daemon, &method, &params).await {
                Ok(result) => json!({ "result": result }),
                Err(error) => json!({ "error": { "code": error.code(), "message": error.message() } }),
            }
        });
        Answer::Output(json::stringify(&told))
    });
}
