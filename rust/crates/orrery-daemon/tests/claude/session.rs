//! Turns of a session, and what lives longer than one: its transcript, its file checkpoints, its end.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{ErrorCode, JsonObject, Promise, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::model::SessionConfigOption;
use orrery_contracts::agents::{
    AgentSession, ConfigOptionValue, FileEditPhase, PromptOptions, SessionContinuity, SessionContinuityMode,
    SessionContinuityReason,
};
use orrery_core::util::hash::sha256_bytes;
use orrery_js::json::{Value, parse};
use orrery_model::agent::config_option_values;
use orrery_sys::crypto::random_uuid;
use orrery_testkit::until;
use pretty_assertions::assert_eq;

use crate::model::call;
use crate::place::{Updates, close, prompt, real, refusal, refused, says};

/// The id of the select option of this category.
fn option_of(session: &Rc<dyn AgentSession>, category: &str) -> Option<(String, Vec<String>)> {
    session.config_options().iter().find_map(|option| {
        let SessionConfigOption::Select(select) = option else {
            return None;
        };
        let values = config_option_values(option)
            .iter()
            .map(|value| value.value.clone())
            .collect();
        (select.category.as_deref() == Some(category)).then(|| (select.id.clone(), values))
    })
}

async fn choose(session: &Rc<dyn AgentSession>, id: &str, value: &str) {
    let value = ConfigOptionValue::Choice(value.to_owned());
    session.set_config_option(id, value).await.expect("the option set");
}

#[test]
fn runs_a_turn_and_a_chosen_model_and_effort_reach_what_claude_code_sends() {
    real(async |p| {
        let session = p.open(p.options(json!({}))).await;
        let updates = Updates::of(&session);
        let (model, offered) = option_of(&session, "model").expect("a choice of model");
        assert!(offered.contains(&"sonnet".to_owned()), "{offered:?}");

        assert_eq!(prompt(&session, "hello").await.stop_reason, StopReason::EndTurn);
        says(&updates.text(), "done");
        // The turn's usage, as the real Claude Code reports it, reaches the run (#1127).
        let raw = updates.raw();
        let at = raw
            .iter()
            .position(|raw| raw["sessionUpdate"] == "usage_update")
            .expect("its usage");
        assert!(raw[at]["used"].is_number(), "{}", raw[at]);
        assert!(raw[at]["size"].as_f64().unwrap() > 0.0, "{}", raw[at]);
        let said = updates.seen.borrow()[at].summary.text.clone().unwrap();
        says(&said, " context tokens used");

        let before = p.model.count();
        choose(&session, &model, "sonnet").await;
        let (effort, _) = option_of(&session, "thought_level").expect("a choice of effort");
        choose(&session, &effort, "low").await;
        assert_eq!(prompt(&session, "hello again").await.stop_reason, StopReason::EndTurn);
        let sent = p.model.requests.borrow()[before..].to_vec();
        assert!(!sent.is_empty());
        assert!(
            sent.iter()
                .all(|request| request["model"].as_str().unwrap().contains("sonnet"))
        );
        assert!(sent.iter().any(|request| request["output_config"]["effort"] == "low"));
        close(session).await;
    });
}

/// #1121.
#[test]
fn resumes_a_closed_sessions_transcript_and_refuses_a_required_resume_of_an_unknown_one() {
    real(async |p| {
        let first = p.open(p.options(json!({}))).await;
        let id = first.acp_session_id().to_owned();
        let turn = prompt(&first, "remember orrery-1121-alpha").await;
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        close(first).await;

        let continuity: Rc<RefCell<Vec<SessionContinuity>>> = Rc::default();
        let mut options = p.options(json!({}));
        options.resume_session_id = Some(id.clone());
        options.require_context_recovery = true;
        let heard = continuity.clone();
        options.on_session_continuity = Some(Rc::new(move |how| heard.borrow_mut().push(how)));
        let resumed = p.open(options).await;
        let loaded = SessionContinuity {
            mode: SessionContinuityMode::Loaded,
            reason: SessionContinuityReason::LoadSupported,
        };
        assert_eq!(*continuity.borrow(), [loaded]);
        assert_eq!(resumed.acp_session_id(), id);
        let before = p.model.count();
        let turn = prompt(&resumed, "and now orrery-1121-beta").await;
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        // The model sees the earlier turn before the new one.
        let sent = p.model.since(before);
        let (alpha, beta) = (sent.find("orrery-1121-alpha"), sent.find("orrery-1121-beta"));
        assert!(alpha.is_some() && alpha < beta, "{sent}");
        close(resumed).await;

        let mut options = p.options(json!({}));
        options.resume_session_id = Some(random_uuid());
        options.require_context_recovery = true;
        let refused = refused(p.try_open(options).await);
        assert!(refused.is(ErrorCode::AgentProtocol), "{refused:?}");
        let why = json!({ "contextRecoveryReason": "load-failed" });
        assert_eq!(refused.details().cloned().map(Value::Object), Some(why));
    });
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", sha256_bytes(bytes))
}

/// #1139.
#[test]
fn winds_claudes_edits_back_byte_for_byte_from_a_resumed_session_and_leaves_a_bash_commands_file() {
    real(async |p| {
        let spec = json!({
            "claudeCode": { "fileCheckpoints": "on" },
            "permissions": { "default": "allow", "rules": [] },
        });
        // CRLF, a tab, non-ASCII and no final newline: what a text round trip would change.
        let original = "line one\r\nna\u{ef}ve \u{2713}\tend";
        let edited = p.write("workspace/rewind-1139.txt", original);
        let shelled = p.at("workspace/rewind-1139-shell.txt");
        let session = p.open(p.options(spec.clone())).await;
        let step = random_uuid();
        let id = session.acp_session_id().to_owned();
        let checkpoints = session.file_checkpoints().expect("file checkpoints");
        assert_eq!(checkpoints.session_id(), id);
        let observed: Rc<RefCell<Vec<(FileEditPhase, String, String)>>> = Rc::default();
        let kept = observed.clone();
        let _observing = checkpoints.observe(Rc::new(move |edit| {
            kept.borrow_mut().push((edit.phase, edit.path, edit.digest));
            Promise::resolved(())
        }));
        let turn = async |text: String, checkpoint: String| {
            let options = PromptOptions {
                file_checkpoint: Some(checkpoint),
                ..PromptOptions::default()
            };
            session.prompt(text.into(), options).await.expect("a turn")
        };
        // Claude Code's Edit needs the file read first, in an earlier turn of the session.
        turn(call("Read", json!({ "file_path": edited })), random_uuid()).await;
        // The step: its first turn edits, a later one runs a command that writes another file.
        let edit = json!({ "file_path": edited, "old_string": "na\u{ef}ve", "new_string": "changed" });
        turn(call("Edit", edit), step.clone()).await;
        turn(crate::model::bash(&format!("printf shell > {shelled}")), random_uuid()).await;
        says(&p.read("workspace/rewind-1139.txt"), "changed");
        assert_eq!(p.read("workspace/rewind-1139-shell.txt"), "shell");
        // Claude Code's own hooks saw the Edit before and after it ran, and nothing of Bash.
        let changed = std::fs::read(&edited).unwrap();
        assert_eq!(
            *observed.borrow(),
            [
                (FileEditPhase::Before, edited.clone(), digest(original.as_bytes())),
                (FileEditPhase::After, edited.clone(), digest(&changed)),
            ]
        );
        close(session).await;

        // As a review does: Claude Code's session resumed, and nothing else.
        let mut options = p.options(spec);
        options.resume_session_id = Some(id);
        options.require_context_recovery = true;
        let rewinder = p.open(options).await;
        let checkpoints = rewinder.file_checkpoints().expect("file checkpoints");
        let preview = checkpoints.preview(&step).await.unwrap();
        assert!(preview.can_rewind, "{preview:?}");
        assert_eq!(preview.files, std::slice::from_ref(&edited));
        says(&p.read("workspace/rewind-1139.txt"), "changed");
        assert!(checkpoints.rewind(&step).await.unwrap().can_rewind);
        assert_eq!(std::fs::read(&edited).unwrap(), original.as_bytes());
        // No checkpoint holds what a command wrote.
        assert_eq!(p.read("workspace/rewind-1139-shell.txt"), "shell");
        assert!(!checkpoints.preview(&random_uuid()).await.unwrap().can_rewind);
        close(rewinder).await;
    });
}

/// #1137.
#[test]
fn asks_claude_code_for_a_typed_result_and_returns_its_answer_and_none_for_a_wrong_shape() {
    real(async |p| {
        let schema = json!({
            "type": "object",
            "properties": { "approve": { "type": "boolean" }, "reason": { "type": "string" } },
            "required": ["approve", "reason"],
            "additionalProperties": false,
        });
        let schema: JsonObject = schema.as_object().unwrap().clone();
        let mut options = p.options(json!({}));
        options.output_schema = Some(schema.clone());
        let session = p.open(options).await;
        assert!(session.structured_output());
        let review = async |answer: Value| {
            let options = PromptOptions {
                output_schema: Some(schema.clone()),
                ..PromptOptions::default()
            };
            let text = format!("Review it. {}", call("StructuredOutput", answer));
            session.prompt(text.into(), options).await.expect("a turn")
        };
        let before = p.model.count();
        let turn = review(json!({ "approve": true, "reason": "fine" })).await;
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        assert_eq!(
            parse(&turn.final_answer.expect("an answer")).unwrap(),
            json!({ "approve": true, "reason": "fine" })
        );
        // Claude Code offered the model its answer tool, carrying the schema.
        let offered = |request: &Value| {
            let tools = request["tools"].as_array().unwrap();
            tools.iter().any(|tool| tool["name"] == "StructuredOutput")
        };
        assert!(p.model.requests.borrow()[before..].iter().any(offered));
        // A prompt for another shape, or none, is refused before it reaches Claude.
        assert!(refusal(&session, "hello").await.is(ErrorCode::NotSupported));
        // An answer of the wrong shape: Claude Code refuses it and tells the model why, and no answer comes
        // back, which the engine fails as ARTIFACT_INVALID (typed-output-1172).
        let before = p.model.count();
        assert_eq!(review(json!({ "approve": "yes" })).await.final_answer, None);
        says(&p.model.since(before), "does not match required schema");
        close(session).await;
    });
}

/// The processes whose environment names this test's config directory: the session's Claude Code.
#[cfg(target_os = "linux")]
fn claude_pids(config: &str) -> Vec<u32> {
    let entries = std::fs::read_dir("/proc").unwrap().flatten();
    let pids = entries.filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok());
    pids.filter(|pid| {
        let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
        String::from_utf8_lossy(&environ).contains(config)
    })
    .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn cancels_a_turn_and_close_leaves_no_claude_code_behind() {
    real(async |p| {
        let session = p.open(p.options(json!({}))).await;
        let turn = {
            let session = session.clone();
            Promise::spawn(async move { session.prompt("SLOW".into(), PromptOptions::default()).await })
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while p.model.count() == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("a request of the turn");
        session.cancel().await.expect("a cancel");
        assert_eq!(turn.await.expect("a turn").stop_reason, StopReason::Cancelled);
        let pids = claude_pids(&p.at("claude-config"));
        assert!(!pids.is_empty());
        close(session).await;
        until(|| pids.iter().all(|pid| !orrery_sys::process::alive(*pid))).await;
    });
}
