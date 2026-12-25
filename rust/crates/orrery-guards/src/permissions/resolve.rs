//! One ask, from the policy to the answer the agent gets.

use std::rc::Rc;

use orrery_base::{AbortSignal, LocalBoxFuture, Result, finish};
use orrery_contracts::acp::{
    PermissionOption, PermissionOptionKind, RequestPermissionRequest, RequestPermissionResponse,
};
use orrery_model::permission::{JudgedDecision, PermissionBasis, PermissionExplanation};
use orrery_model::permission_types::PermissionDecision;
use serde_json::{Map, Value, json};

use super::{PermissionEvalContext, explain_permission};
use crate::judged_lane::JudgedLane;
use crate::policy_call::{PolicyCall, policy_call_from_acp};
use crate::shapes::{ToolHookEntry, ToolHookEntryDecision, ToolHooks};
use crate::tool_hooks::{ToolPreGated, gate_permission_request, gate_tool_pre, stricter_decision};

/// Asks a person: the chosen option's id, or `None` to cancel. The second argument is what the judged
/// lane said about this call, when it looked (#701): shown with the ask, never an answer.
pub type AskPermission =
    Rc<dyn Fn(RequestPermissionRequest, Option<JudgedDecision>) -> LocalBoxFuture<'static, Result<Option<String>>>>;

pub struct PermissionContext {
    /// The ask as a person is shown it, and the options an answer is picked from.
    pub request: RequestPermissionRequest,
    /// The call the policy decides, when the route mapped its own into the neutral shape: the
    /// Claude Agent SDK's `claude_tool_policy_call`, with its title forms and `approximate` mark
    /// (#1122), or the Codex app-server's asks, which keep context ACP cannot carry (#1155).
    /// Without it, `request` is mapped (`policy_call_from_acp`), as before. A route that passes both
    /// builds `request` from this call, so a person is shown the call that is decided.
    pub call: Option<PolicyCall>,
    /// Called for `ask`.
    pub ask: Option<AskPermission>,
    /// Passed through to `decide_permission`, so workspace-relative rules can resolve.
    pub scope: Option<PermissionEvalContext>,
    /// The exact invocation's lifetime; late answers cannot authorize a subsequent turn.
    pub signal: Option<AbortSignal>,
    /// The judged lane (#702), when this session has a judge. Without one, judged rules are not
    /// consulted and the typed rules decide alone.
    pub judged: Option<Rc<dyn JudgedLane>>,
    /// The owner's `tool.pre` and `permission.request` hooks (#1939, experimental flag `hooks`), asked
    /// after the policy and the judge, only when they did not deny, and only ever to make the decision
    /// stricter. Absent (the flag off, or no hooks), nothing changes.
    pub tool_hooks: Option<Rc<dyn ToolHooks>>,
    /// The route already asked `tool.pre` about this very call (the Claude Agent SDK's `PreToolUse`,
    /// the file gate, the MCP relay): its answer stands, the hooks are not asked again, and the
    /// decision is never weaker than it.
    pub tool_pre: Option<ToolPreGated>,
}

impl PermissionContext {
    /// `{ request }`, to be filled with what the route has.
    pub fn new(request: RequestPermissionRequest) -> Self {
        PermissionContext {
            request,
            call: None,
            ask: None,
            scope: None,
            signal: None,
            judged: None,
            tool_hooks: None,
            tool_pre: None,
        }
    }

    fn aborted(&self) -> bool {
        self.signal.as_ref().is_some_and(AbortSignal::aborted)
    }
}

/// The `rule` of an `agent.permission` event.
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRuleRecord {
    pub basis: PermissionBasis,
    /// The hooks that made this decision stricter (#1939): ids and `ask` or `deny` only.
    pub hooks: Vec<ToolHookEntry>,
    pub layer: Option<&'static str>,
    pub index: Option<usize>,
    pub file: Option<usize>,
    pub capped: bool,
    pub judge: Option<JudgedRecord>,
}

/// What the event says about the judged lane (#702): the verdict, the reason code, which rule
/// allowed by its id (`config:3`) and which judge decided. Not the rule's revision, which is a
/// digest of its content, for the same reason the sidecar's is kept out (#702 review).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgedRecord {
    pub verdict: String,
    pub rule_id: Option<String>,
    pub reason_code: Option<String>,
    pub judge_config_ref: Option<String>,
    pub kind: Option<&'static str>,
    pub advisory: bool,
}

impl PermissionRuleRecord {
    /// The record as the event has it, its keys in the order they are written there.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("basis".into(), json!(self.basis.as_str()));
        if let Some(layer) = self.layer {
            out.insert("layer".into(), json!(layer));
        }
        if let Some(index) = self.index {
            out.insert("index".into(), json!(index));
        }
        if let Some(file) = self.file {
            out.insert("file".into(), json!(file));
        }
        if self.capped {
            out.insert("capped".into(), json!(true));
        }
        if let Some(judge) = &self.judge {
            let mut said = Map::new();
            said.insert("verdict".into(), json!(judge.verdict));
            for (key, value) in [
                ("ruleId", judge.rule_id.as_deref()),
                ("reasonCode", judge.reason_code.as_deref()),
                ("judgeConfigRef", judge.judge_config_ref.as_deref()),
                ("kind", judge.kind),
            ] {
                if let Some(value) = value {
                    said.insert(key.into(), json!(value));
                }
            }
            if judge.advisory {
                said.insert("advisory".into(), json!(true));
            }
            out.insert("judge".into(), Value::Object(said));
        }
        if !self.hooks.is_empty() {
            let hooks = self.hooks.iter().map(|hook| {
                let decision = match hook.decision {
                    ToolHookEntryDecision::Ask => "ask",
                    ToolHookEntryDecision::Deny => "deny",
                };
                json!({ "hookRef": hook.hook_ref, "hookId": hook.hook_id, "decision": decision })
            });
            out.insert("hooks".into(), hooks.collect());
        }
        Value::Object(out)
    }
}

/// The `rule` an `agent.permission` event records for an explanation (#702). It never includes
/// the sidecar `revision`: that is a deterministic digest of the whole permission file, and an
/// ordinary event would carry it into every reader and export of the run log, where it could
/// correlate one workspace's policy across runs (#702 review). The layer and index say which
/// rule decided without it; the exact revision stays in memory for owner-private audit data.
pub fn permission_rule_record(explained: &PermissionExplanation) -> PermissionRuleRecord {
    let origin = explained.origin.as_ref();
    let named = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    PermissionRuleRecord {
        basis: explained.basis,
        hooks: Vec::new(),
        layer: origin.map(|o| o.layer.as_str()),
        index: origin.map(|o| o.index),
        file: origin.and_then(|o| o.file),
        capped: origin.is_some_and(|o| o.capped),
        judge: explained.judged.as_ref().map(|judged| JudgedRecord {
            verdict: judged.verdict.clone(),
            rule_id: named(&judged.rule_id),
            reason_code: named(&judged.reason_code),
            judge_config_ref: named(&judged.judge_config_ref),
            kind: judged.kind.map(|kind| kind.as_str()),
            advisory: judged.advisory,
        }),
    }
}

/// `rule` with the hooks that made it stricter (#1939), when there are any.
#[must_use]
pub fn with_hooks(rule: PermissionRuleRecord, hooks: &[ToolHookEntry]) -> PermissionRuleRecord {
    if hooks.is_empty() {
        return rule;
    }
    PermissionRuleRecord {
        hooks: hooks.iter().take(8).cloned().collect(),
        ..rule
    }
}

/// The answer to one ask, and what the event log says about it.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPermission {
    pub response: RequestPermissionResponse,
    pub decision: String,
    pub rule: Option<PermissionRuleRecord>,
}

pub async fn resolve_permission(
    policy: &orrery_model::permission::PermissionPolicy,
    ctx: &PermissionContext,
) -> Result<ResolvedPermission> {
    let expired = |rule| ResolvedPermission {
        response: RequestPermissionResponse::cancelled(),
        decision: "ask:expired".to_owned(),
        rule,
    };
    if ctx.aborted() {
        return Ok(expired(None));
    }
    // The neutral call when the route mapped one (#1155); the ACP ask, mapped the same way, otherwise.
    let mapped;
    let decided = match &ctx.call {
        Some(call) => call,
        None => {
            mapped = policy_call_from_acp(&ctx.request);
            &mapped
        }
    };
    let scope = ctx.scope.as_ref();
    let explained = match &ctx.judged {
        Some(lane) => {
            let signal = ctx.signal.clone().unwrap_or_else(AbortSignal::never);
            lane.decide(policy, decided, scope, &signal, None).await?
        }
        None => explain_permission(policy, decided, scope),
    };
    // A judge may take a while: a turn that ended meanwhile is answered as expired, never allowed.
    if ctx.aborted() {
        return Ok(expired(Some(permission_rule_record(&explained))));
    }
    // The owner's `tool.pre` hooks (#1939): after the policy and the judge, never on a deny, only stricter.
    let gated = match &ctx.tool_pre {
        Some(earlier) => raised_by(explained, earlier),
        None => {
            let id = ctx.request.tool_call.tool_call_id();
            gate_tool_pre(ctx.tool_hooks.as_ref(), explained, decided, Some(id), ctx.signal.as_ref()).await
        }
    };
    let record = permission_rule_record(&gated.explained);
    if ctx.aborted() {
        return Ok(expired(Some(with_hooks(record, &gated.hooks))));
    }
    // What decided it travels with the answer (#702), so the event says which rule it was.
    let answered = answer_permission(&gated, decided, ctx).await?;
    let hooks: Vec<_> = gated.hooks.iter().cloned().chain(answered.hooks).collect();
    Ok(ResolvedPermission {
        response: answered.response,
        decision: answered.decision,
        rule: Some(with_hooks(record, &hooks)),
    })
}

/// `explained` made at least as strict as a `tool.pre` answer the route already had (#1939).
fn raised_by(explained: PermissionExplanation, earlier: &ToolPreGated) -> ToolPreGated {
    let decision = stricter_decision(explained.decision, earlier.explained.decision);
    if decision == explained.decision {
        return ToolPreGated::unchanged(explained);
    }
    ToolPreGated {
        before: explained.decision,
        explained: PermissionExplanation { decision, ..explained },
        hooks: earlier.hooks.clone(),
        failed: earlier.failed,
    }
}

struct Answered {
    response: RequestPermissionResponse,
    decision: String,
    hooks: Vec<ToolHookEntry>,
}

impl Answered {
    fn cancelled(decision: &str) -> Self {
        Answered {
            response: RequestPermissionResponse::cancelled(),
            decision: decision.to_owned(),
            hooks: Vec::new(),
        }
    }

    fn select(option: Option<&PermissionOption>, label: &str) -> Self {
        match option {
            Some(option) => Answered {
                response: RequestPermissionResponse::selected(&option.option_id),
                decision: label.to_owned(),
                hooks: Vec::new(),
            },
            None => Self::cancelled("cancelled"),
        }
    }
}

/// The first option of the first kind in `kinds` that is offered.
fn pick<'a>(options: &'a [PermissionOption], kinds: &[PermissionOptionKind]) -> Option<&'a PermissionOption> {
    kinds
        .iter()
        .find_map(|kind| options.iter().find(|option| option.kind == *kind))
}

const REJECTS: &[PermissionOptionKind] = &[PermissionOptionKind::RejectOnce, PermissionOptionKind::RejectAlways];

async fn answer_permission(gated: &ToolPreGated, decided: &PolicyCall, ctx: &PermissionContext) -> Result<Answered> {
    let explained = &gated.explained;
    let options = &ctx.request.options;
    match explained.decision {
        // Only a one-time option (#702). `allow_always` would have the *agent* remember the
        // grant and stop asking, so a rule that later expires, is removed or is narrowed would
        // never be consulted again for that tool: Orrery's own rule is the standing grant, and
        // the agent is told yes for this one call. An ask that offers no one-time allow is
        // refused and says why, rather than widened.
        PermissionDecision::Allow => Ok(match pick(options, &[PermissionOptionKind::AllowOnce]) {
            Some(once) => Answered::select(Some(once), "allow"),
            None => Answered::cancelled("allow:no-one-time-option"),
        }),
        PermissionDecision::Deny => {
            // A hook's deny (#1939) is said apart from the policy's, and a failed hook apart from both.
            let label = if explained.decision != gated.before {
                if gated.failed { "deny:hook-failed" } else { "deny:hook" }
            } else if explained.basis == PermissionBasis::Protected {
                "deny:protected"
            } else {
                "deny"
            };
            Ok(Answered::select(pick(options, REJECTS), label))
        }
        PermissionDecision::Ask => {
            // Nothing to ask through: the run has no human-input channel at all. Say so in the
            // decision rather than logging a bare "cancelled", because "the policy wanted a person
            // and there was none" is the one a person reading the log has to act on (#140).
            let Some(ask) = &ctx.ask else {
                return Ok(Answered::cancelled("ask:no-answerer"));
            };
            // The owner's `permission.request` hooks (#1939), before the ask reaches a person: a deny
            // refuses the call; anything else, a failure included, leaves the ask as it was.
            let request = gate_permission_request(
                ctx.tool_hooks.as_ref(),
                decided,
                Some(ctx.request.tool_call.tool_call_id()),
                explained.basis,
                options,
                ctx.signal.as_ref(),
            )
            .await;
            if ctx.aborted() {
                return Ok(Answered::cancelled("ask:expired"));
            }
            if request.denied {
                return Ok(Answered {
                    hooks: request.hooks,
                    ..Answered::select(pick(options, REJECTS), "deny:hook")
                });
            }
            let chosen = permission_while_live(ask, ctx, explained.judged.clone()).await?;
            if ctx.aborted() {
                return Ok(Answered::cancelled("ask:expired"));
            }
            let option = chosen.and_then(|chosen| options.iter().find(|o| !chosen.is_empty() && o.option_id == chosen));
            Ok(match option {
                Some(option) => Answered::select(Some(option), &format!("ask:{}", option.kind.as_str())),
                None => Answered::cancelled("ask:cancelled"),
            })
        }
    }
}

/// Release a dead callback even if its host never settles.
async fn permission_while_live(
    ask: &AskPermission,
    ctx: &PermissionContext,
    judged: Option<JudgedDecision>,
) -> Result<Option<String>> {
    let asked = finish(ask(ctx.request.clone(), judged));
    match &ctx.signal {
        None => asked.await,
        Some(signal) => signal.race(asked).await.unwrap_or(Ok(None)),
    }
}
