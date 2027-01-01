//! Loading: what a plugin adds, and how a start ends that a plugin cannot be part of.
//! From packages/cli/test/bootstrap.test.ts.

use orrery_base::json;
use orrery_daemon::launch::Launch;
use orrery_testkit::until;

use crate::installation::{Installation, TELL, TINY, admit, run, with_plugins};

#[test]
fn loads_plugins_by_relative_path_and_lets_them_register_executors() {
    with_plugins(&[], async || {
        let noop = r#"api.executors.register({
            type: "custom:noop", async execute() { return { status: "completed" }; }
        });"#;
        let files = Installation::registering(noop, TINY);
        let app = files.boot().await;
        assert!(app.orchestrator.executors.get("custom:noop").is_some());
        app.close().await;
    });
}

#[test]
fn refuses_a_module_that_is_not_a_plugin() {
    with_plugins(&[], async || {
        let files = Installation::new("export default { name: 'nope' };\n", TINY);
        let error = files.try_boot().await.err().unwrap();
        assert_eq!(error.code().as_str(), "CONFIG_INVALID");
        assert!(
            error.message().contains("no default OrreryPlugin export"),
            "{}",
            error.message()
        );
    });
}

/// #308
#[test]
fn refuses_to_start_when_a_plugins_executor_rejects_its_own_custom_node() {
    const WORKFLOW: &str = r#"
id: custom
name: Custom
start: s
nodes:
  s: { type: start }
  bad: { type: "custom:strict" }
  done: { type: end }
edges:
  - { from: s, to: bad }
  - { from: bad, to: done }
"#;
    with_plugins(&[], async || {
        let strict = r#"api.executors.register({
            type: "custom:strict",
            validate: (node) => ("field" in node ? {} : { errors: [{ path: "field", message: "Required" }] }),
            async execute() { return { kind: "completed", result: { artifactIds: [], data: {} } }; },
        });"#;
        let files = Installation::registering(strict, WORKFLOW);
        let error = files.try_boot().await.err().unwrap();
        assert_eq!(error.code().as_str(), "WORKFLOW_INVALID");
        let problems = json!(["custom: workflow(custom).nodes.bad.field: Required"]);
        assert_eq!(error.detail("problems"), Some(&problems));
    });
}

/// Whether the process still runs. One that has ended and was not waited for yet counts as ended.
fn runs(pid: i64) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .is_ok_and(|ps| ps.stdout.first().is_some_and(|state| *state != b'Z'))
}

/// A plugin that says which process it is in, and then does `body`.
fn telling_its_process(body: &str) -> Installation {
    let plugin = format!(
        r#"{TELL}
        export default {{ name: "test", register(api) {{ tell("process", process.pid); {body} }} }};"#
    );
    Installation::new(&plugin, TINY)
}

#[test]
fn ends_the_start_with_the_plugins_own_error_and_its_process_too() {
    with_plugins(&[], async || {
        let files = telling_its_process("throw new Error('candidate failed');");
        let error = files.try_boot().await.err().unwrap();
        assert!(error.message().contains("candidate failed"), "{}", error.message());
        let pid = files.told("process")[0].as_i64().unwrap();
        until(|| !runs(pid)).await;
    });
}

/// The plugin loads, and what fails comes after it.
#[test]
fn ends_the_plugins_process_when_the_rest_of_the_start_fails() {
    with_plugins(&[], async || {
        let files = telling_its_process("");
        files.files.write("flow.yaml", &TINY.replace("to: done", "to: nowhere"));
        let error = files.try_boot().await.err().unwrap();
        assert_eq!(error.code().as_str(), "WORKFLOW_INVALID");
        let pid = files.told("process")[0].as_i64().unwrap();
        until(|| !runs(pid)).await;
    });
}

#[test]
fn keeps_one_process_for_its_plugins_and_ends_it_with_the_daemon() {
    with_plugins(&[], async || {
        let files = telling_its_process("");
        files.files.write("second.mjs", &files.files.read("plugin.mjs"));
        files.set("plugins", json!(["./plugin.mjs", "./second.mjs"]));
        let app = files.boot().await;
        let told = files.told("process");
        assert_eq!((told.len(), &told[0]), (2, &told[1]));
        let pid = told[0].as_i64().unwrap();
        assert!(runs(pid) && pid != i64::from(std::process::id()));
        app.close().await;
        until(|| !runs(pid)).await;
    });
}

#[test]
fn starts_no_process_without_plugins_and_needs_a_cli_with_them() {
    with_plugins(&[], async || {
        let files = telling_its_process("");
        // A daemon that was started by itself, not by `orrery serve`.
        let alone = Launch::default();
        let error = files.try_boot_as(&alone).await.err().unwrap();
        assert_eq!(error.code().as_str(), "CONFIG_INVALID");
        assert!(error.message().contains("config.plugins"), "{}", error.message());

        files.set("plugins", json!([]));
        let app = files.try_boot_as(&alone).await.unwrap();
        let id = admit(&app, "tiny").await;
        assert_eq!(run(&app, &id).await, "completed");
        app.close().await;
        assert!(files.told("process").is_empty());
    });
}

/// What a plugin adds is there for what a workflow names, as if the configuration had it.
#[test]
fn adds_what_a_plugin_registers_to_every_registry() {
    with_plugins(&[], async || {
        let body = r##"
            api.templates.registerSource("---\nid: plugin/greeting\n---\nHello {{ run.id }}.");
            api.workflows.register({ ...api.workflows.get("tiny"), id: "from-plugin", name: "From the plugin" });
            api.agents.addAgent({ ...api.agents.resolve("worker").agent, id: "second" });
            api.agents.mapRole("helper", "second");
        "##;
        let files = Installation::registering(body, TINY);
        files.set("agents", json!([{ "id": "worker", "command": "unused" }]));
        let app = files.boot().await;
        let engine = &app.orchestrator;
        assert!(engine.templates.get("plugin/greeting").is_ok());
        assert_eq!(engine.workflows.get("from-plugin").unwrap().name, "From the plugin");
        let agents = engine.agents.list_agents();
        let agents: Vec<_> = agents.iter().map(|agent| (&*agent.id, &*agent.command)).collect();
        assert_eq!(agents, [("worker", "unused"), ("second", "unused")]);
        assert_eq!(engine.agents.list_roles()["helper"], "second");
        let id = admit(&app, "from-plugin").await;
        assert_eq!(run(&app, &id).await, "completed");
        app.close().await;
    });
}

/// A plugin writes what it registers by hand, and leaves out what has a default.
#[test]
fn gives_what_a_plugin_registers_the_defaults_of_its_schema() {
    with_plugins(&[], async || {
        let body = r#"
            api.templates.register({ id: "short", body: "Hello." });
            api.agents.addAgent({ id: "short", command: "unused" });
            api.workflows.register({
                id: "short", name: "Short", start: "s",
                nodes: { s: { type: "start" }, e: { type: "end" } }, edges: [{ from: "s", to: "e" }],
            });
        "#;
        let files = Installation::registering(body, TINY);
        let app = files.boot().await;
        let engine = &app.orchestrator;
        assert_eq!(engine.templates.get("short").unwrap().version, "1");
        let agents = engine.agents.list_agents();
        let agent = agents.iter().find(|agent| agent.id == "short").unwrap();
        assert_eq!(agent.host_id, "local");
        let id = admit(&app, "short").await;
        assert_eq!(run(&app, &id).await, "completed");
        app.close().await;
    });
}

#[test]
fn refuses_by_name_what_a_plugin_registers_and_the_schema_does_not_take() {
    with_plugins(&[], async || {
        for (body, code, says) in [
            (
                "api.workflows.register({ id: 'odd', name: 'Odd', start: 's', nodes: { s: { type: 'start' } }, edges: 7 });",
                "WORKFLOW_INVALID",
                "workflow 'odd' of a plugin does not match the workflow schema",
            ),
            (
                "api.agents.addAgent({ id: 'odd' });",
                "CONFIG_INVALID",
                "agent 'odd' of a plugin: ",
            ),
            (
                "api.templates.register({ id: 'odd' });",
                "CONFIG_INVALID",
                "template 'odd' of a plugin: ",
            ),
        ] {
            let error = Installation::registering(body, TINY).try_boot().await.err().unwrap();
            assert_eq!(error.code().as_str(), code, "{error:?}");
            assert!(error.message().starts_with(says), "{}", error.message());
        }
    });
}

/// The daemon's own host has the method, and must not be left in its place.
#[test]
fn does_without_an_optional_method_that_a_plugin_switched_off() {
    with_plugins(&[], async || {
        for (body, has) in [("", true), ("api.agents.host('remote').execStatus = undefined;", false)] {
            let files = Installation::registering(body, TINY);
            files.set(
                "hosts",
                json!([{ "id": "remote", "type": "ssh", "host": "example.invalid" }]),
            );
            let app = files.boot().await;
            let host = app.orchestrator.agents.host("remote").unwrap();
            assert_eq!(host.exec_status().is_some(), has, "{body}");
            assert!(host.delivers_secrets());
            app.close().await;
        }
    });
}
