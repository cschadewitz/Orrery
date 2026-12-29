//! `AbortController` and `AbortSignal`, with their reasons.
//!
//! A signal belongs to the daemon's one thread. Blocking work takes its data, not a signal.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use crate::error::{OrreryError, ThrownKind};
use crate::in_order::InOrder;

/// `signal.reason`.
#[derive(Clone, Debug)]
pub enum AbortReason {
    /// `abort()` with no reason: a DOMException named `AbortError`.
    Default,
    /// `AbortSignal.timeout`: a DOMException named `TimeoutError`.
    Timeout,
    /// `abort("text")`.
    Text(Rc<str>),
    /// `abort(error)`.
    Error(OrreryError),
}

impl AbortReason {
    /// `String(reason)`.
    pub fn to_js_string(&self) -> String {
        match self {
            AbortReason::Default => "AbortError: This operation was aborted".to_owned(),
            AbortReason::Timeout => "TimeoutError: The operation was aborted due to timeout".to_owned(),
            AbortReason::Text(text) => text.to_string(),
            AbortReason::Error(error) => error.to_js_string(),
        }
    }

    /// `throw reason`.
    pub fn to_error(&self) -> OrreryError {
        match self {
            AbortReason::Default => OrreryError::plain("This operation was aborted").attach(self.kind()),
            AbortReason::Timeout => OrreryError::plain("The operation was aborted due to timeout").attach(self.kind()),
            AbortReason::Text(text) => OrreryError::thrown(ThrownKind::String, text),
            AbortReason::Error(error) => error.clone(),
        }
    }

    fn kind(&self) -> AbortName {
        if matches!(self, AbortReason::Timeout) {
            AbortName::TimeoutError
        } else {
            AbortName::AbortError
        }
    }
}

/// Attached to the error of a reason that was a DOMException: its `name`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbortName {
    AbortError,
    TimeoutError,
}

impl From<&str> for AbortReason {
    fn from(text: &str) -> Self {
        AbortReason::Text(text.into())
    }
}
impl From<String> for AbortReason {
    fn from(text: String) -> Self {
        AbortReason::Text(text.into())
    }
}
impl From<OrreryError> for AbortReason {
    fn from(error: OrreryError) -> Self {
        AbortReason::Error(error)
    }
}
impl From<Option<AbortReason>> for AbortReason {
    fn from(reason: Option<AbortReason>) -> Self {
        reason.unwrap_or(AbortReason::Default)
    }
}

type Listener = Box<dyn FnOnce(&AbortReason)>;

#[derive(Default)]
struct State {
    reason: RefCell<Option<AbortReason>>,
    /// In the order they were added, which is the order they run in.
    listeners: RefCell<VecDeque<(u64, Listener)>>,
    next: Cell<u64>,
    /// Signals made by `any` that follow this one.
    dependents: RefCell<InOrder<Weak<State>>>,
    /// For a signal made by `any`: what it follows, and its key there.
    sources: RefCell<Vec<(Rc<State>, u64)>>,
    /// For a signal made by `timeout`: stops the timer with the last holder.
    timer: RefCell<Option<tokio::task::AbortHandle>>,
}

impl State {
    fn abort(self: &Rc<Self>, reason: AbortReason) {
        // Every follower is aborted before any listener runs, so a listener never sees a
        // combined signal that lags behind its source.
        let mut aborted = Vec::new();
        self.mark(&reason, &mut aborted);
        for state in aborted {
            // One at a time: a listener may remove one that has yet to run.
            while let Some((_, listener)) = state.next_listener() {
                listener(&reason);
            }
        }
    }

    fn mark(self: &Rc<Self>, reason: &AbortReason, aborted: &mut Vec<Rc<State>>) {
        if self.reason.borrow().is_some() {
            return;
        }
        *self.reason.borrow_mut() = Some(reason.clone());
        aborted.push(self.clone());
        let dependents: Vec<_> = self.dependents.borrow().iter().filter_map(Weak::upgrade).collect();
        for dependent in dependents {
            dependent.mark(reason, aborted);
        }
    }

    fn next_listener(&self) -> Option<(u64, Listener)> {
        self.listeners.borrow_mut().pop_front()
    }

    fn remove(&self, id: u64) {
        let mut listeners = self.listeners.borrow_mut();
        if let Some(at) = listeners.iter().position(|(own, _)| *own == id) {
            let removed = listeners.remove(at);
            drop(listeners);
            drop(removed);
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        for (source, key) in self.sources.take() {
            source.dependents.borrow_mut().remove(key);
        }
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
    }
}

/// `AbortController`.
#[derive(Clone, Default)]
pub struct AbortController {
    state: Rc<State>,
}

impl AbortController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn signal(&self) -> AbortSignal {
        AbortSignal {
            state: self.state.clone(),
        }
    }

    /// Abort with a reason. Listeners run now, before this returns. A second abort does nothing.
    pub fn abort(&self, reason: impl Into<AbortReason>) {
        self.state.abort(reason.into());
    }

    /// `abort()`.
    pub fn abort_default(&self) {
        self.state.abort(AbortReason::Default);
    }
}

/// `AbortSignal`. Clones are the same signal.
#[derive(Clone)]
pub struct AbortSignal {
    state: Rc<State>,
}

impl AbortSignal {
    /// A signal nothing will abort, for a caller that has none to give.
    pub fn never() -> Self {
        AbortSignal { state: Rc::default() }
    }

    /// `AbortSignal.abort(reason)`.
    pub fn aborted_with(reason: impl Into<AbortReason>) -> Self {
        let controller = AbortController::new();
        controller.abort(reason);
        controller.signal()
    }

    /// `AbortSignal.any(signals)`.
    pub fn any<'a>(signals: impl IntoIterator<Item = &'a AbortSignal>) -> Self {
        let signals: Vec<_> = signals.into_iter().collect();
        if let Some(reason) = signals.iter().find_map(|signal| signal.reason()) {
            return Self::aborted_with(reason);
        }
        let state = Rc::new(State::default());
        for signal in signals {
            let key = signal.state.dependents.borrow_mut().add(Rc::downgrade(&state));
            state.sources.borrow_mut().push((signal.state.clone(), key));
        }
        AbortSignal { state }
    }

    /// `AbortSignal.timeout(ms)`. As in Node, a time past what a timer holds (about 25 days) ends after
    /// one millisecond. Past `u32::MAX` milliseconds Node refuses the number: that is the caller's to do.
    pub fn timeout(after: Duration) -> Self {
        const LONGEST: Duration = Duration::from_millis(i32::MAX as u64);
        let after = if after > LONGEST {
            Duration::from_millis(1)
        } else {
            after
        };
        let state = Rc::new(State::default());
        let weak = Rc::downgrade(&state);
        let timer = tokio::task::spawn_local(async move {
            tokio::time::sleep(after).await;
            if let Some(state) = weak.upgrade() {
                state.abort(AbortReason::Timeout);
            }
        });
        *state.timer.borrow_mut() = Some(timer.abort_handle());
        AbortSignal { state }
    }

    pub fn aborted(&self) -> bool {
        self.state.reason.borrow().is_some()
    }

    /// `signal.reason`, or `None` while it is not aborted.
    pub fn reason(&self) -> Option<AbortReason> {
        self.state.reason.borrow().clone()
    }

    /// `signal.throwIfAborted()`.
    pub fn check(&self) -> Result<(), OrreryError> {
        match self.reason() {
            Some(reason) => Err(reason.to_error()),
            None => Ok(()),
        }
    }

    /// `addEventListener("abort", listener, { once: true })`. As in JavaScript, a listener added
    /// after the abort never runs: check `aborted()` first. Dropping the guard removes it.
    #[must_use = "dropping the guard removes the listener"]
    pub fn on_abort(&self, listener: impl FnOnce(&AbortReason) + 'static) -> AbortListener {
        let id = self.state.next.replace(self.state.next.get() + 1);
        if !self.aborted() {
            self.state.listeners.borrow_mut().push_back((id, Box::new(listener)));
        }
        AbortListener {
            state: self.state.clone(),
            id,
        }
    }

    /// Resolves with the reason once the signal is aborted, at once if it already is.
    pub fn wait(&self) -> Aborted {
        Aborted {
            signal: self.clone(),
            waiting: None,
        }
    }

    /// Wait for `work`, or for the abort, whichever is first. `work` is dropped when the abort
    /// wins, so pass a handle to work that must finish, such as a write.
    pub async fn race<T>(&self, work: impl Future<Output = T>) -> Result<T, AbortReason> {
        tokio::select! {
            biased;
            reason = self.wait() => Err(reason),
            value = work => Ok(value),
        }
    }

    pub fn same_as(&self, other: &AbortSignal) -> bool {
        Rc::ptr_eq(&self.state, &other.state)
    }
}

impl fmt::Debug for AbortSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AbortSignal").field("reason", &self.reason()).finish()
    }
}

impl fmt::Debug for AbortController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.signal().fmt(f)
    }
}

/// Keeps an abort listener registered. Dropping it is `removeEventListener`.
pub struct AbortListener {
    state: Rc<State>,
    id: u64,
}

impl Drop for AbortListener {
    fn drop(&mut self) {
        self.state.remove(self.id);
    }
}

/// See [`AbortSignal::wait`].
pub struct Aborted {
    signal: AbortSignal,
    waiting: Option<(Rc<RefCell<Option<std::task::Waker>>>, AbortListener)>,
}

impl Future for Aborted {
    type Output = AbortReason;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<AbortReason> {
        if let Some(reason) = self.signal.reason() {
            self.waiting = None;
            return Poll::Ready(reason);
        }
        if let Some((waker, _)) = &self.waiting {
            waker.replace(Some(cx.waker().clone()));
            return Poll::Pending;
        }
        let waker = Rc::new(RefCell::new(Some(cx.waker().clone())));
        let listener = self.signal.on_abort({
            let waker = waker.clone();
            move |_| {
                if let Some(waker) = waker.take() {
                    waker.wake();
                }
            }
        });
        self.waiting = Some((waker, listener));
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error_code::ErrorCode;

    fn log() -> (Rc<RefCell<Vec<String>>>, impl Fn(&str) -> Box<dyn FnOnce(&AbortReason)>) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let make = {
            let seen = seen.clone();
            move |name: &str| {
                let (seen, name) = (seen.clone(), name.to_owned());
                Box::new(move |reason: &AbortReason| {
                    seen.borrow_mut().push(format!("{name}: {}", reason.to_js_string()));
                }) as Box<dyn FnOnce(&AbortReason)>
            }
        };
        (seen, make)
    }

    #[test]
    fn runs_listeners_in_order_during_the_abort_and_only_once() {
        let (seen, listener) = log();
        let controller = AbortController::new();
        let signal = controller.signal();
        let _a = signal.on_abort(listener("a"));
        let b = signal.on_abort(listener("b"));
        let _c = signal.on_abort(listener("c"));
        drop(b);
        controller.abort("stop");
        controller.abort("again");
        let _late = signal.on_abort(listener("late"));
        assert_eq!(*seen.borrow(), ["a: stop", "c: stop"]);
        assert_eq!(signal.reason().unwrap().to_js_string(), "stop");
    }

    #[test]
    fn a_listener_that_an_earlier_one_removes_does_not_run() {
        let (seen, listener) = log();
        let controller = AbortController::new();
        let signal = controller.signal();
        let second = Rc::new(RefCell::new(None));
        let _first = signal.on_abort({
            let second = second.clone();
            move |_| drop(second.take())
        });
        *second.borrow_mut() = Some(signal.on_abort(listener("second")));
        let _third = signal.on_abort(listener("third"));
        controller.abort("stop");
        assert_eq!(*seen.borrow(), ["third: stop"]);
    }

    #[test]
    fn a_combined_signal_follows_its_sources_before_any_listener_runs() {
        let one = AbortController::new();
        let two = AbortController::new();
        let any = AbortSignal::any([&one.signal(), &two.signal()]);
        let nested = AbortSignal::any([&any]);
        let seen = Rc::new(Cell::new(false));
        let _guard = two.signal().on_abort({
            let (nested, seen) = (nested.clone(), seen.clone());
            move |_| seen.set(nested.aborted())
        });
        two.abort(OrreryError::new(ErrorCode::Cancelled, "lost"));
        assert!(seen.get());
        assert_eq!(nested.reason().unwrap().to_js_string(), "OrreryError: lost");
        assert!(nested.check().unwrap_err().is(ErrorCode::Cancelled));
        assert!(!one.signal().aborted());
    }

    #[test]
    fn combined_signals_are_told_in_the_order_they_were_made() {
        let source = AbortController::new();
        let told = Rc::new(RefCell::new(Vec::new()));
        let follow = |name: &'static str| {
            let signal = AbortSignal::any([&source.signal()]);
            let told = told.clone();
            let listener = signal.on_abort(move |_| told.borrow_mut().push(name));
            (signal, listener)
        };
        let dropped = follow("one that is gone");
        let _first = follow("first");
        drop(dropped);
        let _second = follow("second");
        source.abort_default();
        assert_eq!(*told.borrow(), ["first", "second"]);
    }

    #[test]
    fn a_dropped_combined_signal_leaves_nothing_behind() {
        let source = AbortController::new();
        for _ in 0..3 {
            drop(AbortSignal::any([&source.signal()]));
        }
        assert!(source.state.dependents.borrow().is_empty());
        let kept = AbortSignal::any([&source.signal()]);
        let (seen, listener) = log();
        let guard = kept.on_abort(listener("guard keeps it"));
        drop(kept);
        source.abort_default();
        drop(guard);
        assert_eq!(
            *seen.borrow(),
            ["guard keeps it: AbortError: This operation was aborted"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn waits_races_and_times_out() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let signal = AbortSignal::timeout(Duration::from_millis(50));
                assert!(signal.race(tokio::time::sleep(Duration::from_millis(10))).await.is_ok());
                let reason = signal.race(std::future::pending::<()>()).await.unwrap_err();
                let error = reason.to_error();
                assert_eq!(error.message(), "The operation was aborted due to timeout");
                assert_eq!(error.attached::<AbortName>(), Some(&AbortName::TimeoutError));
                assert!(AbortSignal::any([&signal]).aborted());
            })
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_timeout_no_timer_holds_ends_at_once() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let longest = Duration::from_millis(i32::MAX as u64);
                let (held, over) = (
                    AbortSignal::timeout(longest),
                    AbortSignal::timeout(longest + Duration::from_millis(1)),
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
                assert_eq!((held.aborted(), over.aborted()), (false, true));
                tokio::time::sleep(longest).await;
                assert!(held.aborted());
            })
            .await;
    }
}
