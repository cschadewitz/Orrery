//! #330: launch inputs are validated at admission, before anything a run leaves behind (its stored
//! definition, its workspace, `run.created`, an agent or a child), and admission and preflight select
//! the same definition by version and content revision. From
//! packages/engine/test/workflow-inputs.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_core::workflow::workflow_revision;
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::workflow_inputs::validate_workflow_inputs;
use orrery_model::{RunState, RunStatus, WorkflowDefinition, Workspace};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::workspace::{LocalWorkspaceProvider, ProvisionInput, WorkspaceProvider};
use orrery_store::{Stores, WorkflowVersionStore, memory_stores};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::{Engine, starting, workflow};

/// Notes the runs it is asked for a workspace.
struct Counting {
    provider: LocalWorkspaceProvider,
    provisioned: Rc<RefCell<Vec<String>>>,
}

#[async_trait(?Send)]
impl WorkspaceProvider for Counting {
    fn name(&self) -> &'static str {
        "counting"
    }

    async fn provision(&self, input: ProvisionInput) -> Result<Workspace> {
        self.provisioned.borrow_mut().push(input.run_id.clone());
        self.provider.provision(input).await
    }
}

/// Opens no session, and counts how often it was asked to.
struct NoSessions(Rc<Cell<usize>>);

#[async_trait(?Send)]
impl SessionFactory for NoSessions {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.0.set(self.0.get() + 1);
        Err(OrreryError::plain("no agent should be spawned by these tests"))
    }
}

struct Lab {
    engine: Engine,
    provisioned: Rc<RefCell<Vec<String>>>,
    sessions: Rc<Cell<usize>>,
}

impl Lab {
    fn new(stores: &Stores, sources: &[&str]) -> Self {
        let (provisioned, sessions) = (Rc::<RefCell<_>>::default(), Rc::<Cell<_>>::default());
        let engine = Engine::with(sources.iter().map(|source| workflow(source)), |options| {
            options.stores = stores.clone();
            options.workspace_provider = Some(Rc::new(Counting {
                provider: LocalWorkspaceProvider::new("/tmp"),
                provisioned: provisioned.clone(),
            }));
            options.human_input = Some(Rc::new(PausingHumanInput));
            options.session_factory = Rc::new(NoSessions(sessions.clone()));
        });
        Lab {
            engine,
            provisioned,
            sessions,
        }
    }

    async fn start(&self, options: StartRunOptions) -> Result<String> {
        self.engine.orchestrator.start_run(options, None).await
    }

    async fn refused(&self, options: StartRunOptions) -> OrreryError {
        self.start(options).await.expect_err("a refusal")
    }

    async fn select(&self, version: Option<&str>) -> Result<Arc<WorkflowDefinition>> {
        self.engine.orchestrator.select_definition("typed", version, None).await
    }

    async fn state(&self, run_id: &str) -> RunState {
        self.engine.orchestrator.get_state(run_id).await.unwrap()
    }

    /// No agent was started and no workspace made.
    fn assert_untouched(&self) {
        assert!(self.provisioned.borrow().is_empty());
        assert_eq!(self.sessions.get(), 0);
    }
}

/// Everything a refused launch must not have left behind.
async fn assert_nothing_written(stores: &Stores, lab: &Lab) {
    assert!(runs(stores).await.is_empty());
    assert!(stores.workflows.versions("typed").await.unwrap().is_empty());
    lab.assert_untouched();
}

async fn runs(stores: &Stores) -> Vec<String> {
    stores.events.list_runs().await.unwrap()
}

fn typed(version: &str) -> String {
    format!(
        r#"
id: typed
name: typed
version: "{version}"
vars: {{ mode: fast }}
inputSchema:
  fields:
    count: {{ type: integer, required: true, minimum: 1 }}
    level: {{ type: string, enum: [low, high], default: low }}
start: s
nodes:
  s: {{ type: start }}
  e: {{ type: end }}
edges:
  - {{ from: s, to: e }}
"#
    )
}

/// `{ workflowId: "typed", vars }`.
fn launch(vars: Json) -> StartRunOptions {
    starting("typed", vars)
}

/// That, on this version and against this revision.
fn pinned(vars: Json, version: Option<&str>, revision: Option<String>) -> StartRunOptions {
    StartRunOptions {
        workflow_version: version.map(str::to_owned),
        expected_workflow_revision: revision,
        ..launch(vars)
    }
}

/// A store where another process records `theirs` just before each of this process's writes.
struct Racing {
    store: Rc<dyn WorkflowVersionStore>,
    theirs: WorkflowDefinition,
    /// The next read finds nothing.
    blind: Cell<bool>,
}

fn race_to(stores: &Stores, theirs: WorkflowDefinition, blind: bool) -> Stores {
    let racing = Racing {
        store: stores.workflows.clone(),
        theirs,
        blind: Cell::new(blind),
    };
    Stores {
        workflows: Rc::new(racing),
        ..stores.clone()
    }
}

#[async_trait(?Send)]
impl WorkflowVersionStore for Racing {
    async fn get(&self, id: &str, version: &str) -> Result<Option<WorkflowDefinition>> {
        if self.blind.replace(false) {
            return Ok(None);
        }
        self.store.get(id, version).await
    }

    async fn put(&self, definition: &WorkflowDefinition) -> Result<bool> {
        self.store.put(&self.theirs).await?;
        self.store.put(definition).await
    }

    async fn versions(&self, id: &str) -> Result<Vec<String>> {
        self.store.versions(id).await
    }
}

#[test]
fn starts_a_run_on_the_validated_resolved_vars() {
    local(async {
        let lab = Lab::new(&memory_stores(None), &[&typed("1")]);
        let state = lab.engine.start_and_run("typed", json!({ "count": 2 })).await;
        assert_eq!(state.run.status, RunStatus::Completed);
        assert_eq!(
            to_value(&state.run.vars),
            json!({ "count": 2, "level": "low", "mode": "fast" })
        );
    });
}

#[test]
fn refuses_invalid_inputs_before_anything_is_written() {
    local(async {
        let inherited = parse(r#"{"__proto__":{"count":2}}"#).unwrap();
        for (name, vars, path, message) in [
            ("a missing required input", json!({}), "vars.count", "is required"),
            (
                "a required input supplied only through __proto__",
                inherited,
                "vars.count",
                "is required",
            ),
            (
                "a value outside an enum",
                json!({ "count": 1, "level": "mid" }),
                "vars.level",
                "must be one of: low, high",
            ),
            (
                "a numeric string",
                json!({ "count": "2" }),
                "vars.count",
                "expected integer, got string",
            ),
        ] {
            let stores = memory_stores(None);
            let lab = Lab::new(&stores, &[&typed("1")]);
            let refused = lab.refused(launch(vars)).await;
            assert_eq!(*refused.code(), ErrorCode::WorkflowInputInvalid, "{name}");
            let errors = json!([{ "path": path, "message": message }]);
            assert_includes(&refused.details(), json!({ "errors": errors, "warnings": [] }));
            assert_nothing_written(&stores, &lab).await;
        }
    });
}

#[test]
fn refuses_with_the_same_issues_a_preflight_reports() {
    local(async {
        let lab = Lab::new(&memory_stores(None), &[&typed("1")]);
        let vars = json!({ "count": 0, "level": "mid" });
        let selected = lab.select(None).await.unwrap();
        let supplied = vars.as_object().unwrap();
        let preflight = validate_workflow_inputs(&selected.vars, selected.input_schema.as_ref(), supplied).validation;
        let refused = lab.refused(launch(vars)).await;
        assert_eq!(*refused.code(), ErrorCode::WorkflowInputInvalid);
        assert_eq!(
            to_value(&refused.details()),
            json!({ "errors": preflight.errors, "warnings": preflight.warnings })
        );
        assert_eq!(
            refused.message(),
            "workflow 'typed' inputs are invalid: vars.count: must be at least 1; vars.level: must be one of: low, high"
        );
    });
}

#[test]
fn leaves_a_workflow_without_a_declaration_on_the_legacy_merge() {
    local(async {
        let source = "
id: plain
name: plain
vars: { a: 1 }
inputs: { a: documented }
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges:
  - { from: s, to: e }
";
        let lab = Lab::new(&memory_stores(None), &[source]);
        let vars = json!({ "a": "anything", "b": [1] });
        let state = lab.engine.start_and_run("plain", vars.clone()).await;
        assert_eq!(to_value(&state.run.vars), vars);
    });
}

fn parent(vars: &str) -> String {
    format!(
        "
id: parent
name: parent
vars: {vars}
start: s
nodes:
  s: {{ type: start }}
  sub: {{ type: subworkflow, workflow: child }}
  e: {{ type: end }}
edges:
  - {{ from: s, to: sub }}
  - {{ from: sub, to: e }}
"
    )
}

fn child(unknown: &str) -> String {
    format!(
        "
id: child
name: child
inputSchema:
  unknown: {unknown}
  fields:
    count: {{ type: integer, required: true }}
start: s
nodes:
  s: {{ type: start }}
  e: {{ type: end }}
edges:
  - {{ from: s, to: e }}
"
    )
}

#[test]
fn children_are_validated_on_the_vars_they_inherit_passing_undeclared_ones_through() {
    local(async {
        let sources = [parent("{ count: 2, other: x }"), child("allow")];
        let lab = Lab::new(&memory_stores(None), &sources.each_ref().map(String::as_str));
        let state = lab.engine.start_and_run("parent", json!({})).await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        let mut children = state.steps.values().flat_map(|step| &step.child_run_ids);
        let child = lab.state(children.next().expect("a child")).await;
        assert_eq!(to_value(&child.run.vars), json!({ "count": 2, "other": "x" }));
    });
}

/// The error of a parent whose child was refused: the child must not exist.
async fn refused_child(parent: &str, child: &str) -> String {
    let stores = memory_stores(None);
    let lab = Lab::new(&stores, &[parent, child]);
    let state = lab.engine.start_and_run("parent", json!({})).await;
    assert_eq!(state.run.status, RunStatus::Failed);
    assert_eq!(runs(&stores).await, [state.run.id]);
    stringify(&state.run.error)
}

#[test]
fn children_whose_inherited_vars_are_invalid_are_refused_without_creating_them() {
    local(async {
        let error = refused_child(&parent(r#"{ count: "2" }"#), &child("allow")).await;
        assert!(error.contains("WORKFLOW_INPUT_INVALID"), "{error}");
    });
}

#[test]
fn children_make_strict_rejection_an_explicit_opt_in() {
    // Inherited parent vars are unknown to the child.
    local(async {
        let error = refused_child(&parent("{ count: 2, other: x }"), &child("reject")).await;
        assert!(error.contains("vars.other"), "{error}");
    });
}

#[test]
fn guards_a_first_ever_launch_with_its_preflights_version_and_revision() {
    local(async {
        let stores = memory_stores(None);
        let lab = Lab::new(&stores, &[&typed("1")]);
        let selected = lab.select(Some("1")).await.unwrap();
        assert!(stores.workflows.versions("typed").await.unwrap().is_empty());
        let revision = workflow_revision(&selected);
        let options = pinned(json!({ "count": 1 }), Some(&selected.version), Some(revision));
        let run_id = lab.start(options).await.unwrap();
        assert_eq!(lab.state(&run_id).await.run.workflow_version, "1");
        assert_eq!(stores.workflows.versions("typed").await.unwrap(), ["1"]);
    });
}

#[test]
fn refuses_a_stale_revision_as_workflow_invalid_before_anything_is_written() {
    local(async {
        let stores = memory_stores(None);
        let lab = Lab::new(&stores, &[&typed("1")]);
        let stale = pinned(json!({ "count": 1 }), None, Some("sha256:stale".to_owned()));
        let refused = lab.refused(stale).await;
        assert_eq!(*refused.code(), ErrorCode::WorkflowInvalid);
        assert!(
            refused.message().contains("validate them again"),
            "{}",
            refused.message()
        );
        assert_eq!(refused.details(), None);
        assert_nothing_written(&stores, &lab).await;
    });
}

#[test]
fn checks_the_revision_before_the_inputs_so_a_stale_preflight_is_not_reported_as_a_bad_value() {
    local(async {
        let lab = Lab::new(&memory_stores(None), &[&typed("1")]);
        let stale = pinned(json!({}), None, Some("sha256:stale".to_owned()));
        assert_eq!(*lab.refused(stale).await.code(), ErrorCode::WorkflowInvalid);
    });
}

#[test]
fn launches_an_explicit_historical_version_from_the_store_not_the_file() {
    local(async {
        let stores = memory_stores(None);
        let first = Lab::new(&stores, &[&typed("1")]);
        first.start(launch(json!({ "count": 1 }))).await.unwrap();
        // v2 drops `low`: a v1 launch must still accept it.
        let second = typed("2").replace("[low, high], default: low", "[high], default: high");
        assert_ne!(second, typed("2"));
        let lab = Lab::new(&stores, &[&second]);
        let v1 = lab.select(Some("1")).await.unwrap();
        assert_eq!(v1.version, "1");
        let vars = json!({ "count": 1, "level": "low" });
        let options = pinned(vars.clone(), Some("1"), Some(workflow_revision(&v1)));
        let run_id = lab.start(options).await.unwrap();
        assert_eq!(lab.state(&run_id).await.run.workflow_version, "1");
        let refused = lab.refused(launch(vars)).await;
        assert_eq!(*refused.code(), ErrorCode::WorkflowInputInvalid);
    });
}

#[test]
fn refuses_an_unknown_version_rather_than_launching_the_latest() {
    local(async {
        let stores = memory_stores(None);
        let lab = Lab::new(&stores, &[&typed("2")]);
        let refused = lab.refused(pinned(json!({ "count": 1 }), Some("1"), None)).await;
        assert_eq!(*refused.code(), ErrorCode::WorkflowVersionNotFound);
        assert_includes(
            &refused.details(),
            json!({ "id": "typed", "version": "1", "available": ["2"] }),
        );
        assert_nothing_written(&stores, &lab).await;
    });
}

#[test]
fn gives_the_same_content_the_same_revision_whichever_store_copy_it_comes_from() {
    local(async {
        let stores = memory_stores(None);
        let lab = Lab::new(&stores, &[&typed("1")]);
        let live = workflow_revision(&lab.select(None).await.unwrap());
        lab.start(launch(json!({ "count": 1 }))).await.unwrap();
        let kept = stores.workflows.get("typed", "1").await.unwrap().unwrap();
        assert_eq!(workflow_revision(&kept), live);
        // A changed version is a different revision even with the same graph.
        assert_ne!(workflow_revision(&workflow(&typed("2"))), live);
    });
}

/// A same-version edit of `typed("1")`.
fn edited(minimum: u32) -> String {
    let edited = typed("1").replace("minimum: 1", &format!("minimum: {minimum}"));
    assert_ne!(edited, typed("1"));
    edited
}

#[test]
fn a_same_version_edit_is_refused_for_a_new_run_as_workflow_invalid_before_anything_is_written() {
    local(async {
        let stores = memory_stores(None);
        let recorded = Lab::new(&stores, &[&typed("1")]);
        let first_run = recorded.start(launch(json!({ "count": 1 }))).await.unwrap();
        let lab = Lab::new(&stores, &[&edited(5)]);
        let refused = lab.refused(launch(json!({ "count": 5 }))).await;
        assert_eq!(*refused.code(), ErrorCode::WorkflowInvalid);
        assert_includes(&refused.details(), json!({ "id": "typed", "version": "1" }));
        assert_eq!(*lab.select(None).await.unwrap_err().code(), ErrorCode::WorkflowInvalid);
        assert_eq!(runs(&stores).await, [first_run]);
        lab.assert_untouched();
    });
}

#[test]
fn a_same_version_edit_can_still_launch_the_recorded_version_explicitly() {
    local(async {
        let stores = memory_stores(None);
        let recorded = Lab::new(&stores, &[&typed("1")]);
        recorded.start(launch(json!({ "count": 1 }))).await.unwrap();
        let lab = Lab::new(&stores, &[&edited(5)]);
        let run_id = lab.start(pinned(json!({ "count": 1 }), Some("1"), None)).await.unwrap();
        assert_eq!(lab.state(&run_id).await.run.vars["count"], 1);
    });
}

#[test]
fn a_same_version_edit_is_refused_when_another_process_won_the_race_to_record_the_version_first() {
    local(async {
        let stores = memory_stores(None);
        // The selection read sees nothing stored; the other writer lands before our put.
        let racing = race_to(&stores, workflow(&edited(9)), true);
        let lab = Lab::new(&racing, &[&typed("1")]);
        let refused = lab.refused(launch(json!({ "count": 1 }))).await;
        assert_eq!(*refused.code(), ErrorCode::WorkflowInvalid);
        assert!(runs(&stores).await.is_empty());
        lab.assert_untouched();
    });
}

#[test]
fn a_same_version_edit_is_accepted_when_the_racing_writer_recorded_the_same_content() {
    local(async {
        let stores = memory_stores(None);
        let racing = race_to(&stores, workflow(&typed("1")), false);
        let lab = Lab::new(&racing, &[&typed("1")]);
        let run_id = lab.start(launch(json!({ "count": 1 }))).await.unwrap();
        assert!(run_id.starts_with("run"), "{run_id}");
    });
}
