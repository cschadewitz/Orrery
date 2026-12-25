//! Project memory (#1396, experimental flag `project-memory`; ADR 0012) as a run knows it: where a
//! step's brief comes from, what its session may do with memory, and what a memory consolidation may
//! spend. The memory service fills these in; unset, nothing here happens.
//!
//! From packages/engine/src/memory: the types that the orchestrator uses of service.ts,
//! memory-tools.ts and consolidation-run.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Json, LocalBoxFuture, Result};
use orrery_contracts::agents::LocalMcpServer;
use orrery_core::memory::{MemoryBrief, MemorySearchResult};
use orrery_model::{MemoryKind, OrreryConfigMemory};

use crate::run_context::RunContext;

/// The launch var naming the request a consolidation run consolidates.
pub const MEMORY_CONSOLIDATION_VAR: &str = "consolidation";

/// A configuration's `memory` settings, as far as the brief reads them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryBriefConfig {
    pub repo: Option<String>,
    pub private_entries: Option<bool>,
    pub brief_tokens: Option<i64>,
    /// Whether steps may call `memory_search` (#1398).
    pub search: Option<bool>,
    /// Whether steps may call `memory_mark` and `memory_propose` (#1401).
    pub marks: Option<bool>,
}

impl From<&OrreryConfigMemory> for MemoryBriefConfig {
    fn from(memory: &OrreryConfigMemory) -> Self {
        MemoryBriefConfig {
            repo: memory.repo.clone(),
            private_entries: Some(memory.private_entries),
            brief_tokens: Some(memory.brief_tokens),
            search: Some(memory.search),
            marks: Some(memory.marks),
        }
    }
}

/// A run's admitted `memory` settings, as its brief and its tools read them. `None`: the run was
/// admitted under no configuration. One that sets none is `MemoryBriefConfig::default()`.
pub type MemorySearchRun = Option<MemoryBriefConfig>;

/// `memorySearchRun`: the `memory` settings that `rc` was admitted under.
pub fn memory_search_run(rc: &RunContext) -> MemorySearchRun {
    let admitted = admitted_memory(rc)?;
    Some(admitted.memory.as_ref().map(Into::into).unwrap_or_default())
}

/// The configuration a run was admitted under, as far as memory goes.
#[derive(Clone, Debug, PartialEq)]
pub struct AdmittedMemory {
    pub memory: Option<OrreryConfigMemory>,
}

/// `admittedMemory` of the step context. `None` outside a generation.
pub fn admitted_memory(rc: &RunContext) -> Option<AdmittedMemory> {
    let generation = rc.generation.borrow();
    let memory = generation.as_ref()?.snapshot.config.memory.clone();
    Some(AdmittedMemory { memory })
}

/// The step that a brief is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryBriefStep {
    pub run_id: String,
    pub step_run_id: String,
    pub node_id: String,
    pub run: MemorySearchRun,
}

/// Composes the project memory brief for one agent step (#1396).
pub type MemoryBriefSource = Rc<dyn Fn(MemoryBriefStep) -> LocalBoxFuture<'static, Result<Option<MemoryBrief>>>>;

/// Which memory tools a session is offered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryToolsOffered {
    /// `memory_search`.
    pub search: bool,
    /// `memory_mark` and `memory_propose`.
    pub marks: bool,
}

/// A note an agent proposes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProposal {
    pub kind: MemoryKind,
    pub text: String,
    pub why: Option<String>,
    pub topic: Option<String>,
}

/// What became of a proposal that was allowed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryProposed {
    /// The proposed note's id.
    Proposed { id: String },
    /// This run may not propose, and why: it works for nobody.
    Refused { refused: String },
}

/// Runs at the last moment before a write, under the store's lock, and fails to refuse it.
pub type MemoryGuard = Rc<dyn Fn() -> Result<()>>;

#[derive(Clone)]
pub struct MemorySearchCall {
    pub run_id: String,
    pub run: MemorySearchRun,
    pub query: String,
    pub limit: Option<i64>,
    pub signal: AbortSignal,
}

#[derive(Clone)]
pub struct MemoryProposeCall {
    pub run_id: String,
    pub run: MemorySearchRun,
    pub agent_id: String,
    /// Already redacted.
    pub note: MemoryProposal,
    /// Its error must come back from `propose` as it is.
    pub guard: MemoryGuard,
}

/// What steps may do with project memory, set by `orrery serve` with project memory on.
#[async_trait(?Send)]
pub trait MemoryToolsSource {
    /// Which tools a session of a run admitted with `run` is offered, as of now.
    fn offered(&self, run: &MemorySearchRun) -> MemoryToolsOffered;

    /// One search; `None` when search is no longer allowed for the run.
    async fn search(&self, call: MemorySearchCall) -> Result<Option<MemorySearchResult>>;

    /// One proposal; `None` when proposals are no longer allowed. The call's `guard` runs under the
    /// journal's lock just before the write.
    async fn propose(&self, call: MemoryProposeCall) -> Result<Option<MemoryProposed>>;

    /// `memoryToolsServer`: the local server for one session, offering a tool for each handler given.
    fn tools_server(&self, handlers: MemoryToolHandlers) -> Rc<dyn LocalMcpServer>;
}

/// A mark an agent leaves on its step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryMark {
    pub label: String,
    pub line: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryMarked {
    Recorded,
    /// Marks are no longer allowed.
    Off,
}

/// Query, limit, and the signal that ends the call.
pub type SearchHandler =
    Rc<dyn Fn(String, Option<i64>, AbortSignal) -> LocalBoxFuture<'static, Result<Option<MemorySearchResult>>>>;
pub type MarkHandler = Rc<dyn Fn(MemoryMark, MemoryGuard) -> LocalBoxFuture<'static, Result<MemoryMarked>>>;
/// `None`: proposals are no longer allowed.
pub type ProposeHandler =
    Rc<dyn Fn(MemoryProposal, MemoryGuard) -> LocalBoxFuture<'static, Result<Option<MemoryProposed>>>>;

/// What one session's server does for each tool it offers.
///
/// A write calls the server's guard (`commit`) at its last check before it lands, under the store's
/// lock. The guard fails if the call has ended, and nothing is written. Otherwise it holds the call
/// open until the write is done, so its answer is what happened.
#[derive(Clone, Default)]
pub struct MemoryToolHandlers {
    pub search: Option<SearchHandler>,
    pub mark: Option<MarkHandler>,
    pub propose: Option<ProposeHandler>,
}

/// An agent step of a memory consolidation, or of a run below one.
#[derive(Clone, Debug, PartialEq)]
pub struct ConsolidationStep {
    /// The consolidation's own run.
    pub run_id: String,
    pub step_run_id: String,
    /// Its launch var [`MEMORY_CONSOLIDATION_VAR`], not checked.
    pub launch: Json,
    pub admitted: Option<AdmittedMemory>,
}

pub struct ConsolidationReservation {
    pub max_budget_usd: f64,
    /// Gives back what the step did not spend.
    pub release: Box<dyn FnOnce()>,
}

/// Reserves what an agent step of a memory consolidation (#1402) may spend, in US dollars, or
/// answers `None` for no cap. It fails to refuse the step outright, as for a consolidation turned
/// off since it was admitted.
pub type ConsolidationBudget =
    Rc<dyn Fn(ConsolidationStep) -> LocalBoxFuture<'static, Result<Option<ConsolidationReservation>>>>;
