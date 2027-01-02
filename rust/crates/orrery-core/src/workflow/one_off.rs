//! What a one-off graph may hold, and the check of one (#2442; `generated::model_one_off`).
//!
//! The same function answers `check_one_off_workflow`, runs before a graph is proposed, and runs
//! again when an approved graph is started. It is pure and writes nothing.
//!
//! It is stricter than loading a workflow file in two ways, both because a person approves the graph
//! from a card that has to show everything it does:
//!
//! - **Fields are allowed by name.** Each step type lists the fields a one-off graph may set, so a
//!   field added to workflows later is refused here until someone decides how the card shows it.
//! - **Nothing is dropped.** The workflow schema leaves out keys it does not know. Here such a key is
//!   an error, so what the agent wrote is what runs. The exception is a workflow's own labels at the
//!   top (`IGNORED_FIELDS`): agents write them by habit and they change nothing, so they only warn.
//!
//! Those limits hold for the graph itself, **not for a published workflow it runs**: that one was
//! reviewed as a file and may hold command steps, hooks, plugin steps and the rest. [`one_off_reach`]
//! lists every published workflow a graph can reach and what each may do that the graph may not, for
//! the card to show. A published workflow that chooses its next one while it runs cannot be listed
//! that way, so a graph that reaches one is refused.
//!
//! A path is where the thing is in the arguments: `graph.nodes.fix.body.graph.nodes.build.prompt`.
//! The workflow validator's own paths leave out a nested graph's `graph` key; `from_graph` puts it
//! back.

use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use indexmap::{IndexMap, IndexSet};
use orrery_base::JsonObject;
use orrery_js::json::{self, Value, json};
use orrery_js::{regexp, string};
use orrery_model::workflow::{Graph, ValidationIssue, ValidationResult};
use orrery_model::workflow_inputs::{WorkflowInputDeclaration, WorkflowInputType, validate_workflow_inputs};
use orrery_model::{
    AGENT_NODE_SCHEMA, AgentNode, AgentSelector, ArtifactRef, ArtifactSpec, COORDINATOR_ACTION_ARGS_MAX,
    CheckOneOffWorkflowArgs, DECISION_NODE_SCHEMA, DecisionSource, DecisionSourceAgent, EDGE_SCHEMA, END_NODE_SCHEMA,
    Edge, GATE_NODE_SCHEMA, LOOP_NODE_SCHEMA, NodeDef, ONE_OFF_MAX_ISSUES, PARALLEL_NODE_SCHEMA, SET_NODE_SCHEMA,
    START_NODE_SCHEMA, SUBWORKFLOW_NODE_SCHEMA, SubworkflowRef, WORKFLOW_DEFINITION_SCHEMA, WorkflowDefinition,
    WorkflowInputSchema,
};
use orrery_schema::{Detail, Issue, Schema, Segment};
use serde::Serialize;

use super::validate::{
    CapabilityCheck, CollaborationCheck, Issues, NodeValidation, ValidationContext, validate_workflow,
};
use crate::expr::ast::{ExprNode, Literal};
use crate::expr::{Expr, parse_expression};
use crate::template::template_values;
use crate::util::hash::sha256;

/// A graph as Orrery reads it, defaults filled in. Orrery sets the rest of the definition.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OneOffGraph {
    pub start: String,
    pub nodes: IndexMap<String, NodeDef>,
    pub edges: Vec<Edge>,
    pub vars: IndexMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<WorkflowInputSchema>,
}

impl<'a> From<&'a OneOffGraph> for Graph<'a> {
    fn from(graph: &'a OneOffGraph) -> Self {
        Self {
            start: &graph.start,
            nodes: &graph.nodes,
            edges: &graph.edges,
        }
    }
}

/// The validator's context, where the lookups that say what exists cannot be left out.
#[derive(Clone)]
pub struct OneOffCheckContext<'a> {
    /// The published workflow a run started now would use for an id.
    pub workflow: Rc<dyn Fn(&str) -> Option<Arc<WorkflowDefinition>> + 'a>,
    pub has_template: Rc<dyn Fn(&str) -> bool + 'a>,
    pub has_agent: Rc<dyn Fn(&AgentSelector) -> bool + 'a>,
    /// This and the rest: as in [`ValidationContext`].
    pub validate_custom_node: Option<Rc<dyn Fn(&NodeDef) -> Option<NodeValidation> + 'a>>,
    pub check_capabilities: Option<Rc<dyn Fn(&CapabilityCheck<'_>) -> Issues + 'a>>,
    pub check_collaboration: Option<Rc<dyn Fn(&CollaborationCheck<'_>) -> Issues + 'a>>,
}

impl<'a> OneOffCheckContext<'a> {
    /// With only the lookups that cannot be left out.
    pub fn new(
        workflow: impl Fn(&str) -> Option<Arc<WorkflowDefinition>> + 'a,
        has_template: impl Fn(&str) -> bool + 'a,
        has_agent: impl Fn(&AgentSelector) -> bool + 'a,
    ) -> Self {
        Self {
            workflow: Rc::new(workflow),
            has_template: Rc::new(has_template),
            has_agent: Rc::new(has_agent),
            validate_custom_node: None,
            check_capabilities: None,
            check_collaboration: None,
        }
    }

    fn validation(&self) -> ValidationContext<'a> {
        let workflow = Rc::clone(&self.workflow);
        ValidationContext {
            has_workflow: Some(Rc::new(move |id| workflow(id).is_some())),
            has_template: Some(Rc::clone(&self.has_template)),
            has_agent: Some(Rc::clone(&self.has_agent)),
            validate_custom_node: self.validate_custom_node.clone(),
            check_capabilities: self.check_capabilities.clone(),
            check_collaboration: self.check_collaboration.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OneOffCheck {
    pub validation: ValidationResult,
    /// The graph as it would run. `None` exactly when `validation` is not ok.
    pub checked: Option<CheckedOneOff>,
}

/// A graph with nothing wrong with it.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckedOneOff {
    pub graph: OneOffGraph,
    pub revision: String,
    /// The vars the run starts with: the graph's, with the inputs over them.
    pub vars: JsonObject,
}

/// How deep the arguments may nest. Far past a real graph; it bounds the walks below.
const MAX_DEPTH: usize = 64;

/// What a step type may set. One that is not in [`STEP_TYPES`] is refused.
struct StepType {
    name: &'static str,
    fields: Vec<&'static str>,
    schema: &'static Schema,
}

const COMMON: &[&str] = &["type", "name", "description", "maxAttempts"];
const PROMPT: &[&str] = &["agent", "template", "prompt", "inputs", "produces"];

static STEP_TYPES: LazyLock<[StepType; 9]> = LazyLock::new(|| {
    let step = |name, schema, own: &[&[&'static str]]| StepType {
        name,
        fields: [COMMON, &own.concat()].concat(),
        schema,
    };
    [
        step("start", &START_NODE_SCHEMA, &[]),
        step("end", &END_NODE_SCHEMA, &[&["outcome", "message"]]),
        step(
            "agent",
            &AGENT_NODE_SCHEMA,
            &[PROMPT, &["output", "completion", "vars", "limits"]],
        ),
        step(
            "decision",
            &DECISION_NODE_SCHEMA,
            &[&["source", "options", "defaultOption"]],
        ),
        step(
            "gate",
            &GATE_NODE_SCHEMA,
            &[&["question", "options", "autoApproveWhen", "autoOption"]],
        ),
        step("set", &SET_NODE_SCHEMA, &[&["vars"]]),
        step(
            "loop",
            &LOOP_NODE_SCHEMA,
            &[
                &["mode", "condition", "items", "itemVar", "indexVar"],
                &["maxIterations", "breakOnFailure", "body"],
            ],
        ),
        step(
            "parallel",
            &PARALLEL_NODE_SCHEMA,
            &[&["branches", "forEach", "concurrency", "join", "failFast"]],
        ),
        step("subworkflow", &SUBWORKFLOW_NODE_SCHEMA, &[&["workflow", "vars"]]),
    ]
});

fn step_type(name: &str) -> Option<&'static StepType> {
    STEP_TYPES.iter().find(|step| step.name == name)
}

fn source_fields(kind: &str) -> Option<Vec<&'static str>> {
    let own: &[&[&str]] = match kind {
        "expression" => &[&["expr"]],
        "artifact" => &[&["artifact", "field"]],
        "agent" => &[PROMPT, &["field"]],
        "human" => &[&["question"]],
        "matrix" => &[&["artifact"]],
        _ => return None,
    };
    Some([&["kind"], own.concat().as_slice()].concat())
}

const FOR_EACH_FIELDS: &[&str] = &["items", "itemVar", "indexVar", "key", "dependsOn", "body"];
const GRAPH_FIELDS: &[&str] = &["start", "nodes", "edges"];
const ROOT_FIELDS: &[&str] = &["start", "nodes", "edges", "vars", "inputSchema"];
const IGNORED_FIELDS: &[&str] = &["id", "version", "name", "description"];

/// Why a field that workflows have is not one a one-off graph may set.
fn not_allowed(field: &str) -> Option<&'static str> {
    Some(match field {
        "capabilities" => "a one-off workflow cannot change an agent's MCP servers or skills",
        "collaboration" => "a one-off workflow cannot use peer collaboration",
        "command" => "a one-off workflow cannot have command steps; describe the work in an agent step's prompt",
        "decision" => "a one-off run belongs to no plan, so there is no plan decision to record",
        "fork" => "a one-off workflow cannot fork an agent's session",
        "hooks" => "a one-off workflow cannot have hooks",
        "meta" => "a one-off workflow cannot carry extension data",
        "review" => "a one-off workflow cannot have code review steps; ask for the review in an agent step's prompt",
        "revision" => "a one-off workflow cannot offer revisions",
        "secretEnv" => "a one-off workflow cannot use secrets",
        "subagents" => "a one-off workflow cannot give an agent subagents",
        "usageLimits" => "a one-off workflow cannot set usage limits",
        "workItemId" => "a one-off run belongs to no plan, so its branches have no work items",
        "workflow" => "a one-off workflow cannot choose a workflow while it runs; use a 'body'",
        _ => return None,
    })
}

/// Every problem of a raw graph's shape, before it is read as a workflow. What nests here is bounded
/// by [`MAX_DEPTH`].
#[derive(Default)]
struct ShapeCheck {
    issues: Vec<ValidationIssue>,
}

impl ShapeCheck {
    fn root(&mut self, raw: &JsonObject) {
        let fields = raw.keys().filter(|key| !has(IGNORED_FIELDS, key));
        self.fields(fields, ROOT_FIELDS, "graph", "a one-off graph");
        self.graph(raw, "graph");
        if raw.get("vars").is_some_and(|vars| !vars.is_object()) {
            self.add("graph.vars", "must be an object of names to values");
        }
    }

    fn add(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.issues.push(ValidationIssue::new(path, message));
    }

    fn fields<'a>(&mut self, raw: impl IntoIterator<Item = &'a String>, allowed: &[&str], path: &str, what: &str) {
        for key in raw {
            if has(allowed, key) {
                continue;
            }
            let message = not_allowed(key).map_or_else(
                || format!("{what} has no field '{key}'; it may set {}", allowed.join(", ")),
                str::to_owned,
            );
            self.add(format!("{path}.{key}"), message);
        }
    }

    fn graph(&mut self, raw: &JsonObject, path: &str) {
        if raw.get("start").and_then(Value::as_str).is_none_or(str::is_empty) {
            self.add(format!("{path}.start"), "must name the start step");
        }
        match raw.get("nodes") {
            Some(Value::Object(nodes)) => {
                for (id, node) in nodes {
                    self.step(id, node, &format!("{path}.nodes.{id}"));
                }
            }
            _ => self.add(format!("{path}.nodes"), "must be an object of step ids to steps"),
        }
        match raw.get("edges") {
            None => {}
            Some(Value::Array(edges)) => {
                for (i, edge) in edges.iter().enumerate() {
                    self.parse(&EDGE_SCHEMA, edge, &format!("{path}.edges[{i}]"));
                }
            }
            Some(_) => self.add(format!("{path}.edges"), "must be a list"),
        }
    }

    fn step(&mut self, id: &str, raw: &Value, path: &str) {
        if !regexp!("^[A-Za-z0-9_-]+$").test(id) || id == "__proto__" {
            self.add(path, "a step id is letters, digits, '_' and '-'");
        }
        let Value::Object(raw) = raw else {
            return self.add(path, "a step is an object with a 'type'");
        };
        let name = raw.get("type").and_then(Value::as_str).unwrap_or_default();
        let Some(step) = step_type(name) else {
            let message = if name.starts_with("custom:") {
                "a one-off workflow cannot have plugin steps".to_owned()
            } else {
                let names: Vec<_> = STEP_TYPES.iter().map(|step| step.name).collect();
                format!("must be one of {}", names.join(", "))
            };
            return self.add(format!("{path}.type"), message);
        };
        let article = if name.starts_with(['a', 'e', 'i', 'o', 'u']) {
            "an"
        } else {
            "a"
        };
        self.fields(raw.keys(), &step.fields, path, &format!("{article} {name} step"));
        // A field refused above is left out here, so that it is answered once.
        let mut node = pick(raw, &step.fields);
        match name {
            "loop" => {
                let body = self.reference(raw.get("body"), &format!("{path}.body"));
                node.insert("body".to_owned(), body);
            }
            "subworkflow" => {
                if let Some(Value::String(workflow)) = raw.get("workflow") {
                    self.workflow_id(workflow, &format!("{path}.workflow"));
                }
            }
            "parallel" => {
                if let Some(Value::Object(branches)) = raw.get("branches") {
                    let branches = branches.iter().map(|(name, to)| {
                        let to = self.reference(Some(to), &format!("{path}.branches.{name}"));
                        (name.clone(), to)
                    });
                    let branches = branches.collect();
                    node.insert("branches".to_owned(), Value::Object(branches));
                }
                if let Some(Value::Object(raw)) = raw.get("forEach") {
                    let path = format!("{path}.forEach");
                    self.fields(raw.keys(), FOR_EACH_FIELDS, &path, "forEach");
                    let mut each = pick(raw, FOR_EACH_FIELDS);
                    let body = self.reference(raw.get("body"), &format!("{path}.body"));
                    each.insert("body".to_owned(), body);
                    node.insert("forEach".to_owned(), Value::Object(each));
                }
            }
            "decision" => {
                if let Some(Value::Object(source)) = raw.get("source")
                    && let Some(kind) = source.get("kind").and_then(Value::as_str)
                    && let Some(fields) = source_fields(kind)
                {
                    let what = format!("a decision made by '{kind}'");
                    self.fields(source.keys(), &fields, &format!("{path}.source"), &what);
                    node.insert("source".to_owned(), Value::Object(pick(source, &fields)));
                }
            }
            _ => {}
        }
        self.parse(step.schema, &Value::Object(node), path);
    }

    /// Check what a container runs, and answer a stand-in for it to parse the container with.
    fn reference(&mut self, raw: Option<&Value>, path: &str) -> Value {
        let raw = raw.and_then(Value::as_object);
        match raw.map(|raw| (raw, raw.get("graph"), raw.get("workflow"))) {
            Some((raw, None, Some(workflow))) => {
                self.fields(raw.keys(), &["workflow"], path, "a workflow reference");
                match workflow {
                    Value::String(workflow) => self.workflow_id(workflow, path),
                    _ => self.add(
                        format!("{path}.workflow"),
                        "'workflow' must be a published workflow's id",
                    ),
                }
            }
            Some((raw, Some(graph), None)) => {
                self.fields(raw.keys(), &["graph"], path, "a nested graph");
                match graph {
                    Value::Object(graph) => {
                        let path = format!("{path}.graph");
                        self.fields(graph.keys(), GRAPH_FIELDS, &path, "a nested graph");
                        self.graph(graph, &path);
                    }
                    _ => self.add(path, "'graph' must be an object with start, nodes and edges"),
                }
            }
            _ => self.add(
                path,
                "must be either { graph: { start, nodes, edges } } or { workflow: '<published workflow id>' }",
            ),
        }
        json!({ "workflow": "stub" })
    }

    fn workflow_id(&mut self, id: &str, path: &str) {
        if !regexp!("^[a-z0-9][a-z0-9-]*$").test(id) {
            self.add(
                path,
                "must be a published workflow's exact id; a workflow cannot be chosen while the run is under way",
            );
        }
    }

    fn parse(&mut self, schema: &Schema, raw: &Value, path: &str) {
        match schema.safe_parse(raw) {
            Err(error) => {
                for issue in &error.issues {
                    self.add(join(path, &issue.path), zod_message(issue));
                }
            }
            Ok(parsed) => {
                for at in dropped_fields(raw, &parsed, path) {
                    self.add(at, "is not a field Orrery reads here");
                }
            }
        }
    }
}

/// Check `args` against what a one-off graph may hold, what this configuration has (`context`), and
/// the graph's own input declarations. As many problems as can be found are answered together.
pub fn check_one_off_workflow(args: &CheckOneOffWorkflowArgs, context: &OneOffCheckContext<'_>) -> OneOffCheck {
    if let Some(message) = size_problem(args) {
        return refused(vec![ValidationIssue::new("graph", message)], Vec::new());
    }
    let raw = object(&args.graph);

    let mut shape = ShapeCheck::default();
    shape.root(&raw);
    let mut definition = pick(&raw, ROOT_FIELDS);
    definition.insert("id".to_owned(), "one-off".into());
    definition.insert("name".to_owned(), "one-off".into());
    let definition: WorkflowDefinition = match WORKFLOW_DEFINITION_SCHEMA.read(&Value::Object(definition)) {
        Ok(definition) => definition,
        Err(error) => {
            // What the walk did not say already: the input declarations, and anything only the whole shows.
            let said = !shape.issues.is_empty();
            for issue in &error.issues {
                if !said || issue.path.first().and_then(Segment::as_key) == Some("inputSchema") {
                    shape.add(join("graph", &issue.path), zod_message(issue));
                }
            }
            return refused(shape.issues, Vec::new());
        }
    };

    let mut errors = shape.issues;
    for (name, declaration) in definition.input_schema.iter().flat_map(|schema| &schema.fields) {
        let paths = secret_inputs(declaration, format!("graph.inputSchema.fields.{name}"));
        errors.extend(
            paths
                .into_iter()
                .map(|path| ValidationIssue::new(path, "a one-off workflow cannot take secret or sensitive inputs")),
        );
    }
    let checked = validate_workflow(&definition, &context.validation());
    let graph = OneOffGraph {
        start: definition.start,
        nodes: definition.nodes,
        edges: definition.edges,
        vars: definition.vars,
        input_schema: definition.input_schema,
    };
    let inputs = validate_workflow_inputs(&graph.vars, graph.input_schema.as_ref(), &object(&args.inputs));
    errors.extend(checked.errors.into_iter().map(from_graph));
    errors.extend(inputs.validation.errors.into_iter().map(from_inputs));
    let reach = one_off_reach(&graph, &*context.workflow);
    errors.extend(reach.problems);
    // A published workflow's files can be read too, and are not listed here.
    let unmade = match reach.reached.is_empty() {
        true => unmade_files(&graph),
        false => Vec::new(),
    };
    let unseen = unseen_files(&graph, &unmade);
    errors.extend(unmade);
    errors.extend(unseen);
    let ignored = raw.keys().filter(|key| has(IGNORED_FIELDS, key)).map(|field| {
        let message = "is ignored: Orrery sets a one-off workflow's id and version and names it after the task";
        ValidationIssue::new(format!("graph.{field}"), message)
    });
    let warnings = ignored
        .chain(checked.warnings.into_iter().map(from_graph))
        .chain(inputs.validation.warnings.into_iter().map(from_inputs))
        .collect();
    if !errors.is_empty() {
        return refused(errors, warnings);
    }
    OneOffCheck {
        validation: ValidationResult::new(Vec::new(), capped(warnings)),
        checked: Some(CheckedOneOff {
            revision: one_off_revision(&graph),
            graph,
            vars: inputs.vars,
        }),
    }
}

/// The digest of a checked graph: the same graph has the same one, however it was written.
pub fn one_off_revision(graph: &OneOffGraph) -> String {
    format!(
        "sha256:{}",
        sha256(&json::stringify(&sorted_keys(json::to_value(graph))))
    )
}

/// Keys sorted by code unit. As in any JavaScript object, those that are array indexes stay in front.
fn sorted_keys(value: Value) -> Value {
    match value {
        Value::Array(items) => items.into_iter().map(sorted_keys).collect(),
        Value::Object(fields) => {
            let mut fields: Vec<_> = fields.into_iter().collect();
            fields.sort_by(|(a, _), (b, _)| string::compare(a, b));
            let mut sorted = fields
                .into_iter()
                .map(|(key, value)| (key, sorted_keys(value)))
                .collect();
            json::order_index_keys(&mut sorted);
            Value::Object(sorted)
        }
        value => value,
    }
}

/// The definition a checked graph runs as, under the id the start path gives it.
pub fn one_off_definition(graph: &OneOffGraph, id: &str, task: &str) -> WorkflowDefinition {
    let graph = graph.clone();
    WorkflowDefinition {
        version: "1".to_owned(),
        edges: graph.edges,
        vars: graph.vars,
        input_schema: graph.input_schema,
        ..WorkflowDefinition::new(id.to_owned(), task.to_owned(), graph.start, graph.nodes)
    }
}

/// One thing in a graph that a card has to name.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum OneOffPart {
    /// A prompt sent to an agent.
    Agent {
        path: String,
        node_id: String,
        agent: AgentSelector,
        step: OneOffPrompt,
    },
    /// A published workflow it runs.
    Workflow {
        path: String,
        node_id: String,
        workflow_id: String,
    },
    /// A published workflow chosen by an expression while it runs. Never in a checked one-off graph.
    Choice { path: String, node_id: String },
    /// A place a person is asked, unless `automatic`: then it answers itself.
    Question {
        path: String,
        node_id: String,
        automatic: Option<OneOffAutomatic>,
    },
}

impl OneOffPart {
    pub fn path(&self) -> &str {
        match self {
            Self::Agent { path, .. }
            | Self::Workflow { path, .. }
            | Self::Choice { path, .. }
            | Self::Question { path, .. } => path,
        }
    }

    pub fn node_id(&self) -> &str {
        match self {
            Self::Agent { node_id, .. }
            | Self::Workflow { node_id, .. }
            | Self::Choice { node_id, .. }
            | Self::Question { node_id, .. } => node_id,
        }
    }
}

/// What sends a prompt: an agent step, or a decision an agent makes.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum OneOffPrompt {
    Step(Box<AgentNode>),
    Decision(Box<DecisionSourceAgent>),
}

/// The question answers itself with `option` when `when` holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OneOffAutomatic {
    pub when: String,
    pub option: String,
}

/// Every such part of `graph`, nested graphs included. `path` is `graph` for the paths the check's
/// issues use.
pub fn one_off_parts<'a>(graph: impl Into<Graph<'a>>, path: &str) -> Vec<OneOffPart> {
    let mut parts = Vec::new();
    for Step { node, at, id } in steps(graph.into(), path) {
        let node_id = || id.to_owned();
        let named = |sub: &str, workflow_id: &str| OneOffPart::Workflow {
            path: format!("{at}{sub}"),
            node_id: node_id(),
            workflow_id: workflow_id.to_owned(),
        };
        for (sub, to) in contained(node) {
            if let SubworkflowRef::Workflow(to) = to {
                parts.push(named(&sub, &to.workflow));
            }
        }
        match node {
            NodeDef::Agent(step) => parts.push(OneOffPart::Agent {
                node_id: node_id(),
                agent: step.agent.clone(),
                step: OneOffPrompt::Step(Box::new(step.clone())),
                path: at,
            }),
            NodeDef::Decision(node) => match &node.source {
                DecisionSource::Agent(source) => parts.push(OneOffPart::Agent {
                    path: format!("{at}.source"),
                    node_id: node_id(),
                    agent: source.agent.clone(),
                    step: OneOffPrompt::Decision(Box::new(source.clone())),
                }),
                DecisionSource::Human(_) => parts.push(OneOffPart::Question {
                    node_id: node_id(),
                    automatic: None,
                    path: at,
                }),
                _ => {}
            },
            NodeDef::Gate(gate) => {
                // As the gate's executor: an empty condition never holds, and the first option is the default.
                let when = gate.auto_approve_when.as_ref().filter(|when| !when.is_empty());
                let first = || gate.options.first().map(|option| option.id.clone()).unwrap_or_default();
                let automatic = when.map(|when| OneOffAutomatic {
                    when: when.clone(),
                    option: gate.auto_option.clone().unwrap_or_else(first),
                });
                parts.push(OneOffPart::Question {
                    node_id: node_id(),
                    automatic,
                    path: at,
                });
            }
            NodeDef::Parallel(node) => {
                let chosen = node.for_each.as_ref().and_then(|each| each.workflow.as_deref());
                if let Some(chosen) = chosen.filter(|chosen| !chosen.is_empty()) {
                    parts.push(match literal(chosen) {
                        Some(id) => named(".forEach.workflow", id),
                        None => OneOffPart::Choice {
                            path: format!("{at}.forEach.workflow"),
                            node_id: node_id(),
                        },
                    });
                }
            }
            NodeDef::Subworkflow(node) => parts.push(named(".workflow", &node.workflow)),
            _ => {}
        }
    }
    parts
}

/// The text of an expression that is only a quoted one. It names its workflow; anything with an escape
/// is left as a choice.
fn literal(expression: &str) -> Option<&str> {
    let expression = string::trim(expression);
    let quote = expression.chars().next().filter(|char| matches!(char, '\'' | '"'))?;
    let inner = expression[1..].strip_suffix(quote)?;
    (!inner.is_empty() && !inner.contains(['\'', '"', '\\'])).then_some(inner)
}

/// What a container runs, and where in the node each is.
fn contained(node: &NodeDef) -> Vec<(String, &SubworkflowRef)> {
    match node {
        NodeDef::Loop(node) => vec![(".body".to_owned(), &node.body)],
        NodeDef::Parallel(node) => {
            let branches = node.branches.iter().flatten();
            let branches = branches.map(|(name, to)| (format!(".branches.{name}"), to));
            let body = node.for_each.as_ref().and_then(|each| each.body.as_ref());
            branches
                .chain(body.map(|body| (".forEach.body".to_owned(), body)))
                .collect()
        }
        _ => Vec::new(),
    }
}

struct Step<'a> {
    node: &'a NodeDef,
    at: String,
    id: &'a str,
}

/// Every step of `graph` and of the graphs nested in it, each step before what it contains.
fn steps<'a>(graph: Graph<'a>, path: &str) -> Vec<Step<'a>> {
    // The last is the next: a stack of its own, since a published workflow may nest as deep as a file can.
    let mut waiting = Vec::new();
    let enter = |waiting: &mut Vec<Step<'a>>, graph: Graph<'a>, path: &str| {
        waiting.extend(graph.nodes.iter().rev().map(|(id, node)| Step {
            node,
            at: format!("{path}.nodes.{id}"),
            id,
        }));
    };
    enter(&mut waiting, graph, path);
    let mut found = Vec::new();
    while let Some(step) = waiting.pop() {
        for (sub, to) in contained(step.node).into_iter().rev() {
            if let SubworkflowRef::Graph(to) = to {
                enter(&mut waiting, (&to.graph).into(), &format!("{}{sub}.graph", step.at));
            }
        }
        found.push(step);
    }
    found
}

/// How many names a message lists, and how much of each: a graph may hold long ones, and many issues.
const LISTED: usize = 8;
const LISTED_CHARS: usize = 40;

fn shortened(name: &str) -> String {
    match name.char_indices().nth(LISTED_CHARS) {
        Some((end, _)) => format!("'{}…'", &name[..end]),
        None => format!("'{name}'"),
    }
}

fn listed(names: &IndexSet<String>) -> String {
    let shown: Vec<_> = names.iter().take(LISTED).map(|name| shortened(name)).collect();
    let more = match names.len().saturating_sub(LISTED) {
        0 => String::new(),
        left => format!(" and {left} more"),
    };
    shown.join(", ") + &more
}

/// Files a step cannot do without that no step of `graph` makes, by the name or kind the step asks for:
/// such a run stops there, after the person approved it. Whether the step that makes one comes first is
/// not said.
fn unmade_files(graph: &OneOffGraph) -> Vec<ValidationIssue> {
    struct Wanted {
        path: String,
        name: Option<String>,
        kind: Option<String>,
    }
    // As the engine finds them: an input by its name, else its kind; a decision's file by either.
    fn needs(inputs: &[ArtifactRef], path: &str) -> Vec<Wanted> {
        let given = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
        let needed = inputs.iter().enumerate().filter(|(_, input)| input.required);
        let wanted = needed.map(|(i, input)| {
            let name = given(&input.name);
            Wanted {
                path: format!("{path}.inputs[{i}]"),
                kind: if name.is_none() { given(&input.kind) } else { None },
                name,
            }
        });
        wanted
            .filter(|wanted| wanted.name.is_some() || wanted.kind.is_some())
            .collect()
    }
    let mut names: IndexSet<String> = IndexSet::new();
    let mut kinds: IndexSet<String> = IndexSet::new();
    let mut make = |name: Option<&String>, kind: &str, default: &str| {
        names.insert(name.map_or(default, String::as_str).to_owned());
        kinds.insert(kind.to_owned());
    };
    let mut wanted = Vec::new();
    for Step { node, at, id } in steps(graph.into(), "graph") {
        let read = |name: &str, kind: &str| Wanted {
            path: format!("{at}.source.artifact"),
            name: Some(name.to_owned()),
            kind: Some(kind.to_owned()),
        };
        match node {
            NodeDef::Agent(step) => {
                for file in &step.produces {
                    make(file.name.as_ref(), &file.kind, &file.kind);
                }
                if let Some(output) = &step.output {
                    make(output.name.as_ref(), &output.kind, id);
                }
                wanted.extend(needs(&step.inputs, &at));
            }
            NodeDef::Decision(node) => match &node.source {
                DecisionSource::Artifact(source) => wanted.push(read(&source.artifact, &source.artifact)),
                DecisionSource::Matrix(source) => wanted.push(match source.artifact.as_str() {
                    name @ "decisionMatrix" => read(name, "decision-matrix"),
                    name => read(name, name),
                }),
                DecisionSource::Agent(source) => {
                    match &source.produces {
                        Some(file) => make(file.name.as_ref(), &file.kind, &file.kind),
                        None => make(None, "decision", "decision"),
                    }
                    wanted.extend(needs(&source.inputs, &format!("{at}.source")));
                }
                _ => {}
            },
            _ => {}
        }
    }
    let made = |what: &str, files: &IndexSet<String>| match files.is_empty() {
        true => "no step of this graph makes a file".to_owned(),
        false => format!("the files this graph's steps make are {what} {}", listed(files)),
    };
    let (named, of_kind) = (made("named", &names), made("of kind", &kinds));
    let has = |files: &IndexSet<String>, file: &Option<String>| file.as_ref().is_some_and(|file| files.contains(file));
    let unmade = wanted
        .into_iter()
        .filter(|wanted| !has(&names, &wanted.name) && !has(&kinds, &wanted.kind));
    unmade
        .map(|Wanted { path, name, kind }| {
            let kind = kind.filter(|kind| Some(kind) != name.as_ref());
            let kind = kind.map(|kind| format!("of kind {}", shortened(&kind)));
            let message = match (name, kind) {
                (Some(name), None) => format!("needs a file named {}, but {named}", shortened(&name)),
                (Some(name), Some(kind)) => format!("needs a file named {} or {kind}, but {named}", shortened(&name)),
                (None, kind) => format!("needs a file {}, but {of_kind}", kind.unwrap_or_default()),
            };
            ValidationIssue::new(path, message)
        })
        .collect()
}

/// What a prompt's text shows of the run's files: by `inputs.<name>`, `artifacts.<name>` or
/// `artifactsByKind.<kind>`.
#[derive(Default)]
struct Shown {
    inputs: IndexSet<String>,
    artifacts: IndexSet<String>,
    artifacts_by_kind: IndexSet<String>,
    /// It goes through them all, or picks one while it runs.
    any: bool,
}

impl Shown {
    fn of(prompt: &str) -> Self {
        let mut shown = Self::default();
        for src in template_values(prompt) {
            // The validator says what is wrong with one that does not parse.
            let Ok(expression) = parse_expression(&src) else {
                continue;
            };
            // The last is the next: a stack of its own, since `a + b + …` is as deep as it is long.
            let mut waiting: Vec<&Expr> = vec![&expression];
            while let Some(e) = waiting.pop() {
                let named = match &e.node {
                    ExprNode::Member { obj, prop } => Some((&**obj, prop)),
                    ExprNode::Index { obj, idx } => match &idx.node {
                        ExprNode::Lit(Literal::String(name)) => Some((&**obj, name)),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some((obj, name)) = named
                    && let Some(files) = shown.files(obj)
                {
                    files.insert(name.to_string());
                } else if shown.files(e).is_some() {
                    shown.any = true;
                } else {
                    waiting.extend(below(e).into_iter().rev());
                }
            }
        }
        shown
    }

    fn files(&mut self, e: &Expr) -> Option<&mut IndexSet<String>> {
        match &e.node {
            ExprNode::Ident(name) => match &**name {
                "inputs" => Some(&mut self.inputs),
                "artifacts" => Some(&mut self.artifacts),
                "artifactsByKind" => Some(&mut self.artifacts_by_kind),
                _ => None,
            },
            _ => None,
        }
    }
}

/// The expressions `e` is made of, from left to right.
fn below(e: &Expr) -> Vec<&Expr> {
    match &e.node {
        ExprNode::Lit(_) | ExprNode::Ident(_) => Vec::new(),
        ExprNode::Member { obj, .. } => vec![obj],
        ExprNode::Index { obj, idx } => vec![obj, idx],
        ExprNode::Unary { x, .. } => vec![x],
        ExprNode::Bin { l, r, .. } => vec![l, r],
        ExprNode::Cond { c, a, b } => vec![c, a, b],
        ExprNode::Call { args: items, .. } | ExprNode::List(items) => items.iter().collect(),
    }
}

/// A path as a prompt would write it.
fn plain_path(path: &str) -> &str {
    let path = string::trim(path);
    path.strip_prefix("./").unwrap_or(path)
}

/// Whether `text` names `path`, and not a longer path or word that holds it.
fn names(text: &str, path: &str) -> bool {
    // `notes` is a word. A path under `.orrery/` may follow the workspace's own.
    if !path.contains(['.', '/']) {
        return false;
    }
    let word = |char: char| char.is_ascii_alphanumeric() || char == '_';
    let hidden = path.starts_with(".orrery/");
    let mut from = 0;
    while let Some(found) = text[from..].find(path) {
        let at = from + found;
        let before = text[..at].chars().next_back();
        let mut after = text[at + path.len()..].chars();
        let longer = match after.next() {
            Some('.' | '/') => after.next().is_some_and(word),
            Some(char) => word(char) || char == '-',
            None => false,
        };
        if !longer && !before.is_some_and(|char| word(char) || char == '.' || char == '-' || (char == '/' && !hidden)) {
            return true;
        }
        from = at + text[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Files an agent is told of and never gets. Orrery keeps a produced file with the run, not at its
/// `path`, and an input is only in the prompt where an expression puts it. So each of these runs to its
/// end, and the agent works without what the step before it found (#2770). `unmade` holds the inputs that
/// were answered already.
fn unseen_files(graph: &OneOffGraph, unmade: &[ValidationIssue]) -> Vec<ValidationIssue> {
    struct Made {
        name: String,
        kind: String,
        path: String,
    }
    struct Turn<'a> {
        at: String,
        prompt: Option<&'a str>,
        inputs: &'a [ArtifactRef],
        paths: Vec<String>,
    }
    fn given(text: &Option<String>) -> Option<&String> {
        text.as_ref().filter(|text| !text.is_empty())
    }
    let mut made: Vec<Made> = Vec::new();
    let mut turns = Vec::new();
    for Step { node, at, id } in steps(graph.into(), "graph") {
        let (at, template, prompt, inputs, files): (_, _, _, &[ArtifactRef], &[ArtifactSpec]) = match node {
            NodeDef::Agent(step) => {
                // A typed result has no path.
                if let Some(output) = &step.output {
                    made.push(Made {
                        name: output.name.clone().unwrap_or_else(|| id.to_owned()),
                        kind: output.kind.clone(),
                        path: String::new(),
                    });
                }
                (at, &step.template, &step.prompt, &step.inputs, &step.produces)
            }
            NodeDef::Decision(node) => match &node.source {
                DecisionSource::Agent(source) => {
                    let files = source.produces.as_slice();
                    (
                        format!("{at}.source"),
                        &source.template,
                        &source.prompt,
                        &source.inputs,
                        files,
                    )
                }
                _ => continue,
            },
            _ => continue,
        };
        let paths: Vec<_> = files.iter().map(|file| plain_path(&file.path).to_owned()).collect();
        made.extend(files.iter().zip(&paths).map(|(file, path)| Made {
            name: file.name.as_ref().unwrap_or(&file.kind).clone(),
            kind: file.kind.clone(),
            path: path.clone(),
        }));
        turns.push(Turn {
            at,
            // A template is not read here, so what it shows is not known.
            prompt: prompt.as_deref().filter(|_| given(template).is_none()),
            inputs,
            paths,
        });
    }
    let mut by_path: IndexMap<&str, Vec<&str>> = IndexMap::new();
    for file in &made {
        by_path.entry(&file.path).or_default().push(&file.name);
    }
    let of_kind = |kind: Option<&String>| -> Vec<&str> {
        let files = made.iter().filter(|file| kind.is_none_or(|kind| file.kind == *kind));
        files.map(|file| file.name.as_str()).collect()
    };
    let show = |name: &str| format!("{{{{ inputs[{}].content }}}}", shortened(name));

    let mut issues = Vec::new();
    for Turn {
        at,
        prompt,
        inputs,
        paths,
    } in turns
    {
        let Some(prompt) = prompt else { continue };
        let mut shown = Shown::of(prompt);
        for kind in &shown.artifacts_by_kind {
            let kind = Some(kind).filter(|kind| !kind.is_empty());
            shown.artifacts.extend(of_kind(kind).into_iter().map(str::to_owned));
        }
        for (i, input) in inputs.iter().enumerate() {
            let path = format!("{at}.inputs[{i}]");
            let alias = input.r#as.as_ref().or(input.name.as_ref());
            // Which file one without a name turns out to be is not known, so any that is shown may be it.
            let seen = shown.any
                || match alias.filter(|alias| !alias.is_empty()) {
                    Some(alias) => shown.inputs.contains(alias),
                    None => !shown.inputs.is_empty(),
                }
                || match given(&input.name) {
                    Some(name) => shown.artifacts.contains(name),
                    None => !shown.artifacts.is_empty() || !shown.artifacts_by_kind.is_empty(),
                }
                || input
                    .kind
                    .as_ref()
                    .is_some_and(|kind| shown.artifacts_by_kind.contains(kind));
            if seen || unmade.iter().any(|issue| issue.path == path) {
                continue;
            }
            let first = || of_kind(given(&input.kind)).first().copied().or(input.kind.as_deref());
            let put = show(alias.map(String::as_str).or_else(first).unwrap_or("NAME"));
            issues.push(ValidationIssue::new(
                path,
                format!("the agent does not see this file: put {put} in the prompt"),
            ));
        }
        let aliases: Vec<_> = inputs
            .iter()
            .map(|input| input.r#as.as_ref().or(input.name.as_ref()))
            .collect();
        if aliases.iter().all(|alias| alias.is_some_and(|alias| !alias.is_empty())) {
            let unlisted = shown.inputs.iter().filter(|name| !aliases.contains(&Some(name)));
            issues.extend(unlisted.map(|name| {
                ValidationIssue::new(
                    format!("{at}.prompt"),
                    format!(
                        "inputs[{}] is empty here: list the file under 'inputs' of this step",
                        shortened(name)
                    ),
                )
            }));
        }
        let listed = |name: &str| {
            inputs.iter().any(|input| match given(&input.name) {
                Some(input) => input == name,
                None => of_kind(given(&input.kind)).contains(&name),
            })
        };
        let told = |name: &str| shown.inputs.contains(name) || shown.artifacts.contains(name) || listed(name);
        for (path, files) in &by_path {
            if shown.any
                || paths.iter().any(|own| own == path)
                || files.iter().any(|name| told(name))
                || !names(prompt, path)
            {
                continue;
            }
            let own = match path.starts_with(".orrery/") {
                true => "",
                false => "; if the workspace has a file of its own there, change that 'path'",
            };
            issues.push(ValidationIssue::new(
                format!("{at}.prompt"),
                format!(
                    "names {}, where Orrery does not keep the file {}: list it under 'inputs' and put {} in the prompt{own}",
                    shortened(path),
                    shortened(files[0]),
                    show(files[0]),
                ),
            ));
        }
    }
    issues
}

/// Something a published workflow has that a one-off graph may not: `what` is the field, or `plugin`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OneOffExtra {
    pub path: String,
    pub what: String,
}

impl OneOffExtra {
    fn new(path: impl Into<String>, what: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            what: what.into(),
        }
    }
}

/// One published workflow a one-off graph can reach, itself or through another.
#[derive(Clone, Debug, PartialEq)]
pub struct OneOffReached {
    pub definition: Arc<WorkflowDefinition>,
    /// Its own parts, with paths that begin `workflow(<id>)`.
    pub parts: Vec<OneOffPart>,
    pub extras: Vec<OneOffExtra>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OneOffReach {
    pub reached: Vec<OneOffReached>,
    pub problems: Vec<ValidationIssue>,
}

/// Every published workflow `graph` can reach, once each, and why that list cannot be complete, if
/// it cannot. The walk follows published workflows into each other; one that leads back to itself is
/// not followed twice.
pub fn one_off_reach<'a>(
    graph: impl Into<Graph<'a>>,
    workflow: &dyn Fn(&str) -> Option<Arc<WorkflowDefinition>>,
) -> OneOffReach {
    let mut reached: IndexMap<String, OneOffReached> = IndexMap::new();
    let mut problems = Vec::new();
    // The published workflows being followed, innermost last: what is left of each, and where the graph
    // leads to it.
    let mut following = vec![(leads(&one_off_parts(graph, "graph")), None::<String>)];
    while let Some((parts, from)) = following.last_mut() {
        let Some(Lead { at, to }) = parts.next() else {
            following.pop();
            continue;
        };
        // A problem below the graph is told where the graph leads to it, and names the place itself.
        let path = from.clone().unwrap_or_else(|| at.clone());
        let Some(id) = to else {
            let message =
                format!("{at} chooses a workflow while it runs, so what would run cannot be shown for approval");
            problems.push(ValidationIssue::new(path, message));
            continue;
        };
        if reached.contains_key(&id) {
            continue;
        }
        let Some(definition) = workflow(&id) else {
            // The validator says this of the graph's own references.
            if from.is_some() {
                problems.push(ValidationIssue::new(
                    path,
                    format!("{at} names unknown workflow '{id}'"),
                ));
            }
            continue;
        };
        let at = format!("workflow({id})");
        let parts = one_off_parts(&*definition, &at);
        following.push((leads(&parts), Some(path)));
        let extras = extras(&definition, &at);
        reached.insert(
            id,
            OneOffReached {
                definition,
                parts,
                extras,
            },
        );
    }
    OneOffReach {
        reached: reached.into_values().collect(),
        problems,
    }
}

/// A part that leads to another workflow: the one it names, or `None` when that is chosen while it runs.
struct Lead {
    at: String,
    to: Option<String>,
}

fn leads(parts: &[OneOffPart]) -> std::vec::IntoIter<Lead> {
    let lead = |part: &OneOffPart| {
        let to = match part {
            OneOffPart::Workflow { workflow_id, .. } => Some(workflow_id.clone()),
            OneOffPart::Choice { .. } => None,
            OneOffPart::Agent { .. } | OneOffPart::Question { .. } => return None,
        };
        let at = part.path().to_owned();
        Some(Lead { at, to })
    };
    parts.iter().filter_map(lead).collect::<Vec<_>>().into_iter()
}

/// Fields that let a workflow do nothing more: labels, tighter limits, and what a person may ask for.
const NO_EXTRA: &[&str] = &[
    "meta",
    "revision",
    "usageLimits",
    "id",
    "version",
    "name",
    "description",
    "inputs",
];

/// What `definition` holds that a one-off graph may not. It goes by the same lists as the check, so
/// a field added to workflows later is reported here until someone decides otherwise.
fn extras(definition: &WorkflowDefinition, at: &str) -> Vec<OneOffExtra> {
    let mut found = Vec::new();
    let raw = json::to_value(definition);
    // The scope is looked at by itself, below.
    found.extend(beyond(&raw, &[ROOT_FIELDS, &["capabilities"]].concat(), at));
    // `hooks: true` there only marks that the workflow has hooks, which are reported themselves.
    let scope = raw.get("capabilities").and_then(Value::as_object);
    if scope.is_some_and(|scope| scope.keys().any(|key| key != "hooks")) {
        found.push(OneOffExtra::new(format!("{at}.capabilities"), "capabilities"));
    }
    for (name, input) in definition.input_schema.iter().flat_map(|schema| &schema.fields) {
        let paths = secret_inputs(input, format!("{at}.inputSchema.fields.{name}"));
        found.extend(paths.into_iter().map(|path| OneOffExtra::new(path, "secretInput")));
    }
    for Step { node, at, .. } in steps(definition.into(), at) {
        let Some(step) = step_type(node.r#type()) else {
            found.push(OneOffExtra::new(&*at, "plugin"));
            if node.hooks().is_some() {
                found.push(OneOffExtra::new(format!("{at}.hooks"), "hooks"));
            }
            continue;
        };
        let raw = json::to_value(node);
        found.extend(beyond(&raw, &step.fields, &at));
        if let NodeDef::Decision(_) = node {
            let source = &raw["source"];
            let fields = source["kind"].as_str().and_then(source_fields).unwrap_or_default();
            found.extend(beyond(source, &fields, &format!("{at}.source")));
        }
        if let NodeDef::Parallel(_) = node {
            // `workflow` is a part of its own, or a reason to refuse the graph.
            let fields = [FOR_EACH_FIELDS, &["workflow"]].concat();
            found.extend(beyond(&raw["forEach"], &fields, &format!("{at}.forEach")));
        }
    }
    found
}

fn beyond(raw: &Value, allowed: &[&str], path: &str) -> Vec<OneOffExtra> {
    let fields = raw.as_object().into_iter().flat_map(JsonObject::keys);
    let more = fields.filter(|key| !has(allowed, key) && !has(NO_EXTRA, key));
    more.map(|what| OneOffExtra::new(format!("{path}.{what}"), what))
        .collect()
}

fn refused(errors: Vec<ValidationIssue>, warnings: Vec<ValidationIssue>) -> OneOffCheck {
    OneOffCheck {
        validation: ValidationResult::new(capped(errors), capped(warnings)),
        checked: None,
    }
}

fn capped(issues: Vec<ValidationIssue>) -> Vec<ValidationIssue> {
    let mut unique: Vec<_> = issues.into_iter().collect::<IndexSet<_>>().into_iter().collect();
    let max = ONE_OFF_MAX_ISSUES as usize;
    if unique.len() > max {
        let left = unique.len() - (max - 1);
        unique.truncate(max - 1);
        unique.push(ValidationIssue::new(
            "graph",
            format!("{left} more issues are not listed"),
        ));
    }
    unique
}

fn has(names: &[&str], name: &str) -> bool {
    names.contains(&name)
}

/// `raw` with only `keys`.
fn pick(raw: &JsonObject, keys: &[&str]) -> JsonObject {
    let fields = raw.iter().filter(|(key, _)| has(keys, key));
    fields.map(|(key, value)| (key.clone(), value.clone())).collect()
}

/// The arguments as [`json::parse`] reads them, wherever they are from.
fn object(raw: &IndexMap<String, Value>) -> JsonObject {
    match json::to_value(raw) {
        Value::Object(fields) => fields,
        _ => JsonObject::new(),
    }
}

fn from_graph(issue: ValidationIssue) -> ValidationIssue {
    let path = regexp!(r"^workflow\(one-off\)").replace(&issue.path, "graph");
    let nested = regexp!(
        r"(\.nodes\.[\w-]+\.(?:body|forEach\.body|branches\.[^.]+))(?=\.(?:nodes|edges|start)(?![\w-]))",
        "g"
    );
    ValidationIssue {
        path: nested.replace(&path, "$1.graph"),
        ..issue
    }
}

fn from_inputs(issue: ValidationIssue) -> ValidationIssue {
    match issue.path.strip_prefix("vars") {
        Some(rest) => ValidationIssue {
            path: format!("inputs{rest}"),
            ..issue
        },
        None => issue,
    }
}

fn join(path: &str, parts: &[Segment]) -> String {
    parts.iter().fold(path.to_owned(), |at, part| match part {
        Segment::Index(index) => format!("{at}[{index}]"),
        Segment::Key(key) => format!("{at}.{key}"),
    })
}

/// What each branch of a union wanted, instead of zod's bare "Invalid input".
fn zod_message(issue: &Issue) -> String {
    let errors = match &issue.detail {
        Detail::InvalidUnion { errors } if !errors.is_empty() => errors,
        _ => return issue.message.clone(),
    };
    if issue.path.last().and_then(Segment::as_key) == Some("agent") {
        return r#"must name an agent: "<agent id>", { id: "..." } or { role: "..." }"#.to_owned();
    }
    let wanted = errors.iter().map(|branch| {
        let said = branch.iter().map(|issue| {
            let message = zod_message(issue);
            // Without the dot or bracket that the path begins with.
            match join("", &issue.path).get(1..) {
                Some(at) => format!("{at}: {message}"),
                None => message,
            }
        });
        said.collect::<Vec<_>>().join(", ")
    });
    let wanted: IndexSet<String> = wanted.collect();
    wanted.into_iter().collect::<Vec<_>>().join("; or ")
}

/// Where in `raw` a key is that reading it as `parsed` left out, at any depth.
fn dropped_fields(raw: &Value, parsed: &Value, path: &str) -> Vec<String> {
    match (raw, parsed) {
        (Value::Array(raw), Value::Array(parsed)) => {
            let items = raw.iter().zip(parsed).enumerate();
            items
                .flat_map(|(i, (raw, parsed))| dropped_fields(raw, parsed, &format!("{path}[{i}]")))
                .collect()
        }
        (Value::Object(raw), Value::Object(parsed)) => {
            let fields = raw.iter().flat_map(|(key, value)| {
                let at = format!("{path}.{key}");
                match parsed.get(key) {
                    Some(parsed) => dropped_fields(value, parsed, &at),
                    None => vec![at],
                }
            });
            fields.collect()
        }
        _ => Vec::new(),
    }
}

/// The paths of what is secret in a declaration.
fn secret_inputs(declaration: &WorkflowInputDeclaration, path: String) -> Vec<String> {
    let mut found = Vec::new();
    // The last is the next. A published workflow's declarations may nest as deep as a file can.
    let mut waiting = vec![(declaration, path)];
    while let Some((declaration, path)) = waiting.pop() {
        if declaration.r#type == WorkflowInputType::Secret {
            found.push(format!("{path}.type"));
        }
        if declaration.sensitive == Some(true) {
            found.push(format!("{path}.sensitive"));
        }
        for (name, property) in declaration.properties.iter().flatten().rev() {
            waiting.push((property, format!("{path}.properties.{name}")));
        }
        if let Some(items) = &declaration.items {
            waiting.push((items, format!("{path}.items")));
        }
    }
    found
}

/// Why the arguments cannot be kept as an action, if they cannot.
fn size_problem(args: &CheckOneOffWorkflowArgs) -> Option<String> {
    // Before anything that reads them to the bottom.
    let mut fields = args.graph.values().chain(args.inputs.values());
    if fields.any(|value| nests_past(value, MAX_DEPTH - 2)) {
        return Some(format!("nests deeper than {MAX_DEPTH} levels"));
    }
    let bytes = string::byte_len(&json::stringify(args));
    if bytes as i64 > COORDINATOR_ACTION_ARGS_MAX {
        return Some(format!(
            "the graph and its inputs are {bytes} bytes, over the {COORDINATOR_ACTION_ARGS_MAX} a person can be asked \
             to approve; shorten the prompts or split the task"
        ));
    }
    None
}

/// Whether `value` holds lists and objects inside each other for more than `levels` levels.
fn nests_past(value: &Value, levels: usize) -> bool {
    match value {
        Value::Array(items) => levels == 0 || items.iter().any(|item| nests_past(item, levels - 1)),
        Value::Object(fields) => levels == 0 || fields.values().any(|item| nests_past(item, levels - 1)),
        _ => false,
    }
}
