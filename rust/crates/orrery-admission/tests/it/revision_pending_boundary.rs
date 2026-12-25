//! From packages/engine/test/revision-pending-boundary.test.ts: restart discovery remains a protected,
//! allowlisted view of the current pinned revision.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::generated::revision_runtime::ENVELOPE_SCHEMA;
use orrery_admission::revision::input::{
    BoundaryStatus, RevisionAccess, RevisionAccessSource, RevisionBoundary, RevisionCommit, RevisionGrants,
    RevisionHandoffState, RevisionInputService, RevisionJournal, RevisionRecord, RevisionServiceOptions,
    RevisionTransaction, RevisionWork, Stale,
};
use orrery_admission::revision::journal::{RevisionJournalEntry, RevisionLog, RunRevisionJournal};
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Promise, Resolver, Result, Work, json};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaims, RetryContext, RetryOperation, RetryOptions, RetryResult,
};
use orrery_model::revision_input::{
    PendingRevisionTarget, ReplacePendingRevisionCommand, RevisionPayload, RevisionReceipt, RevisionState,
};
use orrery_model::{MutationActor, RevisionCapability, RevisionCapabilityPayload};
use orrery_protocol::PENDING_REVISION_VIEW_SCHEMA;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

fn stale() -> Stale {
    Rc::new(|| OrreryError::new(ErrorCode::RevisionStale, "Revision target changed"))
}

fn text_capability() -> Json {
    json!({
        "actionId": "changes",
        "destinationNodeId": "build",
        "composition": "replace-revision-slot",
        "payload": { "kind": "text", "maxBytes": 128 },
    })
}

fn boundary_target(expected_revision: &str) -> Json {
    json!({
        "runId": "run",
        "stepRunId": "gate",
        "requestId": "ask",
        "destinationId": "dest",
        "expectedRevision": expected_revision,
    })
}

#[derive(Default)]
struct Log {
    entries: RefCell<Vec<RevisionJournalEntry>>,
    /// Reads the entries from the JSON they are kept as, once this has changed it.
    kept: Cell<Option<fn(&mut Json)>>,
}

#[async_trait(?Send)]
impl RevisionLog for Log {
    async fn with_run(&self, _: &str, work: Work<'_>) -> Result<()> {
        work().await
    }

    async fn read(&self, _: &str) -> Result<Vec<RevisionJournalEntry>> {
        let entries = self.entries.borrow();
        let Some(change) = self.kept.get() else {
            return Ok(entries.clone());
        };
        let read = |entry| {
            let mut entry = to_value(entry);
            change(&mut entry);
            decode(entry)
        };
        entries.iter().map(read).collect()
    }

    async fn append(&self, _: &str, entry: RevisionJournalEntry) -> Result<()> {
        self.entries.borrow_mut().push(entry);
        Ok(())
    }

    async fn status(&self, _: &str, boundary: &RevisionBoundary) -> Result<BoundaryStatus> {
        Ok(boundary.status)
    }
}

/// How the daemon's own log reads an entry back.
fn decode(entry: Json) -> Result<RevisionJournalEntry> {
    let envelope = ENVELOPE_SCHEMA.safe_parse(&json!({ "version": 1, "entry": entry }));
    let mut envelope = envelope.map_err(|_| orrery_store::unavailable())?;
    from_value(envelope["entry"].take()).map_err(OrreryError::foreign)
}

/// A caller whose grants a test changes.
struct Person {
    may_read: Cell<bool>,
    content: Cell<bool>,
    mutate: Cell<bool>,
    reads: Cell<usize>,
    /// The check, counted from one, that finds the read grant gone.
    denied_at: Cell<Option<usize>>,
}

impl Person {
    fn new() -> Rc<Self> {
        Rc::new(Person {
            may_read: Cell::new(true),
            content: Cell::new(true),
            mutate: Cell::new(true),
            reads: Cell::new(0),
            denied_at: Cell::new(None),
        })
    }

    fn edits(&self, granted: bool) {
        self.content.set(granted);
        self.mutate.set(granted);
    }

    fn check_mutation(&self, run_id: &str) -> Result<()> {
        if self.mutate.get() && run_id == "run" {
            return Ok(());
        }
        Err(OrreryError::new(ErrorCode::RunNotFound, "Mutation denied"))
    }
}

#[async_trait(?Send)]
impl RevisionAccess for Person {
    fn principal_id(&self) -> &str {
        "human"
    }

    fn workspace_id(&self) -> &str {
        "workspace"
    }

    async fn actor(&self) -> Result<MutationActor> {
        Ok(human(None))
    }

    async fn read(&self, run_id: &str) -> Result<RevisionGrants> {
        self.reads.set(self.reads.get() + 1);
        if self.denied_at.get() == Some(self.reads.get()) {
            self.may_read.set(false);
        }
        if !self.may_read.get() || run_id != "run" {
            return Err(OrreryError::new(ErrorCode::RunNotFound, "Read denied"));
        }
        Ok(RevisionGrants {
            content: self.content.get(),
            mutate: self.mutate.get(),
        })
    }

    async fn mutate(&self, run_id: &str) -> Result<()> {
        self.check_mutation(run_id)
    }
}

#[async_trait(?Send)]
impl RetryAuthority for Person {
    fn principal_id(&self) -> &str {
        "human"
    }

    fn workspace_id(&self) -> &str {
        "workspace"
    }

    async fn authorize(&self, command: &Json) -> Result<()> {
        self.check_mutation(command["target"]["runId"].as_str().unwrap())
    }
}

fn human(credential_id: Option<&str>) -> MutationActor {
    MutationActor {
        principal_id: "human".into(),
        credential_id: credential_id.map(Into::into),
        via: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Read {
    Record,
    Boundary,
}

type BoundaryHook = Box<dyn Fn(RevisionBoundary) -> Option<RevisionBoundary>>;

/// What a test does around the reads of a transaction.
#[derive(Default)]
struct Hooks {
    /// Tells that the read came back, and holds its answer until the promise settles.
    hold: RefCell<Option<(Read, Resolver<()>, Promise<()>)>>,
    /// Gives the content and mutation grants after a boundary is read.
    grant: RefCell<Option<Rc<Person>>>,
    boundary: RefCell<Option<BoundaryHook>>,
}

impl Hooks {
    async fn after(&self, read: Read) {
        let held = self.hold.borrow_mut().take_if(|(at, ..)| *at == read);
        if let Some((_, reading, resume)) = held {
            reading.resolve(());
            resume.await;
        }
        if read == Read::Boundary
            && let Some(person) = &*self.grant.borrow()
        {
            person.edits(true);
        }
    }
}

struct HookedTransaction {
    tx: Rc<dyn RevisionTransaction>,
    hooks: Rc<Hooks>,
}

#[async_trait(?Send)]
impl RevisionTransaction for HookedTransaction {
    async fn boundary(&self, destination_id: &str) -> Result<Option<RevisionBoundary>> {
        let boundary = self.tx.boundary(destination_id).await?;
        self.hooks.after(Read::Boundary).await;
        Ok(match (boundary, &*self.hooks.boundary.borrow()) {
            (Some(boundary), Some(change)) => change(boundary),
            (boundary, _) => boundary,
        })
    }

    async fn record(&self, revision_id: &str) -> Result<Option<RevisionRecord>> {
        let record = self.tx.record(revision_id).await?;
        self.hooks.after(Read::Record).await;
        Ok(record)
    }

    async fn committed(&self, operation_id: &str) -> Result<Option<RevisionReceipt>> {
        self.tx.committed(operation_id).await
    }

    async fn commit(&self, change: RevisionCommit) -> Result<()> {
        self.tx.commit(change).await
    }

    async fn transition(&self, record: RevisionRecord, expected_revision: &str) -> Result<()> {
        self.tx.transition(record, expected_revision).await
    }
}

struct HookedJournal {
    durable: RunRevisionJournal,
    hooks: Rc<Hooks>,
}

#[async_trait(?Send)]
impl RevisionJournal for HookedJournal {
    async fn with_run(&self, run_id: &str, work: RevisionWork<'_>) -> Result<()> {
        let hooks = self.hooks.clone();
        let hooked: RevisionWork<'_> = Box::new(move |tx| work(Rc::new(HookedTransaction { tx, hooks })));
        self.durable.with_run(run_id, hooked).await
    }
}

/// Claims without a store: every command is a new operation.
#[derive(Default)]
struct Claims {
    operations: Cell<usize>,
}

struct Operation {
    id: String,
    command: Json,
    authority: Rc<dyn RetryAuthority>,
    binding: RefCell<Option<JsonObject>>,
}

#[async_trait(?Send)]
impl RetryContext for Operation {
    fn operation_id(&self) -> &str {
        &self.id
    }

    async fn read_binding(&self) -> Result<Option<JsonObject>> {
        Ok(self.binding.borrow().clone())
    }

    async fn bind(&self, binding: JsonObject) -> Result<()> {
        self.binding.replace(Some(binding));
        Ok(())
    }

    async fn reauthorize(&self) -> Result<()> {
        self.authority.authorize(&self.command).await
    }
}

#[async_trait(?Send)]
impl RetryClaims for Claims {
    async fn execute(
        &self,
        operation: Rc<dyn RetryOperation>,
        command: Json,
        _: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<Json>> {
        authority.authorize(&command).await?;
        self.operations.set(self.operations.get() + 1);
        let operation_id = format!("replacement-operation-{}", self.operations.get());
        let context = Operation {
            id: operation_id.clone(),
            command: command.clone(),
            authority,
            binding: RefCell::default(),
        };
        Ok(RetryResult::Resolved {
            result: operation.prepare(command, Rc::new(context)).await?,
            operation_id,
            replayed: false,
        })
    }
}

struct Fixture {
    log: Rc<Log>,
    person: Rc<Person>,
    hooks: Rc<Hooks>,
    claims: Rc<Claims>,
}

fn fixture_of(capability: &Json) -> Fixture {
    let payload = if capability["payload"]["kind"] == "text" {
        json!({ "kind": "text", "text": "Correct the retry boundary" })
    } else {
        json!({ "kind": "values", "values": { "count": 2 } })
    };
    let entries = json!([
        {
            "kind": "boundary",
            "boundary": {
                "target": boundary_target("v0"),
                "capability": capability,
                "destinationDescription": "Build agent",
                "attemptId": "attempt",
                "generationId": "private-generation",
                "workflowRevision": "private-workflow-revision",
                "status": "waiting",
            },
        },
        {
            "kind": "commit",
            "change": {
                "operationId": "private-original-operation",
                "record": {
                    "receipt": {
                        "revisionId": "revision",
                        "target": boundary_target("v0"),
                        "state": "pending",
                        "attemptId": "attempt",
                        "currentRevisionId": "revision",
                        "expectedRevision": "v1",
                    },
                    "capability": capability,
                    "payload": payload,
                    "provenance": {
                        "actor": human(Some("private-credential")),
                        "workspaceId": "workspace",
                        "operationId": "private-original-operation",
                        "source": "human-revision",
                        "recordedAt": "2026-10-02T00:00:00Z",
                    },
                    "delivery": "unclaimed",
                    "prompt": "private-prompt",
                },
                "decision": {
                    "requestId": "ask",
                    "stepRunId": "gate",
                    "answer": "changes",
                    "actor": human(None),
                },
            },
        },
    ]);
    let log = Log::default();
    log.entries.replace(from_value(entries).unwrap());
    Fixture {
        log: Rc::new(log),
        person: Person::new(),
        hooks: Rc::default(),
        claims: Rc::default(),
    }
}

fn fixture() -> Fixture {
    fixture_of(&text_capability())
}

fn pending_target() -> PendingRevisionTarget {
    PendingRevisionTarget {
        run_id: "run".into(),
        revision_id: "revision".into(),
        destination_id: "dest".into(),
        attempt_id: "attempt".into(),
    }
}

fn replacement(view: &Json, text: &str) -> ReplacePendingRevisionCommand {
    ReplacePendingRevisionCommand {
        target: from_value(view["target"].clone()).unwrap(),
        expected_revision: view["expectedRevision"].as_str().unwrap().into(),
        payload: RevisionPayload::Text { text: text.into() },
    }
}

impl Fixture {
    /// As after a restart: nothing but the log goes from one service to the next.
    fn service(&self) -> RevisionInputService {
        let journal = HookedJournal {
            durable: RunRevisionJournal::new(self.log.clone(), stale()),
            hooks: self.hooks.clone(),
        };
        let options = RevisionServiceOptions {
            journal: Rc::new(journal),
            read_journal: None,
            assert_retry_fence: None,
            stale: stale(),
            now: None,
        };
        let access = RevisionAccessSource::Fixed(self.person.clone());
        RevisionInputService::new(options, self.claims.clone(), access)
    }

    /// The view as a client gets it.
    async fn read(&self, target: &PendingRevisionTarget) -> Result<Json> {
        self.service().read_pending(target).await.map(|view| to_value(&view))
    }

    async fn view(&self) -> Json {
        self.read(&pending_target()).await.unwrap()
    }

    async fn replace(&self, view: &Json, text: &str) -> Result<RetryResult<RevisionReceipt>> {
        let command = replacement(view, text);
        self.service()
            .replace_pending(&command, RetryOptions::default(), self.person.clone())
            .await
    }

    fn change_record(&self, change: impl FnOnce(&mut RevisionRecord)) {
        match &mut self.log.entries.borrow_mut()[1] {
            RevisionJournalEntry::Commit { change: commit } => change(&mut commit.record),
            other => panic!("not the commit: {other:?}"),
        }
    }

    fn change_boundary(&self, change: impl Fn(&mut RevisionBoundary) + 'static) {
        self.hooks.boundary.replace(Some(Box::new(move |mut boundary| {
            change(&mut boundary);
            Some(boundary)
        })));
    }
}

fn code<T: std::fmt::Debug>(answer: Result<T>) -> ErrorCode {
    answer.unwrap_err().code().clone()
}

#[track_caller]
fn assert_lacks(view: &Json, fields: &[&str]) {
    for field in fields {
        assert_eq!(view.get(*field), None, "{field}");
    }
}

#[test]
fn rediscovers_only_the_current_declared_editor_capability_after_a_service_restart() {
    local(async {
        let f = fixture();
        let before = f.view().await;
        let after = f.view().await;
        assert_eq!(after, before);
        let expected = json!({
            "target": pending_target(),
            "expectedRevision": "v1",
            "state": "pending",
            "payload": { "kind": "text", "text": "Correct the retry boundary" },
            "boundary": {
                "target": boundary_target("v1"),
                "capability": text_capability(),
                "destinationDescription": "Build agent",
            },
            "replacementAllowed": true,
        });
        assert_eq!(after, expected);
        assert_eq!(PENDING_REVISION_VIEW_SCHEMA.safe_parse(&after).unwrap(), after);
        assert!(!stringify(&after).contains("private-"));
    });
}

#[test]
fn leaves_the_viewer_response_payload_free_and_boundary_free() {
    local(async {
        let f = fixture();
        f.person.edits(false);
        let expected = json!({
            "target": pending_target(),
            "expectedRevision": "v1",
            "state": "pending",
            "replacementAllowed": false,
        });
        assert_eq!(f.view().await, expected);
    });
}

#[test]
fn rejects_denied_read_access_at_each_authorization_check() {
    // The fourth is made after the journal has settled.
    for check in 1..=4 {
        local(async {
            let f = fixture();
            f.person.denied_at.set(Some(check));
            assert_eq!(
                code(f.read(&pending_target()).await),
                ErrorCode::RunNotFound,
                "check {check}"
            );
        });
    }
}

#[test]
fn rechecks_content_grants_when_revoked_during_a_read() {
    for read in [Read::Record, Read::Boundary] {
        local(async {
            let f = fixture();
            let (reading, came_back) = Promise::with_resolver();
            let (resume, go_on) = Promise::with_resolver();
            f.hooks.hold.replace(Some((read, came_back, resume)));
            let revoke = async {
                reading.await;
                f.person.edits(false);
                go_on.resolve(());
            };
            let (view, ()) = futures_util::join!(f.view(), revoke);
            assert_lacks(&view, &["payload", "boundary"]);
            assert_eq!(view["replacementAllowed"], json!(false), "{read:?}");
        });
    }
}

#[test]
fn does_not_upgrade_a_viewer_read_to_content_access_midway_through_the_journal_read() {
    local(async {
        let f = fixture();
        f.person.edits(false);
        f.hooks.grant.replace(Some(f.person.clone()));
        let view = f.view().await;
        assert!(f.person.content.get());
        assert_lacks(&view, &["payload", "boundary"]);
        assert_eq!(view["replacementAllowed"], json!(false));
    });
}

#[test]
fn does_not_resolve_an_inexact_pending_target() {
    let other = |change: fn(&mut PendingRevisionTarget) -> &mut String| {
        let mut target = pending_target();
        *change(&mut target) = "other".into();
        target
    };
    for (target, refused) in [
        (other(|target| &mut target.run_id), ErrorCode::RunNotFound),
        (other(|target| &mut target.destination_id), ErrorCode::RevisionStale),
        (other(|target| &mut target.attempt_id), ErrorCode::RevisionStale),
        (other(|target| &mut target.revision_id), ErrorCode::RevisionStale),
    ] {
        local(async {
            assert_eq!(code(fixture().read(&target).await), refused, "{target:?}");
        });
    }
}

#[test]
fn omits_editor_metadata_when_the_current_boundary_is_missing_or_not_the_recorded_one() {
    let changes: [(&str, fn(&mut RevisionBoundary)); 10] = [
        ("runId", |boundary| boundary.target.run_id = "other".into()),
        ("destinationId", |boundary| {
            boundary.target.destination_id = "other".into();
        }),
        ("stepRunId", |boundary| boundary.target.step_run_id = "other".into()),
        ("requestId", |boundary| boundary.target.request_id = "other".into()),
        ("expectedRevision", |boundary| {
            boundary.target.expected_revision = "other".into();
        }),
        ("attemptId", |boundary| boundary.attempt_id = "other".into()),
        ("currentRevisionId", |boundary| {
            boundary.current_revision_id = Some("other".into());
        }),
        ("capability", |boundary| set_max_bytes(&mut boundary.capability, 127)),
        ("moved", |boundary| boundary.status = BoundaryStatus::Moved),
        ("cancelled", |boundary| boundary.status = BoundaryStatus::Cancelled),
    ];
    let missing = ("missing", None);
    let changes = changes.map(|(mismatch, change)| (mismatch, Some(change)));
    for (mismatch, change) in changes.into_iter().chain([missing]) {
        local(async {
            let f = fixture();
            match change {
                Some(change) => f.change_boundary(change),
                None => drop(f.hooks.boundary.replace(Some(Box::new(|_| None)))),
            }
            let view = f.view().await;
            assert_lacks(&view, &["boundary"]);
            assert_eq!(view["replacementAllowed"], json!(false), "{mismatch}");
            let reason = if mismatch == "cancelled" {
                "cancelled"
            } else {
                "target-changed"
            };
            assert_eq!(view["unavailableReason"], json!(reason), "{mismatch}");
        });
    }
}

fn set_max_bytes(capability: &mut RevisionCapability, max_bytes: i64) {
    match &mut capability.payload {
        RevisionCapabilityPayload::Text(text) => text.max_bytes = max_bytes,
        RevisionCapabilityPayload::Values(values) => values.max_bytes = max_bytes,
    }
}

#[test]
fn does_not_expose_a_current_editor_for_a_record_that_is_no_longer_pending() {
    for state in [
        RevisionState::Delivered,
        RevisionState::Rejected,
        RevisionState::Superseded,
    ] {
        local(async {
            let f = fixture();
            f.change_record(|record| record.receipt.state = state);
            let view = f.view().await;
            assert_lacks(&view, &["boundary"]);
            assert_eq!(view["replacementAllowed"], json!(false), "{state:?}");
        });
    }
}

#[test]
fn omits_editor_metadata_after_the_delivery_was_begun() {
    for delivery in [
        RevisionHandoffState::Claimed,
        RevisionHandoffState::Confirmed,
        RevisionHandoffState::Uncertain,
    ] {
        local(async {
            let f = fixture();
            f.change_record(|record| record.delivery = delivery);
            let view = f.view().await;
            assert_lacks(&view, &["boundary"]);
            assert_eq!(view["replacementAllowed"], json!(false), "{delivery:?}");
            assert_eq!(view["unavailableReason"], json!("delivery-uncertain"), "{delivery:?}");
        });
    }
}

#[test]
fn projects_declared_values_constraints_without_sensitive_defaults_or_enum_values() {
    local(async {
        let mut capability = text_capability();
        capability["payload"] = json!({
            "kind": "values",
            "maxBytes": 256,
            "inputSchema": {
                "unknown": "reject",
                "fields": {
                    "count": { "type": "integer", "required": true, "minimum": 1, "maximum": 4 },
                    "secret": {
                        "type": "string",
                        "sensitive": true,
                        "default": "private-default",
                        "enum": ["private-default"],
                    },
                    "nested": {
                        "type": "object",
                        "sensitive": true,
                        "properties": { "secret": { "type": "string", "enum": ["private-nested-enum"] } },
                    },
                },
            },
        });
        let view = fixture_of(&capability).view().await;
        let expected = json!({
            "kind": "values",
            "maxBytes": 256,
            "inputSchema": {
                "unknown": "reject",
                "fields": {
                    "count": { "type": "integer", "required": true, "minimum": 1, "maximum": 4 },
                    "secret": { "type": "string", "sensitive": true },
                    "nested": {
                        "type": "object",
                        "sensitive": true,
                        "properties": { "secret": { "type": "string" } },
                    },
                },
            },
        });
        assert_eq!(view["boundary"]["capability"]["payload"], expected);
        assert!(!stringify(&view).contains("private-"));
        assert!(PENDING_REVISION_VIEW_SCHEMA.accepts(&view));
    });
}

/// The type of a capability has no place for extras, so it is the reading of the journal that refuses
/// them, in the daemon in both languages.
#[test]
fn refuses_a_declaration_with_arbitrary_private_schema_extras_instead_of_inventing_an_editor() {
    local(async {
        let f = fixture();
        f.log.kept.set(Some(|_| {}));
        assert_eq!(f.view().await["replacementAllowed"], json!(true));
        f.log.kept.set(Some(|entry| {
            let declared = match entry["kind"].as_str() {
                Some("boundary") => &mut entry["boundary"],
                _ => &mut entry["change"]["record"],
            };
            declared["capability"]["config"] = json!("private-config");
        }));
        let refused = f.read(&pending_target()).await.unwrap_err();
        assert_eq!(refused.message(), orrery_store::unavailable().message());
        assert!(!format!("{refused:?}").contains("private-"));
    });
}

/// The view checks a recorded capability against its schema by itself, whatever log it comes from.
#[test]
fn omits_the_editor_of_a_recorded_capability_that_its_schema_refuses() {
    let changes: [(&str, bool, fn(&mut RevisionCapability)); 7] = [
        ("the largest payload", true, |capability| {
            set_max_bytes(capability, 65536);
        }),
        ("the smallest payload", true, |capability| set_max_bytes(capability, 1)),
        ("too large a payload", false, |capability| {
            set_max_bytes(capability, 65537);
        }),
        ("no payload", false, |capability| set_max_bytes(capability, 0)),
        ("no action", false, |capability| capability.action_id.clear()),
        ("no destination", false, |capability| {
            capability.destination_node_id.clear();
        }),
        ("a default that its declaration refuses", false, |capability| {
            capability.payload = from_value(json!({
                "kind": "values",
                "maxBytes": 128,
                "inputSchema": { "fields": { "count": { "type": "integer", "default": "many" } } },
            }))
            .unwrap();
        }),
    ];
    for (name, accepted, change) in changes {
        local(async {
            let f = fixture();
            f.change_record(|record| change(&mut record.capability));
            f.change_boundary(move |boundary| change(&mut boundary.capability));
            let view = f.view().await;
            assert_eq!(view.get("boundary").is_some(), accepted, "{name}");
            assert_eq!(view["replacementAllowed"], json!(accepted), "{name}");
            let reason = (!accepted).then(|| json!("target-changed"));
            assert_eq!(view.get("unavailableReason"), reason.as_ref(), "{name}");
        });
    }
}

#[test]
fn rejects_additional_wire_fields_at_every_boundary_level() {
    local(async {
        let view = fixture().view().await;
        let with = |path: &str, field: &str, value: Json| {
            let mut changed = view.clone();
            changed.pointer_mut(path).unwrap()[field] = value;
            changed
        };
        let secret_field = json!({
            "kind": "values",
            "maxBytes": 128,
            "inputSchema": { "fields": { "count": { "type": "integer", "secret": "private-secret" } } },
        });
        for candidate in [
            with("", "provenance", json!({ "workspaceId": "workspace" })),
            with("/boundary", "generationId", json!("private-generation")),
            with("/boundary/target", "attemptId", json!("private-attempt")),
            with("/boundary/capability", "secret", json!("private-secret")),
            with("/boundary/capability/payload", "config", json!({})),
            with("/boundary/capability", "payload", secret_field),
        ] {
            assert!(!PENDING_REVISION_VIEW_SCHEMA.accepts(&candidate), "{candidate}");
        }
        let mut legacy = view;
        assert!(legacy.as_object_mut().unwrap().remove("boundary").is_some());
        assert!(PENDING_REVISION_VIEW_SCHEMA.accepts(&legacy));
    });
}

#[test]
fn uses_the_freshly_read_cas_version_for_replacement_and_hides_the_superseded_editor() {
    local(async {
        let f = fixture();
        let view = f.view().await;
        let result = f.replace(&view, "Updated correction").await.unwrap();
        let receipt = result.result().expect("a replacement receipt");
        let superseded = f.view().await;
        assert_eq!(superseded["state"], json!("superseded"));
        assert_eq!(superseded["replacementAllowed"], json!(false));
        assert_eq!(superseded["unavailableReason"], json!("target-changed"));
        assert_lacks(&superseded, &["boundary"]);
        let current = PendingRevisionTarget {
            revision_id: receipt.revision_id.clone(),
            ..pending_target()
        };
        let current = f.read(&current).await.unwrap();
        assert_eq!(current["replacementAllowed"], json!(true));
        assert_eq!(
            current["boundary"]["target"]["expectedRevision"],
            json!(receipt.expected_revision)
        );
        assert_eq!(
            code(f.replace(&view, "Stale correction").await),
            ErrorCode::RevisionStale
        );
    });
}

#[test]
fn rechecks_the_server_boundary_and_grants_when_a_replacement_follows_discovery() {
    let changes: [(&str, fn(&Fixture), ErrorCode); 5] = [
        ("revoked", |f| f.person.edits(false), ErrorCode::RunNotFound),
        (
            "moved",
            |f| f.change_boundary(|boundary| boundary.status = BoundaryStatus::Moved),
            ErrorCode::RevisionStale,
        ),
        (
            "attempt",
            |f| f.change_boundary(|boundary| boundary.attempt_id = "another-attempt".into()),
            ErrorCode::RevisionStale,
        ),
        (
            "delivered",
            |f| f.change_record(|record| record.delivery = RevisionHandoffState::Claimed),
            ErrorCode::RevisionStale,
        ),
        ("oversized", |_| {}, ErrorCode::WorkflowInputInvalid),
    ];
    for (name, change, refused) in changes {
        local(async {
            let f = fixture();
            let view = f.view().await;
            let before = f.log.entries.borrow().len();
            change(&f);
            let text = match name {
                "oversized" => "x".repeat(129),
                _ => "Updated correction".to_owned(),
            };
            assert_eq!(code(f.replace(&view, &text).await), refused, "{name}");
            assert_eq!(f.log.entries.borrow().len(), before, "{name}");
        });
    }
}
