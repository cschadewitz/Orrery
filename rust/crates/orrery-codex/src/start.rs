//! Starting work the way JavaScript does.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use orrery_base::Promise;

/// Call an async function without waiting for it. Its first stretch, up to where it first waits,
/// runs before this returns, as in JavaScript, where a caller can rely on what that stretch did:
/// an ask is registered before the next line from Codex is read, a request is written before the
/// next one. The rest runs as its own task, whether or not the promise is kept.
pub(crate) fn start<T: 'static>(work: impl Future<Output = T> + 'static) -> Promise<T> {
    let mut work: Pin<Box<dyn Future<Output = T>>> = Box::pin(work);
    // The task below polls again as soon as it runs, so a wake-up lost here loses nothing.
    match work.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => Promise::resolved(value),
        Poll::Pending => Promise::spawn(work),
    }
}

/// `await` of something that is already there. JavaScript goes on with it only once what runs now has
/// returned, such as the reader handing on every line of a chunk; Rust would go on at once. It is
/// before any timer, input or `next_turn`, and those that wait together go on in order.
pub(crate) async fn microtask() {
    let _ = orrery_base::spawn(async {}).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[tokio::test(start_paused = true)]
    async fn runs_up_to_the_first_wait_at_once_and_the_rest_by_itself() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let seen = Rc::new(RefCell::new(Vec::new()));
                let work = |seen: Rc<RefCell<Vec<&'static str>>>| async move {
                    seen.borrow_mut().push("called");
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    seen.borrow_mut().push("waited");
                    7
                };
                let promise = start(work(seen.clone()));
                seen.borrow_mut().push("caller goes on");
                drop(start(work(seen.clone())));
                assert_eq!(promise.await, 7);
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                assert_eq!(
                    *seen.borrow(),
                    ["called", "caller goes on", "called", "waited", "waited"]
                );
                assert_eq!(start(async { 1 }).peek(), Some(1));
            })
            .await;
    }

    #[tokio::test]
    async fn a_microtask_waits_for_what_runs_now_and_for_nothing_else() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let seen = Rc::new(RefCell::new(Vec::new()));
                let say = |said: &'static str| seen.borrow_mut().push(said);
                let waits = |said: &'static str, immediate: bool| {
                    let seen = seen.clone();
                    start(async move {
                        if immediate {
                            orrery_base::next_turn().await;
                        } else {
                            microtask().await;
                        }
                        seen.borrow_mut().push(said);
                    })
                };
                let all = [waits("immediate", true), waits("first", false), waits("second", false)];
                say("now");
                for one in all {
                    one.await;
                }
                assert_eq!(*seen.borrow(), ["now", "first", "second", "immediate"]);
            })
            .await;
    }
}
