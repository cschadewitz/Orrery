//! One Orrery session over the Claude Code processes it starts one after the other.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::try_join_all;
use indexmap::IndexSet;
use orrery_base::{
    ErrorCode, Listeners, LocalBoxFuture, OrreryError, Promise, Resolver, Result, Subscription, finish, json,
};
use orrery_contracts::agents::{
    AgentOwnMemoryRecord, AgentReportInput, AgentSession, ConfigOptionValue, FileCheckpoints, FileEditListener,
    FileEditObservation, FileRewindApplied, FileRewindPreview, ForkedFrom, HookTelemetrySource, LivePermissionMode,
    LiveSessionControl, LiveSessionControls, PromptInput, PromptOptions, ReportListener, SessionConfigOption,
    SessionPromptCapabilities, SessionSubagents, SessionUpdateEvent, SubagentTask, TurnResult, UpdateListener,
    startup_termination,
};

use super::Grants;
use super::controls::RestartingControls;
use crate::tool_telemetry::InProcessHookTelemetry;

type Session = Rc<dyn AgentSession>;

/// The options of a session and what each stands at.
pub(super) type Config = Vec<(String, ConfigOptionValue)>;

pub(super) fn config_of(session: &Session) -> Config {
    let current = |option: &SessionConfigOption| match option {
        SessionConfigOption::Select(o) => (o.id.clone(), ConfigOptionValue::Choice(o.current_value.clone())),
        SessionConfigOption::Boolean(o) => (o.id.clone(), ConfigOptionValue::Switch(o.current_value)),
    };
    session.config_options().iter().map(current).collect()
}

pub(super) fn value_of<'a>(config: &'a Config, id: &str) -> Option<&'a ConfigOptionValue> {
    config.iter().find(|(own, _)| own == id).map(|(_, value)| value)
}

/// What a person's live controls (#1144) set on the running Claude Code and a new one would not start with: the
/// permission mode, and the MCP servers turned off. Kept from the controls that took effect, and from a step's
/// put-back.
#[derive(Clone)]
pub(super) struct LiveSettings {
    pub(super) mode: LivePermissionMode,
    pub(super) off: IndexSet<String>,
}

pub(super) struct Restarting {
    /// What the session is called and can do is what its first Claude Code said.
    pub(super) first: Session,
    reopen: Rc<dyn Fn() -> LocalBoxFuture<'static, Result<Session>>>,
    telemetry: Option<InProcessHookTelemetry>,
    grants: Rc<Grants>,
    current: RefCell<Session>,
    /// What the session hears of the Claude Code running now.
    attached: RefCell<Vec<Subscription>>,
    /// Settles once the Claude Code running now has closed and the session has ended with it, or, stopped for a
    /// revoked grant, has not.
    heard_out: RefCell<Promise<()>>,
    ended: RefCell<Option<OrreryError>>,
    closing: Cell<bool>,
    reopening: RefCell<Option<Promise<Result<Session>>>>,
    updates: Listeners<SessionUpdateEvent>,
    reports: Listeners<AgentReportInput>,
    /// Who hears file edits (#1139): attached to every Claude Code of the session in turn.
    edits: RefCell<Vec<(u64, FileEditListener)>>,
    next_edits: Cell<u64>,
    closed: Resolver<()>,
    finished: OnceCell<Promise<()>>,
    /// The processes whose end is evidence already.
    retired: RefCell<Vec<Session>>,
    evidence: RefCell<Vec<Promise<Result<()>>>>,
    pub(super) live: RefCell<LiveSettings>,
    /// The model and effort the next Claude Code starts with instead of the stopped one's, set by a step's
    /// put-back when no Claude Code was running to take it (#1144): letting go of a session never starts one.
    pub(super) deferred: RefCell<Option<Config>>,
}

impl Restarting {
    pub(super) fn error(&self, code: ErrorCode, what: &str) -> OrreryError {
        OrreryError::new(code, format!("agent {}: {what}", self.first.agent_id()))
    }

    pub(super) fn current(&self) -> Session {
        self.current.borrow().clone()
    }

    pub(super) fn revoked(&self) -> bool {
        self.grants.revoked.get()
    }

    pub(super) fn ended(&self) -> Option<OrreryError> {
        self.ended.borrow().clone()
    }

    pub(super) fn closing(&self) -> bool {
        self.closing.get()
    }

    /// The whole session is over: its telemetry handed over, then closed.
    fn finish(self: &Rc<Self>) -> Promise<()> {
        let end = || {
            let session = self.clone();
            Promise::spawn(async move {
                if let Some(telemetry) = &session.telemetry {
                    telemetry.finish().await;
                }
                session.closed.resolve(());
            })
        };
        self.finished.get_or_init(end).clone()
    }

    /// Termination is not closure (`AgentSession::terminated`): the session is over for its callers once
    /// `closed` settles, but its process is gone only once every Claude Code it started is confirmed gone. One
    /// stopped for a revoked grant counts only with its stop confirmed; any other, by its own `terminated`.
    /// Anything less fails, so a session-capacity slot is kept.
    pub(super) fn retire(&self, session: &Session, stopped: Option<Promise<bool>>) {
        let mut retired = self.retired.borrow_mut();
        if retired.iter().any(|other| Rc::ptr_eq(other, session)) {
            return;
        }
        retired.push(session.clone());
        let unconfirmed = self
            .error(
                ErrorCode::AgentTransport,
                "Orrery could not confirm that a Claude Code stopped for a revoked host grant is gone",
            )
            .with_details(json!({ "agentId": self.first.agent_id(), "hostGrantRestart": "unconfirmed" }));
        let session = session.clone();
        self.evidence.borrow_mut().push(Promise::spawn(async move {
            if let Some(stopped) = stopped
                && !stopped.await
            {
                return Err(unconfirmed);
            }
            match session.terminated() {
                Some(terminated) => terminated.await,
                None => {
                    session.closed().await;
                    Ok(())
                }
            }
        }));
    }

    async fn all_gone(self: Rc<Self>) -> Result<()> {
        self.closed.promise().await;
        // The Claude Code running last: stopped for a grant (with no prompt since), or ended otherwise.
        let stopped = self.revoked().then(|| self.grants.stopped());
        self.retire(&self.current(), stopped);
        let evidence = self.evidence.borrow().clone();
        try_join_all(evidence).await.map(drop)
    }

    fn attach(self: &Rc<Self>, session: &Session) {
        let mut attached = Vec::new();
        if let Some(files) = session.file_checkpoints() {
            let heard = Rc::downgrade(self);
            let tell = move |edit: FileEditObservation| {
                let listeners: Vec<FileEditListener> = heard
                    .upgrade()
                    .map(|session| session.edits.borrow().iter().map(|(_, l)| l.clone()).collect())
                    .unwrap_or_default();
                Promise::spawn(async move {
                    for listener in listeners {
                        listener(edit.clone()).await;
                    }
                })
            };
            attached.push(files.observe(Rc::new(tell)));
        }
        let heard = Rc::downgrade(self);
        attached.push(session.on_update(Box::new(move |event| {
            let Some(session) = heard.upgrade() else { return };
            if event.session_id == session.first.id() {
                session.updates.emit(event);
            } else {
                session.updates.emit(&SessionUpdateEvent {
                    session_id: session.first.id().to_owned(),
                    ..event.clone()
                });
            }
        })));
        let heard = Rc::downgrade(self);
        attached.extend(session.on_report(Box::new(move |report| {
            if let Some(session) = heard.upgrade() {
                session.reports.emit(report);
            }
        })));
        self.attached.replace(attached);
        // A process that ends for any reason but a revoked grant ends the session with it.
        let (whole, session) = (self.clone(), session.clone());
        self.heard_out.replace(Promise::spawn(async move {
            session.closed().await;
            if Rc::ptr_eq(&session, &whole.current()) && (!whole.revoked() || whole.closing()) {
                whole.finish();
            }
        }));
    }

    pub(super) async fn fail(self: &Rc<Self>, message: &str, cause: Option<OrreryError>) -> OrreryError {
        let error = self
            .error(ErrorCode::AgentTransport, message)
            .with_details(json!({ "agentId": self.first.agent_id(), "hostGrantRestart": "failed" }));
        let error = match cause {
            Some(cause) => error.with_cause(cause),
            None => error,
        };
        self.ended.replace(Some(error.clone()));
        self.finish().await;
        error
    }

    /// The model and effort a step finds: while no Claude Code runs after a revoked grant, those the next one
    /// starts with (a pending put-back, else the stopped one's); otherwise the running one's.
    pub(super) fn effective_config(&self) -> Config {
        let deferred = self.deferred.borrow().clone().filter(|_| self.revoked());
        deferred.unwrap_or_else(|| config_of(&self.current()))
    }

    /// The running process, or, after a revoked grant, a new one on the same transcript.
    pub(super) async fn running(self: &Rc<Self>) -> Result<Session> {
        if let Some(ended) = self.ended() {
            return Err(ended);
        }
        if !self.revoked() {
            return Ok(self.current());
        }
        if self.closing() {
            return Err(self.error(ErrorCode::AgentTransport, "the session has ended"));
        }
        let under_way = self.reopening.borrow().clone();
        let reopening = under_way.unwrap_or_else(|| {
            let (before, stopped) = (self.current(), self.grants.stopped());
            self.retire(&before, Some(stopped.clone()));
            let session = self.clone();
            let reopening = Promise::spawn(async move {
                let next = session.restart(before, stopped).await;
                session.reopening.replace(None);
                next
            });
            self.reopening.replace(Some(reopening.clone()));
            reopening
        });
        reopening.await
    }

    async fn restart(self: &Rc<Self>, before: Session, stopped: Promise<bool>) -> Result<Session> {
        // One Claude Code at a time, and the grant gone for certain: the stopped one, and every command it
        // started, confirmed gone first. Unconfirmed, nothing replaces it.
        if !stopped.await {
            let what = "Orrery could not confirm that the Claude Code holding a revoked host grant, and every command \
                        it started, stopped; no new Claude Code is started";
            return Err(self.fail(what, None).await);
        }
        // Not only closed, but heard to have closed: a grant marked as no longer revoked before that would pass
        // for a Claude Code that ended by itself, and end the session.
        let heard_out = self.heard_out.borrow().clone();
        heard_out.await;
        // The person's choices as the stopped one had them, or, after a step's put-back that found no Claude
        // Code running, the settings that step started with (#1144).
        let chosen = self.deferred.borrow().clone().unwrap_or_else(|| config_of(&before));
        self.grants.revoked.set(false);
        let next = match (self.reopen)().await {
            Ok(next) => next,
            Err(error) => {
                // A start that failed after its process began: that process's exit is evidence too.
                self.evidence.borrow_mut().extend(startup_termination(&error));
                let what = "Claude Code could not be started again on its transcript after a host grant was revoked";
                return Err(self.fail(what, Some(error)).await);
            }
        };
        if let Err(error) = self.take_back(&next, &chosen).await {
            // Its own exit is its evidence; a close that could not confirm it keeps the session's slot.
            self.retire(&next, None);
            let _unconfirmed = next.close().await;
            let what = "the restarted Claude Code did not take the session's model, effort and live settings back";
            return Err(self.fail(what, Some(error)).await);
        }
        let detached = self.attached.take();
        drop(detached);
        self.deferred.replace(None);
        self.current.replace(next.clone());
        self.attach(&next);
        Ok(next)
    }

    /// The person's model and effort, as they were: a restart never changes them, and an option the new Claude
    /// Code does not offer is not one put back.
    async fn take_back(&self, next: &Session, chosen: &Config) -> Result<()> {
        for (id, value) in chosen {
            let Some(now) = value_of(&config_of(next), id).cloned() else {
                return Err(OrreryError::plain(format!("{id} is not offered")));
            };
            if now != *value {
                next.set_config_option(id, value.clone()).await?;
            }
            if value_of(&config_of(next), id) != Some(value) {
                return Err(OrreryError::plain(format!("{id} not restored")));
            }
        }
        // What a person's live controls set on the stopped one (#1144): its permission mode and the MCP servers
        // it turned off, each confirmed by the new Claude Code.
        let live = self.live.borrow().clone();
        if live.mode == LivePermissionMode::Default && live.off.is_empty() {
            return Ok(());
        }
        let controls = next
            .live_controls()
            .ok_or_else(|| OrreryError::plain("the live controls are not offered"))?;
        if live.mode != LivePermissionMode::Default {
            let mode = LiveSessionControl::PermissionMode { mode: live.mode };
            controls.apply(mode, None).await?;
        }
        for server in live.off {
            let off = LiveSessionControl::McpEnabled { server, enabled: false };
            controls.apply(off, None).await?;
        }
        Ok(())
    }

    fn checkpoints_of(&self, session: &Session) -> Result<Rc<dyn FileCheckpoints>> {
        session.file_checkpoints().ok_or_else(|| {
            self.error(
                ErrorCode::AgentProtocol,
                "the restarted Claude Code keeps no file checkpoints",
            )
        })
    }
}

pub(super) struct RestartingSession {
    whole: Rc<Restarting>,
    terminated: Promise<Result<()>>,
    controls: Option<Rc<RestartingControls>>,
}

impl RestartingSession {
    pub(super) fn new(
        first: Session,
        reopen: Rc<dyn Fn() -> LocalBoxFuture<'static, Result<Session>>>,
        telemetry: Option<InProcessHookTelemetry>,
        grants: Rc<Grants>,
    ) -> Self {
        let whole = Rc::new(Restarting {
            current: RefCell::new(first.clone()),
            first: first.clone(),
            reopen,
            telemetry,
            grants,
            attached: RefCell::default(),
            heard_out: RefCell::new(Promise::resolved(())),
            ended: RefCell::default(),
            closing: Cell::default(),
            reopening: RefCell::default(),
            updates: Listeners::new(),
            reports: Listeners::new(),
            edits: RefCell::default(),
            next_edits: Cell::default(),
            closed: Promise::with_resolver().1,
            finished: OnceCell::new(),
            retired: RefCell::default(),
            evidence: RefCell::default(),
            live: RefCell::new(LiveSettings {
                mode: LivePermissionMode::Default,
                off: IndexSet::new(),
            }),
            deferred: RefCell::default(),
        });
        whole.attach(&first);
        Self {
            terminated: Promise::spawn(whole.clone().all_gone()),
            controls: first
                .live_controls()
                .map(|controls| Rc::new(RestartingControls::new(whole.clone(), controls.kinds()))),
            whole,
        }
    }
}

#[async_trait(?Send)]
impl AgentSession for RestartingSession {
    fn id(&self) -> &str {
        self.whole.first.id()
    }

    fn agent_id(&self) -> &str {
        self.whole.first.agent_id()
    }

    fn host_id(&self) -> &str {
        self.whole.first.host_id()
    }

    fn cwd(&self) -> &str {
        self.whole.first.cwd()
    }

    fn acp_session_id(&self) -> &str {
        self.whole.first.acp_session_id()
    }

    fn forkable(&self) -> bool {
        true
    }

    /// How far the history of the Claude Code running now reaches.
    fn fork_point(&self) -> Option<String> {
        self.whole.current().fork_point()
    }

    /// A fork (#1140) is where the session came from.
    fn forked_from(&self) -> Option<&ForkedFrom> {
        self.whole.first.forked_from()
    }

    fn subagents(&self) -> Option<&dyn SessionSubagents> {
        self.whole.first.subagents().is_some().then_some(self)
    }

    fn closed(&self) -> Promise<()> {
        self.whole.closed.promise()
    }

    fn terminated(&self) -> Option<Promise<Result<()>>> {
        Some(self.terminated.clone())
    }

    fn prompt_capabilities(&self) -> Option<SessionPromptCapabilities> {
        self.whole.first.prompt_capabilities()
    }

    /// A typed result (#1137) is fixed for the session: every Claude Code of it starts with it.
    fn structured_output(&self) -> bool {
        self.whole.first.structured_output()
    }

    fn hook_telemetry(&self) -> Option<Rc<dyn HookTelemetrySource>> {
        let telemetry = self.whole.telemetry.clone()?;
        Some(Rc::new(telemetry))
    }

    fn own_memory(&self) -> Option<&AgentOwnMemoryRecord> {
        self.whole.first.own_memory()
    }

    fn on_report(&self, listener: ReportListener) -> Option<Subscription> {
        self.whole.telemetry.as_ref()?;
        Some(self.whole.reports.subscribe(listener))
    }

    /// File checkpoints (#1139) live in the transcript, so the Claude Code running now winds back.
    fn file_checkpoints(&self) -> Option<Rc<dyn FileCheckpoints>> {
        let first = self.whole.first.file_checkpoints()?;
        Some(Rc::new(RestartingCheckpoints {
            session_id: first.session_id().to_owned(),
            whole: self.whole.clone(),
        }))
    }

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        let whole = self.whole.clone();
        finish(async move {
            let running = whole.running().await?;
            match running.prompt(input.clone(), options.clone()).await {
                // The check before the prompt found a grant gone: nothing was sent, so the restarted Claude Code
                // takes the prompt. A turn that was running when it stopped fails as it is.
                Err(error) if error.detail("promptSent") == Some(&json!(false)) && whole.revoked() => {
                    whole.running().await?.prompt(input, options).await
                }
                done => done,
            }
        })
        .await
    }

    fn on_update(&self, listener: UpdateListener) -> Subscription {
        self.whole.updates.subscribe(listener)
    }

    fn config_options(&self) -> Vec<SessionConfigOption> {
        self.whole.current().config_options()
    }

    fn live_controls(&self) -> Option<Rc<dyn LiveSessionControls>> {
        let controls = self.controls.clone()?;
        Some(controls)
    }

    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        let (whole, config_id) = (self.whole.clone(), config_id.to_owned());
        finish(async move { whole.running().await?.set_config_option(&config_id, value).await }).await
    }

    async fn cancel(&self) -> Result<()> {
        if self.whole.revoked() {
            return Ok(());
        }
        self.whole.current().cancel().await
    }

    async fn close(&self) -> Result<()> {
        let whole = self.whole.clone();
        whole.closing.set(true);
        finish(async move {
            let reopening = whole.reopening.borrow().clone();
            if let Some(reopening) = reopening {
                let _failed = reopening.await;
            }
            let closed = whole.current().close().await;
            whole.finish().await;
            closed
        })
        .await
    }
}

/// Role subagents (#1141) run in the Claude Code running now; a stopped one took its own along.
#[async_trait(?Send)]
impl SessionSubagents for RestartingSession {
    fn tasks(&self) -> Vec<SubagentTask> {
        let current = self.whole.current();
        current
            .subagents()
            .map(|subagents| subagents.tasks())
            .unwrap_or_default()
    }

    async fn stop(&self, task_id: &str) -> Result<()> {
        let (whole, task_id) = (self.whole.clone(), task_id.to_owned());
        finish(async move {
            let now = whole.running().await?;
            let Some(subagents) = now.subagents() else {
                let what = format!("no role subagent {task_id} is running");
                return Err(whole.error(ErrorCode::RunState, &what));
            };
            subagents.stop(&task_id).await
        })
        .await
    }
}

struct RestartingCheckpoints {
    session_id: String,
    whole: Rc<Restarting>,
}

#[async_trait(?Send)]
impl FileCheckpoints for RestartingCheckpoints {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn observe(&self, listener: FileEditListener) -> Subscription {
        let whole = &self.whole;
        let id = whole.next_edits.replace(whole.next_edits.get() + 1);
        whole.edits.borrow_mut().push((id, listener));
        let whole = Rc::downgrade(whole);
        Subscription::new(move || {
            let removed = whole.upgrade().and_then(|whole| {
                let mut edits = whole.edits.borrow_mut();
                let at = edits.iter().position(|(own, _)| *own == id)?;
                Some(edits.remove(at))
            });
            drop(removed);
        })
    }

    async fn preview(&self, checkpoint: &str) -> Result<FileRewindPreview> {
        let (whole, checkpoint) = (self.whole.clone(), checkpoint.to_owned());
        finish(async move {
            let checkpoints = whole.checkpoints_of(&whole.running().await?)?;
            checkpoints.preview(&checkpoint).await
        })
        .await
    }

    async fn rewind(&self, checkpoint: &str) -> Result<FileRewindApplied> {
        let (whole, checkpoint) = (self.whole.clone(), checkpoint.to_owned());
        finish(async move {
            let checkpoints = whole.checkpoints_of(&whole.running().await?)?;
            checkpoints.rewind(&checkpoint).await
        })
        .await
    }
}
