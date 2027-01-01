//! `nativeToolHook: experimental` (#704) and `codexExecGate: experimental` (#1026) are in force only where
//! Orrery's session factory puts them. An ACP session that is opened any other way is refused before
//! anything starts, rather than run without them.
//!
//! From packages/cli/test/native-tool-hook-entrypoints-704.test.ts and codex-exec-gate-route-1026.test.ts:
//! what their configuration takes, and `openAcpSession`. Their session factory is in
//! tests/session_factory, remote delegation in orrery-delegation's.

use std::cell::Cell;
use std::rc::Rc;

use orrery_acp::open_acp_session;
use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_contracts::agents::{OpenSessionOptions, SessionMeta};
use orrery_guards::codex_exec_gate_session::codex_exec_gate_requested;
use orrery_js::regexp;
use orrery_model::{AGENT_SPEC_SCHEMA, AgentSpec};
use orrery_schema::Parse as _;
use orrery_testkit::agents::ScriptedHost;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

/// What it is refused with. Nothing may start.
fn refused(agent: &Json, session_meta: Option<SessionMeta>) -> OrreryError {
    local(async {
        let host = ScriptedHost::new(|_| async { panic!("an agent was started") });
        let mut options = OpenSessionOptions::new(host.clone(), AgentSpec::parse(agent).unwrap(), "/w");
        options.session_meta = session_meta;
        let error = open_acp_session(options).await.err().expect("a refusal");
        assert!(host.processes().is_empty());
        assert!(error.is(ErrorCode::NotSupported), "{error:?}");
        error
    })
}

#[test]
fn an_acp_session_opened_without_the_factorys_hook_is_refused_before_anything_starts() {
    let agent = json!({ "id": "claude", "command": "claude-agent-acp", "nativeToolHook": "experimental" });
    let refused = refused(&agent, None);
    let shape = regexp!(
        r"nativeToolHook: experimental, but Orrery installs its hook only in sessions its daemon or a workflow run opens[\s\S]*ping it through a running daemon"
    );
    assert!(shape.test(refused.message()), "{refused}");
}

#[test]
fn an_acp_session_of_a_gated_codex_is_refused_with_session_metadata_or_without() {
    let agent = json!({ "id": "codex", "command": "codex-acp", "codexExecGate": "experimental" });
    let asked = Rc::new(Cell::new(false));
    let meta: SessionMeta = Rc::new({
        let asked = asked.clone();
        move |_| {
            asked.set(true);
            Box::pin(async { Ok(None) })
        }
    });
    for session_meta in [None, Some(meta)] {
        let refused = refused(&agent, session_meta);
        assert!(
            refused.message().contains(
                "codexExecGate: experimental, but Orrery does not launch Codex on this route yet (#1026); the session \
                 factory names every reason"
            ),
            "{refused}"
        );
    }
    assert!(!asked.get());
}

#[test]
fn the_configuration_takes_the_gate_by_name_and_never_with_the_hook_or_for_a_remote_daemon() {
    let taken = |spec: &Json| AGENT_SPEC_SCHEMA.safe_parse(spec).is_ok();
    let requested = |spec: &Json| codex_exec_gate_requested(&AgentSpec::parse(spec).unwrap());
    let with = |more: Json| {
        let mut spec = json!({ "id": "codex", "command": "codex-acp" });
        spec.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        spec
    };
    assert!(requested(&with(json!({ "codexExecGate": "experimental" }))));
    assert!(!requested(&with(json!({ "codexExecGate": "off" }))));
    assert!(!requested(&with(json!({}))));
    assert!(!taken(&with(json!({ "codexExecGate": "on" }))));
    for (hook, both) in [("experimental", false), ("on", false), ("off", true)] {
        let spec = with(json!({ "codexExecGate": "experimental", "nativeToolHook": hook }));
        assert_eq!(taken(&spec), both, "{hook}");
    }
    let remote = json!({ "id": "box", "type": "orrery-daemon", "profile": "box", "workflow": "w" });
    assert!(taken(&remote));
    for (setting, value) in [
        ("codexExecGate", "experimental"),
        ("nativeToolHook", "experimental"),
        ("nativeToolHook", "on"),
    ] {
        let mut spec = remote.clone();
        spec[setting] = json!(value);
        assert!(!taken(&spec), "{setting}: {value}");
    }
}
