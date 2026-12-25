//! Permission policy evaluation for ACP `session/request_permission`, and the sidecar file
//! that "allow always" writes to.
//!
//! Orrery is usually unattended, so an agent that declares no policy gets the conservative one
//! (`DEFAULT_PERMISSION_POLICY` in `orrery-model`): reads, searches and edits inside the run's
//! workspace are allowed and logged, and everything else — `execute`, the network, a path in
//! a sibling checkout — is `ask`. Rules can deny, allow or route specific tool kinds/paths to
//! a human (or, in ACP-facade mode, to the upstream client that launched Orrery).
//!
//! An `ask` nobody can answer is refused, not parked: `resolve_permission` with no `ask`
//! callback, and a `PausingHumanInput` that declines to persist a permission question,
//! both come back `cancelled`, which ends the tool call rather than the run.
//!
//! A policy has two halves and a floor. The configured half is `agents[].permissions` in
//! `orrery.config.yaml`: hand-curated, and no place for a machine to append. The written half
//! is `orrery.permissions.json` beside it — the workspace sidecar, added to whenever someone
//! answers a prompt with "always", and layered *under* the configured rules so configuration
//! always outranks it. The file is plain JSON with provenance on every rule because a
//! standing permission grant ought to be something a teammate can read in a diff. The floor
//! is `DEFAULT_PERMISSION_POLICY`, appended last by `load_effective_permission_policy`, so that
//! a `deny` from either half outranks it (#140).
//!
//! The sidecar is read *per ask*, not per session (#271): the session driver calls
//! `load_effective_permission_policy` from its `session/request_permission` handler, so a rule
//! recorded while a run is in flight — somebody answering "always" in the app — decides the
//! very next tool call rather than only the next session. The file is two levels of nesting
//! deep and an ask is already a round trip to an agent, so re-reading it costs nothing worth
//! caching against.
//!
//! Ahead of every layer sit Orrery's own files (`ProtectedPaths`, C4-01). With no `workspace:`
//! configured the run's workspace *is* the config directory, so the config, the sidecar, the
//! store and `auth/` are all "inside the workspace" — and an agent allowed to edit the sidecar
//! could allow itself everything. No rule reaches them: configured, written or default.
//!
//! The schemas, the layering and the derivation are in `orrery-model`'s `permission`; the reading,
//! writing, locking and the physical path checks are here:
//!
//! - this module: `explain_permission`, the one evaluation;
//! - `protected`: Orrery's own files and how a path is resolved to one;
//! - `resolve`: one ask from policy to answer;
//! - `sidecar`: the file.

mod protected;
mod resolve;
mod sidecar;

pub use protected::{PathAccess, existing_directory_within, physical_path_of, protected_path_for};
pub(crate) use protected::{realpath, segments_within, split_segments};
pub use resolve::*;
pub use sidecar::*;

use std::borrow::Cow;

use orrery_contracts::agents::ProtectedPaths;
use orrery_js::regexp::RegExp;
use orrery_model::command_words::{
    CommandPart, command_catches, mcp_tool_title, neutral_part, parse_command, parse_command_pattern,
};
use orrery_model::permission::{
    PermissionBasis, PermissionExplanation, PermissionPolicy, permission_path_forms, unverified_execute_allowed,
    workspace_relative_path,
};
use orrery_model::permission_types::{PermissionDecision, PermissionRuleMatch, PermissionRuleMatchScope};
use serde_json::Value;

use crate::policy_call::PolicyCall;

/// What a rule's paths are relative to. Rules Orrery writes are workspace-relative so that the
/// same grant still fires in the next run's git worktree, which sits at a different absolute
/// path; without a workspace only absolute rules can match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionEvalContext {
    /// Absolute path of the run's workspace (`Run.workspace.cwd`).
    pub workspace_cwd: Option<String>,
    /// Orrery's own files: a call that would touch one is denied ahead of every rule (C4-01).
    pub protected_paths: Option<ProtectedPaths>,
}

/// The policy's answer for one call, whichever route it came by (#1119).
pub fn decide_permission(
    policy: &PermissionPolicy,
    call: &PolicyCall,
    ctx: Option<&PermissionEvalContext>,
) -> PermissionDecision {
    explain_permission(policy, call, ctx).decision
}

/// `decide_permission`'s answer with what decided it (#702): Orrery's protected paths, the rule
/// that matched (its index in `policy.rules` and, when the loader recorded one, its origin), the
/// fallthrough, or the command restriction. This is the one evaluation; `decide_permission` is
/// its decision. It reads only the neutral call (`PolicyCall`, #1119), so every route that maps
/// into it is decided by this same code.
pub fn explain_permission(
    policy: &PermissionPolicy,
    call: &PolicyCall,
    ctx: Option<&PermissionEvalContext>,
) -> PermissionExplanation {
    if protected::protected_location(call, ctx).is_some() {
        return PermissionExplanation::new(PermissionDecision::Deny, PermissionBasis::Protected);
    }
    let mut found = Rules {
        policy,
        call,
        facts: call_facts(call, ctx),
    }
    .decide();
    if let (Some(index), Some(origins)) = (found.rule_index, &policy.origins)
        && origins.len() == policy.rules.len()
    {
        found.origin = origins.get(index).cloned();
    }
    found
}

/// Which form of the title a pass matches title rules by. Only the call's own can allow.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TitleForm<'a> {
    Own,
    /// The claimed `server: tool` (#1021).
    Claim,
    /// Another route's form of it (#1119 review).
    Other(&'a str),
}

/// One call decided by a policy's rules, first match wins, with nothing ahead of it.
///
/// A `command` rule (#702) is matched per simple command: an `execute` call's command is split
/// on `&&`, `;`, `|` and the like, each part is decided by the first rule that matches *it*,
/// and one denied part denies the call. Otherwise the call is asked: once any layer restricts
/// commands by their words, no `execute` call is allowed without a person, whether the allow
/// would have come from an older title rule, a kindless rule or the fallthrough, and whether or
/// not the agent sent the command apart from its title (`unverified_execute_allowed`, #702
/// review). Every other kind of rule matches the call as a whole, as before, and a policy with
/// no `command` rule decides exactly as it did.
struct Rules<'a> {
    policy: &'a PermissionPolicy,
    call: &'a PolicyCall,
    facts: CallFacts<'a>,
}

impl Rules<'_> {
    /// Once commands are restricted by their words, no allow decides an `execute`, an
    /// unclassified call or one whose input carries a command (#702 review): skipping them lets a
    /// restriction later in the list still be reached, and nothing approves a call whose command
    /// Orrery cannot vouch for.
    fn restricted(&self) -> bool {
        (self.facts.kind == "execute" || self.facts.command_like) && !unverified_execute_allowed(self.policy)
    }

    /// With first match wins, a rule one title form meets could shadow a stricter one later in the
    /// list that only another form meets. So the call is decided once by its own title, then once
    /// by each further form it has (the claimed `server: tool`, #1021; another route's title,
    /// #1119), each pass on its own, and the strictest answer stands. A call is never decided more
    /// loosely than its own title alone would decide it, and a call with no further form is decided
    /// exactly as before (#1021 review).
    fn decide(&self) -> PermissionExplanation {
        let mut answer = self.pass(TitleForm::Own, false);
        let mut consider = |candidate: PermissionExplanation| {
            let (new, old) = (strictness(candidate.decision), strictness(answer.decision));
            // On a tie only the attribution can differ: a rule another form met is cited ahead of a
            // fallthrough.
            let cited = answer.basis != PermissionBasis::Rule && candidate.basis == PermissionBasis::Rule;
            if new > old || (new == old && cited) {
                answer = candidate;
            }
        };
        if self.facts.claimed_title.is_some() {
            consider(self.pass(TitleForm::Claim, false));
        }
        for other in &self.call.title_forms {
            consider(self.pass(TitleForm::Other(other), false));
        }
        // A call whose title is uncertain meets every title restriction, so an `ask` early in the
        // list could stand in front of a `deny` later in it that the real title would meet. Any deny
        // that may hold for it wins (#1119 review).
        if self.call.approximate {
            let denied = self.pass(TitleForm::Own, true);
            if denied.decision == PermissionDecision::Deny {
                consider(denied);
            }
        }
        answer
    }

    /// `deny_only`: a pass that only looks for a deny (#1119 review).
    fn pass(&self, form: TitleForm<'_>, deny_only: bool) -> PermissionExplanation {
        if self.restricted() {
            self.decide_parts(form, deny_only)
        } else {
            self.first_match(None, form, deny_only)
        }
    }

    /// A policy with command rules: decide each part, take the strictest, and never allow. An
    /// allow from an older rule, a kindless rule or the fallthrough is unverified (#702 review).
    fn decide_parts(&self, form: TitleForm<'_>, deny_only: bool) -> PermissionExplanation {
        let parts = self.call.command_text().map(|text| parse_command(&text).parts);
        let parts: Vec<_> = parts.iter().flatten().filter(|part| !neutral_part(part)).collect();
        let decisions: Vec<_> = if parts.is_empty() {
            vec![self.first_match(None, form, deny_only)]
        } else {
            parts
                .into_iter()
                .map(|part| self.first_match(Some(part), form, deny_only))
                .collect()
        };
        // The first denied part is what denied the call. Otherwise it is asked, and the record cites
        // the first part an explicit ask rule decided, ahead of any part that only fell through to
        // an ask default; failing both, the restriction itself, when every part would have been
        // allowed. Only the attribution depends on this order, never the outcome (#702 review).
        let first = |wanted: PermissionDecision, by_rule: bool| {
            decisions
                .iter()
                .find(|d| d.decision == wanted && (!by_rule || d.basis == PermissionBasis::Rule))
                .cloned()
        };
        first(PermissionDecision::Deny, false)
            .or_else(|| first(PermissionDecision::Ask, true))
            .or_else(|| first(PermissionDecision::Ask, false))
            .unwrap_or_else(|| PermissionExplanation::new(PermissionDecision::Ask, PermissionBasis::CommandRestricted))
    }

    fn first_match(&self, part: Option<&CommandPart>, form: TitleForm<'_>, deny_only: bool) -> PermissionExplanation {
        let restricted = self.restricted();
        let claimed = self.facts.claimed;
        let other_form = matches!(form, TitleForm::Other(_));
        // In a pass by another route's form of the title, only the title restrictions that form
        // meets count, all of them and not only the first: no allow or other rule can end the pass
        // ahead of a deny, and what it found only ever adds to the call's own answer (#1303 review).
        let mut strictest: Option<PermissionExplanation> = None;
        for (index, rule) in self.policy.rules.iter().enumerate() {
            let m = &rule.r#match;
            let allows = rule.decision == PermissionDecision::Allow;
            if (restricted || claimed) && allows {
                continue;
            }
            if deny_only && rule.decision != PermissionDecision::Deny {
                continue;
            }
            if other_form && (allows || m.title_pattern.is_none()) {
                continue;
            }
            if !self.facts.matches_form(m, rule.decision, form) {
                continue;
            }
            if let Some(command) = &m.command {
                // A command is only ever an `execute`'s, and a part that is not there matches no rule.
                // A command rule never allows (`COMMAND_ALLOW_REFUSED`): the loaders refuse or ignore
                // one, and this skips any that got here another way.
                let Some(part) = part.filter(|_| restricted && !allows) else {
                    continue;
                };
                if !parse_command_pattern(command).is_some_and(|pattern| command_catches(&pattern, part)) {
                    continue;
                }
            }
            let found = PermissionExplanation {
                rule_index: Some(index),
                ..PermissionExplanation::new(rule.decision, PermissionBasis::Rule)
            };
            if !other_form {
                return found;
            }
            if strictest
                .as_ref()
                .is_none_or(|s| strictness(found.decision) > strictness(s.decision))
            {
                strictest = Some(found);
            }
        }
        // Nothing that form meets: the pass adds nothing (an allow is never stricter than an answer).
        if other_form {
            return strictest
                .unwrap_or_else(|| PermissionExplanation::new(PermissionDecision::Allow, PermissionBasis::Default));
        }
        if claimed && self.policy.default == PermissionDecision::Allow {
            return PermissionExplanation::new(PermissionDecision::Ask, PermissionBasis::UnverifiedIdentity);
        }
        PermissionExplanation::new(self.policy.default, PermissionBasis::Default)
    }
}

/// The facts about one call that every rule is matched against: its kind, whether it could be a
/// command, and whether a rule's `match` holds for it. Command words are not compared here;
/// a `command` match is decided per part by `explain_permission`.
pub struct CallFacts<'a> {
    pub kind: &'a str,
    pub command_like: bool,
    /// The call claims an MCP tool Orrery cannot verify (#1021), or is `approximate` (#1119 review):
    /// no allow decides it.
    pub claimed: bool,
    /// The claimed `server: tool`, when the claim names both plainly.
    pub claimed_title: Option<String>,
    /// Other forms of the call's title (`PolicyCall.title_forms`): each can restrict, never allow.
    pub title_forms: &'a [String],
    title: &'a str,
    approximate: bool,
    cwd: Option<Cow<'a, str>>,
    paths: Vec<String>,
    all_inside: bool,
    any_outside: bool,
}

pub fn call_facts<'a>(call: &'a PolicyCall, ctx: Option<&'a PermissionEvalContext>) -> CallFacts<'a> {
    // An MCP tool the call's own metadata names (#1021): Gemini CLI leaves the server out of its
    // title and puts it only there. The agent wrote it and Orrery cannot check it, so it is a
    // claim: a deny or ask rule is tested against the claimed `server: tool` as well as the
    // agent's title, so a restriction written for either form holds, but no allow of any kind
    // decides the call. It stays on the one-time path, asked each time unless something denies
    // it, and a grant on one server cannot reach the same tool name on another. Matching by the
    // claim may only add restrictions, never weaken one (#1021 review): see `Rules::decide`.
    let claim = call.mcp_claim.as_ref();
    // A call the agent did not classify could be a command under another name, and so could one
    // that carries a command in its input whatever kind it claims: the kind is the adapter's
    // advice, not a fact Orrery checked (#702 review).
    let has_command = match call.raw_command() {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    };
    let cwd = ctx.and_then(|ctx| ctx.workspace_cwd.as_deref());
    let inside = |path: &String| workspace_relative_path(path, cwd).is_some();
    CallFacts {
        kind: &call.kind,
        command_like: call.kind == "other" || has_command,
        claimed: claim.is_some() || call.approximate,
        claimed_title: claim.and_then(|claim| claim.identity.as_ref()).map(mcp_tool_title),
        title_forms: &call.title_forms,
        title: &call.title,
        approximate: call.approximate,
        paths: call
            .locations
            .iter()
            .flat_map(|p| permission_path_forms(p, cwd))
            .collect(),
        // Both are false for a call with no locations, so `scope` never matches one (#140).
        all_inside: !call.locations.is_empty() && call.locations.iter().all(inside),
        any_outside: !call.locations.iter().all(inside),
        cwd: cwd.map(Cow::Borrowed),
    }
}

impl CallFacts<'_> {
    /// Whether a rule's `match` holds, its title tested against the agent's title.
    pub fn matches(&self, m: &PermissionRuleMatch, decision: PermissionDecision) -> bool {
        self.matches_form(m, decision, TitleForm::Own)
    }

    /// Whether any typed restriction would hold by the call's own title, by the claimed
    /// `server: tool`, or by another form of its title: what closes the judged lane.
    pub fn matches_any_form(&self, m: &PermissionRuleMatch, decision: PermissionDecision) -> bool {
        self.matches(m, decision)
            || self.matches_form(m, decision, TitleForm::Claim)
            || self
                .title_forms
                .iter()
                .any(|form| self.matches_form(m, decision, TitleForm::Other(form)))
    }

    fn matches_form(&self, m: &PermissionRuleMatch, decision: PermissionDecision, form: TitleForm<'_>) -> bool {
        // A command rule also reaches a command-like call of another kind, so its restriction is
        // not dodged by leaving the kind out or giving a wrong one.
        if m.kind.is_some_and(|kind| kind.as_str() != self.kind) && !(m.command.is_some() && self.command_like) {
            return false;
        }
        match m.scope {
            Some(PermissionRuleMatchScope::Workspace) if !self.all_inside => return false,
            Some(PermissionRuleMatchScope::OutsideWorkspace) if !self.any_outside => return false,
            _ => {}
        }
        if let Some(pattern) = m.title_pattern.as_deref().filter(|pattern| !pattern.is_empty())
            && !self.title_matches(pattern, decision, form)
        {
            return false;
        }
        let cwd = self.cwd.as_deref();
        if let Some(path) = &m.path
            && !permission_path_forms(path, cwd).iter().any(|w| self.paths.contains(w))
        {
            return false;
        }
        if let Some(prefix) = m.path_prefix.as_deref().filter(|prefix| !prefix.is_empty()) {
            let mut prefixes = permission_path_forms(prefix, cwd);
            prefixes.retain(|p| !p.is_empty());
            let under = |path: &String| prefixes.iter().any(|prefix| path.starts_with(prefix.as_str()));
            if !prefixes.is_empty() && !self.paths.iter().any(under) {
                return false;
            }
        }
        true
    }

    fn title_matches(&self, pattern: &str, decision: PermissionDecision, form: TitleForm<'_>) -> bool {
        let restricts = decision != PermissionDecision::Allow;
        // A pattern that is not a regular expression fails closed (#701 review): it never matches
        // for an allow, and always matches for a deny or an ask.
        let test = |text: &str| RegExp::new(pattern, "").map_or(restricts, |re| re.test(text));
        match form {
            // Another route's form of the title (#1119 review): it may restrict, never allow.
            TitleForm::Other(text) => restricts && test(text),
            // A title Orrery reconstructed for another route (#1119 review): a title rule cannot be
            // shown not to hold, so every restriction holds and no allow does.
            TitleForm::Own if self.approximate => restricts,
            TitleForm::Own => test(self.title),
            TitleForm::Claim => restricts && self.claimed_title.as_deref().is_some_and(test),
        }
    }
}

/// Deny over ask over allow.
pub(crate) fn strictness(decision: PermissionDecision) -> u8 {
    match decision {
        PermissionDecision::Allow => 0,
        PermissionDecision::Ask => 1,
        PermissionDecision::Deny => 2,
    }
}
