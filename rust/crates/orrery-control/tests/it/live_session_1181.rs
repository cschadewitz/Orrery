//! From packages/daemon/test/live-session-1181.test.ts: the methods of #1144 over a session that takes
//! a Codex session's controls (#1181). What it shares with #1144's suite is in `crate::support::live`.

use orrery_base::json;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::code;
use crate::support::live::{self, Live};

#[test]
fn are_control_methods_and_the_event_is_withheld_from_older_readers() {
    live::are_control_methods_withheld_from_older_readers();
}

#[test]
fn reads_a_running_steps_session_applies_a_control_and_records_it_with_the_actor() {
    local(live::reads_applies_and_records());
}

#[test]
fn refuses_modes_orrery_does_not_offer_controls_the_session_does_not_take_and_records_no_refusal() {
    local(live::refuses_and_records_no_refusal());
}

#[test]
fn has_no_live_session_for_an_agent_that_offers_no_controls() {
    local(live::has_none_without_controls());
}

#[test]
fn takes_a_codex_sessions_controls_and_diagnostics_and_no_control_shaped_like_a_policy_change() {
    local(async {
        let codex = json!({
            "model": "gpt-5.5",
            "effort": "low",
            "permissionModes": [],
            "turnRunning": true,
            "models": [{ "value": "gpt-5.5", "name": "GPT-5.5" }],
            "commands": [],
            "mcpServers": [{ "name": "m", "status": "connected", "tools": 2 }],
            "tasks": [],
            "efforts": ["low", "high"],
            "hooks": [{ "event": "preToolUse", "source": "sessionFlags", "enabled": true }],
            "settingsApply": "next-turn",
            "unavailable": [],
        });
        let live = Live::running(Some(json!(["model", "effort"])), codex.clone()).await;
        let session = live.session().await;
        assert_eq!(session["kinds"], json!(["model", "effort"]));
        assert_includes(&session, json!({ "diagnostics": codex }));
        let effort = json!({ "kind": "effort", "effort": "high" });
        live.send(effort.clone()).await.unwrap();
        // The protocol has no such control, and takes no extra key on one it has.
        for control in [
            json!({ "kind": "approval-policy", "approvalPolicy": "never" }),
            json!({ "kind": "sandbox", "sandbox": "danger-full-access" }),
            json!({ "kind": "reviewer", "approvalsReviewer": "auto_review" }),
            json!({ "kind": "model", "model": "gpt-5", "approvalPolicy": "never" }),
            json!({ "kind": "effort", "effort": "high", "sandboxPolicy": { "type": "dangerFullAccess" } }),
            json!({ "kind": "mcp-reload" }),
            json!({ "kind": "steer", "text": "x".repeat(16_385) }),
            json!({ "kind": "steer", "text": "" }),
        ] {
            assert!(live.send(control.clone()).await.is_err(), "{control}");
        }
        // A well-formed control this session does not take is refused before it reaches the session.
        let steer = json!({ "kind": "steer", "text": "use the other file" });
        assert_eq!(code(live.send(steer).await), "NOT_SUPPORTED");
        let plan = json!({ "kind": "permission-mode", "mode": "plan" });
        assert_eq!(code(live.send(plan).await), "NOT_SUPPORTED");
        assert_eq!(*live.applied.borrow(), [effort]);
        let controls: Vec<_> = live
            .controlled()
            .await
            .iter()
            .map(|event| event["control"].clone())
            .collect();
        assert_eq!(controls, [json!("effort")]);
        live.end().await;
    });
}
