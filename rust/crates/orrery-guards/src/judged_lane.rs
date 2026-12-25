//! The judged lane (#702): where a plain-language rule gets to allow one call.
//!
//! A judged rule (`JudgedPermissionRule`) has a deterministic `match` and a criterion a judge applies
//! (#701's `JudgePermission`). The typed rules decide first and as before; this only ever turns their
//! `ask` or `deny` into an `allow` for this one call, and only inside hard boundaries checked here in
//! code before any judge is asked (`docs/preparation/review-judge-701/plain-language-rules.md`,
//! section 3):
//!
//! - Orrery's protected paths deny ahead of everything, judged or not;
//! - any typed `deny` or `ask` rule that matches the call anywhere in the policy closes the lane
//!   (`hard-boundary`), so a judge never overrides a restriction a person wrote, whatever the
//!   rule order;
//! - the call must be inside the safe envelope (`outside-envelope` otherwise): a known
//!   read-only kind (`read`, `search`), not command-like, with every target a single regular
//!   file Orrery itself resolved inside the workspace and outside every protected path
//!   (`verify_plain_rule_targets`);
//! - the targets are checked on the daemon's own file system, so the lane is open only for a
//!   session whose host is positively local; a remote host's files are not what the daemon
//!   sees, and checking these would verify nothing about them (#702 review);
//! - after an allow, the policy is read again: the rule must still be there with the same id and
//!   revision, still match, no restriction may have appeared, and the targets are verified
//!   again and must be the very files the judge was shown (same real paths, same file-system
//!   identities), not merely files that are still eligible. Anything else and the typed answer
//!   stands.
//!
//! The judge sees only the candidate rules' criteria and Orrery's own description of the call
//! (kind, title, the verified workspace-relative locations). Every failure is no match: the
//! typed rules, or the default, decide, and nothing is ever denied by a judge.
//!
//! The lane is off unless a session is given a judge. Turning it on is a setting (#701).

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, LocalBoxFuture, Result};
use orrery_contracts::agents::{
    JudgePermission, PlainRuleAction, PlainRuleAdvice, PlainRuleCandidate, PlainRuleJudgeInput, PlainRuleJudgeOutcome,
    PlainRuleMcpCall, PlainRuleNetwork, PlainRuleOutcome, PlainRuleRestrictions,
};
use orrery_js::{json, string};
use orrery_model::permission::{
    JudgedDecision, JudgedKind, JudgedPolicyRule, PermissionBasis, PermissionExplanation, PermissionPolicy,
};
use orrery_model::permission_types::{JudgedAdviceKind, PermissionDecision, PermissionRuleMatch, ToolKind};
use serde_json::{Map, Value, json};

use crate::permissions::{CallFacts, PermissionEvalContext, call_facts, explain_permission};
use crate::policy_call::PolicyCall;
use crate::verified_targets::{PlainRuleTargetIo, PlainRuleTargets, SystemTargetIo, verify_plain_rule_targets};

/// Reads the policy as it is now.
pub type ReloadPolicy = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<PermissionPolicy>>>;
/// Replaces the session's secret values in a text; a change means the text held one.
pub type Redact = Rc<dyn Fn(&str) -> String>;
/// The typed answer for one operation under a policy: what the route decides by.
pub type ExplainUnder = Rc<dyn Fn(&PermissionPolicy) -> PermissionExplanation>;

/// The kinds a judge may allow (#701, first rollout).
pub const PLAIN_RULE_JUDGED_KINDS: [&str; 2] = ["read", "search"];

/// `DEFAULT_PLAIN_RULE_LIMITS.maxCommandBytes`: the longest command or evidence a judge reads whole.
pub const PLAIN_RULE_MAX_COMMAND_BYTES: usize = 4_096;

/// The reason codes a verdict may carry, one family per verdict; none for a verdict that is not the
/// judge's own (`PLAIN_RULE_REASONS`).
pub fn plain_rule_reasons(verdict: &str) -> &'static [&'static str] {
    match verdict {
        "covered" => &["matches-criterion"],
        "not-covered" => &["outside-criterion", "excluded-by-criterion"],
        "unsure" => &["action-ambiguous", "criterion-ambiguous"],
        _ => &[],
    }
}

pub struct JudgedLaneOptions {
    /// #701's judge. A failure of it is treated as `unavailable`.
    pub judge: JudgePermission,
    /// The experimental `command` judge (#701 per-kind switches): asked about a command the agent asks to run, for a
    /// recommendation recorded with the ask. It never allows: the person still answers.
    pub command: Option<JudgePermission>,
    /// The policy as it is now, read again after the verdict and before answering.
    pub reload: ReloadPolicy,
    /// Whether reads and searches may be allowed through this lane (`true` in most routes). `false` for an agent's own
    /// permission ask, whose operation the agent carries out itself (#701 activation review): Orrery cannot show it reads
    /// the file the judge was shown, so the person is asked. Command advice still runs; it allows nothing.
    pub reads: bool,
    /// Whether the session's tool calls run on the daemon's own machine. Only then are the targets
    /// the check resolves the ones the agent reads; anything else keeps the lane closed.
    pub local_host: bool,
    /// The file system the target check reads; the daemon's own unless a test replaces it.
    pub io: Option<Rc<dyn PlainRuleTargetIo>>,
    /// Required (#701 review): every string the judge would be sent is checked first (`disclosable`), and a call
    /// holding a secret is not sent.
    pub redact: Redact,
}

/// Decides one call with the judged lane open: the typed answer, or an allow once by a judged rule. `bound` is the
/// file-system identities (`dev:ino`) of the targets the caller has already bound its own I/O to, index-aligned with
/// the call's locations (Orrery's file gate, #701 activation review). When given, the files the lane verifies and shows
/// the judge must be exactly those, before the judge is asked and again after its verdict; so the file the judge was
/// shown, the file the decision covers and the file the I/O opens (checked again on the descriptor) are one.
#[async_trait(?Send)]
pub trait JudgedLane {
    async fn decide(
        &self,
        policy: &PermissionPolicy,
        call: &PolicyCall,
        ctx: Option<&PermissionEvalContext>,
        signal: &AbortSignal,
        bound: Option<&[String]>,
    ) -> Result<PermissionExplanation>;
}

pub fn judged_lane(options: JudgedLaneOptions) -> Rc<dyn JudgedLane> {
    Rc::new(options)
}

#[async_trait(?Send)]
impl JudgedLane for JudgedLaneOptions {
    async fn decide(
        &self,
        policy: &PermissionPolicy,
        call: &PolicyCall,
        ctx: Option<&PermissionEvalContext>,
        signal: &AbortSignal,
        bound: Option<&[String]>,
    ) -> Result<PermissionExplanation> {
        let typed = explain_permission(policy, call, ctx);
        let io = self.io.as_deref().unwrap_or(&SystemTargetIo);
        // Protected paths and a typed allow need no judge: the one can't be opened, the other is
        // already the most a judged rule could give.
        if typed.basis == PermissionBasis::Protected || typed.decision == PermissionDecision::Allow {
            return Ok(typed);
        }
        if !self.local_host {
            return Ok(match self.reads.then(|| gate(policy, call, ctx, None)) {
                Some(Gate::Closed(Some(verdict))) => typed.with_judged(said_only(verdict)),
                _ => typed,
            });
        }
        if let Some(judge) = &self.command
            && typed.decision == PermissionDecision::Ask
            && let Some(advice) = advise_command(judge, policy, call, ctx, signal, &self.redact).await
        {
            return Ok(typed.with_judged(advice));
        }
        if !self.reads {
            return Ok(typed);
        }
        let (candidates, targets) = match gate(policy, call, ctx, Some(io)) {
            Gate::Closed(Some(verdict)) => return Ok(typed.with_judged(said_only(verdict))),
            Gate::Closed(None) => return Ok(typed),
            Gate::Open { candidates, targets } => (candidates, targets),
        };
        // The judge is shown only the files the caller's I/O is bound to: anything else is not what would be read.
        if bound.is_some_and(|bound| targets.identities != bound) {
            return Ok(typed.with_judged(said_only(OUTSIDE_ENVELOPE)));
        }
        let input = PlainRuleJudgeInput {
            rules: sent(&candidates),
            restrictions: UNRESTRICTED,
            action: PlainRuleAction {
                kind: call.kind.clone(),
                // Orrery's own label from the verified targets, never the agent's title (#701 activation review).
                title: orrery_label(&call.kind, &targets.locations),
                locations: targets.locations.clone(),
                in_workspace: true,
                targets_verified: true,
                ..Default::default()
            },
        };
        if !disclosable(&input, &*self.redact) {
            return Ok(typed.with_judged(said_only(OUTSIDE_ENVELOPE)));
        }
        let Ok(outcome) = (self.judge)(input, signal.clone()).await else {
            return Ok(typed.with_judged(said_only(UNAVAILABLE)));
        };
        let said = verdict_of(&outcome, None);
        if outcome.outcome != PlainRuleOutcome::Allow || signal.aborted() {
            return Ok(typed.with_judged(said));
        }
        // An allow must name a rule that was sent, at the revision sent.
        let Some(allowed) = named_by(&candidates, &outcome) else {
            return Ok(typed.with_judged(overturned(said, MALFORMED)));
        };
        // The wait may have been long: the rule, the restrictions and the targets are checked again
        // against the policy as it is now, before the answer (#701 design, section 5).
        let Ok(now) = (self.reload)().await else {
            return Ok(typed.with_judged(overturned(said, UNAVAILABLE)));
        };
        if signal.aborted() {
            return Ok(typed.with_judged(said));
        }
        let after = explain_permission(&now, call, ctx);
        if after.basis == PermissionBasis::Protected || after.decision == PermissionDecision::Allow {
            return Ok(after);
        }
        let still = match gate(&now, call, ctx, Some(io)) {
            Gate::Closed(_) => false,
            // The allow is for the files the judge was shown: the same ones, not ones still eligible.
            Gate::Open {
                candidates,
                targets: again,
            } => {
                candidates.iter().any(|rule| same_rule(rule, allowed))
                    && again == targets
                    && bound.is_none_or(|bound| again.identities == bound)
            }
        };
        if !still {
            return Ok(after.with_judged(overturned(said, CHANGED_SINCE)));
        }
        Ok(
            PermissionExplanation::new(PermissionDecision::Allow, PermissionBasis::Judged)
                .with_judged(allowed_by(said, allowed)),
        )
    }
}

const HARD_BOUNDARY: &str = "hard-boundary";
const OUTSIDE_ENVELOPE: &str = "outside-envelope";
const UNAVAILABLE: &str = "unavailable";
const MALFORMED: &str = "malformed";
const CHANGED_SINCE: &str = "changed-since";

/// What every judge is told here: the lanes are closed otherwise. The judge checks again.
const UNRESTRICTED: PlainRuleRestrictions = PlainRuleRestrictions {
    deny: false,
    ask: false,
};

/// The lane's own refusal, before or after any call.
fn said_only(verdict: &str) -> JudgedDecision {
    JudgedDecision {
        verdict: verdict.to_owned(),
        ..Default::default()
    }
}

/// `said` with the verdict a later check put in place of the judge's.
fn overturned(said: JudgedDecision, verdict: &str) -> JudgedDecision {
    JudgedDecision {
        verdict: verdict.to_owned(),
        ..said
    }
}

fn allowed_by(said: JudgedDecision, rule: &JudgedPolicyRule) -> JudgedDecision {
    JudgedDecision {
        rule_id: Some(rule.rule_id.clone()),
        rule_revision: Some(rule.rule_revision.clone()),
        ..said
    }
}

/// What a judge said, for the record. A judge that only advises adds that its covered verdict is a
/// recommendation, and by which rule.
fn verdict_of(outcome: &PlainRuleJudgeOutcome, kind: Option<JudgedKind>) -> JudgedDecision {
    let advised = outcome.outcome == PlainRuleOutcome::Advise;
    JudgedDecision {
        verdict: outcome.verdict.as_str().to_owned(),
        rule_id: outcome.rule_id.clone().filter(|id| advised && !id.is_empty()),
        rule_revision: None,
        reason_code: outcome.reason_code.map(|code| code.as_str().to_owned()),
        judge_config_ref: Some(outcome.judge_config_ref.clone()),
        kind,
        advisory: advised,
    }
}

fn sent(candidates: &[JudgedPolicyRule]) -> Vec<PlainRuleCandidate> {
    candidates
        .iter()
        .map(|rule| PlainRuleCandidate {
            rule_id: rule.rule_id.clone(),
            rule_revision: rule.rule_revision.clone(),
            criterion: rule.criterion.clone(),
        })
        .collect()
}

/// The rule of `candidates` an allow names, at the revision it was sent.
fn named_by<'a>(candidates: &'a [JudgedPolicyRule], outcome: &PlainRuleJudgeOutcome) -> Option<&'a JudgedPolicyRule> {
    candidates.iter().find(|rule| {
        Some(&rule.rule_id) == outcome.rule_id.as_ref() && Some(&rule.rule_revision) == outcome.rule_revision.as_ref()
    })
}

fn same_rule(a: &JudgedPolicyRule, b: &JudgedPolicyRule) -> bool {
    a.rule_id == b.rule_id && a.rule_revision == b.rule_revision
}

/// Whether everything a judge would be sent for one call can go as it is (#701 activation review): every string in
/// the whole input, the criteria and the action's kind, title, locations, command and MCP request alike, and every
/// object key, is checked against the session's known secret values. One holding a secret would reach the provider
/// only redacted, so the judge would not see what it decides about: the call is not sent and the person is asked
/// (`outside-envelope`). Nesting past a fixed depth is not sent either.
pub fn disclosable(input: &PlainRuleJudgeInput, redact: &dyn Fn(&str) -> String) -> bool {
    clean_value(&judge_input_json(input), redact, 0)
}

/// Whether no key or string in `value` holds a secret.
fn clean_value(value: &Value, redact: &dyn Fn(&str) -> String, depth: usize) -> bool {
    let clean = |text: &str| redact(text) == text;
    if depth > 32 {
        return false;
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => true,
        Value::String(text) => clean(text),
        Value::Array(items) => items.iter().all(|item| clean_value(item, redact, depth + 1)),
        Value::Object(fields) => fields
            .iter()
            .all(|(key, item)| clean(key) && clean_value(item, redact, depth + 1)),
    }
}

/// The input as the TypeScript object it stands for, its keys included.
fn judge_input_json(input: &PlainRuleJudgeInput) -> Value {
    let rules: Vec<_> = input
        .rules
        .iter()
        .map(|rule| json!({ "ruleId": rule.rule_id, "ruleRevision": rule.rule_revision, "criterion": rule.criterion }))
        .collect();
    let action = &input.action;
    let mut said = json!({
        "kind": action.kind,
        "title": action.title,
        "locations": action.locations,
        "inWorkspace": action.in_workspace,
        "targetsVerified": action.targets_verified,
    });
    if let Some(mcp) = &action.mcp {
        said["mcp"] = json!({ "server": mcp.server, "tool": mcp.tool, "arguments": mcp.arguments });
    }
    if let Some(command) = &action.command {
        said["command"] = json!(command);
    }
    if let Some(network) = &action.network {
        said["network"] = json!({ "host": network.host, "protocol": network.protocol });
    }
    if let Some(advice) = &action.advice {
        said["advice"] = json!({ "about": advice.about, "evidence": advice.evidence });
    }
    json!({
        "rules": rules,
        "restrictions": { "deny": input.restrictions.deny, "ask": input.restrictions.ask },
        "action": said,
    })
}

/// Orrery's own words for a read or search it verified, from the verified workspace-relative targets only.
fn orrery_label(kind: &str, locations: &[String]) -> String {
    let verb = if kind == "search" { "Search" } else { "Read" };
    format!("{verb} {}", locations.join(", "))
}

/// Whether a judged allow still holds for `call` under `policy` (#701 activation review): the same check the lane
/// made before asking the judge, on the same canonical request, against the policy as it is now. A typed allow
/// stands; otherwise no typed deny, ask or protected path may hold for the call anywhere in the policy, the allowing
/// rule must still be there at the same revision and still match, and the targets must verify again as the very
/// files allowed (`identities`), with every eligibility rule the judge relied on. The caller runs it in the step that
/// starts the I/O.
pub fn judged_allow_still_holds(
    policy: &PermissionPolicy,
    call: &PolicyCall,
    ctx: Option<&PermissionEvalContext>,
    rule: &JudgedRuleRef,
    identities: &[String],
    io: Option<&dyn PlainRuleTargetIo>,
) -> bool {
    let typed = explain_permission(policy, call, ctx);
    if typed.basis == PermissionBasis::Protected {
        return false;
    }
    match typed.decision {
        PermissionDecision::Deny => return false,
        PermissionDecision::Allow => return true,
        PermissionDecision::Ask => {}
    }
    match gate(policy, call, ctx, Some(io.unwrap_or(&SystemTargetIo))) {
        Gate::Closed(_) => false,
        Gate::Open { candidates, targets } => {
            candidates
                .iter()
                .any(|r| r.rule_id == rule.rule_id && r.rule_revision == rule.rule_revision)
                && targets.identities == identities
        }
    }
}

/// Names a judged rule at one revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgedRuleRef {
    pub rule_id: String,
    pub rule_revision: String,
}

enum Gate {
    /// With the lane's verdict, when a judged rule's match held.
    Closed(Option<&'static str>),
    Open {
        candidates: Vec<JudgedPolicyRule>,
        /// The verified real paths, workspace-relative: what the judge sees; and their file-system
        /// identities, which the allow is bound to.
        targets: PlainRuleTargets,
    },
}

/// Whether the judged lane is open for this call under `policy`, and which judged rules it would
/// ask about, in order. Closed without a verdict when no judged rule's match holds: the lane
/// never looked, so nothing is recorded. With no `io` the targets are not verified, so the lane is
/// closed whatever they are.
fn gate(
    policy: &PermissionPolicy,
    call: &PolicyCall,
    ctx: Option<&PermissionEvalContext>,
    io: Option<&dyn PlainRuleTargetIo>,
) -> Gate {
    let facts = call_facts(call, ctx);
    let candidates = plain_candidates(policy, |m| facts.matches(m, PermissionDecision::Allow));
    if candidates.is_empty() {
        return Gate::Closed(None);
    }
    // Any typed deny or ask that holds for the call, wherever it sits, closes the lane. A
    // command rule is a restriction on a command-like call, which is outside the envelope anyway.
    if restricted(policy, &facts) {
        return Gate::Closed(Some(HARD_BOUNDARY));
    }
    // A call claiming an MCP tool Orrery cannot verify is never allowed by anything (#1021).
    if facts.claimed || facts.command_like || !PLAIN_RULE_JUDGED_KINDS.contains(&facts.kind) {
        return Gate::Closed(Some(OUTSIDE_ENVELOPE));
    }
    let Some(io) = io else {
        return Gate::Closed(Some(OUTSIDE_ENVELOPE));
    };
    match verified(facts.kind, call, ctx, io) {
        Some(targets) => Gate::Open { candidates, targets },
        None => Gate::Closed(Some(OUTSIDE_ENVELOPE)),
    }
}

/// The judged rules whose match holds, less those of another lane. A rule about one relayed MCP tool is
/// the MCP lane's alone (#701): its match is deliberately empty. So is a network rule the network lane's
/// alone (#1184), and an advice rule the advice lanes'.
fn plain_candidates(policy: &PermissionPolicy, holds: impl Fn(&PermissionRuleMatch) -> bool) -> Vec<JudgedPolicyRule> {
    let plain = |rule: &&JudgedPolicyRule| rule.mcp.is_none() && rule.network.is_none() && rule.advice.is_none();
    let judged = policy.judged.iter().filter(plain);
    judged.filter(|rule| holds(&rule.r#match)).cloned().collect()
}

fn verified(
    kind: &str,
    call: &PolicyCall,
    ctx: Option<&PermissionEvalContext>,
    io: &dyn PlainRuleTargetIo,
) -> Option<PlainRuleTargets> {
    let cwd = ctx.and_then(|ctx| ctx.workspace_cwd.as_deref());
    let protected = ctx.and_then(|ctx| ctx.protected_paths.as_ref());
    verify_plain_rule_targets(kind, &call.locations, cwd, protected, io).ok()
}

/* ------------------------------------------------------------------------------------------------ *
 * The experimental classes (#701 per-kind switches, Cal on #701, 2026-11-23). Each is off unless the
 * owner turns it on in `review.plainRules.experimental.kinds` and grants its own disclosure, and each
 * keeps the same hard boundaries as the read lane: protected paths, any typed deny or ask that holds
 * for the call, an unreadable layer, and a policy read again after the verdict. A judge's yes allows
 * one operation once and is never saved as a standing grant.
 * ------------------------------------------------------------------------------------------------ */

/// Whether any typed restriction holds for the call, or a layer could not be read: the lane stays closed.
fn restricted(policy: &PermissionPolicy, facts: &CallFacts<'_>) -> bool {
    policy.commands_restricted
        || policy.rules.iter().any(|rule| {
            rule.decision != PermissionDecision::Allow
                && if rule.r#match.command.is_some() {
                    facts.command_like
                } else {
                    facts.matches_any_form(&rule.r#match, rule.decision)
                }
        })
}

/// The command text an `execute` ask carries, as the agent wrote it; the title when it sent none.
fn command_text(call: &PolicyCall) -> String {
    match call.raw_command() {
        Some(Value::String(command)) if !command.is_empty() => command.clone(),
        Some(Value::Array(parts)) if parts.iter().all(Value::is_string) => {
            let parts: Vec<_> = parts.iter().filter_map(Value::as_str).collect();
            parts.join(" ")
        }
        _ => call.title.clone(),
    }
}

/// A recommendation on a command the agent asks to run (`command`, advisory). `None` when no judged rule names
/// `execute` for it, or the lane is closed; otherwise the judge's verdict, marked advisory. The typed answer stands.
async fn advise_command(
    judge: &JudgePermission,
    policy: &PermissionPolicy,
    call: &PolicyCall,
    ctx: Option<&PermissionEvalContext>,
    signal: &AbortSignal,
    redact: &Redact,
) -> Option<JudgedDecision> {
    let advice = |verdict: &str| Some(advisory(JudgedKind::Command, verdict));
    let facts = call_facts(call, ctx);
    if facts.kind != "execute" || facts.claimed {
        return None;
    }
    let candidates = plain_candidates(policy, |m| {
        m.kind == Some(ToolKind::Execute) && facts.matches(m, PermissionDecision::Allow)
    });
    if candidates.is_empty() {
        return None;
    }
    if restricted(policy, &facts) {
        return advice(HARD_BOUNDARY);
    }
    let command = command_text(call);
    if command.is_empty() {
        return advice(OUTSIDE_ENVELOPE);
    }
    let input = PlainRuleJudgeInput {
        rules: sent(&candidates),
        restrictions: UNRESTRICTED,
        action: PlainRuleAction {
            kind: "execute".to_owned(),
            // Orrery's own label: the agent's title is not sent (#701 activation review). The command is what is judged.
            title: "Run a command".to_owned(),
            command: Some(command),
            ..Default::default()
        },
    };
    // Advice authorizes nothing, but it still sends the command to the judge: one holding a session secret is not
    // sent (#701 review).
    if !disclosable(&input, &**redact) {
        return advice(OUTSIDE_ENVELOPE);
    }
    let Ok(outcome) = judge(input, signal.clone()).await else {
        return advice(UNAVAILABLE);
    };
    Some(advised(JudgedKind::Command, &outcome))
}

/// A verdict that recommends and allows nothing.
fn advisory(kind: JudgedKind, verdict: &str) -> JudgedDecision {
    JudgedDecision {
        kind: Some(kind),
        advisory: true,
        ..said_only(verdict)
    }
}

/// The judge's verdict as a recommendation, naming its rule only when the judge advises by it.
fn advised(kind: JudgedKind, outcome: &PlainRuleJudgeOutcome) -> JudgedDecision {
    JudgedDecision {
        advisory: true,
        ..verdict_of(outcome, Some(kind))
    }
}

/// What an experimental lane answered: allowed once, or not, with what the judge said for the record.
pub enum JudgedOperation {
    Allowed {
        judged: JudgedDecision,
        /// Whether the allowing rule is still in `policy`, at the same revision: checked again at dispatch.
        still_covered: Box<dyn Fn(&PermissionPolicy) -> bool>,
    },
    NotAllowed {
        judged: Option<JudgedDecision>,
    },
}

impl JudgedOperation {
    pub fn allowed(&self) -> bool {
        matches!(self, Self::Allowed { .. })
    }

    pub fn judged(&self) -> Option<&JudgedDecision> {
        match self {
            Self::Allowed { judged, .. } => Some(judged),
            Self::NotAllowed { judged } => judged.as_ref(),
        }
    }

    fn not(judged: JudgedDecision) -> Self {
        Self::NotAllowed { judged: Some(judged) }
    }

    fn unasked() -> Self {
        Self::NotAllowed { judged: None }
    }
}

/// The `edits` class: advice on a write Orrery's own file gate performs (`fs/writeTextFile`), when the typed answer
/// is `ask` (#701 review). A verified path shows which file a write targets, not what it changes, and the
/// coordinator cannot tell whether a free-form criterion depends only on the path; so the judge's verdict is
/// recorded as a recommendation and the person still answers, as for commands. Only a judged rule naming kind
/// `edit` is asked about, the target must be one existing regular file Orrery resolves inside the workspace and
/// outside every protected path (read-only ones included), and only on the daemon's own machine. It never allows
/// anything.
pub struct JudgedEditAdvice {
    pub judge: JudgePermission,
    pub local_host: bool,
    /// The typed answer for the write under a policy: what the file gate decides by.
    pub explain: ExplainUnder,
    pub io: Option<Rc<dyn PlainRuleTargetIo>>,
    pub redact: Redact,
}

impl JudgedEditAdvice {
    /// `None` when no rule applies; otherwise the verdict, marked advisory.
    pub async fn advise(
        &self,
        policy: &PermissionPolicy,
        call: &PolicyCall,
        ctx: Option<&PermissionEvalContext>,
        signal: &AbortSignal,
    ) -> Option<JudgedDecision> {
        let advice = |verdict: &str| Some(advisory(JudgedKind::Edit, verdict));
        if !self.local_host || (self.explain)(policy).decision != PermissionDecision::Ask {
            return None;
        }
        let facts = call_facts(call, ctx);
        let candidates = plain_candidates(policy, |m| {
            m.kind == Some(ToolKind::Edit) && facts.matches(m, PermissionDecision::Allow)
        });
        if candidates.is_empty() {
            return None;
        }
        if facts.kind != "edit" || facts.claimed || facts.command_like || restricted(policy, &facts) {
            return advice(HARD_BOUNDARY);
        }
        let Some(targets) = verified("edit", call, ctx, self.io.as_deref().unwrap_or(&SystemTargetIo)) else {
            return advice(OUTSIDE_ENVELOPE);
        };
        let input = PlainRuleJudgeInput {
            rules: sent(&candidates),
            restrictions: UNRESTRICTED,
            action: PlainRuleAction {
                kind: "edit".to_owned(),
                // Orrery's own words for its own operation, with the verified path: never the absolute path.
                title: format!("Write {}", targets.locations.join(", ")),
                locations: targets.locations,
                in_workspace: true,
                targets_verified: true,
                ..Default::default()
            },
        };
        if !disclosable(&input, &*self.redact) {
            return advice(OUTSIDE_ENVELOPE);
        }
        let Ok(outcome) = (self.judge)(input, signal.clone()).await else {
            return advice(UNAVAILABLE);
        };
        let rule_id = outcome.rule_id.clone().filter(|id| !id.is_empty());
        Some(JudgedDecision {
            rule_revision: outcome.rule_revision.clone().filter(|_| rule_id.is_some()),
            rule_id,
            ..advised(JudgedKind::Edit, &outcome)
        })
    }
}

/// A call to a tool on an MCP server Orrery runs and relays. The server, tool and arguments are Orrery's
/// own facts about this one request.
#[derive(Debug, Clone)]
pub struct JudgedMcpCall {
    pub server: String,
    pub tool: String,
    pub arguments: Value,
    /// The call as the policy decides it.
    pub request: PolicyCall,
    pub ctx: Option<PermissionEvalContext>,
}

/// The `mcpCalls` class: a tool call to an MCP server Orrery itself runs and relays, when the typed answer is `ask`.
/// Only a judged rule whose `mcp` names this exact server and tool, as identifiers and never through the display
/// title, is asked about (#701 review). The judge sees only the top-level arguments those rules list, as they will be
/// sent; if a session secret is among them, the judge would not see what is sent, so the person is asked instead.
/// After an allow, the policy is read again: the typed answer must still be `ask` and the rule must still be there at
/// the same revision.
#[derive(Clone)]
pub struct JudgedMcpLane {
    pub judge: JudgePermission,
    pub reload: ReloadPolicy,
    /// The typed answer for the relayed call under a policy: what the relay decides by.
    pub explain: ExplainUnder,
    pub redact: Redact,
}

/// Which judged rules an operation's lane would ask about.
enum Look {
    None,
    Closed(&'static str),
    Open(Vec<JudgedPolicyRule>),
}

impl JudgedMcpCall {
    fn look(&self, policy: &PermissionPolicy) -> Look {
        let facts = call_facts(&self.request, self.ctx.as_ref());
        let candidates = rules_where(policy, |rule| {
            rule.mcp
                .as_ref()
                .is_some_and(|mcp| mcp.server == self.server && mcp.tool == self.tool)
                && only_kind(&rule.r#match, ToolKind::Other)
        });
        if candidates.is_empty() {
            Look::None
        } else if facts.claimed || restricted(policy, &facts) {
            Look::Closed(HARD_BOUNDARY)
        } else {
            Look::Open(candidates)
        }
    }
}

fn rules_where(policy: &PermissionPolicy, holds: impl Fn(&JudgedPolicyRule) -> bool) -> Vec<JudgedPolicyRule> {
    policy.judged.iter().filter(|rule| holds(rule)).cloned().collect()
}

/// Whether a match says nothing, or only that the kind is `kind`.
fn only_kind(m: &PermissionRuleMatch, kind: ToolKind) -> bool {
    let bare = PermissionRuleMatch {
        kind: m.kind,
        ..Default::default()
    };
    *m == bare && m.kind.is_none_or(|k| k == kind)
}

/// Whether the call is still one this lane may allow, under `policy`, by the same rule: the whole first check.
fn eligible(
    explain: &ExplainUnder,
    look: impl Fn(&PermissionPolicy) -> Look,
    policy: &PermissionPolicy,
    rule: &JudgedPolicyRule,
) -> bool {
    explain(policy).decision == PermissionDecision::Ask
        && matches!(look(policy), Look::Open(again) if again.iter().any(|r| same_rule(r, rule)))
}

impl JudgedMcpLane {
    pub async fn decide(
        &self,
        policy: &PermissionPolicy,
        call: &JudgedMcpCall,
        signal: &AbortSignal,
    ) -> JudgedOperation {
        let refused = |verdict: &str| JudgedDecision {
            kind: Some(JudgedKind::Mcp),
            ..said_only(verdict)
        };
        if (self.explain)(policy).decision != PermissionDecision::Ask {
            return JudgedOperation::unasked();
        }
        let candidates = match call.look(policy) {
            Look::None => return JudgedOperation::unasked(),
            Look::Closed(verdict) => return JudgedOperation::not(refused(verdict)),
            Look::Open(candidates) => candidates,
        };
        // Each rule is judged against only the arguments it lists (#701 review): rules listing the same
        // names share one call, in rule order, and no rule is shown another's projection.
        let mut groups: IndexMap<Vec<String>, Vec<JudgedPolicyRule>> = IndexMap::new();
        for rule in candidates {
            let mut names = rule
                .mcp
                .as_ref()
                .and_then(|mcp| mcp.arguments.clone())
                .unwrap_or_default();
            names.sort_by(|a, b| string::compare(a, b));
            names.dedup();
            groups.entry(names).or_default().push(rule);
        }
        let mut said: Option<JudgedDecision> = None;
        for (names, rules) in groups {
            if signal.aborted() {
                break;
            }
            // Evidence these rules need cannot be shown safely: they are left to the person.
            let Some(arguments) = disclosed_arguments(&call.arguments, &names, &*self.redact) else {
                said.get_or_insert_with(|| refused(OUTSIDE_ENVELOPE));
                continue;
            };
            let input = PlainRuleJudgeInput {
                rules: sent(&rules),
                restrictions: UNRESTRICTED,
                action: PlainRuleAction {
                    kind: "other".to_owned(),
                    title: format!("{}: {}", call.server, call.tool),
                    // Orrery runs this server and relays this request: the identity is its own, not the agent's claim.
                    targets_verified: true,
                    mcp: Some(PlainRuleMcpCall {
                        server: call.server.clone(),
                        tool: call.tool.clone(),
                        arguments,
                    }),
                    ..Default::default()
                },
            };
            // The whole description, server and tool names included, not only the arguments.
            if !disclosable(&input, &*self.redact) {
                said.get_or_insert_with(|| refused(OUTSIDE_ENVELOPE));
                continue;
            }
            let Ok(outcome) = (self.judge)(input, signal.clone()).await else {
                said = Some(refused(UNAVAILABLE));
                continue;
            };
            let judged = verdict_of(&outcome, Some(JudgedKind::Mcp));
            if outcome.outcome != PlainRuleOutcome::Allow || signal.aborted() {
                said = Some(judged);
                continue;
            }
            let look = {
                let call = call.clone();
                move |policy: &PermissionPolicy| call.look(policy)
            };
            return confirm(&self.reload, &self.explain, look, &rules, &outcome, judged, signal).await;
        }
        JudgedOperation::NotAllowed { judged: said }
    }
}

/// After an allow: the rule it names must be one that was sent, and the whole first check must still
/// hold against the policy as it is now. `still_covered` repeats it at the handoff.
async fn confirm(
    reload: &ReloadPolicy,
    explain: &ExplainUnder,
    look: impl Fn(&PermissionPolicy) -> Look + 'static,
    rules: &[JudgedPolicyRule],
    outcome: &PlainRuleJudgeOutcome,
    said: JudgedDecision,
    signal: &AbortSignal,
) -> JudgedOperation {
    let Some(allowed) = named_by(rules, outcome).cloned() else {
        return JudgedOperation::not(overturned(said, MALFORMED));
    };
    let Ok(now) = reload().await else {
        return JudgedOperation::not(overturned(said, UNAVAILABLE));
    };
    if signal.aborted() {
        return JudgedOperation::not(said);
    }
    if !eligible(explain, &look, &now, &allowed) {
        return JudgedOperation::not(overturned(said, CHANGED_SINCE));
    }
    let explain = explain.clone();
    JudgedOperation::Allowed {
        judged: allowed_by(said, &allowed),
        // At the handoff: the whole first check again, against the policy as it is then.
        still_covered: Box::new(move |policy| eligible(&explain, &look, policy, &allowed)),
    }
}

/// One network access an agent asks for, as Orrery read it from the ask: what the network lane decides.
#[derive(Debug, Clone)]
pub struct JudgedNetworkCall {
    /// The host, as the ask names it. Compared case-insensitively with a rule's `hosts`.
    pub host: String,
    /// The protocol, such as `https`.
    pub protocol: String,
    /// The access as the policy decides it: kind `fetch`, no command.
    pub request: PolicyCall,
    pub ctx: Option<PermissionEvalContext>,
}

impl JudgedNetworkCall {
    fn look(&self, policy: &PermissionPolicy) -> Look {
        let facts = call_facts(&self.request, self.ctx.as_ref());
        let host = self.host.to_lowercase();
        let listed = |hosts: &Option<Vec<String>>| {
            hosts
                .as_ref()
                .is_none_or(|hosts| hosts.iter().any(|h| h.to_lowercase() == host))
        };
        let candidates = rules_where(policy, |rule| {
            rule.mcp.is_none()
                && only_kind(&rule.r#match, ToolKind::Fetch)
                && rule.network.as_ref().is_some_and(|network| listed(&network.hosts))
        });
        if candidates.is_empty() {
            return Look::None;
        }
        // Only a plain access Orrery read: not a command, not a claimed MCP tool, of kind `fetch`.
        if facts.kind != "fetch" || facts.claimed || facts.command_like {
            return Look::Closed(OUTSIDE_ENVELOPE);
        }
        if restricted(policy, &facts) {
            return Look::Closed(HARD_BOUNDARY);
        }
        Look::Open(candidates)
    }
}

/// The `networkHosts` class (#1184 Codex, #1150 Claude SDK): network access an agent asks for, when the typed answer
/// is `ask`. The judge is shown only the host and protocol Orrery read from the ask, never a URL path or the command
/// the access is for, and only judged rules with `network` are asked about (a rule listing `hosts` only for a host
/// it lists). A covered verdict allows that one access once: the route answers with a one-time allow, never the
/// host amendment an agent may propose, so the next access asks again. The hard boundaries are the other classes':
/// any typed deny or ask that holds for the access, or an unreadable layer, closes the lane (`hard-boundary`); a
/// description holding a session secret is not sent (`outside-envelope`); after an allow the policy is read again
/// and the whole first check must still hold, and `still_covered` repeats it at the handoff.
#[derive(Clone)]
pub struct JudgedNetworkLane {
    pub judge: JudgePermission,
    pub reload: ReloadPolicy,
    /// The typed answer for the access under a policy: what the route decides by.
    pub explain: ExplainUnder,
    pub redact: Redact,
}

impl JudgedNetworkLane {
    pub async fn decide(
        &self,
        policy: &PermissionPolicy,
        call: &JudgedNetworkCall,
        signal: &AbortSignal,
    ) -> JudgedOperation {
        let refused = |verdict: &str| {
            JudgedOperation::not(JudgedDecision {
                kind: Some(JudgedKind::Network),
                ..said_only(verdict)
            })
        };
        if (self.explain)(policy).decision != PermissionDecision::Ask {
            return JudgedOperation::unasked();
        }
        let candidates = match call.look(policy) {
            Look::None => return JudgedOperation::unasked(),
            Look::Closed(verdict) => return refused(verdict),
            Look::Open(candidates) => candidates,
        };
        let input = PlainRuleJudgeInput {
            rules: sent(&candidates),
            restrictions: UNRESTRICTED,
            action: PlainRuleAction {
                kind: "fetch".to_owned(),
                // Orrery's own words from the host and protocol it read, never the agent's title.
                title: format!("Network access to {} ({})", call.host, call.protocol),
                // The host is Orrery's reading of the ask's own structured field, not the agent's title.
                targets_verified: true,
                network: Some(PlainRuleNetwork {
                    host: call.host.clone(),
                    protocol: call.protocol.clone(),
                }),
                ..Default::default()
            },
        };
        if !disclosable(&input, &*self.redact) {
            return refused(OUTSIDE_ENVELOPE);
        }
        let Ok(outcome) = (self.judge)(input, signal.clone()).await else {
            return refused(UNAVAILABLE);
        };
        let said = verdict_of(&outcome, Some(JudgedKind::Network));
        if outcome.outcome != PlainRuleOutcome::Allow || signal.aborted() {
            return JudgedOperation::not(said);
        }
        let look = {
            let call = call.clone();
            move |policy: &PermissionPolicy| call.look(policy)
        };
        confirm(&self.reload, &self.explain, look, &candidates, &outcome, said, signal).await
    }
}

/// The arguments a judge may see for a relayed tool call (#701 review): only the top-level `names` one
/// group of rules lists, with their values exactly as they will be sent, as a JSON object string.
/// `None` when that cannot be shown safely: arguments that are not an object while a name is
/// listed, or a listed name or value holding a session secret, which the judge could only see
/// redacted. Each name and every string inside each value is checked before serialization, and the
/// serialized text once more, as defense in depth. The person decides those instead.
fn disclosed_arguments(arguments: &Value, names: &[String], redact: &dyn Fn(&str) -> String) -> Option<String> {
    if names.is_empty() {
        return Some("{}".to_owned());
    }
    let arguments = arguments.as_object()?;
    let clean = |text: &str| redact(text) == text;
    let mut picked = Map::new();
    for name in names {
        if !clean(name) {
            return None;
        }
        let Some(value) = arguments.get(name) else {
            continue;
        };
        if !clean_value(value, redact, 0) {
            return None;
        }
        picked.insert(name.clone(), value.clone());
    }
    let mut picked = Value::Object(picked);
    json::normalize(&mut picked);
    let text = json::stringify(&picked);
    clean(&text).then_some(text)
}

/// The judge's note a permission ask carries (#701; `JudgeAskNote` in the protocol), from what a lane
/// decided: the verdict, the class asked about, whether it is a recommendation, and only what still holds for that
/// verdict. A reason code is kept only when it belongs to the verdict's own family, and the rule only with
/// `covered`: a favourable verdict that a later check overturned (`changed-since`, `malformed`, `unavailable`)
/// keeps neither, so the note never repeats "your rule covers this" about a call it no longer covers. Never the
/// rule's revision (a content digest) or which judge configuration decided: as on `agent.permission`.
pub fn ask_judge_note(judged: &JudgedDecision) -> Map<String, Value> {
    let mut note = Map::new();
    note.insert("verdict".into(), json!(judged.verdict));
    if let Some(kind) = judged.kind {
        note.insert("kind".into(), json!(kind.as_str()));
    }
    if judged.advisory {
        note.insert("advisory".into(), json!(true));
    }
    if let Some(code) = &judged.reason_code
        && plain_rule_reasons(&judged.verdict).contains(&code.as_str())
    {
        note.insert("reasonCode".into(), json!(code));
    }
    if let Some(rule_id) = judged.rule_id.as_ref().filter(|id| !id.is_empty())
        && judged.verdict == "covered"
    {
        note.insert("ruleId".into(), json!(rule_id));
    }
    note
}

/// The advice kinds (#1151, #1152): a recommendation on one ask Orrery describes itself, by the judged rules whose
/// `advice` names that kind. Advice only: it allows, answers and blocks nothing, so no typed rule closes it, and the
/// caller only shows or records it.
#[derive(Clone)]
pub struct JudgedAdvice {
    pub judge: JudgePermission,
    pub redact: Redact,
}

/// One ask Orrery describes itself.
#[derive(Debug, Clone)]
pub struct AdviceAsk {
    pub about: JudgedAdviceKind,
    pub title: String,
    /// Orrery's own description of the ask, built by the caller from its facts; parts of it may be agent- or
    /// server-controlled text, which the judge screens and bounds.
    pub evidence: Map<String, Value>,
}

impl JudgedAdvice {
    /// `None` when no rule names the kind; otherwise the verdict, marked advisory. Nothing holding a session secret
    /// is sent.
    pub async fn advise(
        &self,
        policy: &PermissionPolicy,
        ask: &AdviceAsk,
        signal: &AbortSignal,
    ) -> Option<JudgedDecision> {
        let class = ask.about.class();
        let advice = |verdict: &str| Some(advisory(class, verdict));
        let candidates = rules_where(policy, |rule| rule.advice == Some(ask.about));
        if candidates.is_empty() {
            return None;
        }
        let evidence = json::stringify(&ask.evidence);
        // More than the judge reads whole is not sent cut: the person decides it without a recommendation.
        if evidence.len() > PLAIN_RULE_MAX_COMMAND_BYTES {
            return advice(OUTSIDE_ENVELOPE);
        }
        let input = PlainRuleJudgeInput {
            rules: sent(&candidates),
            restrictions: UNRESTRICTED,
            action: PlainRuleAction {
                kind: class.as_str().to_owned(),
                title: ask.title.clone(),
                advice: Some(PlainRuleAdvice {
                    about: class.as_str().to_owned(),
                    evidence,
                }),
                ..Default::default()
            },
        };
        if !disclosable(&input, &*self.redact) {
            return advice(OUTSIDE_ENVELOPE);
        }
        let Ok(outcome) = (self.judge)(input, signal.clone()).await else {
            return advice(UNAVAILABLE);
        };
        Some(advised(class, &outcome))
    }
}
