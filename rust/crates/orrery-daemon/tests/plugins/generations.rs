//! What becomes of the runs and generations that a daemon with plugins admitted, when it starts again
//! with the same plugins, with changed ones, or with others. A generation whose plugins put code into it
//! lives as long as the process that admitted it.
//! From packages/cli/test/config-generation-bootstrap.test.ts (the cases with plugins).

use std::rc::Rc;

use orrery_admission::launch::{CapturedLaunch, LaunchSelection, Launches as _, RecordedLaunch};
use orrery_base::{Json, json};
use orrery_daemon::bootstrap::App;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_run::generation::GenerationMaterial;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_testkit::assert_includes;

use crate::installation::{GATED, Installation, TINY, admit, answer, capture, reason, resume, run, with_plugins};

/// The run's workspace, as its state has it.
async fn workspace(app: &App, id: &str) -> Json {
    to_value(&app.orchestrator.get_state(id).await.unwrap().run.workspace)
}

/// Admit a run under a generation that another process, or this one, holds.
async fn start_under(app: &App, generation: Rc<GenerationMaterial>) -> orrery_base::Result<String> {
    let options = StartRunOptions {
        workflow_id: Some("tiny".to_owned()),
        ..StartRunOptions::default()
    };
    app.orchestrator.start_run(options, Some(generation)).await
}

fn assert_run_state<T>(refused: orrery_base::Result<T>) {
    assert_eq!(reason(refused).0, "RUN_STATE");
}

/// The workflows and agents of a request, as `program` names them, with one agent `worker`.
fn with_program(files: &Installation, worker: Json) {
    files.set("agents", json!([worker]));
    files.set("program", json!({ "workflow": "tiny", "itemWorkflow": "tiny" }));
}

fn recorded(launch: &dyn CapturedLaunch) -> RecordedLaunch {
    RecordedLaunch {
        generation_id: launch.generation_id().to_owned(),
        workflow: launch.workflow().clone(),
    }
}

#[test]
fn keeps_a_captured_provider_in_its_process_and_refuses_what_was_not_recorded_after_a_restart() {
    with_plugins(&[], async || {
        let files = Installation::registering(
            r#"api.setWorkspaceProvider({ name: "sandbox", async provision() {
                return { cwd: "/tmp/plugin-sandbox", hostId: "local", provider: "sandbox" };
            } });"#,
            TINY,
        );
        let sandbox = json!({ "cwd": "/tmp/plugin-sandbox", "provider": "sandbox" });
        let first = files.boot().await;
        let launch = capture(&first, "tiny").await;
        let id = launch.start_run(StartRunOptions::default()).await.unwrap();
        assert_includes(&workspace(&first, &id).await, sandbox.clone());

        let second = files.boot().await;
        assert_run_state(start_under(&second, first.generations.current()).await);
        let again = launch.start_run(StartRunOptions::default()).await.unwrap();
        assert_includes(&workspace(&first, &again).await, sandbox);

        files.change_plugin();
        let changed = files.boot().await;
        assert_run_state(start_under(&changed, first.generations.current()).await);
        for app in [first, second, changed] {
            app.close().await;
        }
    });
}

#[test]
fn resumes_a_parked_run_with_an_unchanged_plugin_and_refuses_it_once_that_changed() {
    with_plugins(&[], async || {
        let files = Installation::registering("", GATED);
        files.set("humanInput", json!({ "mode": "pause" }));
        let first = files.boot().await;
        let id = admit(&first, "tiny").await;
        assert_eq!(run(&first, &id).await, "paused");
        first.close().await;

        let second = files.boot().await;
        answer(&second, &id, "go").await;
        assert_eq!(resume(&second, &id).await, "completed");
        let parked = admit(&second, "tiny").await;
        assert_eq!(run(&second, &parked).await, "paused");
        second.close().await;

        files.change_plugin();
        let changed = files.boot().await;
        assert_run_state(changed.orchestrator.resume(&parked).await);
        changed.close().await;
    });
}

#[test]
fn captures_plugin_agents_hosts_and_roles_without_sharing_what_can_be_changed() {
    const WITH_AGENT: &str = "id: tiny
name: Tiny
start: s
nodes:
  s: { type: start }
  agent: { type: agent, agent: { role: plugin-role }, prompt: work }
  done: { type: end }
edges:
  - { from: s, to: agent }
  - { from: agent, to: done }
";
    with_plugins(&[], async || {
        let files = Installation::registering(
            r#"
            const host = Object.create(api.agents.host("local"));
            Object.defineProperty(host, "id", { value: "plugin-host" });
            api.agents.addHost(host);
            api.agents.addAgent({
              ...api.agents.resolve("worker").agent,
              id: "plugin-agent", hostId: "plugin-host", env: { TOKEN: "plugin-secret" },
            });
            api.agents.mapRole("plugin-role", "plugin-agent");
            "#,
            WITH_AGENT,
        );
        files.set("agents", json!([{ "id": "worker", "command": "unused" }]));
        let role = from_value(json!({ "role": "plugin-role" })).unwrap();
        let first = files.boot().await;
        let generation = first.generations.current();
        let resolved = generation.agents.resolve(&role).unwrap();
        assert_eq!(
            (&*resolved.agent.id, resolved.host.id()),
            ("plugin-agent", "plugin-host")
        );
        let change = |app: &App| {
            app.orchestrator
                .agents
                .map_role("plugin-role".to_owned(), "missing".to_owned())
                .map(drop)
                .unwrap();
        };
        change(&first);
        let restored = first.generations.restore(&generation.snapshot.id).await.unwrap();
        assert_eq!(restored.agents.resolve(&role).unwrap().agent.id, "plugin-agent");
        let id = admit(&first, "tiny").await;
        let state = to_value(&first.orchestrator.get_state(&id).await.unwrap().run);
        assert_eq!(
            state["provenance"]["selections"][0]["agent"],
            json!({ "value": "plugin-agent", "source": "plugin.roles" })
        );

        let second = files.boot().await;
        change(&second);
        assert_run_state(second.generations.restore(&generation.snapshot.id).await);
        files.change_plugin();
        let changed = files.boot().await;
        assert_run_state(changed.generations.restore(&generation.snapshot.id).await);
        for app in [first, second, changed] {
            app.close().await;
        }
    });
}

/// Before anything is provisioned.
#[test]
fn refuses_a_provider_that_would_be_made_again_from_another_configuration() {
    with_plugins(&[], async || {
        let files = Installation::registering(
            r#"const cwd = api.agents.resolve("worker").agent.env.PLUGIN_ROOT;
            api.setWorkspaceProvider({
              name: "sandbox", async provision() { return { hostId: "local", cwd, provider: "sandbox" }; },
            });"#,
            TINY,
        );
        let worker = |root: &str| json!({ "id": "worker", "command": "unused", "env": { "PLUGIN_ROOT": root } });
        with_program(&files, worker("old-sandbox"));
        let first = files.boot().await;
        let selection = LaunchSelection::request();
        let launch = first.generations.capture_launch(selection).await.unwrap();
        with_program(&files, worker("new-sandbox"));
        let second = files.boot().await;
        assert_run_state(second.generations.restore_launch(recorded(&*launch), "original").await);
        assert!(second.orchestrator.list_runs().await.unwrap().is_empty());
        let status = second.generations.status(Some(&files.config.borrow()), "");
        assert!(!stringify(&to_value(&status)).contains("old-sandbox"));
        first.close().await;
        second.close().await;
    });
}

/// Nothing such a plugin adds is code, so its generations outlive the process, with the agents they were
/// admitted with.
#[test]
fn restores_plugins_that_only_declare_whatever_else_changed() {
    with_plugins(&[], async || {
        for body in ["", r#"api.agents.mapRole("worker-role", "worker");"#] {
            let files = Installation::registering(body, TINY);
            let worker = |model: &str| json!({ "id": "worker", "command": "unused", "defaultModel": model });
            with_program(&files, worker("old"));
            let first = files.boot().await;
            let selection = LaunchSelection::request();
            let launch = first.generations.capture_launch(selection).await.unwrap();
            with_program(&files, worker("new"));
            let second = files.boot().await;
            let restored = second.generations.restore_launch(recorded(&*launch), "original");
            let restored = restored.await.unwrap();
            let request = json!({
                "id": "original", "title": "original", "body": "",
                "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
            });
            let request = orrery_model::REQUEST_SCHEMA.read(&request).unwrap();
            second.orchestrator.stores().requests.put(request).await.unwrap();
            let id = restored.start_run(StartRunOptions::default()).await.unwrap();
            assert_eq!(run(&second, &id).await, "completed", "{body}");
            let historical = second.generations.restore(launch.generation_id()).await.unwrap();
            let worker = historical.agents.resolve(&from_value(json!("worker")).unwrap());
            assert_eq!(worker.unwrap().agent.default_model.as_deref(), Some("old"));
            first.close().await;
            second.close().await;
        }
    });
}

#[test]
fn does_not_mistake_the_same_plugin_and_configuration_for_the_same_surroundings() {
    with_plugins(&[], async || {
        let files = Installation::registering(
            r#"const cwd = process.env.PLUGIN_AMBIENT_ROOT;
            api.setWorkspaceProvider({ name: "ambient", async provision() { return { hostId: "local", cwd }; } });"#,
            TINY,
        );
        files.set_env("PLUGIN_AMBIENT_ROOT", "old-ambient-root");
        let first = files.boot().await;
        let launch = capture(&first, "tiny").await;
        files.set_env("PLUGIN_AMBIENT_ROOT", "new-ambient-root");
        let second = files.boot().await;
        assert_run_state(second.generations.restore(launch.generation_id()).await);
        let id = launch.start_run(StartRunOptions::default()).await.unwrap();
        assert_eq!(workspace(&first, &id).await["cwd"], json!("old-ambient-root"));
        assert_eq!(second.orchestrator.list_runs().await.unwrap(), [id]);
        first.close().await;
        second.close().await;
    });
}

/// Each registration is code, closed over a value that is another one after the restart.
async fn refuses_after_a_restart(registration: &str) {
    let body = format!(r#"const value = api.agents.resolve("worker").agent.env.ROOT; {registration}"#);
    let files = Installation::registering(&body, TINY);
    let worker = |root: &str| json!([{ "id": "worker", "command": "unused", "env": { "ROOT": root } }]);
    files.set("agents", worker("old-target"));
    let first = files.boot().await;
    let launch = capture(&first, "tiny").await;
    let id = launch.start_run(StartRunOptions::default()).await.unwrap();
    files.set("agents", worker("new-target"));
    let second = files.boot().await;
    assert_run_state(second.generations.restore(launch.generation_id()).await);
    assert_run_state(second.orchestrator.run(&id).await);
    assert_eq!(run(&first, &id).await, "completed", "{registration}");
    first.close().await;
    second.close().await;
}

#[test]
fn refuses_generations_with_changed_hosts_after_a_restart() {
    with_plugins(&[], async || {
        let exec = r#"api.agents.host("local").exec = async () => ({ code: 0, stdout: value, stderr: "" });"#;
        refuses_after_a_restart(exec).await;
        let read = r#"api.agents.host("local").fs.readTextFile = async () => value;"#;
        refuses_after_a_restart(read).await;
    });
}

#[test]
fn refuses_generations_with_plugin_executors_after_a_restart() {
    const COMPLETED: &str = r#"async () => ({ kind: "completed", result: { artifactIds: [], data: { value } } })"#;
    with_plugins(&[], async || {
        let own = format!(r#"api.executors.register({{ type: "custom:captured", execute: {COMPLETED} }});"#);
        refuses_after_a_restart(&own).await;
        let built_in = format!(r#"api.executors.get("custom:plan-register").execute = {COMPLETED};"#);
        refuses_after_a_restart(&built_in).await;
    });
}

#[test]
fn refuses_generations_with_signal_extractors_after_a_restart() {
    with_plugins(&[], async || {
        refuses_after_a_restart("api.plan.addSignalExtractor(() => []);").await;
    });
}

/// Before the behaviour that was installed since could run.
#[test]
fn refuses_generations_from_before_a_plugin_brought_code() {
    with_plugins(&[], async || {
        for body in [
            r#"api.agents.host("local").exec = async () => ({ code: 0, stdout: "changed", stderr: "" });"#,
            r#"api.executors.get("end").execute = async () => ({ kind: "completed", result: { artifactIds: [] } });"#,
            "api.plan.addSignalExtractor(() => []);",
        ] {
            let files = Installation::registering(body, TINY);
            files.set("plugins", json!([]));
            let first = files.boot().await;
            let launch = capture(&first, "tiny").await;
            let id = launch.start_run(StartRunOptions::default()).await.unwrap();
            files.set("plugins", json!(["./plugin.mjs"]));
            let second = files.boot().await;
            assert_run_state(second.generations.restore(launch.generation_id()).await);
            assert_run_state(second.orchestrator.run(&id).await);
            assert_run_state(start_under(&second, first.generations.current()).await);
            assert_eq!(
                second.orchestrator.list_runs().await.unwrap(),
                *std::slice::from_ref(&id),
                "{body}"
            );
            let state = second.orchestrator.get_state(&id).await.unwrap();
            assert_eq!(state.run.status.to_string(), "created");
            first.close().await;
            second.close().await;
        }
    });
}

#[test]
fn restores_generations_from_before_a_plugin_that_only_declares() {
    with_plugins(&[], async || {
        let files = Installation::registering(r#"api.agents.mapRole("worker-role", "worker");"#, TINY);
        files.set("agents", json!([{ "id": "worker", "command": "unused" }]));
        files.set("plugins", json!([]));
        let first = files.boot().await;
        let id = admit(&first, "tiny").await;
        files.set("plugins", json!(["./plugin.mjs"]));
        let second = files.boot().await;
        assert_eq!(run(&second, &id).await, "completed");
        first.close().await;
        second.close().await;
    });
}

#[test]
fn does_not_keep_a_removed_plugins_change_of_a_built_in_executor() {
    with_plugins(&[], async || {
        let files = Installation::registering(
            r#"api.executors.get("end").execute = async () => {
                throw new Error("the plugin's own end");
            };"#,
            TINY,
        );
        let first = files.boot().await;
        let id = admit(&first, "tiny").await;
        assert_eq!(run(&first, &id).await, "failed");
        let historical = first.generations.current().snapshot.id.clone();
        files.set("plugins", json!([]));
        let second = files.boot().await;
        assert_run_state(second.generations.restore(&historical).await);
        let id = admit(&second, "tiny").await;
        assert_eq!(run(&second, &id).await, "completed");
        first.close().await;
        second.close().await;
    });
}
