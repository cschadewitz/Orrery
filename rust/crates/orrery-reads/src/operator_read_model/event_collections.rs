//! `operatorEventCollections`: concrete store projections. Only run ID metadata is enumerated, never whole
//! run bodies.
//!
//! The `runs` collection is here, for the phone's reads.

use std::rc::Rc;

use orrery_auth::Principal;
use orrery_base::{Clock as _, Result, SystemClock};
use orrery_core::events::reduce_run_summary;
use orrery_js::json::stringify;
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_model::{OrreryEvent, OrreryEventPayload as Payload, OrreryEventType, RunStatus};
use orrery_protocol::operator_reads::{OperatorCollection, OperatorPageParams, OperatorRow};
use orrery_protocol::status::{RunDisplayContext, display_status_for_run};
use orrery_store::{EventRange, EventStore, LeaseStore, lapsed};
use serde::Serialize;

use super::{AllowsRun, OperatorCollections, OperatorSnapshot, hmac, open_collection, read_rows};

#[derive(Clone)]
pub struct EventCollections {
    pub events: Rc<dyn EventStore>,
    /// Without it a run's status is its log's, and the row says that the lease was left out.
    pub leases: Option<Rc<dyn LeaseStore>>,
    pub allows_run: AllowsRun,
}

impl EventCollections {
    async fn lease_lapsed(&self, run_id: &str) -> Result<bool> {
        let Some(leases) = &self.leases else { return Ok(true) };
        let now = leases.clock().map_or_else(|| SystemClock.now(), |clock| clock.now());
        let lease = leases.get(&format!("run:{run_id}")).await?;
        Ok(lease.is_none_or(|lease| lapsed(&lease, now)))
    }

    /// The newest event of `types` for which `matches` answers yes.
    async fn newest(&self, run_id: &str, types: &[OrreryEventType], after: Option<i64>) -> Result<Option<OrreryEvent>> {
        let range = EventRange {
            before: Some(MAX_SAFE_INTEGER),
            limit: Some(1),
            types: (!types.is_empty()).then(|| types.iter().map(|kind| kind.as_str().to_owned()).collect()),
            matches: after.map(|after| Rc::new(move |event: &OrreryEvent| Ok(event.seq > after)) as _),
            ..EventRange::default()
        };
        Ok(self.events.read_range(run_id, range).await?.into_iter().next())
    }

    async fn event_revision(&self, run_id: &str) -> Result<String> {
        let last = self.newest(run_id, &[], None).await?;
        Ok(last.map_or_else(|| "empty".to_owned(), |last| format!("{}:{}", last.id, last.seq)))
    }
}

pub fn operator_event_collections(options: EventCollections) -> OperatorCollections {
    let runs = open_collection(move |params, principal| runs(options.clone(), params, principal));
    OperatorCollections::from_iter([(OperatorCollection::Runs, runs)])
}

/// A run and what its row is read from.
#[derive(Serialize)]
struct RunRecord {
    id: String,
    revision: String,
}

async fn visible_runs(
    options: &EventCollections,
    params: &OperatorPageParams,
    principal: &Principal,
) -> Result<Vec<RunRecord>> {
    let ids = match params.run_id.as_ref().filter(|id| !id.is_empty()) {
        Some(id) => vec![id.clone()],
        None => options.events.list_runs().await?,
    };
    let mut records = Vec::new();
    for id in ids {
        if !(options.allows_run)(principal, &id).await? {
            continue;
        }
        let events = options.event_revision(&id).await?;
        let lease = match &options.leases {
            Some(_) => options.lease_lapsed(&id).await?.to_string(),
            None => "unknown".to_owned(),
        };
        let revision = format!("{events}:{lease}");
        records.push(RunRecord { id, revision });
    }
    Ok(records)
}

async fn runs(options: EventCollections, params: OperatorPageParams, principal: Principal) -> Result<OperatorSnapshot> {
    let revision_of = |records: &[RunRecord]| hex::encode(hmac(b"operator-run-revision", &stringify(&records)));
    let records = visible_runs(&options, &params, &principal).await?;
    let revision = revision_of(&records);
    let current = {
        let (options, params) = (options.clone(), params.clone());
        move || {
            let (options, params, principal) = (options.clone(), params.clone(), principal.clone());
            async move { Ok(revision_of(&visible_runs(&options, &params, &principal).await?)) }
        }
    };
    let rows = read_rows(records.into_iter(), move |mut records| {
        let (options, params) = (options.clone(), params.clone());
        async move {
            let Some(record) = records.next() else { return Ok(None) };
            let row = run_row(&options, &params, record.id).await?;
            Ok(Some((Vec::from_iter(row), records)))
        }
    });
    Ok(OperatorSnapshot::new(revision, rows, current))
}

const LIFECYCLE: [OrreryEventType; 7] = [
    OrreryEventType::RunCreated,
    OrreryEventType::RunStarted,
    OrreryEventType::RunResumed,
    OrreryEventType::RunPaused,
    OrreryEventType::RunCompleted,
    OrreryEventType::RunFailed,
    OrreryEventType::RunCancelled,
];
const STEP_ENDS: [OrreryEventType; 3] = [
    OrreryEventType::StepWaiting,
    OrreryEventType::StepCompleted,
    OrreryEventType::StepFailed,
];

/// `None` for a run that the filters leave out, and for a log that does not begin with its creation.
async fn run_row(options: &EventCollections, params: &OperatorPageParams, id: String) -> Result<Option<OperatorRow>> {
    let oldest = EventRange {
        limit: Some(1),
        ..EventRange::default()
    };
    let Some(first) = options.events.read_range(&id, oldest).await?.into_iter().next() else {
        return Ok(None);
    };
    let Payload::RunCreated(created) = &first.payload else {
        return Ok(None);
    };
    let filled = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let other = |wanted: &Option<String>, has: Option<&String>| filled(wanted).is_some_and(|id| Some(&id) != has);
    if other(&params.workflow_id, Some(&created.workflow_id)) || other(&params.request_id, created.request_id.as_ref())
    {
        return Ok(None);
    }
    let last = options.newest(&id, &LIFECYCLE, None).await?;
    let since = last.as_ref().map_or(first.seq, |last| last.seq);
    let step = options.newest(&id, &STEP_ENDS, Some(since)).await?;
    let last = last.filter(|last| last.id != first.id);
    let summary = reduce_run_summary([Some(&first), last.as_ref(), step.as_ref()].into_iter().flatten())?;
    let waiting_on = step.as_ref().and_then(|step| match &step.payload {
        Payload::StepWaiting(waiting) => Some(waiting.on.as_str()),
        _ => None,
    });
    let driven = matches!(summary.status, RunStatus::Running | RunStatus::Waiting);
    let context = RunDisplayContext {
        waiting_on,
        lease_lapsed: options.leases.is_some() && driven && options.lease_lapsed(&id).await?,
    };
    // The 2.84 filter (#1882) matches the display status: the row's own, or, without a lease store, the
    // fold of the status the row shows with no lease to lapse.
    let shown = display_status_for_run(summary.status, summary.outcome, context);
    if params.status.as_ref().is_some_and(|wanted| !wanted.contains(&shown)) {
        return Ok(None);
    }
    let mut row = OperatorRow::new(id.clone(), "run".to_owned());
    row.run_id = Some(id);
    row.workflow_id = Some(created.workflow_id.clone());
    row.workflow_version = Some(created.workflow_version.clone());
    row.at = Some(first.at.clone());
    row.parent_run_id = filled(&created.parent_run_id);
    row.request_id = filled(&created.request_id);
    row.work_item_id = filled(&created.work_item_id);
    if let Some(provenance) = &created.provenance {
        row.config_generation = Some(provenance.config_generation.clone());
        row.workflow_revision = Some(provenance.workflow.revision.clone());
    }
    row.status = Some(if options.leases.is_some() {
        shown.as_str().to_owned()
    } else {
        row.omitted = Some(vec!["lease-derived-status".to_owned()]);
        summary.status.as_str().to_owned()
    });
    Ok(Some(row))
}
