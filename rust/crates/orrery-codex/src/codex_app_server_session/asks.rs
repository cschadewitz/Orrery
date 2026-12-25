//! Codex's command, file change and permission asks, decided by Orrery's policy (#1159).

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{AbortSignal, OrreryError, Result};
use orrery_contracts::acp::RequestPermissionRequest;
use orrery_contracts::agents::{AskPermission, PermissionInfo, PermissionInvocation};
use orrery_guards::codex_app_server_exec_gate::CODEX_GATE_ENVIRONMENT;
use orrery_guards::judged_lane::{JudgedNetworkCall, JudgedNetworkLane};
use orrery_guards::permissions::{PermissionContext, explain_permission, permission_rule_record, resolve_permission};
use orrery_js::string::trim;
use orrery_model::PermissionDecision;
use orrery_model::permission::{JudgedDecision, PermissionBasis, PermissionExplanation, PermissionPolicy};
use orrery_sys::crypto::random_uuid;
use serde_json::{Value, json};

use crate::codex_app_server_asks::{
    CodexAskContext, CodexAskEffect, CodexAskOutcome, CodexMappedAsk, CodexMcpCall, CodexPolicyAsk, codex_ask_request,
    codex_ask_response,
};
use crate::json::text;
use crate::start::start;

use super::items::{codex_subagent_review, decline_note};
use super::outcomes::explicitly_allowed;
use super::state::{ActiveTurn, CodexSubagent, Connection, RunningMcpCall, Session};

/// The subagent turn an ask came from (#1183): it is answered with an allow only while that very
/// turn still runs, for the session's turn, and was not stopped.
pub(super) struct SubagentAsk {
    pub sub: Rc<CodexSubagent>,
    pub turn_id: String,
    pub root: String,
    /// Aborted once that turn ends or is stopped.
    pub live: Option<AbortSignal>,
}

impl SubagentAsk {
    /// The running turn of `sub`, when it is for the session's turn `root`.
    pub fn of(sub: Rc<CodexSubagent>, root: &str) -> Option<SubagentAsk> {
        if !sub.works_for(root) {
            return None;
        }
        let turn_id = sub.turn_id()?;
        let live = sub.turn_live.borrow().as_ref().map(|live| live.signal());
        Some(SubagentAsk {
            sub,
            turn_id,
            root: root.to_owned(),
            live,
        })
    }

    /// Whether that turn still runs for the session's turn.
    pub fn still_runs(&self) -> bool {
        self.sub.works_for(&self.root) && self.sub.turn_id.borrow().as_deref() == Some(&self.turn_id)
    }

    fn holds(&self, session: &Session) -> bool {
        self.still_runs()
            && self.live.as_ref().is_some_and(|live| !live.aborted())
            && !session.turn_was_cancelled(&self.turn_id)
    }
}

/// The person an ask is put to: shown `review` (every effect), for as long as `invocation` is live.
struct AskedPerson {
    session: Rc<Session>,
    turn: Rc<ActiveTurn>,
    review: RequestPermissionRequest,
    invocation: PermissionInvocation,
    ask: AskPermission,
}

impl AskedPerson {
    /// Their option, or `None` once the turn moved on.
    async fn answer(&self, said: Option<JudgedDecision>) -> Result<Option<String>> {
        let signal = &self.invocation.signal;
        if signal.aborted() {
            return Ok(None);
        }
        // Whoever asks goes on to close their question once the signal says so.
        let asked = start((self.ask)(self.review.clone(), Some(self.invocation.clone()), said));
        match signal.race(asked).await {
            Err(_) => Ok(None),
            Ok(Ok(answer)) => Ok(answer.filter(|_| !signal.aborted())),
            Ok(Err(failure)) => {
                // A host that cannot hold or record the ask fails the turn, as on the ACP route.
                self.session.ask_failed(&self.turn, &failure);
                Err(failure)
            }
        }
    }
}

/// One ask on its way to a decision.
struct Asking<'a> {
    session: &'a Rc<Session>,
    ask: &'a CodexMappedAsk,
    /// What the person is shown: which subagent asks, too. The policy decides the effects as they
    /// are.
    review: &'a RequestPermissionRequest,
    title: &'a str,
    signal: &'a AbortSignal,
    person: Option<Rc<AskedPerson>>,
}

impl Session {
    /// A host that could not hold or record what a person was asked fails the turn.
    pub fn ask_failed(self: &Rc<Self>, turn: &Rc<ActiveTurn>, failure: &OrreryError) {
        if self.is_active(turn) && !turn.asks.signal().aborted() {
            turn.fail(failure.clone());
            self.request_cancel("permission callback failed");
        }
    }

    pub fn on_permission(&self, info: PermissionInfo) {
        if let Some(told) = &self.opts().on_permission {
            told(info);
        }
    }

    /// Codex's command, file change or permission ask on `c`, decided by Orrery's policy (#1159) and
    /// answered once: `accept`, `decline` or `cancel`, never anything Codex would remember. Only an
    /// ask about the live turn is decided; any other, and one after the turn is cancelled, is
    /// declined. An ask still open when a person stops the turn is answered `cancel`.
    pub async fn answer_ask(self: &Rc<Self>, c: &Rc<Connection>, method: CodexPolicyAsk, params: &Value) -> Value {
        let respond = |outcome: CodexAskOutcome, why: &str, title: &str| {
            self.on_permission(PermissionInfo {
                title: title.to_owned(),
                decision: format!("codex:{}:{why}", outcome.as_str()),
                ..PermissionInfo::default()
            });
            self.logger().debug(
                "Codex ask answered",
                json!({ "method": method.method(), "outcome": outcome.as_str(), "why": why }),
            );
            codex_ask_response(method, outcome)
        };
        let decline = |why: &str| respond(CodexAskOutcome::Decline, why, "");
        let Some(turn) = self.live_turn(c) else {
            return decline("no-live-turn");
        };
        // An ask can come before turn/start has answered with the turn's id.
        let known = turn.known_turn_id().await;
        let live = || self.turn_is_live(c, &turn);
        let Some(turn_id) = known.filter(|_| live()) else {
            return decline("no-live-turn");
        };
        // A code review is read-only (#1176): nothing it asks to do beyond its sandbox is allowed.
        if turn.review {
            return decline("review-is-read-only");
        }
        // A subagent's ask, from a turn it runs for this one (#1183), is decided as this turn's own
        // would be; any other thread's is not about this turn.
        let own = self.thread_id();
        let from = text(params, "threadId").unwrap_or(&own).to_owned();
        let sub = if from == own {
            None
        } else {
            let asking = self.subagent(&from).and_then(|sub| SubagentAsk::of(sub, &turn_id));
            if asking.is_none() {
                return decline("not-the-live-turn");
            }
            asking
        };
        let ask_turn = sub.as_ref().map_or(&turn_id, |sub| &sub.turn_id);
        let subagent_live = || sub.as_ref().is_none_or(|sub| sub.holds(self));
        if !subagent_live() {
            return decline("not-the-live-turn");
        }
        let mapping = self.map_ask(&turn, ask_turn, method, params);
        let target = match &mapping {
            Ok(ask) => Some(&ask.target),
            Err(refused) => refused.target.as_ref(),
        };
        if target.is_some_and(|target| target.thread_id != from || &target.turn_id != ask_turn) {
            return decline("not-the-live-turn");
        }
        let ask = match mapping {
            Ok(ask) => ask,
            Err(refused) => {
                self.logger().warn(
                    "Codex asked something Orrery declines without asking",
                    json!({ "method": method.method(), "why": refused.refused }),
                );
                return decline("refused");
            }
        };
        // An MCP ask is bound to the one call it matched (#1163): no other ask is attributed to that
        // call, and the decision is given only while that very call still runs.
        let mcp_key = (method == CodexPolicyAsk::McpElicitation).then(|| format!("{ask_turn}\0{}", ask.target.item_id));
        let mcp_call = |key: &str| turn.mcp_calls.borrow().get(key).cloned();
        let bound: Option<Rc<RunningMcpCall>> = match &mcp_key {
            None => None,
            Some(key) => match mcp_call(key) {
                Some(call) if !call.asked.replace(true) => Some(call),
                _ => return decline("refused"),
            },
        };
        let call_live = || match (&mcp_key, &bound) {
            (Some(key), Some(bound)) => mcp_call(key).is_some_and(|call| Rc::ptr_eq(&call, bound)),
            _ => true,
        };
        let review = match &sub {
            Some(sub) => codex_subagent_review(ask.review.clone(), &sub.sub.thread_id, &sub.sub.path),
            None => ask.review.clone(),
        };
        let title = review.tool_call.title().unwrap_or_default().to_owned();
        // What the person wrote beside their answer, when they wrote anything (#1174).
        let note: Rc<RefCell<Option<String>>> = Rc::default();
        let asks = turn.asks.signal();
        let invocation = PermissionInvocation {
            session_id: self.setup.id.clone(),
            turn_id: turn_id.clone(),
            invocation_id: random_uuid(),
            signal: match sub.as_ref().and_then(|sub| sub.live.as_ref()) {
                Some(live) => AbortSignal::any([&asks, live]),
                None => asks,
            },
            on_answer_note: None,
            on_note: Some(Rc::new({
                let note = note.clone();
                move |text| {
                    let text = trim(text);
                    if !text.is_empty() {
                        *note.borrow_mut() = Some(text.to_owned());
                    }
                }
            })),
        };
        let signal = invocation.signal.clone();
        let asking = Asking {
            session: self,
            ask: &ask,
            review: &review,
            title: &title,
            signal: &signal,
            person: self.opts().ask_permission.clone().map(|ask| {
                Rc::new(AskedPerson {
                    session: self.clone(),
                    turn: turn.clone(),
                    review: review.clone(),
                    invocation,
                    ask,
                })
            }),
        };
        let Ok(accepted) = asking.decide().await else {
            let outcome = if turn.cancelled() {
                CodexAskOutcome::Cancel
            } else {
                CodexAskOutcome::Decline
            };
            return respond(outcome, "ask-failed", &title);
        };
        // A person stopped the turn while it was asked: cancel. Otherwise only a live turn is allowed.
        if turn.cancelled() {
            return respond(CodexAskOutcome::Cancel, "turn-cancelled", &title);
        }
        let decline = |why: &str| respond(CodexAskOutcome::Decline, why, &title);
        if !live() {
            return decline("turn-ended");
        }
        if !subagent_live() {
            return decline("subagent-turn-ended");
        }
        if !call_live() {
            return decline("call-ended");
        }
        if accepted {
            return codex_ask_response(method, CodexAskOutcome::Accept);
        }
        // Codex's decline carries no message: a person's reason reaches the model by steering the
        // turn once the decline is answered (#1174).
        if let Some(note) = note.take() {
            let reason = decline_note(&title, &note);
            let (session, c, turn) = (self.clone(), c.clone(), turn.clone());
            // After this answer is written.
            orrery_base::spawn(async move {
                orrery_base::next_turn().await;
                session.steer_with_note(&c, &turn, &turn_id, &reason).await;
            });
        }
        codex_ask_response(method, CodexAskOutcome::Decline)
    }

    /// The ask as Orrery's policy sees it, from what Codex started in this very turn.
    fn map_ask(
        &self,
        turn: &ActiveTurn,
        ask_turn: &str,
        method: CodexPolicyAsk,
        params: &Value,
    ) -> crate::codex_app_server_asks::CodexAskMapping {
        let changes = text(params, "itemId")
            .and_then(|item| turn.file_changes.borrow().get(&format!("{ask_turn}\0{item}")).cloned());
        let calls: Vec<CodexMcpCall> = turn
            .mcp_calls
            .borrow()
            .values()
            .map(|running| CodexMcpCall {
                asked: running.asked.get(),
                ..running.call.clone()
            })
            .collect();
        let servers = self.setup.mcp_names.iter().cloned().collect();
        let context = CodexAskContext {
            changes: changes.as_deref(),
            mcp_calls: &calls,
            mcp_servers: Some(&servers),
            environment: self.opts().executor.as_ref().map(|_| CODEX_GATE_ENVIRONMENT),
        };
        codex_ask_request(&self.thread_id(), method, params, &context)
    }
}

impl Asking<'_> {
    async fn policy(&self) -> Result<PermissionPolicy> {
        (self.session.setup.policy_for_ask)().await
    }

    fn explain(&self, policy: &PermissionPolicy, effect: &CodexAskEffect) -> PermissionExplanation {
        explain_permission(policy, &effect.call, Some(&self.session.setup.eval_scope))
    }

    /// Whether any effect is denied under `now`, a protected path included.
    fn any_denied(&self, now: &PermissionPolicy) -> bool {
        let effects = &self.ask.effects;
        effects
            .iter()
            .any(|effect| self.explain(now, effect).decision == PermissionDecision::Deny)
    }

    fn context(&self, effect: &CodexAskEffect) -> PermissionContext {
        PermissionContext {
            call: Some(effect.call.clone()),
            signal: Some(self.signal.clone()),
            scope: Some(self.session.setup.eval_scope.clone()),
            tool_hooks: self.session.opts().tool_hooks.clone(),
            ..PermissionContext::new(effect.request.clone())
        }
    }

    /// Whether Codex may go on.
    async fn decide(&self) -> Result<bool> {
        let policy = self.policy().await?;
        let (accepted, judge_consulted) = match self.ask.effects.as_slice() {
            [effect] => self.decide_one(&policy, effect).await?,
            effects => self.decide_all(&policy, effects).await?,
        };
        // A person's allow after the judge was consulted: a typed deny since then still refuses the
        // whole ask.
        if judge_consulted && accepted && self.any_denied(&self.policy().await?) {
            self.record(self.title, "ask:denied-since");
            return Ok(false);
        }
        Ok(accepted)
    }

    /// The decision about the whole ask.
    fn record(&self, title: &str, decision: &str) {
        self.session.on_permission(PermissionInfo {
            tool_call_id: Some(self.review.tool_call.tool_call_id().to_owned()),
            title: title.to_owned(),
            decision: decision.to_owned(),
            ..PermissionInfo::default()
        });
    }

    /// One effect: its neutral call decided as on the ACP route (#1155), the person shown it with
    /// Codex's context. Says whether it is allowed, and whether the judge was asked.
    async fn decide_one(&self, policy: &PermissionPolicy, effect: &CodexAskEffect) -> Result<(bool, bool)> {
        // A network access alone (#1184): the judge's advice goes with the ask; the person decides.
        let advice = match &self.ask.network {
            Some(network) if network.effect == 0 => self.judge_network(policy).await?,
            _ => None,
        };
        // The judge may have taken a while: the ask is decided on the policy as it is now.
        let reread = match &advice {
            Some(_) => Some(self.policy().await?),
            None => None,
        };
        let consulted = advice.is_some();
        let context = PermissionContext {
            ask: self
                .person
                .clone()
                .map(|person| -> orrery_guards::permissions::AskPermission {
                    Rc::new(move |_, said| {
                        let (person, said) = (person.clone(), said.or_else(|| advice.clone()));
                        Box::pin(async move { person.answer(said).await })
                    })
                }),
            judged: self.session.setup.lanes.command.clone(),
            ..self.context(effect)
        };
        let resolved = resolve_permission(reread.as_ref().unwrap_or(policy), &context).await?;
        self.session.on_permission(PermissionInfo {
            tool_call_id: Some(effect.request.tool_call.tool_call_id().to_owned()),
            title: self.title.to_owned(),
            decision: resolved.decision,
            rule: resolved.rule,
            subagent: None,
        });
        Ok((resolved.response.option_id() == Some("accept"), consulted))
    }

    /// Several effects, which Codex carries out as one: each is decided by the policy on its own, any
    /// refused one declines them all, and a person is asked once, about all of them.
    async fn decide_all(&self, policy: &PermissionPolicy, effects: &[CodexAskEffect]) -> Result<(bool, bool)> {
        let network = self.ask.network.as_ref().map(|network| network.effect);
        let mut needs_person = false;
        let mut refused = false;
        // Whether the network effect asks a person while every other effect is allowed: the judge's case.
        let mut network_asks = false;
        // Whether an effect other than the network access is allowed by anything but an explicit typed rule.
        let mut others_implicit = false;
        for (at, effect) in effects.iter().enumerate() {
            // Each effect is shown to the owner's hooks (#1939): a deny refuses them all, an ask needs
            // the person.
            let resolved = resolve_permission(policy, &self.context(effect)).await?;
            let decision = resolved.decision;
            self.session.on_permission(PermissionInfo {
                tool_call_id: Some(effect.request.tool_call.tool_call_id().to_owned()),
                title: effect.call.title.clone(),
                decision: decision.clone(),
                rule: resolved.rule,
                subagent: None,
            });
            match decision.as_str() {
                "ask:no-answerer" if network == Some(at) && self.session.setup.lanes.network.is_some() => {
                    network_asks = true;
                }
                "ask:no-answerer" => needs_person = true,
                "allow" => {
                    if network != Some(at) && !explicitly_allowed(&self.explain(policy, effect)) {
                        others_implicit = true;
                    }
                }
                _ => refused = true,
            }
        }
        // The judge is asked only when the network access alone is left for the person: every other
        // effect allowed by an explicit typed rule (Cal on #1643), never about a command a person
        // decides or one only the fallthrough allows. Its view goes with the ask as advice.
        let mut advice = None;
        if !refused && !needs_person && network_asks && !others_implicit {
            advice = self.judge_network(policy).await?;
            // The judge may have taken a while: a typed deny of any effect since then refuses the
            // whole ask.
            if self.any_denied(&self.policy().await?) {
                refused = true;
                advice = None;
            } else {
                needs_person = true;
            }
        } else if network_asks {
            needs_person = true;
        }
        let consulted = advice.is_some();
        if refused {
            return Ok((false, consulted));
        }
        if !needs_person {
            return Ok((true, consulted));
        }
        let Some(person) = &self.person else {
            self.record(self.title, "ask:no-answerer");
            return Ok((false, consulted));
        };
        let answer = person.answer(advice).await?;
        let accepted = answer.as_deref() == Some("accept");
        self.record(
            self.title,
            match (&answer, accepted) {
                (None, _) => "ask:cancelled",
                (Some(_), true) => "ask:allow_once",
                (Some(_), false) => "ask:reject_once",
            },
        );
        Ok((accepted, consulted))
    }

    /// The network judge on the ask's network effect (#1184), asked only when it alone stands between
    /// the ask and an allow. ADVICE ONLY on this route (Cal on #1643): Codex's `accept` answers the
    /// whole ask, and nothing here shows that what it grants at execution is limited to the reported
    /// host and protocol, or that the host may receive the request's data. So even a covered verdict
    /// is shown to the person as a recommendation, and the person decides; the judge's answer never
    /// becomes Codex's. Records what it said.
    async fn judge_network(&self, policy: &PermissionPolicy) -> Result<Option<JudgedDecision>> {
        let setup = &self.session.setup;
        let (Some(judge), Some(network)) = (&setup.lanes.network, &self.ask.network) else {
            return Ok(None);
        };
        let Some(effect) = self.ask.effects.get(network.effect) else {
            return Ok(None);
        };
        let (call, scope) = (effect.call.clone(), setup.eval_scope.clone());
        let lane = JudgedNetworkLane {
            judge: judge.clone(),
            reload: setup.policy_for_ask.clone(),
            // Its typed answer is read from the effect as Orrery mapped it.
            explain: Rc::new(move |policy| explain_permission(policy, &call, Some(&scope))),
            redact: self.session.redact(),
        };
        let call = JudgedNetworkCall {
            host: network.host.clone(),
            protocol: network.protocol.clone(),
            request: effect.call.clone(),
            ctx: Some(setup.eval_scope.clone()),
        };
        let operation = lane.decide(policy, &call, self.signal).await;
        let Some(said) = operation.judged() else {
            return Ok(None);
        };
        let advice = JudgedDecision {
            advisory: true,
            ..said.clone()
        };
        self.session.on_permission(PermissionInfo {
            tool_call_id: Some(effect.request.tool_call.tool_call_id().to_owned()),
            title: effect.call.title.clone(),
            decision: "judged:advice".to_owned(),
            rule: Some(permission_rule_record(&advised(advice.clone()))),
            subagent: None,
        });
        Ok(Some(advice))
    }
}

/// What the record of a judge's advice says decided it: nothing typed, and the judge's word.
pub(super) fn advised(judged: JudgedDecision) -> PermissionExplanation {
    PermissionExplanation {
        judged: Some(judged),
        ..PermissionExplanation::new(PermissionDecision::Ask, PermissionBasis::Default)
    }
}
