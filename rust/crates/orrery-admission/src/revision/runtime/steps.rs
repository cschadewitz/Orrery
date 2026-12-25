//! What a step can do with a person's correction: declare that its gate takes one, and hand the one that
//! was given to exactly the attempt it was given for.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_base::Result;
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_model::revision_input::{PendingRevisionTarget, RevisionState, RevisionTarget, revision_capability_errors};
use orrery_model::{NodeDef, RevisionCapability, StepRun};
use orrery_run::human_input::{HumanInputKind, HumanInputQuery};
use orrery_run::run_context::RunContext;
use orrery_sys::crypto::random_uuid;

use super::RevisionRuntime;
use crate::revision::delivery::{RevisionDeliveryTarget, RevisionHandoff};
use crate::revision::input::{BoundaryStatus, RevisionBoundary, RevisionHandoffState, with_run};
use crate::revision::journal::{RevisionJournalEntry, RevisionLog as _};
use crate::revision::seam::{DeclareRevision, RenderRevision, RevisionInput, RevisionStep, RevisionStepRuntime};

/// The attempt selected for each correction, for as long as the run is driven here: `WeakMap` in the
/// TypeScript. Attached interpreters bound it, never all historical runs or a scan at start.
#[derive(Default)]
pub(super) struct Selected(RefCell<Vec<(Weak<RunContext>, HashMap<String, RevisionDeliveryTarget>)>>);

impl Selected {
    fn insert(&self, rc: &Rc<RunContext>, target: RevisionDeliveryTarget) {
        let mut runs = self.0.borrow_mut();
        runs.retain(|(run, _)| run.strong_count() > 0);
        let at = runs.iter().position(|(run, _)| run.as_ptr() == Rc::as_ptr(rc));
        let at = at.unwrap_or_else(|| {
            runs.push((Rc::downgrade(rc), HashMap::new()));
            runs.len() - 1
        });
        runs[at].1.insert(target.pending.attempt_id.clone(), target);
    }

    fn get(&self, rc: &Rc<RunContext>, step_run_id: &str) -> Option<RevisionDeliveryTarget> {
        let runs = self.0.borrow();
        let (_, targets) = runs.iter().find(|(run, _)| run.as_ptr() == Rc::as_ptr(rc))?;
        targets.get(step_run_id).cloned()
    }
}

impl RevisionRuntime {
    async fn reserve(&self, rc: &Rc<RunContext>, node_id: &str) -> Result<Option<String>> {
        let log = &self.log;
        let mut candidates = Vec::new();
        for declared in log.boundaries(&rc.id).await? {
            if declared.capability.destination_node_id != node_id {
                continue;
            }
            let candidate = with_run(&*self.journal, &rc.id, async |tx| {
                let Some(boundary) = tx.boundary(&declared.target.destination_id).await? else {
                    return Ok(None);
                };
                let Some(revision_id) = &boundary.current_revision_id else {
                    return Ok(None);
                };
                let record = tx.record(revision_id).await?;
                let Some(record) = record.filter(|record| record.receipt.state == RevisionState::Pending) else {
                    return Ok(None);
                };
                if boundary.status != BoundaryStatus::Answered
                    || record.delivery != RevisionHandoffState::Unclaimed
                    || rc.state.borrow().steps.contains_key(&boundary.attempt_id)
                {
                    return Err(log.stale());
                }
                Ok(Some(RevisionDeliveryTarget {
                    pending: PendingRevisionTarget {
                        run_id: rc.id.clone(),
                        destination_id: boundary.target.destination_id,
                        revision_id: record.receipt.revision_id,
                        attempt_id: boundary.attempt_id,
                    },
                    node_id: node_id.to_owned(),
                }))
            });
            candidates.extend(candidate.await?);
        }
        if candidates.len() > 1 {
            return Err(log.stale());
        }
        let Some(candidate) = candidates.pop() else {
            return Ok(None);
        };
        let attempt_id = candidate.pending.attempt_id.clone();
        log.selected.insert(rc, candidate);
        Ok(Some(attempt_id))
    }

    /// Binds the question of a gate to a new destination. A gate asked again keeps the one it has.
    async fn declare(
        &self,
        rc: &Rc<RunContext>,
        step: &StepRun,
        capability: &RevisionCapability,
        query: &HumanInputQuery,
    ) -> Result<()> {
        let (log, workflow) = (&self.log, &rc.definition);
        let valid =
            || revision_capability_errors(&workflow.nodes, &workflow.edges, &step.node_id, capability).is_empty();
        if query.run_id != rc.id || query.step_run_id != step.id || query.kind != HumanInputKind::Decision || !valid() {
            return Err(log.stale());
        }
        let current = log.state(&rc.id).await?;
        let asked = (current.human_inputs.get(&query.request_id))
            .is_some_and(|input| input.step_run_id == step.id && input.answer.is_none());
        let (true, Some(provenance)) = (asked, current.run.provenance) else {
            return Err(log.stale());
        };
        if rc.lease.borrow().is_none() || rc.abort.signal().aborted() {
            return Err(log.stale());
        }
        let mut existing = log.boundaries(&rc.id).await?;
        existing.retain(|boundary| boundary.target.request_id == query.request_id);
        match existing.as_slice() {
            [] => {}
            [boundary] if boundary.capability == *capability => return Ok(()),
            _ => return Err(log.stale()),
        }
        let boundary = RevisionBoundary {
            target: RevisionTarget {
                run_id: rc.id.clone(),
                step_run_id: step.id.clone(),
                request_id: query.request_id.clone(),
                destination_id: random_uuid(),
                expected_revision: random_uuid(),
            },
            capability: capability.clone(),
            destination_description: capability.destination_node_id.clone(),
            attempt_id: new_id_at(IdPrefix::StepRun, u64::try_from(log.clock.now()).unwrap_or(0)),
            generation_id: provenance.config_generation,
            workflow_revision: provenance.workflow.revision,
            status: BoundaryStatus::Waiting,
            current_revision_id: None,
        };
        log.append(&rc.id, RevisionJournalEntry::Boundary { boundary }).await
    }
}

#[async_trait(?Send)]
impl RevisionStepRuntime for RevisionRuntime {
    async fn reserve_step(&self, rc: &Rc<RunContext>, node_id: &str) -> Result<Option<String>> {
        let log = &self.log;
        let reserve = async || self.reserve(rc, node_id).await;
        log.contexts.run(rc.clone(), log.fenced(&rc.id, reserve)).await
    }

    fn for_step(&self, rc: &Rc<RunContext>, step: &StepRun) -> RevisionStep {
        let capability = match rc.definition.nodes.get(&step.node_id) {
            Some(NodeDef::Gate(gate)) => gate.revision.clone(),
            Some(NodeDef::Decision(decision)) => decision.revision.clone(),
            _ => None,
        };
        let declare_revision = capability.map(|capability| {
            let bound = Rc::new((self.clone(), rc.clone(), step.clone(), capability));
            let declare: DeclareRevision = Rc::new(move |query| {
                let bound = bound.clone();
                Box::pin(async move {
                    let (runtime, rc, step, capability) = &*bound;
                    let declare = async || runtime.declare(rc, step, capability, &query).await;
                    let fenced = runtime.log.fenced(&rc.id, declare);
                    runtime.log.contexts.run(rc.clone(), fenced).await
                })
            });
            declare
        });
        let reserved = self.log.selected.get(rc, &step.id);
        RevisionStep {
            declare_revision,
            revision_input: reserved.map(|target| {
                Rc::new(Reserved {
                    runtime: self.clone(),
                    rc: rc.clone(),
                    target,
                }) as _
            }),
        }
    }
}

/// The correction that waits for exactly this attempt.
struct Reserved {
    runtime: RevisionRuntime,
    rc: Rc<RunContext>,
    target: RevisionDeliveryTarget,
}

impl Reserved {
    fn exact(&self, handoff: &RevisionHandoff) -> Result<()> {
        if handoff.target == self.target {
            Ok(())
        } else {
            Err(self.runtime.log.stale())
        }
    }

    async fn bound<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        self.runtime.log.contexts.run(self.rc.clone(), work).await
    }
}

#[async_trait(?Send)]
impl RevisionInput for Reserved {
    async fn claim(&self, render: RenderRevision<'_>) -> Result<RevisionHandoff> {
        let render = async |slot: &_| render(Clone::clone(slot)).await;
        self.bound(self.runtime.delivery.claim(&self.target, render)).await
    }

    async fn before_send(&self, handoff: &RevisionHandoff) -> Result<()> {
        self.exact(handoff)?;
        self.bound(self.runtime.delivery.before_send(handoff)).await
    }

    async fn confirm(&self, handoff: &RevisionHandoff) -> Result<()> {
        self.exact(handoff)?;
        self.bound(self.runtime.delivery.confirm(handoff)).await
    }

    async fn uncertain(&self, handoff: &RevisionHandoff) -> Result<()> {
        self.exact(handoff)?;
        self.bound(self.runtime.delivery.uncertain(handoff)).await
    }
}
