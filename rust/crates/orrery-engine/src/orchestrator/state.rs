//! Reading runs: their states, their summaries and the questions they wait on.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_core::events::{
    RUN_SUMMARY_EVENT_TYPES, is_terminal, pending_human_inputs, reduce_run, reduce_run_summary, run_summary,
};
use orrery_model::{HumanInputRequest, OrreryEventPayload, RunState, RunSummary};
use orrery_run::generation::GenerationMaterial;
use orrery_run::orchestrator::{HookAdmittingRun, IncludeRun};
use orrery_store::{execution_events, of_each_run, unavailable};

use super::{Orchestrator, TERMINAL_STATE_CACHE_SIZE};

/// Reduced states of runs that have reached a terminal status. A terminal run's log does not grow
/// again, so its projection is worth keeping: `visible_artifacts` walks the whole parent/child tree
/// on every condition and prompt render, and without this each walk re-read and re-parsed every
/// completed child's log. Any append for a run drops its entry, so the cache cannot outlive a run
/// that is somehow restarted in this process. Bounded, first in first out: a long-lived orchestrator
/// would otherwise hold every run it ever touched.
#[derive(Default)]
pub(super) struct TerminalStates(RefCell<IndexMap<String, RunState>>);

impl TerminalStates {
    pub(super) fn drop_run(&self, run_id: &str) {
        self.0.borrow_mut().shift_remove(run_id);
    }

    pub(super) fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    fn get(&self, run_id: &str) -> Option<RunState> {
        self.0.borrow().get(run_id).cloned()
    }

    pub(super) fn keep(&self, run_id: &str, state: RunState) {
        let mut states = self.0.borrow_mut();
        if states.len() >= TERMINAL_STATE_CACHE_SIZE {
            states.shift_remove_index(0);
        }
        states.insert(run_id.to_owned(), state);
    }
}

pub(super) fn run_not_found(run_id: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunNotFound, format!("run {run_id} not found"))
}

impl Orchestrator {
    /// `getState`: the projected state of a run.
    pub(super) async fn state_of(&self, run_id: &str) -> Result<RunState> {
        if let Some(live) = self.live_run(run_id) {
            return Ok(live.public_state());
        }
        if let Some(kept) = self.terminal_states.get(run_id) {
            return Ok(kept);
        }
        let events = self.stores.events.read(run_id).await?;
        if events.is_empty() {
            return Err(run_not_found(run_id));
        }
        let state = reduce_run(&events)?;
        if is_terminal(&state) {
            self.terminal_states.keep(run_id, state.clone());
        }
        Ok(state)
    }

    /// `executionState`: the exact interpreter-only state. Public callers must use `get_state` or
    /// `run`.
    pub(super) async fn execution_state(&self, run_id: &str) -> Result<RunState> {
        if let Some(live) = self.live_run(run_id) {
            return Ok(live.state.borrow().clone());
        }
        let events = self.stores.events.read(run_id).await?;
        let Some(first) = events.first() else {
            return Err(run_not_found(run_id));
        };
        let inputs = self.stores.execution.get_inputs(run_id).await?;
        if matches!(&first.payload, OrreryEventPayload::RunCreated(created) if created.execution_inputs_stored)
            && inputs.is_none()
        {
            return Err(unavailable());
        }
        reduce_run(&execution_events(events, &*self.stores.execution).await?)
    }

    /// `getSummary`.
    pub(super) async fn summary_of(&self, run_id: &str) -> Result<RunSummary> {
        if let Some(live) = self.live_run(run_id) {
            return Ok(run_summary(&live.public_state()));
        }
        let events = self.stores.events.read_types(run_id, &RUN_SUMMARY_EVENT_TYPES).await?;
        if events.is_empty() {
            return Err(run_not_found(run_id));
        }
        reduce_run_summary(&events)
    }

    /// `state_of`, or `None` for a child a parent's log points at whose own log is gone (a
    /// rolled-back store): one missing log must not take down the answer for every other run.
    async fn state_if_kept(&self, run_id: &str) -> Result<Option<RunState>> {
        match self.state_of(run_id).await {
            Ok(state) => Ok(Some(state)),
            Err(error) if error.is(ErrorCode::RunNotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `run_id` and every descendant its log knows about, parents before children, each with its
    /// state.
    async fn tree(&self, run_id: &str) -> Result<Vec<(String, Option<RunState>)>> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut waiting = vec![run_id.to_owned()];
        while let Some(id) = waiting.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            let state = self.state_if_kept(&id).await?;
            if let Some(state) = &state {
                let children = state.steps.values().flat_map(|step| &step.child_run_ids);
                let after = waiting.len();
                waiting.extend(children.cloned());
                waiting[after..].reverse();
            }
            out.push((id, state));
        }
        Ok(out)
    }

    /// `runTree`.
    pub(super) async fn run_tree(&self, run_id: &str) -> Result<Vec<String>> {
        Ok(self.tree(run_id).await?.into_iter().map(|(id, _)| id).collect())
    }

    /// `pendingInputs`: the human-input requests still waiting for an answer, in one run and its
    /// descendants, or in every run of the store. Store-wide, `include` skips a run before its state
    /// is replayed (#367: a restricted reader's listing costs the runs it can see).
    pub(super) async fn waiting_questions(
        &self,
        run_id: Option<&str>,
        include: Option<IncludeRun>,
    ) -> Result<Vec<HumanInputRequest>> {
        let mut out = Vec::new();
        if let Some(run_id) = run_id.filter(|run_id| !run_id.is_empty()) {
            for (_, state) in self.tree(run_id).await? {
                out.extend(state.iter().flat_map(pending_human_inputs).cloned());
            }
            return Ok(out);
        }
        let mut included = self.stores.events.list_runs().await?;
        if let Some(include) = &include {
            for id in std::mem::take(&mut included) {
                if include(id.clone()).await? {
                    included.push(id);
                }
            }
        }
        let asking = of_each_run(included, async |id: String| {
            // By the log alone: the state of a run that is going follows its log a moment later.
            let asks = async || {
                let events = self.stores.events.read(&id).await?;
                Ok(!events.is_empty() && !pending_human_inputs(&reduce_run(&events)?).is_empty())
            };
            let asks = self.asking.get(&*self.stores.events, &id, asks).await?;
            Ok(asks.then_some(id))
        });
        for id in asking.await? {
            let state = self.state_if_kept(&id).await?;
            out.extend(state.iter().flat_map(pending_human_inputs).cloned());
        }
        Ok(out)
    }

    /// `hookRun` (#1950): a run this process is driving now, or a launch whose `run.admit` gate is
    /// being asked (nothing of it written yet), with the run's live redaction; `None` for any other
    /// run, whose facts are read from its durable records instead.
    pub(super) fn admitting_or_live(&self, run_id: &str) -> Option<HookAdmittingRun> {
        if let Some(admitting) = self.admitting.borrow().get(run_id) {
            return Some(admitting.clone());
        }
        let rc = self.live_run(run_id)?;
        let generation = rc.generation.borrow().clone();
        let parent_run_id = rc.state.borrow().run.parent_run_id.clone();
        Some(HookAdmittingRun {
            definition: rc.definition.clone(),
            generation,
            parent_run_id,
            redact_secrets: Rc::new(move |value| rc.redact_secrets(value)),
        })
    }

    /// `hookGenerations` (#1944): the generation of every run this process drives now and of every
    /// launch whose `run.admit` gate is being asked, each once. A run with no recorded generation
    /// adds none. With the active generation's, these are every generation whose configuration an
    /// agent of this process can be working under now, so their writable roots cover every run's
    /// (`hooks.test` asks them).
    pub(super) fn generations_in_use(&self) -> Vec<Rc<GenerationMaterial>> {
        let admitting = self.admitting.borrow();
        let live = self.live.borrow();
        let admitting = admitting.values().filter_map(|run| run.generation.clone());
        let live = live.values().filter_map(|run| run.generation.borrow().clone());
        let mut out: Vec<Rc<GenerationMaterial>> = Vec::new();
        for generation in admitting.chain(live) {
            if !out.iter().any(|known| Rc::ptr_eq(known, &generation)) {
                out.push(generation);
            }
        }
        out
    }
}
