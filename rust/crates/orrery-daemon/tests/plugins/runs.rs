//! Runs that plugins take part in, from the start of the daemon to the end of the run.

use orrery_base::{Json, LogLevel, json};
use orrery_contracts::agents::host::ExecOptions;

use crate::installation::{
    GATED, Installation, TELL, TINY, admit, answer, data, events, repository, resume, run, with_plugins,
};

/// `TINY` with one step between its start and its end.
fn with_step(step: &str) -> String {
    TINY.replace("  done:", &format!("  step: {step}\n  done:"))
        .replace("to: done", "to: step }\n  - { from: step, to: done")
}

/// examples/plugin-example.ts, which the documentation shows.
#[test]
fn runs_the_example_plugin() {
    with_plugins(&[], async || {
        let workflow = with_step(r#"{ type: "custom:echo", message: "{{ run.workflowId }} says hello" }"#);
        let files = Installation::new("", &workflow);
        let example = repository().join("examples/plugin-example.ts");
        files.set("plugins", json!([example.to_string_lossy()]));
        let app = files.boot().await;
        let greeting = app.orchestrator.templates.get("example/greeting").unwrap();
        assert_eq!(greeting.body, "Say hello to {{ workItem.title }}.");
        let id = admit(&app, "tiny").await;
        assert_eq!(run(&app, &id).await, "completed");
        assert_eq!(data(&app, &id).await, [json!({ "message": "tiny says hello" })]);
        // `ctx.logger` is the step's log.
        let lines = files.lines.all();
        let said = lines.iter().find(|line| line.message == "tiny says hello").unwrap();
        assert_eq!((said.level, &said.fields["runId"]), (LogLevel::Info, &json!(id)));
        app.close().await;
    });
}

#[test]
fn asks_the_port_that_a_plugin_set() {
    with_plugins(&[], async || {
        let plugin = format!(
            r#"{TELL}
            export default {{ name: "test", register(api) {{
              api.setHumanInput({{ async ask({{ question, options }}) {{ tell("asked", {{ question, options }}); return "go"; }} }});
            }} }};"#
        );
        let files = Installation::new(&plugin, GATED);
        // The configuration's own port would park the run.
        files.set("humanInput", json!({ "mode": "pause" }));
        let app = files.boot().await;
        let id = admit(&app, "tiny").await;
        assert_eq!(run(&app, &id).await, "completed");
        let asked = files.told("asked");
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0]["question"], json!("Go?"));
        app.close().await;
    });
}

/// As the daemon's own port does, by failing with `HUMAN_INPUT_PENDING`.
#[test]
fn parks_a_run_when_a_plugins_port_cannot_answer_now() {
    with_plugins(&[], async || {
        let plugin = format!(
            r#"import {{ PausingHumanInput }} from "{}";
            export default {{ name: "test", register(api) {{ api.setHumanInput(new PausingHumanInput()); }} }};"#,
            repository().join("packages/engine/src/index.ts").to_string_lossy()
        );
        let files = Installation::new(&plugin, GATED);
        let app = files.boot().await;
        let id = admit(&app, "tiny").await;
        assert_eq!(run(&app, &id).await, "paused");
        answer(&app, &id, "go").await;
        assert_eq!(resume(&app, &id).await, "completed");
        app.close().await;
    });
}

#[test]
fn runs_commands_on_a_host_that_a_plugin_changed() {
    with_plugins(&[], async || {
        let files = Installation::registering(
            r#"const host = api.agents.host("local");
            const { exec } = host;
            host.exec = async (command, options) => {
              const ended = await exec.call(host, command, options);
              return { ...ended, stdout: `the plugin ran: ${ended.stdout}` };
            };"#,
            TINY,
        );
        let app = files.boot().await;
        let host = app.orchestrator.agents.host("local").unwrap();
        let ended = host.exec("echo hello; exit 3", ExecOptions::default()).await.unwrap();
        assert_eq!((ended.code, &*ended.stdout), (Some(3), "the plugin ran: hello\n"));
        app.close().await;
    });
}

fn error_of(events: &[Json]) -> &Json {
    let failed = events.iter().find(|event| event["type"] == json!("step.failed"));
    &failed.expect("a failed step")["payload"]["error"]
}

#[test]
fn fails_the_step_whose_plugin_throws_or_goes_away_and_goes_on_without_it() {
    with_plugins(&[], async || {
        let files = Installation::registering(
            r#"
            api.executors.register({ type: "custom:throw", async execute() { throw new TypeError("not a step"); } });
            api.executors.register({ type: "custom:exit", async execute() { process.exit(3); } });
            "#,
            &with_step(r#"{ type: "custom:throw" }"#),
        );
        files.files.write(
            "exit.yaml",
            &with_step(r#"{ type: "custom:exit" }"#).replace("id: tiny", "id: exit"),
        );
        files.files.write("plain.yaml", &TINY.replace("id: tiny", "id: plain"));
        files.set("workflows", json!(["flow.yaml", "exit.yaml", "plain.yaml"]));
        let app = files.boot().await;
        for (workflow, message) in [("tiny", "not a step"), ("exit", "plugin host")] {
            let id = admit(&app, workflow).await;
            assert_eq!(run(&app, &id).await, "failed");
            let events = events(&app, &id).await;
            let said = error_of(&events)["message"].as_str().unwrap();
            assert!(said.contains(message), "{said}");
        }
        // The daemon starts no other host, and needs none for what is its own.
        let id = admit(&app, "plain").await;
        assert_eq!(run(&app, &id).await, "completed");
        app.close().await;
    });
}
