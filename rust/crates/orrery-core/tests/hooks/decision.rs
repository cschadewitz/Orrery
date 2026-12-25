//! What a hook may answer, and what redaction leaves of a value, against what the TypeScript answers
//! (`rust/vectors/hooks/decision`).

use orrery_base::{Json, json};
use orrery_core::hooks::*;
use orrery_js::json::{stringify, to_value};
use orrery_model::redact::redact_secret_values;
use orrery_vectors::{Answer, load};

#[test]
fn an_answer_is_read_as_its_events_schema_reads_it() {
    load("hooks/decision.decision").check(|case| {
        let input: Json = case.input();
        let event = HookEventName::parse(input["event"].as_str().unwrap()).unwrap();
        Answer::Output(stringify(&match parse_hook_decision(event, &input["value"]) {
            Ok(decision) => json!({ "data": to_value(&decision) }),
            Err(issues) => {
                let issues: Vec<Json> = issues
                    .iter()
                    .map(|issue| {
                        let path: Vec<String> = issue.path.iter().map(ToString::to_string).collect();
                        json!({ "path": path, "message": issue.message })
                    })
                    .collect();
                json!({ "issues": issues })
            }
        }))
    });
}

#[test]
fn secret_values_are_replaced_in_every_encoding() {
    load("hooks/decision.redact").check(|case| {
        let input: Json = case.input();
        let secrets = input["secrets"].as_array().unwrap();
        Answer::Output(stringify(&redact_secret_values(
            &input["value"],
            secrets.iter().map(|secret| secret.as_str().unwrap()),
        )))
    });
}

#[test]
fn what_is_said_while_hooks_are_off() {
    load("hooks/decision.messages").check(|_| Answer::json(&[HOOKS_OFF_MESSAGE, HOOKS_FLAG_OFF_MESSAGE]));
}

#[test]
fn a_command_handler_is_held_to_its_schemas_rules() {
    load("hooks/command_handler.issues").check(|case| {
        let handler: HookCommandHandler = case.input();
        let issues: Vec<Json> = hook_command_handler_issues(&handler)
            .iter()
            .map(|issue| {
                let path: Vec<Json> = issue
                    .path
                    .iter()
                    .map(|segment| match segment {
                        PathSegment::Key(key) => json!(key),
                        PathSegment::Index(index) => json!(index),
                    })
                    .collect();
                json!({ "path": path, "message": issue.message })
            })
            .collect();
        Answer::Output(stringify(&json!(issues)))
    });
}
