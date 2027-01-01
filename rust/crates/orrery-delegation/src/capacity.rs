//! What this daemon knows of each remote daemon's session cap (#884), for the engine's slot queue.
//! From packages/daemon/src/delegation/capacity.ts.
//!
//! A remote's cap is its own `limits.maxAgentSessions`, as its `hello` reports it at each delegated
//! session open: absent is unlimited, and so is a remote too old to report slots. Until a remote has
//! answered once since this daemon started, its cap is taken to be 1, so the first session learns the
//! real one and a fan-out never opens more sessions than the remote allows before anybody knows the
//! limit.
//!
//! This only keeps one daemon from queuing past a remote's cap on its own side, where the wait shows on
//! the step. The remote enforces its cap itself, which is what bounds several parents sharing it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// A remote's cap once it has answered: a number, or unlimited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LearnedCap {
    pub cap: Option<i64>,
}

#[derive(Default)]
pub struct RemoteCapacity {
    known: RefCell<HashMap<String, LearnedCap>>,
    listener: RefCell<Option<Rc<dyn Fn()>>>,
}

impl RemoteCapacity {
    pub fn new() -> Self {
        RemoteCapacity::default()
    }

    /// Called whenever a learned cap changes, so the slot queue can look again.
    pub fn on_change(&self, listener: impl Fn() + 'static) {
        *self.listener.borrow_mut() = Some(Rc::new(listener));
    }

    /// The most sessions to open on the remote now, or `None` for no limit.
    pub fn cap(&self, remote_id: &str) -> Option<i64> {
        self.learned(remote_id).map_or(Some(1), |known| known.cap)
    }

    /// What this daemon has learned of a remote's cap, for showing (#1237): `None` until the remote has
    /// answered once. Unlike `cap`, it never reports the one session a remote is given before then as
    /// its cap.
    pub fn learned(&self, remote_id: &str) -> Option<LearnedCap> {
        self.known.borrow().get(remote_id).copied()
    }

    /// What a remote's `hello` said: its daemon-wide cap, or `None` for none.
    pub fn learn(&self, remote_id: &str, max_agent_sessions: Option<i64>) {
        let value = LearnedCap {
            cap: max_agent_sessions,
        };
        if self.known.borrow_mut().insert(remote_id.to_owned(), value) == Some(value) {
            return;
        }
        let listener = self.listener.borrow().clone();
        if let Some(listener) = listener {
            listener();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn takes_an_unknown_remotes_cap_as_1_until_its_hello_says_and_tells_the_queue_when_it_changes() {
        let capacity = RemoteCapacity::new();
        let changed = Rc::new(Cell::new(0));
        capacity.on_change({
            let changed = changed.clone();
            move || changed.set(changed.get() + 1)
        });
        // Not yet heard from: one session at a time, so the first open learns the real cap.
        assert_eq!(capacity.cap("box"), Some(1));
        assert_eq!(capacity.learned("box"), None);
        capacity.learn("box", Some(3));
        assert_eq!(capacity.cap("box"), Some(3));
        assert_eq!(changed.get(), 1);
        capacity.learn("box", Some(3));
        assert_eq!(changed.get(), 1);
        // No cap there (or a remote too old to report one): unlimited.
        capacity.learn("box", None);
        assert_eq!(capacity.cap("box"), None);
        assert_eq!(capacity.learned("box"), Some(LearnedCap { cap: None }));
        assert_eq!(changed.get(), 2);
        assert_eq!(capacity.cap("other"), Some(1));
    }
}
