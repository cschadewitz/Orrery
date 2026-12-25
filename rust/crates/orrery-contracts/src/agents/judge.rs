//! What a session asks the judge for plain-language permission rules (#701), and what it answers,
//! from packages/agents/src/review-judge/plain-rule.ts. The judge itself is in `orrery-judge`.

use std::rc::Rc;

use orrery_base::{AbortSignal, LocalBoxFuture};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainRuleCandidate {
    pub rule_id: String,
    pub rule_revision: String,
    pub criterion: String,
}

/// Whether any deterministic `deny` or mandatory-human (`ask`) rule in the whole policy matches
/// this action, wherever it sits in the order. Either one closes the judged lane: no rule order lets
/// a judge allow an action the person reserved for themselves or explicitly denied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlainRuleRestrictions {
    pub deny: bool,
    pub ask: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainRuleJudgeInput {
    /// The judged rules this ask reaches, in first-match order. Each one's deterministic `match`
    /// already holds.
    pub rules: Vec<PlainRuleCandidate>,
    pub restrictions: PlainRuleRestrictions,
    pub action: PlainRuleAction,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlainRuleAction {
    pub kind: String,
    /// The tool call title. Agent-controlled.
    pub title: String,
    /// The call's targets, workspace-relative.
    pub locations: Vec<String>,
    pub in_workspace: bool,
    /// The output of the slot's trusted check, never a claim from the agent or the tool: true only
    /// when Orrery itself resolved every target's real path (symlinks followed, as the read will open
    /// it) and found it inside the workspace and outside every protected path. A tool-reported
    /// working directory or a lexically relative path is not enough. Anything else goes to the
    /// person.
    pub targets_verified: bool,
    /// `mcp` only.
    pub mcp: Option<PlainRuleMcpCall>,
    /// `command` only: the command as the agent describes it. Agent-controlled, carried as a JSON
    /// string.
    pub command: Option<String>,
    /// `network` only.
    pub network: Option<PlainRuleNetwork>,
    /// The advice classes only.
    pub advice: Option<PlainRuleAdvice>,
}

/// The relayed request as Orrery sends it, never the agent's claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainRuleMcpCall {
    pub server: String,
    pub tool: String,
    /// The tool call's arguments as a JSON string, bounded like a command and redacted of the
    /// session's secrets by the caller.
    pub arguments: String,
}

/// The host and protocol an agent asks to reach, as Orrery read them from the ask. Never a URL path,
/// query or the command the access is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainRuleNetwork {
    pub host: String,
    pub protocol: String,
}

/// Which advice class (#1151, #1152), and Orrery's description of the ask as a JSON object string it
/// built itself. Parts of it are agent- or server-controlled text, so it is bounded and screened
/// like a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainRuleAdvice {
    pub about: String,
    pub evidence: String,
}

/// Fixed reasons a judge may give, one family per verdict. Never model prose: the wording a person
/// sees is Orrery's own, so a reply cannot echo the command or the criterion into a prompt or the
/// audit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlainRuleReasonCode {
    MatchesCriterion,
    OutsideCriterion,
    ExcludedByCriterion,
    ActionAmbiguous,
    CriterionAmbiguous,
}

impl PlainRuleReasonCode {
    pub fn as_str(self) -> &'static str {
        match self {
            PlainRuleReasonCode::MatchesCriterion => "matches-criterion",
            PlainRuleReasonCode::OutsideCriterion => "outside-criterion",
            PlainRuleReasonCode::ExcludedByCriterion => "excluded-by-criterion",
            PlainRuleReasonCode::ActionAmbiguous => "action-ambiguous",
            PlainRuleReasonCode::CriterionAmbiguous => "criterion-ambiguous",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlainRuleVerdict {
    Covered,
    NotCovered,
    Unsure,
    Unavailable,
    Malformed,
    Timeout,
    OverBudget,
    InjectionSuspected,
    HardBoundary,
    OutsideEnvelope,
}

impl PlainRuleVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            PlainRuleVerdict::Covered => "covered",
            PlainRuleVerdict::NotCovered => "not-covered",
            PlainRuleVerdict::Unsure => "unsure",
            PlainRuleVerdict::Unavailable => "unavailable",
            PlainRuleVerdict::Malformed => "malformed",
            PlainRuleVerdict::Timeout => "timeout",
            PlainRuleVerdict::OverBudget => "over-budget",
            PlainRuleVerdict::InjectionSuspected => "injection-suspected",
            PlainRuleVerdict::HardBoundary => "hard-boundary",
            PlainRuleVerdict::OutsideEnvelope => "outside-envelope",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlainRuleOutcome {
    Allow,
    /// Anything that is not `Allow` is this to the slot: the typed answer stands.
    NoMatch,
    /// The covered verdict of a judge that only advises (a `command` judge, or one whose model keeps
    /// its own tools): a recommendation for the person, never an allow.
    Advise,
}

impl PlainRuleOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            PlainRuleOutcome::Allow => "allow",
            PlainRuleOutcome::NoMatch => "no-match",
            PlainRuleOutcome::Advise => "advise",
        }
    }
}

/// One rule's verdict in a well-formed reply: `Covered`, `NotCovered` or `Unsure`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainRuleRuleVerdict {
    pub rule_id: String,
    pub verdict: PlainRuleVerdict,
    pub reason_code: PlainRuleReasonCode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainRuleJudgeOutcome {
    pub outcome: PlainRuleOutcome,
    /// With `Allow`: `Covered`. Otherwise a refusal before any call (`HardBoundary`,
    /// `OutsideEnvelope`, `InjectionSuspected`, `OverBudget`), the call's own failure (`Unavailable`,
    /// `Malformed`, `Timeout`) or, from a well-formed reply that covers nothing, `NotCovered` or
    /// `Unsure` (unsure when any rule was unsure).
    pub verdict: PlainRuleVerdict,
    /// With `Allow`: the rule that allowed, which the slot re-reads before answering.
    pub rule_id: Option<String>,
    pub rule_revision: Option<String>,
    /// From a well-formed reply: the deciding rule's reason code (the first unsure, or the first
    /// rule's).
    pub reason_code: Option<PlainRuleReasonCode>,
    /// Every judged rule's verdict and reason code, in the order sent, from a well-formed reply.
    /// Empty otherwise.
    pub verdicts: Vec<PlainRuleRuleVerdict>,
    /// Which transport, schema and limits decided: recorded with every decision.
    pub judge_config_ref: String,
}

/// The judge. It returns an outcome whatever happens; a failure in it is a verdict.
pub type JudgePermission =
    Rc<dyn Fn(PlainRuleJudgeInput, AbortSignal) -> LocalBoxFuture<'static, orrery_base::Result<PlainRuleJudgeOutcome>>>;
