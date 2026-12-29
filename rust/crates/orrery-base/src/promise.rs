//! Promises: work that runs whether or not anyone waits for it, with a result many may wait for.

use std::cell::RefCell;
use std::fmt;
use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use crate::error::{OrreryError, Result};
use crate::in_order::InOrder;

struct State<T> {
    value: Option<T>,
    /// Of those who wait, in the order that they began to.
    wakers: InOrder<Waker>,
}

/// A result that arrives once. Clones wait for the same one, and it can be awaited again after it
/// has arrived. A promise that can fail holds a `Result`.
pub struct Promise<T> {
    state: Rc<RefCell<State<T>>>,
    waiting: Option<u64>,
}

/// Settles a [`Promise`]: `Promise.withResolvers()`. If every resolver is dropped unsettled, the
/// promise stays pending for ever, as in JavaScript.
pub struct Resolver<T> {
    state: Rc<RefCell<State<T>>>,
}

impl<T> Promise<T> {
    pub fn with_resolver() -> (Promise<T>, Resolver<T>) {
        let state = Rc::new(RefCell::new(State {
            value: None,
            wakers: InOrder::default(),
        }));
        (
            Promise {
                state: state.clone(),
                waiting: None,
            },
            Resolver { state },
        )
    }

    /// `Promise.resolve(value)`.
    pub fn resolved(value: T) -> Promise<T> {
        let (promise, resolver) = Self::with_resolver();
        resolver.resolve(value);
        promise
    }

    pub fn is_settled(&self) -> bool {
        self.state.borrow().value.is_some()
    }
}

impl<T: 'static> Promise<T> {
    /// Start `work` now, as its own task. It runs to its end even if this promise is dropped.
    /// A panic in it leaves the promise pending and is reported by the runtime.
    pub fn spawn(work: impl Future<Output = T> + 'static) -> Promise<T> {
        let (promise, resolver) = Self::with_resolver();
        crate::async_local::spawn(async move { resolver.resolve(work.await) });
        promise
    }

    /// Call an async function as JavaScript does: `work` runs now, up to its first wait, and the rest
    /// as its own task, whether or not anyone waits for the promise.
    pub fn start(work: impl Future<Output = T> + 'static) -> Promise<T> {
        let (promise, resolver) = Self::with_resolver();
        let work = async move { resolver.resolve(work.await) };
        let mut work = Box::pin(crate::async_local::bind(work));
        // The task polls it again at once, so what this first poll waits for cannot be missed.
        if work.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending() {
            tokio::task::spawn_local(work);
        }
        promise
    }
}

impl<T: Clone> Promise<T> {
    /// The value if it has arrived.
    pub fn peek(&self) -> Option<T> {
        self.state.borrow().value.clone()
    }
}

impl<T> Resolver<T> {
    /// Settle the promise. The first call wins; later ones do nothing.
    pub fn resolve(&self, value: T) {
        let mut state = self.state.borrow_mut();
        if state.value.is_some() {
            return;
        }
        state.value = Some(value);
        let wakers = state.wakers.take();
        drop(state);
        for waker in wakers {
            waker.wake();
        }
    }

    pub fn is_settled(&self) -> bool {
        self.state.borrow().value.is_some()
    }

    pub fn promise(&self) -> Promise<T> {
        Promise {
            state: self.state.clone(),
            waiting: None,
        }
    }
}

impl<T> Clone for Resolver<T> {
    fn clone(&self) -> Self {
        Resolver {
            state: self.state.clone(),
        }
    }
}

impl<T> Clone for Promise<T> {
    fn clone(&self) -> Self {
        Promise {
            state: self.state.clone(),
            waiting: None,
        }
    }
}

impl<T> Drop for Promise<T> {
    fn drop(&mut self) {
        if let Some(key) = self.waiting.take() {
            self.state.borrow_mut().wakers.remove(key);
        }
    }
}

impl<T: Clone> Future for Promise<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let state = self.state.clone();
        let mut state = state.borrow_mut();
        if let Some(value) = &state.value {
            return Poll::Ready(value.clone());
        }
        match self.waiting.and_then(|key| state.wakers.get_mut(key)) {
            Some(waker) => waker.clone_from(cx.waker()),
            None => self.waiting = Some(state.wakers.add(cx.waker().clone())),
        }
        Poll::Pending
    }
}

impl<T> fmt::Debug for Promise<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.is_settled() {
            "Promise(settled)"
        } else {
            "Promise(pending)"
        })
    }
}

/// Run `work` and wait for it: now, up to its first wait, and the rest as its own task. If the caller
/// is dropped, the work still finishes: this is what a plain `await` of a call means in JavaScript,
/// and what a store write, a request handler or a cleanup needs.
pub async fn finish<T: 'static>(work: impl Future<Output = T> + 'static) -> T {
    let mut work = Box::pin(crate::async_local::bind(work));
    // The task polls it again at once, so what this first poll waits for cannot be missed.
    if let Poll::Ready(value) = work.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        return value;
    }
    match tokio::task::spawn_local(work).await {
        Ok(value) => value,
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        // Only a runtime that is shutting down cancels a task nobody aborted.
        Err(_) => std::future::pending().await,
    }
}

/// Run `work`, and give a panic in it back as an error. A panic is a bug in Orrery; where JavaScript
/// throws, the caller hears of the bug, and what waits for the work does not wait for ever.
pub async fn caught<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    let mut work = pin!(work);
    poll_fn(|cx| {
        catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(cx))).unwrap_or_else(|panic| {
            let said = panic.downcast_ref::<String>().map(String::as_str);
            let said = said.or_else(|| panic.downcast_ref::<&str>().copied());
            let message = format!("a bug in Orrery: {}", said.unwrap_or("it panicked"));
            Poll::Ready(Err(OrreryError::plain(message)))
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::time::Duration;

    async fn local<T>(work: impl Future<Output = T>) -> T {
        tokio::task::LocalSet::new().run_until(work).await
    }

    #[tokio::test]
    async fn many_wait_for_one_result_and_later_ones_get_it_too() {
        local(async {
            let (promise, resolver) = Promise::with_resolver();
            let waiting = tokio::task::spawn_local(futures_util::future::join(promise.clone(), promise.clone()));
            tokio::task::yield_now().await;
            resolver.resolve(1);
            resolver.resolve(2);
            assert_eq!(waiting.await.unwrap(), (1, 1));
            assert_eq!(promise.clone().await, 1);
            assert_eq!(promise.peek(), Some(1));
        })
        .await;
    }

    #[tokio::test]
    async fn who_waits_longest_goes_on_first() {
        local(async {
            let (promise, resolver) = Promise::with_resolver();
            let went = Rc::new(RefCell::new(Vec::new()));
            let wait = |name: &'static str| {
                let (promise, went) = (promise.clone(), went.clone());
                tokio::task::spawn_local(async move {
                    promise.await;
                    went.borrow_mut().push(name);
                })
            };
            let gives_up = wait("one that gives up");
            let first = wait("first");
            tokio::task::yield_now().await;
            gives_up.abort();
            assert!(gives_up.await.is_err());
            let second = wait("second");
            tokio::task::yield_now().await;
            resolver.resolve(());
            second.await.unwrap();
            first.await.unwrap();
            assert_eq!(*went.borrow(), ["first", "second"]);
        })
        .await;
    }

    #[tokio::test]
    async fn a_panic_is_an_error_to_who_waits() {
        assert_eq!(caught(async { Ok(1) }).await.unwrap(), 1);
        let bug = caught(async {
            tokio::task::yield_now().await;
            if true {
                panic!("no {}", "step");
            }
            Ok(())
        });
        assert_eq!(bug.await.unwrap_err().message(), "a bug in Orrery: no step");
    }

    #[tokio::test(start_paused = true)]
    async fn work_finishes_after_its_caller_has_gone() {
        local(async {
            let done = Rc::new(Cell::new(0));
            let work = |done: Rc<Cell<i32>>| async move {
                tokio::time::sleep(Duration::from_millis(5)).await;
                done.set(done.get() + 1);
            };
            assert!(
                tokio::time::timeout(Duration::from_millis(1), finish(work(done.clone())))
                    .await
                    .is_err()
            );
            drop(Promise::spawn(work(done.clone())));
            tokio::time::sleep(Duration::from_millis(10)).await;
            assert_eq!(done.get(), 2);
        })
        .await;
    }

    #[tokio::test]
    async fn started_work_runs_at_once_up_to_its_first_wait() {
        local(async {
            let log = Rc::new(RefCell::new(Vec::new()));
            let own = log.clone();
            let promise = Promise::start(async move {
                own.borrow_mut().push("first");
                tokio::task::yield_now().await;
                own.borrow_mut().push("rest");
                7
            });
            log.borrow_mut().push("caller");
            assert_eq!(promise.await, 7);
            assert_eq!(*log.borrow(), ["first", "caller", "rest"]);
            assert_eq!(Promise::start(async { 1 }).peek(), Some(1));
        })
        .await;
    }

    #[tokio::test]
    async fn a_waiter_that_gave_up_leaves_nothing_behind() {
        let (promise, _resolver) = Promise::<()>::with_resolver();
        let mut one = Box::pin(promise.clone());
        assert!(futures_util::poll!(one.as_mut()).is_pending());
        drop(one);
        assert!(promise.state.borrow().wakers.is_empty());
    }
}
