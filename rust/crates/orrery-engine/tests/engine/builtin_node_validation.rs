//! Builtin field failures agree at load time and runtime, before any context services are used. From
//! packages/engine/test/builtin-node-validation.test.ts.

use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Clock, ErrorCode, Json, JsonObject, Logger, Result, json};
use orrery_core::expr::{JsObject, JsValue};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{NodeValidation, WorkflowRegistry};
use orrery_engine::executors::builtin_executors;
use orrery_js::json::{Exotic, stringify};
use orrery_model::workflow::{ValidationIssue, ValidationResult};
use orrery_model::{
    AgentSelector, Artifact, ArtifactRef, ArtifactSpec, CustomNode, NodeDef, OrreryEvent, RunState, StepRun,
    WorkflowDefinition, Workspace,
};
use orrery_run::Services;
use orrery_run::human_input::HumanInputPort;
use orrery_run::model::{AgentRegistry, EventDraft, NodeIssue};
use orrery_run::run_context::RunContext;
use orrery_run::step::{
    ArtifactProvenanceInput, ChildTarget, RecordArtifact, ResolvedArtifact, RunChildOptions, StepContext, StepOutcome,
    StepSession, StepSessionOptions,
};
use orrery_store::Stores;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::custom_node_validation::{Checked, issue, validate};
use crate::support::workflow;

const TYPES: [&str; 6] = [
    "custom:plan-register",
    "custom:decision-matrix",
    "custom:plan-schedule",
    "custom:plan-dispatch",
    "custom:plan-await",
    "custom:materialize-work-items",
];

/// `node`, called `check`, between a start and an end.
pub fn definition(node: &Json) -> WorkflowDefinition {
    workflow(&stringify(&json!({
        "id": "builtin",
        "name": "Builtin",
        "start": "s",
        "nodes": { "s": { "type": "start" }, "check": node, "e": { "type": "end" } },
        "edges": [{ "from": "s", "to": "check" }, { "from": "check", "to": "e" }],
    })))
}

/// The node called `check`, read by the workflow schema.
fn checked(node: &Json) -> NodeDef {
    definition(node).nodes["check"].clone()
}

/// What the node's own executor has against its fields.
fn errors_of(node: &NodeDef) -> Vec<NodeIssue> {
    builtin_executors().validate_node(node).expect("an opinion").errors
}

fn paths(issues: &[NodeIssue]) -> Vec<&str> {
    let paths = issues.iter().map(|issue| issue.path.as_deref());
    paths.map(Option::unwrap_or_default).collect()
}

/// A step that knows its node and has nothing else. Whoever reaches for more fails the test.
struct Bare(Rc<NodeDef>);

macro_rules! absent {
    ($what:literal) => {
        panic!(concat!("the node was not checked before using ", $what))
    };
}

#[async_trait(?Send)]
impl StepContext for Bare {
    fn node(&self) -> &Rc<NodeDef> {
        &self.0
    }

    fn node_id(&self) -> &'static str {
        "check"
    }

    fn run(&self) -> &Rc<RunContext> {
        absent!("the run")
    }

    fn step(&self) -> StepRun {
        absent!("the step")
    }

    fn step_id(&self) -> &str {
        absent!("the step")
    }

    fn definition(&self) -> &Arc<WorkflowDefinition> {
        absent!("the definition")
    }

    fn workspace(&self) -> &Workspace {
        absent!("the workspace")
    }

    fn signal(&self) -> &AbortSignal {
        absent!("the signal")
    }

    fn logger(&self) -> &Rc<dyn Logger> {
        absent!("the logger")
    }

    fn clock(&self) -> &Rc<dyn Clock> {
        absent!("the clock")
    }

    fn artifact_watch_poll_ms(&self) -> Option<i64> {
        absent!("the poll interval")
    }

    fn stores(&self) -> &Rc<Stores> {
        absent!("the stores")
    }

    fn agents(&self) -> &Rc<AgentRegistry> {
        absent!("the agents")
    }

    fn templates(&self) -> &Rc<TemplateRegistry> {
        absent!("the templates")
    }

    fn workflows(&self) -> &Rc<WorkflowRegistry> {
        absent!("the workflows")
    }

    fn human_input(&self) -> &Rc<dyn HumanInputPort> {
        absent!("human input")
    }

    fn services(&self) -> &Services {
        absent!("the services")
    }

    async fn emit(&self, _: EventDraft) -> Result<OrreryEvent> {
        absent!("the log")
    }

    async fn eval_context(&self, _: Option<JsonObject>) -> Result<JsonObject> {
        absent!("the context")
    }

    async fn evaluate(&self, _: &str, _: Option<JsonObject>) -> Result<JsValue> {
        absent!("an expression")
    }

    async fn render(&self, _: &str, _: Option<JsObject>) -> Result<String> {
        absent!("a template")
    }

    async fn resolve_inputs(&self, _: &[ArtifactRef]) -> Result<Vec<Option<ResolvedArtifact>>> {
        absent!("an artifact")
    }

    async fn record_artifact(&self, _: &ArtifactSpec, _: &str, _: RecordArtifact) -> Result<Artifact> {
        absent!("the artifacts")
    }

    async fn record_binary_artifact(
        &self,
        _: &ArtifactSpec,
        _: &str,
        _: Vec<u8>,
        _: ArtifactProvenanceInput,
    ) -> Result<Artifact> {
        absent!("the artifacts")
    }

    async fn run_child(&self, _: ChildTarget, _: RunChildOptions) -> Result<RunState> {
        absent!("a child run")
    }

    async fn open_session(&self, _: &AgentSelector, _: StepSessionOptions) -> Result<StepSession> {
        absent!("an agent")
    }
}

/// The definition is only borrowed, so validating it cannot change it.
#[test]
fn accepts_omitted_defaults() {
    for node_type in TYPES {
        let node = json!({ "type": node_type, "meta": { "owner": "test" }, "extra": "extension" });
        let result = validate(&definition(&node), &builtin_executors());
        assert_eq!(result, ValidationResult::new(vec![], vec![]), "{node_type}");
    }
}

#[test]
fn rejects_an_invalid_field_before_using_runtime_services() {
    local(async {
        for (node_type, field, value) in [
            ("custom:plan-register", "artifact", json!(12)),
            ("custom:plan-register", "plan", json!(false)),
            ("custom:plan-register", "planName", json!([])),
            ("custom:decision-matrix", "artifact", json!(false)),
            ("custom:decision-matrix", "decision", json!({})),
            ("custom:plan-schedule", "plan", json!(12)),
            ("custom:plan-schedule", "artifactPath", json!(false)),
            ("custom:plan-schedule", "record", json!("false")),
            ("custom:plan-schedule", "policy", json!([])),
            ("custom:plan-dispatch", "workflow", json!(12)),
            ("custom:plan-dispatch", "workflow", json!("")),
            ("custom:plan-dispatch", "concurrency", json!("four")),
            ("custom:plan-dispatch", "concurrency", json!(0)),
            ("custom:plan-dispatch", "concurrency", json!(1.5)),
            ("custom:plan-dispatch", "scope", json!("all")),
            ("custom:plan-dispatch", "leavesOnly", json!("false")),
            ("custom:plan-dispatch", "failFast", json!(1)),
            ("custom:plan-dispatch", "onWaiting", json!("forever")),
            ("custom:plan-dispatch", "pollMs", json!(0)),
            ("custom:plan-dispatch", "pollMs", json!("100")),
            ("custom:plan-dispatch", "waitTimeoutMs", json!(-1)),
            ("custom:plan-dispatch", "waitTimeoutMs", json!(0.5)),
            ("custom:plan-dispatch", "policy", json!("fifo")),
            ("custom:plan-await", "phase", json!(1)),
            ("custom:plan-await", "phase", json!("")),
            ("custom:plan-await", "pollMs", json!(-1)),
            ("custom:plan-await", "timeoutMs", json!(0)),
            ("custom:plan-await", "timeoutMs", json!("200")),
            ("custom:materialize-work-items", "artifact", json!([])),
            ("custom:materialize-work-items", "artifact", json!("")),
        ] {
            let case = format!("{node_type}.{field} = {value}");
            let definition = definition(&json!({ "type": node_type, field: value }));
            let node = definition.nodes["check"].clone();
            let issues = errors_of(&node);
            assert!(!issues.is_empty(), "{case}");
            assert!(paths(&issues).iter().all(|path| *path == field), "{case}: {issues:?}");

            let validation = validate(&definition, &builtin_executors());
            assert!(!validation.ok, "{case}");
            let prefixed = issues.iter().map(|issue| {
                let path = format!("workflow(builtin).nodes.check.{field}");
                ValidationIssue::new(path, &issue.message)
            });
            assert_eq!(validation.errors, Vec::from_iter(prefixed), "{case}");

            // Parsing must finish before artifact, store, plan or agent access.
            let executor = builtin_executors().get(node_type).unwrap();
            let outcome = executor.execute(Rc::new(Bare(Rc::new(node)))).await.unwrap();
            let StepOutcome::Failed { error, retryable, .. } = outcome else {
                panic!("{case}: {outcome:?}")
            };
            assert!(!retryable, "{case}");
            assert_eq!(error.code, ErrorCode::WorkflowInvalid, "{case}");
            let reported = issues
                .iter()
                .map(|issue| json!({ "path": issue.path, "message": issue.message }));
            assert_eq!(error.details.unwrap()["issues"], Json::from_iter(reported), "{case}");
        }
    });
}

#[test]
fn does_not_treat_explicit_null_as_an_omission() {
    for node_type in TYPES {
        let field = match node_type {
            "custom:plan-await" => "phase",
            "custom:plan-dispatch" => "scope",
            "custom:plan-schedule" => "record",
            _ => "artifact",
        };
        let errors = errors_of(&checked(&json!({ "type": node_type, field: null })));
        assert_eq!(paths(&errors), [field], "{node_type}");
    }
}

#[test]
fn checks_nested_policy_fields() {
    let policy = json!({
        "strategy": "fast",
        "concurrency": "two",
        "riskAppetite": "none",
        "holdAboveAppetite": "yes",
        "mitigateFirst": 1,
        "orderSoftDependencies": null,
        "weights": {
            "criticalPath": -1, "dependents": "two", "risk": false, "mitigation": -2, "priority": null, "age": -1,
        },
    });
    for node_type in ["custom:plan-schedule", "custom:plan-dispatch"] {
        let errors = errors_of(&checked(&json!({ "type": node_type, "policy": policy })));
        assert_eq!(
            paths(&errors),
            [
                "policy.strategy",
                "policy.weights.criticalPath",
                "policy.weights.dependents",
                "policy.weights.risk",
                "policy.weights.mitigation",
                "policy.weights.priority",
                "policy.weights.age",
                "policy.concurrency",
                "policy.riskAppetite",
                "policy.holdAboveAppetite",
                "policy.mitigateFirst",
                "policy.orderSoftDependencies",
            ],
            "{node_type}"
        );
    }
}

#[test]
fn prefixes_builtin_failures_in_nested_graphs_once_and_leaves_warnings_non_blocking() {
    let executors = builtin_executors();
    executors.register(Rc::new(Checked {
        node_type: "custom:warning",
        check: |_| NodeValidation {
            warnings: vec![issue("hint", "Advisory")],
            ..NodeValidation::default()
        },
    }));
    let nested = |node: Json| {
        let graph = json!({
            "start": "s",
            "nodes": { "s": { "type": "start" }, "check": node, "e": { "type": "end" } },
            "edges": [{ "from": "s", "to": "check" }, { "from": "check", "to": "e" }],
        });
        let parallel = json!({ "type": "parallel", "branches": { "first": { "graph": graph } } });
        validate(&definition(&parallel), &executors)
    };
    let failed = nested(json!({ "type": "custom:plan-dispatch", "policy": { "weights": { "age": -1 } } }));
    let paths: Vec<&str> = failed.errors.iter().map(|error| &*error.path).collect();
    assert_eq!(
        paths,
        ["workflow(builtin).nodes.check.branches.first.nodes.check.policy.weights.age"]
    );
    let hint = ValidationIssue::new(
        "workflow(builtin).nodes.check.branches.first.nodes.check.hint",
        "Advisory",
    );
    let warned = nested(json!({ "type": "custom:warning" }));
    assert_eq!(warned, ValidationResult::new(vec![], vec![hint]));
}

#[test]
fn preserves_supported_strings_and_sentinel_values() {
    for node in [
        json!({ "type": "custom:plan-register", "plan": "{{ vars.plan }}", "planName": "Plan {{ vars.title }}" }),
        json!({ "type": "custom:decision-matrix", "decision": "{{ vars.decision.key }}" }),
        json!({
            "type": "custom:plan-schedule",
            "plan": "{{ vars.plan }}",
            "artifactPath": "{{ vars.path }}/schedule.md",
        }),
        json!({ "type": "custom:plan-schedule", "artifactPath": "", "record": false, "policy": {} }),
        json!({ "type": "custom:plan-dispatch", "waitTimeoutMs": 0, "leavesOnly": false, "failFast": false }),
        json!({ "type": "custom:plan-await", "phase": "custom-phase" }),
    ] {
        let mut definition = definition(&node);
        definition.edges[0].when = Some("vars.enabled == true".to_owned());
        let result = validate(&definition, &builtin_executors());
        assert!(result.ok, "{node}: {:?}", result.errors);
    }
}

#[test]
fn rejects_non_finite_numbers() {
    for concurrency in [Exotic::NaN, Exotic::Infinity, Exotic::NegativeInfinity] {
        let mut node = CustomNode::new("custom:plan-dispatch".to_owned());
        let value = concurrency.clone().into_value();
        node.extra.insert("concurrency".to_owned(), value);
        let errors = errors_of(&NodeDef::Custom(node));
        assert_eq!(paths(&errors)[0], "concurrency", "{concurrency:?}");
    }
}
