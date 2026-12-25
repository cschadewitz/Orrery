//! The JEV evaluation plugin, which registers `custom:jev-eval`. It is configured from the
//! environment (`TYPESAFE_API_KEY`, `ORRERY_JEV_MODEL`, `TYPESAFE_BASE_URL`) at the moment a node
//! runs, so loading the plugin without credentials costs nothing and only an evaluation fails.

use std::rc::Rc;

use orrery_run::step::NodeExecutorRegistry;

use super::{JevEvalExecutor, JevEvalOptions};

/// What `plugins:` in orrery.config.yaml names it by.
pub const JEV_EVAL_PLUGIN: &str = "@orrery/integrations/jev-eval";
/// The plugin's own name, as the log has it.
pub const JEV_EVAL_NAME: &str = "jev-eval";

pub fn register_jev_eval(executors: &NodeExecutorRegistry, options: JevEvalOptions) {
    executors.register(Rc::new(JevEvalExecutor::new(options)));
}
