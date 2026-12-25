//! A continuation's record in its run's log, and the changes made to it under the run's lease.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::continuation_admission::{
    ContinuationCommit, ContinuationDispatch, ContinuationEntry, ContinuationJournal, ContinuationKind, Repeatable,
};
use orrery_auth::errors::auth_forbidden;
use orrery_auth::principal::{Permission, holds};
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_core::canonical_json;
use orrery_js::json::{from_value, to_value};
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_model::admission_retry::RetryContext;
use orrery_model::continuation_admission::{
    ContinuationBlock, ContinuationCommand, ContinuationReceipt, ContinuationState,
};
use orrery_model::generated::events_events::{
    ContinuationRecorded, ContinuationRecordedDecision, EventJournalCorrelation, EventJournalCorrelationKind,
};
use orrery_model::{OrreryEvent, OrreryEventInput, OrreryEventPayload, OrreryEventType};
use orrery_store::{ContinuationLocator, DurableEventAppend, EventRange, ExecutionSensitivity, execution_events};

use super::{AdmissionFence, Continuations, FreshFenceRequired, unavailable};
use crate::generated::continuation_admission::ENTRY_SCHEMA;
use crate::principals::actor_of;

fn correlation(id: &str, revision: i64) -> EventJournalCorrelation {
    EventJournalCorrelation {
        kind: EventJournalCorrelationKind::Continuation,
        id: id.to_owned(),
        revision,
    }
}

fn names(event: &OrreryEvent, id: &str) -> bool {
    let journal = event.journal.as_ref();
    journal.is_some_and(|journal| journal.kind == EventJournalCorrelationKind::Continuation && journal.id == id)
}

/// Whether a restored entry is consistent with itself and with the event that carries it.
fn sound(
    entry: &ContinuationEntry,
    event: &OrreryEvent,
    recorded: &ContinuationRecorded,
    run_id: &str,
    id: &str,
) -> bool {
    let receipt = &entry.receipt;
    let dispatched_as = match entry.dispatch {
        ContinuationDispatch::Settled => Some(ContinuationState::Settled),
        ContinuationDispatch::Attached => Some(ContinuationState::Accepted),
        ContinuationDispatch::Ambiguous => Some(ContinuationState::Blocked),
        ContinuationDispatch::Needed => None,
    };
    let actor = entry.actor.as_ref();
    event
        .journal
        .as_ref()
        .is_some_and(|journal| journal.revision == entry.revision)
        && receipt.continuation_id == id
        && receipt.run_id == run_id
        && recorded.continuation_id == id
        && to_value(&recorded.state) == to_value(&receipt.state)
        && (receipt.state == ContinuationState::Blocked) == receipt.blocked_reason.is_some()
        && dispatched_as.is_none_or(|state| state == receipt.state)
        && entry.boundary.event_seq < event.seq
        && entry.command.run_id == run_id
        && receipt.expected_boundary == entry.command.expected_boundary
        && actor.is_none_or(|actor| actor.principal_id == entry.principal_id)
}

impl Continuations {
    /// The last record of a continuation, once it is known to be on disk.
    pub(super) async fn latest(&self, run_id: &str, id: &str) -> Result<Option<ContinuationEntry>> {
        let stores = self.stores();
        let wanted = id.to_owned();
        let range = EventRange {
            before: Some(MAX_SAFE_INTEGER),
            limit: Some(1),
            types: Some(vec![OrreryEventType::ContinuationRecorded.as_str().to_owned()]),
            matches: Some(Rc::new(move |event| Ok(names(event, &wanted)))),
            ..EventRange::default()
        };
        let Some(event) = stores.events.read_range(run_id, range).await?.into_iter().next() else {
            return Ok(None);
        };
        // A failed append sync can leave readable bytes. Never turn those bytes into
        // an accepted receipt without verifying and synchronizing the existing marker.
        let (Some(marker), Some(journal)) = (&event.journal, stores.events.journal()) else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Durable continuation inspection is unavailable",
            ));
        };
        if journal.synchronize_journal(run_id, marker).await.is_err() {
            let message = "Continuation durability could not be verified";
            return Err(OrreryError::new(ErrorCode::RunState, message).with_details(json!({
                "continuationId": id,
                "recovery": "reconcile",
                "uncertain": true,
            })));
        }
        let restored = execution_events(vec![event.clone()], &*stores.execution).await?;
        let restored = restored.into_iter().next();
        let restored = restored.filter(|restored| restored.execution_payload_ref.is_some());
        let Some(OrreryEventPayload::ContinuationRecorded(recorded)) = restored.map(|restored| restored.payload) else {
            return Err(unavailable());
        };
        let entry = recorded.entry.as_ref().map(to_value).unwrap_or_default();
        let entry: ContinuationEntry = ENTRY_SCHEMA.read(&entry).map_err(|_| unavailable())?;
        if !sound(&entry, &event, &recorded, run_id, id) {
            return Err(unavailable());
        }
        Ok(Some(entry))
    }

    pub(super) async fn write(&self, entry: &ContinuationEntry, expected_seq: i64, decides: bool) -> Result<()> {
        let Some(journal) = self.stores().events.journal() else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Durable continuation publication is unavailable",
            ));
        };
        let receipt = &entry.receipt;
        let entry_json = to_value(entry);
        let written = canonical_json(&entry_json)?;
        let decided = || -> Option<ContinuationRecordedDecision> {
            let command = entry.command.decision.as_ref().filter(|_| decides)?;
            Some(ContinuationRecordedDecision {
                request_id: command.request_id.clone(),
                step_run_id: entry.boundary.step_run_id.clone()?,
                answer: command.option_id.clone(),
                actor: entry.actor.clone()?,
            })
        };
        let recorded = ContinuationRecorded {
            decision: decided(),
            entry: Some(from_value(entry_json).map_err(OrreryError::foreign)?),
            ..ContinuationRecorded::new(
                receipt.continuation_id.clone(),
                from_value(to_value(&receipt.state)).map_err(OrreryError::foreign)?,
            )
        };
        let input = OrreryEventInput {
            run_id: receipt.run_id.clone(),
            payload: recorded.into(),
            execution_payload_ref: None,
            journal: Some(correlation(&receipt.continuation_id, entry.revision)),
        };
        let same = move |event: OrreryEvent| -> Result<bool> {
            let OrreryEventPayload::ContinuationRecorded(recorded) = &event.payload else {
                return Ok(false);
            };
            match &recorded.entry {
                Some(entry) => Ok(canonical_json(&to_value(entry))? == written),
                None => Ok(false),
            }
        };
        let options = DurableEventAppend {
            expected_seq,
            correlation: correlation(&receipt.continuation_id, entry.revision),
            equivalent: Rc::new(move |event| {
                let same = same(event);
                Box::pin(async { same })
            }),
        };
        journal.append_durable_unique(input, options).await.map(drop)
    }

    pub(super) async fn last_seq(&self, run_id: &str) -> Result<i64> {
        Ok(self.stores().events.last_seq(run_id).await?.unwrap_or(-1))
    }

    pub(super) async fn transition(
        &self,
        entry: &ContinuationEntry,
        state: ContinuationState,
        dispatch: ContinuationDispatch,
        blocked_reason: Option<ContinuationBlock>,
    ) -> Result<ContinuationEntry> {
        let next = ContinuationEntry {
            revision: entry.revision + 1,
            receipt: ContinuationReceipt {
                state,
                blocked_reason,
                ..entry.receipt.clone()
            },
            dispatch,
            ..entry.clone()
        };
        let last = self.last_seq(&entry.receipt.run_id).await?;
        self.write(&next, last, false).await?;
        Ok(next)
    }

    async fn commit_fenced(
        &self,
        input: ContinuationCommit,
        context: Rc<dyn RetryContext>,
    ) -> Result<ContinuationEntry> {
        context.reauthorize().await?;
        let command = &input.command;
        let locator = ContinuationLocator {
            operation_id: input.operation_id.clone(),
            continuation_id: input.continuation_id.clone(),
            run_id: command.run_id.clone(),
            principal_id: input.principal_id.clone(),
            workspace_id: input.workspace_id.clone(),
        };
        let locators = &self.0.locators;
        if let Some(prior) = self.latest(&command.run_id, &input.continuation_id).await? {
            if prior.receipt.operation_id != input.operation_id
                || prior.principal_id != input.principal_id
                || prior.workspace_id != input.workspace_id
                || prior.command != *command
            {
                return Err(unavailable());
            }
            context.reauthorize().await?;
            locators.bind(&locator).await?;
            return Ok(prior);
        }
        let snapshot = self.validate_current(command).await?;
        let principal = (self.context()?.access.current)().await?;
        let event_seq = snapshot.boundary.event_seq;
        let entry = ContinuationEntry {
            schema_version: 1,
            kind: ContinuationKind::Continuation,
            revision: 0,
            command: command.clone(),
            principal_id: input.principal_id,
            workspace_id: input.workspace_id,
            actor: Some(actor_of(&principal)),
            boundary: snapshot.boundary,
            dispatch: ContinuationDispatch::Needed,
            receipt: ContinuationReceipt {
                operation_id: input.operation_id,
                continuation_id: input.continuation_id,
                run_id: command.run_id.clone(),
                expected_boundary: command.expected_boundary.clone(),
                state: ContinuationState::Accepted,
                blocked_reason: None,
            },
        };
        locators.bind(&locator).await?;
        let note = command.decision.as_ref().and_then(|decision| decision.note.as_ref());
        if let Some(note) = note.filter(|note| !note.is_empty()) {
            let sensitivity = ExecutionSensitivity {
                sensitive_names: Vec::new(),
                secrets: vec![Json::from(note.as_str())],
            };
            self.stores()
                .execution
                .add_sensitivity(&command.run_id, sensitivity)
                .await?;
        }
        context.reauthorize().await?;
        self.write(&entry, event_seq, command.decision.is_some()).await?;
        Ok(entry)
    }
}

#[async_trait(?Send)]
impl ContinuationJournal for Continuations {
    async fn read(&self, id: &str) -> Result<Option<ContinuationEntry>> {
        let scope = self.context()?;
        let current = (scope.access.current)().await?;
        if current.id != scope.principal_id || !holds(&current, scope.grant) {
            return Err(auth_forbidden());
        }
        let ours = |locator: &ContinuationLocator| {
            (scope.grant != Permission::RunsControl || locator.principal_id == scope.principal_id)
                && locator.workspace_id == scope.access.workspace_id
        };
        let Some(locator) = self.0.locators.read(id).await?.filter(ours) else {
            return Ok(None);
        };
        self.authorize(&locator.run_id, scope.grant, false).await?;
        let locator = ContinuationLocator {
            continuation_id: id.to_owned(),
            ..locator
        };
        self.located(&locator).await
    }

    async fn with_admission(&self, run_id: &str, work: Repeatable<'_>) -> Result<()> {
        // A retained claim keeps its existing authorization, conflict and recovery path.
        let needs_fence = |error: &OrreryError| error.attached::<FreshFenceRequired>().is_some();
        match work().await {
            Err(error) if needs_fence(&error) => {}
            answered => return answered,
        }
        // The lookup-miss callback refused before any claim publication. Both retry
        // mutexes are now released, so acquire run ownership in the established order.
        let entered = Cell::new(false);
        let under_fence = async || {
            entered.set(true);
            let fence = Rc::new(AdmissionFence {
                run_id: run_id.to_owned(),
                active: Cell::new(true),
            });
            let answered = self.0.admission_fence.run(fence.clone(), work()).await;
            fence.active.set(false);
            answered
        };
        let Err(error) = self.fenced(run_id, under_fence).await else {
            return Ok(());
        };
        let contended = error.is(ErrorCode::RunLeased) || error.is(ErrorCode::StoreLockTimeout);
        if entered.get() || !contended {
            return Err(error);
        }
        // Another same-key caller may have published while we waited for ownership.
        // Adopt that existing claim through the ordinary replay/recovery path. A
        // second miss still cannot publish and retains the original fence refusal.
        match work().await {
            Err(missed) if needs_fence(&missed) => Err(error),
            answered => answered,
        }
    }

    async fn validate_fresh(&self, command: ContinuationCommand) -> Result<()> {
        // Never acquire run ownership while holding the retry catalog mutex.
        // Existing keys bypass this callback, preserving replay during execution.
        let fence = self.0.admission_fence.get();
        if !fence.is_some_and(|fence| fence.active.get() && fence.run_id == command.run_id) {
            let error = OrreryError::plain("Fresh continuation requires run ownership");
            return Err(error.attach(FreshFenceRequired));
        }
        self.validate_current(&command).await.map(drop)
    }

    async fn commit(&self, input: ContinuationCommit, context: Rc<dyn RetryContext>) -> Result<ContinuationEntry> {
        context.reauthorize().await?;
        let run_id = input.command.run_id.clone();
        self.fenced(&run_id, async || self.commit_fenced(input, context).await)
            .await
    }
}
