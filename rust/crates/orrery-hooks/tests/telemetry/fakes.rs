//! A run's redaction, a session that reports, and a store that the test plays.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Listeners, LocalBoxFuture, OrreryError, Promise, Result, Subscription};
use orrery_contracts::agents::{
    AgentReportInput, AgentSession, ConfigOptionValue, PromptInput, PromptOptions, ReportListener, SessionConfigOption,
    TurnResult, UpdateListener,
};
use orrery_hooks::hook_telemetry_ingest::{HookTelemetryScope, TelemetryRecordScope};
use orrery_hooks::hooks::HookEnvelopeRedaction;
use orrery_model::DiagnosticsRecord;
use orrery_store::{ToolTelemetryScope, ToolTelemetryStore, redact_execution_value};

/// The redaction of a run that knows these secret values: keys and values, as its log has it.
pub fn redaction(secrets: &[&str]) -> HookEnvelopeRedaction {
    let secrets: Vec<Json> = secrets.iter().map(|secret| Json::from(*secret)).collect();
    HookEnvelopeRedaction::new(move |value| redact_execution_value(&value, &secrets, true))
}

pub fn no_redaction() -> HookEnvelopeRedaction {
    HookEnvelopeRedaction::new(|value| value)
}

/// `run_1`, `sess_1` and `agent_id`, kept for a day.
pub fn record_scope(agent_id: &str, step_run_id: Option<&str>) -> TelemetryRecordScope {
    TelemetryRecordScope {
        run_id: "run_1".to_owned(),
        session_id: "sess_1".to_owned(),
        agent_id: agent_id.to_owned(),
        step_run_id: step_run_id.map(str::to_owned),
        retain_days: 1,
    }
}

pub fn scope(agent_id: &str) -> HookTelemetryScope {
    HookTelemetryScope {
        run_id: "run_1".to_owned(),
        session_id: "sess_1".to_owned(),
        agent_id: agent_id.to_owned(),
        step_run_id: Rc::new(|| None),
        retain_days: 1,
    }
}

/// An agent session that can only report. `None`: its agent announces no reports.
pub struct Reporting(pub Option<Listeners<AgentReportInput>>);

impl Reporting {
    pub fn new() -> Self {
        Reporting(Some(Listeners::new()))
    }

    pub fn send(&self, report: &AgentReportInput) {
        self.listeners().emit(report);
    }

    pub fn listeners(&self) -> &Listeners<AgentReportInput> {
        self.0.as_ref().expect("a session that reports")
    }
}

#[async_trait(?Send)]
impl AgentSession for Reporting {
    fn id(&self) -> &str {
        "sess_1"
    }
    fn agent_id(&self) -> &str {
        "agent"
    }
    fn host_id(&self) -> &str {
        "local"
    }
    fn cwd(&self) -> &str {
        "/w"
    }
    fn acp_session_id(&self) -> &str {
        "acp"
    }
    fn closed(&self) -> Promise<()> {
        Promise::with_resolver().0
    }
    fn on_report(&self, listener: ReportListener) -> Option<Subscription> {
        Some(self.0.as_ref()?.subscribe(listener))
    }
    async fn prompt(&self, _: PromptInput, _: PromptOptions) -> Result<TurnResult> {
        Err(OrreryError::plain("this session takes no prompt"))
    }
    fn on_update(&self, _: UpdateListener) -> Subscription {
        Subscription::none()
    }
    fn config_options(&self) -> Vec<SessionConfigOption> {
        Vec::new()
    }
    async fn set_config_option(&self, _: &str, _: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        Ok(Vec::new())
    }
    async fn cancel(&self) -> Result<()> {
        Ok(())
    }
    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

type Append = Box<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>;

/// A store that only keeps the batches it was given and the times it was pruned.
pub struct FakeStore {
    pub batches: RefCell<Vec<Vec<DiagnosticsRecord>>>,
    pub prunes: RefCell<Vec<i64>>,
    /// What an append waits for, and how it ends.
    on_append: Append,
    pub in_flight: Cell<usize>,
    pub most_in_flight: Cell<usize>,
}

impl FakeStore {
    pub fn new(on_append: impl Fn() -> LocalBoxFuture<'static, Result<()>> + 'static) -> Rc<Self> {
        Rc::new(FakeStore {
            batches: RefCell::default(),
            prunes: RefCell::default(),
            on_append: Box::new(on_append),
            in_flight: Cell::new(0),
            most_in_flight: Cell::new(0),
        })
    }

    pub fn keeping() -> Rc<Self> {
        Self::new(|| Box::pin(async { Ok(()) }))
    }

    /// The `seq` of each record, by batch.
    pub fn seqs(&self) -> Vec<Vec<i64>> {
        let batches = self.batches.borrow();
        batches
            .iter()
            .map(|batch| batch.iter().map(DiagnosticsRecord::seq).collect())
            .collect()
    }
}

#[async_trait(?Send)]
impl ToolTelemetryStore for FakeStore {
    async fn append(&self, records: Vec<DiagnosticsRecord>) -> Result<usize> {
        let count = records.len();
        self.batches.borrow_mut().push(records);
        self.in_flight.set(self.in_flight.get() + 1);
        self.most_in_flight
            .set(self.most_in_flight.get().max(self.in_flight.get()));
        let ended = (self.on_append)().await;
        self.in_flight.set(self.in_flight.get() - 1);
        ended.map(|()| count)
    }
    async fn list(&self, _: &ToolTelemetryScope, _: Option<i64>) -> Result<Vec<DiagnosticsRecord>> {
        Err(OrreryError::plain("not played"))
    }
    async fn runs(&self, _: Option<i64>) -> Result<Vec<String>> {
        Err(OrreryError::plain("not played"))
    }
    async fn delete(&self, _: &ToolTelemetryScope) -> Result<usize> {
        Err(OrreryError::plain("not played"))
    }
    async fn prune(&self, now: i64) -> Result<usize> {
        self.prunes.borrow_mut().push(now);
        Err(OrreryError::plain("the disk is read-only"))
    }
}
