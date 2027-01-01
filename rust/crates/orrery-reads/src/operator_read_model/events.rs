//! The collections that are read from run logs: runs, steps, children, events, artifacts, provenance and
//! open inputs. Concrete store projections; only run id metadata is enumerated, never whole run bodies.

use std::collections::VecDeque;
use std::rc::Rc;

use futures_util::TryStreamExt as _;
use orrery_auth::principal::Principal;
use orrery_base::{Clock as _, OrreryError, Result, SystemClock, json};
use orrery_core::events::reduce_run_summary;
use orrery_js::json::{from_value, to_value};
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_model::elicitation::elicitation_of;
use orrery_model::generated::model_run_provenance::RunProvenance;
use orrery_model::{
    HumanRequested, HumanRequestedKind, OrreryEvent, OrreryEventPayload as Payload, RunStatus, RunSummary,
};
use orrery_protocol::generated::live_input::{LiveDecisionTarget, LiveInputView, LiveInputViewState};
use orrery_protocol::generated::operator_reads::{OperatorCollection, OperatorPageParams, OperatorRow};
use orrery_protocol::status::{RunDisplayContext, display_status_for_run};
use orrery_run::live_input::{self, LiveHumanInput};
use orrery_store::{EventRange, EventStore, LeaseStore, RunMemo, lapsed, of_each_run};
use serde_json::Value;

use super::{
    AllowsRun, OperatorCollections, OperatorRows, OperatorSnapshot, open_collection, read_rows, revision_digest,
};
use crate::eval_trials::EvalTrials;
use crate::read_model::asked_revision;
use crate::read_model::step_run_id_of;

/// The owning live input coordinator. Without it, callback identities are owner-unavailable.
pub trait LiveInputs {
    fn state(&self, target: &LiveDecisionTarget) -> LiveInputViewState;
    /// Changes whenever a state could.
    fn revision(&self) -> String;
}

impl LiveInputs for LiveHumanInput {
    fn state(&self, target: &LiveDecisionTarget) -> LiveInputViewState {
        let state = self.inspect(&live_input::LiveDecisionTarget {
            identity: live_input::LiveDecisionIdentity {
                instance_id: target.instance_id.clone(),
                session_id: target.session_id.clone(),
                turn_id: target.turn_id.clone(),
                invocation_id: target.invocation_id.clone(),
            },
            run_id: target.run_id.clone(),
            step_run_id: target.step_run_id.clone(),
            request_id: target.request_id.clone(),
        });
        LiveInputViewState::parse(state.as_str()).unwrap_or(LiveInputViewState::OwnerUnavailable)
    }

    fn revision(&self) -> String {
        self.observation_revision()
    }
}

/// What the collections of run logs are read from.
#[derive(Clone)]
pub struct EventCollections {
    pub events: Rc<dyn EventStore>,
    pub leases: Option<Rc<dyn LeaseStore>>,
    pub allows_run: AllowsRun,
    pub live: Option<Rc<dyn LiveInputs>>,
}

/// The same, as the collections share it.
struct RunLogs {
    events: Rc<dyn EventStore>,
    leases: Option<Rc<dyn LeaseStore>>,
    allows_run: AllowsRun,
    live: Option<Rc<dyn LiveInputs>>,
    /// An eval trial (#2465) is in no store-wide page, so on neither the phone nor its alerts.
    trials: EvalTrials,
    /// What a page over every run asks of each, while its log is unchanged (#2683).
    listed: RunMemo<Option<Rc<ListedRun>>>,
    asking: RunMemo<bool>,
}

/// What a page of runs shows of one, but for what its lease adds.
struct ListedRun {
    summary: RunSummary,
    waiting_on: Option<String>,
    row: OperatorRow,
}

/// Whether a run's log changed, for a page over every run: without reading it where the store can tell.
async fn log_revision(events: &dyn EventStore, run_id: &str) -> Result<String> {
    match events.revision(run_id).await? {
        Some(revision) => Ok(revision),
        None => event_revision(events, run_id).await,
    }
}

async fn event_revision(events: &dyn EventStore, run_id: &str) -> Result<String> {
    let last = newest(events, run_id, &[], None).await?;
    Ok(last.map_or_else(|| "empty".to_owned(), |last| format!("{}:{}", last.id, last.seq)))
}

/// The run's last event, of these types when any are given, and after `since` when that is given.
async fn newest(
    events: &dyn EventStore,
    run_id: &str,
    types: &[&str],
    since: Option<i64>,
) -> Result<Option<OrreryEvent>> {
    let range = EventRange {
        before: Some(MAX_SAFE_INTEGER),
        limit: Some(1),
        types: of_types(types),
        matches: since.map(|since| Rc::new(move |event: &OrreryEvent| Ok(event.seq > since)) as _),
        ..EventRange::default()
    };
    Ok(events.read_range(run_id, range).await?.into_iter().next())
}

/// The events that say whether a run is going, parked or over. The first says that it is none of these yet.
const LIFECYCLE: [&str; 7] = [
    "run.created",
    "run.started",
    "run.resumed",
    "run.paused",
    "run.completed",
    "run.failed",
    "run.cancelled",
];

/// Whether nobody drives a run, as its lease alone says it.
pub(crate) async fn lease_lapsed(leases: &dyn LeaseStore, run_id: &str) -> Result<bool> {
    let lease = leases.get(&format!("run:{run_id}")).await?;
    let now = || leases.clock().map_or_else(|| SystemClock.now(), |clock| clock.now());
    Ok(lease.is_none_or(|lease| lapsed(&lease, now())))
}

/// Whether a run's log says, now, that the run has started and is neither parked nor over.
pub(crate) async fn still_going(events: &dyn EventStore, run_id: &str) -> Result<bool> {
    // A run that was only created has not started.
    let last = newest(events, run_id, &LIFECYCLE[1..], None).await?;
    Ok(last.is_some_and(|last| matches!(last.payload, Payload::RunStarted(_) | Payload::RunResumed(_))))
}

/// A run's first event, which is the `run.created` of every run there is.
pub(super) async fn first(events: &dyn EventStore, run_id: &str) -> Result<Option<OrreryEvent>> {
    let range = EventRange {
        limit: Some(1),
        ..EventRange::default()
    };
    Ok(events.read_range(run_id, range).await?.into_iter().next())
}

fn of_types(types: &[&str]) -> Option<Vec<String>> {
    (!types.is_empty()).then(|| types.iter().map(|&kind| kind.to_owned()).collect())
}

/// `params.runId!`: the model has refused a page of one run's collection that names no run.
fn run_of(params: &OperatorPageParams) -> &str {
    params.run_id.as_deref().unwrap_or_default()
}

/// Public events only. Bounded reads at the store, including for multi-megabyte histories.
pub async fn event_snapshot(events: Rc<dyn EventStore>, params: &OperatorPageParams) -> Result<OperatorSnapshot> {
    let run_id = run_of(params).to_owned();
    let revision = event_revision(&*events, &run_id).await?;
    let end = events.last_seq(&run_id).await?.unwrap_or(-1);
    let types = of_types(match params.collection {
        OperatorCollection::Steps => &[
            "step.scheduled",
            "step.started",
            "step.completed",
            "step.failed",
            "step.waiting",
        ],
        OperatorCollection::Children => &["child.spawned", "child.finished"],
        OperatorCollection::Artifacts => &["artifact.recorded"],
        OperatorCollection::Provenance => &["run.created"],
        _ => &[],
    });
    let step = params.step_run_id.clone().filter(|step| !step.is_empty());
    let within = Rc::new(move |event: &OrreryEvent| {
        let of_the_step = step.is_none() || step_run_id_of(event) == step.as_deref();
        Ok(event.seq <= end && of_the_step)
    });
    let rows = {
        let (events, run_id) = (events.clone(), run_id.clone());
        read_rows(-1, move |after| {
            let range = EventRange {
                after: Some(after),
                limit: Some(100),
                types: types.clone(),
                matches: Some(within.clone()),
                ..EventRange::default()
            };
            let (events, run_id) = (events.clone(), run_id.clone());
            async move {
                let page = events.read_range(&run_id, range).await?;
                let last = page.last().map(|last| last.seq);
                Ok(last.map(|last| (page.iter().flat_map(event_rows).collect(), last)))
            }
        })
    };
    Ok(OperatorSnapshot::new(revision, rows, move || {
        let (events, run_id) = (events.clone(), run_id.clone());
        async move { event_revision(&*events, &run_id).await }
    }))
}

fn event_rows(event: &OrreryEvent) -> Vec<OperatorRow> {
    let mut base = OperatorRow::new(event.id.clone(), event.event_type().as_str().to_owned());
    base.run_id = Some(event.run_id.clone());
    base.seq = Some(event.seq);
    base.at = Some(event.at.clone());
    let mut rows = Vec::new();
    match &event.payload {
        Payload::AgentUpdate(update) => {
            base.step_run_id = Some(update.step_run_id.clone());
            // Public sensitivity projection can still contain workspace paths in prose.
            // Preserve closed event metadata, never infer arbitrary text is path-free.
            let left_out = ["agent-text", "tool-arguments", "tool-results", "paths"];
            base.omitted = Some(left_out.map(str::to_owned).to_vec());
            return vec![base];
        }
        Payload::ArtifactRecorded(recorded) => {
            let artifact = &recorded.artifact;
            base.artifact_id = Some(artifact.id.clone());
            base.version = Some(artifact.version);
            base.size = Some(artifact.size);
            base.media_type = Some(artifact.media_type.clone());
            base.content_hash = Some(artifact.content_hash.clone());
        }
        Payload::RunCreated(created) => {
            if let Some(provenance) = &created.provenance {
                base.config_generation = Some(provenance.config_generation.clone());
                base.workflow_revision = Some(provenance.workflow.revision.clone());
                rows = provenance_rows(event, provenance);
            }
        }
        _ => {}
    }
    let payload = to_value(&event.payload);
    let text = |key: &str| payload.get(key).and_then(Value::as_str).map(str::to_owned);
    base.step_run_id = text("stepRunId");
    base.node_id = text("nodeId");
    base.child_run_id = text("childRunId");
    base.parent_run_id = text("parentRunId");
    base.workflow_id = text("workflowId");
    base.workflow_version = text("workflowVersion");
    base.request_id = text("requestId");
    base.work_item_id = text("workItemId");
    base.agent_id = text("agentId");
    base.attempt = payload.get("attempt").and_then(Value::as_i64);
    base.error_code = payload
        .pointer("/error/code")
        .and_then(Value::as_str)
        .map(str::to_owned);
    rows.push(base);
    rows
}

/// What a run was started on: its agents, models and templates, node by node, and the program's defaults.
fn provenance_rows(event: &OrreryEvent, provenance: &RunProvenance) -> Vec<OperatorRow> {
    let row = |id: String, kind: &str| {
        let mut row = OperatorRow::new(id, kind.to_owned());
        row.run_id = Some(event.run_id.clone());
        row
    };
    let mut rows = Vec::new();
    for (index, choice) in provenance.selections.iter().enumerate() {
        let mut selection = row(format!("{}:selection:{index}", event.id), "selection");
        selection.node_id = Some(choice.node_id.clone());
        selection.agent_id = Some(choice.agent.value.clone());
        selection.source = Some(choice.agent.source.clone());
        selection.model_id = choice.model.as_ref().map(|model| model.value.clone());
        selection.template_id = choice.template.as_ref().map(|template| template.value.clone());
        rows.push(selection);
    }
    // The program's dispatch default can still be superseded by a workflow node's own pin.
    if let Some(choice) = &provenance.item_workflow {
        let mut item = row(format!("{}:item-workflow", event.id), "item-workflow-default");
        item.workflow_id = Some(choice.value.clone());
        item.source = Some(choice.source.clone());
        item.config_generation = Some(provenance.config_generation.clone());
        rows.push(item);
    }
    if let Some(choice) = &provenance.template_pack {
        let mut pack = row(format!("{}:template-pack", event.id), "template-pack-selection");
        pack.template_pack = Some(choice.value.clone());
        pack.source = Some(choice.source.clone());
        pack.config_generation = Some(provenance.config_generation.clone());
        rows.push(pack);
    }
    rows
}

pub fn operator_event_collections(sources: EventCollections) -> OperatorCollections {
    let EventCollections {
        events,
        leases,
        allows_run,
        live,
    } = sources;
    let sources = Rc::new(RunLogs {
        events,
        leases,
        allows_run,
        live,
        trials: EvalTrials::default(),
        listed: RunMemo::default(),
        asking: RunMemo::default(),
    });
    let mut collections = OperatorCollections::new();
    for collection in [
        OperatorCollection::Events,
        OperatorCollection::Steps,
        OperatorCollection::Children,
        OperatorCollection::Artifacts,
        OperatorCollection::Provenance,
    ] {
        let events = sources.events.clone();
        let open = open_collection(move |params, _| {
            let events = events.clone();
            async move { event_snapshot(events, &params).await }
        });
        collections.insert(collection, open);
    }
    let inputs = sources.clone();
    collections.insert(
        OperatorCollection::Inputs,
        open_collection(move |params, principal| {
            let sources = inputs.clone();
            async move {
                if params.run_id.is_some() {
                    sources.inputs_of_a_run(params).await
                } else {
                    sources.inputs_of_every_run(params, principal).await
                }
            }
        }),
    );
    collections.insert(
        OperatorCollection::Runs,
        open_collection(move |params, principal| {
            let sources = sources.clone();
            async move { sources.runs(params, principal).await }
        }),
    );
    collections
}

/// One run whose open inputs are read: up to `end`, from the event after `after`.
struct InputScan {
    run_id: String,
    end: i64,
    after: i64,
    page: VecDeque<OrreryEvent>,
    /// For a run of a page over every run, its log's revision: it is passed over while the log says that it
    /// asks nothing.
    one_of_all: Option<String>,
}

impl InputScan {
    fn new(run_id: String, end: i64) -> Self {
        InputScan {
            run_id,
            end,
            after: -1,
            page: VecDeque::new(),
            one_of_all: None,
        }
    }
}

impl RunLogs {
    fn live_revision(&self) -> String {
        let live = self.live.as_deref();
        live.map_or_else(|| "unavailable".to_owned(), LiveInputs::revision)
    }

    // ------------------------------------------------------------------ inputs

    async fn inputs_of_a_run(self: Rc<Self>, params: OperatorPageParams) -> Result<OperatorSnapshot> {
        let run_id = run_of(&params).to_owned();
        let base = Rc::new(event_snapshot(self.events.clone(), &params).await?);
        let end = self.events.last_seq(&run_id).await?.unwrap_or(-1);
        let revision = format!("{}:{}", base.revision, self.live_revision());
        let rows = self.clone().open_inputs(vec![InputScan::new(run_id, end)], params);
        Ok(OperatorSnapshot::new(revision, rows, move || {
            let (sources, base) = (self.clone(), base.clone());
            async move {
                Ok(format!(
                    "{}:{}",
                    base.current_revision().await?,
                    sources.live_revision()
                ))
            }
        }))
    }

    /// Every run the caller can see (2.84, #1882): a client credential sees its own runs' inputs.
    async fn inputs_of_every_run(
        self: Rc<Self>,
        params: OperatorPageParams,
        principal: Principal,
    ) -> Result<OperatorSnapshot> {
        let records = self.runs_with_inputs(&principal).await?;
        let revision = self.inputs_revision(&records);
        let scans = records.into_iter().map(|(run_id, revision, end)| InputScan {
            one_of_all: Some(revision),
            ..InputScan::new(run_id, end)
        });
        let rows = self.clone().open_inputs(scans.collect(), params);
        Ok(OperatorSnapshot::new(revision, rows, move || {
            let (sources, principal) = (self.clone(), principal.clone());
            async move {
                let records = sources.runs_with_inputs(&principal).await?;
                Ok(sources.inputs_revision(&records))
            }
        }))
    }

    /// Each visible run, its revision and its last event's place.
    async fn runs_with_inputs(&self, principal: &Principal) -> Result<Vec<(String, String, i64)>> {
        let rows = of_each_run(self.events.list_runs().await?, async |run_id: String| {
            if self.trials.has(&*self.events, &run_id).await? || !(self.allows_run)(principal, &run_id).await? {
                return Ok(None);
            }
            let revision = log_revision(&*self.events, &run_id).await?;
            let end = self.events.last_seq(&run_id).await?.unwrap_or(-1);
            Ok(Some((run_id, revision, end)))
        });
        rows.await
    }

    fn inputs_revision(&self, records: &[(String, String, i64)]) -> String {
        let runs: Vec<_> = records.iter().map(|(run_id, revision, _)| (run_id, revision)).collect();
        revision_digest("operator-input-revision", &json!([runs, self.live_revision()]))
    }

    /// The inputs still open in these runs, run after run.
    fn open_inputs(self: Rc<Self>, scans: Vec<InputScan>, params: OperatorPageParams) -> OperatorRows {
        let params = Rc::new(params);
        read_rows(VecDeque::from(scans), move |mut scans: VecDeque<InputScan>| {
            let (sources, params) = (self.clone(), params.clone());
            async move {
                let Some(scan) = scans.front_mut() else {
                    return Ok(None);
                };
                if let Some(revision) = scan.one_of_all.take()
                    && !sources.asks(scan, revision, &params).await?
                {
                    scans.pop_front();
                    return Ok(Some((Vec::new(), scans)));
                }
                if scan.page.is_empty() {
                    let end = scan.end;
                    let range = EventRange {
                        after: Some(scan.after),
                        types: of_types(&["human.requested"]),
                        limit: Some(100),
                        matches: Some(Rc::new(move |event| Ok(event.seq <= end))),
                        ..EventRange::default()
                    };
                    scan.page = sources.events.read_range(&scan.run_id, range).await?.into();
                }
                let Some(event) = scan.page.pop_front() else {
                    scans.pop_front();
                    return Ok(Some((Vec::new(), scans)));
                };
                scan.after = event.seq;
                let row = match &event.payload {
                    Payload::HumanRequested(asked) => sources.open_input(scan, &params, &event, asked).await?,
                    _ => None,
                };
                Ok(Some((Vec::from_iter(row), scans)))
            }
        })
    }

    /// Whether anything is open in the run, of any step. Of the whole log, not of what a page took of it:
    /// the answer is kept for the log as it is now, which may hold a request that came after the page
    /// began. The page's own rows still end with it.
    async fn asks(self: &Rc<Self>, scan: &InputScan, revision: String, params: &OperatorPageParams) -> Result<bool> {
        let read = || {
            let of_any_step = OperatorPageParams {
                step_run_id: None,
                ..params.clone()
            };
            let scans = vec![InputScan::new(scan.run_id.clone(), i64::MAX)];
            let mut open = self.clone().open_inputs(scans, of_any_step);
            async move { Ok(open.try_next().await?.is_some()) }
        };
        self.asking.at(&scan.run_id, revision, read).await
    }

    /// The row of one request, when it is still open and there is someone who can take the answer.
    async fn open_input(
        &self,
        scan: &InputScan,
        params: &OperatorPageParams,
        event: &OrreryEvent,
        asked: &HumanRequested,
    ) -> Result<Option<OperatorRow>> {
        let run_id = &scan.run_id;
        let of_the_step = params.step_run_id.as_ref().filter(|step| !step.is_empty());
        if of_the_step.is_some_and(|step| *step != asked.step_run_id) {
            return Ok(None);
        }
        let request = asked.request_id.clone();
        let answers = EventRange {
            after: Some(event.seq),
            limit: Some(1),
            types: of_types(&["human.answered", "run.completed", "run.cancelled", "run.failed"]),
            matches: Some(Rc::new(move |event| {
                Ok(match &event.payload {
                    Payload::HumanAnswered(answered) => answered.request_id == request,
                    _ => true,
                })
            })),
            ..EventRange::default()
        };
        if !self.events.read_range(run_id, answers).await?.is_empty() {
            return Ok(None);
        }
        let live = asked.live_decision.as_ref().map(|identity| LiveDecisionTarget {
            instance_id: identity.instance_id.clone(),
            session_id: identity.session_id.clone(),
            turn_id: identity.turn_id.clone(),
            invocation_id: identity.invocation_id.clone(),
            run_id: run_id.clone(),
            step_run_id: asked.step_run_id.clone(),
            request_id: asked.request_id.clone(),
        });
        // A legacy permission has no living invocation. Never advertise it as a durable gate.
        // Nor an agent's question (#1133): only its live turn can take the answer.
        let form = elicitation_of(Some(&asked.context.clone().into_iter().collect()));
        if (asked.kind == HumanRequestedKind::Permission || form.is_some()) && live.is_none() {
            return Ok(None);
        }
        let mut row = OperatorRow::new(asked.request_id.clone(), asked.kind.as_str().to_owned());
        row.run_id = Some(run_id.clone());
        row.step_run_id = Some(asked.step_run_id.clone());
        row.request_id = Some(asked.request_id.clone());
        row.node_id = self.node_of(scan, event, &asked.step_run_id).await?;
        row.text = Some(asked.question.clone());
        row.options = Some(from_value(to_value(&asked.options)).map_err(OrreryError::foreign)?);
        row.at = Some(event.at.clone());
        match live {
            Some(target) => {
                let state = self.live.as_deref().map(|live| live.state(&target));
                let state = state.unwrap_or(LiveInputViewState::OwnerUnavailable);
                row.live = Some(LiveInputView { target, state });
            }
            None => {
                let kind = asked.kind.as_str();
                row.presentation_revision = Some(asked_revision(
                    run_id,
                    &asked.step_run_id,
                    &asked.request_id,
                    kind,
                    &event.at,
                ));
            }
        }
        // An agent's question is answered with content that fits its form, so the form is shown (as
        // recorded, redactions included); the rest of the context is not.
        row.form = form;
        row.omitted = Some(vec!["context".to_owned(), "artifact-links".to_owned()]);
        Ok(Some(row))
    }

    /// The node whose step asked, when the log says so without doubt.
    async fn node_of(&self, scan: &InputScan, asked: &OrreryEvent, step_run_id: &str) -> Result<Option<String>> {
        // Two records suffice to disprove uniqueness; never hydrate the whole run.
        // Do not infer a node from question text, active workflow defaults or another step.
        let (run_id, end, step) = (scan.run_id.clone(), scan.end, step_run_id.to_owned());
        let range = EventRange {
            types: of_types(&["step.scheduled"]),
            limit: Some(2),
            matches: Some(Rc::new(move |event| {
                let of_the_step = step_run_id_of(event) == Some(&step);
                Ok(event.run_id == run_id && event.seq <= end && of_the_step)
            })),
            ..EventRange::default()
        };
        let scheduled = self.events.read_range(&scan.run_id, range).await?;
        let [step] = scheduled.as_slice() else { return Ok(None) };
        Ok(match &step.payload {
            Payload::StepScheduled(scheduled) if step.seq < asked.seq && !scheduled.node_id.is_empty() => {
                Some(scheduled.node_id.clone())
            }
            _ => None,
        })
    }

    // -------------------------------------------------------------------- runs

    async fn runs(self: Rc<Self>, params: OperatorPageParams, principal: Principal) -> Result<OperatorSnapshot> {
        let records = self.visible_runs(&params, &principal).await?;
        let revision = revision_digest("operator-run-revision", &records);
        let runs = VecDeque::from(records);
        let params = Rc::new(params);
        let rows = {
            let (sources, params) = (self.clone(), params.clone());
            read_rows(runs, move |mut runs: VecDeque<VisibleRun>| {
                let (sources, params) = (sources.clone(), params.clone());
                async move {
                    let Some(run) = runs.pop_front() else {
                        return Ok(None);
                    };
                    let row = sources.run_row(run, &params).await?;
                    Ok(Some((Vec::from_iter(row), runs)))
                }
            })
        };
        Ok(OperatorSnapshot::new(revision, rows, move || {
            let (sources, params, principal) = (self.clone(), params.clone(), principal.clone());
            async move {
                let records = sources.visible_runs(&params, &principal).await?;
                Ok(revision_digest("operator-run-revision", &records))
            }
        }))
    }

    async fn visible_runs(&self, params: &OperatorPageParams, principal: &Principal) -> Result<Vec<VisibleRun>> {
        let run_ids = match &params.run_id {
            Some(run_id) => vec![run_id.clone()],
            None => self.events.list_runs().await?,
        };
        let rows = of_each_run(run_ids, async |id: String| {
            if params.run_id.is_none() && self.trials.has(&*self.events, &id).await? {
                return Ok(None);
            }
            if !(self.allows_run)(principal, &id).await? {
                return Ok(None);
            }
            let log = log_revision(&*self.events, &id).await?;
            let lapsed = match self.leases.as_deref() {
                Some(leases) => lease_lapsed(leases, &id).await?.to_string(),
                None => "unknown".to_owned(),
            };
            let revision = format!("{log}:{lapsed}");
            Ok(Some(VisibleRun { id, revision, log }))
        });
        rows.await
    }

    async fn listed_run(&self, run_id: &str) -> Result<Option<Rc<ListedRun>>> {
        let events = &*self.events;
        let Some(first) = first(events, run_id).await? else {
            return Ok(None);
        };
        let Payload::RunCreated(created) = &first.payload else {
            return Ok(None);
        };
        let last = newest(events, run_id, &LIFECYCLE, None).await?;
        let since = last.as_ref().map_or(first.seq, |last| last.seq);
        let steps = ["step.waiting", "step.completed", "step.failed"];
        let step = newest(events, run_id, &steps, Some(since)).await?;
        let last = last.filter(|last| last.id != first.id);
        let summary = reduce_run_summary([&first].into_iter().chain(&last).chain(&step))?;
        let waiting_on = step.as_ref().and_then(|step| match &step.payload {
            Payload::StepWaiting(waiting) => Some(waiting.on.as_str().to_owned()),
            _ => None,
        });
        let asked = |wanted: &Option<String>| wanted.clone().filter(|wanted| !wanted.is_empty());
        let mut row = OperatorRow::new(run_id.to_owned(), "run".to_owned());
        row.run_id = Some(run_id.to_owned());
        row.workflow_id = Some(created.workflow_id.clone());
        row.workflow_version = Some(created.workflow_version.clone());
        row.at = Some(first.at.clone());
        row.parent_run_id = asked(&created.parent_run_id);
        row.request_id = asked(&created.request_id);
        row.work_item_id = asked(&created.work_item_id);
        if let Some(provenance) = &created.provenance {
            row.config_generation = Some(provenance.config_generation.clone());
            row.workflow_revision = Some(provenance.workflow.revision.clone());
        }
        Ok(Some(Rc::new(ListedRun {
            summary,
            waiting_on,
            row,
        })))
    }

    async fn run_row(&self, run: VisibleRun, params: &OperatorPageParams) -> Result<Option<OperatorRow>> {
        let events = &*self.events;
        let VisibleRun { id: run_id, log, .. } = run;
        let listed = self.listed.at(&run_id, log, || self.listed_run(&run_id)).await?;
        let Some(listed) = listed else {
            return Ok(None);
        };
        let ListedRun {
            summary,
            waiting_on,
            row,
        } = &*listed;
        let asked = |wanted: &Option<String>| wanted.clone().filter(|wanted| !wanted.is_empty());
        if asked(&params.workflow_id).is_some_and(|wanted| Some(&wanted) != row.workflow_id.as_ref())
            || asked(&params.request_id).is_some_and(|wanted| Some(&wanted) != row.request_id.as_ref())
        {
            return Ok(None);
        }
        let shown = |lease_lapsed| {
            let context = RunDisplayContext {
                waiting_on: waiting_on.as_deref(),
                lease_lapsed,
            };
            display_status_for_run(summary.status, summary.outcome, context)
        };
        let (status, display) = match self.leases.as_deref() {
            Some(leases) => {
                let running = matches!(summary.status, RunStatus::Running | RunStatus::Waiting);
                // The log is looked at once more: a run lets go of its lease when it parks or ends.
                let lapsed = running && lease_lapsed(leases, &run_id).await? && still_going(events, &run_id).await?;
                let display = shown(lapsed);
                (display.as_str(), display)
            }
            // The 2.84 filter (#1882) matches the display status: the row's own, or, without a lease store,
            // the fold of the status the row shows with no lease to lapse.
            None => (summary.status.as_str(), shown(false)),
        };
        if params.status.as_ref().is_some_and(|wanted| !wanted.contains(&display)) {
            return Ok(None);
        }
        let mut row = row.clone();
        row.status = Some(status.to_owned());
        if self.leases.is_none() {
            row.omitted = Some(vec!["lease-derived-status".to_owned()]);
        }
        Ok(Some(row))
    }
}

#[derive(serde::Serialize)]
struct VisibleRun {
    id: String,
    revision: String,
    /// The log's own part of the revision.
    #[serde(skip)]
    log: String,
}
