//! From packages/agents/test/tool-only-1881.test.ts: no route Orrery ships takes an agent's own tools away
//! by itself, so each refuses a tool-only session (#1881).

use orrery_acp::open_acp_session;
use orrery_acp::tool_only::{TOOL_ONLY_UNAVAILABLE, ToolOnlyConditions, tool_only_refusal};
use orrery_base::{ErrorCode, OrreryError};
use orrery_testkit::local;
use serde_json::json;

use crate::common::{Here, agent, options};

#[track_caller]
fn refuses(error: &OrreryError, route: &str, agent_id: &str) {
    assert!(error.is(ErrorCode::NotSupported), "{error:?}");
    let details = json!({ "reason": TOOL_ONLY_UNAVAILABLE, "agentId": agent_id, "route": route });
    assert_eq!(error.details(), details.as_object());
}

#[test]
fn names_why_each_route_cannot_host_a_tool_only_session() {
    for (spec, route) in [
        (json!({ "id": "a", "command": "x" }), "acp"),
        (
            json!({ "id": "b", "command": "claude", "driver": "claude-agent-sdk" }),
            "claude-agent-sdk",
        ),
        (
            json!({ "id": "c", "command": "codex", "driver": "codex-app-server" }),
            "codex-app-server",
        ),
        (
            json!({ "id": "d", "type": "orrery-daemon", "profile": "r", "workflow": "w" }),
            "orrery-daemon",
        ),
    ] {
        let agent = agent(spec);
        let refusal = tool_only_refusal(&agent, ToolOnlyConditions::default()).expect("a refusal");
        refuses(&refusal, route, &agent.id);
    }
}

#[test]
fn an_acp_session_asked_for_no_tools_of_its_own_is_refused_before_anything_is_spawned() {
    local(async {
        // A command that does not exist: had the open spawned it, the error would be a spawn failure.
        let agent = agent(json!({ "id": "acp", "command": "/nonexistent/orrery-test-agent" }));
        let host = Here::new();
        let mut options = options(&host, agent);
        options.own_tools_none = true;
        let error = open_acp_session(options).await.err().expect("a refusal");
        refuses(&error, "acp", "acp");
        assert!(host.processes.borrow().is_empty());
    });
}
