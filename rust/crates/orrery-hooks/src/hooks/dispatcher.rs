//! Hooks (#1937, experimental flag `hooks`; docs/hooks.md "Durability, concurrency and limits"): the
//! observe hook dispatcher. It reads the lifecycle bus as one consumer (`hooks`), matches each
//! event against the hooks that apply to it, records a delivery per match in the hook journal, and
//! runs, folds and records each delivery. Observe hooks never block anything: the bus hands the
//! dispatcher an event only after its record is durable and never waits on it, and the dispatcher
//! waits on a hook only in that hook's own lane.
//!
//! **Journal before acting.** A delivery is opened in the journal (flushed) before anything runs
//! for it, and each attempt is started in the journal before its hook is launched; an attempt's end
//! is recorded after. Only a start this dispatcher newly wrote (`fresh`) launches the hook: a start
//! the journal already held is a replay: it launches nothing and changes nothing, leaving the
//! attempt to whoever recorded it. After a crash, `recover` finds each delivery still `running` (the
//! daemon stopped between launching and recording), records it `interrupted` and delivers it again with
//! the same `deliveryId` and `redelivery: true`: that is the one duplicate window, one redelivery
//! per crash, within the five attempts. A delivery left
//! `pending` is delivered again as it was. Each log the journal follows is then read back from past
//! its last delivery, so an event made durable before the crash but not yet matched is matched now;
//! opening is idempotent (the id is a function of hook and cursor), so reading back too much records
//! nothing twice.
//!
//! **Order and limits.** Deliveries of one hook for one run (or one plan, memory journal or the
//! daemon) are serial and in log order, a delivery waiting out its backoff included; everything
//! else runs in parallel, bounded by the runner's daemon-wide process slots. At most
//! `HOOK_DELIVERY_ATTEMPTS` (5) attempts, with backoff between them. A hook with `queuePerHook`
//! deliveries not yet final gets each new one recorded `skipped: backlog`, never dropped, and an
//! attention item.
//!
//! **What runs.** Each attempt re-resolves the hook (a removed or disabled one is skipped), asks the
//! trust store afresh (only a `trusted` answer, only its pinned copy and digest), and re-checks the
//! program and interpreter against every directory agents can write now (`launch`). The bytes a
//! hook gets are only ever `build_hook_envelope`'s: redacted by the run's redaction and bounded; a
//! bus event never leaves as it is.
//!
//! **What counts.** A command hook's answer is taken only through `require_accepted_completion`, and
//! that accepts the pid-namespace route's `verified` end (Linux) and the Job Object route's `observed`
//! one with `assurance: job` (Windows, #2073), which is recorded as that; a cgroup leaf's bare
//! `observed` is refused. A command delivery whose program started without an accepted end ends
//! `failed: completion-unverified`, never `succeeded`, and is not attempted again (a new attempt
//! would start another process whose end would not be accepted either); one that never
//! started ends with the runner's own reason, retried when that may pass (`spawn`, a slot wait's
//! `timeout`, `cancelled`).
//!
//! **`http` hooks (#1942)** go through the effect outbox (`HookHttpEffects`, given as `http_effects`;
//! without one they are `skipped: handler-unavailable` and nothing is sent). Each attempt is started
//! in the journal, then the runner checks the URL against `hooks.http.allowedUrls` as the scope holds
//! them now and reads the secrets, then the attempt's intent is made durable in the outbox, then the
//! hook's trust record is read again synchronously and must be the grant its launch saw (else nothing
//! is sent: `failed: untrusted`, final), and only then is the request made. Its one outcome goes to the
//! outbox before the journal records the attempt's end: `success` for a whole answer the event takes,
//! `failed` for one it does not or for a request that never left, `uncertain` when it may have reached
//! the receiver and no whole answer came back. An outcome that cannot be recorded breaks the lane, as a
//! journal write does, and recovery treats the attempt as interrupted. After a crash, `recover` reads
//! the outbox for each `running` http attempt: a recorded outcome settles or retries the delivery as it
//! says, with no request; an intent without one is recorded `uncertain` (`interrupted`) and the delivery
//! goes again under the same `deliveryId` (the `Orrery-Delivery` header) with `redelivery: true`, one
//! attempt per unknown outcome; no intent means nothing was sent, and it goes again the same way. A
//! delivery whose outbox cannot be read is left `running` and reported, never re-sent blind.
//!
//! **`mcp` and `orrery` hooks (#1943)** call a tool (`tools`). An `mcp` delivery goes through its
//! own effect outbox (`HookMcpEffects`, given as `mcp_effects`) exactly as an `http` one does: the
//! trusting principal's grant of the server is asked afresh, the intent is made durable, trust and
//! the grant are re-checked synchronously, and only then is the tool called; recovery reads that
//! outbox first. An `orrery` delivery has no outbox: its call is made as the trusting principal with
//! `via: { hook, delivery }`, and after a crash between the call and its record it is made once
//! more under the same delivery id, like a command hook. Without `mcp` or `orrery` settings, such
//! hooks are `skipped: handler-unavailable`.
//!
//! **What is recorded.** Fixed reason codes, attempt numbers, completion, exit code and duration;
//! never an envelope, stdout, stderr, a hook's reason or an error's message, so nothing a run or a
//! hook wrote reaches the journal or the problem reports.
//!
//! Constructed only with the flag on; with it off the constructor refuses.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{
    AbortController, Clock, ErrorCode, LocalBoxFuture, OrreryError, Promise, Result, Timeout, caught, iso_from_ms,
    system_clock,
};
use orrery_core::features::feature_enabled;
use orrery_core::hooks::{
    DeclaredHook, HOOK_EVENTS, HOOKS_FLAG, HOOKS_OFF_MESSAGE, HookCommandVariables, HookEventName, HookHandlerKind,
    HookMcpHandler, hook_handler_kind, is_hook_gate_event,
};
use orrery_js::{date, json};
use orrery_model::{HookHttpEffectOutcomeOutcome, HookMcpEffectOutcomeOutcome};
use orrery_store::{
    EffectState, HOOK_DELIVERY_ATTEMPTS, HOOK_JOURNAL_DAEMON_EVENTS, HookAttemptOutcome, HookAttemptOutcomeCompletion,
    HookDelivery, HookDeliveryHook, HookDeliveryOpen, HookDeliveryRetry, HookDeliverySettle, HookDeliveryState,
    HookFailureReason, HookJournal, HookJournalCursor, HookJournalCursorSource, HookJournalWrite,
    HookJournalWriteOptions, HookSkipReason, hook_journal_id,
};

use super::delivery_id::hook_delivery_id;
use super::envelope::{HookEnvelopeDelivery, HookEnvelopeScope};
use super::http::{
    HookEffectAttempt, HookHttpAttempt, HookHttpEffects, HookHttpInput, HookHttpSettings, hook_http_launch,
    hook_http_request, hook_http_retryable,
};
use super::launch::hook_launch;
use super::matching::hook_matches;
use super::setup::{HookCommandLaunch, HookSetup, HookWritableRoots, command_args, hook_seconds};
use super::tools::{
    HookMcpAttempt, HookMcpEffects, HookMcpRequest, HookMcpSettings, HookOrreryRequest, HookToolCallOptions,
    HookToolOutcome, hook_tool_input, hook_tool_launch, hook_tool_retryable, run_hook_mcp, run_hook_orrery,
};
use crate::hook_runner::{
    HookCommandOutcome, HookCommandResult, HookCompletion, HookHttpOptions, HookHttpSent, HookRunnerOptions,
    require_accepted_completion,
};
use crate::lifecycle::{
    LifecycleConsumer, LifecycleCursor, LifecycleDelivery, LifecycleEvent, LifecycleLog, LifecycleReplay,
    LifecycleSourceKind, RawLifecycleEvent, check_lifecycle_event, log_key,
};

/// What the daemon knows about one event's hooks.
#[derive(Clone)]
pub struct HookEventScope {
    /// The hooks the event can reach, in scope then declaration order: for an event in a run, those
    /// of the generation it was admitted under and its pinned workflow (`run_hooks`); otherwise the
    /// daemon's hooks of the active generation.
    pub hooks: Vec<DeclaredHook>,
    /// `hook_command_variables` of the configuration the hooks were loaded from.
    pub variables: HookCommandVariables,
    /// The run and step and the run's redaction, exactly when the event names a run.
    pub run: Option<HookEnvelopeScope>,
    /// `hooks.limits.queuePerHook`; `HOOK_CONFIG_DEFAULTS` when absent.
    pub queue_per_hook: Option<usize>,
    /// `hooks.http.allowedUrls` of the configuration the hooks were loaded from; nothing is allowed when absent.
    pub allowed_urls: Option<Vec<String>>,
}

/// The event's hooks and context; `None` when they cannot be found. Asked at open and at every attempt.
pub type HookEventScopes = Rc<dyn Fn(RawLifecycleEvent) -> LocalBoxFuture<'static, Result<Option<HookEventScope>>>>;

orrery_schema::string_enum! {
    pub enum HookDispatchProblemCode {
        ScopeUnavailable = "scope-unavailable",
        JournalWriteFailed = "journal-write-failed",
        RecoveryFailed = "recovery-failed",
        ReplayFailed = "replay-failed",
        /// The effect outbox of an `http` or `mcp` delivery could not be written or read (#1942).
        OutboxFailed = "outbox-failed",
    }
}

/// Something the dispatcher could not do, by fixed code and ids only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookDispatchProblem {
    pub code: HookDispatchProblemCode,
    pub journal_id: Option<String>,
    pub delivery_id: Option<String>,
    pub hook_ref: Option<String>,
}

impl HookDispatchProblem {
    fn of(code: HookDispatchProblemCode) -> Self {
        HookDispatchProblem {
            code,
            journal_id: None,
            delivery_id: None,
            hook_ref: None,
        }
    }

    fn at(code: HookDispatchProblemCode, journal_id: &str, delivery_id: &str, hook_ref: &str) -> Self {
        HookDispatchProblem {
            code,
            journal_id: Some(journal_id.to_owned()),
            delivery_id: Some(delivery_id.to_owned()),
            hook_ref: Some(hook_ref.to_owned()),
        }
    }
}

/// A hook whose deliveries are being skipped for backlog. Raised once until it drains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookBacklogAttention {
    pub hook_ref: String,
    pub queue_per_hook: usize,
}

/// A delivery that reached its final state, and its hook's handler kind when the dispatcher knew it.
#[derive(Debug, Clone, PartialEq)]
pub struct HookRan {
    pub delivery: HookDelivery,
    pub handler: Option<HookHandlerKind>,
}

/// Cancels what a `HookSchedule` set.
pub type HookScheduleCancel = Box<dyn FnOnce()>;
/// Calls the function it is given after that many milliseconds; returns how to cancel.
pub type HookSchedule = Rc<dyn Fn(u64, Box<dyn FnOnce()>) -> HookScheduleCancel>;

#[derive(Clone)]
pub struct HookDispatcherOptions {
    pub setup: HookSetup,
    pub journal: Rc<dyn HookJournal>,
    pub scope: HookEventScopes,
    pub writable_roots: HookWritableRoots,
    /// Every delivery of a durable log, as the bus replays it (`LifecycleBus::replay`).
    pub replay: LifecycleReplay,
    /// This daemon process's boot id: the key of its own records' cursors.
    pub boot_id: String,
    /// The effect outbox `http` deliveries go through (#1942). Without it no `http` delivery is sent:
    /// each is `skipped: handler-unavailable`.
    pub http_effects: Option<HookHttpEffects>,
    /// The effect outbox `mcp` deliveries go through (#1943). Without it, or without `setup.mcp`, no
    /// `mcp` delivery is called: `skipped: handler-unavailable`.
    pub mcp_effects: Option<HookMcpEffects>,
    pub clock: Option<Rc<dyn Clock>>,
    pub schedule: Option<HookSchedule>,
    /// The wait after a failed attempt (1-based), in ms.
    pub backoff_ms: Option<Rc<dyn Fn(i64) -> u64>>,
    pub attention: Option<Rc<dyn Fn(HookBacklogAttention)>>,
    pub problem: Option<Rc<dyn Fn(HookDispatchProblem)>>,
    /// Told once each delivery this dispatcher ends reaches its final state, by a write it made (a
    /// replayed one is not told again): the seam a daemon appends `hook.ran` to the run log through
    /// (#1938). Ids and fixed codes only, as the journal holds them.
    pub ran: Option<Rc<dyn Fn(HookRan)>>,
}

impl HookDispatcherOptions {
    pub fn new(
        setup: HookSetup,
        journal: Rc<dyn HookJournal>,
        scope: HookEventScopes,
        writable_roots: HookWritableRoots,
        replay: LifecycleReplay,
        boot_id: impl Into<String>,
    ) -> Self {
        HookDispatcherOptions {
            setup,
            journal,
            scope,
            writable_roots,
            replay,
            boot_id: boot_id.into(),
            http_effects: None,
            mcp_effects: None,
            clock: None,
            schedule: None,
            backoff_ms: None,
            attention: None,
            problem: None,
            ran: None,
        }
    }
}

/// The default backoff: 1, 4, 16 and 60 seconds.
pub fn hook_retry_backoff_ms(attempt: i64) -> u64 {
    let step = u32::try_from(attempt - 1).unwrap_or_default();
    4_u64.saturating_pow(step).saturating_mul(1_000).min(60_000)
}

const QUEUE_PER_HOOK_DEFAULT: usize = 1_000;

/// What judging a runner result says about the delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookJudged {
    Succeeded,
    Failed { reason: HookFailureReason, retry: bool },
}

/// The one place a command hook's result is read: through `require_accepted_completion`, only.
pub fn judge_hook_command_result(result: &HookCommandResult) -> HookJudged {
    let reason = |otherwise| {
        result
            .failure
            .map_or(otherwise, |failure| failure_reason(failure.as_str()))
    };
    let Ok(accepted) = require_accepted_completion(result.clone()) else {
        if result.completion == HookCompletion::NotStarted {
            let reason = reason(HookFailureReason::Refused);
            // A runner failure before anything started that a later attempt may get past.
            let retry = matches!(
                reason,
                HookFailureReason::Spawn | HookFailureReason::Timeout | HookFailureReason::Cancelled
            );
            return HookJudged::Failed { reason, retry };
        }
        // The program started and its end was not accepted: its answer, whatever it was, is not taken.
        return HookJudged::Failed {
            reason: HookFailureReason::CompletionUnverified,
            retry: false,
        };
    };
    if accepted.outcome == HookCommandOutcome::Ok {
        return HookJudged::Succeeded;
    }
    let reason = reason(HookFailureReason::DecisionInvalid);
    // A failure, its end accepted, that no later attempt changes.
    let last = matches!(reason, HookFailureReason::Refused | HookFailureReason::Secret);
    HookJudged::Failed { reason, retry: !last }
}

/// A runner's failure as the journal records it: every code of every runner is one.
pub(super) fn failure_reason(code: &str) -> HookFailureReason {
    HookFailureReason::parse(code).unwrap_or(HookFailureReason::HandlerError)
}

fn outcome_of(result: &HookCommandResult) -> HookAttemptOutcome {
    HookAttemptOutcome {
        completion: HookAttemptOutcomeCompletion::parse(result.completion.as_str()),
        assurance: result.assurance,
        exit_code: Some(result.exit_code.map(i64::from)),
        duration_ms: Some(result.duration_ms),
        http_status: None,
    }
}

struct Entry {
    journal_id: String,
    event: RawLifecycleEvent,
    lane: String,
    delivery: RefCell<HookDelivery>,
    /// Its hook's handler kind, once the dispatcher has seen the hook.
    handler: Cell<Option<HookHandlerKind>>,
}

impl Entry {
    fn problem(&self, code: HookDispatchProblemCode) -> HookDispatchProblem {
        let delivery = self.delivery.borrow();
        HookDispatchProblem::at(code, &self.journal_id, &delivery.delivery_id, &delivery.hook.r#ref)
    }
}

#[derive(Default)]
struct Lane {
    queue: VecDeque<Rc<Entry>>,
    busy: bool,
    waiting: bool,
    broken: bool,
}

#[derive(Debug, Clone, Copy)]
enum Step {
    Done,
    Wait(u64),
    /// The journal could not be written.
    Broken,
}

/// One attempt's end that was not a success.
struct FailedAttempt {
    reason: HookFailureReason,
    retry: bool,
    outcome: HookAttemptOutcome,
}

/// What recovery makes of an attempt that was still running.
enum Recovered {
    /// The outbox holds nothing of it.
    NotThere,
    /// The outbox held an outcome and the journal now records it.
    Settled,
    /// The outbox could not be read, so the delivery is left as it is.
    Unknown,
    /// The delivery goes again.
    Retry(Box<HookDelivery>),
}

/// An effect's one outcome, as recovery reads it.
struct EffectEnd {
    success: bool,
    reason: Option<HookFailureReason>,
    retryable: bool,
    outcome: HookAttemptOutcome,
    /// What a retry records of it.
    retried: Option<HookAttemptOutcome>,
}

/// Runs the owner's observe hooks. Clones share it.
#[derive(Clone)]
pub struct HookDispatcher(Rc<Inner>);

struct Inner {
    options: HookDispatcherOptions,
    clock: Rc<dyn Clock>,
    lanes: RefCell<HashMap<String, Lane>>,
    /// Deliveries queued, waiting or running in this process.
    known: RefCell<HashSet<String>>,
    /// Deliveries not yet final, per hook reference.
    open: RefCell<HashMap<String, usize>>,
    backlogged: RefCell<HashSet<String>>,
    inflight: RefCell<HashMap<u64, Promise<()>>>,
    cancels: RefCell<HashMap<u64, HookScheduleCancel>>,
    next_id: Cell<u64>,
    abort: AbortController,
    ready: RefCell<Promise<()>>,
    closed: Cell<bool>,
}

/// The bus consumer: every observe event.
struct Consumer(HookDispatcher);

#[async_trait(?Send)]
impl LifecycleConsumer for Consumer {
    fn name(&self) -> &str {
        "hooks"
    }

    fn names(&self) -> Option<Vec<HookEventName>> {
        Some(
            HOOK_EVENTS
                .iter()
                .copied()
                .filter(|name| !is_hook_gate_event(*name))
                .collect(),
        )
    }

    async fn deliver(&self, delivery: LifecycleDelivery) -> Result<()> {
        self.0.accept(delivery).await;
        Ok(())
    }
}

impl HookDispatcher {
    pub fn new(options: HookDispatcherOptions) -> Result<Self> {
        if !feature_enabled(HOOKS_FLAG) {
            return Err(OrreryError::new(ErrorCode::NotSupported, HOOKS_OFF_MESSAGE));
        }
        if options.boot_id.is_empty() {
            return Err(OrreryError::new(
                ErrorCode::Internal,
                "a hook dispatcher needs this process's boot id",
            ));
        }
        Ok(HookDispatcher(Rc::new(Inner {
            clock: options.clock.clone().unwrap_or_else(system_clock),
            options,
            lanes: RefCell::default(),
            known: RefCell::default(),
            open: RefCell::default(),
            backlogged: RefCell::default(),
            inflight: RefCell::default(),
            cancels: RefCell::default(),
            next_id: Cell::new(0),
            abort: AbortController::new(),
            ready: RefCell::new(Promise::resolved(())),
            closed: Cell::new(false),
        })))
    }

    /// The bus consumer: every observe event.
    pub fn consumer(&self) -> Rc<dyn LifecycleConsumer> {
        Rc::new(Consumer(self.clone()))
    }

    /// Match `delivery`'s event and open a delivery per hook it reaches; hooks run in their lanes.
    pub async fn accept(&self, delivery: LifecycleDelivery) {
        self.0.ready().await;
        self.0.accept_now(delivery).await;
    }

    /// After a restart: deliver again every delivery the journal holds that is not final (one still
    /// `running` is recorded `interrupted` first), then match what each followed log holds past its
    /// last delivery, and every delivery of `logs` (runs the caller knows were active). Live
    /// deliveries wait until this is done, so each lane keeps log order.
    pub fn recover(&self, logs: Vec<LifecycleLog>) -> Promise<()> {
        let inner = self.0.clone();
        let work = Promise::spawn(async move {
            if caught(inner.recover_now(logs)).await.is_err() {
                inner.report(HookDispatchProblem::of(HookDispatchProblemCode::RecoveryFailed));
            }
        });
        self.0.ready.replace(work.clone());
        work
    }

    /// Resolves once no attempt is in progress. Deliveries waiting out a backoff stay waiting.
    pub async fn settled(&self) {
        self.0.ready().await;
        loop {
            let work: Vec<Promise<()>> = self.0.inflight.borrow().values().cloned().collect();
            if work.is_empty() {
                return;
            }
            for attempt in work {
                attempt.await;
            }
        }
    }

    /// Stop: abort what runs, record what it returns, start nothing more. Pending deliveries stay in the journal.
    pub async fn close(&self) {
        if self.0.closed.replace(true) {
            return;
        }
        self.0
            .abort
            .abort(OrreryError::new(ErrorCode::Cancelled, "the daemon is stopping"));
        for (_, cancel) in self.0.cancels.take() {
            cancel();
        }
        self.settled().await;
    }
}

impl Inner {
    fn ready(&self) -> Promise<()> {
        self.ready.borrow().clone()
    }

    fn id(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }

    fn journal_cursor(&self, cursor: &LifecycleCursor) -> HookJournalCursor {
        let source = match cursor.source {
            LifecycleSourceKind::Run => HookJournalCursorSource::Run,
            LifecycleSourceKind::Plan => HookJournalCursorSource::Plan,
            LifecycleSourceKind::Memory => HookJournalCursorSource::Memory,
            LifecycleSourceKind::Daemon => HookJournalCursorSource::Daemon,
        };
        HookJournalCursor {
            source,
            key: match source {
                HookJournalCursorSource::Daemon => self.options.boot_id.clone(),
                _ => cursor.key.clone(),
            },
            seq: cursor.seq,
            index: cursor.index,
        }
    }

    async fn accept_now(self: &Rc<Self>, delivery: LifecycleDelivery) {
        if self.closed.get() {
            return;
        }
        let event = delivery.event;
        let cursor = self.journal_cursor(&delivery.cursor);
        let Ok(Some(scope)) = (self.options.scope)(event.clone()).await else {
            self.report(HookDispatchProblem::of(HookDispatchProblemCode::ScopeUnavailable));
            return;
        };
        let journal_id = hook_journal_id(cursor.source, &cursor.key);
        let queue_per_hook = scope.queue_per_hook.unwrap_or(QUEUE_PER_HOOK_DEFAULT);
        for hook in &scope.hooks {
            if !hook_matches(hook, event.name, &event.payload, scope.run.as_ref()) {
                continue;
            }
            let delivery_id = hook_delivery_id(&hook.r#ref, &cursor);
            if self.known.borrow().contains(&delivery_id) {
                continue;
            }
            let skipped = self.skip_at_open(hook, queue_per_hook);
            let open = HookDeliveryOpen {
                delivery_id: delivery_id.clone(),
                hook: HookDeliveryHook {
                    r#ref: hook.r#ref.clone(),
                    id: hook.definition.id.clone(),
                },
                event: event.name,
                cursor: cursor.clone(),
                run_id: event.run_id.clone(),
                step_run_id: event.step_run_id.clone(),
                lifecycle: None,
                skipped,
            };
            let written = match self.daemon_record(&cursor, &event) {
                Ok(lifecycle) => {
                    let open = HookDeliveryOpen { lifecycle, ..open };
                    let options = HookJournalWriteOptions::default();
                    self.options.journal.open(&journal_id, open, options).await
                }
                Err(error) => Err(error),
            };
            let Ok(HookJournalWrite { delivery, fresh }) = written else {
                let code = HookDispatchProblemCode::JournalWriteFailed;
                self.report(HookDispatchProblem::at(code, &journal_id, &delivery_id, &hook.r#ref));
                return;
            };
            let handler = Some(hook_handler_kind(&hook.definition));
            if delivery.state == HookDeliveryState::Pending {
                self.enqueue(Entry {
                    journal_id: journal_id.clone(),
                    event: event.clone(),
                    lane: lane_of(&hook.r#ref, &cursor),
                    delivery: RefCell::new(delivery),
                    handler: Cell::new(handler),
                });
            } else if fresh {
                self.told(delivery, handler);
            }
        }
    }

    /// A daemon record is kept whole: no log holds it to be read back from.
    fn daemon_record(
        &self,
        cursor: &HookJournalCursor,
        event: &LifecycleEvent,
    ) -> Result<Option<orrery_model::LifecycleEvent>> {
        if cursor.source != HookJournalCursorSource::Daemon {
            return Ok(None);
        }
        let record = json::from_value(event.to_json()).map_err(OrreryError::foreign)?;
        Ok(Some(record))
    }

    fn skip_at_open(&self, hook: &DeclaredHook, queue_per_hook: usize) -> Option<HookSkipReason> {
        if hook.definition.enabled == Some(false) {
            return Some(HookSkipReason::Disabled);
        }
        if !self.runs(hook) {
            return Some(HookSkipReason::HandlerUnavailable);
        }
        let open = self.open.borrow().get(&hook.r#ref).copied().unwrap_or_default();
        if open < queue_per_hook {
            return None;
        }
        let first = self.backlogged.borrow_mut().insert(hook.r#ref.clone());
        if first && let Some(attention) = &self.options.attention {
            attention(HookBacklogAttention {
                hook_ref: hook.r#ref.clone(),
                queue_per_hook,
            });
        }
        Some(HookSkipReason::Backlog)
    }

    /// The `mcp` settings and outbox, when this dispatcher was given both.
    fn mcp(&self) -> Option<(&HookMcpSettings, &HookMcpEffects)> {
        self.options.setup.mcp.as_ref().zip(self.options.mcp_effects.as_ref())
    }

    /// Whether this dispatcher was given what `hook`'s handler needs.
    fn runs(&self, hook: &DeclaredHook) -> bool {
        let definition = &hook.definition;
        definition.command.is_some()
            || (definition.http.is_some() && self.options.http_effects.is_some())
            || (definition.mcp.is_some() && self.mcp().is_some())
            || (definition.orrery.is_some() && self.options.setup.orrery.is_some())
    }

    fn enqueue(self: &Rc<Self>, entry: Entry) {
        let (delivery_id, hook_ref) = {
            let delivery = entry.delivery.borrow();
            (delivery.delivery_id.clone(), delivery.hook.r#ref.clone())
        };
        if !self.known.borrow_mut().insert(delivery_id) {
            return;
        }
        *self.open.borrow_mut().entry(hook_ref).or_default() += 1;
        let key = entry.lane.clone();
        let entry = Rc::new(entry);
        self.lanes
            .borrow_mut()
            .entry(key.clone())
            .or_default()
            .queue
            .push_back(entry);
        self.pump(&key);
    }

    fn release(&self, entry: &Entry) {
        let delivery = entry.delivery.borrow();
        // Final now: seeing its event again finds it final in the journal and queues nothing.
        self.known.borrow_mut().remove(&delivery.delivery_id);
        let hook_ref = &delivery.hook.r#ref;
        let mut open = self.open.borrow_mut();
        match open.get_mut(hook_ref) {
            Some(left) if *left > 1 => *left -= 1,
            _ => {
                open.remove(hook_ref);
            }
        }
        self.backlogged.borrow_mut().remove(hook_ref);
    }

    fn pump(self: &Rc<Self>, key: &str) {
        let entry = {
            let mut lanes = self.lanes.borrow_mut();
            let Some(lane) = lanes.get_mut(key) else {
                return;
            };
            if lane.busy || lane.waiting || lane.broken || self.closed.get() {
                return;
            }
            let Some(entry) = lane.queue.front().cloned() else {
                lanes.remove(key);
                return;
            };
            lane.busy = true;
            entry
        };
        let id = self.id();
        let inner = self.clone();
        let work = Promise::spawn(async move {
            // A bug that ends the step breaks its lane alone: `settled` and `close` still end.
            let step = caught(async { Ok(inner.step(&entry).await) }).await;
            let step = step.unwrap_or(Step::Broken);
            inner.stepped(&entry, step);
            inner.inflight.borrow_mut().remove(&id);
        });
        self.inflight.borrow_mut().insert(id, work);
    }

    /// Change a lane that is still there.
    fn with_lane(&self, key: &str, change: impl FnOnce(&mut Lane)) {
        if let Some(lane) = self.lanes.borrow_mut().get_mut(key) {
            change(lane);
        }
    }

    fn stepped(self: &Rc<Self>, entry: &Entry, step: Step) {
        let key = &entry.lane;
        self.with_lane(key, |lane| lane.busy = false);
        match step {
            Step::Done => {
                self.with_lane(key, |lane| {
                    lane.queue.pop_front();
                });
                self.release(entry);
                self.pump(key);
            }
            Step::Wait(ms) => {
                if self.closed.get() {
                    return;
                }
                self.with_lane(key, |lane| lane.waiting = true);
                let id = self.id();
                let (inner, lane) = (Rc::downgrade(self), key.clone());
                let wake = Box::new(move || {
                    let Some(inner) = inner.upgrade() else {
                        return;
                    };
                    let cancel = inner.cancels.borrow_mut().remove(&id);
                    inner.with_lane(&lane, |lane| lane.waiting = false);
                    inner.pump(&lane);
                    drop(cancel);
                });
                let cancel = match &self.options.schedule {
                    Some(schedule) => schedule(ms, wake),
                    None => default_schedule(ms, wake),
                };
                self.cancels.borrow_mut().insert(id, cancel);
            }
            // The journal could not be written: nothing more acts on this lane in this process.
            Step::Broken => self.with_lane(key, |lane| lane.broken = true),
        }
    }

    /// Take the outcome of a journal write and keep the delivery it returns; `None` when the write
    /// failed, which breaks the lane. The write is returned whole so a caller can tell a change this call
    /// made (`fresh`) from the replay of one the journal already held.
    fn recorded(&self, entry: &Entry, written: Result<HookJournalWrite>) -> Option<HookJournalWrite> {
        match written {
            Ok(written) => {
                entry.delivery.replace(written.delivery.clone());
                Some(written)
            }
            Err(_) => {
                self.report(entry.problem(HookDispatchProblemCode::JournalWriteFailed));
                None
            }
        }
    }

    async fn finish(&self, entry: &Entry, attempt: i64, settle: HookDeliverySettle) -> Step {
        let delivery_id = entry.delivery.borrow().delivery_id.clone();
        let options = HookJournalWriteOptions::default();
        let journal = &self.options.journal;
        let written = journal
            .settle(&entry.journal_id, &delivery_id, attempt, settle, options)
            .await;
        match self.recorded(entry, written) {
            Some(written) => {
                if written.fresh {
                    self.told(written.delivery, entry.handler.get());
                }
                Step::Done
            }
            None => Step::Broken,
        }
    }

    async fn fail(&self, entry: &Entry, attempt: i64, reason: HookFailureReason) -> Step {
        let outcome = None;
        self.finish(entry, attempt, HookDeliverySettle::Failed { reason, outcome })
            .await
    }

    async fn skip(&self, entry: &Entry, attempt: i64, reason: HookSkipReason) -> Step {
        self.finish(entry, attempt, HookDeliverySettle::Skipped { reason })
            .await
    }

    /// Journal before acting: the attempt is durable before its hook is launched, and only a start this
    /// call newly wrote launches it.
    ///
    /// The start of an attempt may be a replay: the journal already held it, so this call did not claim
    /// the attempt. It launches nothing and changes nothing: the fold it got back may describe a newer
    /// or still running attempt that another owner is finishing. That owner settles it, or crash
    /// recovery reconciles it after it has established ownership.
    async fn start(&self, entry: &Entry, delivery_id: &str, attempt: i64) -> std::result::Result<(), Step> {
        let options = HookJournalWriteOptions::default();
        let journal = &self.options.journal;
        let started = journal.start(&entry.journal_id, delivery_id, attempt, options).await;
        match self.recorded(entry, started) {
            Some(started) if started.fresh => Ok(()),
            Some(_) => Err(Step::Done),
            None => Err(Step::Broken),
        }
    }

    /// An attempt that ended without success: the delivery's end, or another attempt after a wait.
    async fn failed_attempt(&self, entry: &Entry, attempt: i64, failed: FailedAttempt) -> Step {
        let FailedAttempt { reason, retry, outcome } = failed;
        let outcome = Some(outcome);
        if !retry || attempt >= HOOK_DELIVERY_ATTEMPTS {
            return self
                .finish(entry, attempt, HookDeliverySettle::Failed { reason, outcome })
                .await;
        }
        let wait = match &self.options.backoff_ms {
            Some(backoff_ms) => backoff_ms(attempt),
            None => hook_retry_backoff_ms(attempt),
        };
        let at = self.clock.now() + i64::try_from(wait).unwrap_or_default();
        let retry = HookDeliveryRetry {
            reason,
            not_before: Some(iso_from_ms(at)),
            outcome,
        };
        let delivery_id = entry.delivery.borrow().delivery_id.clone();
        let options = HookJournalWriteOptions::default();
        let journal = &self.options.journal;
        let written = journal
            .retry(&entry.journal_id, &delivery_id, attempt, retry, options)
            .await;
        match self.recorded(entry, written) {
            Some(_) => Step::Wait(wait),
            None => Step::Broken,
        }
    }

    /// One attempt of the delivery at the head of its lane.
    async fn step(self: &Rc<Self>, entry: &Rc<Entry>) -> Step {
        let delivery = entry.delivery.borrow().clone();
        if delivery.state != HookDeliveryState::Pending {
            return Step::Done;
        }
        let now = self.clock.now();
        let not_before = delivery.not_before.as_deref().and_then(date::parse);
        if let Some(wait) = not_before
            .and_then(|at| u64::try_from(at - now).ok())
            .filter(|wait| *wait > 0)
        {
            return Step::Wait(wait);
        }
        let last = delivery.attempts;
        if last >= HOOK_DELIVERY_ATTEMPTS {
            let reason = delivery
                .reason
                .and_then(|reason| HookFailureReason::parse(reason.as_str()))
                .unwrap_or(HookFailureReason::Interrupted);
            return self.fail(entry, last, reason).await;
        }

        let Ok(Some(scope)) = (self.options.scope)(entry.event.clone()).await else {
            return self.fail(entry, last, HookFailureReason::ContextUnavailable).await;
        };
        let Some(hook) = scope.hooks.iter().find(|hook| hook.r#ref == delivery.hook.r#ref) else {
            return self.skip(entry, last, HookSkipReason::HookRemoved).await;
        };
        entry.handler.set(Some(hook_handler_kind(&hook.definition)));
        if hook.definition.enabled == Some(false) {
            return self.skip(entry, last, HookSkipReason::Disabled).await;
        }
        if hook.definition.http.is_some()
            && let Some(effects) = &self.options.http_effects
        {
            return self.step_http(entry, hook, &scope, effects).await;
        }
        if (hook.definition.mcp.is_some() && self.mcp().is_some())
            || (hook.definition.orrery.is_some() && self.options.setup.orrery.is_some())
        {
            return self.step_tool(entry, hook, &scope).await;
        }
        if hook.definition.command.is_none() {
            return self.skip(entry, last, HookSkipReason::HandlerUnavailable).await;
        }
        self.step_command(entry, hook, &scope).await
    }

    async fn step_command(self: &Rc<Self>, entry: &Rc<Entry>, hook: &DeclaredHook, scope: &HookEventScope) -> Step {
        let setup = &self.options.setup;
        let delivery = entry.delivery.borrow().clone();
        let last = delivery.attempts;
        let roots = async || (self.options.writable_roots)(entry.event.clone()).await;
        let launched = match hook_launch(hook, setup, &scope.variables, roots).await {
            Ok(launched) => launched,
            Err(refused) => return self.finish(entry, last, refused.settle()).await,
        };
        let attempt = last + 1;
        let envelope = match setup.envelope(hook, &entry.event, redelivered(&delivery, attempt), scope.run.clone()) {
            Ok(envelope) => envelope,
            Err(reason) => return self.fail(entry, last, reason).await,
        };
        let Ok(args) = command_args(hook, &scope.variables) else {
            return self.fail(entry, last, HookFailureReason::Refused).await;
        };
        if let Err(step) = self.start(entry, &delivery.delivery_id, attempt).await {
            return step;
        }

        let launch = HookCommandLaunch {
            event: &entry.event,
            delivery_id: delivery.delivery_id,
            launched,
            args,
            envelope,
            on_failure: None,
        };
        let options = HookRunnerOptions {
            signal: Some(self.abort.signal()),
            ..HookRunnerOptions::new(setup.slots.clone())
        };
        let Ok(result) = setup.run_command(setup.command_request(hook, launch), options).await else {
            return self.fail(entry, attempt, HookFailureReason::HandlerError).await;
        };
        let outcome = outcome_of(&result);
        match judge_hook_command_result(&result) {
            HookJudged::Succeeded => {
                self.finish(entry, attempt, HookDeliverySettle::Succeeded { outcome: Some(outcome) })
                    .await
            }
            HookJudged::Failed { reason, retry } => {
                let failed = FailedAttempt { reason, retry, outcome };
                self.failed_attempt(entry, attempt, failed).await
            }
        }
    }

    /// The runner's `before_send`: `intent` made durable, right before the request; `intended` says so.
    fn before_send(
        self: &Rc<Self>,
        entry: &Rc<Entry>,
        intended: &Rc<Cell<bool>>,
        intent: impl Fn() -> LocalBoxFuture<'static, Result<()>> + 'static,
    ) -> Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>> {
        let (inner, entry, intended) = (self.clone(), entry.clone(), intended.clone());
        Rc::new(move || {
            let (inner, entry, intended) = (inner.clone(), entry.clone(), intended.clone());
            let intent = intent();
            Box::pin(async move {
                if let Err(error) = intent.await {
                    inner.report(entry.problem(HookDispatchProblemCode::OutboxFailed));
                    return Err(error);
                }
                intended.set(true);
                Ok(())
            })
        })
    }

    /// One attempt of an `http` hook's delivery, through the effect outbox (#1942).
    async fn step_http(
        self: &Rc<Self>,
        entry: &Rc<Entry>,
        hook: &DeclaredHook,
        scope: &HookEventScope,
        effects: &HookHttpEffects,
    ) -> Step {
        let setup = &self.options.setup;
        let delivery = entry.delivery.borrow().clone();
        let last = delivery.attempts;
        let launch = match hook_http_launch(hook, &setup.trust, &scope.variables).await {
            Ok(launch) => launch,
            Err(refused) => return self.finish(entry, last, refused.settle()).await,
        };
        let attempt = last + 1;
        let envelope = match setup.envelope(hook, &entry.event, redelivered(&delivery, attempt), scope.run.clone()) {
            Ok(envelope) => envelope,
            Err(reason) => return self.fail(entry, last, reason).await,
        };

        // Journal before acting, as for a command hook; then the outbox's intent, right before the request.
        if let Err(step) = self.start(entry, &delivery.delivery_id, attempt).await {
            return step;
        }
        let effect = HookHttpAttempt {
            attempt: HookEffectAttempt {
                journal_id: entry.journal_id.clone(),
                delivery_id: delivery.delivery_id.clone(),
                attempt,
            },
            hook_ref: hook.r#ref.clone(),
            event: entry.event.name,
        };
        let input = HookHttpInput {
            event: entry.event.name,
            delivery_id: delivery.delivery_id,
            envelope: envelope.clone(),
            timeout_seconds: hook_seconds(hook, entry.event.name),
            allowed_urls: scope.allowed_urls.as_deref(),
        };
        let intended = Rc::new(Cell::new(false));
        let options = HookHttpOptions {
            secrets: setup.secrets.clone(),
            signal: Some(self.abort.signal()),
            // Bound to the trust the launch saw, at the outbound boundary: after the intent, with no
            // await before the request. A refusal there sends nothing and is `untrusted`, final.
            confirm_trust: Some(launch.confirm_trust),
            before_send: Some(self.before_send(entry, &intended, {
                let (effects, effect, envelope) = (effects.clone(), effect.clone(), Rc::new(envelope));
                move || {
                    let (effects, effect, envelope) = (effects.clone(), effect.clone(), envelope.clone());
                    Box::pin(async move { effects.intent(&effect, &envelope).await })
                }
            })),
            ..HookHttpOptions::default()
        };
        let result = match hook_http_request(hook, input) {
            Ok(request) => HookHttpSettings::post(setup.http.as_ref(), request, options).await,
            Err(error) => Err(error),
        };
        let Ok(result) = result else {
            // The runner failed. If the intent was recorded, nothing says whether the request left: the
            // lane breaks with the attempt `running`, and recovery records it uncertain and sends again.
            if intended.get() {
                return Step::Broken;
            }
            return self.fail(entry, attempt, HookFailureReason::HandlerError).await;
        };
        if intended.get() && effects.outcome(&effect.attempt, &result).await.is_err() {
            self.report(entry.problem(HookDispatchProblemCode::OutboxFailed));
            return Step::Broken;
        }
        let outcome = HookAttemptOutcome {
            duration_ms: Some(result.duration_ms),
            http_status: result.http_status.map(i64::from),
            ..HookAttemptOutcome::default()
        };
        if result.sent == HookHttpSent::Answered
            && matches!(result.outcome, HookCommandOutcome::Ok | HookCommandOutcome::Blocked)
        {
            return self
                .finish(entry, attempt, HookDeliverySettle::Succeeded { outcome: Some(outcome) })
                .await;
        }
        let failure = result.failure.map(|failure| failure_reason(failure.as_str()));
        let reason = failure.unwrap_or(HookFailureReason::HandlerError);
        let retry = hook_http_retryable(reason);
        let failed = FailedAttempt { reason, retry, outcome };
        self.failed_attempt(entry, attempt, failed).await
    }

    /// One attempt of an `mcp` or `orrery` hook's delivery (#1943). Trust afresh and bound to its grant;
    /// the template from the envelope; journal before acting; for `mcp`, the outbox's intent right
    /// before the call and one outcome after it.
    async fn step_tool(self: &Rc<Self>, entry: &Rc<Entry>, hook: &DeclaredHook, scope: &HookEventScope) -> Step {
        let setup = &self.options.setup;
        let delivery = entry.delivery.borrow().clone();
        let last = delivery.attempts;
        let launch = match hook_tool_launch(hook, &setup.trust, &scope.variables).await {
            Ok(launch) => launch,
            Err(refused) => return self.finish(entry, last, refused.settle()).await,
        };
        let attempt = last + 1;
        let redelivery = redelivered(&delivery, attempt);
        let built = match hook_tool_input(hook, &entry.event, setup, redelivery, scope.run.clone()) {
            Ok(built) => built,
            Err(reason) => return self.fail(entry, last, reason).await,
        };
        if let Err(step) = self.start(entry, &delivery.delivery_id, attempt).await {
            return step;
        }

        let timeout_seconds = hook_seconds(hook, entry.event.name);
        let intended = Rc::new(Cell::new(false));
        let mut options = HookToolCallOptions {
            confirm_trust: launch.confirm_trust,
            before_send: None,
            signal: Some(self.abort.signal()),
        };
        let mcp = hook.definition.mcp.as_ref().zip(self.mcp());
        let result = if let Some((HookMcpHandler { server, tool, .. }, (settings, effects))) = mcp {
            let effect = HookMcpAttempt {
                attempt: HookEffectAttempt {
                    journal_id: entry.journal_id.clone(),
                    delivery_id: delivery.delivery_id.clone(),
                    attempt,
                },
                hook_ref: hook.r#ref.clone(),
                event: entry.event.name,
                server: server.clone(),
                tool: tool.clone(),
            };
            options.before_send = Some(self.before_send(entry, &intended, {
                let (effects, effect, input) = (effects.clone(), effect.clone(), Rc::new(built.input.clone()));
                move || {
                    let (effects, effect, input) = (effects.clone(), effect.clone(), input.clone());
                    Box::pin(async move { effects.intent(&effect, &input).await })
                }
            }));
            let request = HookMcpRequest {
                hook_ref: hook.r#ref.clone(),
                event: entry.event.name,
                delivery_id: delivery.delivery_id,
                server: server.clone(),
                tool: tool.clone(),
                input: built.input,
                principal_id: launch.principal_id,
                server_definition: launch.server_definition,
                run_id: entry.event.run_id.clone(),
                timeout_seconds,
            };
            let result = run_hook_mcp(request, settings, options).await;
            if intended.get() && effects.outcome(&effect.attempt, &result).await.is_err() {
                self.report(entry.problem(HookDispatchProblemCode::OutboxFailed));
                return Step::Broken;
            }
            result
        } else if let Some((orrery, settings)) = hook.definition.orrery.as_ref().zip(setup.orrery.as_ref()) {
            let request = HookOrreryRequest {
                hook_ref: hook.r#ref.clone(),
                event: entry.event.name,
                delivery_id: delivery.delivery_id,
                tool: orrery.tool.clone(),
                input: built.input,
                target: built.target,
                run_id: entry.event.run_id.clone(),
                principal_id: launch.principal_id,
                timeout_seconds,
            };
            run_hook_orrery(request, settings, options).await
        } else {
            return self.fail(entry, attempt, HookFailureReason::HandlerError).await;
        };
        let outcome = HookAttemptOutcome {
            duration_ms: Some(result.duration_ms),
            ..HookAttemptOutcome::default()
        };
        if result.outcome == HookToolOutcome::Ok {
            return self
                .finish(entry, attempt, HookDeliverySettle::Succeeded { outcome: Some(outcome) })
                .await;
        }
        let failure = result.failure.map(|failure| failure_reason(failure.as_str()));
        let reason = failure.unwrap_or(HookFailureReason::HandlerError);
        let retry = hook_tool_retryable(reason);
        let failed = FailedAttempt { reason, retry, outcome };
        self.failed_attempt(entry, attempt, failed).await
    }

    /// What the `http` outbox holds of an attempt: nothing, an intent alone (now recorded `uncertain`), or
    /// its outcome.
    async fn http_effect(effects: &HookHttpEffects, attempt: &HookEffectAttempt) -> Result<Option<Option<EffectEnd>>> {
        let Some(view) = effects.view(attempt).await? else {
            return Ok(None);
        };
        let Some(end) = view.outcome else {
            if view.state == EffectState::Pending {
                effects.interrupted(attempt).await?;
            }
            return Ok(Some(None));
        };
        let reason = end.reason.map(|reason| failure_reason(reason.as_str()));
        let outcome = HookAttemptOutcome {
            http_status: end.http_status,
            ..HookAttemptOutcome::default()
        };
        Ok(Some(Some(EffectEnd {
            success: end.outcome == HookHttpEffectOutcomeOutcome::Success,
            reason,
            retryable: hook_http_retryable(reason.unwrap_or(HookFailureReason::Interrupted)),
            retried: Some(outcome.clone()),
            outcome,
        })))
    }

    /// `http_effect`, of the `mcp` outbox.
    async fn mcp_effect(effects: &HookMcpEffects, attempt: &HookEffectAttempt) -> Result<Option<Option<EffectEnd>>> {
        let Some(view) = effects.view(attempt).await? else {
            return Ok(None);
        };
        let Some(end) = view.outcome else {
            if view.state == EffectState::Pending {
                effects.interrupted(attempt).await?;
            }
            return Ok(Some(None));
        };
        let reason = end.reason.map(|reason| failure_reason(reason.as_str()));
        Ok(Some(Some(EffectEnd {
            success: end.outcome == HookMcpEffectOutcomeOutcome::Success,
            reason,
            retryable: hook_tool_retryable(reason.unwrap_or(HookFailureReason::Interrupted)),
            outcome: HookAttemptOutcome::default(),
            retried: None,
        })))
    }

    /// After a crash, an attempt still `running` whose effect an outbox may hold: its outcome settles or
    /// retries the delivery, with no request; an intent with no outcome (now recorded `uncertain`) goes
    /// again under the same delivery id, once for this attempt, since nothing says the receiver has it.
    async fn recover_effect(
        &self,
        journal_id: &str,
        delivery: &HookDelivery,
        effect: Result<Option<Option<EffectEnd>>>,
        handler: HookHandlerKind,
    ) -> Result<Recovered> {
        let Ok(effect) = effect else {
            let code = HookDispatchProblemCode::OutboxFailed;
            let (delivery_id, hook_ref) = (&delivery.delivery_id, &delivery.hook.r#ref);
            self.report(HookDispatchProblem::at(code, journal_id, delivery_id, hook_ref));
            return Ok(Recovered::Unknown);
        };
        let Some(end) = effect else {
            return Ok(Recovered::NotThere);
        };
        let Some(end) = end else {
            let interrupted = self
                .retry_recovered(journal_id, delivery, HookFailureReason::Interrupted, None)
                .await?;
            return Ok(Recovered::Retry(Box::new(interrupted)));
        };
        let reason = end.reason.unwrap_or(HookFailureReason::Interrupted);
        let settle = if end.success {
            HookDeliverySettle::Succeeded {
                outcome: Some(end.outcome),
            }
        } else if !end.retryable || delivery.attempts >= HOOK_DELIVERY_ATTEMPTS {
            let outcome = Some(end.outcome);
            HookDeliverySettle::Failed { reason, outcome }
        } else {
            let retried = self.retry_recovered(journal_id, delivery, reason, end.retried).await?;
            return Ok(Recovered::Retry(Box::new(retried)));
        };
        self.settle_recovered(journal_id, delivery, settle, Some(handler))
            .await?;
        Ok(Recovered::Settled)
    }

    async fn retry_recovered(
        &self,
        journal_id: &str,
        delivery: &HookDelivery,
        reason: HookFailureReason,
        outcome: Option<HookAttemptOutcome>,
    ) -> Result<HookDelivery> {
        let retry = HookDeliveryRetry {
            reason,
            not_before: None,
            outcome,
        };
        let options = HookJournalWriteOptions::default();
        let journal = &self.options.journal;
        let written = journal
            .retry(journal_id, &delivery.delivery_id, delivery.attempts, retry, options)
            .await?;
        Ok(written.delivery)
    }

    async fn settle_recovered(
        &self,
        journal_id: &str,
        delivery: &HookDelivery,
        settle: HookDeliverySettle,
        handler: Option<HookHandlerKind>,
    ) -> Result<()> {
        let options = HookJournalWriteOptions::default();
        let journal = &self.options.journal;
        let written = journal
            .settle(journal_id, &delivery.delivery_id, delivery.attempts, settle, options)
            .await?;
        if written.fresh {
            self.told(written.delivery, handler);
        }
        Ok(())
    }

    /// A delivery the journal holds as `running`: what becomes of it, or `None` when it is not to run.
    async fn recover_running(&self, journal_id: &str, delivery: HookDelivery) -> Result<Option<HookDelivery>> {
        let attempt = HookEffectAttempt {
            journal_id: journal_id.to_owned(),
            delivery_id: delivery.delivery_id.clone(),
            attempt: delivery.attempts,
        };
        let mcp = match self.mcp() {
            Some((_, effects)) => {
                let effect = Self::mcp_effect(effects, &attempt).await;
                self.recover_effect(journal_id, &delivery, effect, HookHandlerKind::Mcp)
                    .await?
            }
            None => Recovered::NotThere,
        };
        // An http attempt's effect says whether it was answered (#1942); a command's has none.
        let recovered = match (mcp, &self.options.http_effects) {
            (Recovered::NotThere, Some(effects)) => {
                let effect = Self::http_effect(effects, &attempt).await;
                self.recover_effect(journal_id, &delivery, effect, HookHandlerKind::Http)
                    .await?
            }
            (mcp, _) => mcp,
        };
        match recovered {
            Recovered::Settled | Recovered::Unknown => Ok(None),
            Recovered::Retry(delivery) => Ok(Some(*delivery)),
            Recovered::NotThere => {
                let reason = HookFailureReason::Interrupted;
                self.retry_recovered(journal_id, &delivery, reason, None)
                    .await
                    .map(Some)
            }
        }
    }

    async fn recover_now(self: &Rc<Self>, logs: Vec<LifecycleLog>) -> Result<()> {
        let journal = &self.options.journal;
        let mut replays = Replays {
            inner: self,
            read: HashMap::new(),
        };
        let mut followed: IndexMap<String, (LifecycleLog, (i64, i64))> = IndexMap::new();
        for journal_id in journal.list().await? {
            for found in journal.deliveries(&journal_id).await? {
                let cursor = found.cursor.clone();
                let log = durable_log(&cursor);
                if let Some(log) = &log {
                    let at = (cursor.seq, cursor.index);
                    let after = &mut followed.entry(log_key(log)).or_insert_with(|| (log.clone(), at)).1;
                    *after = at.max(*after);
                }
                let delivery = match found.state {
                    HookDeliveryState::Pending => found,
                    HookDeliveryState::Running => match self.recover_running(&journal_id, found).await? {
                        Some(delivery) => delivery,
                        None => continue,
                    },
                    _ => continue,
                };
                let Some(event) = replays.event_of(&delivery, log.as_ref()).await else {
                    let settle = HookDeliverySettle::Failed {
                        reason: HookFailureReason::EventUnavailable,
                        outcome: None,
                    };
                    self.settle_recovered(&journal_id, &delivery, settle, None).await?;
                    continue;
                };
                self.enqueue(Entry {
                    journal_id: journal_id.clone(),
                    event,
                    lane: lane_of(&delivery.hook.r#ref, &cursor),
                    delivery: RefCell::new(delivery),
                    handler: Cell::new(None),
                });
            }
        }
        // What each followed log, and each named log, holds that the journal has not matched yet.
        for (log, after) in followed.values() {
            for delivery in replays.read_back(log).await.iter() {
                if (delivery.cursor.seq, delivery.cursor.index) > *after {
                    self.accept_now(delivery.clone()).await;
                }
            }
        }
        for log in &logs {
            if followed.contains_key(&log_key(log)) {
                continue;
            }
            for delivery in replays.read_back(log).await.iter() {
                self.accept_now(delivery.clone()).await;
            }
        }
        Ok(())
    }

    fn told(&self, delivery: HookDelivery, handler: Option<HookHandlerKind>) {
        if let Some(ran) = &self.options.ran {
            ran(HookRan { delivery, handler });
        }
    }

    fn report(&self, problem: HookDispatchProblem) {
        if let Some(report) = &self.options.problem {
            report(problem);
        }
    }
}

/// The logs a recovery reads back, each once.
struct Replays<'a> {
    inner: &'a Rc<Inner>,
    read: HashMap<String, Rc<Vec<LifecycleDelivery>>>,
}

impl Replays<'_> {
    /// `log`'s deliveries; none when it cannot be read back.
    async fn read_back(&mut self, log: &LifecycleLog) -> Rc<Vec<LifecycleDelivery>> {
        let key = log_key(log);
        if let Some(read) = self.read.get(&key) {
            return read.clone();
        }
        let read = (self.inner.options.replay)(log.clone()).await.unwrap_or_else(|_| {
            let code = HookDispatchProblemCode::ReplayFailed;
            self.inner.report(HookDispatchProblem::of(code));
            Vec::new()
        });
        let read = Rc::new(read);
        self.read.insert(key, read.clone());
        read
    }

    /// The event a delivery is of: from its log, or for a daemon record from the journal itself.
    async fn event_of(&mut self, delivery: &HookDelivery, log: Option<&LifecycleLog>) -> Option<RawLifecycleEvent> {
        let Some(log) = log else {
            let event = LifecycleEvent::from_json(&json::to_value(delivery.lifecycle.as_ref()?))?;
            return HOOK_JOURNAL_DAEMON_EVENTS
                .contains(&event.name)
                .then(|| check_lifecycle_event(event))?;
        };
        let at = (delivery.cursor.seq, delivery.cursor.index);
        let read = self.read_back(log).await;
        let found = read.iter().find(|found| (found.cursor.seq, found.cursor.index) == at);
        found.map(|found| found.event.clone())
    }
}

/// The log a journal cursor walks; none for `daemon`, which is not durable.
fn durable_log(cursor: &HookJournalCursor) -> Option<LifecycleLog> {
    let source = match cursor.source {
        HookJournalCursorSource::Run => LifecycleSourceKind::Run,
        HookJournalCursorSource::Plan => LifecycleSourceKind::Plan,
        HookJournalCursorSource::Memory => LifecycleSourceKind::Memory,
        HookJournalCursorSource::Daemon => return None,
    };
    Some(LifecycleLog {
        source,
        key: cursor.key.clone(),
    })
}

fn redelivered(delivery: &HookDelivery, attempt: i64) -> HookEnvelopeDelivery {
    HookEnvelopeDelivery {
        id: delivery.delivery_id.clone(),
        redelivery: attempt > 1,
    }
}

/// One hook's lane in one log: deliveries in it run one at a time, in log order.
fn lane_of(hook_ref: &str, cursor: &HookJournalCursor) -> String {
    format!("{hook_ref}\u{0}{}\u{0}{}", cursor.source, cursor.key)
}

fn default_schedule(delay_ms: u64, wake: Box<dyn FnOnce()>) -> HookScheduleCancel {
    let timer = Timeout::new(delay_ms, wake);
    Box::new(move || drop(timer))
}
