//! `AsyncLocalStorage`: a value that follows a call through its awaits and into the tasks it
//! starts with [`spawn`], [`finish`](crate::finish) or [`Promise::spawn`](crate::Promise::spawn).
//!
//! `tokio::task_local!` stops at a spawned task. The TypeScript uses these values for authority
//! and for lock ownership, where a lost value would mean a refused or a repeated check.

use std::any::Any;
use std::cell::RefCell;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

type Values = Rc<Vec<(u64, Rc<dyn Any>)>>;

thread_local! {
    static CURRENT: RefCell<Values> = RefCell::default();
}

/// `new AsyncLocalStorage<T>()`. Each one has its own value.
pub struct AsyncLocal<T> {
    id: u64,
    value: PhantomData<fn() -> T>,
}

impl<T: 'static> AsyncLocal<T> {
    #[allow(clippy::new_without_default, reason = "two of these are never the same storage")]
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        AsyncLocal {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            value: PhantomData,
        }
    }

    /// `getStore()`.
    pub fn get(&self) -> Option<Rc<T>> {
        let found = CURRENT.with_borrow(|now| now.iter().find(|(id, _)| *id == self.id).map(|(_, v)| v.clone()));
        found?.downcast().ok()
    }

    fn with(&self, value: Rc<T>) -> Values {
        let mut values: Vec<_> =
            CURRENT.with_borrow(|now| now.iter().filter(|(id, _)| *id != self.id).cloned().collect());
        values.push((self.id, value));
        Rc::new(values)
    }

    /// `run(value, work)`: `work` and whatever it starts see `value`.
    pub fn run<F: Future>(&self, value: Rc<T>, work: F) -> Scoped<F> {
        Scoped {
            values: self.with(value),
            work: Box::pin(work),
        }
    }

    /// `run(value, work)` for work that is not async.
    pub fn run_sync<R>(&self, value: Rc<T>, work: impl FnOnce() -> R) -> R {
        let _restore = enter(self.with(value));
        work()
    }
}

struct Restore(Values);

fn enter(values: Values) -> Restore {
    Restore(CURRENT.replace(values))
}

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.set(std::mem::take(&mut self.0));
    }
}

/// A future that sees the values it was made with, wherever it is polled.
pub struct Scoped<F> {
    values: Values,
    work: Pin<Box<F>>,
}

impl<F: Future> Future for Scoped<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let _restore = enter(self.values.clone());
        self.work.as_mut().poll(cx)
    }
}

/// Bind `work` to the values current now: `AsyncResource.bind`, or what a listener needs when it
/// must run with the values of whoever added it.
pub fn bind<F: Future>(work: F) -> Scoped<F> {
    Scoped {
        values: CURRENT.with_borrow(Clone::clone),
        work: Box::pin(work),
    }
}

/// `tokio::task::spawn_local` that keeps the current values, as starting a promise does.
pub fn spawn<F: Future + 'static>(work: F) -> tokio::task::JoinHandle<F::Output> {
    tokio::task::spawn_local(bind(work))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn follows_awaits_and_spawned_work_but_not_the_caller() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let name = Rc::new(AsyncLocal::<&str>::new());
                let other = AsyncLocal::<&str>::new();
                let read = {
                    let name = name.clone();
                    move || name.get().map(|value| *value)
                };
                let inner = name.run(Rc::new("outer"), {
                    let (name, read) = (name.clone(), read.clone());
                    async move {
                        tokio::task::yield_now().await;
                        assert_eq!(read(), Some("outer"));
                        let spawned = crate::finish({
                            let read = read.clone();
                            async move {
                                tokio::task::yield_now().await;
                                read()
                            }
                        });
                        assert_eq!(spawned.await, Some("outer"));
                        assert_eq!(name.run(Rc::new("inner"), async { read() }).await, Some("inner"));
                        assert_eq!(name.run_sync(Rc::new("sync"), &read), Some("sync"));
                        read()
                    }
                });
                let (seen, outside) = futures_util::future::join(inner, async {
                    tokio::task::yield_now().await;
                    read()
                })
                .await;
                assert_eq!((seen, outside, other.get()), (Some("outer"), None, None));
            })
            .await;
    }
}
