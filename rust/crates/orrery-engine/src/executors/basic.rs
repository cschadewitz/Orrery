//! Executors for start, end, set, decision and gate nodes, from
//! packages/engine/src/executors/basic.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_core::expr::{JsValue, coerce_workflow_string};
use orrery_js::json::Exotic;
use orrery_model::{
    ArtifactRef, ArtifactSpec, ArtifactValidation, CompletionPolicy, CompletionPolicyMode, DecisionNode,
    DecisionResolved, DecisionSource, DecisionSourceAgent, DecisionSourceArtifact, EndNode, GateNode, GateOption,
    NodeDef, RunOutcome, StepResult, StepStatus, VarsSet,
};
use orrery_plan::resolve_matrix_choice;
use orrery_run::human_input::{AskHumanInput, HumanInputKind, ask_human_input};
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};

use super::agent_step::{AgentTurnOutcome, AgentTurnSpec, run_agent_turn};
use super::artifact_field::artifact_field_get;
use super::seams::StepSeams;
use super::{node_vars, wrong_node};

pub struct StartExecutor;

#[async_trait(?Send)]
impl NodeExecutor for StartExecutor {
    fn node_type(&self) -> &'static str {
        "start"
    }

    async fn execute(&self, _ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        Ok(StepOutcome::completed(StepResult::default()))
    }
}

pub struct EndExecutor;

#[async_trait(?Send)]
impl NodeExecutor for EndExecutor {
    fn node_type(&self) -> &'static str {
        "end"
    }

    // Any step whose result carries an `outcome` ends the run, so a custom terminal node needs no
    // engine change.
    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        match &**ctx.node() {
            NodeDef::End(EndNode { outcome, message, .. }) => Ok(StepOutcome::completed(StepResult {
                outcome: RunOutcome::parse(outcome.as_str()),
                message: message.clone().filter(|message| !message.is_empty()),
                ..StepResult::default()
            })),
            node => Err(wrong_node(node, "end")),
        }
    }
}

/// Assign run vars; `=`-prefixed values are expressions (see `evaluate_vars`).
pub struct SetExecutor;

#[async_trait(?Send)]
impl NodeExecutor for SetExecutor {
    fn node_type(&self) -> &'static str {
        "set"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let node = ctx.node().clone();
        let NodeDef::Set(node) = &*node else {
            return Err(wrong_node(&node, "set"));
        };
        let evaluated = node_vars(&*ctx, &node.vars).await?;
        let undefined = |value: &Json| Exotic::of(value) == Some(Exotic::Undefined);
        let (unset, vars): (JsonObject, JsonObject) = evaluated.into_iter().partition(|(_, value)| undefined(value));
        let set = VarsSet {
            vars: vars.clone().into_iter().collect(),
        };
        ctx.emit(set.into()).await?;
        // An event has no `undefined` to say, and the run goes on without the values that such vars had.
        for name in unset.keys() {
            ctx.run().state.borrow_mut().run.vars.shift_remove(name);
        }
        Ok(StepOutcome::completed_data(vars))
    }
}

/// Ask a human, or reuse the answer already recorded for this node's previous
/// attempt. In pause mode the port fails with `HumanInputPending`: the run is parked
/// with the request pending, `orrery answer` appends `human.answered`, and the
/// resumed run re-schedules the node as a new attempt, which lands here and
/// picks that answer up instead of asking again.
pub async fn ask_human(ctx: &Rc<dyn StepContext>, question: &str, options: &[GateOption]) -> Result<Option<String>> {
    if let Some(recorded) = answer_from_previous_attempt(&**ctx) {
        return Ok(Some(recorded));
    }
    let revision = match &**ctx.node() {
        NodeDef::Gate(node) => node.revision.is_some(),
        NodeDef::Decision(node) => node.revision.is_some(),
        _ => false,
    };
    let declare = StepSeams::of(&**ctx).declare_revision.clone().filter(|_| revision);
    if revision && declare.is_none() {
        let message = "revision-enabled gates require the protected revision runtime";
        return Err(OrreryError::new(ErrorCode::NotSupported, message));
    }
    // The run's emit, unlike the step's, returns the published event a port can show.
    let run = ctx.run().clone();
    let mut ask = AskHumanInput::new(
        ctx.human_input().clone(),
        move |event| {
            let run = run.clone();
            Box::pin(async move { run.emit(event).await })
        },
        ctx.clock().clone(),
        (&ctx.run().id, ctx.step_id()),
        HumanInputKind::Decision,
        question,
    );
    ask.options = options.to_vec();
    if let Some(declare) = declare {
        ask.on_requested = Some(Box::new(move |query| declare(query)));
    }
    ask_human_input(ask).await
}

/// The ids of a decision's or a gate's options - the whole of what this file compares.
///
/// Since #247 an option is `{ id, label, consequence?, destructive? }` and a bare word in a
/// workflow reads as an option that is its own id and label. Everything mechanical is the
/// id: the choice a source produced, `defaultOption`, `autoOption`, the `when: choice ==
/// '<option>'` on an outgoing edge, and the recorded `human.answered.answer`. The label is
/// for a person to read and may be reworded without invalidating any of them.
pub(crate) fn option_ids(options: &[GateOption]) -> Vec<String> {
    options.iter().map(|option| option.id.clone()).collect()
}

/// The answer given to the immediately preceding, cancelled attempt of this node (a resumed pause),
/// if any.
fn answer_from_previous_attempt(ctx: &dyn StepContext) -> Option<String> {
    let state = ctx.run().state.borrow();
    let at = state.step_order.iter().position(|id| id == ctx.step_id())?;
    let previous = state.steps.get(state.step_order.get(at.checked_sub(1)?)?)?;
    if previous.node_id != ctx.node_id() || previous.status != StepStatus::Cancelled {
        return None;
    }
    let mut asked = state.human_inputs.values();
    let answered = asked.find(|request| request.step_run_id == previous.id && request.answer.is_some());
    answered?.answer.clone()
}

/// What a decision's source said, before it is checked against the options.
struct Produced {
    raw: JsValue,
    source: String,
}

impl Produced {
    fn field(data: impl IntoIterator<Item = (String, Json)>, field: &str, source: String) -> Self {
        let data = Json::Object(data.into_iter().collect());
        let raw = artifact_field_get(&data, field).map_or(JsValue::Undefined, JsValue::from);
        Produced { raw, source }
    }
}

async fn resolve_choice(ctx: &Rc<dyn StepContext>, node: &DecisionNode) -> Result<Produced> {
    match &node.source {
        DecisionSource::Expression(source) => Ok(Produced {
            raw: ctx.evaluate(&source.expr, None).await?,
            source: "expression".to_owned(),
        }),
        DecisionSource::Artifact(source) => from_artifact(&**ctx, source).await,
        DecisionSource::Agent(source) => from_agent(ctx, node, source).await,
        DecisionSource::Human(source) => {
            let answer = ask_human(ctx, &source.question, &node.options).await?;
            Ok(Produced {
                raw: answer.map_or(JsValue::Undefined, JsValue::string),
                source: "human".to_owned(),
            })
        }
        DecisionSource::Matrix(source) => {
            let chosen = resolve_matrix_choice(&**ctx, &source.artifact, source.decision.as_deref()).await?;
            Ok(Produced {
                source: chosen.source(),
                raw: JsValue::string(chosen.choice),
            })
        }
    }
}

async fn from_artifact(ctx: &dyn StepContext, source: &DecisionSourceArtifact) -> Result<Produced> {
    let DecisionSourceArtifact { artifact, field } = source;
    let optional = |name: Option<&String>, kind: Option<&String>| ArtifactRef {
        name: name.cloned(),
        kind: kind.cloned(),
        required: false,
        ..ArtifactRef::default()
    };
    let refs = [optional(Some(artifact), None), optional(None, Some(artifact))];
    let resolved = ctx.resolve_inputs(&refs).await?;
    let Some(found) = resolved.into_iter().flatten().next() else {
        let message = format!("decision '{}' needs artifact '{artifact}'", ctx.node_id());
        return Err(OrreryError::new(ErrorCode::ArtifactMissing, message));
    };
    let from = format!("artifact:{}.{field}", found.artifact.name);
    Ok(Produced::field(found.artifact.data, field, from))
}

async fn from_agent(ctx: &Rc<dyn StepContext>, node: &DecisionNode, source: &DecisionSourceAgent) -> Result<Produced> {
    let field = &source.field;
    let ids = option_ids(&node.options);
    let produces = source.produces.clone().unwrap_or_else(|| ArtifactSpec {
        kind: "decision".to_owned(),
        name: None,
        path: format!(".orrery/runs/{}/{}-decision.md", ctx.run().id, ctx.node_id()),
        media_type: None,
        required: true,
        validate: None,
    });
    // Both halves are ids: the artifact field is validated against them and the prompt
    // asks the agent to answer with one of them, so an option's consequence clause
    // never reaches a template as though it were a choice.
    let validate = ArtifactValidation {
        required_fields: Some(vec![field.clone()]),
        field_values: Some([(field.clone(), ids.clone())].into_iter().collect()),
        ..ArtifactValidation::default()
    };
    let spec = AgentTurnSpec {
        agent: source.agent.clone(),
        template: source.template.clone(),
        prompt: source.prompt.clone(),
        inputs: source.inputs.clone(),
        produces: vec![ArtifactSpec {
            validate: Some(validate),
            ..produces
        }],
        completion: CompletionPolicy {
            mode: CompletionPolicyMode::TurnEnd,
            max_follow_ups: 1,
            max_attempts: 1,
            timeout_ms: None,
        },
        vars: JsonObject::from_iter([("options".to_owned(), json!(ids))]),
        fork: None,
        output: None,
        subagents: Vec::new(),
    };
    match run_agent_turn(ctx, &spec).await? {
        AgentTurnOutcome::Failed { error, .. } => Err(error.into_error()),
        AgentTurnOutcome::Completed { artifacts, .. } => Ok(match artifacts.into_iter().next() {
            Some(artifact) => {
                let from = format!("agent:{}", artifact.name);
                Produced::field(artifact.data, field, from)
            }
            None => Produced {
                raw: JsValue::Undefined,
                source: "agent:decision".to_owned(),
            },
        }),
    }
}

fn chose(choice: String) -> StepOutcome {
    StepOutcome::completed(StepResult {
        choice: Some(choice),
        ..StepResult::default()
    })
}

pub struct DecisionExecutor;

#[async_trait(?Send)]
impl NodeExecutor for DecisionExecutor {
    fn node_type(&self) -> &'static str {
        "decision"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let node = ctx.node().clone();
        let NodeDef::Decision(node) = &*node else {
            return Err(wrong_node(&node, "decision"));
        };
        let Produced { raw, source } = resolve_choice(&ctx, node).await?;
        let ids = option_ids(&node.options);
        let choice = (!raw.is_nullish()).then(|| coerce_workflow_string(&raw).to_string());
        let choice = match choice.filter(|choice| ids.contains(choice)) {
            Some(choice) => choice,
            None => match node.default_option.clone().filter(|id| !id.is_empty()) {
                Some(default) => default,
                None => {
                    let produced = if raw.is_nullish() {
                        "undefined".into()
                    } else {
                        coerce_workflow_string(&raw)
                    };
                    let message = format!(
                        "decision '{}' produced '{produced}' which is not one of {}",
                        ctx.node_id(),
                        ids.join(", ")
                    );
                    let mut details = JsonObject::new();
                    details.extend(raw.to_json().map(|raw| ("raw".to_owned(), raw)));
                    details.insert("source".to_owned(), Json::String(source));
                    let failed = StepOutcome::failed(ErrorCode::RunState, message);
                    return Ok(failed.with_details(Json::Object(details)));
                }
            },
        };
        let resolved = DecisionResolved {
            raw: raw.to_json(),
            ..DecisionResolved::new(ctx.step_id().to_owned(), choice.clone(), source)
        };
        ctx.emit(resolved.into()).await?;
        Ok(chose(choice))
    }
}

pub struct GateExecutor;

#[async_trait(?Send)]
impl NodeExecutor for GateExecutor {
    fn node_type(&self) -> &'static str {
        "gate"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let node = ctx.node().clone();
        let NodeDef::Gate(node) = &*node else {
            return Err(wrong_node(&node, "gate"));
        };
        let ids = option_ids(&node.options);
        let resolved = |choice: &str, source: &str| {
            DecisionResolved::new(ctx.step_id().to_owned(), choice.to_owned(), source.to_owned())
        };
        if approves_itself(&*ctx, node).await? {
            let choice = node.auto_option.clone().or_else(|| ids.first().cloned());
            let choice = choice.ok_or_else(|| OrreryError::plain("a gate has at least one option"))?;
            ctx.emit(resolved(&choice, "gate:auto").into()).await?;
            return Ok(chose(choice));
        }
        let question = ctx.render(&node.question, None).await?;
        let answer = ask_human(&ctx, &question, &node.options).await?;
        match answer {
            Some(answer) if ids.contains(&answer) => {
                ctx.emit(resolved(&answer, "gate:human").into()).await?;
                Ok(chose(answer))
            }
            answer => {
                let answer = answer.as_deref().unwrap_or("undefined");
                let message = format!("gate '{}' was not approved (answer: {answer})", ctx.node_id());
                Ok(StepOutcome::failed(ErrorCode::Cancelled, message).with_details(json!({})))
            }
        }
    }
}

async fn approves_itself(ctx: &dyn StepContext, node: &GateNode) -> Result<bool> {
    match node.auto_approve_when.as_deref().filter(|when| !when.is_empty()) {
        Some(when) => Ok(ctx.evaluate(when, None).await?.boolean()),
        None => Ok(false),
    }
}
