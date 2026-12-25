//! How Orrery's policy decides a call to one of its peer tools on a route that answers them in its
//! own process (#376; the Claude Agent SDK's `orrery` server, Codex app-server's `orrery` dynamic
//! tools), the same way the ACP relay decides `orrery-peers` (`memory_tool_decision`):
//!
//! - The call is decided as `orrery-peers: <tool>` of kind `other`, so one rule covers every route.
//! - The node's collaboration grant (under the owner's opt-in) stands in for the policy's default
//!   decision only. A rule that matches still decides: deny (or a protected location) refuses, ask
//!   puts this one call to a person as a one-time allow, and the policy is read again after the
//!   answer. Nothing a person answers here is remembered.
//! - Only in the live turn; each decision is recorded through `note`.
//!
//! Orrery's project memory tools (#1815, orrery-mcp's `memory_tools_in_process`) are decided the same
//! way, as `orrery-memory: <tool>` (`server`), with the owner's opt-in in the grant's place.
//!
//! From packages/agents/src/peer-tool-policy.ts.

use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortSignal, OrreryError, json};
use orrery_contracts::acp::{PermissionOption, PermissionOptionKind, RequestPermissionRequest, ToolCallUpdate};
use orrery_contracts::agents::{AskPermission, PermissionInvocation, PermissionRuleRecord};
use orrery_model::PermissionDecision;
use orrery_model::permission::{PermissionBasis, PermissionPolicy};
use orrery_sys::crypto::random_uuid;
use serde_json::Value;

use crate::judged_lane::ReloadPolicy;
use crate::permissions::{
    PermissionContext, PermissionEvalContext, explain_permission, permission_rule_record, resolve_permission,
};
use crate::policy_call::policy_call_from_acp;

/// Why a peer tool call was refused before it ran; each route says it in its own words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerToolPolicyRefusal {
    NoTurn,
    Failed,
    Denied,
    Protected,
    Declined,
    NoAnswerer,
    Unanswered,
    Changed,
}

impl PeerToolPolicyRefusal {
    /// `PEER_TOOL_POLICY_REFUSALS`: what the agent is told, the same on every in-process route.
    pub fn text(self) -> &'static str {
        match self {
            PeerToolPolicyRefusal::NoTurn => "Orrery answers its peer tools only during a live turn; nothing was done.",
            PeerToolPolicyRefusal::Failed => "Orrery could not decide this peer tool call; nothing was done.",
            PeerToolPolicyRefusal::Denied | PeerToolPolicyRefusal::Protected => {
                "Orrery's permission policy denies this peer tool call; nothing was done."
            }
            PeerToolPolicyRefusal::Declined => "The person declined this peer tool call; nothing was done.",
            PeerToolPolicyRefusal::NoAnswerer => {
                "Orrery's permission policy asks a person about this peer tool call, and nobody can answer in this \
                 run; nothing was done."
            }
            PeerToolPolicyRefusal::Unanswered => {
                "Nobody answered Orrery's ask about this peer tool call; nothing was done."
            }
            PeerToolPolicyRefusal::Changed => {
                "Orrery's permission policy denies this peer tool call now; nothing was done."
            }
        }
    }
}

/// The live turn a call belongs to.
#[derive(Clone)]
pub struct PeerToolTurn {
    pub id: String,
    pub signal: AbortSignal,
}

pub struct PeerToolPolicyOptions<'a> {
    /// Orrery's own server the tool is decided under: `orrery-peers`, or `orrery-memory`.
    pub server: &'a str,
    /// What the agent passed, for a person who is asked; `None`, the ask does not show it.
    pub raw_input: Option<&'a Value>,
    /// The peer tool's name (`peer_send`, …).
    pub tool: &'a str,
    /// The route's id for the call, for the ask and the record.
    pub tool_call_id: Option<&'a str>,
    pub session_id: &'a str,
    /// The policy as it is now, read again for every decision.
    pub policy: ReloadPolicy,
    pub scope: PermissionEvalContext,
    pub turn: PeerToolTurn,
    /// Whether that turn is still the session's live one.
    pub live: Rc<dyn Fn() -> bool>,
    /// Who answers an ask; without one, nobody, and a rule that asks refuses.
    pub ask: Option<AskPermission>,
    /// A host that cannot hold or record an ask fails the turn.
    pub on_ask_failed: Option<Rc<dyn Fn(&str, &OrreryError)>>,
    /// Each decision, for the step's record: `orrery`, `orrery:denied`, `orrery:ask:allow_once`, …
    pub note: &'a dyn Fn(String, Option<PermissionRuleRecord>),
}

/// A call's signal on an in-process route: it ends with `signal` (the turn, the request) or at the
/// server's own deadline (`timeout_ms`, above the longest `inbox_wait`), as the relay bounds it.
pub fn bounded_peer_signal(signal: &AbortSignal, timeout_ms: Option<u64>) -> AbortSignal {
    match timeout_ms {
        Some(ms) => AbortSignal::any([signal, &AbortSignal::timeout(Duration::from_millis(ms))]),
        None => signal.clone(),
    }
}

/// The title a call to one of Orrery's own servers' tools is decided under, on every route.
pub fn peer_tool_policy_title(tool: &str, server: &str) -> String {
    format!("{server}: {tool}")
}

/// Decide one peer (or memory) tool call: allowed, or the reason it was refused.
pub async fn decide_peer_tool_call(o: PeerToolPolicyOptions<'_>) -> Result<(), PeerToolPolicyRefusal> {
    use PeerToolPolicyRefusal as Refusal;

    let refuse = |decision: &str, refusal: Refusal, rule: Option<PermissionRuleRecord>| {
        (o.note)(format!("orrery:{decision}"), rule);
        Err(refusal)
    };
    let live = || (o.live)();
    let tool_call = |options: Vec<PermissionOption>| {
        let id = o
            .tool_call_id
            .map_or_else(|| format!("{}-{}", o.server, random_uuid()), str::to_owned);
        let mut call = ToolCallUpdate::new(id)
            .with("title", peer_tool_policy_title(o.tool, o.server))
            .with("kind", "other")
            .with("locations", json!([]));
        if let Some(input) = o.raw_input {
            call = call.with("rawInput", input.clone());
        }
        RequestPermissionRequest::new(o.session_id, call, options)
    };
    let explain = |policy: &PermissionPolicy| {
        let call = policy_call_from_acp(&tool_call(Vec::new()));
        explain_permission(policy, &call, Some(&o.scope))
    };
    if !live() {
        return refuse("no-turn", Refusal::NoTurn, None);
    }
    let Ok(loaded) = (o.policy)().await else {
        return refuse("failed", Refusal::Failed, None);
    };
    if !live() {
        return refuse("turn-ended", Refusal::NoTurn, None);
    }
    let explained = explain(&loaded);
    let rule = Some(permission_rule_record(&explained));
    // The grant stands in for the default only; a matching rule's allow is an allow too.
    if explained.basis == PermissionBasis::Default || explained.decision == PermissionDecision::Allow {
        (o.note)("orrery".to_owned(), rule);
        return Ok(());
    }
    if explained.decision != PermissionDecision::Ask {
        return if explained.basis == PermissionBasis::Protected {
            refuse("deny:protected", Refusal::Protected, rule)
        } else {
            refuse("denied", Refusal::Denied, rule)
        };
    }
    let invocation = PermissionInvocation {
        session_id: o.session_id.to_owned(),
        turn_id: o.turn.id.clone(),
        invocation_id: random_uuid(),
        signal: o.turn.signal.clone(),
        on_answer_note: None,
        on_note: None,
    };
    // One-time options only: nothing a person answers here is remembered.
    let mut ctx = PermissionContext::new(tool_call(vec![
        PermissionOption::new("allow", "Allow once", PermissionOptionKind::AllowOnce),
        PermissionOption::new("reject", "Reject", PermissionOptionKind::RejectOnce),
    ]));
    ctx.signal = Some(o.turn.signal.clone());
    ctx.scope = Some(o.scope.clone());
    ctx.ask = o.ask.clone().map(|ask| -> crate::permissions::AskPermission {
        let (live, failed, turn_id) = (o.live.clone(), o.on_ask_failed.clone(), o.turn.id.clone());
        Rc::new(move |request, _judged| {
            let answer = ask(request, Some(invocation.clone()), None);
            let (live, failed, turn_id) = (live.clone(), failed.clone(), turn_id.clone());
            Box::pin(async move {
                let answer = answer.await;
                if let (Err(error), Some(failed), true) = (&answer, failed, live()) {
                    failed(&turn_id, error);
                }
                answer
            })
        })
    });
    let Ok(asked) = resolve_permission(&loaded, &ctx).await else {
        return refuse("ask:failed", Refusal::Failed, rule);
    };
    if !live() {
        return refuse(&format!("{}:turn-ended", asked.decision), Refusal::NoTurn, rule);
    }
    if asked.decision != "ask:allow_once" {
        let refusal = match asked.decision.as_str() {
            "ask:no-answerer" => Refusal::NoAnswerer,
            decision if decision.starts_with("ask:reject") => Refusal::Declined,
            decision if decision.starts_with("deny") => Refusal::Denied,
            _ => Refusal::Unanswered,
        };
        return refuse(&asked.decision, refusal, asked.rule.or(rule));
    }
    // The wait may have been long: the policy again, and the turn must still be live.
    let Ok(after) = (o.policy)().await else {
        return refuse("ask:allow_once:failed", Refusal::Failed, rule);
    };
    let now = explain(&after);
    if now.decision == PermissionDecision::Deny {
        let rule = Some(permission_rule_record(&now));
        return refuse("ask:allow_once:denied-since", Refusal::Changed, rule);
    }
    if !live() {
        return refuse("ask:allow_once:turn-ended", Refusal::NoTurn, rule);
    }
    (o.note)("orrery:ask:allow_once".to_owned(), rule);
    Ok(())
}
