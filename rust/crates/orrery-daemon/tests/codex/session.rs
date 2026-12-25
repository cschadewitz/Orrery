//! The session driver (#1157):
//!
//! - one turn with a command, a patch and a message reports the same sequence of session updates
//!   the ACP route (codex-acp 2.18.0 over the same Codex and the same script) reports;
//! - cancelling during a running command ends the turn as cancelled.
//!
//! From packages/cli/test/codex-app-server-session-real-1157.test.ts.

use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_acp::acp_session::open_acp_session;
use orrery_contracts::acp::{PermissionOptionKind, RequestPermissionRequest, StopReason};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, PromptOptions, SessionUpdateEvent, TurnResult};
use orrery_js::json::{Value, json, parse};
use pretty_assertions::assert_eq;

use crate::support::model::{patch, script, shell};
use crate::support::{Place, Updates, adapter, codex, local_host, prompt, prompt_with, real, required, within};

/// What both routes are compared on: each tool call and message, in order.
fn comparable(events: &[SessionUpdateEvent]) -> Vec<Value> {
    let compared = ["tool_call", "tool_call_update", "agent_message_chunk", "plan"];
    let summaries = events.iter().map(|event| &event.summary);
    summaries
        .filter(|summary| compared.contains(&summary.kind.as_str()))
        .map(|summary| {
            let mut seen = json!({ "kind": summary.kind });
            if let Some(kind) = &summary.tool_kind {
                seen["toolKind"] = json!(kind);
            }
            if let Some(status) = &summary.status {
                seen["status"] = json!(status);
            }
            if let Some(title) = summary.title.as_ref().filter(|_| summary.kind == "tool_call") {
                seen["title"] = json!(title);
            }
            if summary.kind == "agent_message_chunk" {
                seen["text"] = json!(summary.text);
            }
            seen
        })
        .collect()
}

async fn acp_session(place: &Place) -> Rc<dyn AgentSession> {
    let mut env = place.env();
    env["CODEX_PATH"] = json!(codex());
    env["INITIAL_AGENT_MODE"] = json!("agent-full-access");
    let agent = place.agent(json!({ "command": "node", "args": [adapter()], "driver": "acp", "env": env }));
    let mut options = OpenSessionOptions::new(local_host(), agent, place.path("work"));
    options.handshake_timeout_ms = Some(60_000);
    options.ask_permission = Some(Rc::new(|request: RequestPermissionRequest, _, _| {
        let refuse = request
            .options
            .iter()
            .find(|option| option.kind == PermissionOptionKind::RejectOnce);
        let chosen = refuse.map(|option| option.option_id.clone());
        Box::pin(async move { Ok(chosen) })
    }));
    open_acp_session(options).await.expect("a session over ACP")
}

/// One turn of `session`, which is then closed.
async fn run(session: Rc<dyn AgentSession>, text: &str) -> (TurnResult, Vec<SessionUpdateEvent>) {
    let updates = Updates::of(&session);
    let result = prompt(&session, text).await;
    session.close().await.expect("a close");
    (result, updates.all())
}

fn command_and_patch() -> String {
    script(&[
        shell("echo orrery-1157 > shell.txt"),
        patch(&["*** Add File: patched.txt", "+orrery-1157"]),
    ])
}

#[test]
fn runs_a_turn_with_a_command_a_patch_and_a_message() {
    real(120, async {
        let place = Place::new().await;
        let (result, events) = run(place.open().await, &command_and_patch()).await;
        assert_eq!(result.stop_reason, StopReason::EndTurn);
        assert_eq!(place.read("work/shell.txt"), "orrery-1157\n");
        assert_eq!(place.read("work/patched.txt"), "orrery-1157\n");
        assert_eq!(
            comparable(&events),
            [
                json!({ "kind": "tool_call", "toolKind": "execute", "status": "in_progress", "title": "echo orrery-1157 > shell.txt" }),
                json!({ "kind": "tool_call_update", "status": "completed" }),
                json!({ "kind": "tool_call", "toolKind": "edit", "status": "in_progress", "title": "Editing files" }),
                json!({ "kind": "tool_call_update", "status": "completed" }),
                json!({ "kind": "agent_message_chunk", "text": "done" }),
            ]
        );
    });
}

#[test]
fn reports_the_same_sequence_as_the_acp_route_for_the_same_script() {
    if adapter().is_none() {
        assert!(!required(), "ORRERY_CODEX_ADAPTER does not name the pinned adapter");
        println!("skipped: ORRERY_CODEX_ADAPTER does not name the pinned adapter");
        return;
    }
    real(180, async {
        let place = Place::new().await;
        let (driven, driver) = run(place.open().await, &command_and_patch()).await;
        for file in ["work/shell.txt", "work/patched.txt"] {
            std::fs::remove_file(place.join(file)).expect("a file of the first turn");
        }
        let (over_acp, acp) = run(acp_session(&place).await, &command_and_patch()).await;
        assert_eq!(over_acp.stop_reason, driven.stop_reason);
        assert_eq!(comparable(&driver), comparable(&acp));
    });
}

#[test]
fn ends_the_turn_as_cancelled_when_cancelled_during_a_running_command() {
    real(120, async {
        let place = Place::new().await;
        let session = place.open().await;
        let updates = Updates::of(&session);
        let sleeping = script(&[shell("sleep 60")]);
        let options = PromptOptions {
            timeout_ms: Some(90_000),
            ..PromptOptions::default()
        };
        let turn = prompt_with(&session, &sleeping, options);
        let cancelling = async {
            within(60, || {
                updates.any(|event| {
                    event.summary.kind == "tool_call" && event.summary.tool_kind.as_deref() == Some("execute")
                })
            })
            .await;
            let at = Instant::now();
            session.cancel().await.expect("a cancel");
            at
        };
        let (result, at) = tokio::join!(turn, cancelling);
        assert_eq!(result.stop_reason, StopReason::Cancelled);
        assert!(at.elapsed() < Duration::from_secs(15));
        session.close().await.expect("a close");
    });
}

/// #1172
#[test]
fn asks_codex_for_a_typed_result_and_returns_its_final_answer() {
    real(120, async {
        let schema = json!({
            "type": "object",
            "properties": { "approve": { "type": "boolean" } },
            "required": ["approve"],
            "additionalProperties": false,
        });
        let place = Place::new().await;
        *place.model.final_text.borrow_mut() = Some(r#"{"approve":true}"#.to_owned());
        let session = place.open().await;
        let options = PromptOptions {
            output_schema: schema.as_object().cloned(),
            ..PromptOptions::default()
        };
        let result = prompt_with(&session, &script(&[]), options).await;
        assert_eq!(result.stop_reason, StopReason::EndTurn);
        assert_eq!(result.final_answer.as_deref(), Some(r#"{"approve":true}"#));
        session.close().await.expect("a close");
        // Codex handed the schema to the model as the response format.
        let requests = place.model.requests.borrow();
        let mut formats = requests.iter().map(|request| {
            let request = parse(request).expect("a request");
            request["text"]["format"].clone()
        });
        assert!(formats.any(|format| format["type"] == "json_schema" && format["schema"] == schema));
    });
}
