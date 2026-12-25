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
use orrery_core::workflow::evaluate_vars;
use orrery_model::NodeDef;
use orrery_run::step::{NodeExecutorRegistry, StepContext};

/// The executors of the node types the engine itself runs. The daemon adds those of planning, project
/// memory and feedback triggers.
pub fn builtin_executors() -> NodeExecutorRegistry {
    let registry = NodeExecutorRegistry::new();
    registry
        .register(Rc::new(basic::StartExecutor))
        .register(Rc::new(basic::EndExecutor))
        .register(Rc::new(basic::SetExecutor))
        .register(Rc::new(agent_step::AgentExecutor))
        .register(Rc::new(basic::DecisionExecutor))
        .register(Rc::new(basic::GateExecutor))
        .register(Rc::new(containers::LoopExecutor))
        .register(Rc::new(containers::ParallelExecutor))
        .register(Rc::new(containers::SubworkflowExecutor));
    registry
}

/// An executor was given another type's node. The registry finds executors by the node's type, so
/// this is a bug in whoever called it.
fn wrong_node(node: &NodeDef, wanted: &str) -> OrreryError {
    OrreryError::plain(format!("the {wanted} executor was given a {} node", node.r#type()))
}

/// A node's `vars` as run vars: `=` expressions evaluated, one that came to `undefined` left out.
async fn node_vars(ctx: &dyn StepContext, vars: &IndexMap<String, Json>) -> Result<JsonObject> {
    let values = evaluate_vars(vars, async |expression| ctx.evaluate(expression, None).await).await?;
    let values = values
        .into_iter()
        .filter_map(|(name, value)| Some((name, value.to_json()?)));
    Ok(values.collect())
}
