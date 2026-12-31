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
pub(crate) use protected::{segments_within, split_segments};
pub use resolve::*;
pub use sidecar::*;

use std::borrow::Cow;
use std::collections::HashSet;

use orrery_contracts::agents::ProtectedPaths;
use orrery_js::regexp::RegExp;
use orrery_model::command_words::{
    CommandPart, command_catches, mcp_tool_title, neutral_part, parse_command, parse_command_pattern,
};
use orrery_model::permission::{
    PermissionBasis, PermissionExplanation, PermissionPolicy, PermissionRuleLayer, permission_match_narrows_by_path,
    permission_path_forms, unverified_execute_allowed, workspace_relative_path,
};
use orrery_model::{PermissionDecision, PermissionRuleMatch, PermissionRuleMatchScope};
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
    let mut found = Rules::new(policy, call, ctx).decide();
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

/// One pass over the rules.
#[derive(Clone, Copy)]
struct Pass<'a> {
    form: TitleForm<'a>,
    /// It only looks for a deny (#1119 review): see the end of `Rules::decide`.
    deny_only: bool,
    /// The file it decides for, by its place in the call; `None` decides the call whole.
    file: Option<usize>,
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
///
/// A call that names several files is decided once for each when any rule names a path, and the
/// strictest answer stands. A grant for one file so covers that file's part of the call only: an
/// "always" on moving `a.md` to `b.md` does not carry `b.md` anywhere else. The exact call is
/// still allowed, each of its files by its own rule. No call is decided more loosely this way: a
/// deny or an ask that holds for the call whole holds for at least one of its files, or for all of
/// them when it names a `path` and a `pathPrefix` that different files meet (`matches_paths`), and
/// nothing that does not hold for the call whole can stand ahead of it for any file.
struct Rules<'a> {
    policy: &'a PermissionPolicy,
    call: &'a PolicyCall,
    facts: CallFacts<'a>,
    /// The paths of each rule, worked out once.
    wanted: Vec<WantedPaths>,
    /// The files to decide for one at a time, by their place in the call. Empty when the call is
    /// decided whole.
    files: Vec<usize>,
}

impl<'a> Rules<'a> {
    fn new(policy: &'a PermissionPolicy, call: &'a PolicyCall, ctx: Option<&'a PermissionEvalContext>) -> Self {
        let facts = call_facts(call, ctx);
        let wanted: Vec<_> = policy.rules.iter().map(|rule| facts.wanted_by(&rule.r#match)).collect();
        let files = facts.files_to_decide(&wanted);
        Self {
            policy,
            call,
            facts,
            wanted,
            files,
        }
    }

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
        let whole = Pass {
            form,
            deny_only,
            file: None,
        };
        let answers = self.files.iter().map(|&file| {
            self.pass_once(Pass {
                file: Some(file),
                ..whole
            })
        });
        answers
            .reduce(|strictest, found| {
                if cited_ahead(&found, &strictest) {
                    found
                } else {
                    strictest
                }
            })
            .unwrap_or_else(|| self.pass_once(whole))
    }

    fn pass_once(&self, pass: Pass<'_>) -> PermissionExplanation {
        if self.restricted() {
            self.decide_parts(pass)
        } else {
            self.first_match(None, pass)
        }
    }

    /// A policy with command rules: decide each part, take the strictest, and never allow. An
    /// allow from an older rule, a kindless rule or the fallthrough is unverified (#702 review).
    fn decide_parts(&self, pass: Pass<'_>) -> PermissionExplanation {
        let parts = self.call.command_text().map(|text| parse_command(&text).parts);
        let parts: Vec<_> = parts.iter().flatten().filter(|part| !neutral_part(part)).collect();
        let decisions: Vec<_> = if parts.is_empty() {
            vec![self.first_match(None, pass)]
        } else {
            parts
                .into_iter()
                .map(|part| self.first_match(Some(part), pass))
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

    fn first_match(&self, part: Option<&CommandPart>, pass: Pass<'_>) -> PermissionExplanation {
        let restricted = self.restricted();
        let claimed = self.facts.claimed;
        let other_form = matches!(pass.form, TitleForm::Other(_));
        // In a pass by another route's form of the title, only the title restrictions that form
        // meets count, all of them and not only the first: no allow or other rule can end the pass
        // ahead of a deny, and what it found only ever adds to the call's own answer (#1303 review).
        let mut strictest: Option<PermissionExplanation> = None;
        for (index, (rule, wanted)) in self.policy.rules.iter().zip(&self.wanted).enumerate() {
            let m = &rule.r#match;
            let allows = rule.decision == PermissionDecision::Allow;
            if (restricted || claimed) && allows {
                continue;
            }
            if pass.deny_only && rule.decision != PermissionDecision::Deny {
                continue;
            }
            if other_form && (allows || m.title_pattern.is_none()) {
                continue;
            }
            if !self.facts.matches_but_for_paths(m, rule.decision, pass.form)
                || !self.facts.matches_paths(wanted, rule.decision, pass.file)
            {
                continue;
            }
            // The title is the agent's own words, so a saved allow that names only a title cannot vouch
            // for a file outside the workspace. Orrery saves such a rule only for a call that names none.
            if self.facts.any_outside && allows && self.is_saved(index) && !permission_match_narrows_by_path(m) {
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

    /// Whether the rule at `index` comes from the sidecar, as far as the loader said.
    fn is_saved(&self, index: usize) -> bool {
        let origins = self.policy.origins.as_deref().unwrap_or_default();
        origins.len() == self.policy.rules.len()
            && origins
                .get(index)
                .is_some_and(|origin| origin.layer == PermissionRuleLayer::Sidecar)
    }
}

/// Whether `a` is the answer to give over `b`: the stricter, then one a rule gave, then the earlier
/// rule's.
fn cited_ahead(a: &PermissionExplanation, b: &PermissionExplanation) -> bool {
    let place = |found: &PermissionExplanation| {
        let by_rule = found.basis == PermissionBasis::Rule;
        found.rule_index.filter(|_| by_rule).unwrap_or(usize::MAX)
    };
    let (a_strictness, b_strictness) = (strictness(a.decision), strictness(b.decision));
    a_strictness > b_strictness || (a_strictness == b_strictness && place(a) < place(b))
}

/// The forms a rule's paths are compared with a call's in. A prefix with no form but the workspace
/// root holds for every call, as one that is not there.
struct WantedPaths {
    exact: Option<Vec<String>>,
    prefixes: Option<Vec<String>>,
    /// Both are met by files of the call, but by no one file.
    met_apart: bool,
}

fn is_exact(exact: &[String], forms: &[String]) -> bool {
    exact.iter().any(|wanted| forms.contains(wanted))
}

fn is_under(prefixes: &[String], forms: &[String]) -> bool {
    forms
        .iter()
        .any(|path| prefixes.iter().any(|prefix| path.starts_with(prefix.as_str())))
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
    /// The forms of each file the call names.
    paths: Vec<Vec<String>>,
    all_inside: bool,
    /// Whether any file the call names is outside the workspace, or cannot be told to be inside.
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
        paths: call.locations.iter().map(|p| permission_path_forms(p, cwd)).collect(),
        // Both are false for a call with no locations, so `scope` never matches one (#140).
        all_inside: !call.locations.is_empty() && call.locations.iter().all(inside),
        any_outside: !call.locations.iter().all(inside),
        cwd: cwd.map(Cow::Borrowed),
    }
}

impl CallFacts<'_> {
    /// Whether a rule's `match` holds, its title tested against the agent's title. An allow must
    /// hold for every file the call names, and a deny or an ask for any of them.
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
        self.matches_but_for_paths(m, decision, form) && self.matches_paths(&self.wanted_by(m), decision, None)
    }

    fn matches_but_for_paths(
        &self,
        m: &PermissionRuleMatch,
        decision: PermissionDecision,
        form: TitleForm<'_>,
    ) -> bool {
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
        let pattern = m.title_pattern.as_deref().filter(|pattern| !pattern.is_empty());
        pattern.is_none_or(|pattern| self.title_matches(pattern, decision, form))
    }

    fn wanted_by(&self, m: &PermissionRuleMatch) -> WantedPaths {
        let cwd = self.cwd.as_deref();
        let prefix = m.path_prefix.as_deref().filter(|prefix| !prefix.is_empty());
        let mut prefixes = prefix.map_or_else(Vec::new, |prefix| permission_path_forms(prefix, cwd));
        prefixes.retain(|p| !p.is_empty());
        let exact = m.path.as_deref().map(|path| permission_path_forms(path, cwd));
        let prefixes = (!prefixes.is_empty()).then_some(prefixes);
        let met_apart = exact.as_ref().zip(prefixes.as_ref()).is_some_and(|(exact, prefixes)| {
            let mut met = self
                .paths
                .iter()
                .map(|forms| (is_exact(exact, forms), is_under(prefixes, forms)));
            let found = met.try_fold((false, false), |(path, prefix), (here, there)| {
                (!(here && there)).then_some((path || here, prefix || there))
            });
            found == Some((true, true))
        });
        WantedPaths {
            exact,
            prefixes,
            met_apart,
        }
    }

    /// The files, by their place in the call, that rules must be decided for one at a time: one
    /// for each set of files the same path rules hold for, so that a call naming thousands takes no
    /// longer than its rules can tell apart. Empty when the call can be decided whole.
    fn files_to_decide(&self, wanted: &[WantedPaths]) -> Vec<usize> {
        let (exact, prefixes): (Vec<_>, Vec<_>) = wanted
            .iter()
            .map(|wanted| (wanted.exact.as_ref(), wanted.prefixes.as_ref()))
            .unzip();
        let exact: Vec<_> = exact.into_iter().flatten().collect();
        let prefixes: Vec<_> = prefixes.into_iter().flatten().collect();
        if self.paths.len() < 2 || (exact.is_empty() && prefixes.is_empty()) {
            return vec![];
        }
        let mut seen = HashSet::new();
        let mut files = vec![];
        for (index, forms) in self.paths.iter().enumerate() {
            let exact = exact.iter().map(|exact| is_exact(exact, forms));
            let held: Vec<bool> = exact
                .chain(prefixes.iter().map(|prefixes| is_under(prefixes, forms)))
                .collect();
            if seen.insert(held) {
                files.push(index);
            }
        }
        files
    }

    /// A path in the match is compared with the call's file at `file`. Without one, an allow must
    /// hold for every file the call names, and a deny or an ask for any of them. A deny or an ask
    /// that names both a `path` and a `pathPrefix` holds too when one file meets the first and
    /// another the second, and then for every file: it is about the call, and no one file would
    /// show it.
    fn matches_paths(&self, wanted: &WantedPaths, decision: PermissionDecision, file: Option<usize>) -> bool {
        let named = |holds: &dyn Fn(&Vec<String>) -> bool| match file {
            Some(file) => self.paths.get(file).is_some_and(holds),
            None if decision == PermissionDecision::Allow => !self.paths.is_empty() && self.paths.iter().all(holds),
            None => self.paths.iter().any(holds),
        };
        if file.is_some() && decision != PermissionDecision::Allow && wanted.met_apart {
            return true;
        }
        let exact = wanted.exact.as_ref();
        let prefixes = wanted.prefixes.as_ref();
        exact.is_none_or(|exact| named(&|forms| is_exact(exact, forms)))
            && prefixes.is_none_or(|prefixes| named(&|forms| is_under(prefixes, forms)))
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
