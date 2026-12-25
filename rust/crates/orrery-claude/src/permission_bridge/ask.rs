//! `canUseTool`: every ask Claude makes, answered by the policy as it is now and its people.

use std::rc::Rc;

use orrery_base::{AbortSignal, OrreryError, json};
use orrery_contracts::acp::{
    PermissionOption, PermissionOptionKind, RequestPermissionRequest, ToolCallContent, ToolCallUpdate,
};
use orrery_contracts::agents::{AboutElicitation, ElicitationAnswer, PermissionRuleRecord};
use orrery_guards::permissions::{PermissionContext, ResolvedPermission, permission_rule_record, resolve_permission};
use orrery_guards::policy_call::{PolicyCall, PolicyCaller};
use orrery_guards::tool_hooks::ToolPreGated;
use orrery_js::string::len;
use orrery_model::PermissionDecision;
use orrery_model::permission::{PermissionBasis, PermissionExplanation, PermissionPolicy};
use serde_json::{Map, Value};

use super::advice::{Ask, plan_of};
use super::hosts::CLAUDE_SANDBOX_NETWORK_ASK;
use super::mcp::McpGrant;
use super::{
    AnswerNote, Asking, CLAUDE_PLAN_REVIEW_LIMIT, CLAUDE_SDK_SEARCH_TOOLS, CLAUDE_SDK_UNATTRIBUTED, ClaudeSdkLiveTurn,
    ClaudeSdkPermissionBridge, ClaudeSdkSubagentPolicy, Held, as_input, declined_with, denials, exact_input,
    mcp_tool_name, without_allows,
};
use crate::adapter::CanUseTool;
use crate::config_options::claude_label;
use crate::js::text_of;
use crate::questions::{CLAUDE_ASK_USER_QUESTION, answered_ask_user_question, ask_user_question_form};

const MAX_CONTEXT: usize = 300;

/// One ask, as each of its deciders answers it.
pub(super) struct Refuse<'a> {
    pub bridge: &'a ClaudeSdkPermissionBridge,
    pub call: &'a PolicyCall,
    pub tool_use_id: &'a str,
}

impl Refuse<'_> {
    /// Denies the ask, recorded as `decision`.
    pub fn deny(&self, decision: impl Into<String>, message: &str, rule: Option<PermissionRuleRecord>) -> Value {
        self.record(decision, rule);
        denied(self.tool_use_id, message)
    }

    /// Denies the ask and stops Claude's turn.
    pub fn interrupt(&self, decision: impl Into<String>, message: &str, rule: Option<PermissionRuleRecord>) -> Value {
        self.record(decision, rule);
        json!({ "behavior": "deny", "message": message, "interrupt": true, "toolUseID": self.tool_use_id })
    }

    /// This call only. No `updatedPermissions`: Claude remembers nothing, and asks again.
    pub fn allow(&self, input: impl Into<Value>) -> Value {
        json!({ "behavior": "allow", "updatedInput": input.into(), "toolUseID": self.tool_use_id })
    }

    pub fn record(&self, decision: impl Into<String>, rule: Option<PermissionRuleRecord>) {
        self.bridge.record(self.call, Some(self.tool_use_id), decision, rule);
    }
}

/// Why an ask has no answer.
enum Unresolved {
    /// The rules of the session agent, or of a role the call is held to, deny it.
    Denied(Box<PermissionExplanation>),
    Failed,
}

impl From<OrreryError> for Unresolved {
    fn from(_: OrreryError) -> Self {
        Self::Failed
    }
}

fn denied(tool_use_id: &str, message: &str) -> Value {
    json!({ "behavior": "deny", "message": message, "toolUseID": tool_use_id })
}

impl ClaudeSdkPermissionBridge {
    pub fn can_use_tool_callback(self: &Rc<Self>) -> CanUseTool {
        let bridge = self.clone();
        Rc::new(move |tool_name, tool_input, context, signal| {
            let bridge = bridge.clone();
            Box::pin(async move { bridge.can_use_tool(&tool_name, &tool_input, &context, &signal).await })
        })
    }

    pub async fn can_use_tool(
        self: &Rc<Self>,
        tool_name: &str,
        tool_input: &Value,
        context: &Value,
        signal: &AbortSignal,
    ) -> Value {
        match self.answer(tool_name, tool_input, context, signal).await {
            Ok(answer) => answer,
            Err(error) => {
                let message = "Orrery could not answer a Claude permission ask; denying it";
                self.o
                    .logger
                    .warn(message, json!({ "error": error.name().unwrap_or("unknown") }));
                denied(text_of(context.get("toolUseID")).unwrap_or_default(), denials::FAILED)
            }
        }
    }

    async fn answer(
        self: &Rc<Self>,
        tool_name: &str,
        tool_input: &Value,
        context: &Value,
        signal: &AbortSignal,
    ) -> orrery_base::Result<Value> {
        let tool_use_id = text_of(context.get("toolUseID")).unwrap_or_default();
        // Taken before anything is awaited, so no other ask for this use can draw on it.
        let place = self.workspace_scope.take(tool_use_id);
        // What the owner's hooks said about this very call in `PreToolUse` (#1939), taken once like
        // `place`.
        let hooked = self.hooked.take(tool_use_id);
        let parent = (self.o.parent_of)(tool_use_id);
        let role = self.caller_of(tool_use_id, context);
        self.bind(Some(tool_use_id).filter(|id| !id.is_empty()), role.as_ref());
        let mut call = self.describe(tool_name, Some(tool_input))?;
        call.caller = parent
            .filter(|id| !id.is_empty())
            .map(|parent_tool_call_id| PolicyCaller { parent_tool_call_id });
        call.reason = claude_label(context.get("decisionReason"), MAX_CONTEXT);
        let refuse = Refuse {
            bridge: self,
            call: &call,
            tool_use_id,
        };
        // A tool-only session (#1904): no tool but its own runs, a sandbox's host ask included.
        if self.is_tool_only_breach(tool_name) {
            return Ok(refuse.deny("ask:deny:tool-only", denials::TOOL_ONLY, None));
        }
        if !self.check_host_grants().await {
            return Ok(refuse.interrupt("ask:deny:host-grant-revoked", denials::HOST_GRANT_REVOKED, None));
        }
        if CLAUDE_SDK_SEARCH_TOOLS.contains(&tool_name) {
            return Ok(refuse.deny("ask:deny:search", denials::SEARCH, None));
        }
        if self.unplain_path(&call) {
            return Ok(refuse.deny("ask:deny:path-form", denials::PATH_FORM, None));
        }
        // A grant for the whole Claude session, the judge's or a person's (#1150); see `hosts`.
        if tool_name == CLAUDE_SANDBOX_NETWORK_ASK {
            return self.sandbox_host_ask(tool_input, signal, &refuse).await;
        }
        let Some(turn) = self.live_turn().filter(|_| !signal.aborted()) else {
            return Ok(refuse.deny("ask:no-turn", denials::NO_TURN, None));
        };
        if tool_name == CLAUDE_ASK_USER_QUESTION {
            return self.question(tool_input, &turn, signal, &refuse).await;
        }
        // Orrery's own tool (#1142): this call only, and the tool decides what it does when it runs.
        if self.o.orrery_tools.contains(tool_name) {
            refuse.record("orrery-tool", None);
            return Ok(refuse.allow(as_input(Some(tool_input))));
        }
        // Before any rule or person: a plan nobody could read whole is not approved by anyone.
        if plan_of(Some(tool_name), tool_input).is_some_and(|plan| len(plan) > CLAUDE_PLAN_REVIEW_LIMIT) {
            return Ok(refuse.deny("plan:too-long", denials::PLAN_TOO_LONG, None));
        }
        let asking = self.asking(&turn, signal);
        let live = || (asking.live)();
        // Unless the hook saw this very call inside the workspace in this turn, no rule's allow covers
        // it: a person decides.
        let inside = place.as_ref().is_some_and(|place| {
            place.inside
                && place.turn_id == turn.id
                && place.tool == tool_name
                && place.input == exact_input(Some(tool_input))
        });
        let ask = Ask {
            tool_input,
            context,
            inside,
            outside: place.is_some_and(|place| !place.inside),
            turn: &turn,
        };
        // What the hooks answered from `PreToolUse` for this turn's call stands; without one they are
        // asked here (#1939).
        let tool_pre = hooked
            .filter(|(turn_id, _)| *turn_id == turn.id)
            .map(|(_, gated)| gated);
        let answer_note = AnswerNote::default();
        let resolved = self.resolve_ask(&refuse, &ask, role.as_ref(), &asking, tool_pre, &answer_note);
        let ResolvedPermission { decision, rule, .. } = match resolved.await {
            Ok(resolved) => resolved,
            // What the session agent denies is refused, whatever the role's rules say.
            Err(Unresolved::Denied(own)) => {
                let rule = Some(permission_rule_record(&own));
                return Ok(if own.basis == PermissionBasis::Protected {
                    refuse.deny("deny:protected", denials::PROTECTED, rule)
                } else {
                    refuse.deny("deny", denials::POLICY, rule)
                });
            }
            Err(Unresolved::Failed) if live() => return Ok(refuse.deny("ask:failed", denials::FAILED, None)),
            Err(Unresolved::Failed) => return Ok(refuse.interrupt("ask:failed", denials::FAILED, None)),
        };
        // The person stopped the turn while it was asked: Claude stops too.
        if !live() {
            let decision = if decision == "ask:expired" {
                decision
            } else {
                format!("{decision}:turn-ended")
            };
            return Ok(refuse.interrupt(decision, denials::CANCELLED, rule));
        }
        if decision == "allow" || decision == "ask:allow_once" {
            // The policy may have changed meanwhile. A deny always wins. An automatic allow stands only
            // while the policy still allows: if it now asks, nobody answered this call, so it is
            // refused. A person's one-time allow stands while the policy still asks (or allows).
            let now = self.explain(&call, role.as_ref(), None).await?;
            if now.decision == PermissionDecision::Deny {
                return Ok(refuse.deny(format!("{decision}:denied-since"), denials::CHANGED, rule));
            }
            if decision == "allow" && now.decision != PermissionDecision::Allow {
                return Ok(refuse.deny("allow:ask-since", denials::ASKED_SINCE, rule));
            }
            if !live() {
                return Ok(refuse.interrupt(format!("{decision}:turn-ended"), denials::CANCELLED, rule));
            }
            refuse.record(decision.as_str(), rule);
            let mut grants = self.mcp_grants.borrow_mut();
            // An answer from an earlier turn can no longer be used: dropped, so the map stays small.
            grants.retain(|_, grant| grant.turn_id == turn.id);
            if let Some((server, tool)) = mcp_tool_name(tool_name) {
                let grant = McpGrant {
                    turn_id: turn.id.clone(),
                    server: server.to_owned(),
                    tool: tool.to_owned(),
                    arguments: exact_input(Some(tool_input)),
                    by_person: decision == "ask:allow_once",
                };
                grants.insert(tool_use_id.to_owned(), grant);
            }
            return Ok(refuse.allow(as_input(Some(tool_input))));
        }
        let message = match decision.as_str() {
            d if d.starts_with("deny:hook") => {
                let hooks = rule.as_ref().and_then(|rule| rule.hooks.as_deref());
                denials::hook_denial(hooks.unwrap_or_default())
            }
            "deny:protected" => denials::PROTECTED.to_owned(),
            "deny" => denials::POLICY.to_owned(),
            "ask:no-answerer" => denials::NO_ANSWERER.to_owned(),
            d if d.starts_with("ask:reject") => declined_with(answer_note.take().as_deref()),
            // No answer, or one that was not an offered option (#1128): an ask, not a failure.
            "ask:cancelled" => denials::UNANSWERED.to_owned(),
            _ => denials::FAILED.to_owned(),
        };
        Ok(refuse.deny(decision, &message, rule))
    }

    /// The roles this call is held to (#1141): as the hook found this very call, and from the id Claude
    /// Code gives here. Two answers that differ place the caller nowhere: every role.
    fn caller_of(&self, tool_use_id: &str, context: &Value) -> Option<Held> {
        let hooked = self.role_by_tool_use.0.borrow().get(tool_use_id).cloned().flatten();
        let agent_id = context.get("agentID");
        let asked = if text_of(agent_id).is_some_and(|id| !id.is_empty()) {
            self.role_of(agent_id, None)
        } else {
            hooked.clone()
        };
        match (hooked, asked) {
            (Some(hooked), Some(asked)) if hooked.name != asked.name => {
                self.role_of(None, Some(&CLAUDE_SDK_UNATTRIBUTED.into()))
            }
            (hooked, asked) => asked.or(hooked).or_else(|| self.role_of(None, None)),
        }
    }

    /// The policy's answer to an ask, or its people's, told what the judge advises.
    async fn resolve_ask(
        self: &Rc<Self>,
        refuse: &Refuse<'_>,
        ask: &Ask<'_>,
        role: Option<&Held>,
        asking: &Asking,
        tool_pre: Option<ToolPreGated>,
        answer_note: &AnswerNote,
    ) -> Result<ResolvedPermission, Unresolved> {
        let call = refuse.call;
        let mut decided = self.loaded_for(call, role).await?;
        if !ask.inside {
            decided = without_allows(&decided);
        }
        // Only for a call a person will be asked about: advice decides nothing (#1146).
        let mut typed = self.explained(&decided, call);
        if self.o.ask_permission.is_some() && typed.decision == PermissionDecision::Ask {
            typed.judged = self.advise(&decided, call, &asking.signal, ask).await.unwrap_or(None);
        }
        if typed.judged.is_some() {
            refuse.record("judged:advisory", Some(permission_rule_record(&typed)));
        }
        let context = PermissionContext {
            call: Some(call.clone()),
            signal: Some(asking.signal.clone()),
            scope: Some(self.scope.clone()),
            tool_hooks: self.o.tool_hooks.clone(),
            tool_pre,
            ask: self.person(asking, typed.judged, answer_note),
            ..PermissionContext::new(self.ask_request(refuse, ask, role))
        };
        Ok(resolve_permission(&decided, &context).await?)
    }

    /// The policy an ask is resolved on.
    ///
    /// A role subagent's call (#1141) is resolved on the role's rules, never more widely than the
    /// session agent's: what the session agent denies is refused, and what it does not allow outright
    /// no rule of the role's allows either. With more than one role (a caller Orrery cannot place), the
    /// session agent's rules are the base and every role can only take allows away or refuse.
    async fn loaded_for(&self, call: &PolicyCall, role: Option<&Held>) -> Result<PermissionPolicy, Unresolved> {
        let roles = role.map_or(&[][..], |held| &held.roles);
        let (base, others): (_, Vec<Option<&ClaudeSdkSubagentPolicy>>) = match roles {
            [single] => (Some(&**single), vec![None]),
            roles => (None, roles.iter().map(|role| Some(&**role)).collect()),
        };
        let mut loaded = self.policy(None, base).await?;
        for other in others {
            let own = self.explained(&self.policy(None, other).await?, call);
            match own.decision {
                PermissionDecision::Deny => return Err(Unresolved::Denied(Box::new(own))),
                PermissionDecision::Ask => loaded = without_allows(&loaded),
                PermissionDecision::Allow => {}
            }
        }
        Ok(loaded)
    }

    /// Claude's question (#1135), put to a person as the ACP route puts an agent's form. Answered, the
    /// tool runs with the person's answer in its input, this call only; anything else denies it.
    async fn question(
        self: &Rc<Self>,
        tool_input: &Value,
        turn: &ClaudeSdkLiveTurn,
        signal: &AbortSignal,
        refuse: &Refuse<'_>,
    ) -> orrery_base::Result<Value> {
        let Some(ask) = &self.o.ask_elicitation else {
            return Ok(refuse.deny("question:no-answerer", denials::NO_QUESTION, None));
        };
        let (form, questions) = match ask_user_question_form(tool_input) {
            Ok(shown) => shown,
            Err(reason) => {
                let message = "Claude's question not shown";
                self.o.logger.debug(message, json!({ "reason": reason }));
                return Ok(refuse.deny("question:refused", denials::QUESTION_REFUSED, None));
            }
        };
        let asking = self.asking(turn, signal);
        let about = AboutElicitation {
            tool_call_id: Some(refuse.tool_use_id.to_owned()),
            judged: None,
        };
        let answer = match ask(form, self.invocation(&asking), about).await {
            Ok(answer) => answer,
            Err(error) => {
                // As for a permission ask: a retired question has nothing left to fail; a live one
                // fails its turn.
                self.ask_failed(&asking, &error);
                return Ok(if (asking.live)() {
                    refuse.deny("question:failed", denials::FAILED, None)
                } else {
                    refuse.interrupt("question:failed", denials::FAILED, None)
                });
            }
        };
        if !(asking.live)() {
            return Ok(refuse.interrupt("question:turn-ended", denials::CANCELLED, None));
        }
        let Some(answer) = answer else {
            return Ok(refuse.deny("question:unanswered", denials::QUESTION_UNANSWERED, None));
        };
        let title = self.describe(CLAUDE_ASK_USER_QUESTION, Some(tool_input))?.title;
        let decision = format!("question:{}", action_of(&answer));
        self.note(Some(refuse.tool_use_id), &title, decision, None);
        let input = as_input(Some(tool_input));
        Ok(refuse.allow(answered_ask_user_question(input, &questions, &answer)))
    }

    /// The ask as a person sees it: the call as Orrery's policy read it, with what Claude said about why
    /// it asks, cleaned (CLI text, never instructions). One-time options only; with `defaultToNo` the
    /// decline comes first.
    fn ask_request(&self, refuse: &Refuse<'_>, ask: &Ask<'_>, role: Option<&Held>) -> RequestPermissionRequest {
        let call = refuse.call;
        let Ask {
            tool_input, context, ..
        } = ask;
        let label = |value: Option<&Value>| claude_label(value, MAX_CONTEXT).map(Value::String);
        let is_true = |key: &str| context.get(key) == Some(&Value::Bool(true));
        let mcp_server = context
            .get("mcpServer")
            .filter(|server| !server.is_null())
            .map(|server| {
                let said = |key: &str| label(server.get(key)).unwrap_or_else(|| "".into());
                json!({ "name": said("name"), "source": said("source") })
            });
        let named = |text: &Option<String>| text.clone().filter(|text| !text.is_empty()).map(Value::String);
        let sdk: Map<String, Value> = [
            ("toolName", named(&call.tool_name)),
            ("title", label(context.get("title"))),
            ("description", label(context.get("description"))),
            ("displayName", label(context.get("displayName"))),
            ("decisionReason", named(&call.reason)),
            ("blockedPath", label(context.get("blockedPath"))),
            ("mcpServer", mcp_server),
            ("agentId", label(context.get("agentID"))),
            ("subagentRole", role.map(|role| role.name.as_str().into())),
            (
                "parentToolCallId",
                call.caller.as_ref().map(|by| by.parent_tool_call_id.as_str().into()),
            ),
            (
                "suppressAlwaysAllowRule",
                is_true("suppressAlwaysAllowRule").then_some(true.into()),
            ),
            ("defaultToNo", is_true("defaultToNo").then_some(true.into())),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), value?)))
        .collect();
        let allow = PermissionOption::new("allow", "Allow once", PermissionOptionKind::AllowOnce);
        let reject = PermissionOption::new("reject", "Reject", PermissionOptionKind::RejectOnce);
        let title = match role {
            // A role subagent's call (#1141) says whose it is where the person reads it.
            Some(role) => format!("{}: {}", role.name, call.title),
            None => call.title.clone(),
        };
        let mut shown = ToolCallUpdate::new(refuse.tool_use_id)
            .with_title(title)
            .with_kind(call.kind.as_str())
            .with_locations(call.locations.iter().map(String::as_str))
            .with_raw_input((*tool_input).clone());
        // The plan Claude asks to start on (#1135), as text the card shows, as Claude's ACP adapter
        // sends it: a person approves the plan they read, not a bare tool name.
        if let Some(plan) = plan_of(call.tool_name.as_deref(), tool_input) {
            shown = shown.with_content(vec![ToolCallContent::text(plan)]);
        }
        let shown = shown.with("_meta", json!({ "claudeAgentSdk": sdk }));
        let options = if is_true("defaultToNo") {
            vec![reject, allow]
        } else {
            vec![allow, reject]
        };
        RequestPermissionRequest::new(&self.o.session_id, shown, options)
    }
}

/// `answer.action`.
pub(super) fn action_of(answer: &ElicitationAnswer) -> &'static str {
    match answer {
        ElicitationAnswer::Accept { .. } => "accept",
        ElicitationAnswer::Decline => "decline",
    }
}
