//! In-memory `TriggersReadSource` and `IntakeReadSource` for the trigger methods (#1852), and daemons
//! that answer from them: packages/daemon/test/triggers-fixture.ts. Every record is parsed with its
//! core schema. A reader is only ever given copies, so nothing it does can change one. Synthetic ids
//! only.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::credentials::{IssueOptions, Issued};
use orrery_auth::principal::{Permission, PresetName, unrestricted};
use orrery_auth::{DaemonAuthOptions, SubscriptionSource};
use orrery_base::{Json, Listeners, Result, Subscription, json};
use orrery_model::{
    FeedbackBatch, FeedbackBinding, FeedbackDispatchIntent, FeedbackEffectIntent, FeedbackEffectOutcome, FeedbackEvent,
    FeedbackLane, FeedbackLaneKey, FeedbackReasonCode,
};
use orrery_protocol::generated::triggers::TriggerEventCountsView;
use orrery_schema::{Parse, Schema};
use orrery_server::methods::TriggerSources;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_triggers::intake_model::{IntakeBinding, IntakePayload, IntakeReadSource, IntakeSnapshot};
use orrery_triggers::triggers_model::{
    RunTriggerView, TriggerChange, TriggerChangeListener, TriggerEffectRecord, TriggerSourceHealth, TriggerSourceState,
    TriggersReadSource,
};
use tokio::sync::Notify;

use crate::support::{Feed, TokenAuth, request, rpc_as, sources};

pub const AT: &str = "2026-12-10T12:00:00.000Z";
pub const WORKSPACE: &str = "ws_triggers";
/// Words that must never reach a reader: a secret id, a command and reviewer prose.
pub const NEVER_SHOWN: [&str; 4] = [
    "feedback-source-token",
    "feedback-publish-token",
    "pnpm-verify-cmd",
    "please rename",
];

pub fn sha(c: &str) -> String {
    c.repeat(40)
}

pub fn digest(c: &str) -> String {
    format!("sha256:{}", c.repeat(64))
}

/// `value` as its schema reads it, with these fields in place of its own; `null` leaves one out.
fn parsed<T: Parse>(mut value: Json, overrides: Json) -> T {
    let fields = value.as_object_mut().unwrap();
    let Json::Object(overrides) = overrides else {
        panic!("overrides are an object")
    };
    for (name, replacement) in overrides {
        if replacement.is_null() {
            fields.remove(&name);
        } else {
            fields.insert(name, replacement);
        }
    }
    T::parse(&value).unwrap_or_else(|error| panic!("{error:?}"))
}

pub fn binding(overrides: Json) -> FeedbackBinding {
    let binding = json!({
        "v": 1,
        "bindingId": "fb_widgets",
        "revision": 3,
        "provider": "github",
        "repositoryId": 7001,
        "repositoryName": "acme/widgets",
        "workspaceId": WORKSPACE,
        "state": "enabled",
        "reviewers": [{ "id": 5001, "login": "reviewer-one" }],
        "tokenAccountId": 5999,
        "sourceSecret": "feedback-source-token",
        "publishSecret": "feedback-publish-token",
        "workflowId": "address-feedback",
        "agentId": "codex",
        "verify": [["pnpm-verify-cmd", "test"]],
        "profileDigest": digest("d"),
        "baseline": { "maxPrNumber": 40, "completedAt": AT },
    });
    parsed(binding, overrides)
}

pub fn lane(pr_number: i64, overrides: Json) -> FeedbackLane {
    let lane = json!({
        "v": 1,
        "key": { "workspaceId": WORKSPACE, "repositoryId": 7001, "prNumber": pr_number },
        "generation": 1,
        "fence": 1,
        "state": "idle",
        "lastSequence": 0,
        "pending": [],
        "rounds": 0,
        "quota": { "day": "2026-12-10", "batches": 0 },
        "updatedAt": AT,
    });
    parsed(lane, overrides)
}

pub fn batch(pr_number: i64, sequence: i64, c: &str) -> FeedbackBatch {
    let batch = json!({
        "v": 1,
        "batchId": digest(c),
        "lane": { "workspaceId": WORKSPACE, "repositoryId": 7001, "prNumber": pr_number },
        "sequence": sequence,
        "headSha": sha("a"),
        "bindingId": "fb_widgets",
        "bindingRevision": 3,
        "profileDigest": digest("d"),
        "ruleVersion": 1,
        "events": [{
            "eventId": format!("fev_{c}"),
            "kind": "review",
            "nativeId": 900_000 + sequence,
            "contentDigest": digest("e"),
        }],
        "sealedAt": AT,
    });
    parsed(batch, json!({}))
}

/// The batch's dispatch intent; `receipt` is `null` until it is admitted.
pub fn dispatch(batch: &FeedbackBatch, receipt: Json) -> FeedbackDispatchIntent {
    let intent = json!({
        "v": 1,
        "batchId": batch.batch_id,
        "lane": batch.lane,
        "idempotencyKey": format!("feedback:{}", batch.batch_id),
        "principalId": "feedback-trigger:fb_widgets",
        "command": {
            "workflowId": "address-feedback",
            "expectedWorkflowRevision": "rev-1",
            "gitRef": "refs/heads/feature/x",
            "expectedGitRefObject": batch.head_sha,
            "vars": {
                "batchId": batch.batch_id,
                "repositoryId": batch.lane.repository_id,
                "prNumber": batch.lane.pr_number,
            },
        },
        "createdAt": AT,
    });
    parsed(intent, json!({ "receipt": receipt }))
}

fn effect(batch: &FeedbackBatch, run_id: &str, effect_id: String, fields: Json) -> FeedbackEffectIntent {
    let intent = json!({
        "v": 1,
        "effectId": effect_id,
        "batchId": batch.batch_id,
        "runId": run_id,
        "lane": batch.lane,
        "createdAt": AT,
    });
    parsed(intent, fields)
}

pub fn push_effect(batch: &FeedbackBatch, run_id: &str) -> FeedbackEffectIntent {
    let push = json!({
        "kind": "push",
        "ref": "refs/heads/feature/x",
        "expectedHead": batch.head_sha,
        "candidate": sha("f"),
    });
    effect(batch, run_id, format!("eff_push_{}", batch.sequence), push)
}

pub fn comment_effect(batch: &FeedbackBatch, run_id: &str) -> FeedbackEffectIntent {
    let comment = json!({ "kind": "comment", "bodyDigest": digest("9") });
    effect(batch, run_id, format!("eff_comment_{}", batch.sequence), comment)
}

/// A decided outcome of the push `intent`.
pub fn push_outcome(intent: &FeedbackEffectIntent, value: Json) -> FeedbackEffectOutcome {
    let FeedbackEffectIntent::Push(push) = intent else {
        panic!("a push")
    };
    let outcome = json!({ "v": 1, "effectId": push.effect_id, "kind": "push", "at": AT });
    parsed(outcome, value)
}

/// What a fake source answers from.
#[derive(Default)]
pub struct FakeTriggerRecords {
    pub bindings: Vec<FeedbackBinding>,
    pub lanes: Vec<FeedbackLane>,
    pub batches: Vec<FeedbackBatch>,
    pub dispatches: Vec<FeedbackDispatchIntent>,
    pub effects: Vec<TriggerEffectRecord>,
    pub health: HashMap<String, TriggerSourceHealth>,
    pub counts: HashMap<String, TriggerEventCountsView>,
}

fn counts(baseline: i64, accepted: i64, suppressed: i64, superseded: i64, tombstoned: i64) -> TriggerEventCountsView {
    TriggerEventCountsView {
        baseline,
        accepted,
        suppressed,
        superseded,
        tombstoned,
    }
}

pub fn no_events() -> TriggerEventCountsView {
    counts(0, 0, 0, 0, 0)
}

/// A read source over fixed records, with its calls listed and a hand-driven change seam.
#[derive(Default)]
pub struct FakeTriggers {
    records: FakeTriggerRecords,
    pub calls: RefCell<Vec<&'static str>>,
    pub listeners: Listeners<TriggerChange>,
}

impl FakeTriggers {
    pub fn new(records: FakeTriggerRecords) -> Rc<Self> {
        Rc::new(FakeTriggers {
            records,
            ..FakeTriggers::default()
        })
    }

    fn called(&self, method: &'static str) {
        self.calls.borrow_mut().push(method);
    }
}

#[async_trait(?Send)]
impl TriggersReadSource for FakeTriggers {
    async fn bindings(&self) -> Result<Vec<FeedbackBinding>> {
        self.called("bindings");
        Ok(self.records.bindings.clone())
    }
    async fn binding(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        self.called("binding");
        let mut bindings = self.records.bindings.iter();
        Ok(bindings.find(|binding| binding.binding_id == binding_id).cloned())
    }
    async fn lanes(&self, binding: &FeedbackBinding) -> Result<Vec<FeedbackLane>> {
        self.called("lanes");
        let mut lanes = self.records.lanes.clone();
        lanes.retain(|lane| {
            lane.key.repository_id == binding.repository_id && lane.key.workspace_id == binding.workspace_id
        });
        Ok(lanes)
    }
    async fn batches(&self, lane: &FeedbackLaneKey, limit: usize) -> Result<Vec<FeedbackBatch>> {
        self.called("batches");
        let mut batches = self.records.batches.clone();
        batches
            .retain(|batch| batch.lane.pr_number == lane.pr_number && batch.lane.repository_id == lane.repository_id);
        batches.sort_by_key(|batch| std::cmp::Reverse(batch.sequence));
        batches.truncate(limit);
        Ok(batches)
    }
    async fn dispatch(&self, batch_id: &str) -> Result<Option<FeedbackDispatchIntent>> {
        self.called("dispatch");
        let mut intents = self.records.dispatches.iter();
        Ok(intents.find(|intent| intent.batch_id == batch_id).cloned())
    }
    async fn effects(&self, batch_id: &str) -> Result<Vec<TriggerEffectRecord>> {
        self.called("effects");
        let mut effects = self.records.effects.clone();
        effects.retain(|effect| match &effect.intent {
            FeedbackEffectIntent::Push(push) => push.batch_id == batch_id,
            FeedbackEffectIntent::Comment(comment) => comment.batch_id == batch_id,
        });
        Ok(effects)
    }
    async fn health(&self, binding_id: &str) -> Result<Option<TriggerSourceHealth>> {
        self.called("health");
        Ok(self.records.health.get(binding_id).cloned())
    }
    async fn event_counts(&self, binding_id: &str) -> Result<TriggerEventCountsView> {
        self.called("eventCounts");
        Ok(self.records.counts.get(binding_id).cloned().unwrap_or_else(no_events))
    }
    async fn run_triggers(&self, run_ids: &[&str]) -> Result<IndexMap<String, RunTriggerView>> {
        self.called("runTriggers");
        let mut found = IndexMap::new();
        for intent in &self.records.dispatches {
            let run_id = intent.receipt.as_ref().and_then(|receipt| receipt.run_id.as_deref());
            let mut batches = self.records.batches.iter();
            let sealed = batches.find(|batch| batch.batch_id == intent.batch_id);
            if let (Some(run_id), Some(sealed)) = (run_id, sealed)
                && run_ids.contains(&run_id)
            {
                let trigger = RunTriggerView {
                    binding_id: sealed.binding_id.clone(),
                    repository_id: intent.lane.repository_id,
                    pr_number: intent.lane.pr_number,
                    batch_id: intent.batch_id.clone(),
                };
                found.insert(run_id.to_owned(), trigger);
            }
        }
        Ok(found)
    }
    fn on_change(&self, listener: TriggerChangeListener) -> Subscription {
        self.listeners.subscribe(move |change| listener(change))
    }
}

/// One binding with a lane in each interesting state: what most tests read.
pub fn workspace_records() -> FakeTriggerRecords {
    let running = batch(42, 2, "1");
    let older = batch(42, 1, "2");
    let held = batch(43, 1, "3");
    let push = push_effect(&held, "run-held");
    let saturated = TriggerSourceHealth {
        state: TriggerSourceState::Saturated,
        reason: Some(FeedbackReasonCode::ScanSaturated),
        last_complete_scan_at: Some(AT.to_owned()),
        last_scan_at: Some(AT.to_owned()),
        dropped: 3,
        saturated_prs: 1,
    };
    let admitted = |n: i64| {
        json!({
            "operationId": format!("op-{n}"), "admissionId": format!("adm-{n}"), "runId": format!("run-{n}"),
        })
    };
    FakeTriggerRecords {
        bindings: vec![
            binding(json!({})),
            binding(json!({
                "bindingId": "fb_gadgets",
                "repositoryId": 7002,
                "repositoryName": "acme/gadgets",
                "state": "suspended",
                "reason": "profile-changed",
            })),
        ],
        lanes: vec![
            lane(41, json!({})),
            lane(
                42,
                json!({ "state": "running", "activeBatchId": running.batch_id, "lastSequence": 2, "rounds": 1 }),
            ),
            lane(
                43,
                json!({
                    "state": "held",
                    "reason": "protected-path",
                    "activeBatchId": held.batch_id,
                    "lastSequence": 1,
                    "quota": { "day": "2026-12-09", "batches": 4 },
                }),
            ),
            lane(
                44,
                json!({
                    "state": "accumulating",
                    "pending": ["fev_p1", "fev_p2"],
                    "pendingFirstAt": AT,
                    "pendingLastAt": AT,
                    "quota": { "day": "2026-12-10", "batches": 2 },
                }),
            ),
            lane(
                45,
                json!({
                    "state": "uncertain",
                    "reason": "effect-uncertain",
                    "activeBatchId": digest("4"),
                    "lastSequence": 1,
                }),
            ),
        ],
        dispatches: vec![
            dispatch(&running, admitted(2)),
            dispatch(&older, admitted(1)),
            dispatch(&held, Json::Null),
        ],
        effects: vec![
            TriggerEffectRecord {
                outcome: Some(push_outcome(
                    &push,
                    json!({ "outcome": "held", "reason": "protected-path" }),
                )),
                intent: push,
            },
            TriggerEffectRecord {
                intent: comment_effect(&held, "run-held"),
                outcome: None,
            },
        ],
        batches: vec![running, older, held],
        health: HashMap::from([("fb_widgets".to_owned(), saturated)]),
        counts: HashMap::from([("fb_widgets".to_owned(), counts(10, 4, 2, 1, 0))]),
    }
}

/// One observation of the intake journal, parsed with its schema.
pub fn observation(seq: i64, overrides: Json) -> FeedbackEvent {
    let event = json!({
        "v": 1,
        "eventId": format!("fev_{seq}"),
        "source": { "provider": "github", "bindingId": "fb_widgets", "repositoryId": 7001 },
        "subject": { "prNumber": 42, "prNodeId": "PR_kwDOwidgets42" },
        "kind": "review",
        "nativeId": 900_000 + seq,
        "reviewState": "CHANGES_REQUESTED",
        "actor": { "id": 5001, "login": "reviewer-one", "type": "user" },
        "observedAt": AT,
        "observationSeq": seq,
        "headSha": sha("a"),
        "contentDigest": digest("e"),
        "payloadRef": format!("payloads/fev_{seq}"),
        "state": "accepted",
    });
    parsed(event, overrides)
}

/// The two reads a test can hold open.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum HeldRead {
    Payload,
    Current,
}

/// A promise a test settles by hand, and one that says it has been reached.
#[derive(Clone, Default)]
pub struct Gate {
    reached: Rc<Notify>,
    opened: Rc<Notify>,
}

impl Gate {
    /// Resolves when the held work has started.
    pub async fn entered(&self) {
        self.reached.notified().await;
    }

    pub fn release(&self) {
        self.opened.notify_one();
    }

    pub async fn pass(&self) {
        self.reached.notify_one();
        self.opened.notified().await;
    }
}

/// An intake source over fixed observations and payloads, with its calls listed. [`hold`](Self::hold)
/// makes the next `payload` or `current` read wait until released, so a test can revoke a credential,
/// unenroll or rebind the binding or change the observation while the text is being read, or while the
/// final disclosure snapshot is in flight. `current` answers from the state as it stands when it is
/// answered, which is no earlier than the call, as the contract requires.
pub struct FakeIntake {
    bindings: RefCell<HashMap<String, IntakeBinding>>,
    generations: RefCell<i64>,
    events: RefCell<Vec<FeedbackEvent>>,
    payloads: HashMap<String, IntakePayload>,
    held: RefCell<HashMap<HeldRead, Gate>>,
    pub calls: RefCell<Vec<&'static str>>,
}

impl FakeIntake {
    /// `bindings` by id with the repository each watches; `payloads` by where they are kept.
    pub fn new(bindings: &[(&str, i64)], events: Vec<FeedbackEvent>, payloads: Vec<(&str, IntakePayload)>) -> Rc<Self> {
        let payloads = payloads.into_iter().map(|(at, payload)| (at.to_owned(), payload));
        let fake = FakeIntake {
            bindings: RefCell::default(),
            generations: RefCell::default(),
            events: RefCell::new(events),
            payloads: payloads.collect(),
            held: RefCell::default(),
            calls: RefCell::default(),
        };
        for (binding_id, repository_id) in bindings {
            fake.rebind(binding_id, *repository_id);
        }
        Rc::new(fake)
    }

    /// The next `read` waits: `entered` resolves when it starts, `release` lets it finish.
    pub fn hold(&self, read: HeldRead) -> Gate {
        let gate = Gate::default();
        self.held.borrow_mut().insert(read, gate.clone());
        gate
    }

    async fn gate(&self, read: HeldRead) {
        let held = self.held.borrow_mut().remove(&read);
        if let Some(gate) = held {
            gate.pass().await;
        }
    }

    pub fn unbind(&self, binding_id: &str) {
        self.bindings.borrow_mut().remove(binding_id);
    }

    /// Bind the id to a repository: a new enrollment, so a new generation even for the same repository.
    pub fn rebind(&self, binding_id: &str, repository_id: i64) {
        *self.generations.borrow_mut() += 1;
        let generation = format!("g{}", self.generations.borrow());
        let enrolled = IntakeBinding {
            repository_id,
            generation,
        };
        self.bindings.borrow_mut().insert(binding_id.to_owned(), enrolled);
    }

    /// Any other change to the binding (a pause, a new reviewer): same repository, next generation.
    pub fn change(&self, binding_id: &str) {
        let repository_id = self
            .bindings
            .borrow()
            .get(binding_id)
            .map(|binding| binding.repository_id);
        if let Some(repository_id) = repository_id {
            self.rebind(binding_id, repository_id);
        }
    }

    /// Replace an observation by id, as compaction or a later scan would.
    pub fn replace(&self, event: FeedbackEvent) {
        for kept in self.events.borrow_mut().iter_mut() {
            if kept.event_id == event.event_id {
                *kept = event.clone();
            }
        }
    }

    fn called(&self, method: &'static str) {
        self.calls.borrow_mut().push(method);
    }
}

#[async_trait(?Send)]
impl IntakeReadSource for FakeIntake {
    async fn binding(&self, binding_id: &str) -> Result<Option<IntakeBinding>> {
        self.called("binding");
        Ok(self.bindings.borrow().get(binding_id).cloned())
    }
    async fn events(&self, binding_id: &str, after: Option<i64>, limit: usize) -> Result<Vec<FeedbackEvent>> {
        self.called("events");
        let mut events = self.events.borrow().clone();
        events.retain(|event| {
            event.source.binding_id == binding_id && after.is_none_or(|after| event.observation_seq > after)
        });
        events.sort_by_key(|event| event.observation_seq);
        events.truncate(limit);
        Ok(events)
    }
    async fn current(&self, binding_id: &str, event_id: &str) -> Result<IntakeSnapshot> {
        self.called("current");
        self.gate(HeldRead::Current).await;
        // Both from the one state as it stands now, with nothing awaited between them.
        let events = self.events.borrow();
        let mut events = events.iter();
        Ok(IntakeSnapshot {
            binding: self.bindings.borrow().get(binding_id).cloned(),
            event: events
                .find(|event| event.source.binding_id == binding_id && event.event_id == event_id)
                .cloned(),
        })
    }
    async fn payload(&self, event: &FeedbackEvent) -> Result<Option<IntakePayload>> {
        self.called("payload");
        self.gate(HeldRead::Payload).await;
        let stored = event.payload_ref.as_ref().and_then(|at| self.payloads.get(at));
        Ok(stored.cloned())
    }
}

/// A daemon over these sources, and the credentials its callers use.
pub struct Served {
    pub daemon: DaemonHandle,
    pub auth: TokenAuth,
}

impl Served {
    pub async fn over(triggers: TriggerSources) -> Self {
        let auth = TokenAuth::new();
        let mut sources = sources();
        sources.source = Some(Feed::new() as Rc<dyn SubscriptionSource>);
        let policy = auth.options();
        Served::with(auth, policy, sources, triggers).await
    }

    pub async fn with(
        auth: TokenAuth,
        policy: DaemonAuthOptions,
        mut sources: MethodSources,
        triggers: TriggerSources,
    ) -> Self {
        triggers.mount(&policy, &mut sources);
        let daemon = start_daemon(DaemonOptions::new(sources, policy)).await.unwrap();
        Served { daemon, auth }
    }

    pub async fn preset(&self, principal: &str, preset: PresetName) -> String {
        self.auth.token(principal, preset).await
    }

    /// A credential for exactly these permissions, over the whole workspace.
    pub async fn issue(&self, principal: &str, permissions: &[Permission]) -> Issued {
        let options = IssueOptions {
            principal: principal.to_owned(),
            permissions: Some(permissions.to_vec()),
            scope: Some(unrestricted()),
            ..IssueOptions::default()
        };
        self.auth.credentials.issue(options).await.unwrap()
    }

    pub async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        rpc_as(&self.daemon, token, &request(1, method, params)).await
    }
}

/// The result of an answer, which its schema accepts.
#[track_caller]
pub fn result<'a>(answer: &'a Json, schema: &Schema) -> &'a Json {
    assert_eq!(answer["ok"], json!(true), "{answer:#}");
    let result = &answer["result"];
    if let Err(error) = schema.safe_parse(result) {
        panic!("{error:?}: {result:#}");
    }
    result
}

/// `field` of each of a list's items.
pub fn each<'a>(list: &'a Json, field: &str) -> Vec<&'a Json> {
    let items = list.as_array().unwrap().iter();
    items.map(|item| &item[field]).collect()
}
