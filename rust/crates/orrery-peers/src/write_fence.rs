//! A call's write fence (#1855; experimental flag `peer-collaboration`): authority that must still
//! hold at the durable write itself, not only when the call started or when its answer is released.
//!
//! A route that runs a peer tool call on someone's authority (the stdio shim's session token, and
//! the turn it was captured in) runs the call inside [`with_peer_write_fence`]. `JournalPeerService`
//! then checks the fence under the journal's lock, beside the run's lease fence, just before every
//! event the call causes is written. A fence that fails refuses the write: nothing is appended, even
//! when the call passed every check before it and its write was already queued.
//!
//! What a write sets off that is not the call's own (change listeners, waiters woken in other
//! sessions) runs [`outside_peer_write_fence`], so another participant's work is never held to this
//! call's authority.

use std::future::Future;
use std::rc::Rc;
use std::sync::LazyLock;

use orrery_base::AsyncLocal;
pub use orrery_store::WriteGuard;

/// `None`: outside any fence, inside work that has one.
static CURRENT: LazyLock<AsyncLocal<Option<WriteGuard>>> = LazyLock::new(AsyncLocal::new);

/// Run `work` with `fence` checked under the journal's lock before every peer event it causes to
/// be written. `fence` fails to refuse. Nested fences all hold.
pub async fn with_peer_write_fence<T>(fence: WriteGuard, work: impl Future<Output = T>) -> T {
    let both = match peer_write_fence() {
        Some(outer) => Rc::new(move || {
            outer()?;
            fence()
        }),
        None => fence,
    };
    CURRENT.run(Rc::new(Some(both)), work).await
}

/// The fence of the call this code runs for, if any.
pub fn peer_write_fence() -> Option<WriteGuard> {
    CURRENT.get().and_then(|fence| (*fence).clone())
}

/// Run `work` outside any call's fence: for work a write sets off that is not that call's own.
pub fn outside_peer_write_fence<R>(work: impl FnOnce() -> R) -> R {
    CURRENT.run_sync(Rc::new(None), work)
}
