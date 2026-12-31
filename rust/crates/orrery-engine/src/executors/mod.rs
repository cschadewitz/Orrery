//! The executors of the built-in node types, from packages/engine/src/executors/.

pub mod agent_step;
pub mod artifact_field;
pub mod basic;
pub mod containers;
pub mod seams;
pub mod usage_hold;

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{Json, JsonObject, OrreryError, Result};
use orrery_core::expr::JsObject;
use orrery_core::workflow::evaluate_vars;
use orrery_memory::{memory_consolidate_executor, memory_evidence_executor};
use orrery_model::NodeDef;
use orrery_plan::{
    DecisionMatrixExecutor, MaterializeWorkItemsExecutor, PlanAwaitExecutor, PlanDispatchExecutor,
    PlanRegisterExecutor, PlanScheduleExecutor,
};
use orrery_run::step::{NodeExecutor, NodeExecutorRegistry, StepContext};

use agent_step::AgentExecutor;
use basic::{DecisionExecutor, EndExecutor, GateExecutor, SetExecutor, StartExecutor};
use containers::{LoopExecutor, ParallelExecutor, SubworkflowExecutor};

use crate::evals::given::EvalGivenExecutor;

/// `builtinExecutors()`: the node types that every workflow may use, the program-level and planning
/// custom nodes among them.
///
/// The memory consolidation nodes are unbound until a daemon with project memory binds them
/// (`bind_memory_consolidation`): they refuse to run, but a workflow naming them validates everywhere.
/// TypeScript registers the address-feedback nodes here in the same way. Their crate is above this
/// one, so the daemon registers them where it makes its registry.
pub fn builtin_executors() -> NodeExecutorRegistry {
    let registry = NodeExecutorRegistry::new();
    let builtin: [Rc<dyn NodeExecutor>; 18] = [
        Rc::new(StartExecutor),
        Rc::new(EndExecutor),
        Rc::new(SetExecutor),
        Rc::new(AgentExecutor),
        Rc::new(DecisionExecutor),
        Rc::new(GateExecutor),
        Rc::new(LoopExecutor),
        Rc::new(ParallelExecutor),
        Rc::new(SubworkflowExecutor),
        Rc::new(MaterializeWorkItemsExecutor),
        Rc::new(PlanRegisterExecutor),
        Rc::new(DecisionMatrixExecutor),
        Rc::new(PlanScheduleExecutor),
        Rc::new(PlanDispatchExecutor),
        Rc::new(PlanAwaitExecutor),
        Rc::new(EvalGivenExecutor),
        memory_evidence_executor(None),
        memory_consolidate_executor(None, None),
    ];
    for executor in builtin {
        registry.register(executor);
    }
    registry
}

/// An executor was given another type's node. The registry finds executors by the node's type, so
/// this is a bug in whoever called it.
pub(crate) fn wrong_node(node: &NodeDef, wanted: &str) -> OrreryError {
    OrreryError::plain(format!("the {wanted} executor was given a {} node", node.r#type()))
}

/// A node's `vars`, their `=` expressions evaluated. One that came to `undefined` still hides the run's var of
/// that name.
pub(crate) async fn node_vars(ctx: &dyn StepContext, vars: &IndexMap<String, Json>) -> Result<JsObject> {
    let values = evaluate_vars(vars, async |expression| ctx.evaluate(expression, None).await).await?;
    let named = values.into_iter().map(|(name, value)| (Rc::from(name), value));
    Ok(named.collect())
}

/// `vars` as a run's state keeps them (a number that JSON has no form for is an `Exotic`), without those that
/// are `undefined`, and the names of these.
pub(crate) fn json_vars(vars: &JsObject) -> (JsonObject, Vec<String>) {
    let mut undefined = Vec::new();
    let mut json = JsonObject::new();
    for (name, value) in vars {
        match value.to_json() {
            Some(_) => _ = json.insert(name.to_string(), value.to_value()),
            None => undefined.push(name.to_string()),
        }
    }
    (json, undefined)
}
