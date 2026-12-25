//! Consolidation, run (#1402, experimental flag `project-memory`; ADR 0012): the workflow that turns
//! an ended request's record into proposed notes, and what starts it.
//!
//! - [`MemoryConsolidator`] starts the configured workflow (the shipped `memory-consolidate`) when a
//!   request reaches a final state, and at daemon start for requests that ended while it was down
//!   or whose consolidation failed or was cancelled. Orrery has no time-based trigger, so nothing
//!   here assumes a schedule. A request is consolidated for the person its run works for, and not
//!   at all when it works for nobody. One consolidation runs at a time.
//! - `custom:memory-evidence` reads the request's record and the notes the consolidator may be
//!   shown into `vars.memoryRecord`, for the prompt. It shows shared, shareable notes only, never a
//!   person's own nor a private one. The deterministic reconcile still sees every note the person has.
//! - `custom:memory-consolidate` checks the consolidator's answer (`check_consolidation`) against
//!   the same record, recomputed, and writes what survives in one durable journal event
//!   (`MemoryService::consolidate`). Dropped candidates' reasons stay in the run's own output; the
//!   daemon log gets only how many, since a reason can echo the model's text.
//!
//! Both nodes run only in a root run nobody started by hand (no actor, no origin): a client cannot
//! point them at another person's request. The request is read from the run's launch vars as
//! admitted, never from its working vars. Those vars also name the request's program run
//! (`runId`): the daemon shows a consolidation run, its vars, log and artifacts only to who may
//! read that run (its audience), since they carry the same record.
//!
//! Consolidation is opted into twice, like a brief: by the configuration the run was admitted
//! under and by the live one. Both are checked again under the journal's lock just before the
//! write, so turning it off, or moving memory's place, stops a write already waiting there.

use orrery_model::RequestStatus;

mod consolidator;
mod nodes;
mod settings;
mod spend;

pub use consolidator::{
    ConsolidationBudgetHold, ConsolidationBudgetRequest, ConsolidationLaunch, ConsolidationLaunched,
    MemoryConsolidationLaunch, MemoryConsolidator, MemoryConsolidatorOptions,
};
pub use nodes::{
    AdmittedMemoryReader, bind_memory_consolidation, memory_consolidate_executor, memory_evidence_executor,
    render_evidence, render_notes, shown_notes,
};
pub use settings::{
    AdmittedMemory, MemoryConsolidationSettings, MemoryConsolidationSource, consolidation_place,
    consolidation_settings, narrower_promotion, promotion_of,
};
pub use spend::{ConsolidationSpend, consolidation_budget_left, consolidation_spend};

/// The launch var naming the request a consolidation run consolidates.
pub const MEMORY_CONSOLIDATION_VAR: &str = "consolidation";
/// The working var the evidence node publishes for the prompt.
pub const MEMORY_RECORD_VAR: &str = "memoryRecord";
/// The deliverable kind the consolidator writes.
pub const MEMORY_CANDIDATES_KIND: &str = "memory-candidates";
/// The workflow role the consolidator fills: `reviewer`, which every config running the shipped workflows already fills.
pub const MEMORY_CONSOLIDATOR_ROLE: &str = "reviewer";

/// Whether a request in `status` has ended.
fn ended(status: RequestStatus) -> bool {
    match status {
        RequestStatus::Completed | RequestStatus::Failed | RequestStatus::Cancelled => true,
        RequestStatus::New | RequestStatus::Decomposing | RequestStatus::InProgress | RequestStatus::Blocked => false,
    }
}
