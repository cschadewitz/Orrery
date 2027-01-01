//! What Codex's items, plans, reports and failures read as, compared with the TypeScript
//! (vectors/codex/session).

use std::rc::Rc;

use orrery_base::{ErrorCode, JsonObject, OrreryError, json};
use orrery_contracts::acp::{RequestPermissionRequest, SessionUpdate};
use orrery_contracts::agents::{
    AgentMediaItem, AgentReport, AgentReportInput, CodeReviewTarget, PermissionBasis, PermissionRuleLayer,
    PermissionRuleRecord, PermissionRuleRecordJudge, SessionUpdateEvent, person_guidance,
};
use orrery_js::json::{number, stringify, to_value};
use orrery_testkit::local;
use orrery_vectors::{Answer, load};
use pretty_assertions::assert_eq;
use serde_json::Value;

use super::items::*;
use super::options::CodexFork;
use super::outcomes::*;
use crate::codex_app_server_account::merge_codex_rate_limits;
use crate::json::text;

fn update_json(update: Option<&SessionUpdate>) -> Value {
    update.map_or(Value::Null, to_value)
}

pub(super) fn report_json(report: &AgentReportInput) -> Value {
    let mut out = JsonObject::new();
    let mut put = |name: &str, value: Option<Value>| {
        if let Some(value) = value {
            out.insert(name.into(), value);
        }
    };
    put("kind", Some(report.report.kind().into()));
    put("turnId", report.turn_id.clone().map(Value::from));
    match &report.report {
        AgentReport::HookRun {
            event,
            status,
            status_message,
            handler,
            duration_ms,
            possible_fail_open,
        } => {
            put("event", Some(json!(event)));
            put("status", Some(status.as_str().into()));
            put("statusMessage", status_message.clone().map(Value::from));
            put("handler", handler.clone().map(Value::from));
            put("durationMs", duration_ms.map(number));
            put("possibleFailOpen", Some(json!(possible_fail_open)));
        }
        AgentReport::FileDiff {
            item_id,
            path,
            change,
            diff,
        } => {
            put("itemId", Some(json!(item_id)));
            put("path", Some(json!(path)));
            put("change", Some(change.as_str().into()));
            put("diff", Some(json!(diff)));
        }
        other => panic!("{other:?}"),
    }
    Value::Object(out)
}

fn failure(error: &OrreryError) -> Answer {
    let details = error
        .details()
        .map(|details| stringify(&Value::Object(details.clone())));
    Answer::error(Some(error.code().as_str()), error.message(), details.as_deref())
}

const SUB: (&str, &str) = ("sub", "/root/worker");

fn item_answer(item: &Value) -> Value {
    if let Some(problem) = codex_item_problem(item) {
        return json!({ "problem": problem });
    }
    let updates = [CodexItemPhase::Started, CodexItemPhase::Completed].map(|phase| codex_item_update(item, phase));
    let shown = |update: &Option<SessionUpdate>| {
        update_json(
            update
                .clone()
                .map(|update| codex_subagent_update(update, SUB.0, SUB.1))
                .as_ref(),
        )
    };
    json!({
        "started": update_json(updates[0].as_ref()),
        "completed": update_json(updates[1].as_ref()),
        "history": codex_history_updates(item).iter().map(|update| update_json(Some(update))).collect::<Vec<_>>(),
        "subagent": updates.iter().map(shown).collect::<Vec<_>>(),
        "diffs": codex_file_diff_reports(item, Some("t1")).iter().map(report_json).collect::<Vec<_>>(),
    })
}

#[test]
fn each_item_reads_as_the_updates_the_typescript_reports() {
    load("codex/session.item").check_values(|case| Answer::json(&item_answer(&case.input())));
}

/// The event log keeps a tool call's own key order.
#[test]
fn a_tool_calls_keys_come_in_the_typescripts_order() {
    for case in load("codex/session.item").cases() {
        let expected = case.answer.output::<Value>();
        for (phase, name) in [
            (CodexItemPhase::Started, "started"),
            (CodexItemPhase::Completed, "completed"),
        ] {
            let Some(expected) = expected.get(name).filter(|update| update.is_object()) else {
                continue;
            };
            let update = codex_item_update(&case.input(), phase);
            assert_eq!(
                stringify(&update_json(update.as_ref())),
                stringify(expected),
                "{}",
                case.name
            );
        }
    }
}

#[test]
fn a_subagents_calls_and_asks_name_it() {
    load("codex/session.subagent").check_values(|case| {
        let input: Value = case.input();
        let from = |name| input.get(name).cloned();
        let shown = if let Some(request) = from("request") {
            let request: RequestPermissionRequest = serde_json::from_value(request).unwrap();
            to_value(&codex_subagent_review(request, SUB.0, SUB.1))
        } else {
            let update: SessionUpdate = serde_json::from_value(from("update").unwrap()).unwrap();
            to_value(&codex_subagent_update(update, SUB.0, SUB.1))
        };
        Answer::Output(stringify(&shown))
    });
}

#[test]
fn a_shell_command_is_titled_by_what_it_runs() {
    load("codex/session.shell").check(|case| Answer::json(&strip_shell_prefix(&case.input::<String>())));
}

#[test]
fn plans_and_token_usage_are_checked_before_they_are_read() {
    load("codex/session.plan").check_values(|case| {
        let plan: Value = case.input();
        match codex_plan_problem(Some(&plan)) {
            Some(problem) => Answer::json(problem),
            None => Answer::json(&codex_plan_update(&plan)),
        }
    });
    load("codex/session.usage").check(|case| Answer::json(&codex_token_usage_problem(Some(&case.input()))));
    assert_eq!(codex_plan_problem(None), Some("a plan that is not a list"));
    assert_eq!(
        codex_token_usage_problem(None),
        Some("token usage without its total and last counts")
    );
}

#[test]
fn hook_runs_and_file_changes_become_agent_reports() {
    load("codex/session.hook").check_values(|case| {
        let report = codex_hook_run_report(&case.input());
        Answer::Output(stringify(&report.as_ref().map_or(Value::Null, report_json)))
    });
    load("codex/session.diffs").check_values(|case| {
        let input: Value = case.input();
        let reports = codex_file_diff_reports(&input["item"], text(&input, "turnId"));
        Answer::json(&reports.iter().map(report_json).collect::<Vec<_>>())
    });
}

#[test]
fn a_finished_turn_says_how_it_ended() {
    load("codex/session.stop").check(|case| {
        let input: Value = case.input();
        let limits: Vec<_> = input
            .get("limits")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|limits| merge_codex_rate_limits(None, limits))
            .collect();
        match codex_stop_reason("codex", &input["turn"], &limits) {
            Ok(reason) => Answer::json(&reason),
            Err(error) => failure(&error),
        }
    });
}

#[test]
fn a_review_target_is_checked() {
    load("codex/session.review").check(
        |case| match codex_review_target("codex", &case.input::<CodeReviewTarget>()) {
            Ok(target) => Answer::json(&target),
            Err(error) => failure(&error),
        },
    );
}

#[test]
fn a_command_step_runs_only_on_an_explicit_allow() {
    load("codex/session.command").check(|case| {
        let input: Value = case.input();
        let decision = text(&input, "decision").unwrap();
        let rule = input.get("rule").map(|rule| {
            let mut record = PermissionRuleRecord::new(match text(rule, "basis") {
                Some("rule") => PermissionBasis::Rule,
                _ => PermissionBasis::Default,
            });
            record.layer = match text(rule, "layer") {
                Some("config") => Some(PermissionRuleLayer::Config),
                Some("sidecar") => Some(PermissionRuleLayer::Sidecar),
                Some("default") => Some(PermissionRuleLayer::Default),
                _ => None,
            };
            record.judge = rule.get("judge").map(|_| PermissionRuleRecordJudge {
                verdict: "allow".to_owned(),
                rule_id: None,
                reason_code: None,
                judge_config_ref: None,
                kind: None,
                advisory: None,
            });
            record
        });
        Answer::json(&json!({
            "authority": command_step_authority(decision, rule.as_ref()).as_str(),
            "grantable": command_grantable(decision),
        }))
    });
    load("codex/session.answer").check(|case| Answer::json(&command_exec_answer_problem(&case.input())));
}

#[test]
fn guidance_and_refusals_are_worded_as_in_the_typescript() {
    load("codex/session.words").check(|case| {
        let input: Value = case.input();
        let note = text(&input, "note").unwrap();
        Answer::json(&[
            person_guidance(note),
            decline_note(text(&input, "title").unwrap(), note),
        ])
    });
    load("codex/session.override").check(|case| Answer::json(&is_codex_executor_override(&case.input::<String>())));
}

fn fork(input: &Value) -> CodexFork {
    let named = |name| text(input, name).unwrap().to_owned();
    CodexFork {
        session_id: named("sessionId"),
        at: named("at"),
        source_cwd: named("sourceCwd"),
        source_roots: serde_json::from_value(input["sourceRoots"].clone()).unwrap(),
        authorize: Rc::new(|_| Box::pin(async { Ok(()) })),
    }
}

#[test]
fn a_fork_orrery_cannot_open_is_refused_before_anything_starts() {
    load("codex/session.fork").check(|case| {
        let input: Value = case.input();
        let refusal = codex_fork_refusal(
            "codex",
            text(&input, "cwd").unwrap(),
            text(&input, "resumeThreadId"),
            &fork(&input),
        );
        Answer::json(&refusal.map(|error| json!([error.code().as_str(), error.message(), error.details()])))
    });
}

#[test]
fn a_refused_history_keeps_only_the_refusals_code() {
    local(async {
        let source = json!({ "sessionId": "s", "at": "t1", "sourceCwd": "/a", "sourceRoots": ["/a"] });
        for (error, cause) in [
            (
                OrreryError::new(ErrorCode::NotSupported, "secret text"),
                Some("NOT_SUPPORTED"),
            ),
            (OrreryError::plain("secret text"), None),
        ] {
            let mut fork = fork(&source);
            fork.authorize = Rc::new(move |boundary| {
                assert_eq!((boundary.session_id.as_str(), boundary.at.as_str()), ("s", "t1"));
                let error = error.clone();
                Box::pin(async move { Err(error) })
            });
            let refused = authorize_fork("codex", &fork).await.unwrap_err();
            assert!(!format!("{refused:?}").contains("secret"));
            assert_eq!(refused.detail("forkRefusal"), Some(&json!("history-authority")));
            assert_eq!(refused.detail("cause").and_then(Value::as_str), cause);
        }
    });
}

fn completed(item: Value) -> SessionUpdate {
    let mut whole = json!({ "id": "c1" });
    whole.as_object_mut().unwrap().extend(item.as_object().unwrap().clone());
    codex_item_update(&whole, CodexItemPhase::Completed).unwrap()
}

/// The event for a completed item, with a check that its loggable part holds nothing encoded.
fn event_of(item: Value) -> SessionUpdateEvent {
    let event = SessionUpdateEvent::new("s", completed(item), 1);
    let logged = stringify(&to_value(&event.summary));
    assert!(!logged.contains(PICTURE) && !logged.contains(SOUND), "{logged}");
    event
}

fn media(data: &str, media_type: &str) -> AgentMediaItem {
    AgentMediaItem {
        data: data.to_owned(),
        media_type: media_type.to_owned(),
        name: None,
    }
}

const PICTURE: &str = "Zmlyc3QgcGljdHVyZSBvZiBhbGw=";
const SOUND: &str = "YSByZWNvcmRpbmcgb2Ygc291bmRz";

// Pictures and recordings (#2536), from packages/agents/test/update-media-2536.test.ts.

#[test]
fn gives_the_pictures_an_mcp_tool_returned() {
    let image = json!({ "type": "image", "data": PICTURE, "mimeType": "image/png" });
    let event = event_of(json!({
        "type": "mcpToolCall",
        "status": "completed",
        "result": { "content": [{ "type": "text", "text": "shot" }, image], "structuredContent": null, "_meta": null },
    }));
    assert_eq!(*event.media, [media(PICTURE, "image/png")]);
    let result = event.summary.result.unwrap().text;
    assert!(result.contains("shot"), "{result}");
}

#[test]
fn gives_the_pictures_and_recordings_of_a_functions_output_and_nothing_else_of_it() {
    let event = event_of(json!({
        "type": "functionCallOutput",
        "name": "screenshot",
        "namespace": null,
        "output": [
            { "type": "input_text", "text": "kept out as before" },
            { "type": "input_image", "image_url": format!("data:image/png;base64,{PICTURE}") },
            { "type": "input_image", "file_id": "file_1" },
            { "type": "input_image", "image_url": "https://example.test/a.png?token=t" },
            null,
            { "type": "input_audio", "audio_url": format!("data:audio/mpeg;base64,{SOUND}") },
        ],
    }));
    assert_eq!(*event.media, [media(PICTURE, "image/png"), media(SOUND, "audio/mpeg")]);
    assert_eq!(
        event.summary.result.unwrap().text,
        r#"[{"type":"input_image","image_url":"[image]"},{"type":"input_audio","audio_url":"[audio]"}]"#
    );
    assert_eq!(
        stringify(&to_value(&completed(
            json!({ "type": "functionCallOutput", "output": "only text" })
        ))),
        r#"{"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"completed"}"#
    );
}

#[test]
fn gives_the_picture_codex_made_and_never_the_path_it_saved_it_to() {
    let event = event_of(json!({
        "type": "imageGeneration",
        "status": "completed",
        "result": PICTURE,
        "savedPath": "/home/someone/a.png",
    }));
    assert_eq!(*event.media, [media(PICTURE, "image/*")]);
    assert!(!stringify(&to_value(&event.summary)).contains("someone"));
    assert_eq!(
        stringify(&to_value(&completed(
            json!({ "type": "imageGeneration", "status": "failed", "result": "" })
        ))),
        r#"{"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"failed"}"#
    );
}

#[test]
fn names_a_viewed_picture_only_by_what_codex_calls_the_item() {
    let event = event_of(json!({ "type": "imageView", "path": "/home/someone/a.png" }));
    assert_eq!(event.summary.status.as_deref(), Some("completed"));
    assert!(event.media.is_empty());
}
