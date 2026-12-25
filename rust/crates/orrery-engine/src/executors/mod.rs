//! The executors of the built-in node types, from packages/engine/src/executors/.

pub mod agent_step;
pub mod artifact_field;
pub mod basic;
pub mod containers;
pub mod seams;
pub mod usage_hold;

use orrery_base::OrreryError;
use orrery_model::NodeDef;

/// An executor was given another type's node. The registry finds executors by the node's type, so
/// this is a bug in whoever called it.
fn wrong_node(node: &NodeDef, wanted: &str) -> OrreryError {
    OrreryError::plain(format!("the {wanted} executor was given a {} node", node.r#type()))
}
