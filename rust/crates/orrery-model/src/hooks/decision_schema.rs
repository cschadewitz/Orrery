//! Hooks (#1950, experimental flag `hooks`; docs/hooks.md): reading what a hook answered as its
//! event's decision object. The first problem is named as Zod names it.

use orrery_base::Json;
use orrery_js::string;

use super::decision::{HookDecisionObject, HookDecisionValue, hook_decision_order};
use super::events::HookEventName;
use super::issue_path::{PathIssue, PathSegment};
use super::limits::HOOK_LIMITS;

/// `hookDecisionSchema(event).safeParse(value)`: the decision `event` accepts, or every problem in Zod's order.
pub fn parse_hook_decision(event: HookEventName, value: &Json) -> Result<HookDecisionObject, Vec<PathIssue>> {
    let Json::Object(object) = value else {
        return Err(vec![issue(
            None,
            format!("Invalid input: expected object, received {}", kind(value)),
        )]);
    };
    let mut issues = Vec::new();
    // A field of the wrong type stops the checks over the whole object; a bound or an unknown key does not.
    let mut aborted = false;
    let mut decision = HookDecisionObject::default();

    if let Some(value) = object.get("decision") {
        let order = hook_decision_order(event);
        match value
            .as_str()
            .and_then(HookDecisionValue::parse)
            .filter(|wanted| order.contains(wanted))
        {
            Some(wanted) => decision.decision = Some(wanted),
            None => {
                aborted = true;
                issues.push(issue(Some("decision"), not_an_option(order)));
            }
        }
    }
    decision.reason = text(
        object.get("reason"),
        "reason",
        Some(HOOK_LIMITS.reason_chars),
        &mut issues,
        &mut aborted,
    );
    if event == HookEventName::PromptPre {
        decision.context = text(object.get("context"), "context", None, &mut issues, &mut aborted);
        if decision
            .context
            .as_ref()
            .is_some_and(|context| string::byte_len(context) > HOOK_LIMITS.context_bytes)
        {
            issues.push(issue(
                Some("context"),
                format!("context is at most {} bytes of UTF-8", HOOK_LIMITS.context_bytes),
            ));
        }
    }
    if event == HookEventName::PermissionRequest {
        decision.note = text(
            object.get("note"),
            "note",
            Some(HOOK_LIMITS.note_chars),
            &mut issues,
            &mut aborted,
        );
    }

    let known = |key: &str| match key {
        "decision" | "reason" => true,
        "context" => event == HookEventName::PromptPre,
        "note" => event == HookEventName::PermissionRequest,
        _ => false,
    };
    let unknown: Vec<String> = object
        .keys()
        .filter(|key| !known(key))
        .map(|key| format!("\"{key}\""))
        .collect();
    if !unknown.is_empty() {
        let keys = if unknown.len() == 1 { "key" } else { "keys" };
        issues.push(issue(None, format!("Unrecognized {keys}: {}", unknown.join(", "))));
    }
    if !aborted
        && event == HookEventName::StepCompleting
        && decision.decision == Some(HookDecisionValue::Retry)
        && string::trim(decision.reason.as_deref().unwrap_or_default()).is_empty()
    {
        issues.push(issue(
            Some("reason"),
            "a retry needs a reason: it becomes the follow-up prompt".to_owned(),
        ));
    }
    if issues.is_empty() { Ok(decision) } else { Err(issues) }
}

fn issue(field: Option<&str>, message: String) -> PathIssue {
    PathIssue {
        path: field.map(PathSegment::from).into_iter().collect(),
        message,
    }
}

fn text(
    value: Option<&Json>,
    field: &str,
    max: Option<usize>,
    issues: &mut Vec<PathIssue>,
    aborted: &mut bool,
) -> Option<String> {
    match value? {
        Json::String(text) => {
            if let Some(max) = max.filter(|max| string::code_point_len(text) > *max) {
                issues.push(issue(
                    Some(field),
                    format!("Too big: expected string to have <={max} characters"),
                ));
            }
            Some(text.clone())
        }
        other => {
            *aborted = true;
            issues.push(issue(
                Some(field),
                format!("Invalid input: expected string, received {}", kind(other)),
            ));
            None
        }
    }
}

fn not_an_option(order: &[HookDecisionValue]) -> String {
    match order {
        [only] => format!("Invalid input: expected \"{only}\""),
        _ => {
            let options: Vec<String> = order.iter().map(|value| format!("\"{value}\"")).collect();
            format!("Invalid option: expected one of {}", options.join("|"))
        }
    }
}

fn kind(value: &Json) -> &'static str {
    match value {
        Json::Null => "null",
        Json::Bool(_) => "boolean",
        Json::Number(_) => "number",
        Json::String(_) => "string",
        Json::Array(_) => "array",
        Json::Object(_) => "object",
    }
}
