//! Tool-call telemetry from the Claude Agent SDK route's in-process `PreToolUse` hook (#1123), handed to
//! the engine the way a native hook's spool is (#1000): the same v1 lines, fitted to the same line limit
//! and checked against the same schema, the same per-session line limit, and the same `attach` / `drain`
//! / `finish` the engine already reads a spool through.
//!
//! The hook runs in the daemon, so there is no file and nothing the agent could write to: a line is kept
//! in memory until the next drain. As with a spool, lines drained before a consumer is attached are
//! dropped, a consumer's failure drops that drain's lines, and `record` never fails, so recording can
//! never change an answer.
//!
//! Telemetry is optional, so it never holds a session open: `finish` settles within its timeout even
//! while a consumer has not answered. Once it has settled, nothing more is handed to the consumer, so no
//! later write reaches a closed scope; what was still waiting is counted as dropped. A consumer call
//! already under way when it settles is its own.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::Promise;
use orrery_contracts::agents::{HookTelemetryConsumer, HookTelemetryDrainReport, HookTelemetrySource};
use orrery_guards::hook_telemetry::{HOOK_TELEMETRY_SESSION_LINES, fit_hook_telemetry_line};
use orrery_js::json;
use orrery_model::{HOOK_TELEMETRY_LINE_SCHEMA, HookTelemetryLine};

/// How long `finish` waits for the last lines to be kept before it gives up on them.
pub const IN_PROCESS_TELEMETRY_FINISH: Duration = Duration::from_secs(2);

/// A session's lines on their way to the engine. Clones are the same source.
#[derive(Clone)]
pub struct InProcessHookTelemetry(Rc<Source>);

struct Source {
    finish_timeout: Duration,
    consumer: RefCell<Option<HookTelemetryConsumer>>,
    pending: RefCell<Vec<HookTelemetryLine>>,
    /// Lines handed to a consumer call that has not answered yet.
    in_flight: Cell<usize>,
    rejected: Cell<i64>,
    dropped: Cell<i64>,
    kept: Cell<usize>,
    /// Set when `finish` is asked for: nothing is recorded after it.
    ended: Cell<bool>,
    /// Set once `finish` has settled: no consumer is called after it.
    closed: Cell<bool>,
    /// The drain that runs, or the last one that did. Each waits for the one before it.
    last: RefCell<Promise<HookTelemetryDrainReport>>,
    finished: RefCell<Option<Promise<HookTelemetryDrainReport>>>,
}

impl Default for InProcessHookTelemetry {
    fn default() -> Self {
        Self::new(IN_PROCESS_TELEMETRY_FINISH)
    }
}

impl InProcessHookTelemetry {
    pub fn new(finish_timeout: Duration) -> Self {
        Self(Rc::new(Source {
            finish_timeout,
            consumer: RefCell::default(),
            pending: RefCell::default(),
            in_flight: Cell::default(),
            rejected: Cell::default(),
            dropped: Cell::default(),
            kept: Cell::default(),
            ended: Cell::default(),
            closed: Cell::default(),
            last: RefCell::new(Promise::resolved(HookTelemetryDrainReport::default())),
            finished: RefCell::default(),
        }))
    }

    /// The hook's side: one line per decided call. Never fails; ignored once finished.
    pub fn record(&self, line: HookTelemetryLine) {
        let source = &self.0;
        if source.ended.get() {
            return;
        }
        let valid = fit_hook_telemetry_line(line).and_then(|line| {
            HOOK_TELEMETRY_LINE_SCHEMA
                .read::<HookTelemetryLine>(&json::to_value(&line))
                .ok()
        });
        match valid {
            None => add(&source.rejected, 1),
            Some(_) if source.kept.get() >= HOOK_TELEMETRY_SESSION_LINES => add(&source.dropped, 1),
            Some(line) => {
                source.kept.set(source.kept.get() + 1);
                source.pending.borrow_mut().push(line);
            }
        }
    }

    /// One drain after those before it. It goes on to its end whether or not anybody waits.
    fn serialized(&self) -> Promise<HookTelemetryDrainReport> {
        let source = Rc::clone(&self.0);
        let before = source.last.borrow().clone();
        let next = Promise::spawn(async move {
            before.await;
            source.once().await
        });
        self.0.last.replace(next.clone());
        next
    }
}

#[async_trait(?Send)]
impl HookTelemetrySource for InProcessHookTelemetry {
    fn attach(&self, consumer: HookTelemetryConsumer) {
        self.0.consumer.replace(Some(consumer));
    }

    async fn drain(&self) -> HookTelemetryDrainReport {
        let finished = self.0.finished.borrow().clone();
        finished.unwrap_or_else(|| self.serialized()).await
    }

    async fn finish(&self) -> HookTelemetryDrainReport {
        self.0.ended.set(true);
        let finished = self.0.finished.borrow().clone();
        let finished = finished.unwrap_or_else(|| {
            let (source, last) = (Rc::clone(&self.0), self.serialized());
            let finished = Promise::spawn(async move { source.finish(last).await });
            self.0.finished.replace(Some(finished.clone()));
            finished
        });
        finished.await
    }
}

impl Source {
    async fn once(&self) -> HookTelemetryDrainReport {
        let mut report = HookTelemetryDrainReport {
            accepted: 0,
            rejected: self.rejected.take(),
            dropped: self.dropped.take(),
            refused: None,
        };
        let lines = self.pending.take();
        if lines.is_empty() {
            return report;
        }
        let count = lines.len();
        let consumer = self.consumer.borrow().clone().filter(|_| !self.closed.get());
        let kept = match consumer {
            Some(consumer) => {
                self.in_flight.set(count);
                let kept = consumer(lines).await.is_ok();
                self.in_flight.set(0);
                kept
            }
            None => false,
        };
        if kept {
            report.accepted = count as i64;
        } else {
            report.dropped += count as i64;
        }
        report
    }

    async fn finish(&self, last: Promise<HookTelemetryDrainReport>) -> HookTelemetryDrainReport {
        let report = tokio::time::timeout(self.finish_timeout, last).await;
        let report = report.unwrap_or_else(|_| {
            // Still waiting on the consumer: what was not handed over yet is given up.
            let left = self.pending.take().len() + self.in_flight.get();
            HookTelemetryDrainReport {
                accepted: 0,
                rejected: 0,
                dropped: left as i64,
                refused: Some("the consumer did not answer in time".to_owned()),
            }
        });
        self.closed.set(true);
        self.consumer.replace(None);
        report
    }
}

fn add(count: &Cell<i64>, more: i64) {
    count.set(count.get() + more);
}
