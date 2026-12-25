//! A sandboxed command's ask for a host off its allowlist (#1136, #1150).
//!
//! Claude Code keeps a host it was allowed for the rest of its session, past any later change to
//! Orrery's policy, so no person is asked and nothing answers yes but the judge's session grant
//! (#1150): with the session's `network` judge on, a host the judge covers is allowed for this Claude
//! Code process, and the grant is checked again against the policy as it is now at every call, every
//! ask and before every prompt; once it no longer holds, the session stops Claude Code. Without that
//! judge Orrery sets a strict allowlist, so Claude Code never asks, and an ask that comes anyway is
//! denied unasked.
//!
//! This is the one place on this route where a judge's yes allows anything; its fetch and MCP verdicts
//! are advice to a person (#1146, #1149). The difference is the bound: what the judge allows here is
//! exactly what the sandbox's proxy then enforces, connections to that one host, which the rule's
//! `network.hosts` names; any other host, a redirect's included, is a new ask, judged again. What a
//! command sends to the host is not bounded, as with any host on the agent's own allowlist: a judged
//! host rule says that host may be reached, nothing more.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{AbortSignal, Result, json};
use orrery_contracts::acp::{PermissionOption, PermissionOptionKind, RequestPermissionRequest, ToolCallUpdate};
use orrery_contracts::agents::PermissionRuleRecord;
use orrery_guards::judged_lane::{ExplainUnder, JudgedNetworkCall, JudgedOperation};
use orrery_guards::permissions::{PermissionContext, explain_permission, permission_rule_record, resolve_permission};
use orrery_guards::policy_call::PolicyCall;
use orrery_js::regexp;
use orrery_js::string::len;
use orrery_model::permission::{JudgedDecision, PermissionBasis, PermissionExplanation, PermissionPolicy};
use orrery_model::permission_types::PermissionDecision;
use serde_json::Value;

use super::ask::Refuse;
use super::{
    AnswerNote, Asking, ClaudeSdkLiveTurn, ClaudeSdkPermissionBridge, as_input, declined_with, denials, without_allows,
};
use crate::js::text_of;

/// Claude Code's sandbox asking whether a sandboxed command may reach a host off its allowlist.
pub const CLAUDE_SANDBOX_NETWORK_ASK: &str = "SandboxNetworkAccess";
/// The protocol the judge is shown for a sandbox host ask (#1150): the ask names a host only, and the
/// sandbox's proxy carries any traffic to it once it is allowed.
pub const CLAUDE_SANDBOX_HOST_PROTOCOL: &str = "any";
/// What a person's yes to a sandbox host ask is called (#1150): what it really grants, since Claude
/// Code keeps an allowed host for the rest of its session.
pub const CLAUDE_SANDBOX_HOST_ALLOW: &str = "Allow for this Claude session";

/// The host a `SandboxNetworkAccess` ask names, lower-cased, or `None` when it is not one: a DNS name
/// or IPv4 address; nothing else is judged.
pub fn sandbox_ask_host(input: Option<&Value>) -> Option<String> {
    let host = text_of(input?.get("host"))?.to_lowercase();
    let named = regexp!(r"^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*$");
    ((1..=253).contains(&len(&host)) && named.test(&host)).then_some(host)
}

/// Why a session's host grants (#1150) no longer hold: the session stops Claude Code for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeSdkHostGrantRevoked {
    pub host: String,
    pub reason: HostGrantRevokedReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostGrantRevokedReason {
    /// The policy no longer lets the judge allow it.
    Changed,
    /// It could not be checked.
    Unreadable,
}

impl HostGrantRevokedReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Changed => "changed",
            Self::Unreadable => "unreadable",
        }
    }
}

/// The sandbox hosts allowed for this Claude Code process (#1150), by host. Claude Code keeps each one
/// for the rest of its session whatever Orrery later decides, so a grant is only as good as the check
/// that it still holds: the typed policy, with its allows taken away, still asks about the host, and
/// the lane's `still_covered` still holds (the same rule at the same revision, still matching, no typed
/// restriction). Once one does not, or the policy cannot be read, every grant is dropped,
/// `on_host_grant_revoked` stops Claude Code, and every later call and ask is denied. Nothing here is
/// ever written down.
#[derive(Default)]
pub(super) struct HostGrants {
    grants: RefCell<IndexMap<String, Rc<HostGrant>>>,
    revoked: Cell<bool>,
}

struct HostGrant {
    call: PolicyCall,
    /// Whether the judge's rule still allows it; a person's grant has no more to hold.
    still_covered: Option<Box<dyn Fn(&PermissionPolicy) -> bool>>,
}

impl ClaudeSdkPermissionBridge {
    pub fn host_grants(&self) -> usize {
        self.hosts.grants.borrow().len()
    }

    /// The typed answer for a host ask: a rule's allow never grants a host, so allows are taken away.
    fn host_answer(&self, policy: &PermissionPolicy, call: &PolicyCall) -> PermissionExplanation {
        self.explained(&without_allows(policy), call)
    }

    fn revoke_hosts(&self, host: String, reason: HostGrantRevokedReason) {
        if self.hosts.revoked.replace(true) {
            return;
        }
        self.hosts.grants.borrow_mut().clear();
        let message = "a judged sandbox host grant no longer holds; stopping Claude Code";
        self.o
            .logger
            .warn(message, json!({ "host": host, "reason": reason.as_str() }));
        if let Some(stop) = &self.o.on_host_grant_revoked {
            stop(ClaudeSdkHostGrantRevoked { host, reason });
        }
    }

    /// Reads the policy as it is now and tells whether every grant still holds (true with none); a grant
    /// that does not, or a policy that cannot be read, revokes them all and calls
    /// `on_host_grant_revoked` once.
    pub async fn check_host_grants(&self) -> bool {
        if self.hosts.revoked.get() {
            return false;
        }
        let Some(first) = self.hosts.grants.borrow().keys().next().cloned() else {
            return true;
        };
        let seen = Cell::new(false);
        let now = match self.policy(Some(&seen), None).await {
            Ok(now) if !seen.get() => now,
            _ => {
                let first = self.hosts.grants.borrow().keys().next().cloned().unwrap_or(first);
                self.revoke_hosts(first, HostGrantRevokedReason::Unreadable);
                return false;
            }
        };
        let grants: Vec<_> = self
            .hosts
            .grants
            .borrow()
            .iter()
            .map(|(host, grant)| (host.clone(), grant.clone()))
            .collect();
        for (host, grant) in grants {
            let holds = self.host_answer(&now, &grant.call).decision == PermissionDecision::Ask
                && grant.still_covered.as_ref().is_none_or(|holds| holds(&now));
            if !holds {
                self.revoke_hosts(host, HostGrantRevokedReason::Changed);
                return false;
            }
        }
        !self.hosts.revoked.get()
    }

    /// The lane's question under a policy, which a rule's allow never answers.
    fn host_explain(&self, call: &PolicyCall) -> ExplainUnder {
        let (call, scope) = (call.clone(), self.scope.clone());
        Rc::new(move |policy: &PermissionPolicy| explain_permission(&without_allows(policy), &call, Some(&scope)))
    }

    /// A sandbox host ask (#1150): allowed for the rest of this Claude Code process, and only while the
    /// turn that made it is live, by
    /// - a judged network rule that covers the host, through the network lane (#1184's checks: a typed
    ///   deny or ask for it closes the lane, a description holding a session secret is not sent, the
    ///   policy is read again after the verdict); or else
    /// - a person, asked with what the answer really grants: "Allow for this Claude session". A rule's
    ///   allow never grants a host, so the person is asked unless a typed deny refuses it.
    ///
    /// Either grant is checked again like any other (`check_host_grants`): a typed deny for the host
    /// later revokes a person's, and the session restarts Claude Code without it.
    pub(super) async fn sandbox_host_ask(
        self: &Rc<Self>,
        tool_input: &Value,
        signal: &AbortSignal,
        refuse: &Refuse<'_>,
    ) -> Result<Value> {
        let call = refuse.call;
        // Never with role subagents (#1141): a grant is Claude Code's whole process's, so a role held to
        // stricter rules would reach the host through it unasked (`claude_sdk_host_grants_on`).
        let host = sandbox_ask_host(Some(tool_input))
            .filter(|_| self.o.sandbox_host_grants && self.o.subagents.is_none() && self.local_host());
        let Some(host) = host else {
            return Ok(refuse.deny("deny:sandbox-network", denials::SANDBOX_NETWORK, None));
        };
        let Some(turn) = self.live_turn().filter(|_| !signal.aborted()) else {
            return Ok(refuse.deny("ask:no-turn", denials::NO_TURN, None));
        };
        let asking = self.asking_for_host(&turn, signal);
        let seen = Cell::new(false);
        let loaded = self.policy(Some(&seen), None).await?;
        // A layer that could not be read may hold the restriction that would close the lane.
        if seen.get() {
            return Ok(refuse.deny("deny:sandbox-network:unreadable", denials::SANDBOX_NETWORK, None));
        }
        let operation = match self.network_lane(self.host_explain(call)) {
            Some(lane) => {
                let asked = JudgedNetworkCall {
                    host: host.clone(),
                    protocol: CLAUDE_SANDBOX_HOST_PROTOCOL.to_owned(),
                    request: call.clone(),
                    ctx: Some(self.scope.clone()),
                };
                lane.decide(&loaded, &asked, &asking.signal).await
            }
            None => JudgedOperation::NotAllowed { judged: None },
        };
        let (judged, still_covered) = match operation {
            JudgedOperation::Allowed { judged, still_covered } => (judged, still_covered),
            JudgedOperation::NotAllowed { judged } => {
                return Ok(self
                    .person_host_ask(&host, tool_input, &asking, &loaded, judged, refuse)
                    .await);
            }
        };
        // The policy as it is now, at the handoff: still asking only, the allowing rule still there.
        let now = self.policy(Some(&seen), None).await?;
        let rule = Some(judged_record(judged));
        if seen.get()
            || self.host_answer(&now, call).decision != PermissionDecision::Ask
            || !still_covered(&now)
            || !(asking.live)()
        {
            return Ok(refuse.deny("judged:changed-since", denials::SANDBOX_NETWORK, rule));
        }
        self.grant_host(host, call, Some(still_covered));
        refuse.record("judged:host-session", rule);
        // Claude Code keeps the host for its session; the grant is what Orrery keeps checking.
        Ok(refuse.allow(as_input(Some(tool_input))))
    }

    fn grant_host(
        &self,
        host: String,
        call: &PolicyCall,
        still_covered: Option<Box<dyn Fn(&PermissionPolicy) -> bool>>,
    ) {
        let grant = HostGrant {
            call: call.clone(),
            still_covered,
        };
        self.hosts.grants.borrow_mut().insert(host, Rc::new(grant));
    }

    /// An ask no revoked session can answer.
    fn asking_for_host(self: &Rc<Self>, turn: &ClaudeSdkLiveTurn, signal: &AbortSignal) -> Asking {
        let asking = self.asking(turn, signal);
        let (bridge, live) = (self.clone(), asking.live.clone());
        Asking {
            live: Rc::new(move || live() && !bridge.hosts.revoked.get()),
            ..asking
        }
    }

    /// A person's answer to a sandbox host ask (#1150), when no judged rule allowed it: asked with the
    /// judge's view, if it gave one, and with options that say what a yes grants (one-time kinds only
    /// reach a person: the agent remembers nothing of Orrery's). A yes holds only if the policy, read
    /// again after the answer, still asks about the host and the turn is still live.
    async fn person_host_ask(
        self: &Rc<Self>,
        host: &str,
        tool_input: &Value,
        asking: &Asking,
        loaded: &PermissionPolicy,
        advice: Option<JudgedDecision>,
        refuse: &Refuse<'_>,
    ) -> Value {
        let call = refuse.call;
        let mut typed = self.host_answer(loaded, call);
        let advised = advice.is_some();
        if advised {
            typed.judged.clone_from(&advice);
        }
        let rule = permission_rule_record(&typed);
        let by_rule = || Some(rule.clone());
        if advised {
            refuse.record("judged:advisory", by_rule());
        }
        let shown = ToolCallUpdate::new(refuse.tool_use_id)
            .with_title(format!(
                "Let sandboxed commands reach {host} for the rest of this Claude session"
            ))
            .with_kind("fetch")
            .with("locations", json!([]))
            .with_raw_input(tool_input.clone())
            .with(
                "_meta",
                json!({ "claudeAgentSdk": { "toolName": CLAUDE_SANDBOX_NETWORK_ASK, "sandboxHost": host } }),
            );
        let options = vec![
            PermissionOption::new(
                "allow-session",
                CLAUDE_SANDBOX_HOST_ALLOW,
                PermissionOptionKind::AllowOnce,
            ),
            PermissionOption::new("reject", "Reject", PermissionOptionKind::RejectOnce),
        ];
        let answer_note = AnswerNote::default();
        let ask = PermissionContext {
            call: Some(call.clone()),
            signal: Some(asking.signal.clone()),
            scope: Some(self.scope.clone()),
            ask: self.person(asking, advice, &answer_note),
            ..PermissionContext::new(RequestPermissionRequest::new(&self.o.session_id, shown, options))
        };
        let Ok(asked) = resolve_permission(&without_allows(loaded), &ask).await else {
            return refuse.deny("ask:failed", denials::FAILED, by_rule());
        };
        if !(asking.live)() {
            let decision = format!("{}:turn-ended", asked.decision);
            return refuse.deny(decision, denials::CANCELLED, by_rule());
        }
        if asked.decision != "ask:allow_once" {
            let message = match asked.decision.as_str() {
                "ask:no-answerer" | "deny" => denials::SANDBOX_NETWORK.to_owned(),
                decision if decision.starts_with("ask:reject") => declined_with(answer_note.take().as_deref()),
                _ => denials::UNANSWERED.to_owned(),
            };
            let decision = if asked.decision == "deny" {
                "deny:sandbox-network"
            } else {
                &asked.decision
            };
            return refuse.deny(decision, &message, asked.rule.or_else(by_rule));
        }
        // The wait may have been long: the policy as it is now must still only ask about the host.
        let seen = Cell::new(false);
        let Ok(now) = self.policy(Some(&seen), None).await else {
            return refuse.deny("ask:host-session:failed", denials::FAILED, by_rule());
        };
        if seen.get() || self.host_answer(&now, call).decision != PermissionDecision::Ask || !(asking.live)() {
            return refuse.deny("ask:host-session:changed-since", denials::CHANGED, by_rule());
        }
        self.grant_host(host.to_owned(), call, None);
        refuse.record("ask:host-session", asked.rule.or_else(by_rule));
        // Claude Code keeps the host for its session; the grant is what Orrery keeps checking.
        refuse.allow(as_input(Some(tool_input)))
    }
}

/// What a judge's allow records: the sandbox host session grant (#1150) is its only use here.
fn judged_record(judged: JudgedDecision) -> PermissionRuleRecord {
    permission_rule_record(&PermissionExplanation {
        judged: Some(judged),
        ..PermissionExplanation::new(PermissionDecision::Allow, PermissionBasis::Judged)
    })
}
