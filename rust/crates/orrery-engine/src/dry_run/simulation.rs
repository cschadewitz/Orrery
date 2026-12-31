//! What a dry run's steps do instead of the live ones.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, describe_error, json};
use orrery_core::INLINE_SEP;
use orrery_core::expr::{JsObject, JsValue};
use orrery_core::template::{BlockItem as _, compose_agent_prompt};
use orrery_core::util::frontmatter::{extract_structured_data, parse_front_matter};
use orrery_core::util::hash::sha256;
use orrery_core::workflow::evaluate_vars;
use orrery_js::string;
use orrery_model::{
    AgentNode, ArtifactSpec, DecisionNode, DecisionResolved, DecisionSource, DryRunAgentFixture, DryRunFixtures,
    DryRunFixturesAgents, DryRunFixturesChoices, GateNode, GateOption, NodeDef, StepResult,
};
use orrery_run::binary_artifact::{binary_deliverable_type, text_rules_on_binary};
use orrery_run::step::{
    ArtifactProvenanceInput, NodeExecutor, NodeExecutorRegistry, StepContext, StepEffect, StepOutcome,
};

use super::placeholder::{is_json, placeholder_artifact};
use super::prompts::SimulatedPromptCollector;
use crate::executors::agent_step::{plan_deliverables, validate_artifact};
use crate::executors::basic::{DecisionExecutor, EndExecutor, SetExecutor, StartExecutor, option_ids};
use crate::executors::containers::{LoopExecutor, ParallelExecutor, SubworkflowExecutor};
use crate::executors::wrong_node;

/// What a dry run's executors share across its tree.
pub(super) struct Simulation {
    fixtures: DryRunFixtures,
    max_steps: i64,
    steps: Cell<i64>,
    /// How often each node was reached, by its table and qualified id.
    visits: RefCell<HashMap<(&'static str, String), usize>>,
    /// What each agent visit would have sent: request-scoped and bounded.
    pub prompts: Rc<SimulatedPromptCollector>,
}

impl Simulation {
    pub fn new(fixtures: DryRunFixtures, max_steps: i64) -> Self {
        Simulation {
            fixtures,
            max_steps,
            steps: Cell::new(0),
            visits: RefCell::default(),
            prompts: Rc::default(),
        }
    }

    /// Count a step against the budget; false once it is spent.
    fn step(&self) -> bool {
        self.steps.set(self.steps.get() + 1);
        self.steps.get() <= self.max_steps
    }

    /// The fixture for this visit of a node, under its qualified id if one is given, else its plain
    /// id, and which visit it is. Visits are counted per node across the whole tree, in the order
    /// steps reach it.
    fn given<'a, T>(
        &self,
        name: &'static str,
        table: Option<&'a IndexMap<String, T>>,
        ctx: &dyn StepContext,
    ) -> (Option<&'a T>, usize) {
        let qualified = qualified_id(ctx);
        let given = table.and_then(|table| table.get(&qualified).or_else(|| table.get(ctx.node_id())));
        let mut visits = self.visits.borrow_mut();
        let visit = visits.entry((name, qualified)).or_default();
        *visit += 1;
        (given, *visit - 1)
    }

    fn agent(&self, ctx: &dyn StepContext) -> Option<&DryRunAgentFixture> {
        match self.given("agents", self.fixtures.agents.as_ref(), ctx) {
            (Some(DryRunFixturesAgents::DryRunAgentFixture(one)), _) => Some(one),
            (Some(DryRunFixturesAgents::List(list)), visit) => at_visit(list, visit),
            (None, _) => None,
        }
    }

    fn choice(&self, ctx: &dyn StepContext) -> Option<&String> {
        match self.given("choices", self.fixtures.choices.as_ref(), ctx) {
            (Some(DryRunFixturesChoices::String(one)), _) => Some(one),
            (Some(DryRunFixturesChoices::List(list)), visit) => at_visit(list, visit),
            (None, _) => None,
        }
    }
}

/// The entry for this visit. The last one repeats.
fn at_visit<T>(list: &[T], visit: usize) -> Option<&T> {
    list.get(visit).or(list.last())
}

/// The node's id qualified by the inline path of the graph it is in (`loop::build`).
fn qualified_id(ctx: &dyn StepContext) -> String {
    let path = ctx.definition().id.split(INLINE_SEP).skip(1);
    path.chain([ctx.node_id()]).collect::<Vec<_>>().join(INLINE_SEP)
}

fn assumption(kind: &str, detail: String) -> (String, Json) {
    ("dryRun".to_owned(), json!({ "assumption": kind, "detail": detail }))
}

/// A failure of the simulation itself: nothing outside it was touched, and trying again changes
/// nothing.
fn refused(code: impl Into<ErrorCode>, message: String, details: Json) -> StepOutcome {
    StepOutcome::failed(code, message)
        .with_details(details)
        .with_effect(StepEffect::None)
}

/// The refusal for anything a dry run cannot simulate safely.
pub fn dry_run_unsupported(node_id: &str, node_type: &str, why: &str) -> StepOutcome {
    refused(
        "DRY_RUN_UNSUPPORTED",
        format!("a dry run cannot simulate node '{node_id}' ({node_type}): {why}"),
        json!({ "nodeId": node_id, "nodeType": node_type }),
    )
}

/// Take the choice of the fixtures, or `fallback`. It is never recorded as an answer: no pending gate
/// is created, so nothing real can be approved by it.
async fn simulate_choice(
    ctx: &dyn StepContext,
    simulation: &Simulation,
    options: &[GateOption],
    default: Option<&String>,
    what: &str,
) -> Result<StepOutcome> {
    let ids = option_ids(options);
    let given = simulation.choice(ctx);
    let choice = given.or(default).or(ids.first()).ok_or_else(no_option)?;
    let (source, assumed) = match given {
        Some(_) => (
            "dry-run:fixture",
            assumption("fixture", format!("{what} chose '{choice}' from the fixtures")),
        ),
        None => (
            "dry-run:default",
            assumption(
                "default",
                format!("{what} took '{choice}' by default (of {})", ids.join(", ")),
            ),
        ),
    };
    let resolved = DecisionResolved::new(ctx.step_id().to_owned(), choice.clone(), source.to_owned());
    ctx.emit(resolved.into()).await?;
    Ok(StepOutcome::completed(StepResult {
        choice: Some(choice.clone()),
        data: [assumed].into_iter().collect(),
        ..StepResult::default()
    }))
}

fn no_option() -> OrreryError {
    OrreryError::plain("a choice has at least one option")
}

async fn simulate_decision(
    ctx: Rc<dyn StepContext>,
    simulation: &Simulation,
    node: &DecisionNode,
) -> Result<StepOutcome> {
    let kind = match node.source {
        DecisionSource::Expression(_) | DecisionSource::Artifact(_) => return DecisionExecutor.execute(ctx).await,
        DecisionSource::Agent(_) => "agent",
        DecisionSource::Human(_) => "human",
        DecisionSource::Matrix(_) => "matrix",
    };
    let (default, what) = (node.default_option.as_ref(), format!("decision by {kind}"));
    simulate_choice(&*ctx, simulation, &node.options, default, &what).await
}

async fn simulate_gate(ctx: &dyn StepContext, simulation: &Simulation, node: &GateNode) -> Result<StepOutcome> {
    if let Some(when) = node.auto_approve_when.as_deref().filter(|when| !when.is_empty())
        && ctx.evaluate(when, None).await?.boolean()
    {
        let first = || option_ids(&node.options).into_iter().next();
        let choice = node.auto_option.clone().or_else(first).ok_or_else(no_option)?;
        let resolved = DecisionResolved::new(ctx.step_id().to_owned(), choice.clone(), "gate:auto".to_owned());
        ctx.emit(resolved.into()).await?;
        return Ok(StepOutcome::completed(StepResult {
            choice: Some(choice),
            ..StepResult::default()
        }));
    }
    simulate_choice(ctx, simulation, &node.options, node.auto_option.as_ref(), "gate").await
}

/// Why `content` is no such deliverable, if it is none.
fn problem(spec: &ArtifactSpec, content: &str, media_type: &str) -> Option<String> {
    let parsed = extract_structured_data(content, Some(media_type))
        .and_then(|data| Ok((data, parse_front_matter(content)?.body)));
    match parsed {
        Ok((data, body)) => validate_artifact(spec, &Json::Object(data), &body),
        Err(error) => {
            let message = describe_error(&error).message;
            Some(format!("could not parse its structured data: {message}"))
        }
    }
}

async fn simulate_agent(ctx: &dyn StepContext, simulation: &Simulation, node: &AgentNode) -> Result<StepOutcome> {
    let fixture = simulation.agent(ctx);
    let node_id = ctx.node_id();
    // Inputs and the prompt as live, so a missing input or a template that does not render fails
    // here.
    let resolved = ctx.resolve_inputs(&node.inputs).await?;
    let mut parents = Vec::new();
    let mut views = JsObject::new();
    for (reference, artifact) in node.inputs.iter().zip(resolved) {
        let Some(artifact) = artifact else { continue };
        let name = reference.r#as.as_deref().unwrap_or(&artifact.artifact.name);
        views.insert(name.into(), JsValue::from(&artifact.to_json()?));
        parents.push(artifact.artifact.id);
    }
    // An expression that comes to `undefined` still hides the run's var of that name.
    let set = evaluate_vars(&node.vars, async |expression| ctx.evaluate(expression, None).await).await?;
    let (vars, pack) = {
        let state = ctx.run().state.borrow();
        let own = state.run.vars.iter();
        let mut vars: JsObject = own
            .map(|(name, value)| (Rc::from(name.as_str()), JsValue::from(value)))
            .collect();
        vars.extend(set.into_iter().map(|(name, value)| (name.into(), value)));
        let pack = state.run.overrides.as_ref().and_then(|set| set.template_pack.clone());
        (vars, pack)
    };
    let mut extra = JsObject::from_iter([
        ("inputs".into(), JsValue::Object(Rc::new(views))),
        ("vars".into(), JsValue::Object(Rc::new(vars))),
    ]);
    // The deliverables as live plans them, under the placeholder workspace, and the prompt as live
    // composes it (#1380): the task, the fencing paragraph and the deliverables block.
    let cwd = &ctx.workspace().cwd;
    let deliverables = plan_deliverables(ctx, cwd, &node.agent, &node.produces, &extra).await?;
    let body = match node.template.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => ctx.templates().get_in_pack(id, pack.as_deref())?.body.clone(),
        None => node.prompt.clone().unwrap_or_default(),
    };
    let shown = JsValue::array(deliverables.iter().map(|item| item.view()));
    extra.insert("deliverables".into(), shown);
    let task = ctx.render(&body, Some(extra)).await?;
    let prompt = compose_agent_prompt(string::trim(&task), &deliverables);
    // Kept only for the caller that started the dry run (#1380): the durable step keeps the hash.
    simulation.prompts.record(&ctx.run().id, node_id, &prompt);
    if let Some(fail) = fixture
        .and_then(|fixture| fixture.fail.as_ref())
        .filter(|fail| !fail.is_empty())
    {
        let message = format!("simulated failure of '{node_id}': {fail}");
        return Ok(refused("DRY_RUN_AGENT_FAILED", message, json!({})));
    }

    let supplied_content = fixture.and_then(|fixture| fixture.artifacts.as_ref());
    let mut artifact_ids = Vec::new();
    let (mut supplied, mut placeholders) = (Vec::new(), Vec::new());
    for (spec, planned) in node.produces.iter().zip(&deliverables) {
        let name = spec.name.as_ref().unwrap_or(&spec.kind);
        let given = supplied_content.and_then(|artifacts| artifacts.get(name));
        if given.is_none() && !spec.required {
            continue;
        }
        let content = given.map_or_else(|| placeholder_artifact(spec, node_id), String::clone);
        // A binary deliverable as live collects one (#2535): the text stands in for its bytes, and
        // rules about text cannot be met.
        let binary = binary_deliverable_type(spec, &planned.deliverable.path);
        let media_type = match (binary, &spec.media_type) {
            (Some(binary), _) => binary,
            _ if is_json(spec) => "application/json",
            (None, Some(media_type)) => media_type,
            (None, None) => "text/markdown",
        };
        let reason = match binary {
            Some(binary) => text_rules_on_binary(spec, binary),
            None => problem(spec, &content, media_type),
        };
        if let Some(reason) = reason {
            let which = if given.is_some() { "fixture" } else { "placeholder" };
            return Ok(refused(
                ErrorCode::DryRunFixtureInvalid,
                format!("the {which} for '{name}' of '{node_id}' is invalid: {reason}"),
                json!({ "nodeId": node_id, "artifact": name }),
            ));
        }
        let origin = ArtifactProvenanceInput {
            parents: Some(parents.clone()),
            ..ArtifactProvenanceInput::default()
        };
        let artifact = if binary.is_some() {
            let bytes = string::to_utf8(&content).into_owned().into_bytes();
            ctx.record_binary_artifact(spec, media_type, bytes, origin).await?
        } else {
            let spec = ArtifactSpec {
                media_type: Some(media_type.to_owned()),
                ..spec.clone()
            };
            ctx.record_artifact(&spec, &content, origin.into()).await?
        };
        artifact_ids.push(artifact.id);
        let names = if given.is_some() {
            &mut supplied
        } else {
            &mut placeholders
        };
        names.push(name.as_str());
    }
    let used = [("fixture", &supplied), ("placeholder", &placeholders)];
    let used = used.iter().filter(|(_, names)| !names.is_empty());
    let mut detail = used
        .map(|(kind, names)| format!("{kind} {}", names.join(", ")))
        .collect::<Vec<_>>()
        .join("; ");
    if detail.is_empty() {
        detail.push_str("nothing to deliver");
    }
    let kind = if placeholders.is_empty() { "fixture" } else { "default" };
    Ok(StepOutcome::completed(StepResult {
        artifact_ids,
        data: IndexMap::from_iter([
            ("promptHash".to_owned(), json!(sha256(&prompt))),
            assumption(kind, format!("no agent ran; {detail}")),
        ]),
        ..StepResult::default()
    }))
}

/// How a dry run takes one type of node.
enum Way {
    /// Pure control flow, or a container whose children are dry runs of the same orchestrator.
    Live(Rc<dyn NodeExecutor>),
    Parallel,
    Agent,
    Decision,
    Gate,
    /// A dry run is bound to no work item, so there is never a dependency to wait for.
    PlanAwait,
    /// Refused, and why.
    Blocked(&'static str),
}

struct Simulated {
    node_type: String,
    way: Way,
    simulation: Rc<Simulation>,
}

#[async_trait(?Send)]
impl NodeExecutor for Simulated {
    fn node_type(&self) -> &str {
        &self.node_type
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let simulation = &*self.simulation;
        if !simulation.step() {
            let most = simulation.max_steps;
            return Ok(refused(
                "DRY_RUN_LIMIT",
                format!("the dry run took more than {most} steps; a cycle may never exit with these fixtures"),
                json!({ "maxSteps": most }),
            ));
        }
        let node = ctx.node().clone();
        match (&self.way, &*node) {
            (Way::Live(executor), _) => executor.execute(ctx).await,
            (Way::Parallel, NodeDef::Parallel(parallel)) => {
                let bound = parallel
                    .for_each
                    .as_ref()
                    .is_some_and(|each| each.work_item_id.is_some());
                if bound {
                    let why = "its branches are bound to work items";
                    return Ok(dry_run_unsupported(ctx.node_id(), "parallel", why));
                }
                ParallelExecutor.execute(ctx).await
            }
            (Way::Agent, NodeDef::Agent(node)) => simulate_agent(&*ctx, simulation, node).await,
            (Way::Decision, NodeDef::Decision(node)) => simulate_decision(ctx, simulation, node).await,
            (Way::Gate, NodeDef::Gate(node)) => simulate_gate(&*ctx, simulation, node).await,
            (Way::PlanAwait, _) => Ok(StepOutcome::completed_data(JsonObject::from_iter([
                ("skipped".to_owned(), json!("no work item")),
                assumption("default", "a dry run waits on no plan dependency".to_owned()),
            ]))),
            (Way::Blocked(why), _) => Ok(dry_run_unsupported(ctx.node_id(), &self.node_type, why)),
            (Way::Parallel | Way::Agent | Way::Decision | Way::Gate, node) => Err(wrong_node(node, &self.node_type)),
        }
    }
}

/// The executors of a dry run over the ones live runs use: only what is safe to simulate runs.
pub(super) fn simulation_executors(live: &NodeExecutorRegistry, simulation: &Rc<Simulation>) -> NodeExecutorRegistry {
    let registry = NodeExecutorRegistry::new();
    let register = |node_type: &str, way: Way| {
        registry.register(Rc::new(Simulated {
            node_type: node_type.to_owned(),
            way,
            simulation: simulation.clone(),
        }));
    };
    let unchanged: [Rc<dyn NodeExecutor>; 5] = [
        Rc::new(StartExecutor),
        Rc::new(EndExecutor),
        Rc::new(SetExecutor),
        Rc::new(LoopExecutor),
        Rc::new(SubworkflowExecutor),
    ];
    for executor in unchanged {
        register(executor.node_type(), Way::Live(executor.clone()));
    }
    register("parallel", Way::Parallel);
    register("agent", Way::Agent);
    register("decision", Way::Decision);
    register("gate", Way::Gate);
    register("custom:plan-await", Way::PlanAwait);
    // Every other type, the planning and program nodes and any installed plugin's, is blocked and
    // named. A plugin's code gets the whole step context, stores included, so nothing short of an
    // enforced boundary of its own could keep a callback of it inside the simulation.
    for node_type in live.types() {
        if registry.get(&node_type).is_some() {
            continue;
        }
        let planning = node_type.starts_with("custom:plan-")
            || node_type == "custom:materialize-work-items"
            || node_type == "custom:decision-matrix";
        let why = if planning {
            "it acts on the plan or on real work items"
        } else {
            "a plugin's node runs code a dry run cannot keep from acting outside Orrery"
        };
        register(&node_type, Way::Blocked(why));
    }
    registry
}
