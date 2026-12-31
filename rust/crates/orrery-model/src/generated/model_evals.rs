//! Generated from packages/core/src/model/evals.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::events_events::MutationActor;
use super::model_agent::AgentSelector;
use super::model_run::RunOverrides;

/// The flag every part of evals checks.
pub const EVALS_FLAG: &str = "evals";

/// The type of [`EVAL_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EvalLimits {
    pub cases: i64,
    pub variants: i64,
    pub repeats: i64,
    pub graders: i64,
    pub concurrency: i64,
    pub trials: i64,
    pub artifacts: i64,
    pub artifact_chars: i64,
    pub reason_chars: i64,
    pub attempts: i64,
}

/// Bounds a suite is held to when it is read, so a typo cannot plan a million runs.
pub const EVAL_LIMITS: EvalLimits = EvalLimits {
    cases: 200,
    variants: 10,
    repeats: 50,
    graders: 30,
    concurrency: 16,
    trials: 2_000,
    artifacts: 20,
    artifact_chars: 200_000,
    reason_chars: 500,
    attempts: 2,
};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Scalar {
    String(String),
    Number(f64),
    Boolean(bool),
}

impl<'de> Deserialize<'de> for Scalar {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_number() {
            return types::read(value).map(Self::Number);
        }
        if value.is_boolean() {
            return types::read(value).map(Self::Boolean);
        }
        Err(types::no_variant("Scalar"))
    }
}

/// How the run ended. A trial whose run did not end in `success` never passes unless a required
/// grader of this type says what was expected instead (`evalTrialVerdict`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OutcomeGrader {
    pub id: String,
    pub description: Option<String>,
    pub required: bool,
    pub expect: OutcomeGraderExpect,
}

impl Serialize for OutcomeGrader {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        map.serialize_entry("required", &self.required)?;
        map.serialize_entry("type", "outcome")?;
        map.serialize_entry("expect", &self.expect)?;
        map.end()
    }
}

impl OutcomeGrader {
    pub const TYPE: &'static str = "outcome";
}

impl OutcomeGrader {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self {
            id,
            description: None,
            required: true,
            expect: OutcomeGraderExpect::Success,
        }
    }
}

/// One field of an artifact, read as a decision's `field` is: an exact key first, then a dotted path.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldGrader {
    pub id: String,
    pub description: Option<String>,
    pub required: bool,
    pub artifact: String,
    pub field: String,
    #[serde(default, deserialize_with = "orrery_js::double_option::deserialize")]
    pub equals: Option<Option<Scalar>>,
    pub one_of: Option<Vec<Option<Scalar>>>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl Serialize for FieldGrader {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        map.serialize_entry("required", &self.required)?;
        map.serialize_entry("type", "field")?;
        map.serialize_entry("artifact", &self.artifact)?;
        map.serialize_entry("field", &self.field)?;
        if let Some(value) = &self.equals {
            map.serialize_entry("equals", value)?;
        }
        if let Some(value) = &self.one_of {
            map.serialize_entry("oneOf", value)?;
        }
        if let Some(value) = &self.min {
            map.serialize_entry("min", value)?;
        }
        if let Some(value) = &self.max {
            map.serialize_entry("max", value)?;
        }
        map.end()
    }
}

impl FieldGrader {
    pub const TYPE: &'static str = "field";
}

impl FieldGrader {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, artifact: String, field: String) -> Self {
        Self {
            id,
            description: None,
            required: true,
            artifact,
            field,
            equals: None,
            one_of: None,
            min: None,
            max: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum TextList {
    String(String),
    List(Vec<String>),
}

impl<'de> Deserialize<'de> for TextList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("TextList"))
    }
}

/// An artifact's text. Every condition given must hold; `contains` lists text that must all be there.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextGrader {
    pub id: String,
    pub description: Option<String>,
    pub required: bool,
    pub artifact: String,
    pub contains: Option<TextList>,
    pub not_contains: Option<TextList>,
    /// A JavaScript regular expression, without flags.
    pub matches: Option<String>,
    /// Applies to `contains`, `notContains` and `matches`.
    pub ignore_case: bool,
}

impl Serialize for TextGrader {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        map.serialize_entry("required", &self.required)?;
        map.serialize_entry("type", "text")?;
        map.serialize_entry("artifact", &self.artifact)?;
        if let Some(value) = &self.contains {
            map.serialize_entry("contains", value)?;
        }
        if let Some(value) = &self.not_contains {
            map.serialize_entry("notContains", value)?;
        }
        if let Some(value) = &self.matches {
            map.serialize_entry("matches", value)?;
        }
        map.serialize_entry("ignoreCase", &self.ignore_case)?;
        map.end()
    }
}

impl TextGrader {
    pub const TYPE: &'static str = "text";
}

impl TextGrader {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, artifact: String) -> Self {
        Self {
            id,
            description: None,
            required: true,
            artifact,
            contains: None,
            not_contains: None,
            matches: None,
            ignore_case: false,
        }
    }
}

/// An Orrery expression over the finished run (`artifacts`, `steps`, `vars`, `run`), with the case as
/// `case` (`case.id`, `case.vars`, `case.expected`). True passes.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ExpressionGrader {
    pub id: String,
    pub description: Option<String>,
    pub required: bool,
    pub when: String,
}

impl Serialize for ExpressionGrader {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        map.serialize_entry("required", &self.required)?;
        map.serialize_entry("type", "expression")?;
        map.serialize_entry("when", &self.when)?;
        map.end()
    }
}

impl ExpressionGrader {
    pub const TYPE: &'static str = "expression";
}

impl ExpressionGrader {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, when: String) -> Self {
        Self {
            id,
            description: None,
            required: true,
            when,
        }
    }
}

/// What the trial used. A limit on something the agent did not report is `ungraded`, not a pass.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageGrader {
    pub id: String,
    pub description: Option<String>,
    pub required: bool,
    pub max_turns: Option<i64>,
    pub max_duration_ms: Option<i64>,
    pub max_cost_usd: Option<f64>,
}

impl Serialize for UsageGrader {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        map.serialize_entry("required", &self.required)?;
        map.serialize_entry("type", "usage")?;
        if let Some(value) = &self.max_turns {
            map.serialize_entry("maxTurns", value)?;
        }
        if let Some(value) = &self.max_duration_ms {
            map.serialize_entry("maxDurationMs", value)?;
        }
        if let Some(value) = &self.max_cost_usd {
            map.serialize_entry("maxCostUsd", value)?;
        }
        map.end()
    }
}

impl UsageGrader {
    pub const TYPE: &'static str = "usage";
}

impl UsageGrader {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self {
            id,
            description: None,
            required: true,
            max_turns: None,
            max_duration_ms: None,
            max_cost_usd: None,
        }
    }
}

/// A model reads the artifacts against a rubric. A judge that fails or is unsure leaves the trial `ungraded`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JudgeGrader {
    pub id: String,
    pub description: Option<String>,
    pub required: bool,
    /// Which of the configuration's agents answers.
    pub agent: AgentSelector,
    /// What a pass is, in the author's words.
    pub rubric: String,
    pub artifacts: Vec<String>,
    /// Pass at this score or above, from 0 to 1. Without it the judge answers pass or fail itself.
    pub pass_at: Option<f64>,
}

impl Serialize for JudgeGrader {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        if let Some(value) = &self.description {
            map.serialize_entry("description", value)?;
        }
        map.serialize_entry("required", &self.required)?;
        map.serialize_entry("type", "judge")?;
        map.serialize_entry("agent", &self.agent)?;
        map.serialize_entry("rubric", &self.rubric)?;
        map.serialize_entry("artifacts", &self.artifacts)?;
        if let Some(value) = &self.pass_at {
            map.serialize_entry("passAt", value)?;
        }
        map.end()
    }
}

impl JudgeGrader {
    pub const TYPE: &'static str = "judge";
}

impl JudgeGrader {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, agent: AgentSelector, rubric: String, artifacts: Vec<String>) -> Self {
        Self {
            id,
            description: None,
            required: true,
            agent,
            rubric,
            artifacts,
            pass_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum EvalGrader {
    Outcome(OutcomeGrader),
    Field(FieldGrader),
    Text(TextGrader),
    Expression(ExpressionGrader),
    Usage(UsageGrader),
    Judge(JudgeGrader),
}

impl<'de> Deserialize<'de> for EvalGrader {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("outcome") => types::read(value).map(Self::Outcome),
            Some("field") => types::read(value).map(Self::Field),
            Some("text") => types::read(value).map(Self::Text),
            Some("expression") => types::read(value).map(Self::Expression),
            Some("usage") => types::read(value).map(Self::Usage),
            Some("judge") => types::read(value).map(Self::Judge),
            _ => Err(types::unknown_tag("EvalGrader", "type", &value)),
        }
    }
}

impl EvalGrader {
    pub fn r#type(&self) -> &'static str {
        match self {
            Self::Outcome(_) => "outcome",
            Self::Field(_) => "field",
            Self::Text(_) => "text",
            Self::Expression(_) => "expression",
            Self::Usage(_) => "usage",
            Self::Judge(_) => "judge",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Outcome(inner) => &inner.id,
            Self::Field(inner) => &inner.id,
            Self::Text(inner) => &inner.id,
            Self::Expression(inner) => &inner.id,
            Self::Usage(inner) => &inner.id,
            Self::Judge(inner) => &inner.id,
        }
    }

    pub fn description(&self) -> Option<&str> {
        match self {
            Self::Outcome(inner) => inner.description.as_deref(),
            Self::Field(inner) => inner.description.as_deref(),
            Self::Text(inner) => inner.description.as_deref(),
            Self::Expression(inner) => inner.description.as_deref(),
            Self::Usage(inner) => inner.description.as_deref(),
            Self::Judge(inner) => inner.description.as_deref(),
        }
    }

    pub fn required(&self) -> bool {
        match self {
            Self::Outcome(inner) => inner.required,
            Self::Field(inner) => inner.required,
            Self::Text(inner) => inner.required,
            Self::Expression(inner) => inner.required,
            Self::Usage(inner) => inner.required,
            Self::Judge(inner) => inner.required,
        }
    }
}

impl From<OutcomeGrader> for EvalGrader {
    fn from(value: OutcomeGrader) -> Self {
        Self::Outcome(value)
    }
}

impl From<FieldGrader> for EvalGrader {
    fn from(value: FieldGrader) -> Self {
        Self::Field(value)
    }
}

impl From<TextGrader> for EvalGrader {
    fn from(value: TextGrader) -> Self {
        Self::Text(value)
    }
}

impl From<ExpressionGrader> for EvalGrader {
    fn from(value: ExpressionGrader) -> Self {
        Self::Expression(value)
    }
}

impl From<UsageGrader> for EvalGrader {
    fn from(value: UsageGrader) -> Self {
        Self::Usage(value)
    }
}

impl From<JudgeGrader> for EvalGrader {
    fn from(value: JudgeGrader) -> Self {
        Self::Judge(value)
    }
}

/// What is tested. A template is tested through a one-step workflow Orrery makes for it (#2472).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum EvalTarget {
    Workflow(EvalTargetWorkflow),
    Template(EvalTargetTemplate),
}

impl<'de> Deserialize<'de> for EvalTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["workflow", "version"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Workflow(inner));
        }
        if types::only(&value, &["template", "agent"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Template(inner));
        }
        Err(types::no_variant("EvalTarget"))
    }
}

impl From<EvalTargetWorkflow> for EvalTarget {
    fn from(value: EvalTargetWorkflow) -> Self {
        Self::Workflow(value)
    }
}

impl From<EvalTargetTemplate> for EvalTarget {
    fn from(value: EvalTargetTemplate) -> Self {
        Self::Template(value)
    }
}

/// One version to compare. With neither field it is the target as it stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalVariant {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Another workflow, or another version of the target, in place of the target.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<EvalVariantWorkflow>,
    /// The selection any run can be started with (#186): model, role to agent, template pack.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overrides: Option<RunOverrides>,
}

impl EvalVariant {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self {
            id,
            description: None,
            workflow: None,
            overrides: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalCase {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Launch inputs, checked as a launch checks them.
    pub vars: IndexMap<String, Value>,
    /// Only when a prompt template is tested: artifacts it reads, name to text, as an earlier step would
    /// have made them. The suite is a plain file, so none may hold a protected value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifacts: Option<IndexMap<String, String>>,
    /// What a good result looks like, for an expression or a judge to read. Any JSON.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "orrery_schema::types::present"
    )]
    pub expected: Option<Value>,
    /// Graders for this case only, besides the suite's.
    pub graders: Vec<EvalGrader>,
    /// Answers for this case; one here replaces the suite's for the same node.
    pub answers: IndexMap<String, String>,
    /// The branch or tag the trial's checkout starts from, fully qualified. The workspace must allow it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
}

impl EvalCase {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self {
            id,
            description: None,
            vars: IndexMap::new(),
            artifacts: None,
            expected: None,
            graders: Vec::new(),
            answers: IndexMap::new(),
            git_ref: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalSuiteLimits {
    /// The suite is refused when it plans more.
    pub max_trials: i64,
    /// Trials running at once.
    pub concurrency: i64,
    /// A trial still running after this is stopped and fails.
    pub trial_timeout_ms: i64,
    /// No new trial starts once the cost agents have reported reaches this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_cost_usd: Option<f64>,
}

impl Default for EvalSuiteLimits {
    fn default() -> Self {
        Self {
            max_trials: 200,
            concurrency: 1,
            trial_timeout_ms: 1800000,
            max_cost_usd: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvalSuite {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub target: EvalTarget,
    pub cases: Vec<EvalCase>,
    /// The first is the baseline the others are compared with.
    pub variants: Vec<EvalVariant>,
    pub repeats: i64,
    /// Applied to every case.
    pub graders: Vec<EvalGrader>,
    /// What to answer when a trial reaches a gate. One without an answer stops the trial as `needs-person`.
    pub answers: IndexMap<String, String>,
    /// `isolated`: each trial has its own checkout, or the experiment is refused. `shared`: trials run
    /// in the workspace itself, one at a time, and may see what an earlier one left there.
    pub workspace: EvalSuiteWorkspace,
    pub limits: EvalSuiteLimits,
}

impl EvalSuite {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        target: EvalTarget,
        cases: Vec<EvalCase>,
        variants: Vec<EvalVariant>,
        limits: EvalSuiteLimits,
    ) -> Self {
        Self {
            id,
            name: None,
            description: None,
            target,
            cases,
            variants,
            repeats: 3,
            graders: Vec::new(),
            answers: IndexMap::new(),
            workspace: EvalSuiteWorkspace::Isolated,
            limits,
        }
    }
}

/// One planned trial. Its id is `\<case>.\<variant>.\<repeat>`, stable for a suite.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalTrialPlan {
    pub trial_id: String,
    pub case_id: String,
    pub variant_id: String,
    /// From 1.
    pub repeat: i64,
}

orrery_schema::string_enum! {
    /// How a trial stopped.
    ///
    /// - `finished`: the run reached an end, whatever its outcome, or failed by its own doing.
    /// - `timed-out`: stopped at `limits.trialTimeoutMs`.
    /// - `needs-person`: it asked something the suite does not answer.
    /// - `not-run`: it never ran properly, for a reason that is not the variant's (no sign-in, a provider
    /// that is down). The only status that may be tried again.
    /// - `cancelled`: the experiment was stopped.
    /// - `unknown`: Orrery stopped while starting it and cannot tell whether it ran.
    pub enum EvalTrialStatus {
        Finished = "finished",
        TimedOut = "timed-out",
        NeedsPerson = "needs-person",
        NotRun = "not-run",
        Cancelled = "cancelled",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    /// How a finished trial's run ended: its end step's outcome, or `failure` for a run that broke before
    /// one. Kept apart from the status, so that a grader happy with an early step's artifact cannot hide
    /// that the workflow failed after it.
    pub enum EvalTrialOutcome {
        Success = "success",
        Failure = "failure",
        Cancelled = "cancelled",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cost {
    pub currency: String,
    pub amount: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalUsage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turns: Option<i64>,
    /// What the agents said they spent: estimates, by currency. Empty when none reported.
    pub costs: Vec<Cost>,
    /// Every session that took a turn reported a cost, so `costs` is all of it.
    pub cost_complete: bool,
}

impl EvalUsage {
    /// The fields without a default. The others have theirs.
    pub fn new(cost_complete: bool) -> Self {
        Self {
            turns: None,
            costs: Vec::new(),
            cost_complete,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalGrade {
    pub grader_id: String,
    /// `ungraded`: the grader could not tell. It is never read as a pass.
    pub verdict: EvalGradeVerdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    /// Why, in one line a person reads. Holds no protected value.
    pub reason: String,
    /// For a `judge`: who answered, by which rubric, and what the asking cost. Not part of the trial's own cost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judge: Option<EvalGradeJudge>,
}

impl EvalGrade {
    /// The fields without a default. The others have theirs.
    pub fn new(grader_id: String, verdict: EvalGradeVerdict, reason: String) -> Self {
        Self {
            grader_id,
            verdict,
            score: None,
            reason,
            judge: None,
        }
    }
}

/// What an experiment ran against, recorded before its first trial, so later edits change nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalPins {
    pub suite_revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_generation: Option<String>,
    /// By variant id: exactly which definition its trials run.
    pub workflows: IndexMap<String, EvalPinsWorkflows>,
    /// The commit trials without a `gitRef` start from, and by case id for those with one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commits: Option<EvalPinsCommits>,
}

impl EvalPins {
    /// The fields without a default. The others have theirs.
    pub fn new(suite_revision: String, workflows: IndexMap<String, EvalPinsWorkflows>) -> Self {
        Self {
            suite_revision,
            config_generation: None,
            workflows,
            commits: None,
        }
    }
}

/// One line of an experiment's journal, `\<store>/evals/\<experimentId>.jsonl` (#2466).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum EvalEvent {
    ExperimentCreated(EvalEventExperimentCreated),
    TrialStarted(EvalEventTrialStarted),
    TrialFinished(EvalEventTrialFinished),
    TrialGraded(EvalEventTrialGraded),
    ExperimentCancelling(EvalEventExperimentCancelling),
    ExperimentEnded(EvalEventExperimentEnded),
}

impl<'de> Deserialize<'de> for EvalEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("type").and_then(Value::as_str) {
            Some("experiment.created") => types::read(value).map(Self::ExperimentCreated),
            Some("trial.started") => types::read(value).map(Self::TrialStarted),
            Some("trial.finished") => types::read(value).map(Self::TrialFinished),
            Some("trial.graded") => types::read(value).map(Self::TrialGraded),
            Some("experiment.cancelling") => types::read(value).map(Self::ExperimentCancelling),
            Some("experiment.ended") => types::read(value).map(Self::ExperimentEnded),
            _ => Err(types::unknown_tag("EvalEvent", "type", &value)),
        }
    }
}

impl EvalEvent {
    pub fn r#type(&self) -> &'static str {
        match self {
            Self::ExperimentCreated(_) => "experiment.created",
            Self::TrialStarted(_) => "trial.started",
            Self::TrialFinished(_) => "trial.finished",
            Self::TrialGraded(_) => "trial.graded",
            Self::ExperimentCancelling(_) => "experiment.cancelling",
            Self::ExperimentEnded(_) => "experiment.ended",
        }
    }

    pub fn experiment_id(&self) -> &str {
        match self {
            Self::ExperimentCreated(inner) => &inner.experiment_id,
            Self::TrialStarted(inner) => &inner.experiment_id,
            Self::TrialFinished(inner) => &inner.experiment_id,
            Self::TrialGraded(inner) => &inner.experiment_id,
            Self::ExperimentCancelling(inner) => &inner.experiment_id,
            Self::ExperimentEnded(inner) => &inner.experiment_id,
        }
    }

    pub fn seq(&self) -> i64 {
        match self {
            Self::ExperimentCreated(inner) => inner.seq,
            Self::TrialStarted(inner) => inner.seq,
            Self::TrialFinished(inner) => inner.seq,
            Self::TrialGraded(inner) => inner.seq,
            Self::ExperimentCancelling(inner) => inner.seq,
            Self::ExperimentEnded(inner) => inner.seq,
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::ExperimentCreated(inner) => &inner.at,
            Self::TrialStarted(inner) => &inner.at,
            Self::TrialFinished(inner) => &inner.at,
            Self::TrialGraded(inner) => &inner.at,
            Self::ExperimentCancelling(inner) => &inner.at,
            Self::ExperimentEnded(inner) => &inner.at,
        }
    }
}

impl From<EvalEventExperimentCreated> for EvalEvent {
    fn from(value: EvalEventExperimentCreated) -> Self {
        Self::ExperimentCreated(value)
    }
}

impl From<EvalEventTrialStarted> for EvalEvent {
    fn from(value: EvalEventTrialStarted) -> Self {
        Self::TrialStarted(value)
    }
}

impl From<EvalEventTrialFinished> for EvalEvent {
    fn from(value: EvalEventTrialFinished) -> Self {
        Self::TrialFinished(value)
    }
}

impl From<EvalEventTrialGraded> for EvalEvent {
    fn from(value: EvalEventTrialGraded) -> Self {
        Self::TrialGraded(value)
    }
}

impl From<EvalEventExperimentCancelling> for EvalEvent {
    fn from(value: EvalEventExperimentCancelling) -> Self {
        Self::ExperimentCancelling(value)
    }
}

impl From<EvalEventExperimentEnded> for EvalEvent {
    fn from(value: EvalEventExperimentEnded) -> Self {
        Self::ExperimentEnded(value)
    }
}

/// An id a suite's author chooses. It has no `.`, so `\<case>.\<variant>.\<repeat>` names one trial
/// and only one.
pub type EvalId = String;

/// `exp_` and a ULID, as `newId("exp")` mints it. Also the journal's file name, so it has one spelling.
pub type ExperimentId = String;

orrery_schema::string_enum! {
    pub enum OutcomeGraderExpect {
        Success = "success",
        Failure = "failure",
        Cancelled = "cancelled",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalTargetWorkflow {
    pub workflow: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl EvalTargetWorkflow {
    /// The fields without a default. The others have theirs.
    pub fn new(workflow: String) -> Self {
        Self {
            workflow,
            version: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalTargetTemplate {
    pub template: String,
    pub agent: AgentSelector,
}

/// Another workflow, or another version of the target, in place of the target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalVariantWorkflow {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl EvalVariantWorkflow {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self { id, version: None }
    }
}

/// Gate or human-decision node id to the id of the option to choose. An answer is given to every such
/// question of that id a trial meets, so it has to be an option of each. It answers the workflow's own
/// questions and nothing else: never a tool permission, an agent's question, a sign-in, or any other
/// ask that needs a person's authority. Those stop the trial as `needs-person`.
pub type EvalAnswers = IndexMap<String, String>;

orrery_schema::string_enum! {
    /// `isolated`: each trial has its own checkout, or the experiment is refused. `shared`: trials run
    /// in the workspace itself, one at a time, and may see what an earlier one left there.
    pub enum EvalSuiteWorkspace {
        Isolated = "isolated",
        Shared = "shared",
    }
}

pub type EvalTrialId = String;

orrery_schema::string_enum! {
    /// `ungraded`: the grader could not tell. It is never read as a pass.
    pub enum EvalGradeVerdict {
        Pass = "pass",
        Fail = "fail",
        Ungraded = "ungraded",
    }
}

/// For a `judge`: who answered, by which rubric, and what the asking cost. Not part of the trial's own cost.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalGradeJudge {
    pub agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub rubric_revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<EvalUsage>,
}

impl EvalGradeJudge {
    /// The fields without a default. The others have theirs.
    pub fn new(agent_id: String, rubric_revision: String) -> Self {
        Self {
            agent_id,
            model: None,
            rubric_revision,
            usage: None,
        }
    }
}

/// By variant id: exactly which definition its trials run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalPinsWorkflows {
    pub id: String,
    pub version: String,
    pub revision: String,
}

/// The commit trials without a `gitRef` start from, and by case id for those with one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalPinsCommits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub cases: IndexMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalEventExperimentCreated {
    pub experiment_id: String,
    pub seq: i64,
    pub at: String,
    pub actor: Option<MutationActor>,
    pub suite: EvalSuite,
    pub pins: EvalPins,
    pub trials: Vec<EvalTrialPlan>,
}

impl Serialize for EvalEventExperimentCreated {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("experimentId", &self.experiment_id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "experiment.created")?;
        if let Some(value) = &self.actor {
            map.serialize_entry("actor", value)?;
        }
        map.serialize_entry("suite", &self.suite)?;
        map.serialize_entry("pins", &self.pins)?;
        map.serialize_entry("trials", &self.trials)?;
        map.end()
    }
}

impl EvalEventExperimentCreated {
    pub const V: i64 = 1;
    pub const TYPE: &'static str = "experiment.created";
}

impl EvalEventExperimentCreated {
    /// The fields without a default. The others have theirs.
    pub fn new(
        experiment_id: String,
        seq: i64,
        at: String,
        suite: EvalSuite,
        pins: EvalPins,
        trials: Vec<EvalTrialPlan>,
    ) -> Self {
        Self {
            experiment_id,
            seq,
            at,
            actor: None,
            suite,
            pins,
            trials,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalEventTrialStarted {
    pub experiment_id: String,
    pub seq: i64,
    pub at: String,
    pub trial_id: String,
    pub attempt: i64,
    pub run_id: String,
}

impl Serialize for EvalEventTrialStarted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("experimentId", &self.experiment_id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "trial.started")?;
        map.serialize_entry("trialId", &self.trial_id)?;
        map.serialize_entry("attempt", &self.attempt)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.end()
    }
}

impl EvalEventTrialStarted {
    pub const V: i64 = 1;
    pub const TYPE: &'static str = "trial.started";
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalEventTrialFinished {
    pub experiment_id: String,
    pub seq: i64,
    pub at: String,
    pub trial_id: String,
    pub attempt: i64,
    pub status: EvalTrialStatus,
    /// With status `finished`, always; with any other, never.
    pub outcome: Option<EvalTrialOutcome>,
    pub duration_ms: Option<i64>,
    pub usage: Option<EvalUsage>,
    /// Why, for any status but `finished`. Holds no protected value.
    pub reason: Option<String>,
}

impl Serialize for EvalEventTrialFinished {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("experimentId", &self.experiment_id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "trial.finished")?;
        map.serialize_entry("trialId", &self.trial_id)?;
        map.serialize_entry("attempt", &self.attempt)?;
        map.serialize_entry("status", &self.status)?;
        if let Some(value) = &self.outcome {
            map.serialize_entry("outcome", value)?;
        }
        if let Some(value) = &self.duration_ms {
            map.serialize_entry("durationMs", value)?;
        }
        if let Some(value) = &self.usage {
            map.serialize_entry("usage", value)?;
        }
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        map.end()
    }
}

impl EvalEventTrialFinished {
    pub const V: i64 = 1;
    pub const TYPE: &'static str = "trial.finished";
}

impl EvalEventTrialFinished {
    /// The fields without a default. The others have theirs.
    pub fn new(
        experiment_id: String,
        seq: i64,
        at: String,
        trial_id: String,
        attempt: i64,
        status: EvalTrialStatus,
    ) -> Self {
        Self {
            experiment_id,
            seq,
            at,
            trial_id,
            attempt,
            status,
            outcome: None,
            duration_ms: None,
            usage: None,
            reason: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalEventTrialGraded {
    pub experiment_id: String,
    pub seq: i64,
    pub at: String,
    pub trial_id: String,
    pub attempt: i64,
    pub round: i64,
    pub grades: Vec<EvalGrade>,
}

impl Serialize for EvalEventTrialGraded {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("experimentId", &self.experiment_id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "trial.graded")?;
        map.serialize_entry("trialId", &self.trial_id)?;
        map.serialize_entry("attempt", &self.attempt)?;
        map.serialize_entry("round", &self.round)?;
        map.serialize_entry("grades", &self.grades)?;
        map.end()
    }
}

impl EvalEventTrialGraded {
    pub const V: i64 = 1;
    pub const TYPE: &'static str = "trial.graded";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalEventExperimentCancelling {
    pub experiment_id: String,
    pub seq: i64,
    pub at: String,
    pub actor: MutationActor,
}

impl Serialize for EvalEventExperimentCancelling {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("experimentId", &self.experiment_id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "experiment.cancelling")?;
        map.serialize_entry("actor", &self.actor)?;
        map.end()
    }
}

impl EvalEventExperimentCancelling {
    pub const V: i64 = 1;
    pub const TYPE: &'static str = "experiment.cancelling";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalEventExperimentEnded {
    pub experiment_id: String,
    pub seq: i64,
    pub at: String,
    pub outcome: EvalEventExperimentEndedOutcome,
    pub actor: Option<MutationActor>,
    pub reason: Option<String>,
}

impl Serialize for EvalEventExperimentEnded {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("experimentId", &self.experiment_id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", "experiment.ended")?;
        map.serialize_entry("outcome", &self.outcome)?;
        if let Some(value) = &self.actor {
            map.serialize_entry("actor", value)?;
        }
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        map.end()
    }
}

impl EvalEventExperimentEnded {
    pub const V: i64 = 1;
    pub const TYPE: &'static str = "experiment.ended";
}

impl EvalEventExperimentEnded {
    /// The fields without a default. The others have theirs.
    pub fn new(experiment_id: String, seq: i64, at: String, outcome: EvalEventExperimentEndedOutcome) -> Self {
        Self {
            experiment_id,
            seq,
            at,
            outcome,
            actor: None,
            reason: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum EvalEventExperimentEndedOutcome {
        Completed = "completed",
        Cancelled = "cancelled",
        CostLimit = "cost-limit",
        Failed = "failed",
    }
}

/// `EvalIdSchema`
pub static EVAL_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1540);
/// `ExperimentIdSchema`
pub static EXPERIMENT_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1541);
/// `Digest`
pub static DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 1542);
/// `Timestamp`
pub static TIMESTAMP_SCHEMA: Schema = Schema::at(&super::GRAPH, 1543);
/// `ArtifactName`
pub static ARTIFACT_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 1544);
/// `Scalar`
pub static SCALAR_SCHEMA: Schema = Schema::at(&super::GRAPH, 1545);
/// `OutcomeGraderSchema`
pub static OUTCOME_GRADER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1549);
/// `FieldGraderSchema`
pub static FIELD_GRADER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1555);
/// `TextList`
pub static TEXT_LIST_SCHEMA: Schema = Schema::at(&super::GRAPH, 1557);
/// `TextGraderSchema`
pub static TEXT_GRADER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1562);
/// `ExpressionGraderSchema`
pub static EXPRESSION_GRADER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1565);
/// `UsageGraderSchema`
pub static USAGE_GRADER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1567);
/// `JudgeGraderSchema`
pub static JUDGE_GRADER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1573);
/// `EvalGraderSchema`
pub static EVAL_GRADER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1574);
/// `EvalTargetSchema`
pub static EVAL_TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1577);
/// `EvalVariantSchema`
pub static EVAL_VARIANT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1580);
/// `EvalAnswersSchema`
pub static EVAL_ANSWERS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1581);
/// `EvalCaseSchema`
pub static EVAL_CASE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1591);
/// `EvalSuiteLimitsSchema`
pub static EVAL_SUITE_LIMITS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1596);
/// `EvalSuiteSchema`
pub static EVAL_SUITE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1607);
/// `EvalTrialIdSchema`
pub static EVAL_TRIAL_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1608);
/// `EvalTrialPlanSchema`
pub static EVAL_TRIAL_PLAN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1609);
/// `EvalTrialStatusSchema`
pub static EVAL_TRIAL_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1610);
/// `EvalTrialOutcomeSchema`
pub static EVAL_TRIAL_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 1611);
/// `Cost`
pub static COST_SCHEMA: Schema = Schema::at(&super::GRAPH, 1613);
/// `EvalUsageSchema`
pub static EVAL_USAGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1616);
/// `EvalGradeSchema`
pub static EVAL_GRADE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1622);
/// `EvalPinsSchema`
pub static EVAL_PINS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1629);
/// `Attempt`
pub static ATTEMPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1630);
/// `EvalEventSchema`
pub static EVAL_EVENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1648);
orrery_schema::parsed!(OutcomeGrader, OUTCOME_GRADER_SCHEMA);
orrery_schema::parsed!(FieldGrader, FIELD_GRADER_SCHEMA);
orrery_schema::parsed!(TextList, TEXT_LIST_SCHEMA);
orrery_schema::parsed!(TextGrader, TEXT_GRADER_SCHEMA);
orrery_schema::parsed!(ExpressionGrader, EXPRESSION_GRADER_SCHEMA);
orrery_schema::parsed!(UsageGrader, USAGE_GRADER_SCHEMA);
orrery_schema::parsed!(JudgeGrader, JUDGE_GRADER_SCHEMA);
orrery_schema::parsed!(EvalGrader, EVAL_GRADER_SCHEMA);
orrery_schema::parsed!(EvalTarget, EVAL_TARGET_SCHEMA);
orrery_schema::parsed!(EvalVariant, EVAL_VARIANT_SCHEMA);
orrery_schema::parsed!(EvalCase, EVAL_CASE_SCHEMA);
orrery_schema::parsed!(EvalSuiteLimits, EVAL_SUITE_LIMITS_SCHEMA);
orrery_schema::parsed!(EvalSuite, EVAL_SUITE_SCHEMA);
orrery_schema::parsed!(EvalTrialPlan, EVAL_TRIAL_PLAN_SCHEMA);
orrery_schema::parsed!(Cost, COST_SCHEMA);
orrery_schema::parsed!(EvalUsage, EVAL_USAGE_SCHEMA);
orrery_schema::parsed!(EvalGrade, EVAL_GRADE_SCHEMA);
orrery_schema::parsed!(EvalPins, EVAL_PINS_SCHEMA);
orrery_schema::parsed!(EvalEvent, EVAL_EVENT_SCHEMA);
