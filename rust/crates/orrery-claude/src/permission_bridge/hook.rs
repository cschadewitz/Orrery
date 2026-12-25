//! The `PreToolUse` hook: every call Claude makes, decided ahead of Claude's own rules.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use orrery_base::{AbortSignal, Result, json};
use orrery_guards::permissions::{existing_directory_within, permission_rule_record, with_hooks};
use orrery_guards::policy_call::PolicyCall;
use orrery_guards::tool_hooks::gate_tool_pre;
use orrery_model::PermissionDecision;
use orrery_model::permission::{PermissionBasis, PermissionExplanation};
use orrery_model::{HookTelemetryDecision, HookTelemetryLine};
use serde_json::Value;

use super::{
    CLAUDE_SDK_SEARCH_TOOLS, CLAUDE_STRUCTURED_OUTPUT_TOOL, ClaudeSdkPermissionBridge, STATE_ONLY_TOOLS,
    WorkspaceScope, as_input, denials, exact_input,
};
use crate::adapter::HookCallback;
use crate::js::text_of;
use crate::questions::CLAUDE_ASK_USER_QUESTION;

/// The hook's answer, and what the telemetry line says it decided and why.
struct Gated {
    out: Value,
    decision: HookTelemetryDecision,
    rule: &'static str,
    call: PolicyCall,
}

fn deny(reason: &str) -> Value {
    decided("deny", reason)
}

fn ask_claude(reason: &str) -> Value {
    decided("ask", reason)
}

fn decided(decision: &str, reason: &str) -> Value {
    json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": decision,
            "permissionDecisionReason": reason,
        },
    })
}

impl ClaudeSdkPermissionBridge {
    pub fn pre_tool_use_hook(self: &Rc<Self>) -> HookCallback {
        let bridge = self.clone();
        Rc::new(move |input, _tool_use_id, _signal: AbortSignal| {
            let bridge = bridge.clone();
            Box::pin(async move { bridge.pre_tool_use(&input).await })
        })
    }

    /// Every failure on the way to a verdict is an explicit deny: a rejected callback is not one
    /// (#1306 review), and nothing here relies on how the SDK treats it.
    pub async fn pre_tool_use(self: &Rc<Self>, input: &Value) -> Value {
        if text_of(input.get("hook_event_name")) != Some("PreToolUse") {
            return json!({});
        }
        let started = Instant::now();
        let at = orrery_js::date::now_iso();
        let (gated, out) = match self.gate(input).await {
            Ok(gated) => (Some((gated.decision, gated.rule, gated.call)), gated.out),
            Err(error) => {
                let message = "Orrery could not decide a Claude tool call; denying it";
                self.o
                    .logger
                    .warn(message, json!({ "error": error.name().unwrap_or("unknown") }));
                (None, deny(denials::FAILED))
            }
        };
        // The answer is settled; recording is beside it and can never replace it.
        if let Some(heard) = &self.o.on_tool_call_telemetry {
            heard(telemetry_line(
                input,
                gated,
                at,
                started.elapsed().as_secs_f64() * 1000.0,
            ));
        }
        out
    }

    async fn gate(self: &Rc<Self>, input: &Value) -> Result<Gated> {
        use HookTelemetryDecision::{Allow, Ask, Deny};

        let tool_name = text_of(input.get("tool_name")).unwrap_or_default();
        let tool_input = input.get("tool_input");
        let call = self.describe(tool_name, tool_input)?;
        let tool_use_id = text_of(input.get("tool_use_id")).filter(|id| !id.is_empty());
        let gated = |out: Value, decision, rule| {
            Ok(Gated {
                out,
                decision,
                rule,
                call: call.clone(),
            })
        };
        // A tool-only session (#1904): no tool but its own runs, whatever would decide it below.
        if self.is_tool_only_breach(tool_name) {
            self.record(&call, tool_use_id, "gate:deny:tool-only", None);
            return gated(deny(denials::TOOL_ONLY), Deny, "tool-only");
        }
        // Which role subagent makes this call (#1141), settled first so every record names it.
        let role = self.role_of(input.get("agent_id"), input.get("agent_type"));
        self.bind(tool_use_id, role.as_ref());
        // A host grant that no longer holds stops the session (#1150): nothing runs meanwhile.
        if !self.check_host_grants().await {
            self.record(&call, tool_use_id, "gate:deny:host-grant-revoked", None);
            return gated(deny(denials::HOST_GRANT_REVOKED), Deny, "host-grant-revoked");
        }
        if STATE_ONLY_TOOLS.contains(&tool_name) {
            return gated(json!({}), Allow, "state-only");
        }
        if self.o.typed_result && tool_name == CLAUDE_STRUCTURED_OUTPUT_TOOL {
            return gated(json!({}), Allow, "typed-result");
        }
        let no_turn = || {
            self.record(&call, tool_use_id, "gate:no-turn", None);
            gated(deny(denials::NO_TURN), Deny, "no-turn")
        };
        // Orrery's own tool (#1142) decides at run time what it does; outside a live turn it is
        // refused here.
        if self.o.orrery_tools.contains(tool_name) {
            if self.live_turn().is_none() {
                return no_turn();
            }
            return gated(json!({}), Allow, "orrery-tool");
        }
        // Claude's question (#1135) is a person's to answer, never the policy's: it goes to Claude's
        // ask, where `canUseTool` puts it to a person, in a live turn only.
        if tool_name == CLAUDE_ASK_USER_QUESTION {
            if self.live_turn().is_none() {
                return no_turn();
            }
            return gated(ask_claude("Orrery puts this question to a person."), Ask, "question");
        }
        if CLAUDE_SDK_SEARCH_TOOLS.contains(&tool_name) {
            self.record(&call, tool_use_id, "gate:deny:search", None);
            return gated(deny(denials::SEARCH), Deny, "search");
        }
        if self.unplain_path(&call) {
            self.record(&call, tool_use_id, "gate:deny:path-form", None);
            return gated(deny(denials::PATH_FORM), Deny, "path-form");
        }
        let Some(turn) = self.live_turn() else {
            return no_turn();
        };
        // Where the call runs is settled before the policy is read, for every call, so whatever the
        // policy says now or when Claude asks, a call outside the workspace is a person's to allow. A
        // rule is relative to the workspace: a call running somewhere else is not the call it granted.
        // A call that does not say where it runs is not known to run in the workspace.
        let inside = !self.o.remote_workspace
            && text_of(input.get("cwd"))
                .filter(|cwd| !cwd.is_empty())
                .is_some_and(|cwd| {
                    let mut roots = std::iter::once(&self.o.cwd).chain(&self.o.additional_directories);
                    roots.any(|root| existing_directory_within(cwd, root))
                });
        if let Some(id) = tool_use_id {
            self.workspace_scope.keep(|entry| entry.turn_id == turn.id);
            // Forgetting the oldest only makes its call a person's to decide.
            let entry = WorkspaceScope {
                turn_id: turn.id.clone(),
                tool: tool_name.to_owned(),
                input: exact_input(tool_input),
                inside,
            };
            self.workspace_scope.put(id, entry);
        }
        let turn_ended = || {
            self.record(&call, tool_use_id, "gate:turn-ended", None);
            gated(deny(denials::NO_TURN), Deny, "no-turn")
        };
        let seen = Cell::new(false);
        let explained = self.explain(&call, role.as_ref(), Some(&seen)).await?;
        if !self.turn_is(&turn.id) {
            return turn_ended();
        }
        let by_policy = if seen.get() { "sidecar-unreadable" } else { "policy" };
        let rule = permission_rule_record(&explained);
        if explained.decision == PermissionDecision::Deny {
            let (decision, reason, by) = if explained.basis == PermissionBasis::Protected {
                ("gate:deny:protected", denials::PROTECTED, "protected")
            } else {
                ("gate:deny", denials::POLICY, by_policy)
            };
            self.record(&call, tool_use_id, decision, Some(rule));
            return gated(deny(reason), Deny, by);
        }
        // The owner's `tool.pre` hooks (#1939): after the policy, on what it allowed or asks about (a
        // call outside the workspace is an ask), and only ever stricter.
        if self.o.tool_hooks.is_some() {
            let before = if explained.decision == PermissionDecision::Ask || !inside {
                PermissionDecision::Ask
            } else {
                PermissionDecision::Allow
            };
            let shown = PermissionExplanation {
                decision: before,
                ..explained.clone()
            };
            let hooks = self.o.tool_hooks.as_ref();
            let hooked = gate_tool_pre(hooks, shown, &call, tool_use_id, Some(&turn.signal)).await;
            if !self.turn_is(&turn.id) {
                return turn_ended();
            }
            if let Some(id) = tool_use_id {
                self.hooked.keep(|(turn_id, _)| *turn_id == turn.id);
                self.hooked.put(id, (turn.id.clone(), hooked.clone()));
            }
            let rule = with_hooks(rule, &hooked.hooks);
            match hooked.explained.decision {
                PermissionDecision::Deny => {
                    let decision = if hooked.failed {
                        "gate:deny:hook-failed"
                    } else {
                        "gate:deny:hook"
                    };
                    self.record(&call, tool_use_id, decision, Some(rule));
                    return gated(deny(&denials::hook_denial(&hooked.hooks)), Deny, "hook");
                }
                PermissionDecision::Ask if before == PermissionDecision::Allow => {
                    self.record(&call, tool_use_id, "gate:ask:hook", Some(rule));
                    let reason = "An owner's hook asks a person about this tool call.";
                    return gated(ask_claude(reason), Ask, "hook");
                }
                _ => {}
            }
        }
        // To Claude's ask, so `canUseTool` decides it: a call Claude would let through by itself still
        // reaches Orrery's answerer.
        if explained.decision == PermissionDecision::Ask {
            let reason = "Orrery's permission policy asks about this tool call.";
            return gated(ask_claude(reason), Ask, by_policy);
        }
        // Allowed, but running outside the workspace: asked about, as by the ACP route's hook.
        if !inside {
            self.record(&call, tool_use_id, "gate:ask:cwd-outside-workspace", None);
            let reason = "This tool call runs outside the run's workspace, so no workspace grant covers it.";
            return gated(ask_claude(reason), Ask, "cwd-outside-workspace");
        }
        // Allowed by Orrery: Claude's own check still runs, and any ask it makes comes to
        // `canUseTool`.
        gated(json!({}), Allow, "policy")
    }
}

/// The telemetry line for one call the hook decided, in the ACP route's hook's v1 shape
/// (`pre_tool_telemetry_line`): the tool, its id and input as Claude sent them, the kind, the hook's
/// title, the decision and its reason. A failure is `block`, `hook-error`.
fn telemetry_line(
    input: &Value,
    gated: Option<(HookTelemetryDecision, &'static str, PolicyCall)>,
    at: String,
    latency_ms: f64,
) -> HookTelemetryLine {
    let named = |key: &str| text_of(input.get(key)).filter(|text| !text.is_empty());
    let line = HookTelemetryLine {
        at,
        tool: named("tool_name").unwrap_or("(unreadable)").to_owned(),
        tool_use_id: named("tool_use_id").map(str::to_owned),
        kind: None,
        title: None,
        input: Some(as_input(input.get("tool_input")).into()),
        decision: HookTelemetryDecision::Block,
        rule: Some("hook-error".to_owned()),
        latency_ms,
        hook_error: Some("internal error".to_owned()),
    };
    let Some((decision, rule, call)) = gated else {
        return line;
    };
    // The hook's own form of the title, as the ACP route's hook records it (its deny and ask title
    // rules match it here too), so one call reads the same in telemetry on both routes.
    let title = call.title_forms.into_iter().next().unwrap_or(call.title);
    HookTelemetryLine {
        kind: Some(call.kind),
        title: Some(title),
        decision,
        rule: Some(rule.to_owned()),
        hook_error: None,
        ..line
    }
}
