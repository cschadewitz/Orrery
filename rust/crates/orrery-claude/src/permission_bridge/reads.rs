//! What Orrery does itself for Claude: the files it reads (#1142), its peer tools (#376) and its project
//! memory tools (#1815).

use std::rc::Rc;

use orrery_base::AbortSignal;
use orrery_contracts::acp::{PermissionOption, PermissionOptionKind, RequestPermissionRequest};
use orrery_contracts::agents::{FsAccess, OwnedFsBinding, PermissionRuleRecord};
use orrery_guards::judged_lane::{JudgedLaneOptions, JudgedRuleRef, judged_allow_still_holds, judged_lane};
use orrery_guards::memory_tool_names::ORRERY_MEMORY_SERVER;
use orrery_guards::owned_fs_gate::{explain_fs_call, fs_tool_call, stricter_explanation};
use orrery_guards::peer_tool_policy::{
    PeerToolPolicyOptions, PeerToolPolicyRefusal, PeerToolTurn, decide_peer_tool_call, peer_tool_policy_title,
};
use orrery_guards::peer_tools::ORRERY_PEERS_SERVER;
use orrery_guards::permissions::{
    PermissionContext, PermissionEvalContext, permission_rule_record, resolve_permission,
};
use orrery_guards::policy_call::{PolicyCall, policy_call_from_acp};
use orrery_mcp::memory_tool_policy_refusal;
use orrery_model::PermissionDecision;
use orrery_model::permission::{PermissionBasis, PermissionExplanation, PermissionPolicy};
use orrery_sys::crypto::random_uuid;
use serde_json::Value;

use super::{AnswerNote, ClaudeSdkPermissionBridge, declined_with, denials};

/// What the bridge decided for one read (`authorize_read`).
pub struct OrreryReadAuthorization {
    /// The live turn it was authorized in.
    pub turn_id: String,
    pub rule: PermissionRuleRecord,
    grant: Grant,
    target: ReadTarget,
    live: Rc<dyn Fn() -> bool>,
}

enum Grant {
    /// A rule's allow holds only while the policy still allows it.
    Rule,
    /// The lane's whole check again, against the policy as it is then, on the same request and file.
    Judged {
        call: Box<PolicyCall>,
        by: JudgedRuleRef,
        identities: Vec<String>,
    },
    /// A person's one-time answer holds unless the policy now denies it.
    Person,
}

/// The path as written and the file it reaches, the stricter answer standing.
struct ReadTarget {
    path: String,
    resolved: String,
    scope: PermissionEvalContext,
}

impl ReadTarget {
    fn explain(&self, policy: &PermissionPolicy) -> PermissionExplanation {
        let explain = |path| explain_fs_call(policy, path, FsAccess::Read, &self.scope);
        let written = explain(&self.path);
        if self.resolved == self.path {
            written
        } else {
            stricter_explanation(written, explain(&self.resolved))
        }
    }
}

impl OrreryReadAuthorization {
    /// `allow` by the policy, `judged` by a plain-language rule (#1148), or `ask:allow_once` by a
    /// person.
    pub fn decision(&self) -> &'static str {
        match self.grant {
            Grant::Rule => "allow",
            Grant::Judged { .. } => "judged",
            Grant::Person => "ask:allow_once",
        }
    }

    /// A judged read (#1148): the opened file must still have a single hard link, so no other name of it
    /// can sit outside the directories or under a protected path, as when the judge was shown it.
    pub fn single_link(&self) -> bool {
        matches!(self.grant, Grant::Judged { .. })
    }

    /// Whether `policy`, read again just before the I/O, still lets this read through.
    pub fn still_allowed(&self, policy: &PermissionPolicy) -> bool {
        match &self.grant {
            Grant::Rule => self.target.explain(policy).decision == PermissionDecision::Allow,
            Grant::Judged { call, by, identities } => {
                judged_allow_still_holds(policy, call, Some(&self.target.scope), by, identities, None)
            }
            Grant::Person => self.target.explain(policy).decision != PermissionDecision::Deny,
        }
    }

    /// Whether the turn it was authorized in is still the live one.
    pub fn live(&self) -> bool {
        (self.live)()
    }
}

impl ClaudeSdkPermissionBridge {
    /// One read Orrery performs itself (#1142), decided as the ACP route decides `fs/read_text_file`:
    /// the path as written and the file it reaches, the stricter answer standing; an allow reads it while
    /// the policy still allows it; an ask goes to a person with one-time options only, and after the
    /// answer the policy is read again and a deny since wins; anything else refuses, with what Claude is
    /// told. An answer Claude got for any earlier ask is not reused. Each decision is logged prefixed
    /// `fs:`.
    ///
    /// `binding` is the existing file the read is bound to: only a read of this very file may be judged
    /// (#1148).
    pub async fn authorize_read(
        self: &Rc<Self>,
        path: &str,
        resolved: &str,
        tool_use_id: Option<&str>,
        signal: &AbortSignal,
        binding: Option<&OwnedFsBinding>,
    ) -> Result<OrreryReadAuthorization, String> {
        let title = format!("Read {path}");
        let note = |decision: &str, rule: Option<PermissionRuleRecord>| {
            self.note(tool_use_id, &title, format!("fs:{decision}"), rule);
        };
        let refuse = |decision: &str, message: &str, rule: Option<PermissionRuleRecord>| {
            note(decision, rule);
            Err(message.to_owned())
        };
        let target = ReadTarget {
            path: path.to_owned(),
            resolved: resolved.to_owned(),
            scope: self.scope.clone(),
        };
        let Some(turn) = self.live_turn().filter(|_| !signal.aborted()) else {
            return refuse("no-turn", denials::NO_TURN, None);
        };
        let asking = self.asking(&turn, signal);
        let live = || (asking.live)();
        let Ok(loaded) = self.current_policy().await else {
            return refuse("failed", denials::FAILED, None);
        };
        if !live() {
            return refuse("turn-ended", denials::CANCELLED, None);
        }
        let explained = target.explain(&loaded);
        let rule = permission_rule_record(&explained);
        let by_rule = || Some(rule.clone());
        match explained.decision {
            PermissionDecision::Allow => {
                note("allow", by_rule());
                return Ok(OrreryReadAuthorization {
                    turn_id: turn.id,
                    rule,
                    grant: Grant::Rule,
                    target,
                    live: asking.live,
                });
            }
            PermissionDecision::Deny => {
                let message = if explained.basis == PermissionBasis::Protected {
                    denials::PROTECTED
                } else {
                    denials::POLICY
                };
                return refuse("deny", message, by_rule());
            }
            PermissionDecision::Ask => {}
        }
        let mut advice = None;
        // A plain-language rule may allow this one read, once (#1148, as #701 on the ACP route): only of a
        // path that is the file it reaches (no link), and only of the existing file the read is bound to, by
        // identity. The read then opens that file and checks identity and a single link on the descriptor,
        // so the file judged and the file read are one. Targets are checked on this machine's file system:
        // only a local session's are its own.
        if let Some(judge) = self.read_judge().filter(|_| self.local_host())
            && let Some(binding) = binding.filter(|binding| binding.exists)
            && resolved == path
        {
            // One canonical request for every policy check of this read, at decision and at I/O
            // (`explain_fs_call`'s).
            let canonical = fs_tool_call(path, FsAccess::Read, None);
            let canonical = RequestPermissionRequest::new(&self.o.session_id, canonical, Vec::new());
            let call = policy_call_from_acp(&canonical);
            let identities = vec![binding.identity.clone()];
            let lane = judged_lane(JudgedLaneOptions {
                judge: judge.judge,
                command: None,
                reload: self.reload(),
                reads: true,
                local_host: true,
                io: None,
                redact: judge.redact,
            });
            let decided = lane.decide(&loaded, &call, Some(&self.scope), &asking.signal, Some(&identities));
            let Ok(lane) = decided.await else {
                return refuse("judged:failed", denials::FAILED, by_rule());
            };
            if !live() {
                return refuse("turn-ended", denials::CANCELLED, by_rule());
            }
            let by = lane.judged.as_ref().and_then(|judged| {
                Some(JudgedRuleRef {
                    rule_id: judged.rule_id.clone()?,
                    rule_revision: judged.rule_revision.clone()?,
                })
            });
            if lane.decision == PermissionDecision::Allow
                && lane.basis == PermissionBasis::Judged
                && let Some(by) = by
            {
                let rule = permission_rule_record(&lane);
                note("judged", Some(rule.clone()));
                let call = Box::new(call);
                return Ok(OrreryReadAuthorization {
                    turn_id: turn.id,
                    rule,
                    grant: Grant::Judged { call, by, identities },
                    target,
                    live: asking.live,
                });
            }
            // Why the judge did not allow it goes with the ask.
            advice = lane.judged;
        }
        let id = tool_use_id.map_or_else(|| format!("orrery-fs-{}", random_uuid()), str::to_owned);
        let options = vec![
            PermissionOption::new("allow", "Allow once", PermissionOptionKind::AllowOnce),
            PermissionOption::new("reject", "Reject", PermissionOptionKind::RejectOnce),
        ];
        let shown = fs_tool_call(resolved, FsAccess::Read, Some(&id));
        let answer_note = AnswerNote::default();
        let ask = PermissionContext {
            signal: Some(asking.signal.clone()),
            scope: Some(self.scope.clone()),
            // The judge's recommendation goes with the ask, so the person sees it where they answer.
            ask: self.person(&asking, advice, &answer_note),
            ..PermissionContext::new(RequestPermissionRequest::new(&self.o.session_id, shown, options))
        };
        let Ok(asked) = resolve_permission(&loaded, &ask).await else {
            return refuse("ask:failed", denials::FAILED, by_rule());
        };
        if !live() {
            let decision = format!("{}:turn-ended", asked.decision);
            return refuse(&decision, denials::CANCELLED, by_rule());
        }
        // Only a person's one-time allow for this very read.
        if asked.decision != "ask:allow_once" {
            let message = match asked.decision.as_str() {
                "ask:no-answerer" => denials::NO_ANSWERER.to_owned(),
                decision if decision.starts_with("ask:reject") => declined_with(answer_note.take().as_deref()),
                "deny" | "deny:protected" => denials::POLICY.to_owned(),
                _ => denials::UNANSWERED.to_owned(),
            };
            return refuse(&asked.decision, &message, asked.rule.or_else(by_rule));
        }
        // The wait may have been long: the policy again, and the turn must still be live.
        let Ok(after) = self.current_policy().await else {
            return refuse("ask:allow_once:failed", denials::FAILED, by_rule());
        };
        let now = target.explain(&after);
        if now.decision == PermissionDecision::Deny {
            let rule = Some(permission_rule_record(&now));
            return refuse("ask:allow_once:denied-since", denials::CHANGED, rule);
        }
        if !live() {
            return refuse("ask:allow_once:turn-ended", denials::CANCELLED, by_rule());
        }
        note("ask:allow_once", by_rule());
        Ok(OrreryReadAuthorization {
            turn_id: turn.id,
            rule,
            grant: Grant::Person,
            target,
            live: asking.live,
        })
    }

    /// Orrery's peer tools (#376): one call decided by the policy as `orrery-peers: <tool>`, the grant
    /// standing in for the default only (`decide_peer_tool_call`). The refusal's fixed text, or `None`
    /// when it may run.
    pub async fn authorize_peer_tool(
        self: &Rc<Self>,
        tool: &str,
        tool_use_id: Option<&str>,
        signal: &AbortSignal,
    ) -> Option<&'static str> {
        let decided = self.authorize_own_tool(ORRERY_PEERS_SERVER, tool, None, tool_use_id, signal);
        decided.await.err().map(PeerToolPolicyRefusal::text)
    }

    /// Orrery's project memory tools (#1815): one call decided as `orrery-memory: <tool>`, the owner's
    /// opt-in standing in for the default only. The refusal's fixed text, or `None` when it may run.
    pub async fn authorize_memory_tool(
        self: &Rc<Self>,
        tool: &str,
        args: &Value,
        tool_use_id: Option<&str>,
        signal: &AbortSignal,
    ) -> Option<&'static str> {
        let decided = self.authorize_own_tool(ORRERY_MEMORY_SERVER, tool, Some(args), tool_use_id, signal);
        decided.await.err().map(memory_tool_policy_refusal)
    }

    async fn authorize_own_tool(
        self: &Rc<Self>,
        server: &str,
        tool: &str,
        raw_input: Option<&Value>,
        tool_use_id: Option<&str>,
        signal: &AbortSignal,
    ) -> std::result::Result<(), PeerToolPolicyRefusal> {
        let title = peer_tool_policy_title(tool, server);
        let note = |decision: String, rule| self.note(tool_use_id, &title, decision, rule);
        let Some(turn) = self.live_turn().filter(|_| !signal.aborted()) else {
            note("orrery:no-turn".to_owned(), None);
            return Err(PeerToolPolicyRefusal::NoTurn);
        };
        let asking = self.asking(&turn, signal);
        decide_peer_tool_call(PeerToolPolicyOptions {
            server,
            tool,
            raw_input,
            tool_call_id: tool_use_id,
            session_id: &self.o.session_id,
            policy: self.reload(),
            scope: self.scope.clone(),
            turn: PeerToolTurn {
                id: turn.id,
                signal: asking.signal,
            },
            live: asking.live,
            ask: self.o.ask_permission.clone(),
            on_ask_failed: self.o.on_ask_failed.clone(),
            note: &note,
        })
        .await
    }
}
