//! The standing rule an "always" answer to a permission ask would write, and the reference
//! that binds a save to the preview a person saw (#702).
//!
//! `inputs.list` shows the preview (`OpenInputView.standing`) and `inputs.answer` must save
//! exactly that or nothing. So the preview carries a `ref`: a sha256 over the exact request,
//! the direction, the agent the rule is written for and the normalised rules. The answer sends
//! it back, and the daemon derives the rule again from the same recorded tool call and run
//! workspace and refuses (`CONFIG_STALE`, before anything is answered or written) when the
//! two no longer agree, so the person reviews again. Both sides call this one function, so the
//! preview and the check cannot drift.

use orrery_js::json;
use orrery_model::command_words::{broader_command_patterns, command_text_of, mcp_tool_claim_of};
use orrery_model::permission::{PermissionRequestFacts, derive_permission_rules};
use orrery_model::{
    HumanInputRequest, HumanInputRequestKind, PermissionDecision, PermissionRule, PermissionRuleMatch, ToolKind,
};
use orrery_protocol::{
    AlwaysDecisionDecision, StandingRulePreview, StandingRulePreviewRefused, StandingRulePreviewRefusedRefused,
    StandingRulePreviewRules, StandingRulePreviewRulesBroader,
};
use orrery_sys::crypto::sha256_hex;
use serde_json::{Map, Value, json};

/// One direction's preview, with the binding reference when there are rules to save.
/// `workspace_cwd` is the run's (`Run.workspace.cwd`).
pub fn standing_rule_preview(
    request: &HumanInputRequest,
    workspace_cwd: &str,
    agent_id: &str,
    decision: AlwaysDecisionDecision,
) -> Option<StandingRulePreview> {
    if request.kind != HumanInputRequestKind::Permission {
        return None;
    }
    let nothing = Map::new();
    let call = match request.context.get("toolCall")? {
        Value::Object(call) => call,
        // A list is an object to JavaScript, with none of these fields.
        Value::Array(_) => &nothing,
        _ => return None,
    };
    let kind = call.get("kind").and_then(Value::as_str);
    let title = call.get("title").and_then(Value::as_str);
    let locations = call.get("locations").and_then(Value::as_array);
    let paths: Vec<String> = locations
        .into_iter()
        .flatten()
        .filter_map(|location| Some(location.get("path")?.as_str()?.to_owned()))
        .collect();
    // An MCP tool the agent claims is never offered as a standing allow (#1021), and a
    // standing deny names it as `server: tool`.
    let claim = mcp_tool_claim_of(call.get("_meta"));
    let command = (kind == Some("execute"))
        .then(|| command_text_of(title, call.get("rawInput")))
        .flatten();
    let facts = PermissionRequestFacts {
        kind,
        title,
        command: command.as_deref(),
        paths: &paths,
        workspace_cwd: Some(workspace_cwd),
        mcp_claim: claim.as_ref(),
    };
    let decided = match decision {
        AlwaysDecisionDecision::Allow => PermissionDecision::Allow,
        AlwaysDecisionDecision::Deny => PermissionDecision::Deny,
    };
    let rules = match derive_permission_rules(&facts, decided) {
        Ok(rules) => rules,
        Err(refused) => {
            return Some(StandingRulePreview::Refused(StandingRulePreviewRefused {
                refused: StandingRulePreviewRefusedRefused {
                    reason: refused.reason.as_str().to_owned(),
                    detail: refused.detail,
                },
            }));
        }
    };
    // Wider command patterns are offered only for a standing deny: a family rule refuses the
    // whole family, and an allow for one is refused anyway (`COMMAND_ALLOW_REFUSED`).
    let wider = command
        .filter(|_| decision == AlwaysDecisionDecision::Deny)
        .map(|command| broader_command_patterns(&command))
        .unwrap_or_default();
    let broader: Vec<_> = wider
        .into_iter()
        .map(|command| {
            let r#match = PermissionRuleMatch {
                kind: Some(ToolKind::Execute),
                command: Some(command),
                ..Default::default()
            };
            let rules = vec![PermissionRule {
                r#match,
                decision: decided,
            }];
            let r#ref = standing_rule_ref(request, agent_id, decision, &rules);
            StandingRulePreviewRulesBroader { rules, r#ref }
        })
        .collect();
    Some(StandingRulePreview::Rules(StandingRulePreviewRules {
        r#ref: standing_rule_ref(request, agent_id, decision, &rules),
        rules,
        broader: (!broader.is_empty()).then_some(broader),
    }))
}

/// The rules a save names, and whether they are wider than the call that was asked about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChosenRules {
    pub rules: Vec<PermissionRule>,
    pub broader: bool,
}

/// The rules a save names by its `previewRef`, or `None` when it names none of them.
pub fn chosen_standing_rules(preview: &StandingRulePreviewRules, reference: &str) -> Option<ChosenRules> {
    if preview.r#ref == reference {
        return Some(ChosenRules {
            rules: preview.rules.clone(),
            broader: false,
        });
    }
    let mut wider = preview.broader.iter().flatten();
    wider.find(|entry| entry.r#ref == reference).map(|entry| ChosenRules {
        rules: entry.rules.clone(),
        broader: true,
    })
}

/// The binding: exact request identity, direction, agent and the rules in a fixed key order.
fn standing_rule_ref(
    request: &HumanInputRequest,
    agent_id: &str,
    decision: AlwaysDecisionDecision,
    rules: &[PermissionRule],
) -> String {
    let normalized: Vec<Value> = rules
        .iter()
        .map(|rule| {
            let PermissionRuleMatch {
                kind,
                title_pattern,
                path,
                path_prefix,
                scope,
                command,
            } = &rule.r#match;
            json!([rule.decision, kind, title_pattern, path, path_prefix, scope, command])
        })
        .collect();
    let canonical = json::stringify(&json!([
        "orrery-standing-rule-v1",
        request.run_id,
        request.step_run_id,
        request.id,
        agent_id,
        decision,
        normalized,
    ]));
    format!("sha256:{}", sha256_hex(canonical))
}
