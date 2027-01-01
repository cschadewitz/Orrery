//! The observe dispatcher as its tests run it: a run's log, replayed through a dispatcher over the
//! fixture's real journal.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Json, OrreryError, Result, json};
use orrery_core::hooks::{DeclaredHook, HookCommandVariables};
use orrery_hooks::hooks::*;
use orrery_hooks::lifecycle::{
    LifecycleDelivery, LifecycleEvent, LifecycleLog, LifecycleReplaySources, LifecycleSourceKind, replay_lifecycle,
};
use orrery_js::json::to_value;
use orrery_model::HookEventName as Event;
use orrery_store::{
    EffectIntent, EffectOutbox, EffectOutcome, EffectRecord, EffectView, HookDelivery, HookDeliveryOpen,
    HookDeliveryRetry, HookDeliverySettle, HookJournal, HookJournalRecord, HookJournalWrite, HookJournalWriteOptions,
    HookTrustCheck, HookTrustRecord, HookUntrustedReason, JsonlDurableInbox, JsonlDurableInboxOptions, TrustedHook,
    open_hook_journal,
};

use crate::fixtures::{Events, RUN, STEP, run_log};
use crate::support::*;

pub const CANARY: &str = "canary-7f3e-not-for-hooks";

/// A run log of the events the tests deliver, with `CANARY` in text a run wrote.
pub fn log() -> Vec<Json> {
    run_log(
        RUN,
        &[
            json!({
                "type": "run.created",
                "payload": {
                    "workflowId": "ai-sdlc",
                    "workflowVersion": "3",
                    "workspace": { "hostId": "local", "cwd": "/w" },
                    "vars": {},
                },
            }),
            json!({ "type": "run.started", "payload": {} }),
            json!({
                "type": "step.scheduled",
                "payload": { "stepRunId": STEP, "nodeId": "build", "nodeType": "agent", "attempt": 1 },
            }),
            json!({ "type": "step.started", "payload": { "stepRunId": STEP, "inputArtifactIds": [] } }),
            json!({
                "type": "step.waiting",
                "payload": { "stepRunId": STEP, "on": "human", "detail": format!("token {CANARY} here") },
            }),
            json!({
                "type": "step.completed",
                "payload": { "stepRunId": STEP, "result": { "artifactIds": [], "data": {} } },
            }),
            json!({ "type": "run.completed", "payload": { "outcome": "success" } }),
        ],
    )
}

pub fn redaction() -> HookEnvelopeRedaction {
    HookEnvelopeRedaction::new(|value| match value {
        Json::String(text) => Json::String(text.replace(CANARY, "[REDACTED]")),
        other => other,
    })
}

pub fn run_scope(event: &LifecycleEvent) -> Option<HookEnvelopeScope> {
    let run_id = event.run_id.clone()?;
    Some(HookEnvelopeScope {
        run: HookEnvelopeRun {
            id: run_id.clone(),
            root_run_id: run_id,
            workflow_id: "ai-sdlc".to_owned(),
            workflow_version: "3".to_owned(),
        },
        step: event.step_run_id.clone().map(|id| HookEnvelopeStep {
            agent_id: Some("claude".to_owned()),
            host_id: Some("local".to_owned()),
            ..HookEnvelopeStep::new(id, "build".to_owned(), "agent".to_owned(), 1)
        }),
        secrets: redaction(),
    })
}

pub struct Harness {
    pub dispatcher: HookDispatcher,
    pub journal: Rc<dyn HookJournal>,
    pub problems: Rc<RefCell<Vec<HookDispatchProblem>>>,
    pub deliveries: Vec<LifecycleDelivery>,
}

/// What a test changes of the harness.
pub struct Setup<'a> {
    pub fixture: &'a Fixture,
    pub hooks: Vec<DeclaredHook>,
    pub options: HookDispatcherOptions,
    pub events: Rc<Events>,
    pub problems: Rc<RefCell<Vec<HookDispatchProblem>>>,
}

pub fn stored(fixture: &Fixture) -> Rc<dyn HookJournal> {
    Rc::new(open_hook_journal(&fixture.store_dir, None))
}

pub fn recorded_events() -> Rc<Events> {
    let events = Rc::new(Events::default());
    events.add_all(&log());
    events
}

impl<'a> Setup<'a> {
    pub fn new(fixture: &'a Fixture, hooks: Vec<DeclaredHook>, runner: HookCommandRunner) -> Self {
        Self::over(fixture, hooks, runner, recorded_events())
    }

    pub fn over(fixture: &'a Fixture, hooks: Vec<DeclaredHook>, runner: HookCommandRunner, events: Rc<Events>) -> Self {
        let mut setup = fixture.setup(Trust::all(fixture));
        setup.runner = Some(runner);
        let roots = fixture.roots();
        let sources = events.clone();
        let mut options = HookDispatcherOptions::new(
            setup,
            stored(fixture),
            scope_of(fixture, hooks.clone(), |_| {}),
            Rc::new(move |_| {
                let roots = roots.clone();
                Box::pin(async move { Ok(roots) })
            }),
            Rc::new(move |log| {
                let events = sources.clone();
                Box::pin(async move { replay(events, &log).await })
            }),
            "boot-1",
        );
        let problems: Rc<RefCell<Vec<HookDispatchProblem>>> = Rc::default();
        let reported = problems.clone();
        options.problem = Some(Rc::new(move |problem| reported.borrow_mut().push(problem)));
        Setup {
            fixture,
            hooks,
            options,
            events,
            problems,
        }
    }

    pub fn with(mut self, change: impl FnOnce(&mut HookDispatcherOptions)) -> Self {
        change(&mut self.options);
        self
    }

    /// With `change` made to the scope of every event.
    pub fn scoped(mut self, change: impl Fn(&mut HookEventScope) + 'static) -> Self {
        self.options.scope = scope_of(self.fixture, self.hooks.clone(), change);
        self
    }

    pub async fn build(self) -> Harness {
        let journal = self.options.journal.clone();
        Harness {
            dispatcher: HookDispatcher::new(self.options).unwrap(),
            journal,
            problems: self.problems,
            deliveries: replay(self.events, &run()).await.unwrap(),
        }
    }
}

pub async fn replay(events: Rc<Events>, log: &LifecycleLog) -> Result<Vec<LifecycleDelivery>> {
    let sources = LifecycleReplaySources {
        events,
        plans: None,
        memory: None,
    };
    replay_lifecycle(&sources, log, None, &mut |_| ()).await
}

pub fn run() -> LifecycleLog {
    LifecycleLog {
        source: LifecycleSourceKind::Run,
        key: RUN.to_owned(),
    }
}

pub fn scope_of(
    fixture: &Fixture,
    hooks: Vec<DeclaredHook>,
    change: impl Fn(&mut HookEventScope) + 'static,
) -> HookEventScopes {
    let variables = fixture.variables();
    Rc::new(move |event| {
        let mut scope = HookEventScope {
            hooks: hooks.clone(),
            variables: variables.clone(),
            run: run_scope(&event),
            queue_per_hook: None,
            allowed_urls: None,
        };
        change(&mut scope);
        Box::pin(async move { Ok(Some(scope)) })
    })
}

impl Harness {
    pub fn named(&self, name: Event) -> LifecycleDelivery {
        self.deliveries
            .iter()
            .find(|delivery| delivery.event.name == name)
            .unwrap()
            .clone()
    }

    pub async fn accept_all(&self) {
        for delivery in &self.deliveries {
            self.dispatcher.accept(delivery.clone()).await;
        }
    }

    pub async fn accept(&self, name: Event) {
        self.dispatcher.accept(self.named(name)).await;
    }

    /// Deliver `name` to a daemon that is then left to die.
    pub fn abandon(&self, name: Event) {
        let (dispatcher, delivery) = (self.dispatcher.clone(), self.named(name));
        orrery_base::spawn(async move { dispatcher.accept(delivery).await });
    }

    pub async fn journaled(&self) -> Vec<HookDelivery> {
        journaled(&self.journal).await
    }

    pub async fn records(&self) -> Vec<HookJournalRecord> {
        records(&self.journal).await
    }
}

pub async fn journaled(journal: &Rc<dyn HookJournal>) -> Vec<HookDelivery> {
    let first = journal.list().await.unwrap().remove(0);
    journal.deliveries(&first).await.unwrap()
}

pub async fn records(journal: &Rc<dyn HookJournal>) -> Vec<HookJournalRecord> {
    let first = journal.list().await.unwrap().remove(0);
    journal.read(&first).await.unwrap()
}

/// A delivery's state, reason and attempts, as the journal spells them.
pub fn end(delivery: &HookDelivery) -> (&str, Option<&str>, i64) {
    let reason = delivery.reason.map(|reason| reason.as_str());
    (delivery.state.as_str(), reason, delivery.attempts)
}

pub fn record_types(records: &[HookJournalRecord]) -> Vec<String> {
    let types = records
        .iter()
        .map(|record| to_value(record)["type"].as_str().unwrap().to_owned());
    types.collect()
}

/// Everything the journal's files hold.
pub fn store_bytes(fixture: &Fixture) -> String {
    let Ok(entries) = fs::read_dir(format!("{}/hook-journal", fixture.store_dir)) else {
        return String::new();
    };
    let files = entries.map(|entry| entry.unwrap().path());
    let logs = files.filter(|file| file.extension().is_some_and(|extension| extension == "jsonl"));
    logs.map(|file| fs::read_to_string(file).unwrap()).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Write {
    Open,
    Start,
    Retry,
    Settle,
}

/// A journal whose writes fail once `cut` is set, as after a power cut.
pub struct Cuttable {
    journal: Rc<dyn HookJournal>,
    pub cut: Cell<bool>,
    pub cut_on: Cell<Option<Write>>,
    /// A cut write never comes back, as in a process that has died, instead of failing.
    pub hang: Cell<bool>,
}

impl Cuttable {
    pub fn new(journal: Rc<dyn HookJournal>) -> Rc<Self> {
        Rc::new(Cuttable {
            journal,
            cut: Cell::new(false),
            cut_on: Cell::new(None),
            hang: Cell::new(false),
        })
    }

    async fn guard(&self, write: Write) -> Result<()> {
        if self.cut_on.get() == Some(write) {
            self.cut.set(true);
        }
        if self.cut.get() && self.hang.get() {
            std::future::pending::<()>().await;
        }
        if self.cut.get() {
            return Err(OrreryError::plain(format!("power cut before {write:?}: {CANARY}")));
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl HookJournal for Cuttable {
    async fn open(
        &self,
        id: &str,
        input: HookDeliveryOpen,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        self.guard(Write::Open).await?;
        self.journal.open(id, input, options).await
    }

    async fn start(
        &self,
        id: &str,
        delivery: &str,
        attempt: i64,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        self.guard(Write::Start).await?;
        self.journal.start(id, delivery, attempt, options).await
    }

    async fn retry(
        &self,
        id: &str,
        delivery: &str,
        attempt: i64,
        retry: HookDeliveryRetry,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        self.guard(Write::Retry).await?;
        self.journal.retry(id, delivery, attempt, retry, options).await
    }

    async fn settle(
        &self,
        id: &str,
        delivery: &str,
        attempt: i64,
        settle: HookDeliverySettle,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        self.guard(Write::Settle).await?;
        self.journal.settle(id, delivery, attempt, settle, options).await
    }

    async fn reopen(
        &self,
        id: &str,
        delivery: &str,
        expected: orrery_store::HookDeliveryReopen,
        options: HookJournalWriteOptions,
    ) -> Result<HookJournalWrite> {
        self.journal.reopen(id, delivery, expected, options).await
    }

    async fn read(&self, id: &str) -> Result<Vec<HookJournalRecord>> {
        self.journal.read(id).await
    }

    async fn deliveries(&self, id: &str) -> Result<Vec<HookDelivery>> {
        self.journal.deliveries(id).await
    }

    async fn list(&self) -> Result<Vec<String>> {
        self.journal.list().await
    }
}

/// A trust store of hooks without a program: grants by reference, read by `check` and, at the send,
/// synchronously. The hooks' own trust hash is `sha("t")`.
#[derive(Default)]
pub struct Grants(RefCell<HashMap<String, HookTrustRecord>>);

impl Grants {
    /// Each of `hooks` trusted, by `alice`.
    pub fn of(hooks: &[DeclaredHook]) -> Rc<Self> {
        let grants = Rc::new(Grants::default());
        for hook in hooks {
            grants.grant(hook, "t", "2026-12-11T00:00:00.000Z");
        }
        grants
    }

    /// Trust `hook` as the definition whose trust hash is that of `text`.
    pub fn grant(&self, hook: &DeclaredHook, text: &str, at: &str) {
        let reference = hook.r#ref.clone();
        let record = HookTrustRecord::new(reference.clone(), sha(text), at.to_owned(), "alice".to_owned());
        self.0.borrow_mut().insert(reference, record);
    }

    pub fn revoke(&self, hook: &DeclaredHook) {
        self.0.borrow_mut().remove(&hook.r#ref);
    }
}

#[async_trait(?Send)]
impl HookTrustReader for Grants {
    async fn check(&self, hook: &DeclaredHook, _: &HookCommandVariables) -> Result<HookTrustCheck> {
        let r#ref = hook.r#ref.clone();
        let reason = match self.0.borrow().get(&r#ref) {
            None => HookUntrustedReason::Untrusted,
            Some(record) if record.trust_hash != sha("t") => HookUntrustedReason::DefinitionChanged,
            Some(_) => {
                return Ok(HookTrustCheck::Trusted(TrustedHook {
                    r#ref,
                    trust_hash: sha("t"),
                    program: None,
                    program_digest: None,
                    interpreter: None,
                    server_definition: None,
                }));
            }
        };
        Ok(HookTrustCheck::Untrusted { r#ref, reason })
    }

    fn current_sync(&self, reference: &str) -> Result<Option<HookTrustRecord>> {
        Ok(self.0.borrow().get(reference).cloned())
    }
}

/// An effect outbox of the store under `fixture`, in `dir`.
pub fn outbox<I: EffectIntent, O: EffectOutcome>(
    fixture: &Fixture,
    dir: &str,
    schema: fn(Json) -> Result<EffectRecord<I, O>>,
) -> EffectOutbox<I, O> {
    let dir = format!("{}/{dir}", fixture.store_dir);
    let inbox = JsonlDurableInbox::new(dir, schema, JsonlDurableInboxOptions::default());
    EffectOutbox::new(Rc::new(inbox))
}

/// Every effect of `outbox`.
pub async fn effects<I: EffectIntent, O: EffectOutcome>(outbox: &EffectOutbox<I, O>) -> Vec<EffectView<I, O>> {
    let mut all = Vec::new();
    for id in outbox.outboxes().await.unwrap() {
        all.extend(outbox.list(&id).await.unwrap());
    }
    all
}

/// Every byte under `dir`, as text.
pub fn files_text(dir: &Path) -> String {
    let Ok(entries) = fs::read_dir(dir) else {
        return String::new();
    };
    let texts = entries.map(|entry| {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_text(&path)
        } else {
            String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned()
        }
    });
    texts.collect()
}

/// Wait until `ready` resolves to `true`, for at most twenty seconds.
pub async fn eventually(ready: impl AsyncFn() -> bool) {
    for _ in 0..4_000 {
        if ready().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("not so after twenty seconds");
}
