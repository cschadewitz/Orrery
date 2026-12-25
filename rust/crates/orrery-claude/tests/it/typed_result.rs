//! Typed step results on the Claude Agent SDK route (#1137). From
//! packages/agents/test/claude-sdk-typed-result-1137.test.ts.

use std::rc::Rc;

use orrery_base::{ErrorCode, JsonObject, Result, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, PromptOptions, TurnResult};
use orrery_js::json::parse;
use pretty_assertions::assert_eq;
use serde_json::Value;

use crate::stand::{Heard, SENTINEL, Stand, answer, fails_as, shown, stand, turn};

fn object(value: Value) -> JsonObject {
    value.as_object().unwrap().clone()
}

fn schema() -> JsonObject {
    object(json!({
        "type": "object",
        "properties": { "approve": { "type": "boolean" }, "reason": { "type": "string" } },
        "required": ["approve", "reason"],
        "additionalProperties": false,
    }))
}

async fn typed(s: &Stand) -> Rc<dyn AgentSession> {
    s.open_with(&[], |o| o.output_schema = Some(schema())).await
}

async fn ask(session: &Rc<dyn AgentSession>, text: &str, schema: JsonObject) -> Result<TurnResult> {
    let options = PromptOptions {
        output_schema: Some(schema),
        ..PromptOptions::default()
    };
    session.prompt(text.into(), options).await
}

fn final_answer(turn: &TurnResult) -> Value {
    parse(turn.final_answer.as_deref().unwrap()).unwrap()
}

#[test]
fn passes_the_schema_to_claude_code_and_returns_its_structured_output_as_the_final_answer() {
    stand(async |s| {
        let session = typed(s).await;
        assert!(session.structured_output());
        let heard = Heard::of(&session);
        ask(&session, "schema", schema()).await.unwrap();
        assert_eq!(heard.last_json(), json!(schema()));
        let given = json!({ "approve": true, "reason": "fine" });
        let turn = ask(&session, &format!("typed {given}"), schema()).await.unwrap();
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        assert_eq!(final_answer(&turn), given);
    });
}

#[test]
fn takes_the_same_schema_with_its_keys_in_another_order() {
    stand(async |s| {
        let session = typed(s).await;
        let reordered = object(json!({
            "additionalProperties": false,
            "required": ["approve", "reason"],
            "properties": { "reason": { "type": "string" }, "approve": { "type": "boolean" } },
            "type": "object",
        }));
        let turn = ask(&session, r#"typed {"approve":false,"reason":"no"}"#, reordered)
            .await
            .unwrap();
        assert_eq!(final_answer(&turn), json!({ "approve": false, "reason": "no" }));
    });
}

#[test]
fn returns_no_answer_from_a_refused_turn_even_a_schema_valid_one() {
    stand(async |s| {
        let session = typed(s).await;
        let refused = ask(&session, r#"typed-refused {"approve":true,"reason":"fine"}"#, schema()).await;
        let refused = refused.unwrap();
        assert_eq!(refused.stop_reason, StopReason::Refusal);
        assert_eq!(refused.final_answer, None);
    });
}

#[test]
fn refuses_a_prompt_for_another_schema_or_for_none_before_it_reaches_claude() {
    stand(async |s| {
        let session = typed(s).await;
        fails_as(turn(&session, "hello").await, ErrorCode::NotSupported, "");
        let other = object(json!({ "type": "object", "properties": { "other": { "type": "string" } } }));
        fails_as(ask(&session, "hello", other).await, ErrorCode::NotSupported, "");
        // The session is still usable for its own schema.
        let turn = ask(&session, r#"typed {"approve":true,"reason":"ok"}"#, schema())
            .await
            .unwrap();
        assert!(turn.final_answer.is_some());
    });
}

#[test]
fn fails_the_turn_when_claude_codes_own_retries_for_a_matching_answer_run_out() {
    stand(async |s| {
        let session = typed(s).await;
        let gave_up = ask(&session, "typed-give-up", schema()).await;
        let says = "no answer matching the step's output schema";
        let gave_up = fails_as(gave_up, ErrorCode::ArtifactInvalid, says);
        assert!(!shown(&gave_up).contains(SENTINEL));
    });
}

#[test]
fn leaves_claudes_answer_tool_to_claude_code_on_a_typed_session_only() {
    stand(async |s| {
        let call = r#"call {"name":"StructuredOutput","input":{"approve":true,"reason":"x"}}"#;
        let session = typed(s).await;
        let heard = Heard::of(&session);
        ask(&session, call, schema()).await.unwrap();
        assert_eq!(heard.last_json()["ran"], "ran");
        // Without a schema the tool is decided like any other: nobody can answer here, so it is denied.
        let plain = s.open(&[]).await;
        let denied = answer(&plain, call).await;
        assert!(denied["ran"] == "denied" || denied["ran"] == "deny", "{denied}");
    });
}

#[test]
fn a_session_opened_without_a_schema_reports_no_structured_output_and_takes_no_schema() {
    stand(async |s| {
        let session = s.open(&[]).await;
        assert!(!session.structured_output());
        fails_as(ask(&session, "hello", schema()).await, ErrorCode::NotSupported, "");
        assert_eq!(answer(&session, "schema").await, Value::Null);
        let turn = turn(&session, r#"typed {"approve":true,"reason":"ok"}"#).await.unwrap();
        assert_eq!(turn.final_answer, None);
    });
}
