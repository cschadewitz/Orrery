//! The `custom:jev-eval` node: judge explicitly selected artifacts with TypeSafe's System One
//! primitives and record what came back as a durable `evaluation` artifact.
//!
//! The shape is deliberately narrow. The node names its inputs; the executor builds a bounded state
//! from them (failing, never truncating, when it is too big), sends the node's versioned questions to
//! a pinned model, validates every field of the response, and records the answers with the
//! provenance of what was judged (artifact ids, hashes and versions, the resolved model, token
//! usage) and never a credential. What to *do* with an answer is Orrery's: thresholds, arithmetic and
//! routing stay in `decision` nodes and expressions, which read the result as
//! `steps.<node>.result.data.answers.<id>`.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{
    AbortSignal, ErrorCode, ErrorDescription, Json, JsonObject, OrreryError, Result, describe_error, json,
};
use orrery_core::util::frontmatter::serialize_front_matter;
use orrery_core::workflow::validate::{NodeIssue, NodeValidation};
use orrery_js::json::{stringify, to_value};
use orrery_js::{number, string};
use orrery_model::generated::model_workflow::NodeDef;
use orrery_model::{ArtifactRef, ArtifactSpec};
use orrery_run::step::{NodeExecutor, RecordArtifact, ResolvedArtifact, StepContext, StepEffect, StepOutcome};
use orrery_schema::Parse as _;
use serde::Serialize;

use super::{
    JevAnswer, JevEvalNode, JevEvalNodeOnError, JevEvalNodeRubricVersion, JevHttpProvider, JevProvider,
    JevProviderError, JevQuestion, JevRequest, JevUsage, validate_jev_response,
};
use crate::address_feedback::completed;

#[derive(Clone, Default)]
pub struct JevEvalOptions {
    /// Replace the HTTP provider: a scripted one in tests, or another transport.
    pub provider: Option<Rc<dyn JevProvider>>,
    /// Default pinned model when a node names none.
    pub model: Option<String>,
    /// For the HTTP provider; default `TYPESAFE_API_KEY` / `TYPESAFE_BASE_URL` / `ORRERY_JEV_MODEL` from `env`.
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    /// `None`: this process's environment.
    pub env: Option<HashMap<String, String>>,
}

/// Aliases move underneath a calibrated threshold; a run must say exactly which version judged it.
const MODEL_ALIASES: [&str; 2] = ["jev-latest", "jev-preview"];

fn alias_problem(model: &str) -> Option<String> {
    MODEL_ALIASES
        .contains(&model)
        .then(|| format!("model '{model}' is an alias; pin a version such as jev-1.13.0"))
}

/// What the artifact records about each input it judged: enough to find and re-hash it, not its content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct JevInputProvenance {
    alias: String,
    artifact_id: String,
    name: String,
    kind: String,
    version: i64,
    content_hash: String,
    size: i64,
}

/// What was judged, and how big it was.
#[derive(Default)]
struct Judged {
    inputs: Vec<JevInputProvenance>,
    missing_inputs: Vec<String>,
    state_chars: usize,
}

enum Evaluated {
    Answers {
        resolved: Option<String>,
        answers: IndexMap<String, JevAnswer>,
        usage: Option<JevUsage>,
    },
    Nothing(ErrorDescription),
}

/// One evaluation, as its artifact and its step's result record it.
struct JevEvaluation<'a> {
    node: &'a JevEvalNode,
    requested: String,
    judged: Judged,
    evaluated: Evaluated,
    evaluated_at: String,
}

impl JevEvaluation<'_> {
    fn status(&self) -> &'static str {
        match self.evaluated {
            Evaluated::Answers { .. } => "ok",
            Evaluated::Nothing(_) => "failed",
        }
    }

    /// The model that answered, or else the one that was asked.
    fn model(&self) -> &str {
        match &self.evaluated {
            Evaluated::Answers {
                resolved: Some(resolved),
                ..
            } => resolved,
            _ => &self.requested,
        }
    }

    fn rubric_version(&self) -> String {
        match &self.node.rubric.version {
            JevEvalNodeRubricVersion::String(version) => version.clone(),
            JevEvalNodeRubricVersion::Number(version) => version.to_string(),
        }
    }

    /// `JevEvaluationData`. The order of the fields is the artifact's front matter.
    fn data(&self) -> JsonObject {
        let mut data = JsonObject::new();
        let mut set = |name: &str, value: Json| data.insert(name.to_owned(), value);
        set("status", self.status().into());
        set("rubric", to_value(&self.node.rubric));
        if let Evaluated::Nothing(_) = self.evaluated {
            set("model", json!({ "requested": self.requested }));
        }
        set("questions", to_value(&self.node.questions));
        set("inputs", to_value(&self.judged.inputs));
        set("missingInputs", to_value(&self.judged.missing_inputs));
        set("stateChars", self.judged.state_chars.into());
        set("maxStateChars", self.node.max_state_chars.into());
        match &self.evaluated {
            Evaluated::Answers {
                resolved,
                answers,
                usage,
            } => {
                let mut model = json!({ "requested": self.requested });
                if let Some(resolved) = resolved {
                    model["resolved"] = resolved.as_str().into();
                }
                set("model", model);
                set("answers", to_value(answers));
                if let Some(usage) = usage {
                    set("usage", to_value(usage));
                }
                set("evaluatedAt", self.evaluated_at.as_str().into());
            }
            Evaluated::Nothing(error) => {
                set("evaluatedAt", self.evaluated_at.as_str().into());
                set("error", to_value(error));
            }
        }
        data
    }

    fn body(&self) -> String {
        let mut lines = vec![
            format!("# JEV evaluation: {} v{}", self.node.rubric.id, self.rubric_version()),
            String::new(),
        ];
        let mut say = |line: &str| lines.push(line.to_owned());
        match &self.evaluated {
            Evaluated::Nothing(error) => {
                say(&format!(
                    "**No answers were recorded.** The evaluation failed with `{}`: {}",
                    error.code, error.message
                ));
                say("");
                say(
                    "Nothing downstream may read this as an approval; it is a record that the question went unanswered.",
                );
                say("");
            }
            Evaluated::Answers { answers, usage, .. } => {
                let tokens = usage.map_or(".".to_owned(), |usage| {
                    format!(
                        "; {} input / {} output tokens.",
                        number::to_string(usage.input_tokens),
                        number::to_string(usage.output_tokens)
                    )
                });
                say(&format!(
                    "Model `{}`; {} question(s) over {} artifact(s){tokens}",
                    self.model(),
                    self.node.questions.len(),
                    self.judged.inputs.len()
                ));
                say("");
                say("| question | type | answer | confidence |");
                say("| --- | --- | --- | --- |");
                for (id, answer) in answers {
                    say(&answer_row(id, answer));
                }
                say("");
                say(
                    "A noul is the probability the proposition holds. A choice or score confidence is a statistic of the",
                );
                say(
                    "returned distribution (1 = all mass on one outcome), not an accuracy guarantee; thresholds are the",
                );
                say("workflow's, in its decision nodes.");
                say("");
            }
        }
        say("## Inputs");
        say("");
        for input in &self.judged.inputs {
            say(&format!(
                "- `{}`: {} v{} ({}, {}, sha256 {}…)",
                input.alias,
                input.name,
                input.version,
                input.kind,
                input.artifact_id,
                string::slice(&input.content_hash, 0, Some(12))
            ));
        }
        for missing in &self.judged.missing_inputs {
            say(&format!("- `{missing}`: not present (optional)"));
        }
        say("");
        lines.join("\n")
    }

    fn log_fields(&self) -> Json {
        let mut fields = json!({
            "status": self.status(),
            "rubric": format!("{}@{}", self.node.rubric.id, self.rubric_version()),
            "model": self.model(),
            "questions": self.node.questions.len(),
            "inputs": self.judged.inputs.len(),
        });
        match &self.evaluated {
            Evaluated::Answers { usage: Some(usage), .. } => {
                fields["inputTokens"] = to_value(&usage.input_tokens);
            }
            Evaluated::Answers { usage: None, .. } => {}
            Evaluated::Nothing(error) => fields["error"] = error.code.as_str().into(),
        }
        fields
    }
}

fn answer_row(id: &str, answer: &JevAnswer) -> String {
    let fixed = number::to_fixed;
    match answer {
        JevAnswer::Noul { noul } => format!("| {id} | noul | {} | — |", fixed(*noul, 3)),
        JevAnswer::Choice { choice, confidence, .. } => {
            format!("| {id} | choice | `{choice}` | {} |", fixed(*confidence, 3))
        }
        JevAnswer::Score {
            score,
            confidence,
            levels,
            normalized,
            ..
        } => format!(
            "| {id} | score | {} of {} (normalized {}) | {} |",
            fixed(*score, 2),
            levels - 1,
            fixed(*normalized, 3),
            fixed(*confidence, 3)
        ),
    }
}

struct Failure {
    error: Box<ErrorDescription>,
    retryable: bool,
    /// The request reached the provider, or may have: the attempt's outcome is not known to be nothing.
    sent: bool,
}

impl Failure {
    /// Nothing was sent yet, and asking again would not help.
    fn before(code: impl Into<ErrorCode>, message: impl Into<String>) -> Self {
        Failure {
            error: Box::new(ErrorDescription {
                code: code.into(),
                message: message.into(),
                details: None,
            }),
            retryable: false,
            sent: false,
        }
    }

    fn after(code: impl Into<ErrorCode>, message: impl Into<String>, retryable: bool) -> Self {
        Failure {
            retryable,
            sent: true,
            ..Failure::before(code, message)
        }
    }

    fn details(mut self, details: Json) -> Self {
        if let Json::Object(details) = details {
            self.error.details = Some(details);
        }
        self
    }
}

/// How an evaluation stops: with a failure that the node may have recorded, or with an error that is the
/// step's own (the run was cancelled, a template does not render).
enum Stopped {
    Failed(Failure),
    Thrown(OrreryError),
}

impl From<Failure> for Stopped {
    fn from(failure: Failure) -> Self {
        Stopped::Failed(failure)
    }
}

impl From<OrreryError> for Stopped {
    fn from(error: OrreryError) -> Self {
        Stopped::Thrown(error)
    }
}

fn input_alias(wanted: &ArtifactRef, resolved: Option<&ResolvedArtifact>, index: usize) -> String {
    let names = [
        wanted.r#as.as_ref(),
        resolved.map(|resolved| &resolved.artifact.name),
        wanted.name.as_ref(),
        wanted.kind.as_ref(),
        wanted.from_node.as_ref(),
    ];
    let name = names.into_iter().flatten().next();
    name.cloned().unwrap_or_else(|| format!("input{index}"))
}

/// `custom:jev-eval`. The options pin the provider and default model; the node supplies the rest.
pub struct JevEvalExecutor {
    options: JevEvalOptions,
}

impl JevEvalExecutor {
    pub fn new(options: JevEvalOptions) -> Self {
        JevEvalExecutor { options }
    }

    fn env(&self, name: &str) -> Option<String> {
        match &self.options.env {
            Some(env) => env.get(name).cloned(),
            None => std::env::var(name).ok(),
        }
    }

    fn provider(&self) -> std::result::Result<Rc<dyn JevProvider>, Failure> {
        if let Some(provider) = &self.options.provider {
            return Ok(provider.clone());
        }
        let key = self.options.api_key.clone().or_else(|| self.env("TYPESAFE_API_KEY"));
        let Some(key) = key.filter(|key| !key.is_empty()) else {
            return Err(Failure::before(
                "JEV_NOT_CONFIGURED",
                "no TypeSafe API key: set TYPESAFE_API_KEY or pass apiKey to the plugin",
            ));
        };
        let base_url = self.options.base_url.clone().or_else(|| self.env("TYPESAFE_BASE_URL"));
        let base_url = base_url.filter(|url| !url.is_empty());
        Ok(Rc::new(JevHttpProvider::new(key, base_url.as_deref())))
    }

    fn model(&self, node: &JevEvalNode) -> std::result::Result<String, Failure> {
        let model = node.model.clone().or_else(|| self.options.model.clone());
        let model = model.or_else(|| self.env("ORRERY_JEV_MODEL"));
        let Some(model) = model.filter(|model| !model.is_empty()) else {
            return Err(Failure::before(
                "JEV_NOT_CONFIGURED",
                "no model: set `model:` on the node, the plugin's `model`, or ORRERY_JEV_MODEL",
            ));
        };
        match alias_problem(&model) {
            Some(problem) => Err(Failure::before(ErrorCode::WorkflowInvalid, problem)),
            None => Ok(model),
        }
    }

    async fn evaluate<'a>(
        &self,
        ctx: &dyn StepContext,
        node: &'a JevEvalNode,
        model: &str,
    ) -> std::result::Result<JevEvaluation<'a>, Stopped> {
        let provider = self.provider()?;
        let resolved = ctx.resolve_inputs(&node.inputs).await.map_err(|error| {
            let error = describe_error(&error);
            Failure {
                error: Box::new(error),
                retryable: false,
                sent: false,
            }
        })?;
        let mut judged = Judged::default();
        let mut artifacts = JsonObject::new();
        for (index, wanted) in node.inputs.iter().enumerate() {
            let resolved = resolved.get(index).and_then(Option::as_ref);
            let alias = input_alias(wanted, resolved, index);
            let Some(ResolvedArtifact { artifact, content }) = resolved else {
                judged.missing_inputs.push(alias);
                continue;
            };
            artifacts.insert(alias.clone(), content.as_str().into());
            judged.inputs.push(JevInputProvenance {
                alias,
                artifact_id: artifact.id.clone(),
                name: artifact.name.clone(),
                kind: artifact.kind.clone(),
                version: artifact.version,
                content_hash: artifact.content_hash.clone(),
                size: artifact.size,
            });
        }
        let mut state = json!({ "artifacts": artifacts });
        if !node.context.is_empty() {
            let mut context = JsonObject::new();
            for (key, template) in &node.context {
                context.insert(key.clone(), ctx.render(template, None).await?.into());
            }
            state["context"] = Json::Object(context);
        }

        judged.state_chars = string::len(&stringify(&state));
        if judged.state_chars as i64 > node.max_state_chars {
            let sizes = judged
                .inputs
                .iter()
                .map(|input| format!("{}={}B", input.alias, input.size));
            let details = json!({
                "stateChars": judged.state_chars,
                "maxStateChars": node.max_state_chars,
                "inputs": sizes.collect::<Vec<_>>(),
            });
            let message = format!(
                "state is {} characters, over the node's maxStateChars of {}; select fewer or smaller inputs",
                judged.state_chars, node.max_state_chars
            );
            return Err(Failure::before("JEV_STATE_TOO_LARGE", message).details(details).into());
        }

        let request = JevRequest {
            state,
            model: model.to_owned(),
            questions: node.questions.clone(),
        };
        let raw = ask(ctx.signal(), &*provider, &request, node.timeout_ms).await?;
        let evaluated = accept(&raw, model, &node.questions, &*provider)?;
        Ok(JevEvaluation {
            node,
            requested: model.to_owned(),
            judged,
            evaluated,
            evaluated_at: ctx.clock().iso_now(),
        })
    }

    /// The node's fields, or what is wrong with them. One parse for both moments it matters:
    /// `validate` at load time (#308), where `orrery validate` and bootstrap refuse the workflow, and
    /// `execute`, where a node that got past neither still fails before the provider is called. A
    /// pinned alias is a node-level mistake too, so it is reported here rather than left for `model` to
    /// find at run time.
    fn parse_node(node: &NodeDef) -> std::result::Result<JevEvalNode, Vec<NodeIssue>> {
        let node = JevEvalNode::parse(&to_value(node)).map_err(|error| {
            let issues = error.issues.iter().map(|issue| {
                let path: Vec<String> = issue.path.iter().map(ToString::to_string).collect();
                NodeIssue {
                    path: Some(path.join(".")),
                    message: issue.message.to_string(),
                }
            });
            issues.collect::<Vec<_>>()
        })?;
        match node.model.as_deref().and_then(alias_problem) {
            Some(message) => Err(vec![NodeIssue {
                path: Some("model".to_owned()),
                message,
            }]),
            None => Ok(node),
        }
    }
}

/// `AbortSignal.timeout(ms)`, with Node's refusal of a number it does not take.
fn timeout_signal(ms: i64) -> Result<AbortSignal> {
    match u32::try_from(ms) {
        Ok(ms) => Ok(AbortSignal::timeout(Duration::from_millis(ms.into()))),
        Err(_) => Err(OrreryError::plain(format!(
            r#"The value of "delay" is out of range. It must be >= 0 && <= 4294967295. Received {}"#,
            separated(ms)
        ))),
    }
}

/// A number as Node writes it in such a refusal: with `_` between thousands once it is above 2^32.
fn separated(number: i64) -> String {
    let digits = number.to_string();
    if number.unsigned_abs() <= 1 << 32 {
        return digits;
    }
    let mut text = String::new();
    for (at, digit) in digits.char_indices() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            text.push('_');
        }
        text.push(digit);
    }
    text
}

/// Sends the request. A failure here is after it was sent, or may have been.
async fn ask(
    run: &AbortSignal,
    provider: &dyn JevProvider,
    request: &JevRequest,
    timeout_ms: i64,
) -> std::result::Result<Json, Stopped> {
    let timeout = timeout_signal(timeout_ms)?;
    let signal = AbortSignal::any([run, &timeout]);
    let error = match provider.evaluate(request, &signal).await {
        Ok(raw) => return Ok(raw),
        Err(error) => error,
    };
    if run.aborted() {
        return Err(error.into());
    }
    if timeout.aborted() {
        let message = format!("JEV did not answer within {timeout_ms}ms");
        return Err(Failure::after(ErrorCode::StepTimeout, message, true).into());
    }
    if let Some(error) = error.downcast_ref::<JevProviderError>() {
        let failure = Failure::after("JEV_PROVIDER", error.message.clone(), error.retryable);
        return Err(match error.status {
            Some(status) => failure.details(json!({ "status": status })).into(),
            None => failure.into(),
        });
    }
    let mut error = describe_error(&error);
    if error.code == ErrorCode::Internal {
        error.code = "JEV_PROVIDER".into();
    }
    Err(Failure {
        error: Box::new(error),
        retryable: true,
        sent: true,
    }
    .into())
}

/// The answers of a response that is what was asked for. From here the request was answered: every
/// failure is after it was sent.
fn accept(
    raw: &Json,
    model: &str,
    questions: &IndexMap<String, JevQuestion>,
    provider: &dyn JevProvider,
) -> std::result::Result<Evaluated, Failure> {
    let response = validate_jev_response(questions, raw, &|text| provider.without_key(text)).map_err(|problems| {
        let message = format!("JEV response rejected: {}", problems.join("; "));
        Failure::after("JEV_RESPONSE_INVALID", message, false).details(json!({ "problems": problems }))
    })?;
    if let Some(resolved) = response.model.as_deref().filter(|resolved| *resolved != model) {
        let resolved = provider.without_key(resolved);
        let message = format!("asked for model '{model}' but '{resolved}' answered");
        let details = json!({ "requested": model, "resolved": resolved });
        return Err(Failure::after("JEV_MODEL_MISMATCH", message, false).details(details));
    }
    Ok(Evaluated::Answers {
        resolved: response.model,
        answers: response.answers,
        usage: response.usage,
    })
}

async fn record(ctx: &dyn StepContext, evaluation: &JevEvaluation<'_>) -> Result<StepOutcome> {
    let produces = &evaluation.node.produces;
    let name = produces.name.as_deref().unwrap_or(ctx.node_id());
    let data = evaluation.data();
    let content = serialize_front_matter(&data, &evaluation.body());
    let spec = ArtifactSpec {
        name: Some(name.to_owned()),
        ..ArtifactSpec::new(
            produces.kind.clone(),
            format!(".orrery/runs/{}/{name}.md", ctx.run().id),
        )
    };
    let parents = evaluation.judged.inputs.iter().map(|input| input.artifact_id.clone());
    let extra = RecordArtifact {
        parents: Some(parents.collect()),
        ..RecordArtifact::default()
    };
    let artifact = ctx.record_artifact(&spec, &content, extra).await?;
    ctx.logger().info("jev evaluation recorded", evaluation.log_fields());
    let mut result = JsonObject::new();
    result.insert("artifactId".to_owned(), artifact.id.as_str().into());
    result.extend(data);
    Ok(completed(vec![artifact.id], Json::Object(result)))
}

#[async_trait(?Send)]
impl NodeExecutor for JevEvalExecutor {
    fn node_type(&self) -> &str {
        JevEvalNode::TYPE
    }

    fn validate(&self, node: &NodeDef) -> Option<NodeValidation> {
        Some(NodeValidation {
            errors: Self::parse_node(node).err().unwrap_or_default(),
            ..NodeValidation::default()
        })
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let ctx = &*ctx;
        let node = match Self::parse_node(ctx.node()) {
            Ok(node) => node,
            Err(issues) => return Ok(invalid_node(ctx.node_id(), &issues)),
        };
        let mut requested = String::new();
        let evaluated = match self.model(&node) {
            Ok(model) => {
                requested.clone_from(&model);
                self.evaluate(ctx, &node, &model).await
            }
            Err(failure) => Err(failure.into()),
        };
        let failure = match evaluated {
            Ok(evaluation) => return record(ctx, &evaluation).await,
            Err(Stopped::Thrown(error)) => return Err(error),
            Err(Stopped::Failed(failure)) => failure,
        };
        let Failure { error, retryable, sent } = failure;
        let error = *error;
        if node.on_error == JevEvalNodeOnError::Fail || error.code == ErrorCode::WorkflowInvalid {
            let outcome = StepOutcome::failed(error.code, error.message);
            let outcome = match error.details {
                Some(details) => outcome.with_details(Json::Object(details)),
                None => outcome,
            };
            let outcome = if retryable { outcome.retryable() } else { outcome };
            // Before the request is sent nothing outside Orrery happened. After it nothing is claimed: the
            // node may only permit asking again within its budget (#357).
            return Ok(match (sent, node.repeatable) {
                (false, _) => outcome.with_effect(StepEffect::None),
                (true, Some(true)) => outcome.with_effect(StepEffect::Repeatable),
                (true, _) => outcome,
            });
        }
        ctx.logger().warn(
            "jev evaluation failed; recording the failure as the node asked",
            json!({ "code": error.code, "message": error.message }),
        );
        let evaluation = JevEvaluation {
            node: &node,
            requested,
            judged: Judged::default(),
            evaluated: Evaluated::Nothing(error),
            evaluated_at: ctx.clock().iso_now(),
        };
        record(ctx, &evaluation).await
    }
}

fn invalid_node(node_id: &str, issues: &[NodeIssue]) -> StepOutcome {
    let said = issues.iter().map(|issue| {
        let path = issue.path.as_deref().filter(|path| !path.is_empty());
        format!("{}: {}", path.unwrap_or("node"), issue.message)
    });
    let message = format!("custom:jev-eval '{node_id}': {}", said.collect::<Vec<_>>().join("; "));
    let issues = issues
        .iter()
        .map(|issue| json!({ "path": issue.path, "message": issue.message }));
    StepOutcome::failed(ErrorCode::WorkflowInvalid, message)
        .with_details(json!({ "issues": issues.collect::<Vec<_>>() }))
}

#[cfg(test)]
mod tests;
