//! One call's caches.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::Result;
use orrery_core::events::{RUN_SUMMARY_EVENT_TYPES, reduce_run_summary};
use orrery_model::{
    OrreryEvent, OrreryEventPayload as Payload, OrreryEventType, Request, RunStatus, RunSummary, WorkItem,
};
use orrery_protocol::generated::runs::{
    RunOperationsViewFacets, RunOperationsViewOwner, RunSummaryViewCancelledBy, RunSummaryViewCheckpoint,
    RunSummaryViewCoordinator, RunSummaryViewCoordinatorAttribution, RunSummaryViewDryRun, RunSummaryViewOrigin,
    RunSummaryViewStartedBy,
};
use orrery_protocol::{
    DisplayStatus, RunDisplayContext, RunOperationsView, RunProgressView, RunSummaryView, UnavailableFacet,
    UnavailableFacetReason, WorkItemView, display_status_for_run,
};
use orrery_run::orchestrator::{HeldRunLease, OrchestratorControl, run_lease_resource};
use orrery_store::{EventRange, EventStore, LeaseStore, lapsed};

use super::facts::{LIST_EVENT_TYPES, RunFacts, filled, run_facts};
use super::views::{elapsed, view_error, work_item_view};
use crate::run_usage::RunUsageReader;

/// The agent a step opened a session with, as `agent.session.opened` recorded it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSessionRef {
    pub agent_id: String,
    pub host_id: String,
    pub model: Option<String>,
}

/// Which agent worked each step of a run. `agent.session.opened` is the only event that says
/// so, and it says it once per session, so one filtered pass over the log answers for every
/// step in it - which is why this builds the whole map rather than searching for one step.
///
/// It lives here, and the control model's `agent_for_step` calls it, because both surfaces are asking
/// the same question of the same log: `inputs.list` needs it to name who is blocked (#248)
/// and `inputs.answer` needs it to know whose permission policy an "always" rule belongs in.
/// Two scans would be two chances to disagree about a step with more than one session.
///
/// The last session for a step wins: a step retried against a second agent is being worked by
/// that one now.
pub async fn agent_sessions_by_step(
    orc: &dyn OrchestratorControl,
    run_id: &str,
) -> Result<HashMap<String, AgentSessionRef>> {
    let opened = orc
        .stores()
        .events
        .read_types(run_id, &[OrreryEventType::AgentSessionOpened])
        .await?;
    Ok(opened
        .into_iter()
        .filter_map(|event| match event.payload {
            Payload::AgentSessionOpened(session) => Some((
                session.step_run_id,
                AgentSessionRef {
                    agent_id: session.agent_id,
                    host_id: session.host_id,
                    model: session.model,
                },
            )),
            _ => None,
        })
        .collect())
}

/// Whether a run's log says that somebody is driving it.
fn is_going(status: RunStatus) -> bool {
    matches!(status, RunStatus::Running | RunStatus::Waiting)
}

/// Whether nobody drives `run_id`, asked once its log said that it is going and no live lease was
/// found.
///
/// Those are two reads, and between them a run may have parked or ended and given its lease back, or
/// started after the leases were listed. Either would show a healthy run as `stale` for a moment, and
/// a client that takes `stale` for an end gives up on it. So it is only true when the log says that
/// the run is going on both sides of a look that finds no live lease. A log that moved in between
/// was moved by whoever drives the run.
///
/// The TypeScript daemon does not look twice. It has the same gap, and rarely falls into it.
async fn abandoned(events: &dyn EventStore, leases: &dyn LeaseStore, run_id: &str, now: i64) -> Result<bool> {
    let seen = events.last_seq(run_id).await?;
    let summary = reduce_run_summary(&events.read_types(run_id, &RUN_SUMMARY_EVENT_TYPES).await?)?;
    if !is_going(summary.status) {
        return Ok(false);
    }
    let lease = leases.get(&run_lease_resource(run_id)).await?;
    if lease.is_some_and(|lease| !lapsed(&lease, now)) {
        return Ok(false);
    }
    Ok(events.last_seq(run_id).await? == seen)
}

/// What to call a run, and the work item it advances.
pub(super) struct Naming {
    pub name: String,
    pub work_item: Option<WorkItemView>,
}

/// One call's caches. Names come from documents that several runs share, and liveness from a
/// lease listing that costs one directory read however many runs are in it.
pub(super) struct Pass<'a> {
    orc: &'a dyn OrchestratorControl,
    usage: &'a RunUsageReader,
    pub as_of: String,
    work_items: RefCell<HashMap<String, Option<Rc<WorkItem>>>>,
    requests: RefCell<HashMap<String, Option<Rc<Request>>>>,
    facts: RefCell<HashMap<String, Option<Rc<RunFacts>>>>,
    agent_sessions: RefCell<HashMap<String, Rc<HashMap<String, AgentSessionRef>>>>,
    leases: OnceCell<HashMap<String, HeldRunLease>>,
}

impl<'a> Pass<'a> {
    pub fn new(orc: &'a dyn OrchestratorControl, as_of: String, usage: &'a RunUsageReader) -> Self {
        Pass {
            orc,
            usage,
            as_of,
            work_items: RefCell::default(),
            requests: RefCell::default(),
            facts: RefCell::default(),
            agent_sessions: RefCell::default(),
            leases: OnceCell::new(),
        }
    }

    pub fn now(&self) -> Option<i64> {
        orrery_js::date::parse(&self.as_of)
    }

    pub async fn work_item(&self, id: Option<&str>) -> Result<Option<Rc<WorkItem>>> {
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        if let Some(known) = self.work_items.borrow().get(id) {
            return Ok(known.clone());
        }
        let item = self.orc.stores().work_items.get(id).await?.map(Rc::new);
        self.work_items.borrow_mut().insert(id.to_owned(), item.clone());
        Ok(item)
    }

    pub async fn request(&self, id: Option<&str>) -> Result<Option<Rc<Request>>> {
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        if let Some(known) = self.requests.borrow().get(id) {
            return Ok(known.clone());
        }
        let request = self.orc.stores().requests.get(id).await?.map(Rc::new);
        self.requests.borrow_mut().insert(id.to_owned(), request.clone());
        Ok(request)
    }

    /// Which agent worked each step of this run. Cached per run because a run parked on three
    /// permission asks would otherwise scan its log three times for the same answer.
    pub async fn agent_session(&self, run_id: &str, step_run_id: &str) -> Result<Option<AgentSessionRef>> {
        let known = self.agent_sessions.borrow().get(run_id).cloned();
        let by_step = match known {
            Some(by_step) => by_step,
            None => {
                let by_step = Rc::new(agent_sessions_by_step(self.orc, run_id).await?);
                self.agent_sessions
                    .borrow_mut()
                    .insert(run_id.to_owned(), by_step.clone());
                by_step
            }
        };
        Ok(by_step.get(step_run_id).cloned())
    }

    /// `None` when the run has no log - a child a parent still points at, a rolled-back store.
    pub async fn run_facts(&self, run_id: &str) -> Result<Option<Rc<RunFacts>>> {
        if let Some(known) = self.facts.borrow().get(run_id) {
            return Ok(known.clone());
        }
        let events = self.orc.stores().events.read_types(run_id, &LIST_EVENT_TYPES).await?;
        let facts = if events.is_empty() {
            None
        } else {
            Some(Rc::new(run_facts(&events)?))
        };
        self.facts.borrow_mut().insert(run_id.to_owned(), facts.clone());
        Ok(facts)
    }

    /// Whether the process that claimed a run has stopped heartbeating. A run whose log says it
    /// is going needs a live lease to back that up: a lapsed lease *or no lease at all* means
    /// nobody is driving it, because an interpreter takes the lease before it appends and
    /// releases it only once the run is parked or finished.
    pub async fn lease_lapsed(&self, summary: &RunSummary) -> Result<bool> {
        if !is_going(summary.status) || self.lease(&summary.id).await?.is_some_and(|lease| !lease.lapsed) {
            return Ok(false);
        }
        let stores = self.orc.stores();
        let now = self.now().unwrap_or_else(|| self.orc.clock().now());
        abandoned(&*stores.events, &*stores.leases, &summary.id, now).await
    }

    /// The lease on a run, if any process holds one; one listing per call, however many runs.
    pub async fn lease(&self, run_id: &str) -> Result<Option<&HeldRunLease>> {
        if self.leases.get().is_none() {
            let held = self.orc.list_leases().await?;
            let _ = self
                .leases
                .set(held.into_iter().map(|lease| (lease.run_id.clone(), lease)).collect());
        }
        Ok(self.leases.get().and_then(|leases| leases.get(run_id)))
    }

    /// One row and its operations facts (#340), both read up to one watermark: the newest event
    /// first, then the listing's events bounded by it. A commit landing between the two reads is
    /// past the watermark, so it is in neither - the row's status and step counts are exactly what
    /// `operations.lastSeq` says they are current as of. Only asked for the rows a page returns.
    /// The page's filter was applied by the listing pass just before; `runs_list` checks the row
    /// against it again and keeps the plain row when the run has moved out of it since.
    pub async fn operations_row(&self, run_id: &str) -> Result<Option<RunSummaryView>> {
        let events = &self.orc.stores().events;
        let newest = EventRange {
            before: Some(orrery_js::number::MAX_SAFE_INTEGER),
            limit: Some(1),
            ..EventRange::default()
        };
        let Some(last) = events.read_range(run_id, newest).await?.into_iter().next() else {
            return Ok(None);
        };
        let listed = EventRange {
            types: Some(
                LIST_EVENT_TYPES
                    .iter()
                    .map(|r#type| r#type.as_str().to_owned())
                    .collect(),
            ),
            before: Some(last.seq + 1),
            ..EventRange::default()
        };
        let events = events.read_range(run_id, listed).await?;
        if events.is_empty() {
            return Ok(None);
        }
        let facts = run_facts(&events)?;
        let mut view = self.run_view(&facts).await?;
        view.operations = Some(self.operations_at(run_id, &last, facts.progress).await?);
        Ok(Some(view))
    }

    /// The operations facts of a projection that already knows its watermark (`runs.get`'s
    /// `RunState.lastSeq`): the event at exactly that sequence, never a newer one. With what the
    /// run's agents reported spending up to it (#1820), which a list row leaves out: it is read
    /// from the agent output a listing never touches.
    pub async fn operations_of(
        &self,
        run_id: &str,
        last_seq: i64,
        progress: RunProgressView,
        child_runs: i64,
    ) -> Result<Option<RunOperationsView>> {
        let at = EventRange {
            before: Some(last_seq + 1),
            limit: Some(1),
            ..EventRange::default()
        };
        let last = self
            .orc
            .stores()
            .events
            .read_range(run_id, at)
            .await?
            .into_iter()
            .next();
        let Some(last) = last.filter(|event| event.seq == last_seq) else {
            return Ok(None);
        };
        let spent = self.usage.read(run_id, last_seq, child_runs).await?;
        let mut view = self.operations_at(run_id, &last, progress).await?;
        view.usage = spent;
        Ok(Some(view))
    }

    async fn operations_at(
        &self,
        run_id: &str,
        last: &OrreryEvent,
        progress: RunProgressView,
    ) -> Result<RunOperationsView> {
        let owner = self.lease(run_id).await?.map(|held| RunOperationsViewOwner {
            holder: held.lease.holder.clone(),
            host: held.lease.host.clone(),
            since: held.lease.acquired_at.clone(),
            lapsed: held.lapsed,
        });
        Ok(RunOperationsView {
            last_seq: last.seq,
            last_activity_at: last.at.clone(),
            progress,
            owner,
            usage: None,
            // The daemon measures neither host load nor usage per run: said, never zeroed (#340).
            facets: RunOperationsViewFacets {
                host: UnavailableFacet {
                    reason: UnavailableFacetReason::NotCollected,
                },
                usage: UnavailableFacet {
                    reason: UnavailableFacetReason::NotCollected,
                },
            },
        })
    }

    /// The work item a run advances, the request behind it, and what to call the run.
    pub async fn naming(&self, summary: &RunSummary) -> Result<Naming> {
        if let Some(item) = self.work_item(summary.work_item_id.as_deref()).await? {
            return Ok(Naming {
                name: item.title.clone(),
                work_item: Some(work_item_view(&item)),
            });
        }
        let request = self.request(summary.request_id.as_deref()).await?;
        Ok(Naming {
            name: request.map_or_else(|| summary.workflow_id.clone(), |request| request.title.clone()),
            work_item: None,
        })
    }

    /// The status a client shows for a run.
    pub async fn display_status(&self, facts: &RunFacts) -> Result<DisplayStatus> {
        let context = RunDisplayContext {
            waiting_on: facts.waiting_on(),
            lease_lapsed: self.lease_lapsed(&facts.summary).await?,
        };
        Ok(display_status_for_run(
            facts.summary.status,
            facts.summary.outcome,
            context,
        ))
    }

    pub async fn run_view(&self, facts: &RunFacts) -> Result<RunSummaryView> {
        let summary = &facts.summary;
        let wait = facts.wait.as_ref();
        let Naming { name, work_item } = self.naming(summary).await?;
        let status = self.display_status(facts).await?;
        let ended = match &summary.completed_at {
            Some(completed_at) => orrery_js::date::parse(completed_at),
            None => self.now(),
        };
        let mut view = RunSummaryView::new(
            summary.id.clone(),
            name,
            summary.workflow_id.clone(),
            summary.workflow_version.clone(),
            status,
            summary.created_at.clone(),
        );
        view.outcome = summary.outcome;
        view.waiting_on = wait.map(|wait| wait.on.clone());
        view.waiting_since = wait.map(|wait| wait.at.clone());
        view.waiting_detail = wait.and_then(|wait| wait.detail.clone());
        view.started_at = summary.started_at.clone();
        view.finished_at = summary.completed_at.clone();
        view.duration_ms = elapsed(summary.started_at.as_deref(), ended);
        view.parent_run_id = filled(summary.parent_run_id.as_ref());
        view.checkpoint = summary.checkpoint.as_ref().map(|at| RunSummaryViewCheckpoint {
            run_id: at.run_id.clone(),
            step_run_id: at.step_run_id.clone(),
        });
        view.origin = summary.origin.as_ref().map(|origin| RunSummaryViewOrigin {
            workspace_id: origin.workspace_id.clone(),
            run_id: origin.run_id.clone(),
            step_run_id: origin.step_run_id.clone(),
        });
        view.coordinator = summary.coordinator.as_ref().map(|by| RunSummaryViewCoordinator {
            workspace_id: by.workspace_id.clone(),
            thread_id: by.thread_id.clone(),
            action_id: by.action_id.clone(),
            attribution: RunSummaryViewCoordinatorAttribution::parse(by.attribution.as_str())
                .expect("the two attributions are one schema"),
        });
        view.dry_run = summary.dry_run.as_ref().map(|dry_run| RunSummaryViewDryRun {
            definition_revision: dry_run.definition_revision.clone(),
            draft_revision: dry_run.draft_revision,
        });
        view.one_off.clone_from(&summary.one_off);
        view.turn_limit.clone_from(&summary.turn_limit);
        // `via` (2.85) names the coordinator thread and action a call was made for, beside the approver.
        // Or the hook and delivery of an `orrery` hook's call (2.135, #1943).
        view.started_by = summary.started_by.as_ref().map(|actor| RunSummaryViewStartedBy {
            principal_id: actor.principal_id.clone(),
            via: actor.via.clone(),
        });
        view.cancelled_by = summary.cancelled_by.as_ref().map(|actor| RunSummaryViewCancelledBy {
            principal_id: actor.principal_id.clone(),
            via: actor.via.clone(),
        });
        view.request_id = filled(summary.request_id.as_ref());
        view.work_item = work_item;
        view.agent_id = filled(facts.agent_id.as_ref());
        view.error = facts.error.as_ref().map(view_error);
        Ok(view)
    }
}
