//! What project memory gives a step and its session, and what a memory consolidation may spend.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::LocalMcpServer;
use orrery_js::string;
use orrery_memory::{
    AdmittedMemory, ConsolidationBudgetHold, ConsolidationBudgetRequest, MEMORY_CONSOLIDATION_VAR, MarkArgs,
    MemoryBriefConfig, MemoryCommit, MemoryMarked, MemoryProposeCall, MemoryProposed, MemorySearchCall,
    MemoryToolHandlers, MemoryToolsSource, ProposeArgs, SearchArgs, memory_tools_server,
};
use orrery_model::{
    AgentMemoryMarked, MEMORY_MARK_LABEL_CHARS, MEMORY_MARK_LINE_CHARS, OrreryEventPayload, OrreryEventType, StepLimits,
};
use orrery_run::run_context::RunContext;

use super::gates::redact_text;
use super::{MemoryBriefStep, Orchestrator, given};
use crate::executors::seams::ComposeBrief;

/// The configuration `rc` was admitted under, as far as memory goes. `None` outside a generation.
pub(super) fn admitted_memory(rc: &RunContext) -> Option<AdmittedMemory> {
    let generation = rc.generation.borrow();
    let memory = generation.as_ref()?.snapshot.config.memory.clone();
    Some(AdmittedMemory { memory })
}

/// The `memory` settings that `rc` was admitted under, as its brief and its tools read them. `None`:
/// the run was admitted under no configuration. One that sets none is `MemoryBriefConfig::default()`.
fn memory_search_run(rc: &RunContext) -> Option<MemoryBriefConfig> {
    let admitted = admitted_memory(rc)?;
    Some(admitted.memory.as_ref().map(Into::into).unwrap_or_default())
}

/// `consolidationLimits`' answer. Dropping it, or `release`, gives back what was reserved.
pub(super) struct ConsolidationHold {
    pub limits: StepLimits,
    pub release: Box<dyn FnOnce()>,
}

/// Gives a reservation back, at the latest when it is dropped.
struct Reserved(ConsolidationBudgetHold);

impl Drop for Reserved {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Marks the error of a write that was refused because the run may no longer use the tool.
struct MemoryToolOff;

/// One session's writes to project memory.
struct Writes {
    source: Rc<dyn MemoryToolsSource>,
    rc: Rc<RunContext>,
    agent_id: String,
    step_run_id: Rc<RefCell<String>>,
    session_id: Rc<dyn Fn() -> Result<String>>,
}

impl Writes {
    fn on(&self) -> bool {
        self.source.offered(memory_search_run(&self.rc).as_ref()).marks
    }

    /// The last check before a write lands: the opt-in still holds, and so do the call and its turn.
    fn check(&self, commit: &MemoryCommit) -> Result<()> {
        if !self.on() {
            return Err(OrreryError::plain("the memory tool is off").attach(MemoryToolOff));
        }
        commit()
    }

    /// A mark is agent output: redacted as the run's log is, and kept on the step only. Written under
    /// the run's write lock only while the call, its turn and the opt-in hold.
    async fn mark(&self, mark: MarkArgs, commit: MemoryCommit) -> Result<MemoryMarked> {
        if !self.on() {
            return Ok(MemoryMarked::Off);
        }
        let step_run_id = self.step_run_id.borrow().clone();
        let label = clip(&redact_text(&self.rc, &mark.label), MEMORY_MARK_LABEL_CHARS);
        let mut marked = AgentMemoryMarked::new(step_run_id, (self.session_id)()?, label);
        let line = mark
            .line
            .map(|line| clip(&redact_text(&self.rc, &line), MEMORY_MARK_LINE_CHARS));
        marked.line = line.filter(|line| !line.is_empty());
        let check = Box::new(|| Box::pin(async { self.check(&commit) }) as _);
        let written = self.rc.emit_prepared(marked, check).await;
        Ok(unless_off(written)?.map_or(MemoryMarked::Off, |_| MemoryMarked::Recorded))
    }

    /// A proposal is agent output too: its text redacted, a topic holding a secret dropped.
    async fn propose(self: Rc<Self>, note: ProposeArgs, commit: MemoryCommit) -> Result<MemoryProposed> {
        if !self.on() {
            return Ok(MemoryProposed::Off);
        }
        let rc = &self.rc;
        let note = ProposeArgs {
            kind: note.kind,
            text: redact_text(rc, &note.text),
            why: note.why.map(|why| redact_text(rc, &why)),
            topic: note.topic.filter(|topic| !rc.holds_protected_value(topic)),
        };
        let call = MemoryProposeCall {
            run_id: rc.id.clone(),
            run: memory_search_run(rc),
            agent_id: self.agent_id.clone(),
            note,
            guard: Rc::new({
                let own = self.clone();
                move || own.check(&commit)
            }),
        };
        Ok(unless_off(self.source.propose(call).await)?.unwrap_or(MemoryProposed::Off))
    }
}

/// `None` when the write was refused because the tool is off.
fn unless_off<T>(written: Result<T>) -> Result<Option<T>> {
    match written {
        Err(error) if error.attached::<MemoryToolOff>().is_some() => Ok(None),
        written => written.map(Some),
    }
}

/// At most `max` characters of `value`, as JavaScript counts them.
fn clip(value: &str, max: i64) -> String {
    string::slice(value, 0, Some(max as isize))
}

impl Orchestrator {
    /// A step's project memory brief, composed when called. Memory is advice: a brief that cannot be
    /// composed (a home that will not open, say) leaves the step without one rather than failing it,
    /// and says so in the daemon log.
    pub(super) fn compose_brief(&self, rc: &Rc<RunContext>, step_run_id: &str, node_id: &str) -> Option<ComposeBrief> {
        let compose = self.memory_brief.get()?;
        if rc.state.borrow().run.eval_trial.is_some() {
            // An eval trial (#2465) is given none, but a template that places `{{ memory }}` still renders.
            return Some(Rc::new(|| Box::pin(async { None })));
        }
        if self.memory_withheld(rc) {
            return None;
        }
        let (rc, logger) = (rc.clone(), self.logger.clone());
        let (step_run_id, node_id) = (step_run_id.to_owned(), node_id.to_owned());
        Some(Rc::new(move || {
            let brief = compose(MemoryBriefStep {
                run_id: rc.id.clone(),
                step_run_id: step_run_id.clone(),
                node_id: node_id.clone(),
                run: memory_search_run(&rc),
            });
            let (logger, run_id, step_run_id) = (logger.clone(), rc.id.clone(), step_run_id.clone());
            Box::pin(async move {
                brief.await.unwrap_or_else(|error| {
                    let about = json!({ "runId": run_id, "stepRunId": step_run_id, "error": error.message() });
                    logger.warn("memory brief not composed", about);
                    None
                })
            })
        }))
    }

    /// The project memory server for a session of run `rc` by agent `agent_id` (#1398, #1401), with the
    /// tools the source offers the run now, or nothing. Each call asks the source again.
    ///
    /// `step_run_id`: the step the session works on now. `session_id`: the session's id, once it is
    /// open.
    pub(super) fn memory_tool_servers(
        &self,
        rc: &Rc<RunContext>,
        agent_id: &str,
        step_run_id: &Rc<RefCell<String>>,
        session_id: Rc<dyn Fn() -> Result<String>>,
    ) -> Vec<Rc<dyn LocalMcpServer>> {
        let Some(source) = self.memory_tools.get().filter(|_| !self.memory_withheld(rc)) else {
            return Vec::new();
        };
        let offered = source.offered(memory_search_run(rc).as_ref());
        if !offered.search && !offered.marks {
            return Vec::new();
        }
        let mut handlers = MemoryToolHandlers::default();
        if offered.search {
            let (source, rc) = (source.clone(), rc.clone());
            handlers.search = Some(Rc::new(move |args: SearchArgs, signal| {
                let source = source.clone();
                let call = MemorySearchCall {
                    run_id: rc.id.clone(),
                    run: memory_search_run(&rc),
                    query: args.query,
                    limit: args.limit,
                    signal,
                };
                Box::pin(async move { source.search(call).await })
            }));
        }
        if offered.marks {
            let writes = Rc::new(Writes {
                source: source.clone(),
                rc: rc.clone(),
                agent_id: agent_id.to_owned(),
                step_run_id: step_run_id.clone(),
                session_id,
            });
            let own = writes.clone();
            handlers.mark = Some(Rc::new(move |mark, commit| {
                let own = own.clone();
                Box::pin(async move { own.mark(mark, commit).await })
            }));
            handlers.propose = Some(Rc::new(move |note, commit| {
                Box::pin(writes.clone().propose(note, commit))
            }));
        }
        vec![Rc::new(memory_tools_server(handlers, None))]
    }

    /// Whether Orrery's project memory tools would be offered to a session of `rc` now (#1398).
    pub(super) fn memory_tools_offered(&self, rc: &RunContext) -> bool {
        let source = self.memory_tools.get().filter(|_| !self.memory_withheld(rc));
        source.is_some_and(|source| {
            let offered = source.offered(memory_search_run(rc).as_ref());
            offered.search || offered.marks
        })
    }

    /// Whether run `rc` gets no ordinary brief and no memory tools. Two kinds do not:
    ///
    /// - A run of an eval trial (#2465): what was learned before must not change its result, and
    ///   nothing is learned from it.
    /// - A run that is, or runs under, a memory consolidation (#1402). What its agent is shown is kept
    ///   in the run's record for the request's readers, who may hold no memory access, so it sees only
    ///   the consolidation's own record and shareable notes, never what a brief or `memory_search`
    ///   could add. Its launch vars or its working vars name the request; either withholds, and so
    ///   does an ancestor's.
    fn memory_withheld(&self, rc: &RunContext) -> bool {
        if rc.state.borrow().run.eval_trial.is_some() {
            return true;
        }
        self.with_ancestors(rc, |at| {
            at.launch_var(MEMORY_CONSOLIDATION_VAR).is_some()
                || at.state.borrow().run.vars.contains_key(MEMORY_CONSOLIDATION_VAR)
        })
    }

    /// Call `visit` with `rc` and with each run above it that is live here, until it says true.
    fn with_ancestors(&self, rc: &RunContext, visit: impl Fn(&RunContext) -> bool) -> bool {
        let mut seen = HashSet::from([rc.id.clone()]);
        if visit(rc) {
            return true;
        }
        let mut parent = given(&rc.state.borrow().run.parent_run_id).map(str::to_owned);
        while let Some(at) = parent.and_then(|id| self.live_run(&id)) {
            if !seen.insert(at.id.clone()) {
                return false;
            }
            if visit(&at) {
                return true;
            }
            parent = given(&at.state.borrow().run.parent_run_id).map(str::to_owned);
        }
        false
    }

    /// The cap a memory consolidation (#1402) puts on an agent step of run `rc`: what the
    /// consolidation that `rc` is, or runs under, may still spend. `None` outside one and with no cap;
    /// refused when nothing is left, before anything starts.
    pub(super) async fn consolidation_limits(
        &self,
        rc: &Rc<RunContext>,
        step_run_id: &str,
    ) -> Result<Option<ConsolidationHold>> {
        let Some(reserve) = self.consolidation_budget.get() else {
            return Ok(None);
        };
        // Cheap first: only a run that is, or runs under, a consolidation reads its record here.
        if !self.memory_withheld(rc) {
            return Ok(None);
        }
        // The root of `rc`'s tree, as recorded at creation: a consolidation is a root run Orrery
        // started itself (no actor, no origin) with the launch var naming its request.
        let mut seen = HashSet::new();
        let mut run_id = rc.id.clone();
        let created = loop {
            if !seen.insert(run_id.clone()) {
                return Ok(None);
            }
            let recorded = self.stores.events.read_types(&run_id, &[OrreryEventType::RunCreated]);
            let first = recorded.await?.into_iter().next().map(|event| event.payload);
            let Some(OrreryEventPayload::RunCreated(created)) = first else {
                return Ok(None);
            };
            match created.parent_run_id {
                Some(parent) => run_id = parent,
                None => break created,
            }
        };
        if created.actor.is_some() || created.origin.is_some() {
            return Ok(None);
        }
        let root = if run_id == rc.id {
            Some(rc.clone())
        } else {
            self.live_run(&run_id)
        };
        let launched = root.as_ref().and_then(|root| root.launch_var(MEMORY_CONSOLIDATION_VAR));
        let launched = launched.filter(|launch| !launch.is_null());
        let Some(launch) = launched.or_else(|| created.vars.get(MEMORY_CONSOLIDATION_VAR).cloned()) else {
            return Ok(None);
        };
        let admitted = root
            .as_deref()
            .and_then(admitted_memory)
            .or_else(|| admitted_memory(rc));
        let step = ConsolidationBudgetRequest {
            run_id,
            step_run_id: step_run_id.to_owned(),
            launch,
            admitted,
        };
        let Some(reservation) = reserve(step).await? else {
            return Ok(None);
        };
        let max_budget_usd = reservation.max_budget_usd;
        let reserved = Reserved(reservation);
        let left = max_budget_usd > 0.0;
        if !left {
            drop(reserved);
            let message = "this request's memory consolidation has spent or reserved all of its budget \
                           (memory.consolidate.maxBudgetUsd), so no agent starts";
            let details = json!({ "reason": "budget-cap", "scope": "memory-consolidation" });
            return Err(OrreryError::new(ErrorCode::AgentCapReached, message).with_details(details));
        }
        Ok(Some(ConsolidationHold {
            limits: StepLimits {
                max_budget_usd: Some(max_budget_usd),
                ..StepLimits::default()
            },
            release: Box::new(move || drop(reserved)),
        }))
    }

    /// A child's values redact its ancestors too: a child's result is written to its parent's log.
    pub(super) fn remember_secrets(&self, rc: &Rc<RunContext>, values: &[String]) {
        self.with_ancestors(rc, |at| {
            at.add_runtime_secrets(values.iter().cloned());
            false
        });
    }
}
