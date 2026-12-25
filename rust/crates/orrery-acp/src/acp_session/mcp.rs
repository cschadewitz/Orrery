//! What a session lets the agent ask of the MCP servers Orrery relays to it (#704).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, OrreryError, Result, json};
use orrery_contracts::acp::{RequestPermissionRequest, ToolCallUpdate};
use orrery_contracts::agents::{PermissionInfo, PermissionRuleRecord};
use orrery_guards::judged_lane::{ExplainUnder, JudgedMcpCall, JudgedMcpLane, JudgedOperation};
use orrery_guards::memory_tool_names::is_orrery_memory_tool;
use orrery_guards::permissions::{
    PermissionContext, explain_permission, permission_rule_record, resolve_permission, with_hooks,
};
use orrery_guards::policy_call::{PolicyCall, policy_call_from_acp_tool_call};
use orrery_guards::tool_hooks::{ToolPreGated, gate_tool_pre};
use orrery_mcp::{AuthorizeRelayCall, McpRelayCall, McpRelayDispatch, McpRelayRequest};
use orrery_model::permission::{JudgedDecision, PermissionBasis, PermissionExplanation, PermissionPolicy};
use orrery_model::permission_types::PermissionDecision;
use orrery_sys::crypto::random_uuid;
use serde_json::Value;

use super::files::once_or_not;
use super::state::{Shared, Turn};
use crate::pending::is_orrery_peer_tool;

fn mcp_tool_call(id: &str, title: &str, arguments: Option<&Value>) -> ToolCallUpdate {
    ToolCallUpdate::new(id)
        .with_title(title)
        .with_kind("other")
        .with_locations::<String>([])
        .with_opt("rawInput", arguments.cloned())
}

impl Shared {
    /// How Orrery's policy decides a call to one of its own memory tools, read fresh. The owner's opt-in
    /// stands in for the policy's default decision only: a rule that matches the call (or a protected
    /// location) decides it as it would any tool, so a rule that asks still puts it to a person and a
    /// rule that denies still refuses it.
    pub async fn memory_tool_decision(&self, title: &str, input: Option<&Value>) -> Result<PermissionDecision> {
        let call = policy_call_from_acp_tool_call(&mcp_tool_call("", title, input));
        let explained = explain_permission(&self.policies.now().await?, &call, Some(&self.scope));
        Ok(match explained.basis {
            PermissionBasis::Default => PermissionDecision::Allow,
            _ => explained.decision,
        })
    }

    /// Decide one request to a relayed MCP server at dispatch time (#704 review). Admission is only the
    /// first gate: it says the runtime was checked, not that a later request is wanted.
    ///
    /// - A listing (`server/discover`, `tools/list`, `ping`) acts on nothing and goes ahead in a live
    ///   session, turn or not: an agent lists its tools when the session starts.
    /// - `tools/call` must belong to the session's live prompt turn, and is decided by Orrery's policy,
    ///   read fresh, as `<server>: <tool>` of kind `other`, the same call the pre-tool hook decides. An
    ///   allow proceeds; an ask is put to a person through the host as a one-time allow for this exact
    ///   call, and the policy is read again after the answer; anything else refuses. An answer the agent
    ///   got for its own earlier ask is not reused.
    ///
    /// The returned check runs in the same step that writes the request to the server, and its signal
    /// ends the request with the turn (or, for a listing, the session).
    pub fn authorize_mcp(self: &Rc<Self>) -> AuthorizeRelayCall {
        // The session has the relay, and the relay has this.
        let session = Rc::downgrade(self);
        Rc::new(move |call, request, _| {
            let session = session.upgrade();
            Box::pin(async move {
                match session.filter(|session| !session.live.signal().aborted()) {
                    Some(session) => session.authorize_relayed(call, request).await,
                    None => Err(OrreryError::plain("the session has ended")),
                }
            })
        })
    }

    async fn authorize_relayed(
        self: &Rc<Self>,
        call: McpRelayCall,
        request: AbortSignal,
    ) -> Result<Rc<dyn McpRelayDispatch>> {
        let McpRelayRequest::ToolsCall { tool, arguments } = call.request else {
            return Ok(Rc::new(Listing(self.live.signal())));
        };
        // Orrery's own project memory tools (#1398, #1401) and peer tools (#376), and only those.
        let own =
            call.local && (is_orrery_memory_tool(&call.server, &tool) || is_orrery_peer_tool(&call.server, &tool));
        let call = Rc::new(RelayedCall {
            session: self.clone(),
            title: format!("{}: {tool}", call.server),
            server: call.server,
            tool,
            arguments,
        });
        if own && let Some(gate) = call.authorize_own().await? {
            return Ok(gate);
        }
        call.authorize(request).await
    }
}

/// A request that acts on nothing: it goes ahead for as long as the session lives.
struct Listing(AbortSignal);

#[async_trait(?Send)]
impl McpRelayDispatch for Listing {
    fn dispatch(&self) -> Result<()> {
        if self.0.aborted() {
            return Err(OrreryError::plain("the session ended before the request was sent"));
        }
        Ok(())
    }

    async fn recheck(&self) -> Result<()> {
        self.dispatch()
    }

    fn signal(&self) -> &AbortSignal {
        &self.0
    }
}

/// One `tools/call` to a relayed server.
struct RelayedCall {
    session: Rc<Shared>,
    server: String,
    tool: String,
    arguments: Option<Value>,
    title: String,
}

impl RelayedCall {
    fn record(&self, decision: &str, rule: Option<PermissionRuleRecord>) {
        self.tell(decision, rule);
        self.session.logger.debug(
            "mcp permission",
            json!({ "server": self.server, "method": "tools/call", "decision": decision }),
        );
    }

    fn tell(&self, decision: &str, rule: Option<PermissionRuleRecord>) {
        if let Some(on_permission) = &self.session.options.on_permission {
            on_permission(PermissionInfo {
                tool_call_id: None,
                title: self.title.clone(),
                decision: format!("mcp:{decision}"),
                rule,
                subagent: None,
            });
        }
    }

    fn refuse(&self, decision: &str, reason: &str) -> OrreryError {
        self.record(decision, None);
        OrreryError::plain(reason)
    }

    fn tool_call(&self, id: &str) -> ToolCallUpdate {
        mcp_tool_call(id, &self.title, self.arguments.as_ref())
    }

    /// The call as the policy decides it; `id` when it is one the hooks are told of.
    fn policy_call(&self, id: &str) -> PolicyCall {
        policy_call_from_acp_tool_call(&self.tool_call(id))
    }

    fn explain(&self, policy: &PermissionPolicy) -> PermissionExplanation {
        explain_permission(policy, &self.policy_call(""), Some(&self.session.scope))
    }

    /// Decides a call to one of Orrery's own tools: the owner opted in to each (`memory.search`,
    /// `memory.marks`; the workflow's collaboration grant under the owner's `peers.use`) before it was
    /// offered, which stands in for the policy's default decision. A rule that matches still decides:
    /// deny (or a protected location) refuses it, read now and again at the handoff, and ask puts it to a
    /// person, as for any tool (`None`). Only in the live turn, recorded on the step.
    async fn authorize_own(self: &Rc<Self>) -> Result<Option<Rc<dyn McpRelayDispatch>>> {
        let session = &self.session;
        let Some(turn) = session.live_turn() else {
            return Err(self.refuse("orrery:no-turn", "no live turn: Orrery answers tool calls only in one"));
        };
        let gate = OwnToolGate {
            signal: turn.signal(),
            turn,
            call: self.clone(),
        };
        match session
            .memory_tool_decision(&self.title, self.arguments.as_ref())
            .await?
        {
            PermissionDecision::Deny => Err(self.refuse("orrery:denied", "Orrery's policy denies it")),
            // A rule that asks about it: decided like any other tool, put to a person.
            PermissionDecision::Ask => Ok(None),
            PermissionDecision::Allow if !gate.live() => {
                Err(self.refuse("orrery:turn-ended", "the turn ended before the tool call was decided"))
            }
            PermissionDecision::Allow => {
                self.record("orrery", None);
                Ok(Some(Rc::new(gate)))
            }
        }
    }

    async fn authorize(self: &Rc<Self>, request: AbortSignal) -> Result<Rc<dyn McpRelayDispatch>> {
        let session = &self.session;
        let Some(turn) = session.live_turn() else {
            return Err(self.refuse("no-turn", "no live turn: Orrery relays tool calls only in one"));
        };
        // The ask lives only as long as the request: its deadline or cancellation retires it.
        let either = AbortSignal::any([&turn.signal(), &request]);
        let gate = |granted| -> Rc<dyn McpRelayDispatch> {
            Rc::new(RelayedGate {
                call: self.clone(),
                signal: turn.signal(),
                turn: turn.clone(),
                request: request.clone(),
                granted,
            })
        };
        let live = || session.is_live(&turn) && !session.live.signal().aborted() && !request.aborted();
        let undecided = || self.refuse("turn-ended", "the turn ended before the tool call was decided");
        let policy = session.policies.now().await?;
        if !live() {
            return Err(undecided());
        }
        let explained = self.explain(&policy);
        let decision = explained.decision;
        // The relayed call's own id for this request: the hooks and the ask both name it.
        let call_id = format!("orrery-mcp-{}", random_uuid());
        // The owner's `tool.pre` hooks (#1939), after the policy and any judge; only ever stricter.
        let mut hooked: Option<ToolPreGated> = None;
        let hook = async |decided: PermissionExplanation| -> Result<ToolPreGated> {
            let hooks = session.options.tool_hooks.as_ref();
            let call = self.policy_call(&call_id);
            let gated = gate_tool_pre(hooks, decided, &call, Some(&call_id), Some(&either)).await;
            if !live() {
                return Err(undecided());
            }
            if gated.explained.decision == PermissionDecision::Deny {
                let word = if gated.failed { "deny:hook-failed" } else { "deny:hook" };
                let rule = with_hooks(permission_rule_record(&gated.explained), &gated.hooks);
                self.tell(word, Some(rule));
                return Err(OrreryError::plain("an owner's hook denies it"));
            }
            Ok(gated)
        };
        let asks = |hooked: &Option<ToolPreGated>| {
            hooked
                .as_ref()
                .is_some_and(|hooked| hooked.explained.decision == PermissionDecision::Ask)
        };
        if decision == PermissionDecision::Allow {
            if session.options.tool_hooks.is_some() {
                hooked = Some(hook(explained).await?);
            }
            if !asks(&hooked) {
                self.record("allow", None);
                return Ok(gate(Granted::ByRule));
            }
        }
        if decision == PermissionDecision::Deny {
            return Err(self.refuse("deny", "Orrery's policy says deny"));
        }
        // The experimental MCP class (#701): a judged rule naming this exact tool may allow this one call, once.
        let mut advice: Option<JudgedDecision> = None;
        if hooked.is_none()
            && let Some(judge) = session.judge_of(|kinds| &kinds.mcp)
        {
            let explains = self.clone();
            let explain: ExplainUnder = Rc::new(move |policy| explains.explain(policy));
            let lane = JudgedMcpLane {
                judge,
                reload: session.policies.reload(),
                explain,
                redact: session.values.redact(),
            };
            let call = JudgedMcpCall {
                server: self.server.clone(),
                tool: self.tool.clone(),
                arguments: self.arguments.clone().unwrap_or(Value::Null),
                request: self.policy_call(""),
                ctx: Some(session.scope.clone()),
            };
            match lane.decide(&policy, &call, &either).await {
                JudgedOperation::Allowed { judged, still_covered } => {
                    let allowed = PermissionExplanation::new(PermissionDecision::Allow, PermissionBasis::Judged)
                        .with_judged(judged.clone());
                    // The judge's allow is still shown to the owner's hooks (#1939), which may only tighten it.
                    if session.options.tool_hooks.is_some() {
                        hooked = Some(hook(allowed.clone()).await?);
                    }
                    if !asks(&hooked) {
                        if !live() {
                            return Err(
                                self.refuse("judged:turn-ended", "the turn ended while the tool call was judged")
                            );
                        }
                        self.record("judged", Some(permission_rule_record(&allowed)));
                        return Ok(gate(Granted::ByJudge(still_covered)));
                    }
                    advice = Some(judged);
                }
                JudgedOperation::NotAllowed { judged } => {
                    if let Some(judged) = &judged {
                        let said = PermissionExplanation::new(PermissionDecision::Ask, PermissionBasis::Default)
                            .with_judged(judged.clone());
                        self.record("judged:not-allowed", Some(permission_rule_record(&said)));
                    }
                    advice = judged;
                }
            }
            if !live() {
                return Err(undecided());
            }
        }
        let invocation = session.invocation(&turn, either.clone());
        let ask = PermissionContext {
            signal: Some(either.clone()),
            // Why the judge did not allow it goes with the ask (#701).
            ask: session.ask_through(&turn, &invocation, advice),
            scope: Some(session.scope.clone()),
            // The hooks' answer when they were already asked about this call; otherwise they are asked there
            // (#1939).
            tool_hooks: session.options.tool_hooks.clone(),
            tool_pre: hooked,
            ..PermissionContext::new(RequestPermissionRequest::new(
                session.acp_id(),
                self.tool_call(&call_id),
                once_or_not(),
            ))
        };
        let asked = resolve_permission(&policy, &ask).await?;
        if asked.decision != "ask:allow_once" {
            return Err(self.refuse(&asked.decision, &format!("not allowed: {}", asked.decision)));
        }
        if self.explain(&session.policies.now().await?).decision == PermissionDecision::Deny {
            return Err(self.refuse("ask:allow_once:denied-since", "Orrery's policy denies it now"));
        }
        if !live() {
            return Err(self.refuse(
                "ask:allow_once:turn-ended",
                "the turn ended while the tool call was asked",
            ));
        }
        self.record("ask:allow_once", None);
        Ok(gate(Granted::ByPerson))
    }
}

/// The handoff of a call to one of Orrery's own tools.
struct OwnToolGate {
    call: Rc<RelayedCall>,
    turn: Rc<Turn>,
    signal: AbortSignal,
}

impl OwnToolGate {
    fn live(&self) -> bool {
        let session = &self.call.session;
        session.is_live(&self.turn) && !session.live.signal().aborted()
    }
}

#[async_trait(?Send)]
impl McpRelayDispatch for OwnToolGate {
    fn dispatch(&self) -> Result<()> {
        if self.live() {
            Ok(())
        } else {
            Err(OrreryError::plain("the turn ended before the tool call was answered"))
        }
    }

    async fn recheck(&self) -> Result<()> {
        let call = &self.call;
        let now = call.session.memory_tool_decision(&call.title, call.arguments.as_ref());
        match now.await? {
            PermissionDecision::Deny => {
                Err(call.refuse("orrery:recheck:denied-since", "Orrery's policy denies it now"))
            }
            PermissionDecision::Ask => Err(call.refuse(
                "orrery:recheck:asks-since",
                "Orrery's policy asks for it now, and nobody was asked",
            )),
            PermissionDecision::Allow => self.dispatch(),
        }
    }

    fn signal(&self) -> &AbortSignal {
        &self.signal
    }

    fn turn_id(&self) -> Option<&str> {
        Some(&self.turn.id)
    }
}

/// How a call was allowed.
enum Granted {
    ByRule,
    /// A person's one-time allow stands until a deny appears.
    ByPerson,
    /// A judged allow (#701), with whether the call is still eligible under a policy, at the handoff.
    ByJudge(Box<dyn Fn(&PermissionPolicy) -> bool>),
}

/// The handoff of a call to a relayed server.
struct RelayedGate {
    call: Rc<RelayedCall>,
    turn: Rc<Turn>,
    signal: AbortSignal,
    request: AbortSignal,
    granted: Granted,
}

impl RelayedGate {
    fn live(&self) -> bool {
        let session = &self.call.session;
        session.is_live(&self.turn) && !session.live.signal().aborted() && !self.request.aborted()
    }
}

#[async_trait(?Send)]
impl McpRelayDispatch for RelayedGate {
    fn dispatch(&self) -> Result<()> {
        if self.live() {
            return Ok(());
        }
        Err(self
            .call
            .refuse("dispatch:turn-ended", "the turn ended before the tool call was sent"))
    }

    /// At the handoff to the server: the policy as it is now, the same turn.
    async fn recheck(&self) -> Result<()> {
        let call = &self.call;
        let latest = call.session.policies.now().await?;
        match (call.explain(&latest).decision, &self.granted) {
            (PermissionDecision::Deny, _) => {
                return Err(call.refuse("recheck:denied-since", "Orrery's policy denies it now"));
            }
            // A judged allow holds only while the call passes the judged lane's whole first check again (#701
            // review): the typed answer still ask, no restriction since, the same rule. A typed allow since
            // needs no judge.
            (PermissionDecision::Ask, Granted::ByJudge(still_covered)) if !still_covered(&latest) => {
                return Err(call.refuse(
                    "recheck:judged-not-eligible",
                    "the call is no longer one a plain-language rule may allow",
                ));
            }
            (PermissionDecision::Ask, Granted::ByRule) => {
                return Err(call.refuse(
                    "recheck:asks-since",
                    "Orrery's policy asks for it now, and nobody was asked",
                ));
            }
            (PermissionDecision::Ask, Granted::ByPerson | Granted::ByJudge(_)) | (PermissionDecision::Allow, _) => {}
        }
        if self.live() {
            Ok(())
        } else {
            Err(call.refuse("recheck:turn-ended", "the turn ended while the server started"))
        }
    }

    fn signal(&self) -> &AbortSignal {
        &self.signal
    }
}
