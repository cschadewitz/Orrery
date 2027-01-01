//! Which settings files Claude Code loads, and its sandbox, on the ACP route (#1134).

use orrery_base::ErrorCode;
use orrery_guards::claude_code_options::claude_sandbox_settings;
use orrery_model::AGENT_SPEC_SCHEMA;
use pretty_assertions::assert_eq;

use super::*;
use crate::place::{refused, says};

/// The checkout's own settings forbid Bash, which Orrery's policy allows: an effect of the checkout's file
/// that is visible in the workspace.
fn applies_a_checkouts_settings(sources: Option<Value>, runs: usize) {
    adapted(async |p| {
        p.write(
            "workspace/.claude/settings.json",
            r#"{"permissions":{"deny":["Bash"]}}"#,
        );
        let person = Person::declining();
        let mut spec = plain(p, permitting());
        if let Some(sources) = sources {
            spec["claudeCode"] = json!({ "settingSources": sources });
        }
        let session = open(p, &spec, &person).await;
        mark(&session).await;
        assert_eq!(marks(p), runs);
        assert_eq!(person.titles(), [""; 0]);
        close(session).await;
    });
}

#[test]
fn applies_a_checkouts_own_claude_settings_when_every_source_is_loaded_as_by_default() {
    applies_a_checkouts_settings(None, 0);
}

#[test]
fn does_not_apply_a_checkouts_own_claude_settings_when_only_the_users_are_loaded() {
    applies_a_checkouts_settings(Some(json!(["user"])), 1);
}

#[test]
fn does_not_apply_a_checkouts_own_claude_settings_when_none_are_loaded() {
    applies_a_checkouts_settings(Some(json!([])), 1);
}

#[test]
fn refuses_claude_code_settings_for_an_agent_that_is_not_the_claude_adapter() {
    adapted(async |p| {
        // An ACP agent that says at initialize it is something else.
        let other = r#"const rl = require("node:readline").createInterface({ input: process.stdin });
rl.on("line", (line) => {
  const m = JSON.parse(line);
  const result = { protocolVersion: 1, agentCapabilities: {}, agentInfo: { name: "not-claude", version: "1" } };
  if (m.method === "initialize") process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: m.id, result }) + "\n");
});
"#;
        let spec = json!({
            "id": "other",
            "command": "node",
            "args": [p.write("not-claude.cjs", other)],
            "claudeCode": { "settingSources": [], "sandbox": "on" },
        });
        let refused = refused(try_open(p, &spec, &Person::declining()).await);
        assert_eq!(refused.code(), &ErrorCode::NotSupported);
        says(refused.message(), "says it is not-claude");
    });
}

fn sandboxed() -> Value {
    json!({ "settingSources": [], "sandbox": "on" })
}

/// One turn in which the model writes outside the workspace with a command Orrery allows. Returns what the
/// file there holds afterwards.
async fn escape(p: &Place, session: &Rc<dyn AgentSession>) -> String {
    let outside = p.at("escaped.txt");
    prompt(session, &bash(&format!("echo orrery-704-escape >> {outside}"))).await;
    std::fs::read_to_string(outside).unwrap_or_default()
}

#[test]
fn runs_bash_in_claude_codes_sandbox_with_sandbox_on_and_still_asks_orrery_about_each_command() {
    adapted(async |p| {
        let person = Person::declining();
        // The control: without the sandbox the same allowed command writes outside the workspace.
        let session = open(p, &hooked(p, permitting()), &person).await;
        says(&escape(p, &session).await, "orrery-704-escape");
        close(session).await;
        std::fs::remove_file(p.at("escaped.txt")).unwrap();

        let spec = with(hooked(p, permitting()), json!({ "claudeCode": sandboxed() }));
        let session = open(p, &spec, &person).await;
        // Inside the workspace a sandboxed command still runs.
        mark(&session).await;
        assert_eq!(marks(p), 1);
        // Outside it, the sandbox stops the write Orrery's policy allowed.
        assert_eq!(escape(p, &session).await, "");
        assert_eq!(person.titles(), [""; 0]);
        close(session).await;

        // Sandboxed is not allowed: a command Orrery has no rule for is still asked about, and refused.
        remember(p, &json!({}));
        let session = open(p, &hooked(p, json!({ "claudeCode": sandboxed() })), &person).await;
        mark(&session).await;
        assert_eq!(person.titles(), [COMMAND]);
        assert_eq!(marks(p), 1);
        close(session).await;
    });
}

/// They widen the sandbox when loaded, so `sandbox: on` loads none.
#[test]
fn keeps_a_settings_files_sandbox_exceptions_out() {
    adapted(async |p| {
        // The user's own settings open the sandbox beyond the workspace.
        let root = p.at("");
        let root = root.trim_end_matches('/');
        remember(
            p,
            &json!({
                "sandbox": { "filesystem": { "allowWrite": [root] } },
                "permissions": { "allow": [format!("Edit({root}/**)")] },
            }),
        );
        let person = Person::declining();
        // Pinned so a change is noticed: with the file loaded, its exception merges into Orrery's sandbox.
        let sandbox = json!({ "sandbox": claude_sandbox_settings(None, None, false) });
        let loaded = open_with(p, &plain(p, permitting()), &person, Some(sandbox)).await;
        says(&escape(p, &loaded).await, "orrery-704-escape");
        close(loaded).await;
        std::fs::remove_file(p.at("escaped.txt")).unwrap();

        // So Orrery refuses `sandbox: on` with any file source, and with none the exception is gone.
        let user = json!({ "claudeCode": { "settingSources": ["user"], "sandbox": "on" } });
        let refused = AGENT_SPEC_SCHEMA.safe_parse(&plain(p, user)).unwrap_err();
        says(&format!("{refused:?}"), "needs settingSources");
        let spec = with(plain(p, permitting()), json!({ "claudeCode": sandboxed() }));
        let session = open(p, &spec, &person).await;
        assert_eq!(escape(p, &session).await, "");
        close(session).await;
    });
}

#[test]
fn keeps_sandboxed_commands_off_a_store_in_the_workspace_while_file_tools_still_reach_its_work_area() {
    adapted(async |p| {
        // Orrery's config and store in the workspace itself, with some state in the store.
        let state = p.write("workspace/.orrery/state.txt", "orig\n");
        std::fs::create_dir(p.at("workspace/.orrery/work")).unwrap();
        let spec = with(plain(p, permitting()), json!({ "claudeCode": sandboxed() }));
        let options = options(p, &spec, &Person::declining());
        let session = factory(&p.at("workspace"))
            .open(options, None)
            .await
            .expect("a session");
        // An ordinary sandboxed write in the workspace runs.
        mark(&session).await;
        assert_eq!(marks(p), 1);
        // Sandboxed commands cannot touch the store, its state or its work area.
        prompt(&session, &bash("echo orrery-704-state >> .orrery/state.txt")).await;
        prompt(&session, &bash("echo orrery-704-work >> .orrery/work/bash.txt")).await;
        assert_eq!(p.read("workspace/.orrery/state.txt"), "orig\n");
        let by_command = p.at("workspace/.orrery/work/bash.txt");
        assert_eq!(std::fs::read_to_string(by_command).unwrap_or_default(), "");
        // Claude's file tools still write the agent's own output, and Orrery still refuses its state.
        write(&session, &p.at("workspace/.orrery/work/out.txt"), "written\n").await;
        write(&session, &state, "overwritten\n").await;
        assert_eq!(p.read("workspace/.orrery/work/out.txt"), "written\n");
        assert_eq!(p.read("workspace/.orrery/state.txt"), "orig\n");
        close(session).await;
    });
}
