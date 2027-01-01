//! `driver: codex-app-server` as an agent's configuration takes it (#1154): only where it can mean
//! something.
//!
//! From packages/cli/test/codex-app-server-driver-1154.test.ts, "the option as config sees it".

use orrery_model::{AGENT_SPEC_SCHEMA, AgentDriver, AgentSpec};
use orrery_schema::Parse;
use serde_json::{Value, json};

/// Each issue as `path: message`.
fn issues_of(spec: Value) -> Vec<String> {
    let Err(refused) = AGENT_SPEC_SCHEMA.safe_parse(&spec) else {
        return Vec::new();
    };
    let issues = refused.issues.iter().map(|issue| {
        let path: Vec<_> = issue.path.iter().map(ToString::to_string).collect();
        format!("{}: {}", path.join("."), issue.message)
    });
    issues.collect()
}

fn codex(more: Value) -> Value {
    let mut spec = json!({ "id": "c", "command": "codex", "driver": "codex-app-server" });
    spec.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    spec
}

#[test]
fn is_acp_unless_asked_for_and_accepted_on_an_acp_type_agent() {
    let driver = |spec: Value| AgentSpec::parse(&spec).unwrap().driver;
    assert_eq!(driver(codex(json!({}))), Some(AgentDriver::CodexAppServer));
    assert_eq!(driver(codex(json!({ "driver": "acp" }))), Some(AgentDriver::Acp));
    assert_eq!(driver(json!({ "id": "codex", "command": "codex-acp" })), None);
}

#[test]
fn refuses_an_unknown_driver_a_missing_command_a_remote_daemon_and_the_hook_route() {
    assert_ne!(issues_of(codex(json!({ "driver": "codex-sdk" }))), [""; 0]);
    assert_eq!(
        issues_of(json!({ "id": "c", "driver": "codex-app-server" })),
        ["command: driver: codex-app-server needs the Codex CLI to start (codex, or a path to it)"]
    );
    assert_eq!(
        issues_of(json!({
            "id": "c",
            "type": "orrery-daemon",
            "profile": "p",
            "workflow": "w",
            "driver": "codex-app-server",
        })),
        [
            "driver: an orrery-daemon agent runs the remote daemon's own agents; the Codex app-server driver does not \
             apply to it"
        ]
    );
    assert_eq!(
        issues_of(codex(json!({ "nativeToolHook": "experimental" }))),
        ["driver: driver: codex-app-server does not take nativeToolHook yet (#1161); an agent takes one of them"]
    );
    // With the gate it is the exec gate route (#1171), which the schema takes and the factory refuses.
    assert_eq!(issues_of(codex(json!({ "codexExecGate": "experimental" }))), [""; 0]);
    let both = json!({ "codexExecGate": "experimental", "nativeToolHook": "experimental" });
    assert_ne!(issues_of(codex(both)), [""; 0]);
    // Claude Code's own settings would be dropped on this route, so they are refused.
    assert_eq!(
        issues_of(codex(json!({ "claudeCode": { "settingSources": [] } }))),
        ["claudeCode: claudeCode applies only to the Claude ACP adapter, not to driver: codex-app-server"]
    );
    // The hook and gate settings that mean "off" stay compatible.
    assert_eq!(issues_of(codex(json!({ "nativeToolHook": "off" }))), [""; 0]);
    assert_eq!(issues_of(codex(json!({ "codexExecGate": "off" }))), [""; 0]);
}
