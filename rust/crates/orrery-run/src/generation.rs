//! One loaded configuration, from packages/engine/src/configuration-generation.ts.

use std::rc::Rc;

use crate::model::{AgentRegistry, GenerationSnapshot, TemplateRegistry, WorkflowRegistry};
use crate::step::NodeExecutorRegistry;

/// A configuration a run was admitted under, with the registries made from it. Two runs share a
/// generation when they hold the same `Rc`.
#[derive(Clone)]
pub struct GenerationMaterial {
    pub snapshot: Rc<GenerationSnapshot>,
    pub agents: Rc<AgentRegistry>,
    pub workflows: Rc<WorkflowRegistry>,
    pub templates: Rc<TemplateRegistry>,
    pub executors: Option<Rc<NodeExecutorRegistry>>,
}
