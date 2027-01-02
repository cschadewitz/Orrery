//! Public event facade: save secret-bearing originals privately before publishing a scrubbed durable
//! event.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, OrreryError, Result, Subscription, finish, json};
use orrery_core::events::public_event;
use orrery_js::json as js;
use orrery_model::generated::model_workflow_inputs::WorkflowInputDeclaration;
use orrery_model::{
    EventJournalCorrelation, OrreryEvent, OrreryEventInput, OrreryEventPayload, OrreryEventType, WorkflowInputSchema,
};
use orrery_schema::Parse as _;
use orrery_sys::crypto;

use crate::event_store::{
    DurableEventAppend, EventFilter, EventJournal, EventListener, EventObservation, EventObservations, EventRange,
    EventStore, EventSync, ObservationLimits,
};
use crate::execution_store::{ExecutionPayloadReference, ExecutionStore, Redactor, public_input_vars, unavailable};
use crate::generated::ExecutionInputs;
use crate::run_memo::RunMemo;
use crate::store_contracts::MAX_SAFE_INTEGER;
use crate::workflow_store::WorkflowVersionStore;

const REDACTED: &str = "[REDACTED]";

struct Protected {
    public_events: Rc<dyn EventStore>,
    execution: Rc<dyn ExecutionStore>,
    workflows: Option<Rc<dyn WorkflowVersionStore>>,
    public_only_runs: RefCell<HashSet<String>>,
    /// Which private records to look at when a log's revision is asked for, without reading the log again.
    ends: RunMemo<Ends>,
}

#[derive(Clone)]
pub struct ProtectedEventStore(Rc<Protected>);

fn not_supported(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::NotSupported, message)
}

fn run_state(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

/// The page that holds the last event only.
fn last_one() -> EventRange {
    EventRange {
        before: Some(MAX_SAFE_INTEGER),
        limit: Some(1),
        ..EventRange::default()
    }
}

fn first_one() -> EventRange {
    EventRange {
        limit: Some(1),
        ..EventRange::default()
    }
}

/// The event's private payload, when it has one.
fn payload_ref(event: &OrreryEvent) -> Option<&str> {
    event.execution_payload_ref.as_deref().filter(|own| !own.is_empty())
}

/// What a run's `run.created` says about where its definition and its inputs are.
#[derive(Clone)]
struct Creation {
    run_id: String,
    workflow_id: String,
    workflow_version: String,
    parent_run_id: Option<String>,
    inputs_stored: bool,
}

impl Creation {
    /// `None` for an event that is no `run.created`.
    fn of(run_id: &str, payload: &OrreryEventPayload) -> Option<Self> {
        let OrreryEventPayload::RunCreated(created) = payload else {
            return None;
        };
        Some(Creation {
            run_id: run_id.to_owned(),
            workflow_id: created.workflow_id.clone(),
            workflow_version: created.workflow_version.clone(),
            parent_run_id: created.parent_run_id.clone().filter(|parent| !parent.is_empty()),
            inputs_stored: created.execution_inputs_stored,
        })
    }

    fn of_event(event: Option<&OrreryEvent>) -> Option<Self> {
        event.and_then(|event| Self::of(&event.run_id, &event.payload))
    }
}

/// What the two ends of a run's public log say about its private records.
#[derive(Clone)]
struct Ends {
    created: Option<Creation>,
    /// The last event's private payload, when it has one, and the type of that event.
    sealed: Option<(String, String)>,
}

impl Ends {
    fn of(first: Option<&OrreryEvent>, last: Option<&OrreryEvent>) -> Self {
        Ends {
            created: Creation::of_event(first),
            sealed: last.and_then(|last| Some((payload_ref(last)?.to_owned(), last.event_type().as_str().to_owned()))),
        }
    }
}

/// `sensitiveInputNames(schema).length > 0`, until CORE's workflow inputs are here: whether a
/// workflow declares any sensitive input, object properties and array items included.
fn declares_sensitive_input(schema: Option<&WorkflowInputSchema>) -> bool {
    fn contains(declaration: &WorkflowInputDeclaration) -> bool {
        let nested = declaration
            .properties
            .iter()
            .flatten()
            .any(|(_, inner)| contains(inner));
        declaration.sensitive == Some(true) || declaration.items.as_deref().is_some_and(contains) || nested
    }
    schema.is_some_and(|schema| schema.fields.values().any(contains))
}

/// `{ ...input, payload: publicActors(input.payload) }`
fn without_credentials(input: OrreryEventInput) -> OrreryEventInput {
    let event = input.into_event("", 0, "");
    let scrubbed = match public_event(&event) {
        Cow::Owned(scrubbed) => Some(scrubbed),
        Cow::Borrowed(_) => None,
    };
    let event = scrubbed.unwrap_or(event);
    OrreryEventInput {
        run_id: event.run_id,
        payload: event.payload,
        execution_payload_ref: event.execution_payload_ref,
        journal: event.journal,
    }
}

/// The private entry of a journal event or an explicit scoped Save, taken out of `payload`. Those are
/// always private, also in runs without sensitive inputs. `None` for every other event.
fn take_private_entry(payload: &mut OrreryEventPayload) -> Option<Option<IndexMap<String, Json>>> {
    match payload {
        OrreryEventPayload::RevisionRecorded(own) => Some(own.entry.take()),
        OrreryEventPayload::ContinuationRecorded(own) => Some(own.entry.take()),
        OrreryEventPayload::AgentPermission(own) if own.scoped_approval_ref.is_some() || own.entry.is_some() => {
            Some(own.entry.take())
        }
        _ => None,
    }
}

impl Protected {
    async fn first(&self, run_id: &str) -> Result<Option<OrreryEvent>> {
        Ok(self
            .public_events
            .read_range(run_id, first_one())
            .await?
            .into_iter()
            .next())
    }

    async fn latest(&self, run_id: &str) -> Result<Option<OrreryEvent>> {
        Ok(self
            .public_events
            .read_range(run_id, last_one())
            .await?
            .into_iter()
            .next())
    }

    /// Known typed plaintext histories require explicit migration, including inherited legacy children.
    async fn require_safe_legacy(&self, run_id: &str, created: Option<Creation>) -> Result<()> {
        self.require_safe_ancestry(run_id, created, async |id| {
            Ok(Creation::of_event(self.first(id).await?.as_ref()))
        })
        .await
    }

    async fn require_safe_ancestry(
        &self,
        run_id: &str,
        created: Option<Creation>,
        mut read_first: impl AsyncFnMut(&str) -> Result<Option<Creation>>,
    ) -> Result<()> {
        let Some(workflows) = &self.workflows else {
            return Ok(());
        };
        let first = match created {
            Some(created) => Some(created),
            None => read_first(run_id).await?,
        };
        let Some(mut first) = first.filter(|first| !first.inputs_stored) else {
            return Ok(());
        };
        // A parent promoted after a sensitive child has a private input record and protected suffix,
        // despite its originally ordinary run.created. The integrity guard checks it.
        if self.execution.has_inputs(run_id).await? {
            return Ok(());
        }
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(first.run_id) {
                return Err(unavailable());
            }
            // Inline definitions are stored only under their enclosing registered root.
            let mut definition = workflows.get(&first.workflow_id, &first.workflow_version).await?;
            if definition.is_none()
                && let Some((root, _)) = first.workflow_id.split_once("::")
            {
                definition = workflows.get(root, &first.workflow_version).await?;
            }
            if definition.is_some_and(|definition| declares_sensitive_input(definition.input_schema.as_ref())) {
                return Err(run_state(
                    "legacy sensitive execution requires explicit migration before reading or resuming",
                ));
            }
            let Some(parent) = first.parent_run_id else {
                return Ok(());
            };
            match read_first(&parent).await? {
                Some(parent) => first = parent,
                None => return Ok(()),
            }
        }
    }

    /// The latest authenticated payload seals every sensitivity overlay used by this run.
    async fn require_integrity(&self, run_id: &str, observed: Option<Ends>) -> Result<()> {
        let (observed, sealed) = match observed {
            Some(ends) => (Some(ends.created), ends.sealed),
            None => (None, Ends::of(None, self.latest(run_id).await?.as_ref()).sealed),
        };
        if let Some((payload, kind)) = sealed {
            self.execution.check_payload(run_id, &payload, &kind).await?;
            return Ok(());
        }
        let first = match observed {
            Some(created) => created,
            None => Creation::of_event(self.first(run_id).await?.as_ref()),
        };
        if first.is_some_and(|first| first.inputs_stored) && !self.execution.has_inputs(run_id).await? {
            return Err(unavailable());
        }
        Ok(())
    }

    /// What every read of a run checks first.
    async fn require_readable(&self, run_id: &str) -> Result<()> {
        self.require_safe_legacy(run_id, None).await?;
        self.require_integrity(run_id, None).await
    }

    /// The two ends of a log, read again only when it has changed.
    async fn ends(&self, run_id: &str) -> Result<Ends> {
        let read = async || {
            let latest = self.latest(run_id).await?;
            Ok(Ends::of(self.first(run_id).await?.as_ref(), latest.as_ref()))
        };
        self.ends.get(&*self.public_events, run_id, read).await
    }

    /// The one event that matches, with its private original.
    async fn restore(&self, event: OrreryEvent) -> Result<OrreryEvent> {
        let mut restored = execution_events(vec![event], &*self.execution).await?;
        restored.pop().ok_or_else(unavailable)
    }

    async fn authenticate_event(&self, snapshot: &OrreryEvent) -> Result<OrreryEvent> {
        self.require_readable(&snapshot.run_id).await?;
        let (id, seq) = (snapshot.id.clone(), snapshot.seq);
        let range = EventRange {
            limit: Some(2),
            matches: Some(Rc::new(move |event| Ok(event.id == id || event.seq == seq))),
            ..EventRange::default()
        };
        let events = self.public_events.read_range(&snapshot.run_id, range).await?;
        let event = only(events).filter(|event| event == snapshot).ok_or_else(unavailable)?;
        // Protected admission events cannot be downgraded to a public-only payload. Refuse older
        // pre-promotion events too: this seam cannot reconstruct originals.
        if payload_ref(&event).is_none()
            && (Creation::of_event(Some(&event)).is_some_and(|created| created.inputs_stored)
                || self.execution.get_inputs(&snapshot.run_id).await?.is_some())
        {
            return Err(unavailable());
        }
        self.restore(event).await
    }

    async fn authenticate_marker(&self, run_id: &str, expected: &EventJournalCorrelation) -> Result<OrreryEvent> {
        self.require_readable(run_id).await?;
        let wanted = expected.clone();
        let range = EventRange {
            limit: Some(2),
            matches: Some(Rc::new(move |event| Ok(event.journal.as_ref() == Some(&wanted)))),
            ..EventRange::default()
        };
        let event = only(self.public_events.read_range(run_id, range).await?).ok_or_else(unavailable)?;
        let recorded = format!("{}.recorded", expected.kind.as_str());
        if event.run_id != run_id || event.event_type().as_str() != recorded || payload_ref(&event).is_none() {
            return Err(unavailable());
        }
        let restored = self.restore(event).await?;
        let entry = match &restored.payload {
            OrreryEventPayload::ContinuationRecorded(own) => own.entry.is_some(),
            OrreryEventPayload::RevisionRecorded(own) => own.entry.is_some(),
            _ => false,
        };
        if !entry {
            return Err(unavailable());
        }
        Ok(restored)
    }

    /// Seal `original`, and answer with the public form of it that `public` is, naming the sealed one.
    async fn seal(&self, original: OrreryEventInput, public: OrreryEventInput) -> Result<OrreryEventInput> {
        let payload = crypto::random_uuid();
        self.execution.put_payload(&payload, original).await?;
        Ok(OrreryEventInput {
            execution_payload_ref: Some(payload),
            ..public
        })
    }

    async fn append_durable_unique(
        self: Rc<Self>,
        input: OrreryEventInput,
        options: DurableEventAppend,
    ) -> Result<OrreryEvent> {
        let journal = self
            .public_events
            .journal()
            .ok_or_else(|| not_supported("this event store has no durable journal publication"))?;
        let kind = input.event_type();
        if !matches!(
            kind,
            OrreryEventType::RevisionRecorded | OrreryEventType::ContinuationRecorded
        ) {
            return Err(not_supported("durable journal publication requires a journal event"));
        }
        let inputs = self.execution.get_inputs(&input.run_id).await?;
        let mut metadata = input.clone();
        let entry = take_private_entry(&mut metadata.payload).flatten();
        if inputs.is_none() || entry.is_none() {
            return Err(unavailable());
        }
        self.require_readable(&input.run_id).await?;
        let public = self.seal(input, without_credentials(metadata)).await?;
        let own = self.clone();
        let equivalent = options.equivalent;
        let options = DurableEventAppend {
            equivalent: Rc::new(move |existing| {
                let (own, equivalent) = (own.clone(), equivalent.clone());
                Box::pin(async move {
                    if payload_ref(&existing).is_none() || existing.event_type() != kind {
                        return Ok(false);
                    }
                    equivalent(own.restore(existing).await?).await
                })
            }),
            ..options
        };
        journal.append_durable_unique(public, options).await
    }

    async fn append(&self, mut input: OrreryEventInput) -> Result<OrreryEvent> {
        let inputs = self.execution.get_inputs(&input.run_id).await?;
        let mut metadata = input.clone();
        let public = if let Some(entry) = take_private_entry(&mut metadata.payload) {
            // Runtime boundary setup must promote inputs through the existing protected store.
            let (Some(inputs), Some(_)) = (inputs, entry) else {
                return Err(unavailable());
            };
            let scoped = match &input.payload {
                OrreryEventPayload::AgentPermission(own) => Some(own.scoped_approval_ref.as_deref().unwrap_or("")),
                _ => None,
            };
            if scoped == Some("") {
                return Err(unavailable());
            }
            // The shared permission API accepts free-form metadata, even though the current scoped
            // producer uses fixed text. Neither strings nor UUID-shaped caller refs are disclosure
            // authority. Keep their original values in the encrypted payload.
            if scoped.is_some() {
                let redactor = Redactor::new(&inputs.secrets);
                let original = js::to_value(&metadata.payload);
                let mut public = redactor.value(&original, false);
                // The step, its session and the policy's own record are this daemon's, as for any other
                // permission.
                let mut all = Projection {
                    original: &original,
                    public: &mut public,
                };
                all.keep(&["stepRunId", "sessionId", "rule"]);
                metadata.payload = readable(input.event_type(), public)?;
            }
            without_credentials(metadata)
        } else if let Some(inputs) = inputs {
            self.public_only_runs.borrow_mut().remove(&input.run_id);
            if let Some(previous) = self.latest(&input.run_id).await?
                && let Some(payload) = payload_ref(&previous)
            {
                let kind = previous.event_type();
                // Every overlay there is was read with the inputs above.
                self.execution
                    .check_payload(&input.run_id, payload, kind.as_str())
                    .await?;
            }
            let chosen = self.answers_with_an_option(&input).await?;
            let public = without_credentials(metadata);
            let payload = project(&public.payload, &inputs, chosen);
            drop_undefined_vars(&mut input.payload);
            OrreryEventInput {
                // A future field must fail closed rather than persist a projection that readers cannot
                // parse.
                payload: represented(input.event_type(), payload)?,
                ..public
            }
        } else {
            self.require_public_only(&input).await?;
            // No sealed record here: nothing reads a credential back from a public-only run's log.
            return self.public_events.append(without_credentials(metadata)).await;
        };
        let public = self.seal(input, public).await?;
        self.public_events.append(public).await
    }

    /// Without private inputs, a run may only grow when nothing in its log says that it has some.
    async fn require_public_only(&self, input: &OrreryEventInput) -> Result<()> {
        if self.public_only_runs.borrow().contains(&input.run_id) {
            return Ok(());
        }
        let created = || Creation::of(&input.run_id, &input.payload);
        self.require_safe_legacy(&input.run_id, created()).await?;
        let first = match created() {
            Some(created) => Some(created),
            None => Creation::of_event(self.first(&input.run_id).await?.as_ref()),
        };
        let latest = self.latest(&input.run_id).await?;
        if first.is_some_and(|first| first.inputs_stored) || latest.as_ref().and_then(payload_ref).is_some() {
            return Err(unavailable());
        }
        let mut runs = self.public_only_runs.borrow_mut();
        if runs.len() >= 256 {
            runs.clear();
        }
        runs.insert(input.run_id.clone());
        Ok(())
    }

    /// Whether `input` answers a request of this run by naming one of the options it gave, and not
    /// with text of the person's own.
    async fn answers_with_an_option(&self, input: &OrreryEventInput) -> Result<bool> {
        let OrreryEventPayload::HumanAnswered(answered) = &input.payload else {
            return Ok(false);
        };
        let kinds = [OrreryEventType::HumanRequested];
        let requests = self.public_events.read_types(&input.run_id, &kinds).await?;
        let matching = requests.iter().rev().find_map(|event| match &event.payload {
            OrreryEventPayload::HumanRequested(own) if own.request_id == answered.request_id => Some(own),
            _ => None,
        });
        Ok(matching.is_some_and(|own| own.options.iter().any(|option| option.id == answered.answer)))
    }

    async fn read_observation(&self, run_id: &str, limits: ObservationLimits) -> Result<EventObservation> {
        let observations = self
            .public_events
            .observations()
            .ok_or_else(|| run_state("This event store has no complete event observation"))?;
        // Read first: even a missing directory must fail without an ordinary reader's init.
        let mut observation = observations.read_observation(run_id, limits).await?;
        let events = std::mem::take(&mut observation.events);
        let created = || Creation::of_event(events.first());
        let mut verify = vec![observation];
        let mut remaining_events = limits.max_events - events.len() as i64;
        let mut ancestors = 0;
        self.require_safe_ancestry(run_id, created(), async |id| {
            if id == run_id {
                return Ok(created());
            }
            // Legacy ancestry shares the event budget. Its explicit depth limit also bounds total
            // bytes to at most 33 files, each with the caller's byte ceiling.
            ancestors += 1;
            if ancestors > 32 || remaining_events < 1 {
                return Err(run_state("Event observation ancestry exceeds its read limit"));
            }
            let limits = ObservationLimits {
                max_events: remaining_events,
                ..limits
            };
            let mut parent = observations.read_observation(id, limits).await?;
            let events = std::mem::take(&mut parent.events);
            remaining_events -= events.len() as i64;
            verify.push(parent);
            Ok(Creation::of_event(events.first()))
        })
        .await?;
        self.require_integrity(run_id, Some(Ends::of(events.first(), events.last())))
            .await?;
        // Public verifiers only: private authentication belongs to the first observation and the
        // caller's separate identity check, never to this second public scan.
        let verify = Rc::new(verify);
        Ok(EventObservation::new(events, move || {
            let verify = verify.clone();
            Box::pin(async move {
                for check in verify.iter() {
                    check.verify_unchanged().await?;
                }
                Ok(())
            })
        }))
    }
}

/// The event of a page that holds exactly one.
fn only(events: Vec<OrreryEvent>) -> Option<OrreryEvent> {
    let [event] = <[OrreryEvent; 1]>::try_from(events).ok()?;
    Some(event)
}

fn represented(kind: OrreryEventType, payload: Json) -> Result<OrreryEventPayload> {
    readable(kind, payload).map_err(|_| run_state("sensitive event projection could not be represented safely"))
}

/// A public payload as readers parse it, or what is wrong with it.
fn readable(kind: OrreryEventType, payload: Json) -> Result<OrreryEventPayload> {
    let event = json!({
        "id": "projection", "runId": "projection", "seq": 0, "at": "projection", "type": kind.as_str(), "payload": payload,
    });
    Ok(OrreryEvent::parse(&event)?.payload)
}

/// A redacted value beside its original, whose structure it has.
struct Projection<'a> {
    original: &'a Json,
    public: &'a mut Json,
}

impl Projection<'_> {
    fn at(&mut self, name: &str) -> Option<Projection<'_>> {
        Some(Projection {
            original: self.original.get(name)?,
            public: self.public.get_mut(name)?,
        })
    }

    fn each(&mut self, name: &str) -> impl Iterator<Item = Projection<'_>> {
        let original = self.original.get(name).and_then(Json::as_array);
        let public = self.public.get_mut(name).and_then(Json::as_array_mut);
        let pairs = original.into_iter().flatten().zip(public.into_iter().flatten());
        pairs.map(|(original, public)| Projection { original, public })
    }

    fn set(&mut self, name: &str, value: impl Into<Json>) {
        if let Json::Object(public) = &mut *self.public {
            public.insert(name.to_owned(), value.into());
        }
    }

    /// These fields are as they were.
    fn keep(&mut self, names: &[&str]) {
        for name in names {
            if let Some(original) = self.original.get(name) {
                self.set(name, original.clone());
            }
        }
    }

    /// This field may name anything in its keys, so those are redacted too.
    fn redact_keys(&mut self, name: &str, redactor: &Redactor) {
        if let Some(original) = self.original.get(name) {
            self.set(name, redactor.value(original, true));
        }
    }
}

/// Structural identifiers, enum tags and counters are runtime metadata, not free-form values.
/// Coincidental matches (a secret of "a", true or 1) must not corrupt replay.
const STRUCTURE: &[&str] = &[
    "actor",
    "workflowId",
    "workflowVersion",
    // Provenance is schema-limited metadata with all input values already withheld.
    "provenance",
    "requestId",
    "workItemId",
    "parentRunId",
    "parentStepRunId",
    "stepRunId",
    "nodeId",
    "nodeType",
    "childRunId",
    "agentId",
    "hostId",
    "sessionId",
    "artifactId",
    "artifactIds",
    "inputArtifactIds",
    "attempt",
    "iteration",
    "followUp",
    "durationMs",
    "willRetry",
    "resumed",
    "workflowStored",
    "executionInputsStored",
    "outcome",
    "status",
    "choice",
];

/// What one kind of event holds besides free text: ids, digests, fixed words and counters. They stay as
/// they are, like [`STRUCTURE`]. A short value would leave gaps in them that give it away: `waitingOn:
/// "hum[REDACTED]n-input"` says that it is "a". Where a schema asks for a fixed word or a number, the event
/// could not be recorded at all.
fn structure_of(payload: &OrreryEventPayload) -> &'static [&'static str] {
    match payload {
        OrreryEventPayload::RunCreated(_) => &[
            // What the caller selected, which the provenance shows too.
            "overrides",
            "collaboration",
            "dryRun",
            "evalTrial",
            "turnLimit",
        ],
        OrreryEventPayload::RunCancelled(_) | OrreryEventPayload::HumanAnswered(_) => &["commandId"],
        OrreryEventPayload::StepWaiting(_) => &["on"],
        OrreryEventPayload::AgentSessionOpened(_) => &["continuity", "ownMemory", "acpSessionId", "fork"],
        // A file checkpoint names Claude Code's own records (#1139): two UUIDs, and counters.
        OrreryEventPayload::AgentTurnStarted(_) => {
            &["promptHash", "forkPoint", "fileCheckpoint", "memory", "hookContext"]
        }
        // Restore records (#1139): enum tags, digests and counters stay structural; paths do not.
        OrreryEventPayload::AgentFileObserved(_) => &["phase", "digest", "toolCallId"],
        OrreryEventPayload::StepFilesRestoreStarted(_) => &["checkpoint"],
        OrreryEventPayload::StepFilesRestored(_) => &["checkpoint", "skippedLinks"],
        OrreryEventPayload::AgentSessionControlled(_) => &["control", "route", "guidance"],
        OrreryEventPayload::AgentPeerDelivered(_) => &["participantId", "mode", "messageIds", "redeliveries"],
        OrreryEventPayload::AgentPermission(_) => &["toolCallId", "decision", "rule"],
        OrreryEventPayload::AgentFsAuthorized(_) => {
            &["turnId", "operationId", "access", "linked", "io", "decision", "rule"]
        }
        OrreryEventPayload::AgentFsCompleted(_) => &["turnId", "operationId"],
        OrreryEventPayload::AgentTurnCompleted(_) => &["stopReason", "forkPoint"],
        // All of it: a hook's own words are in its journal.
        OrreryEventPayload::HookRan(_) => &[
            "hookRef",
            "hookId",
            "event",
            "deliveryId",
            "stepRunId",
            "handler",
            "outcome",
            "decision",
            "reasonCode",
            "attempts",
            "redelivery",
            "completion",
            "assurance",
            "exitCode",
            "durationMs",
        ],
        OrreryEventPayload::ArtifactRejected(_) => &["kind"],
        OrreryEventPayload::DecisionResolved(_) => &["source"],
        _ => &[],
    }
}

/// A branch is a key of the workflow or a loop's count, unless it has a work item: then an agent named it.
fn keep_branch(branch: &mut Projection<'_>) {
    if branch.original.get("workItemId").is_none() {
        branch.keep(&["branch"]);
    }
}

/// Of an artifact's record, its name, its path and its data are not structure.
const ARTIFACT_STRUCTURE: &[&str] = &[
    "id",
    "kind",
    "mediaType",
    "version",
    "size",
    "contentHash",
    "createdAt",
    "producedBy",
    "parents",
];

/// The public form of a payload that has a sealed original. `payload` names actors without their
/// credentials already; `chosen` says that an answer is one of the options asked for.
fn project(payload: &OrreryEventPayload, inputs: &ExecutionInputs, chosen: bool) -> Json {
    let redactor = Redactor::new(&inputs.secrets);
    let original = js::to_value(payload);
    let mut public = redactor.value(&original, false);
    let mut all = Projection {
        original: &original,
        public: &mut public,
    };
    all.keep(STRUCTURE);
    all.keep(structure_of(payload));
    for name in ["context", "raw", "item"] {
        all.redact_keys(name, &redactor);
    }
    if let Some(mut error) = all.at("error") {
        error.keep(&["code"]);
        error.redact_keys("details", &redactor);
    }
    match payload {
        OrreryEventPayload::HumanRequested(_) => {
            // Only the typed runtime identity is structural. Never restore arbitrary context
            // (including context.liveDecision).
            all.keep(&["kind", "liveDecision", "agent"]);
            for mut option in all.each("options") {
                option.keep(&["id", "destructive"]);
            }
        }
        OrreryEventPayload::HumanAnswered(_) if chosen => all.keep(&["answer"]),
        OrreryEventPayload::BranchSkipped(_) => {
            all.keep(&["reason"]);
            keep_branch(&mut all);
        }
        OrreryEventPayload::ChildSpawned(_) => keep_branch(&mut all),
        // The detail names the request or the child runs that are waited for. Other waits tell it in words.
        OrreryEventPayload::StepWaiting(wait) if matches!(wait.on.as_str(), "human-input" | "child-run") => {
            all.keep(&["detail"]);
        }
        // Side-effect evidence and decisions (#357) are schema-limited enum tags; the note stays
        // redacted.
        OrreryEventPayload::StepFailed(_) => all.keep(&["effect"]),
        OrreryEventPayload::StepEffectReviewed(_) => all.keep(&["decision"]),
        OrreryEventPayload::StepCompleted(_) => project_result(&mut all, &redactor),
        OrreryEventPayload::ArtifactRecorded(_) => {
            if let Some(mut artifact) = all.at("artifact") {
                artifact.keep(ARTIFACT_STRUCTURE);
                artifact.redact_keys("data", &redactor);
            }
        }
        OrreryEventPayload::AgentUpdate(_) => {
            if let Some(mut update) = all.at("update") {
                for body in ["args", "result"] {
                    if let Some(mut body) = update.at(body) {
                        body.keep(&["length"]);
                    }
                }
                update.keep(&["kind", "toolCallId", "status", "toolKind", "cost", "tokens"]);
                for mut entry in update.each("planEntries") {
                    entry.keep(&["status", "priority"]);
                }
                // Of stored media (#2536) only the agent's name for it, and of one left out the sentence, are text.
                for mut media in update.each("media") {
                    media.keep(&["id", "mediaType", "size", "contentHash"]);
                }
                for mut omitted in update.each("mediaOmitted") {
                    omitted.keep(&["reason"]);
                }
            }
        }
        OrreryEventPayload::AgentTurnStarted(_) => {
            // A rendered prompt can hold a sensitive value transformed (a YAML-formatted object,
            // function output) or cut by the preview bound, which literal scrubbing cannot see. The
            // digest still identifies the exact prompt; the encrypted original keeps the text.
            if !inputs.sensitive_names.is_empty() {
                all.set("promptPreview", REDACTED);
            }
        }
        OrreryEventPayload::StepFilesRestored(_) => {
            for mut file in all.each("files") {
                file.keep(&["status"]);
            }
            for mut call in all.each("notRestored") {
                call.keep(&["toolCallId"]);
            }
        }
        OrreryEventPayload::StepScheduled(_) => {
            if let Some(mut edge) = all.at("viaEdge") {
                edge.keep(&["from"]);
            }
        }
        OrreryEventPayload::VarsSet(_) => project_vars(&mut all, inputs),
        OrreryEventPayload::RunCreated(_) => project_creation(&mut all, inputs, &redactor),
        _ => {}
    }
    public
}

/// The result of a step: how it ended is structural, what it said is not.
fn project_result(step: &mut Projection<'_>, redactor: &Redactor) {
    if let Some(mut result) = step.at("result") {
        result.keep(&["outcome", "artifactIds", "choice"]);
        result.redact_keys("data", redactor);
    }
}

/// A sensitive var that is set to `undefined` is shown as hidden, and the sealed payload has no such var.
fn drop_undefined_vars(payload: &mut OrreryEventPayload) {
    if let OrreryEventPayload::VarsSet(set) = payload {
        set.vars
            .retain(|_, value| js::Exotic::of(value) != Some(js::Exotic::Undefined));
    }
}

/// `vars` of a payload, as the run's own variables are shown.
fn project_vars(holder: &mut Projection<'_>, inputs: &ExecutionInputs) {
    let vars = holder.original.get("vars").and_then(Json::as_object);
    let shown = public_input_vars(&ExecutionInputs {
        vars: vars
            .into_iter()
            .flatten()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect(),
        ..inputs.clone()
    });
    holder.set("vars", shown);
}

fn project_creation(all: &mut Projection<'_>, inputs: &ExecutionInputs, redactor: &Redactor) {
    if let Some(mut workspace) = all.at("workspace") {
        workspace.keep(&["hostId", "provider"]);
        if let Some(mut provisioning) = workspace.at("rootProvisioning") {
            provisioning.keep(&["runId", "baseCommit", "refObject"]);
        }
    }
    // A run can be handed this daemon's own id of its admission as a sensitive value. It stays hidden then.
    for id in ["requestAdmissionId", "directAdmissionId"] {
        if all.public.get(id).is_some_and(|shown| shown != REDACTED) {
            all.keep(&[id]);
        }
    }
    if let Some(mut coordinator) = all.at("coordinator") {
        coordinator.keep(&["workspaceId", "threadId", "attribution"]);
        // Which action a caller names is its own word, until this daemon has found it in its own thread.
        if coordinator
            .original
            .get("attribution")
            .is_some_and(|by| by == "verified")
        {
            coordinator.keep(&["actionId"]);
        }
    }
    if let Some(mut one_off) = all.at("oneOff") {
        one_off.keep(&["graphRevision"]);
    }
    // launchProvenance copies vars.itemWorkflow as the dispatch default. When that input is sensitive
    // its value is withheld; an explicit override is a selection and stays visible.
    if inputs.sensitive_names.iter().any(|name| name == "itemWorkflow")
        && let Some(mut provenance) = all.at("provenance")
        && let Some(mut item) = provenance.at("itemWorkflow")
        && item
            .original
            .get("source")
            .is_none_or(|source| source != "run.overrides.itemWorkflow")
    {
        item.set("value", REDACTED);
    }
    // A checkpoint attempt's seed (#357): its identities, routing results and artifact records are
    // structural, as in step.completed and artifact.recorded; data and vars are not.
    if let Some(mut checkpoint) = all.at("checkpoint") {
        checkpoint.keep(&["runId", "stepRunId"]);
        for mut step in checkpoint.each("steps") {
            step.keep(&[
                "stepRunId",
                "from",
                "nodeId",
                "nodeType",
                "attempt",
                "iteration",
                "completedAt",
            ]);
            project_result(&mut step, redactor);
            for mut child in step.each("children") {
                child.keep(&["runId", "workItemId", "resumed", "status", "outcome"]);
                keep_branch(&mut child);
            }
        }
        for mut artifact in checkpoint.each("artifacts") {
            artifact.keep(ARTIFACT_STRUCTURE);
            artifact.redact_keys("data", redactor);
        }
        project_vars(&mut checkpoint, inputs);
    }
    all.set("vars", public_input_vars(inputs));
    all.set("executionInputsStored", true);
    // A delegated run's stated origin (#883) is redacted like any value. One that a secret touched is
    // left off the public projection whole (it would no longer be canonical ids); the encrypted
    // original keeps it for replay.
    if all.original.get("origin") != all.public.get("origin")
        && let Json::Object(public) = &mut *all.public
    {
        public.shift_remove("origin");
    }
}

impl ProtectedEventStore {
    pub fn new(
        public_events: Rc<dyn EventStore>,
        execution: Rc<dyn ExecutionStore>,
        workflows: Option<Rc<dyn WorkflowVersionStore>>,
    ) -> Self {
        ProtectedEventStore(Rc::new(Protected {
            public_events,
            execution,
            workflows,
            public_only_runs: RefCell::default(),
            ends: RunMemo::default(),
        }))
    }
}

#[async_trait(?Send)]
impl EventStore for ProtectedEventStore {
    fn protects(&self) -> bool {
        true
    }

    fn observations(&self) -> Option<&dyn EventObservations> {
        Some(self)
    }

    fn event_sync(&self) -> Option<&dyn EventSync> {
        Some(self)
    }

    fn journal(&self) -> Option<&dyn EventJournal> {
        Some(self)
    }

    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        let own = self.0.clone();
        finish(async move { own.append(input).await }).await
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.0.require_readable(run_id).await?;
        self.0.public_events.read(run_id).await
    }

    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.0.require_readable(run_id).await?;
        self.0.public_events.read_types(run_id, types).await
    }

    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.0.require_readable(run_id).await?;
        self.0.public_events.read_range(run_id, range).await
    }

    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.0.public_events.last_seq(run_id).await
    }

    /// The public log's: a run's private records are written before the event that names them. Who asks
    /// may go on with what it read before, so the run is refused here as a read of it would be: its
    /// private records are looked at each time, and only the log is not read again.
    async fn revision(&self, run_id: &str) -> Result<Option<String>> {
        let own = &*self.0;
        let revision = own.public_events.revision(run_id).await?;
        if revision.is_some() {
            let creation = async |id: &str| Ok(own.ends(id).await?.created);
            own.require_safe_ancestry(run_id, None, creation).await?;
            own.require_integrity(run_id, Some(own.ends(run_id).await?)).await?;
        }
        Ok(revision)
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        self.0.public_events.list_runs().await
    }

    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.0.public_events.subscribe(listener, filter)
    }
}

#[async_trait(?Send)]
impl EventObservations for ProtectedEventStore {
    /// Authenticate existing sensitivity guards while keeping this snapshot entirely public.
    async fn read_observation(&self, run_id: &str, limits: ObservationLimits) -> Result<EventObservation> {
        self.0.read_observation(run_id, limits).await
    }
}

#[async_trait(?Send)]
impl EventSync for ProtectedEventStore {
    /// Private admission evidence only: public readers and subscribers keep the scrubbed event.
    async fn synchronize_event(&self, expected: &OrreryEvent) -> Result<OrreryEvent> {
        let public = self
            .0
            .public_events
            .event_sync()
            .ok_or_else(|| not_supported("this event store has no exact event synchronization"))?;
        let snapshot = OrreryEvent::parse(&js::to_value(expected))?;
        let before = self.0.authenticate_event(&snapshot).await?;
        if public.synchronize_event(&snapshot).await? != snapshot {
            return Err(unavailable());
        }
        let after = self.0.authenticate_event(&snapshot).await?;
        if before != after {
            return Err(unavailable());
        }
        Ok(after)
    }
}

#[async_trait(?Send)]
impl EventJournal for ProtectedEventStore {
    /// Inspection confirms durability without allocating another private payload or public marker.
    async fn synchronize_journal(&self, run_id: &str, correlation: &EventJournalCorrelation) -> Result<()> {
        let public = self
            .0
            .public_events
            .journal()
            .ok_or_else(|| not_supported("this event store has no journal synchronization"))?;
        let expected = EventJournalCorrelation::parse(&js::to_value(correlation))?;
        let before = self.0.authenticate_marker(run_id, &expected).await?;
        public.synchronize_journal(run_id, &expected).await?;
        // Fail closed if either the immutable marker or current key/material changed while syncing.
        // This is not authority to recover a missing marker from private records.
        if before != self.0.authenticate_marker(run_id, &expected).await? {
            return Err(unavailable());
        }
        Ok(())
    }

    /// Only journal adapters under the run fence may publish an authoritative acceptance marker.
    async fn append_durable_unique(&self, input: OrreryEventInput, options: DurableEventAppend) -> Result<OrreryEvent> {
        let own = self.0.clone();
        finish(own.append_durable_unique(input, options)).await
    }
}

/// Only the interpreter calls this. Public readers and subscriptions always use the public log.
pub async fn execution_events(events: Vec<OrreryEvent>, execution: &dyn ExecutionStore) -> Result<Vec<OrreryEvent>> {
    let reference = |event: &OrreryEvent| {
        Some(ExecutionPayloadReference {
            run_id: event.run_id.clone(),
            r#ref: payload_ref(event)?.to_owned(),
            r#type: event.event_type().as_str().to_owned(),
        })
    };
    let references: Vec<_> = events.iter().filter_map(reference).collect();
    let expected = references.len();
    let payloads = execution.get_payloads(references).await?;
    if payloads.len() != expected {
        return Err(unavailable());
    }
    let mut payloads = payloads.into_iter();
    let restore = |event: OrreryEvent| {
        if payload_ref(&event).is_none() {
            return Ok(event);
        }
        let mut restored = js::to_value(&event);
        restored["payload"] = payloads.next().ok_or_else(unavailable)?;
        OrreryEvent::parse(&restored).map_err(|_| unavailable())
    };
    events.into_iter().map(restore).collect()
}
