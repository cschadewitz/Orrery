//! Permission policies: the layering, the derivation of standing rules and the path handling that
//! `packages/core/src/model/agent.ts` holds next to its schemas, and the bodies of those schemas'
//! refinements. Everything here is pure; reading, writing and physical paths are in
//! `orrery-guards`.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::command_words::{
    McpToolClaim, command_catches, mcp_tool_title, neutral_part, parse_command, parse_command_pattern, quote_word,
};
use crate::model_agent::{ConfiguredPermissionRule, ConfiguredPermissionRuleDecision};
use crate::wide_permission_rule::{is_root_path, is_wide_path_prefix, title_pattern_names_something};
use crate::{
    JudgedMcpTool, JudgedNetwork, JudgedPermissionRule, PermissionDecision, PermissionRule, PermissionRuleMatch,
    PermissionRuleMatchScope, RESERVED_AGENT_ID, SidecarJudgedPermissionRule, SidecarPermissionRule,
    SidecarPermissionRuleGrantedFor, ToolKind,
};
use orrery_js::{date, regexp::RegExp, string};
use orrery_schema::{RefineCtx, path};

/// What a judged rule without a tool call advises on (`JudgedAdviceKind`).
pub use crate::generated::JudgedPermissionRuleAdvice as JudgedAdviceKind;
/// A policy as *written*: `default` may be absent, meaning nobody chose a fallthrough. What
/// `PERMISSION_POLICY_SCHEMA` reads.
pub use crate::generated::PermissionPolicy as ConfiguredPermissionPolicy;

/// Longest criterion a judged rule may carry, in characters.
pub const JUDGED_CRITERION_MAX: usize = 2_048;

/// Longest host name a judged network rule may list (DNS's own limit).
pub const JUDGED_NETWORK_HOST_MAX: usize = 253;

impl JudgedAdviceKind {
    /// The judge class (and so wire format and disclosure grant) for the advice kind
    /// (`JUDGED_ADVICE_CLASSES`).
    pub fn class(self) -> JudgedKind {
        match self {
            Self::OutsidePaths => JudgedKind::OutsidePath,
            Self::Plans => JudgedKind::Plan,
            Self::Elicitations => JudgedKind::Elicitation,
            Self::IncomingPrompts => JudgedKind::Prompt,
        }
    }
}

impl From<&ConfiguredPermissionRuleDecision> for PermissionRule {
    fn from(rule: &ConfiguredPermissionRuleDecision) -> Self {
        Self {
            r#match: rule.r#match.clone(),
            decision: rule.decision,
        }
    }
}

/// A recorded grant without its provenance.
impl From<&SidecarPermissionRuleGrantedFor> for PermissionRule {
    fn from(rule: &SidecarPermissionRuleGrantedFor) -> Self {
        Self {
            r#match: rule.r#match.clone(),
            decision: rule.decision,
        }
    }
}

impl ConfiguredPermissionRule {
    /// The rule when it is judged (#702).
    pub fn judged(&self) -> Option<&JudgedPermissionRule> {
        match self {
            Self::JudgedPermissionRule(rule) => Some(rule),
            Self::Decision(_) => None,
        }
    }

    /// The rule when it is a typed one.
    pub fn typed(&self) -> Option<PermissionRule> {
        match self {
            Self::JudgedPermissionRule(_) => None,
            Self::Decision(rule) => Some(rule.into()),
        }
    }
}

impl SidecarPermissionRule {
    /// The row when it is a saved judged rule (#701).
    pub fn judged(&self) -> Option<&SidecarJudgedPermissionRule> {
        match self {
            Self::SidecarJudgedPermissionRule(rule) => Some(rule),
            Self::GrantedFor(_) => None,
        }
    }

    pub fn expires_at(&self) -> Option<&str> {
        match self {
            Self::SidecarJudgedPermissionRule(rule) => rule.expires_at.as_deref(),
            Self::GrantedFor(rule) => rule.expires_at.as_deref(),
        }
    }
}

/// What an agent may do when nobody said — the policy for an agent with no `permissions:`
/// block, or one that leaves `default:` unset (#140).
///
/// It is `ask` for everything except reading, searching and changing files inside the run's
/// own workspace. In particular `execute` is `ask`: Orrery sees a shell command only as the
/// permission title (the agents that matter run commands in their own process rather than
/// through ACP's `terminal`), so there is nothing to scope it by, and an unattended agent
/// that may run any command may do anything at all. Reads outside the workspace are `ask`
/// for the reason #140 was filed: a planning agent handed a thin work item went looking in a
/// sibling checkout and found one, and nothing in a `default: allow` policy could tell that
/// read from a read of a file it was sent to edit.
///
/// **This applies to every agent that declares no policy, not only to unattended runs.** A
/// policy that depended on how the run was launched would mean the same config behaved two
/// ways. The opt-out is one line and it is explicit: `permissions: { default: allow }`.
///
/// These are *rules*, not a special case in the evaluator, and they are the **last** layer:
/// `effective_permission_policy` appends them after the configured rules *and* after the
/// `orrery.permissions.json` sidecar, which is what ADR 0009's "configuration first, then the
/// sidecar" requires. A configured `deny` beats them; so does a sidecar `deny`.
///
/// **They apply only when the config left `default:` unset.** Writing `default:` at all is
/// somebody saying what this agent's fallthrough is, and `default_rules_apply` is the one place
/// that is decided.
pub static DEFAULT_PERMISSION_POLICY: LazyLock<PermissionPolicy> = LazyLock::new(|| {
    let in_workspace = |kind| PermissionRule {
        r#match: PermissionRuleMatch {
            kind: Some(kind),
            scope: Some(PermissionRuleMatchScope::Workspace),
            ..PermissionRuleMatch::default()
        },
        decision: PermissionDecision::Allow,
    };
    PermissionPolicy {
        default: PermissionDecision::Ask,
        rules: vec![
            in_workspace(ToolKind::Read),
            in_workspace(ToolKind::Search),
            in_workspace(ToolKind::Edit),
            in_workspace(ToolKind::Delete),
            in_workspace(ToolKind::Move),
            // Thinking touches nothing and asking about it teaches people to click through prompts.
            PermissionRule {
                r#match: PermissionRuleMatch {
                    kind: Some(ToolKind::Think),
                    ..PermissionRuleMatch::default()
                },
                decision: PermissionDecision::Allow,
            },
        ],
        ..PermissionPolicy::default()
    }
});

/// Why a policy with `command` rules refuses `default: allow` and any allow that can match a
/// shell command (#702 review). Set `default: ask` (or leave it unset), and give an allow rule a
/// `kind` other than `execute`.
pub const COMMAND_POLICY_PERMISSIVE: &str = "a policy with command rules cannot also allow shell commands: set default to ask (or leave it unset) and give each allow rule a kind other than execute, so every command not denied is asked";

/// Why a `command` rule cannot `allow` (#702 review). Shell words are display text, not what
/// runs: the program a word names, the working directory, an alias, an npm script or a
/// config file decide what a command does, and Orrery attests none of them while the agent runs
/// the command in its own process. So a word match is a hint that can refuse or ask, never
/// proof for an automatic yes. An allow waits for an executor Orrery runs itself (#703).
pub const COMMAND_ALLOW_REFUSED: &str = "a command rule can deny or ask, not allow: Orrery cannot prove what a command will run from its words, so it asks each time";

/// A policy as *evaluated*: every layer concatenated and the fallthrough decided.
/// `decide_permission` takes one of these, never a `ConfiguredPermissionPolicy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionPolicy {
    pub default: PermissionDecision,
    pub rules: Vec<PermissionRule>,
    /// Set when a layer that could have held a `command` rule was unreadable (#702 review), so
    /// commands are treated as restricted even though no command rule is visible.
    pub commands_restricted: bool,
    /// Where each rule came from, parallel to `rules` (#702): what an `agent.permission` event
    /// records as the rule that decided. `None`, or of another length, means unknown, and a
    /// decision is then recorded without its rule's origin rather than with a wrong one.
    pub origins: Option<Vec<PermissionRuleOrigin>>,
    /// The judged rules (#702), apart from `rules`: nothing that decides synchronously reads
    /// them, so a caller that does not know them decides exactly as if they were not there, which
    /// is never more permissive. Only the judged lane uses them, and only ever to allow one call
    /// once. Where they sit among the typed rules does not change any outcome: a typed deny or ask
    /// anywhere closes the lane, and a typed allow allows anyway.
    pub judged: Vec<JudgedPolicyRule>,
}

impl Default for PermissionPolicy {
    fn default() -> Self {
        Self {
            default: PermissionDecision::Ask,
            rules: vec![],
            commands_restricted: false,
            origins: None,
            judged: vec![],
        }
    }
}

/// A judged rule as the evaluated policy carries it (#702).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgedPolicyRule {
    pub r#match: PermissionRuleMatch,
    pub criterion: String,
    /// Names the rule in its layer, such as `config:3`: the index as written, typed rules counted.
    pub rule_id: String,
    /// The sha256 of the rule's canonical content: an edit makes it a different rule.
    pub rule_revision: String,
    /// A rule about one relayed MCP tool (#701): only the MCP lane considers it.
    pub mcp: Option<JudgedMcpTool>,
    /// A rule about network access (#1184): only the network lane considers it.
    pub network: Option<JudgedNetwork>,
    /// An advice-only rule (#1151, #1152): only the advice lane for that kind considers it.
    pub advice: Option<JudgedAdviceKind>,
}

/// The layer an evaluated rule came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionRuleLayer {
    Config,
    Sidecar,
    Default,
}

impl PermissionRuleLayer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Sidecar => "sidecar",
            Self::Default => "default",
        }
    }
}

/// One evaluated rule's provenance (#702). `index` is the rule's position in its own layer as
/// written: the config's `permissions.rules`, the sidecar's list for this agent (counting rules
/// that were skipped as expired or wildcard, so it names the entry a person sees in the file),
/// or `DEFAULT_PERMISSION_POLICY.rules`. `revision` is the sha256 of the sidecar bytes the rule
/// was read from; it is kept in memory for owner-private audit and is never written to an
/// ordinary `agent.permission` event (#702 review). `capped` is set when the rule's `allow` became
/// `ask` because a sidecar ahead of it could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRuleOrigin {
    pub layer: PermissionRuleLayer,
    pub index: usize,
    /// Which sidecar, by its position in the files the policy was loaded from.
    pub file: Option<usize>,
    pub revision: Option<String>,
    pub capped: bool,
}

/// Why a call was decided the way it was (#702), as `explain_permission` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionBasis {
    /// It touches one of Orrery's own files, denied ahead of every rule.
    Protected,
    /// The rule at `rule_index` in the evaluated policy decided it.
    Rule,
    /// No rule matched and the policy's fallthrough decided it.
    Default,
    /// Commands are restricted by their words and nothing denied it, so it is asked whatever an
    /// allow would have said.
    CommandRestricted,
    /// The call claims an MCP tool Orrery cannot verify (#1021), or Orrery could not reproduce how
    /// an ACP ask would describe it (#1119), and nothing denied or asked it, so it is asked
    /// whatever an allow would have said.
    UnverifiedIdentity,
    /// A judged rule's criterion covered the call, which is allowed once (#702).
    Judged,
}

impl PermissionBasis {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Protected => "protected",
            Self::Rule => "rule",
            Self::Default => "default",
            Self::CommandRestricted => "command-restricted",
            Self::UnverifiedIdentity => "unverified-identity",
            Self::Judged => "judged",
        }
    }
}

/// The experimental class a judge was asked about (#701 per-kind switches).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JudgedKind {
    Edit,
    Mcp,
    Command,
    Network,
    OutsidePath,
    Plan,
    Elicitation,
    Prompt,
}

impl JudgedKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Mcp => "mcp",
            Self::Command => "command",
            Self::Network => "network",
            Self::OutsidePath => "outsidePath",
            Self::Plan => "plan",
            Self::Elicitation => "elicitation",
            Self::Prompt => "prompt",
        }
    }
}

/// What the judged lane said about a call (#702). `verdict` is the judge's, or the lane's own
/// refusal before any call. With an allow, `rule_id` and `rule_revision` name the rule that allowed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JudgedDecision {
    pub verdict: String,
    pub rule_id: Option<String>,
    pub rule_revision: Option<String>,
    pub reason_code: Option<String>,
    /// Which judge, schema and limits decided; absent when no judge was called.
    pub judge_config_ref: Option<String>,
    /// Absent for a read or search. `edit` and `mcp` allows rest on Orrery's own facts about the
    /// operation.
    pub kind: Option<JudgedKind>,
    /// True when the verdict is a recommendation shown to the person, never an allow (`command`).
    pub advisory: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionExplanation {
    pub decision: PermissionDecision,
    pub basis: PermissionBasis,
    pub rule_index: Option<usize>,
    pub origin: Option<PermissionRuleOrigin>,
    /// Set when the judged lane looked at the call, whatever it decided.
    pub judged: Option<JudgedDecision>,
}

impl PermissionExplanation {
    pub fn new(decision: PermissionDecision, basis: PermissionBasis) -> Self {
        Self {
            decision,
            basis,
            rule_index: None,
            origin: None,
            judged: None,
        }
    }

    /// The same answer with what the judged lane said about it.
    #[must_use]
    pub fn with_judged(self, judged: JudgedDecision) -> Self {
        Self {
            judged: Some(judged),
            ..self
        }
    }
}

/// Whether an `execute` call may be answered `allow` by this evaluated policy (#702 review).
/// Untouched legacy policies, with no `command` rule anywhere, keep their behaviour. Once any
/// layer restricts commands by their words, or a layer that might have was unreadable, no
/// `execute` call, and no call the agent left unclassified, is allowed without a person: a
/// title or word match proves nothing about what runs, so an allow from an older rule, a
/// kindless rule or the fallthrough becomes an ask.
pub fn unverified_execute_allowed(policy: &PermissionPolicy) -> bool {
    !policy.commands_restricted && !policy.rules.iter().any(|rule| rule.r#match.command.is_some())
}

/* ------------------------- the sidecar's constants ------------------------- */

/// The sidecar's filename, beside `orrery.config.yaml`. See ADR 0009.
pub const PERMISSION_POLICY_FILENAME: &str = "orrery.permissions.json";
/// Its name before the rename to Orrery: moved to the new one once, at start; never read or written.
pub const LEGACY_PERMISSION_POLICY_FILENAME: &str = "orca.permissions.json"; // rename-keep: pre-rename sidecar name

/// The kinds a saved judged rule may name (#701, first rollout): the known read-only operations
/// the judged lane can open for. A rule for any other kind could never allow anything, so the
/// app is refused one rather than told it was saved; a later stage that verifies effects widens
/// this together with the lane (`plain-language-rules.md`, section 3).
pub const SAVED_JUDGED_KINDS: [ToolKind; 2] = [ToolKind::Read, ToolKind::Search];

/// Longest `titlePattern` a saved judged rule may carry, in characters (#701 review).
pub const SAVED_TITLE_PATTERN_MAX: usize = 256;

/// The longest lifetime a client may ask an "always" answer to carry (#702), so a typo in a
/// duration cannot quietly become a grant nobody will remember. "Until removed" is a separate,
/// explicit choice: leave the duration out.
pub const MAX_PERMISSION_RULE_LIFETIME_MS: i64 = 90 * 24 * 60 * 60 * 1000;

/// The sidecar version a document with any timed rule is written as (#702).
///
/// Releases 0.7.0 and 0.7.1 read version 1 and strip keys they do not know, so a timed allow
/// in a version 1 file would be read there as a grant with no end. Those releases refuse any
/// other version instead: their session skips the file and turns every later `allow` into an
/// `ask`, their writers refuse to append to it or replace it, and their Config surface refuses
/// to edit it. So a lifetime moves the whole file across that boundary, and an older binary
/// reopening the workspace asks rather than grants. Version 2 is not used because the inactive
/// typed scoped-rule envelope (`typed_sidecar.rs` in `orrery-guards`) already names it.
pub const PERMISSION_LIFETIME_VERSION: i64 = 3;

/// The sidecar version a document holding any saved judged rule is written as (#701). Every
/// earlier reader refuses it rather than dropping `judge`: 0.7.x refuses anything but version
/// 1, and a version-3 reader refuses the row (no `decision`). Either way the file is skipped
/// and every later `allow` becomes `ask`, never a judged rule read as a plain allow.
pub const PERMISSION_JUDGED_VERSION: i64 = 4;

/// Whether a path in a saved rule is relative to the workspace (ADR 0009): not absolute, no
/// drive, UNC or home prefix, no `..` segment. Lexical on purpose; the judged lane verifies the
/// real files it allows.
pub fn saved_rule_path_is_workspace_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with(['/', '\\', '~'])
        && drive_prefix(path).is_none()
        && !path.split(['\\', '/']).any(|segment| segment == "..")
}

fn saved_title_pattern_is_valid(pattern: &str) -> bool {
    !pattern.is_empty() && string::len(pattern) <= SAVED_TITLE_PATTERN_MAX && RegExp::new(pattern, "").is_ok()
}

/// Whether a recorded rule has run out at `now` (#702). The instant itself is already out:
/// a rule granted "for one hour" does not decide the ask that arrives exactly an hour later.
pub fn permission_rule_expired(expires_at: Option<&str>, now: i64) -> bool {
    expires_at.is_some_and(|at| date::parse(at).is_none_or(|at| at <= now))
}

/// The version a sidecar is written as, from what it holds (#702): 1 when no rule has a
/// lifetime, `PERMISSION_LIFETIME_VERSION` when any does, and `PERMISSION_JUDGED_VERSION` when
/// any rule is judged (#701). Writers stamp this and never copy a version from their input, so
/// removing the last timed rule makes the file readable by older releases again.
pub fn permission_policy_file_version<'a>(rules: impl IntoIterator<Item = &'a SidecarPermissionRule>) -> i64 {
    let mut version = 1;
    for rule in rules {
        match rule {
            // A judged rule is version 4 whatever else the file holds (#701).
            SidecarPermissionRule::SidecarJudgedPermissionRule(_) => return PERMISSION_JUDGED_VERSION,
            // A command rule read by a release that does not know `command` would lose it and keep
            // the rest, and `{kind: execute}` alone is every command: so it is version 3 too.
            SidecarPermissionRule::GrantedFor(r) if r.expires_at.is_some() || r.r#match.command.is_some() => {
                version = PERMISSION_LIFETIME_VERSION;
            }
            SidecarPermissionRule::GrantedFor(_) => {}
        }
    }
    version
}

/* ----------------------------- the layering ------------------------------- */

/// Concatenate rule lists: the agent's configured rules first, then each overlay in the order
/// given. First match wins, so "first" is the precedence the milestone settled on —
/// configuration outranks anything a machine wrote, and a later user-scoped overlay is simply
/// one more argument.
///
/// It is deliberately dumb about *which* overlays there should be: `effective_permission_policy`
/// is what knows that, and this is what it is built out of. An unset `default` resolves to
/// `DEFAULT_PERMISSION_POLICY`'s, which is `ask`. Judged rules are not typed rules: the loader
/// carries them apart (`PermissionPolicy::judged`).
pub fn layer_permission_policies(
    configured: &ConfiguredPermissionPolicy,
    overlays: &[&[PermissionRule]],
) -> PermissionPolicy {
    let typed = configured.rules.iter().filter_map(ConfiguredPermissionRule::typed);
    PermissionPolicy {
        default: configured.default.unwrap_or(DEFAULT_PERMISSION_POLICY.default),
        rules: typed.chain(overlays.iter().copied().flatten().cloned()).collect(),
        ..PermissionPolicy::default()
    }
}

/// Whether `DEFAULT_PERMISSION_POLICY`'s rules are part of this agent's evaluation (#140).
///
/// Only when the config left `default:` unset. An explicit `default` — `ask` as much as
/// `allow` — is an author saying what happens when no rule matched, and appending rules that
/// match things on their behalf would be answering a different question from the one they asked.
///
/// One predicate, exported, because three callers have to agree about it: the session that
/// evaluates a permission, the loader that layers in the sidecar, and `config.get`, which has to
/// label each effective rule with the layer it came from.
pub fn default_rules_apply(configured: &ConfiguredPermissionPolicy) -> bool {
    configured.default.is_none()
}

/// The policy `decide_permission` should be handed: configured rules, then each sidecar overlay
/// in the order given, then the default rules when they apply — ADR 0009's layering, in one
/// place so that nothing has to re-derive it and get it subtly different.
pub fn effective_permission_policy(
    configured: &ConfiguredPermissionPolicy,
    overlays: &[&[PermissionRule]],
) -> PermissionPolicy {
    let mut layers = overlays.to_vec();
    if default_rules_apply(configured) {
        layers.push(&DEFAULT_PERMISSION_POLICY.rules);
    }
    layer_permission_policies(configured, &layers)
}

/// Two rules are the same grant when they match the same thing and decide the same way.
pub fn same_permission_rule(a: &PermissionRule, b: &PermissionRule) -> bool {
    a == b
}

/// Whether a sidecar rule is a wildcard: an `allow` that does not say what it allows (C4-01).
///
/// Every rule Orrery writes into the sidecar is derived from one answered request and scoped to
/// it — a kind, and that file or that exact command (`derive_permission_rules`). A person editing
/// the sidecar on the Config surface narrows a kind by a path, a prefix, the workspace or a
/// title. Neither writes an `allow` that names no kind (`{}`), or names one and nothing that
/// narrows it: `{kind: execute}`, `{kind: read, scope: outside-workspace}`, a title pattern that
/// names nothing (`.*`, `.`, `\w`; `title_pattern_names_something`), a path or prefix that is the
/// workspace root, which `derive_permission_rules` refuses for the same reason, or one that covers a
/// whole file system or home directory. And an `execute` allow is a wildcard
/// whatever it names: a path or a scope is only the directory it ran in, and a title or
/// command words are display text that does not prove what runs (#702 review).
///
/// In the sidecar such a rule is far likelier to be something an agent wrote than something a
/// person meant, and it is the shape that turns one written file into "approve everything". So
/// the loader ignores it, and a wildcard belongs in `orrery.config.yaml`, where a person wrote it
/// on purpose. A `deny` or an `ask` is never a wildcard here: ignoring one could only widen what
/// an agent may do.
pub fn is_wildcard_permission_rule(rule: &PermissionRule) -> bool {
    if rule.decision != PermissionDecision::Allow {
        return false;
    }
    let m = &rule.r#match;
    // A standing allow for a command is never narrow enough (#702 review): its title and its
    // words are what the agent shows, not what runs, so neither proves the grant covers only
    // the command a person approved. Such a sidecar rule is ignored and the call is asked.
    if m.command.is_some() || m.kind.is_none_or(|kind| kind == ToolKind::Execute) {
        return true;
    }
    let by_title = m.title_pattern.as_deref().is_some_and(title_pattern_names_something);
    !by_title && !permission_match_narrows_by_path(m) && m.scope != Some(PermissionRuleMatchScope::Workspace)
}

/// Whether a match's path or prefix says which files it is about. One that names a whole file
/// system or home directory does not (`/`, `/h`, `../..`), nor does the workspace root.
pub fn permission_match_narrows_by_path(m: &PermissionRuleMatch) -> bool {
    let path = m.path.as_deref().map(normalize_permission_path);
    let prefix = m.path_prefix.as_deref().map(normalize_permission_path);
    path.is_some_and(|path| !is_root_path(&path)) || prefix.is_some_and(|prefix| !is_wide_path_prefix(&prefix))
}

/* ----------------------------- path handling ------------------------------ */

/// `C:` and the rest, when the path starts with a drive letter.
fn drive_prefix(p: &str) -> Option<(&str, &str)> {
    let [letter, b':', ..] = p.as_bytes() else {
        return None;
    };
    letter.is_ascii_alphabetic().then(|| p.split_at(2))
}

/// A normalised path that starts at a root: `/…` or `C:/…`.
fn rooted(p: &str) -> bool {
    p.starts_with('/') || drive_prefix(p).is_some_and(|(_, rest)| rest.starts_with('/'))
}

/// Portable path normalisation, including Windows local agents. Drive and UNC roots stay absolute;
/// separators normalise to slash for policy storage.
pub fn normalize_permission_path(p: &str) -> String {
    let drive_rooted = |p: &str| drive_prefix(p).is_some_and(|(_, rest)| rest.starts_with(['/', '\\']));
    let slashed = if drive_rooted(p) || p.starts_with(r"\\") {
        p.replace('\\', "/")
    } else {
        p.to_owned()
    };
    let (drive, p) = match drive_prefix(&slashed) {
        Some((drive, rest)) if rest.starts_with('/') => (drive.to_ascii_uppercase(), rest),
        _ => (String::new(), slashed.as_str()),
    };
    let absolute = p.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for segment in p.split('/') {
        match segment {
            "" | "." => {}
            ".." => match out.last() {
                Some(&last) if last != ".." => {
                    out.pop();
                }
                _ if !absolute => out.push(".."),
                _ => {}
            },
            _ => out.push(segment),
        }
    }
    let root = if p.starts_with("//") {
        "//"
    } else if absolute {
        "/"
    } else {
        ""
    };
    format!("{drive}{root}{}", out.join("/"))
}

/// The path as the workspace sees it, or `None` when it is not in the workspace at all.
///
/// An absolute path inside `workspace_cwd` comes back relative to it; a path that is already
/// relative is taken to be workspace-relative already; anything that escapes (`/etc/hosts`,
/// `../../secrets`) comes back `None`, and the caller must refuse rather than guess.
/// The workspace root itself normalises to `""`.
pub fn workspace_relative_path(path: &str, workspace_cwd: Option<&str>) -> Option<String> {
    let p = normalize_permission_path(path);
    if !rooted(&p) {
        return (!p.starts_with("..") && drive_prefix(&p).is_none()).then_some(p);
    }
    let root = normalize_permission_path(workspace_cwd.filter(|cwd| !cwd.is_empty())?);
    if !rooted(&root) {
        return None;
    }
    if p == root {
        return Some(String::new());
    }
    let inside = p.strip_prefix(&root)?;
    let inside = if root.ends_with('/') {
        inside
    } else {
        inside.strip_prefix('/')?
    };
    Some(inside.to_owned())
}

/// The forms a rule may be written against: the path as given, plus its workspace-relative
/// form when it has one. Matching against both is what lets a rule written as
/// `packages/core/src/a.ts` fire for `/home/x/worktrees/feature/packages/core/src/a.ts`.
pub fn permission_path_forms(path: &str, workspace_cwd: Option<&str>) -> Vec<String> {
    let mut forms = vec![normalize_permission_path(path)];
    if let Some(rel) = workspace_relative_path(path, workspace_cwd).filter(|rel| *rel != forms[0]) {
        forms.push(rel);
    }
    forms
}

/* --------------------------- rule derivation ------------------------------ */

/// What deriving a rule needs to know about the request being answered.
#[derive(Debug, Clone, Copy, Default)]
pub struct PermissionRequestFacts<'a> {
    /// ACP tool kind; anything unrecognised is treated as "other".
    pub kind: Option<&'a str>,
    /// The tool call's human-readable title.
    pub title: Option<&'a str>,
    /// The command an `execute` call will run, when the agent sent it apart from the title
    /// (`rawInput.command`; see `command_text_of`). `None` when the title is all there is.
    pub command: Option<&'a str>,
    /// The tool call's location paths, in order.
    pub paths: &'a [String],
    /// Absolute path of the run's workspace. Without it no path rule can be scoped.
    pub workspace_cwd: Option<&'a str>,
    /// The MCP tool the call's metadata claims (`mcp_tool_claim_of`, #1021). Unverified, so it is
    /// never the scope of a standing allow; a standing deny names it as `server: tool`.
    pub mcp_claim: Option<&'a McpToolClaim>,
}

/// Why no rule could be derived. Each one is a case where writing *something* would be worse
/// than writing nothing: the caller falls back to allowing this one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionDeriveRefusal {
    OutsideWorkspace,
    WholeWorkspace,
    Volatile,
    Unscopable,
    NotRecordable,
    UnverifiedCommand,
    UnverifiedIdentity,
}

impl PermissionDeriveRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OutsideWorkspace => "outside-workspace",
            Self::WholeWorkspace => "whole-workspace",
            Self::Volatile => "volatile",
            Self::Unscopable => "unscopable",
            Self::NotRecordable => "not-recordable",
            Self::UnverifiedCommand => "unverified-command",
            Self::UnverifiedIdentity => "unverified-identity",
        }
    }
}

/// A refusal to derive a rule, with what a person is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionDeriveRefused {
    pub reason: PermissionDeriveRefusal,
    pub detail: String,
}

fn refuse<T>(reason: PermissionDeriveRefusal, detail: impl Into<String>) -> Result<T, PermissionDeriveRefused> {
    Err(PermissionDeriveRefused {
        reason,
        detail: detail.into(),
    })
}

/// Strings that will not be there next time. A rule built around one is not a security
/// problem - it is narrower than the request, not broader - but it can never match again, so
/// the person is asked the same question forever and learns that "always" does nothing.
static VOLATILE: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    // `\b` is ASCII in JavaScript.
    const B: &str = r"(?-u:\b)";
    // JavaScript's `\s`, spelled out.
    const S: &str = r"\t\n\x0b\x0c\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";
    [
        (
            format!(
                "{B}(?:run|step|art|evt|sess|orc|req|wi|wf|hi|plan|dep|risk|dec|pev|tpl|host)_[0-9A-HJKMNP-TV-Z]{{26}}{B}"
            ),
            "an Orrery id",
        ),
        (format!("{B}[0-9A-HJKMNP-TV-Z]{{26}}{B}"), "a ULID"),
        (
            format!("{B}[0-9a-fA-F]{{8}}-[0-9a-fA-F]{{4}}-[0-9a-fA-F]{{4}}-[0-9a-fA-F]{{4}}-[0-9a-fA-F]{{12}}{B}"),
            "a UUID",
        ),
        (format!("{B}[0-9a-f]{{12,}}{B}"), "a hex digest"),
        (r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}[:.\-_]?[0-9]{2}".to_owned(), "a timestamp"),
        (format!("{B}[0-9]{{10,}}{B}"), "an epoch or a pid"),
        (
            format!("(?:^|[{S}\"'`(=])/(?:tmp|private/tmp|private/var/folders|var/folders)/"),
            "a temporary directory",
        ),
        (r"(?:^|/)\.orrery/runs/".to_owned(), "a per-run store path"),
    ]
    .into_iter()
    .map(|(pattern, what)| (Regex::new(&pattern).expect("a valid pattern"), what))
    .collect()
});

fn volatile_in(text: &str) -> Option<&'static str> {
    VOLATILE.iter().find(|(re, _)| re.is_match(text)).map(|(_, what)| *what)
}

/// A regular expression that matches exactly one literal string, and nothing else.
pub fn exact_title_pattern(title: &str) -> String {
    let mut out = String::with_capacity(title.len() + 2);
    out.push('^');
    for c in title.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('$');
    out
}

/// Turn one answered permission request into the rules that would have answered it, and no
/// more than that.
///
/// The shape of the answer, in words:
///
/// - **The tool kind is always carried and never dropped.** Dropping it would turn "may edit
///   this file" into "may do anything to this file".
/// - **An `execute` call is scoped to its command, never to a path.** A tool call's locations
///   for `execute` are the directory it runs in, and `{kind: execute, path: packages/core}`
///   grants every command in that tree — including the one nobody would have allowed. The
///   title is the command, so the title is what gets anchored.
/// - **Every other kind with locations is scoped to those exact paths**, one rule per
///   location, written workspace-relative. A move with a source and a destination needs both,
///   and answering "always" for the pair plainly means each.
/// - **A kind with no locations is scoped to its exact title**, anchored `^…$` with every
///   regex metacharacter escaped. This is the only device left, and it is exact.
///
/// And what it refuses rather than generalise:
///
/// - A parent directory. One file is one file; `pathPrefix` is a hand-written form only.
/// - Anything outside the workspace — `/etc/hosts`, `~/.ssh/id_ed25519`, a sibling checkout.
///   "Always" is scoped to the workspace because that is what the sidecar's location says,
///   and a grant that reaches past it cannot honestly be written there.
/// - The workspace root itself, which is every path in the workspace wearing a disguise.
/// - Anything carrying a run id, a ULID, a digest, a timestamp or a temp directory — see
///   `VOLATILE`. Not unsafe, but useless, and a permission prompt that keeps coming back
///   after you said "always" is how people learn to stop reading them.
/// - A bare kind, when there is neither a location nor a title to pin it to.
pub fn derive_permission_rules(
    facts: &PermissionRequestFacts<'_>,
    decision: PermissionDecision,
) -> Result<Vec<PermissionRule>, PermissionDeriveRefused> {
    use PermissionDeriveRefusal as Why;
    if decision == PermissionDecision::Ask {
        return refuse(Why::NotRecordable, r#"nothing to record for "ask""#);
    }
    let kind: ToolKind = facts.kind.and_then(|k| k.parse().ok()).unwrap_or(ToolKind::Other);
    // A claimed MCP tool is the agent's word, not a fact Orrery checked (#1021 review): it never
    // becomes a standing allow, by title, path or any other scope. A standing deny is only ever
    // stricter, so it may name the claimed `server: tool`.
    if facts.mcp_claim.is_some() && decision == PermissionDecision::Allow {
        return refuse(
            Why::UnverifiedIdentity,
            "Orrery cannot verify which MCP server and tool the agent says this call runs, so it asks each time",
        );
    }
    let claimed = facts
        .mcp_claim
        .and_then(|claim| claim.identity.as_ref())
        .map(mcp_tool_title);
    let title = string::trim(claimed.as_deref().or(facts.title).unwrap_or(""));
    let rule = |r#match: PermissionRuleMatch| PermissionRule {
        r#match: PermissionRuleMatch {
            kind: Some(kind),
            ..r#match
        },
        decision,
    };
    let by_title = || {
        if title.is_empty() {
            return refuse(
                Why::Unscopable,
                format!("a {} call with no location and no title", kind.as_str()),
            );
        }
        if let Some(what) = volatile_in(title) {
            return refuse(Why::Volatile, format!("the title contains {what}: {title}"));
        }
        let title_pattern = Some(exact_title_pattern(title));
        Ok(vec![rule(PermissionRuleMatch {
            title_pattern,
            ..PermissionRuleMatch::default()
        })])
    };

    // `execute` is a command, not a place. Scope it to the command.
    if kind == ToolKind::Execute {
        // A standing allow needs proof of what will run, and Orrery has none while the agent runs
        // the command itself: the title and the words are display text (#702 review). So a person
        // answers each command once; a standing deny or ask is only ever stricter.
        if decision == PermissionDecision::Allow {
            return refuse(
                Why::UnverifiedCommand,
                "Orrery cannot prove what a shell command will run from what the agent shows, so it asks each time",
            );
        }
        // Where the title is not the command ("Run command"), anchoring the title would catch only
        // that title. The command's own words are the rule instead (#702).
        let Some(command) = facts.command.map(string::trim).filter(|c| !c.is_empty() && *c != title) else {
            return by_title();
        };
        let parsed = parse_command(command);
        let mut parts = parsed.parts.iter().filter(|p| !neutral_part(p));
        let part = parts.next().filter(|_| parts.next().is_none());
        let exact = match part {
            Some(part) if parsed.unreadable.is_none() && part.unsure.is_none() => {
                part.words.iter().map(|w| quote_word(w)).collect::<Vec<_>>().join(" ")
            }
            _ => {
                let what = parsed
                    .unreadable
                    .or(part.and_then(|p| p.unsure.as_deref()))
                    .unwrap_or("more than one command");
                return refuse(
                    Why::Unscopable,
                    format!("the command is {what}, so no rule can name it exactly: {command}"),
                );
            }
        };
        if let Some(what) = volatile_in(&exact) {
            return refuse(Why::Volatile, format!("the command contains {what}: {exact}"));
        }
        return Ok(vec![rule(PermissionRuleMatch {
            command: Some(exact),
            ..PermissionRuleMatch::default()
        })]);
    }

    let mut rules: Vec<PermissionRule> = Vec::new();
    let mut located = false;
    for raw in facts.paths.iter().filter(|p| !string::trim(p).is_empty()) {
        located = true;
        let Some(rel) = workspace_relative_path(raw, facts.workspace_cwd) else {
            return refuse(
                Why::OutsideWorkspace,
                format!("{raw} is not inside the workspace, so the grant cannot be scoped to it"),
            );
        };
        if rel.is_empty() {
            return refuse(
                Why::WholeWorkspace,
                format!("{raw} is the workspace root, not a file in it"),
            );
        }
        if let Some(what) = volatile_in(&rel) {
            return refuse(Why::Volatile, format!("{rel} contains {what}"));
        }
        let next = rule(PermissionRuleMatch {
            path: Some(rel),
            ..PermissionRuleMatch::default()
        });
        if !rules.contains(&next) {
            rules.push(next);
        }
    }
    if located { Ok(rules) } else { by_title() }
}

/* ------------------------- refinement bodies ------------------------------ *
 * Each reads the value its schema has already parsed.
 * -------------------------------------------------------------------------- */

fn match_of(rule: &Value) -> impl Iterator<Item = (&str, &Value)> {
    rule.get("match")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.as_str(), v))
}

fn has(rule: &Value, key: &str) -> bool {
    rule.get(key).is_some()
}

fn match_has(rule: &Value, key: &str) -> bool {
    match_of(rule).any(|(k, _)| k == key)
}

/// `PermissionRuleSchema.match.command`.
pub fn refine_command_pattern(command: &Value) -> bool {
    command.as_str().is_some_and(|c| parse_command_pattern(c).is_some())
}

/// `JudgedPermissionRuleSchema` and `SidecarJudgedPermissionRuleSchema`, at `match.command`.
/// Commands need verified effect evidence before a judge may allow one (#703).
pub fn refine_judged_no_command(rule: &Value) -> bool {
    !match_has(rule, "command")
}

/// `JudgedPermissionRuleSchema`, at `match`. The tool is named by `mcp`; a path, title or scope
/// would only be the agent's words.
pub fn refine_judged_mcp_match(rule: &Value) -> bool {
    !has(rule, "mcp") || match_of(rule).all(|(k, v)| k == "kind" && v == "other")
}

/// `JudgedPermissionRuleSchema`, at `advice`.
pub fn refine_judged_advice_alone(rule: &Value) -> bool {
    !has(rule, "advice") || (!has(rule, "mcp") && !has(rule, "network"))
}

/// `JudgedPermissionRuleSchema`, at `match`. The ask is described by Orrery, not matched by the
/// agent's title or path.
pub fn refine_judged_advice_match(rule: &Value) -> bool {
    !has(rule, "advice") || match_of(rule).next().is_none()
}

/// `JudgedPermissionRuleSchema`, at `network`.
pub fn refine_judged_network_alone(rule: &Value) -> bool {
    !has(rule, "network") || !has(rule, "mcp")
}

/// `JudgedPermissionRuleSchema`, at `match`. The host is Orrery's fact about the ask; a path, title
/// or scope would only be the agent's words.
pub fn refine_judged_network_match(rule: &Value) -> bool {
    !has(rule, "network") || match_of(rule).all(|(k, v)| k == "kind" && v == "fetch")
}

/// `PermissionPolicySchema.rules`: no command rule may allow.
pub fn refine_policy_rules(rules: &Value, ctx: &mut RefineCtx) {
    for (i, rule) in rules.as_array().into_iter().flatten().enumerate() {
        if !has(rule, "judge") && rule.get("decision").is_some_and(|d| d == "allow") && match_has(rule, "command") {
            ctx.add_issue(path![i, "match", "command"], COMMAND_ALLOW_REFUSED);
        }
    }
}

/// `PermissionPolicySchema`. A policy that restricts commands by their words cannot also allow
/// commands some other way: a legacy allow would win ahead of a restriction, or approve a command
/// whose words were never seen (#702 review). Evaluation enforces the same
/// (`unverified_execute_allowed`); refusing here tells the person what to change.
pub fn refine_policy(policy: &Value, ctx: &mut RefineCtx) {
    let rules = policy
        .get("rules")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    if !rules.iter().any(|rule| match_has(rule, "command")) {
        return;
    }
    if policy.get("default").is_some_and(|d| d == "allow") {
        ctx.add_issue(path!["default"], COMMAND_POLICY_PERMISSIVE);
    }
    for (i, rule) in rules.iter().enumerate() {
        let any_command = match_of(rule)
            .find(|(k, _)| *k == "kind")
            .is_none_or(|(_, kind)| kind == "execute");
        if !has(rule, "judge") && rule.get("decision").is_some_and(|d| d == "allow") && any_command {
            ctx.add_issue(path!["rules", i], COMMAND_POLICY_PERMISSIVE);
        }
    }
}

/// `RecordedPermissionRuleSchema.expiresAt`: a value that is not an instant is refused at parse
/// rather than read as "forever".
pub fn refine_expires_at(value: &Value) -> bool {
    value.as_str().is_some_and(|v| date::parse(v).is_some())
}

/// `SidecarJudgedPermissionRuleSchema`, at `match.kind`.
pub fn refine_saved_judged_kind(rule: &Value) -> bool {
    match_of(rule).any(|(k, v)| k == "kind" && SAVED_JUDGED_KINDS.iter().any(|kind| v == kind.as_str()))
}

/// `SidecarJudgedPermissionRuleSchema`: the same checks wherever a saved rule comes from: the save
/// method, a whole-file `config.set`, or the bytes the loader reads (#701 review).
pub fn refine_saved_judged_match(rule: &Value, ctx: &mut RefineCtx) {
    let text = |key: &str| rule.get("match").and_then(|m| m.get(key)).and_then(Value::as_str);
    for key in ["path", "pathPrefix"] {
        if text(key).is_some_and(|value| !saved_rule_path_is_workspace_relative(value)) {
            ctx.add_issue(
                path!["match", key],
                format!(
                    "a saved rule's {key} is written relative to the workspace, with no '..', home or drive prefix"
                ),
            );
        }
    }
    if text("titlePattern").is_some_and(|pattern| !saved_title_pattern_is_valid(pattern)) {
        ctx.add_issue(
            path!["match", "titlePattern"],
            format!(
                "a saved rule's titlePattern is a regular expression of at most {SAVED_TITLE_PATTERN_MAX} characters"
            ),
        );
    }
}

/// `z.preprocess` of a sidecar's `agents`, before the record drops this name.
pub fn refuse_reserved_agent_id(agents: Value, ctx: &mut RefineCtx) -> Value {
    if agents.get(RESERVED_AGENT_ID).is_some() {
        ctx.add_issue(path![RESERVED_AGENT_ID], format!("no agent can be called '{RESERVED_AGENT_ID}': move these rules to the name the agent has now, or remove them"));
    }
    agents
}

/// `PermissionPolicyFileSchema`. A version 1 document carrying an `expiresAt` is exactly the file a
/// released reader would take as a grant with no end, so this reader will not pretend it is well
/// formed either.
pub fn refine_policy_file_version(doc: &Value, ctx: &mut RefineCtx) {
    let rules = || {
        let agents = doc.get("agents").and_then(Value::as_object).into_iter().flatten();
        agents
            .filter_map(|(_, agent)| agent.get("rules").and_then(Value::as_array))
            .flatten()
    };
    let version = doc.get("version").and_then(Value::as_i64).unwrap_or(1);
    if rules().any(|rule| has(rule, "judge")) {
        if version < PERMISSION_JUDGED_VERSION {
            ctx.add_message(format!("a version {version} permission sidecar cannot carry a judged rule: those are version {PERMISSION_JUDGED_VERSION}, which earlier releases refuse rather than read as a plain allow"));
        }
    } else if version < PERMISSION_LIFETIME_VERSION
        && rules().any(|rule| has(rule, "expiresAt") || match_has(rule, "command"))
    {
        ctx.add_message(format!("a version 1 permission sidecar cannot carry expiresAt or command: those rules are version {PERMISSION_LIFETIME_VERSION}, which releases before 0.8 refuse rather than read wider than written"));
    }
}

/// Whether a rule's `command` catches one part of a command.
pub fn command_rule_catches(command: &str, part: &crate::command_words::CommandPart) -> bool {
    parse_command_pattern(command).is_some_and(|pattern| command_catches(&pattern, part))
}

#[cfg(test)]
mod tests {
    use super::*;

    // packages/core/test/permission-paths.test.ts
    #[test]
    fn drive_rooted_paths_are_relative_only_within_the_same_workspace() {
        assert_eq!(
            permission_path_forms(r"c:\work\src\a.ts", Some(r"C:\work")),
            ["C:/work/src/a.ts", "src/a.ts"]
        );
        assert_eq!(workspace_relative_path("C:/workmate/file", Some("C:/work")), None);
        assert_eq!(workspace_relative_path("D:/work/file", Some("C:/work")), None);
        assert_eq!(workspace_relative_path("C:relative", Some("C:/work")), None);
        assert_eq!(workspace_relative_path("C:/work/../secret", Some("C:/work")), None);
    }

    #[test]
    fn unc_roots_are_recognised_and_posix_backslashes_stay_filename_characters() {
        let unc = Some(r"\\server\share\work");
        assert_eq!(
            workspace_relative_path(r"\\server\share\work\file", unc).as_deref(),
            Some("file")
        );
        assert_eq!(workspace_relative_path(r"\\other\share\work\file", unc), None);
        assert_eq!(normalize_permission_path(r"/work/a\b"), r"/work/a\b");
    }
}
