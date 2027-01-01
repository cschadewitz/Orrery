//! What the orchestrator gives one step beyond [`StepContext`]: the seams of features that are on
//! for it. In TypeScript they are optional fields of the step context.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::revision::seam::{DeclareRevision, RevisionInput};
use orrery_base::{LocalBoxFuture, Result};
use orrery_contracts::agents::TurnCollaboration;
use orrery_core::memory::MemoryBrief;
use orrery_hooks::lifecycle::completion_gates::StepCompletingGate;
use orrery_hooks::lifecycle::gate_outcomes::PromptHookContext;
use orrery_peers::checkpoint::StepPeerDelivery;
use orrery_run::live_delivery::LiveDelivery;
use orrery_run::step::{StepContext, StepError};

use crate::run_media::RunMediaKeeper;
use crate::turn_limit::StepTurns;

/// What the `prompt.pre` gate said of a prompt.
pub enum PromptGated {
    /// The step fails with this, and is not retried.
    Blocked(StepError),
    /// What to send: the original with any context gates added, in labelled blocks.
    Send(PromptHookContext),
}

/// The `prompt.pre` gate (#1940, experimental flag `hooks`; docs/hooks.md): asked before each prompt
/// an agent turn sends, first (`follow_up` 0), follow-ups and peer inbox turns, on the prompt as
/// composed, with a count in place of any peer messages (`gate_turn_prompt`).
#[async_trait(?Send)]
pub trait PromptGate {
    async fn ask(&self, follow_up: i64, prompt: &str) -> Result<PromptGated>;
}

pub type ComposeBrief = Rc<dyn Fn() -> LocalBoxFuture<'static, Option<MemoryBrief>>>;

#[derive(Clone, Default)]
pub struct StepSeams {
    /// Binds a gate's question to the exact durable gate under the run's lease.
    pub declare_revision: Option<DeclareRevision>,
    pub revision_input: Option<Rc<dyn RevisionInput>>,
    /// This step's project memory brief (#1396), composed when called; absent with project memory
    /// off. Only [`run_agent_turn`](super::agent_step::run_agent_turn) asks for it: memory never
    /// reaches conditions, routing or inputs.
    pub memory_brief: Option<ComposeBrief>,
    /// Set only when a gate is registered there; unset, prompts are sent as before.
    pub prompt_gate: Option<Rc<dyn PromptGate>>,
    /// The `step.completing` gate (#1941, experimental flag `hooks`): asked once the deliverables
    /// are collected and pass Orrery's own checks, before the step completes. Set only when a gate
    /// is registered there.
    pub completion_gate: Option<Rc<StepCompletingGate>>,
    /// This step's peer participant for checkpoint delivery (#376; experimental
    /// `peer-collaboration`): absent unless the step joined a collaboration group.
    pub peers: Option<StepPeerDelivery>,
    /// The collaboration group a delegated step's session bridges (#376): set only for a step whose
    /// agent runs on another daemon and selects `collaboration`; it then has no `peers`.
    pub peer_bridge: Option<TurnCollaboration>,
    /// Live delivery into this step's running turns (#1854): peer steer requests and an operator's
    /// guidance. Absent unless the node opted in to steering.
    pub live: Option<Rc<dyn LiveDelivery>>,
    /// Keeps the pictures and audio an agent returned (#2536) and answers what the update that held them says
    /// of them. Set only while the incubating flag `remote-files` is on; unset, the log has a note where each
    /// was.
    pub keep_media: Option<Rc<RunMediaKeeper>>,
    /// The run's turn limit (#2443, incubating flag `one-off-workflows`); absent on a run without one.
    pub turn_limit: Option<Rc<StepTurns>>,
}

impl StepSeams {
    /// The step's seams; none in a context whose orchestrator gave none.
    pub fn of(ctx: &dyn StepContext) -> Rc<StepSeams> {
        ctx.services().get().unwrap_or_default()
    }
}
