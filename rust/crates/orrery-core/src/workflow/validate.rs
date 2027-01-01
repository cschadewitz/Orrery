//! Static validation of workflow definitions. Runs at load time and from `orrery validate` so authoring
//! mistakes surface before any agent is spawned.

use std::collections::HashSet;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_js::json::{self, Value};
use orrery_model::artifact::step_output_schema_problem;
use orrery_model::features::{feature_enabled, feature_turn_on};
use orrery_model::revision_input::revision_capability_errors;
use orrery_model::workflow::{Graph, ValidationIssue, ValidationResult};
use orrery_model::{
    AgentNode, AgentSelector, CapabilityScope, CompletionPolicyMode, DecisionNode, DecisionSource, GateNode, LoopNode,
    LoopNodeMode, NodeCollaboration, NodeDef, ParallelNode, SubworkflowRef, WorkflowDefinition, WorkflowInputSchema,
};

use super::graph::{outgoing, reachable};
use super::phone_gate::phone_gate_of;
use super::vars::var_expression;
use crate::expr::check_expression;
use crate::template::check_template;

/// The experimental flag peer collaboration is behind (peers/scope.ts).
const PEER_COLLABORATION_FLAG: &str = "peer-collaboration";

/// One thing a plugin has to say about a custom node's fields. `path` is relative to the node
/// (`.rubric`, `.questions.conflict`), the way the validator's own sub-paths are; a bare segment
/// (`rubric`) is accepted and prefixed. `None` means the node as a whole.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeIssue {
    pub path: Option<String>,
    pub message: String,
}

/// What a custom node's validator reports (#308).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeValidation {
    pub errors: Vec<NodeIssue>,
    pub warnings: Vec<NodeIssue>,
}

/// What a check outside this module found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Issues {
    pub errors: Vec<ValidationIssue>,
    pub warnings: Vec<ValidationIssue>,
}

/// What the validator cannot see in the definition itself. Each question that is `None` is skipped.
#[derive(Clone, Default)]
pub struct ValidationContext<'a> {
    /// Resolve referenced workflow ids (subworkflow / loop / parallel refs).
    pub has_workflow: Option<Rc<dyn Fn(&str) -> bool + 'a>>,
    /// Resolve template ids.
    pub has_template: Option<Rc<dyn Fn(&str) -> bool + 'a>>,
    /// Resolve agent ids / roles.
    pub has_agent: Option<Rc<dyn Fn(&AgentSelector) -> bool + 'a>>,
    /// Check a `custom:*` node's own fields (#308). The core schema keeps custom nodes loose, so this is
    /// where a registered executor's schema gets a say at load time rather than when the run reaches the
    /// node. `None` when nothing has an opinion about this type.
    pub validate_custom_node: Option<Rc<dyn Fn(&NodeDef) -> Option<NodeValidation> + 'a>>,
    /// Resolve one agent step's scoped capabilities (#335) with the same resolver a launch and a session
    /// open use. `workflow_path` and `node_path` prefix the issues it returns. Absent (no config at hand,
    /// as in a bare `orrery validate` of one file) skips the check.
    pub check_capabilities: Option<Rc<dyn Fn(&CapabilityCheck<'_>) -> Issues + 'a>>,
    /// Resolve one agent step's peer collaboration (#373) against the configuration's `collaboration`
    /// with the resolver a launch and a session open use. `path` prefixes the issues it returns. Absent
    /// (no config at hand) skips the cross-check; the flag is still checked.
    pub check_collaboration: Option<Rc<dyn Fn(&CollaborationCheck<'_>) -> Issues + 'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct CollaborationCheck<'a> {
    pub node_id: &'a str,
    pub collaboration: &'a NodeCollaboration,
    /// The path of the node's `collaboration` field.
    pub path: &'a str,
}

#[derive(Clone, Copy, Debug)]
pub struct CapabilityCheck<'a> {
    pub agent: &'a AgentSelector,
    pub workflow: Option<&'a CapabilityScope>,
    pub workflow_path: &'a str,
    pub node_id: &'a str,
    pub node: Option<&'a CapabilityScope>,
    pub node_path: &'a str,
}

pub fn validate_workflow(definition: &WorkflowDefinition, context: &ValidationContext<'_>) -> ValidationResult {
    let path = format!("workflow({})", definition.id);
    let capabilities = definition.capabilities.as_ref().map(CapabilityScope::from);
    let mut checker = Checker {
        context,
        capabilities: capabilities.as_ref(),
        path: &path,
        launch_inputs: definition.input_schema.as_ref(),
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    checker.graph(definition.into(), &path);
    // A workflow-scope problem is found again at every agent step; report it once.
    let unique = |issues: Vec<ValidationIssue>| {
        let mut seen = HashSet::new();
        let first = |issue: &ValidationIssue| seen.insert(issue.clone());
        issues.into_iter().filter(first).collect()
    };
    ValidationResult::new(unique(checker.errors), unique(checker.warnings))
}

/// A step that sends no prompt.
#[derive(Clone, Copy)]
enum NoPrompt {
    /// A code review step (#1176).
    Review,
    /// A command step (#1180).
    Command,
}

/// The parts of an agent step and of an agent's decision that are checked alike.
struct AgentPrompt<'a> {
    template: Option<&'a str>,
    prompt: Option<&'a str>,
    agent: &'a AgentSelector,
    capabilities: Option<&'a CapabilityScope>,
}

/// The workflow's scope and inputs travel with the context into nested graphs.
struct Checker<'a> {
    context: &'a ValidationContext<'a>,
    capabilities: Option<&'a CapabilityScope>,
    path: &'a str,
    /// The root workflow's launch inputs: what a step's `secretEnv` may name (#363).
    launch_inputs: Option<&'a WorkflowInputSchema>,
    errors: Vec<ValidationIssue>,
    warnings: Vec<ValidationIssue>,
}

/// JavaScript's truthiness: an empty text is as good as none.
fn text(value: Option<&String>) -> Option<&str> {
    value.map(String::as_str).filter(|value| !value.is_empty())
}

/// Node types that may end a run: `end`, and custom nodes whose executor can return an outcome.
fn may_be_terminal(node: &NodeDef) -> bool {
    matches!(node, NodeDef::End(_)) || node.r#type().starts_with("custom:")
}

/// A plugin's node-relative issue path as the validator's sub-path: `rubric` and `.rubric` both read
/// `.rubric`.
fn issue_path(path: Option<String>) -> String {
    match path {
        None => String::new(),
        Some(path) if path.is_empty() || path.starts_with(['.', '[']) => path,
        Some(path) => format!(".{path}"),
    }
}

impl Checker<'_> {
    fn err(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.errors.push(ValidationIssue::new(path, message));
    }

    fn warn(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.warnings.push(ValidationIssue::new(path, message));
    }

    fn found(&mut self, issues: Issues) {
        self.errors.extend(issues.errors);
        self.warnings.extend(issues.warnings);
    }

    fn expression(&mut self, source: &str, path: impl FnOnce() -> String) {
        if let Some(message) = check_expression(source) {
            self.err(path(), message);
        }
    }

    fn graph(&mut self, graph: Graph<'_>, path: &str) {
        for (id, node) in graph.nodes {
            let revision = match node {
                NodeDef::Gate(node) => node.revision.as_ref(),
                NodeDef::Decision(node) => node.revision.as_ref(),
                _ => None,
            };
            if let Some(revision) = revision {
                for message in revision_capability_errors(graph.nodes, graph.edges, id, revision) {
                    self.err(format!("nodes.{id}.revision"), message);
                }
            }
        }

        match graph.nodes.get(graph.start) {
            None => self.err(
                format!("{path}.start"),
                format!("start node '{}' does not exist", graph.start),
            ),
            Some(NodeDef::Start(_)) => {}
            Some(_) => self.err(
                format!("{path}.start"),
                format!("start node '{}' must have type 'start'", graph.start),
            ),
        }
        let starts = graph.nodes.values().filter(|node| matches!(node, NodeDef::Start(_)));
        let starts = starts.count();
        if starts != 1 {
            self.err(
                format!("{path}.nodes"),
                format!("graph must contain exactly one start node (found {starts})"),
            );
        }
        // A custom node may end the run itself (its executor returns an outcome), so it counts as a
        // possible terminus.
        if !graph.nodes.values().any(may_be_terminal) {
            self.err(
                format!("{path}.nodes"),
                "graph must contain at least one end node (or a custom node that ends the run)",
            );
        }

        for (i, edge) in graph.edges.iter().enumerate() {
            let at = format!("{path}.edges[{i}]");
            if !graph.nodes.contains_key(&edge.from) {
                self.err(&at, format!("edge source '{}' does not exist", edge.from));
            }
            if !graph.nodes.contains_key(&edge.to) {
                self.err(&at, format!("edge target '{}' does not exist", edge.to));
            }
            if let Some(when) = text(edge.when.as_ref()) {
                self.expression(when, || format!("{at}.when"));
            }
            if let Some(NodeDef::End(_)) = graph.nodes.get(&edge.from) {
                self.err(&at, format!("end node '{}' cannot have outgoing edges", edge.from));
            }
            if edge.to == graph.start {
                self.err(&at, "edges cannot target the start node");
            }
        }

        for (id, node) in graph.nodes {
            let at = format!("{path}.nodes.{id}");
            let edges = outgoing(graph, id).count();
            let unconditional = outgoing(graph, id)
                .filter(|edge| text(edge.when.as_ref()).is_none())
                .count();
            if !may_be_terminal(node) && edges == 0 {
                self.err(&at, format!("node '{id}' has no outgoing edges"));
            }
            match node {
                NodeDef::Decision(_) | NodeDef::Gate(_) => {
                    if unconditional > 1 {
                        self.err(&at, "decision nodes may have at most one unconditional (default) edge");
                    }
                    if edges > 0 && unconditional == edges {
                        self.warn(
                            &at,
                            "decision node has no conditional edges; every choice goes the same way",
                        );
                    }
                    // A gate a phone may answer: what each of its two options does is proved from the graph.
                    for problem in phone_gate_of(graph, id).and_then(Result::err).unwrap_or_default() {
                        self.err(format!("{at}.phone"), problem);
                    }
                }
                NodeDef::End(_) | NodeDef::Custom(_) => {}
                _ if unconditional > 1 => self.err(
                    &at,
                    format!(
                        "node '{id}' has multiple unconditional outgoing edges; add 'when' conditions or use a \
                         parallel node"
                    ),
                ),
                _ => {}
            }
            self.node(node, id, &at, graph);
        }

        let seen = reachable(graph);
        for id in graph.nodes.keys().filter(|id| !seen.contains(id.as_str())) {
            self.warn(
                format!("{path}.nodes.{id}"),
                format!("node '{id}' is unreachable from start"),
            );
        }
    }

    fn node(&mut self, node: &NodeDef, id: &str, at: &str, graph: Graph<'_>) {
        match node {
            NodeDef::Start(_) | NodeDef::End(_) => {}
            NodeDef::Agent(node) => self.agent(node, id, at, graph),
            NodeDef::Decision(node) => self.decision(node, id, at),
            NodeDef::Gate(node) => self.gate(node, at),
            NodeDef::Set(node) => self.vars(&node.vars, at),
            NodeDef::Loop(node) => self.r#loop(node, at),
            NodeDef::Parallel(node) => self.parallel(node, at),
            NodeDef::Subworkflow(node) => {
                self.workflow_ref(&node.workflow, format!("{at}.workflow"));
                self.vars(&node.vars, at);
            }
            NodeDef::Custom(custom) if !custom.r#type.starts_with("custom:") => {
                self.err(at, format!("unknown node type '{}'", custom.r#type));
            }
            NodeDef::Custom(_) => {
                let check = self.context.validate_custom_node.as_ref();
                let found = check.and_then(|check| check(node)).unwrap_or_default();
                for issue in found.errors {
                    self.err(format!("{at}{}", issue_path(issue.path)), issue.message);
                }
                for issue in found.warnings {
                    self.warn(format!("{at}{}", issue_path(issue.path)), issue.message);
                }
            }
        }
    }

    fn workflow_ref(&mut self, workflow: &str, at: String) {
        if self
            .context
            .has_workflow
            .as_ref()
            .is_some_and(|has_workflow| !has_workflow(workflow))
        {
            self.err(at, format!("referenced workflow '{workflow}' is not registered"));
        }
    }

    fn body(&mut self, body: &SubworkflowRef, at: String) {
        match body {
            SubworkflowRef::Workflow(reference) => self.workflow_ref(&reference.workflow, at),
            SubworkflowRef::Graph(inner) => self.graph((&inner.graph).into(), &at),
        }
    }

    /// Every vars-bearing node (set, agent, subworkflow) evaluates `=`-prefixed values as expressions.
    fn vars(&mut self, vars: &IndexMap<String, Value>, at: &str) {
        for (name, value) in vars {
            if let Some(expression) = var_expression(value) {
                self.expression(expression, || format!("{at}.vars.{name}"));
            }
        }
    }

    fn agent_prompt(&mut self, step: &AgentPrompt<'_>, id: &str, at: &str, no_prompt: Option<NoPrompt>) {
        let template = step.template.filter(|template| !template.is_empty());
        let prompt = step.prompt.filter(|prompt| !prompt.is_empty());
        match no_prompt {
            Some(kind) if template.is_some() || prompt.is_some() => {
                let what = match kind {
                    NoPrompt::Review => "a code review step (review)",
                    NoPrompt::Command => "a command step (command)",
                };
                self.err(at, format!("{what} sends no prompt: remove 'template' and 'prompt'"));
            }
            None if template.is_none() && prompt.is_none() => {
                self.err(at, "agent step needs a 'template' id or an inline 'prompt'");
            }
            _ => {}
        }
        if template.is_some() && prompt.is_some() {
            self.err(at, "agent step must not set both 'template' and 'prompt'");
        }
        if let (Some(template), Some(has_template)) = (template, &self.context.has_template)
            && !has_template(template)
        {
            self.err(
                format!("{at}.template"),
                format!("template '{template}' is not registered"),
            );
        }
        if let Some(message) = prompt.and_then(check_template) {
            self.err(format!("{at}.prompt"), message);
        }
        if let Some(has_agent) = &self.context.has_agent
            && !has_agent(step.agent)
        {
            self.err(
                format!("{at}.agent"),
                format!("agent selector {} cannot be resolved", json::stringify(step.agent)),
            );
        } else if let Some(check) = &self.context.check_capabilities {
            let found = check(&CapabilityCheck {
                agent: step.agent,
                workflow: self.capabilities,
                workflow_path: self.path,
                node_id: id,
                node: step.capabilities,
                node_path: at,
            });
            self.found(found);
        }
    }

    fn agent(&mut self, node: &AgentNode, id: &str, at: &str, graph: Graph<'_>) {
        let no_prompt = if node.review.is_some() {
            Some(NoPrompt::Review)
        } else {
            node.command.as_ref().map(|_| NoPrompt::Command)
        };
        let step = AgentPrompt {
            template: node.template.as_deref(),
            prompt: node.prompt.as_deref(),
            agent: &node.agent,
            capabilities: node.capabilities.as_ref(),
        };
        self.agent_prompt(&step, id, at, no_prompt);
        self.vars(&node.vars, at);
        for (name, input) in node.secret_env.iter().flatten() {
            let declared = self.launch_inputs.and_then(|schema| schema.fields.get(input));
            if declared.is_none_or(|declared| declared.r#type.as_str() != "secret") {
                self.err(
                    format!("{at}.secretEnv.{name}"),
                    format!("'{input}' is not a launch input of type 'secret' in this workflow's inputSchema"),
                );
            }
        }
        for (i, input) in node.inputs.iter().enumerate() {
            let from = text(input.from_node.as_ref());
            if let Some(from) = from.filter(|from| !graph.nodes.contains_key(*from)) {
                self.err(
                    format!("{at}.inputs[{i}]"),
                    format!("input references unknown node '{from}'"),
                );
            }
            if text(input.kind.as_ref()).is_none() && text(input.name.as_ref()).is_none() && from.is_none() {
                self.err(format!("{at}.inputs[{i}]"), "artifact ref needs kind, name or fromNode");
            }
        }
        for (i, output) in node.produces.iter().enumerate() {
            if let Some(message) = check_template(&output.path) {
                self.err(format!("{at}.produces[{i}].path"), message);
            }
        }
        if let Some(collaboration) = &node.collaboration {
            let at = format!("{at}.collaboration");
            // Peer collaboration (#373) is refused, never ignored, while its flag is off.
            if !feature_enabled(PEER_COLLABORATION_FLAG) {
                self.err(
                    at,
                    format!(
                        "peer collaboration is experimental and off here: it needs {}",
                        feature_turn_on(PEER_COLLABORATION_FLAG)
                    ),
                );
            } else if no_prompt.is_some() {
                self.err(
                    at,
                    "a code review or command step has no prompt turn, so it cannot collaborate",
                );
            } else if let Some(check) = &self.context.check_collaboration {
                let found = check(&CollaborationCheck {
                    node_id: id,
                    collaboration,
                    path: &at,
                });
                self.found(found);
            }
        }
        // A fork (#1140) branches the session of an agent step of the same graph.
        if let Some(fork) = &node.fork {
            let from = &fork.from;
            let message = match graph.nodes.get(from) {
                None => Some(format!("fork references unknown node '{from}'")),
                Some(_) if from == id => Some("a step cannot fork its own session".to_owned()),
                Some(NodeDef::Agent(_)) => None,
                Some(_) => Some(format!("fork.from '{from}' is not an agent node")),
            };
            if let Some(message) = message {
                self.err(format!("{at}.fork.from"), message);
            }
        }
        if let Some(output) = &node.output {
            if let Some(message) = step_output_schema_problem(&output.schema) {
                self.err(format!("{at}.output.schema"), message);
            }
            // An artifact-present step is cancelled once its files exist, before any final answer.
            if node.completion.mode == CompletionPolicyMode::ArtifactPresent {
                self.err(
                    format!("{at}.output"),
                    "a step with a typed result (output) needs completion.mode 'turn-end'",
                );
            }
        }
        // Role subagents (#1141): one definition per role.
        let mut roles = HashSet::new();
        for (i, subagent) in node.subagents.iter().flatten().enumerate() {
            if !roles.insert(&subagent.role) {
                self.err(
                    format!("{at}.subagents[{i}].role"),
                    format!("role '{}' is defined as a subagent twice", subagent.role),
                );
            }
        }
        if node.review.is_some() {
            self.review_step(node, at);
        }
        if node.command.is_some() {
            self.command_step(node, at);
        }
        // artifact-present only ever waits for *required* deliverables; with none there is nothing to
        // watch and the step silently behaves like turn-end.
        if node.completion.mode == CompletionPolicyMode::ArtifactPresent
            && !node.produces.iter().any(|output| output.required)
        {
            self.warn(
                format!("{at}.completion.mode"),
                "completion.mode 'artifact-present' has no required deliverable to wait for; the step behaves like \
                 'turn-end' (mark a deliverable required: true or use mode: turn-end)",
            );
        }
    }

    /// The review is the whole turn, read-only: nothing to render into a prompt, no files written.
    fn review_step(&mut self, node: &AgentNode, at: &str) {
        if !node.inputs.is_empty() {
            self.err(
                format!("{at}.inputs"),
                "a code review step (review) sends no prompt, so it takes no inputs",
            );
        }
        if !node.produces.is_empty() {
            self.err(
                format!("{at}.produces"),
                "a code review step (review) cannot write, so it has no deliverables (produces)",
            );
        }
        if node.output.is_some() {
            self.err(
                format!("{at}.output"),
                "a code review step (review) records its findings; it takes no typed result (output)",
            );
        }
        if node.completion.mode != CompletionPolicyMode::TurnEnd {
            self.err(
                format!("{at}.completion.mode"),
                "a code review step (review) needs completion.mode 'turn-end'",
            );
        }
    }

    /// The command is the whole step: no prompt to render, nothing else asked of the agent.
    fn command_step(&mut self, node: &AgentNode, at: &str) {
        if node.review.is_some() {
            self.err(
                format!("{at}.command"),
                "a step is a command step (command) or a code review step (review), not both",
            );
        }
        if !node.inputs.is_empty() {
            self.err(
                format!("{at}.inputs"),
                "a command step (command) sends no prompt, so it takes no inputs",
            );
        }
        if !node.produces.is_empty() {
            self.err(
                format!("{at}.produces"),
                "a command step (command) records its output; it has no deliverables (produces)",
            );
        }
        if node.output.is_some() {
            self.err(
                format!("{at}.output"),
                "a command step (command) records its output; it takes no typed result (output)",
            );
        }
        if node.completion.mode != CompletionPolicyMode::TurnEnd {
            self.err(
                format!("{at}.completion.mode"),
                "a command step (command) needs completion.mode 'turn-end'",
            );
        }
    }

    fn decision(&mut self, node: &DecisionNode, id: &str, at: &str) {
        match &node.source {
            DecisionSource::Expression(source) => self.expression(&source.expr, || format!("{at}.source.expr")),
            DecisionSource::Agent(source) => {
                let step = AgentPrompt {
                    template: source.template.as_deref(),
                    prompt: source.prompt.as_deref(),
                    agent: &source.agent,
                    capabilities: source.capabilities.as_ref(),
                };
                self.agent_prompt(&step, id, &format!("{at}.source"), None);
            }
            DecisionSource::Artifact(_) | DecisionSource::Human(_) | DecisionSource::Matrix(_) => {}
        }
        // Options are `{ id, label, ... }` since #247, and `defaultOption` names an id: the same thing an
        // edge's `when: choice == '...'` compares, not the words on the button.
        if let Some(default) = text(node.default_option.as_ref())
            && !node.options.iter().any(|option| option.id == default)
        {
            self.err(format!("{at}.defaultOption"), "defaultOption must be one of options");
        }
    }

    fn gate(&mut self, node: &GateNode, at: &str) {
        let Some(condition) = text(node.auto_approve_when.as_ref()) else {
            return;
        };
        self.expression(condition, || format!("{at}.autoApproveWhen"));
        // An id, for the same reason `defaultOption` is one.
        if let Some(auto) = text(node.auto_option.as_ref())
            && !node.options.iter().any(|option| option.id == auto)
        {
            self.err(format!("{at}.autoOption"), "autoOption must be one of options");
        }
    }

    fn r#loop(&mut self, node: &LoopNode, at: &str) {
        if node.mode == LoopNodeMode::ForEach {
            match text(node.items.as_ref()) {
                None => self.err(format!("{at}.items"), "forEach loop needs 'items'"),
                Some(items) => self.expression(items, || format!("{at}.items")),
            }
        } else {
            match text(node.condition.as_ref()) {
                None => self.err(
                    format!("{at}.condition"),
                    format!("{} loop needs 'condition'", node.mode),
                ),
                Some(condition) => self.expression(condition, || format!("{at}.condition")),
            }
        }
        self.body(&node.body, format!("{at}.body"));
    }

    fn parallel(&mut self, node: &ParallelNode, at: &str) {
        match (&node.branches, &node.for_each) {
            (None, None) => self.err(at, "parallel node needs 'branches' or 'forEach'"),
            (Some(_), Some(_)) => self.err(at, "parallel node must not set both 'branches' and 'forEach'"),
            _ => {}
        }
        for (name, branch) in node.branches.iter().flatten() {
            self.body(branch, format!("{at}.branches.{name}"));
        }
        let Some(each) = &node.for_each else {
            return;
        };
        let at = format!("{at}.forEach");
        let fields = [
            ("items", Some(&each.items)),
            ("key", each.key.as_ref()),
            ("dependsOn", each.depends_on.as_ref()),
            ("workflow", each.workflow.as_ref()),
            ("workItemId", each.work_item_id.as_ref()),
        ];
        for (field, expression) in fields {
            if let Some(expression) = text(expression) {
                self.expression(expression, || format!("{at}.{field}"));
            }
        }
        if text(each.depends_on.as_ref()).is_some() && text(each.key.as_ref()).is_none() {
            self.warn(
                format!("{at}.dependsOn"),
                "forEach.dependsOn without forEach.key compares against item indexes; set 'key' to something stable",
            );
        }
        if each.body.is_none() && text(each.workflow.as_ref()).is_none() {
            self.err(
                &at,
                "forEach needs a 'body' to run per item, a 'workflow' expression naming one, or both",
            );
        }
        if let Some(body) = &each.body {
            self.body(body, format!("{at}.body"));
        }
    }
}
