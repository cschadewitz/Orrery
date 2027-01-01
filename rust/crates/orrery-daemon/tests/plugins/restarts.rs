//! What a daemon that starts again may do with the runs and generations of the one before: what it was
//! admitted with, and nothing once a part of that is missing or changed. Each start is an [`App`] of its
//! own over the same files, as another process would be. From
//! packages/engine/test/restoration-acceptance/baseline.test.ts, with the leases and authorities of
//! corrected-contract-jev.test.ts, which are the same for a run whose plugin is restored.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_execution::{AdmissionExecutionPolicy, AdmissionExecutionRuntime};
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, TurnResult};
use orrery_daemon::bootstrap::App;
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::MutationActor;
use orrery_model::admission_retry::RetryOptions;
use orrery_model::submission::{DirectAdmissionAuthority, DirectAdmissionCommand, RunAdmissionVerifier};
use orrery_run::orchestrator::{
    Orchestrator as _, OrchestratorControl as _, SessionFactory, SessionOrigin, StartRunOptions,
};
use orrery_store::{ExecutionStore, LeaseRequest};
use orrery_testkit::{FakeSession, assert_includes};

use crate::installation::{
    Installation, admit, answer, capture, events, reason, resume, run, try_answer, with_plugins,
};
use crate::release::{self, SOURCE, with_model};

/// Synthetic: no real credential, and no real input.
const CANARIES: [&str; 2] = ["fixture-credential-canary-396", "fixture-sensitive-input-396"];

const PLAIN: &str = "export default { name: \"plain\", register() {} };\n";
const DECLARES: &str =
    "export default { name: \"declares\", register(api) { api.agents.mapRole(\"builder\", \"worker\"); } };\n";

/// The workflow of a workspace, `old` or `new`: a turn of its agent, and two questions.
fn workflow(era: &str, version: u32) -> String {
    let [question, _] = CANARIES;
    format!(
        "id: tiny
name: {era} workflow
version: '{version}'
inputSchema:
  fields:
    secret: {{ type: string, sensitive: true }}
start: s
nodes:
  s: {{ type: start }}
  effect: {{ type: agent, agent: {{ role: builder }}, prompt: Synthetic deterministic turn, produces: [] }}
  first: {{ type: gate, question: '{question}', options: [go] }}
  second: {{ type: gate, question: Continue again?, options: [go] }}
  done: {{ type: end }}
edges:
  - {{ from: s, to: effect }}
  - {{ from: effect, to: first }}
  - {{ from: first, to: second }}
  - {{ from: second, to: done }}
"
    )
}

/// The workspace as it was when the run was admitted.
fn old_workspace(plugin: Option<&str>) -> Installation {
    let files = Installation::new(plugin.unwrap_or_default(), &workflow("old", 1));
    if plugin.is_none() {
        files.set("plugins", json!([]));
    }
    for root in ["old-workspace", "new-workspace"] {
        std::fs::create_dir(files.files.join(root)).unwrap();
    }
    configure(&files, "old", json!({ "mode": "pause" }));
    files
}

fn configure(files: &Installation, era: &str, human_input: Json) {
    let model = format!("{era}-model");
    let permissions = if era == "old" { "allow" } else { "deny" };
    let worker = json!({
        "id": "worker", "command": "must-never-execute", "defaultModel": model,
        "models": [{ "id": model, "name": "Synthetic model" }], "env": { "TOKEN": CANARIES[0] },
        "permissions": { "default": permissions },
    });
    files.set("agents", json!([worker]));
    files.set("roles", json!({ "builder": "worker" }));
    files.set(
        "workspace",
        json!({ "provider": "local", "root": format!("{era}-workspace") }),
    );
    files.set("humanInput", human_input);
}

/// Everything about the workspace changes: the workflow, the agent, where it works, who answers.
fn change_everything(files: &Installation) {
    files.files.write("flow.yaml", &workflow("new", 2));
    configure(files, "new", json!({ "mode": "auto", "option": "go" }));
}

/// Its turns end at once. The configured command never runs.
#[derive(Default)]
struct Turns {
    ended: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl SessionFactory for Turns {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        let mut session = FakeSession::new("fixture-session", &options.agent.id);
        session.cwd.clone_from(&options.cwd);
        let ended = self.ended.clone();
        session.on_prompt = Some(Box::new(move |_, _| {
            ended.set(ended.get() + 1);
            Box::pin(async { Ok(TurnResult::new(StopReason::EndTurn, 1)) })
        }));
        Ok(Rc::new(session))
    }
}

/// A daemon over the workspace as it is now, and the turns that its agents end.
async fn start(files: &Installation) -> (App, Rc<Cell<usize>>) {
    let app = files.boot().await;
    let turns = Turns::default();
    let ended = turns.ended.clone();
    app.orchestrator.session_factory.set(Rc::new(turns));
    (app, ended)
}

fn secret_input() -> StartRunOptions {
    StartRunOptions {
        vars: json!({ "secret": CANARIES[1] }).as_object().cloned(),
        ..StartRunOptions::default()
    }
}

/// A run that waits at its first question.
async fn park(app: &App) -> String {
    let launch = capture(app, "tiny").await;
    let id = launch.start_run(secret_input()).await.unwrap();
    assert_eq!(run(app, &id).await, "paused");
    id
}

async fn pending(app: &App, id: &str) -> usize {
    app.orchestrator.pending_inputs(Some(id), None).await.unwrap().len()
}

const PROTECTED: [&str; 2] = [".orrery/private-execution", ".orrery/private-workflows"];

/// Each file under the store's two protected directories.
fn protected(files: &Installation) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    for directory in PROTECTED {
        for entry in std::fs::read_dir(files.files.join(directory)).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{directory}/{}", entry.file_name().to_string_lossy());
            found.insert(name, std::fs::read(entry.path()).unwrap());
        }
    }
    found
}

/// Whatever was added since, nothing that was there changed.
fn assert_preserved(files: &Installation, before: &BTreeMap<String, Vec<u8>>) {
    let after = protected(files);
    for (name, bytes) in before {
        assert_eq!(after.get(name), Some(bytes), "{name}");
    }
}

fn assert_without_canaries(what: &str, text: &str) {
    for canary in CANARIES {
        assert!(!text.contains(canary), "{what} says {canary}: {text}");
    }
}

/// Neither the run's public state and log nor the daemon's own log says a secret.
async fn assert_no_leaks(files: &Installation, app: &App, id: &str) {
    let state = app.orchestrator.get_state(id).await.unwrap();
    assert_without_canaries("the state", &stringify(&to_value(&state)));
    assert_without_canaries("the events", &stringify(&json!(events(app, id).await)));
    for line in files.lines.all() {
        let fields = stringify(&json!(line.fields));
        assert_without_canaries("the log", &format!("{} {fields}", line.message));
    }
}

/// A refusal with this code that says nothing private.
fn assert_refused<T>(refused: Result<T>, code: &str) {
    let error = refused.as_ref().err().expect("a refusal");
    let said = stringify(&json!([error.message(), error.details()]));
    assert_without_canaries("the refusal", &said);
    assert_eq!(reason(refused).0, code, "{said}");
}

#[test]
fn restores_what_a_run_was_admitted_with_while_new_runs_use_the_workspace_of_now() {
    with_plugins(&[], async || {
        for plugin in [None, Some(PLAIN), Some(DECLARES)] {
            let files = old_workspace(plugin);
            let (first, turns) = start(&files).await;
            let parked = park(&first).await;
            let generation = first.generations.current().snapshot.id.clone();
            assert_eq!((pending(&first, &parked).await, turns.get()), (1, 1));
            assert_no_leaks(&files, &first, &parked).await;
            first.close().await;

            // Both directories have a key of their own, and neither says a secret.
            let original = protected(&files);
            let keys = original.keys().filter(|name| name.ends_with("/.execution-key"));
            assert_eq!(keys.count(), 2);
            for (name, bytes) in &original {
                assert_without_canaries(name, &String::from_utf8_lossy(bytes));
            }

            change_everything(&files);
            let (second, turns) = start(&files).await;
            let historical = second.generations.restore(&generation).await.unwrap();
            let worker = from_value(json!("worker")).unwrap();
            let model = |agents: &orrery_run::model::AgentRegistry| {
                agents.resolve(&worker).unwrap().agent.default_model.clone().unwrap()
            };
            assert_eq!(model(&historical.agents), "old-model");
            assert_eq!(model(&second.generations.current().agents), "new-model");
            let snapshot = to_value(&*historical.snapshot);
            assert_eq!(snapshot["config"]["workspace"]["root"], json!("old-workspace"));
            let restored = historical.workflows.get("tiny").unwrap();
            assert_eq!((&*restored.name, &*restored.version), ("old workflow", "1"));
            assert_eq!(turns.get(), 0);
            assert_eq!(
                second.orchestrator.list_runs().await.unwrap(),
                *std::slice::from_ref(&parked)
            );
            assert_preserved(&files, &original);

            let launch = capture(&second, "tiny").await;
            assert_ne!(launch.generation_id(), generation);
            let fresh = launch.start_run(secret_input()).await.unwrap();
            let state = to_value(&second.orchestrator.get_state(&fresh).await.unwrap().run);
            assert_eq!(
                (&state["status"], &state["workflowVersion"]),
                (&json!("created"), &json!("2"))
            );
            assert!(
                state["workspace"]["cwd"].as_str().unwrap().ends_with("new-workspace"),
                "{state}"
            );
            assert_no_leaks(&files, &second, &fresh).await;
            second.close().await;
        }
    });
}

#[test]
fn a_restart_brings_no_answer_and_no_consent() {
    with_plugins(&[], async || {
        let files = old_workspace(None);
        let (first, _) = start(&files).await;
        let id = park(&first).await;
        let before = events(&first, &id).await.len();
        first.close().await;

        // The workspace answers by itself now, but not for a run that was admitted when a person did.
        change_everything(&files);
        let (second, turns) = start(&files).await;
        assert_eq!(
            second.orchestrator.get_state(&id).await.unwrap().run.status.to_string(),
            "paused"
        );
        assert_eq!(
            (pending(&second, &id).await, events(&second, &id).await.len()),
            (1, before)
        );

        answer(&second, &id, "go").await;
        assert_eq!(resume(&second, &id).await, "paused");
        assert_eq!((pending(&second, &id).await, turns.get()), (1, 0));
        let events = events(&second, &id).await;
        let of_type = |kind: &str| {
            let of_type = events.iter().filter(|event| event["type"] == json!(kind));
            of_type.collect::<Vec<_>>()
        };
        assert_eq!(of_type("human.answered").len(), 1);
        // The turn that had ended is not taken again only because the daemon was.
        let scheduled = of_type("step.scheduled").into_iter();
        let effect: Vec<_> = scheduled
            .filter(|event| event["payload"]["nodeId"] == json!("effect"))
            .collect();
        assert_eq!(effect.len(), 1);
        assert!(!files.files.join("orrery.permissions.json").exists());
        assert_no_leaks(&files, &second, &id).await;
        second.close().await;
    });
}

#[test]
fn refuses_a_run_of_which_a_protected_part_is_missing_or_changed() {
    let envelope = |change: fn(&mut Json)| {
        move |file: &std::path::Path| {
            let mut envelope = parse(&std::fs::read_to_string(file).unwrap()).unwrap();
            change(&mut envelope);
            std::fs::write(file, stringify(&envelope)).unwrap();
        }
    };
    with_plugins(&[], async || {
        for (fault, code) in [
            ("missing-generation", "RUN_STATE"),
            ("malformed-envelope", "RUN_STATE"),
            ("future-envelope", "RUN_STATE"),
            ("corrupt-ciphertext", "RUN_STATE"),
            ("missing-generation-key", "RUN_STATE"),
            ("missing-workflow-key", "RUN_STATE"),
            ("missing-inputs", "RUN_STATE"),
            ("missing-workflow", "WORKFLOW_VERSION_NOT_FOUND"),
        ] {
            let files = old_workspace(None);
            let (first, _) = start(&files).await;
            let id = park(&first).await;
            let generation = first.generations.current().snapshot.id.clone();
            first.close().await;

            let [execution, workflows] = PROTECTED.map(|directory| files.files.join(directory));
            let record = execution.join(format!("{generation}.generation.json"));
            let gone = |file: std::path::PathBuf| std::fs::remove_file(file).unwrap();
            match fault {
                "missing-generation" => gone(record),
                "malformed-envelope" => std::fs::write(record, "{invalid").unwrap(),
                "future-envelope" => envelope(|envelope| envelope["version"] = json!(2))(&record),
                "corrupt-ciphertext" => envelope(|envelope| envelope["ciphertext"] = json!("AA=="))(&record),
                "missing-generation-key" => gone(execution.join(".execution-key")),
                "missing-workflow-key" => gone(workflows.join(".execution-key")),
                "missing-inputs" => gone(execution.join(format!("{id}.inputs.json"))),
                _ => {
                    for entry in std::fs::read_dir(&workflows).unwrap() {
                        let file = entry.unwrap().path();
                        if file.extension().is_some_and(|extension| extension == "json") {
                            gone(file);
                        }
                    }
                }
            }
            // A daemon may refuse to start at all: it uses the same keys for its own generation.
            let refused = match files.try_boot().await {
                Err(error) => Err(error),
                Ok(app) => {
                    app.orchestrator.session_factory.set(Rc::new(Turns::default()));
                    let refused = if matches!(fault, "missing-inputs" | "missing-workflow") {
                        app.orchestrator.resume(&id).await.map(drop)
                    } else {
                        app.generations.restore(&generation).await.map(drop)
                    };
                    app.close().await;
                    refused
                }
            };
            println!("{fault}");
            assert_refused(refused, code);
        }
    });
}

/// `change` made to the generation of `app`, as whoever holds its key could make it. The id of the copy.
async fn put_changed(app: &App, change: impl FnOnce(&mut Json)) -> String {
    let mut snapshot = to_value(&*app.generations.current().snapshot);
    snapshot["id"] = json!("changed");
    change(&mut snapshot);
    let store = &app.orchestrator.stores().execution;
    store.put_generation("changed", snapshot).await.unwrap();
    "changed".to_owned()
}

#[test]
fn refuses_a_generation_whose_parts_do_not_belong_together() {
    with_plugins(&[], async || {
        for fault in ["id", "workflow", "missing-definition", "duplicate-definition"] {
            let files = old_workspace(None);
            let (first, _) = start(&files).await;
            park(&first).await;
            let original = protected(&files);
            let changed = put_changed(&first, |snapshot| match fault {
                "id" => snapshot["id"] = json!("another"),
                "workflow" => snapshot["workflows"][0]["revision"] = json!("changed"),
                "missing-definition" => snapshot["workflowDefinitions"] = json!([]),
                _ => {
                    for list in ["workflows", "workflowDefinitions"] {
                        let list = snapshot[list].as_array_mut().unwrap();
                        list.push(list[0].clone());
                    }
                }
            });
            let changed = changed.await;
            first.close().await;
            let (second, _) = start(&files).await;
            println!("{fault}");
            assert_refused(second.generations.restore(&changed).await, "RUN_STATE");
            assert_preserved(&files, &original);
            second.close().await;
        }
    });
}

/// A generation of a release that recorded no definitions and no runtime names its workflows only by
/// their versions. With a plugin nothing says that it is the plugin of then.
#[test]
fn restores_an_older_generation_by_its_workflow_versions_unless_it_had_a_plugin() {
    with_plugins(&[], async || {
        for plugin in [None, Some(PLAIN)] {
            let files = old_workspace(plugin);
            let (first, _) = start(&files).await;
            park(&first).await;
            let original = protected(&files);
            let older = put_changed(&first, |snapshot| {
                for field in [
                    "workflowDefinitions",
                    "runtimeBinding",
                    "runtimeFingerprint",
                    "runtimeHosts",
                    "effectiveAgents",
                    "effectiveRoles",
                ] {
                    snapshot.as_object_mut().unwrap().remove(field);
                }
            });
            let older = older.await;
            first.close().await;
            let (second, _) = start(&files).await;
            let restored = second.generations.restore(&older).await;
            if plugin.is_none() {
                let restored = restored.unwrap();
                assert_eq!(restored.workflows.get("tiny").unwrap().version, "1");
            } else {
                assert_refused(restored, "RUN_STATE");
            }
            assert_preserved(&files, &original);
            second.close().await;
        }
    });
}

/// Who admits a run in these tests, and who may run it.
struct Owner {
    workspace: &'static str,
    actor: MutationActor,
    revoked: bool,
    store: Rc<dyn ExecutionStore>,
}

impl Owner {
    fn new(app: &App, mode: &str) -> Rc<Self> {
        let principal = if mode == "principal-mismatch" {
            "another-owner"
        } else {
            "fixture-owner"
        };
        Rc::new(Owner {
            workspace: if mode == "workspace-mismatch" {
                "another-workspace"
            } else {
                "fixture-workspace"
            },
            actor: MutationActor::new(principal.to_owned()),
            revoked: mode == "revoked",
            store: app.orchestrator.stores().execution.clone(),
        })
    }

    fn check(&self) -> Result<()> {
        match self.revoked {
            false => Ok(()),
            true => Err(OrreryError::new(ErrorCode::RunState, "Synthetic authority revoked")),
        }
    }
}

#[async_trait(?Send)]
impl DirectAdmissionAuthority for Owner {
    fn workspace_id(&self) -> &str {
        self.workspace
    }
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, _: &DirectAdmissionCommand) -> Result<()> {
        self.check()
    }
    async fn on_run_admitted(&self, run_id: &str) -> Result<()> {
        let owner = json!({ "principalId": self.actor.principal_id });
        self.store
            .put_generation(&format!("fixture-owner:{run_id}"), owner)
            .await
    }
    fn verifier(&self) -> Option<&dyn RunAdmissionVerifier> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RunAdmissionVerifier for Owner {
    async fn verify_run_admitted(&self, run_id: &str) -> Result<()> {
        let owner = self.store.get_generation(&format!("fixture-owner:{run_id}")).await?;
        match owner.is_some_and(|owner| owner["principalId"] == json!(self.actor.principal_id)) {
            true => Ok(()),
            false => Err(OrreryError::new(ErrorCode::RunState, "Synthetic owner mismatch")),
        }
    }
}

/// Runs what its owner admitted: `bindLocalAdmissionExecution` of the command line.
struct OwnRuns(Rc<Owner>);

#[async_trait(?Send)]
impl AdmissionExecutionRuntime for OwnRuns {
    async fn authorize(&self, policy: &AdmissionExecutionPolicy) -> Result<()> {
        let (owner, bound) = (&self.0, &policy.binding);
        if bound.workspace_id != owner.workspace || bound.actor.principal_id != owner.actor.principal_id {
            let message = "the original local admission authority is unavailable";
            return Err(OrreryError::new(ErrorCode::RunState, message));
        }
        owner.check()?;
        owner.verify_run_admitted(&bound.run_id).await
    }
}

/// `admitRun` under the one key of these tests, and the run it says.
async fn admit_as(app: &App, owner: Rc<Owner>) -> String {
    app.orchestrator
        .admission_execution
        .set(Some(Rc::new(OwnRuns(owner.clone()))));
    let command = json!({ "workflowId": "tiny", "vars": { "secret": CANARIES[1] } });
    let command: DirectAdmissionCommand = from_value(command).unwrap();
    let admitted = app
        .direct_admissions
        .admit_run(&command, RetryOptions::keyed("fixture-intent-396"), owner);
    let admitted = to_value(&admitted.await.unwrap());
    assert_includes(
        &admitted,
        json!({ "state": "resolved", "result": { "state": "accepted" } }),
    );
    admitted["result"]["runId"].as_str().unwrap().to_owned()
}

/// Only who admitted a run may run it, whatever was restored for it.
#[test]
fn runs_an_admitted_run_only_under_the_authority_that_it_was_admitted_with() {
    with_plugins(&[], async || {
        for restored in [false, true] {
            let files = if restored {
                // Its workflow has a sensitive input too, so that the same command admits it.
                let files = release::installation(SOURCE);
                let flow = files.files.read("flow.yaml");
                let fields = "inputSchema: { fields: { secret: { type: string, sensitive: true } } }\nstart:";
                files.files.write("flow.yaml", &flow.replace("start:", fields));
                files
            } else {
                old_workspace(None)
            };
            with_model(&files, "old");
            let (first, _) = start(&files).await;
            let id = admit_as(&first, Owner::new(&first, "owner")).await;
            let recorded = events(&first, &id).await;
            first.close().await;
            with_model(&files, "new");
            for mode in ["revoked", "principal-mismatch", "workspace-mismatch", "missing"] {
                let (second, turns) = start(&files).await;
                let owner = Owner::new(&second, mode);
                let runtime = (mode != "missing").then(|| Rc::new(OwnRuns(owner)) as Rc<dyn AdmissionExecutionRuntime>);
                second.orchestrator.admission_execution.set(runtime);
                println!("{mode}, restored: {restored}");
                assert_refused(second.orchestrator.run(&id).await, "RUN_STATE");
                assert_eq!((events(&second, &id).await, turns.get()), (recorded.clone(), 0));
                second.close().await;
            }
        }
    });
}

/// The daemon ends after it admitted the run, and before it said so.
#[test]
fn admits_one_run_for_an_answer_that_was_lost() {
    with_plugins(&[], async || {
        let files = old_workspace(None);
        let (first, _) = start(&files).await;
        let id = admit_as(&first, Owner::new(&first, "owner")).await;
        first.close().await;

        change_everything(&files);
        let (second, turns) = start(&files).await;
        let owner = Owner::new(&second, "owner");
        assert_eq!(admit_as(&second, owner).await, id);
        assert_eq!(
            second.orchestrator.list_runs().await.unwrap(),
            *std::slice::from_ref(&id)
        );
        assert_eq!(
            second.orchestrator.get_state(&id).await.unwrap().run.status.to_string(),
            "created"
        );
        assert_eq!(turns.get(), 0);
        assert_eq!(run(&second, &id).await, "paused");
        assert_eq!(turns.get(), 1);
        assert_no_leaks(&files, &second, &id).await;
        second.close().await;
    });
}

/// Also when all that the run needs could be restored.
#[test]
fn leaves_a_run_to_the_process_that_holds_it() {
    with_plugins(&[], async || {
        for files in [old_workspace(None), release::installation(SOURCE)] {
            let (first, _) = start(&files).await;
            let id = admit(&first, "tiny").await;
            assert_eq!(run(&first, &id).await, "paused");
            let lease = LeaseRequest {
                resource: format!("run:{id}"),
                holder: "fixture-live-lease".to_owned(),
                ttl_ms: Some(60_000),
                note: None,
            };
            first.orchestrator.stores().leases.acquire(lease).await.unwrap();
            let recorded = events(&first, &id).await;
            let (second, turns) = start(&files).await;
            assert_refused(try_answer(&second, &id, "go").await, "RUN_LEASED");
            assert_refused(second.orchestrator.resume(&id).await, "RUN_LEASED");
            assert_eq!((events(&second, &id).await, turns.get()), (recorded, 0));
            first.close().await;
            second.close().await;
        }
    });
}
