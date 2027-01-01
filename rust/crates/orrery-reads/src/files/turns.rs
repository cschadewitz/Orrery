//! One piece of work at a time for each key (#2545). From packages/daemon/src/files/workspace.ts.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::Promise;

/// One piece of work at a time for each key. A call that comes while one is under way does not take its
/// answer, which may be older than the call: it shares the next one with all that come meanwhile.
///
/// The work is a task of its own, so it goes on for the others when one of its callers goes away.
pub struct Turns<T>(Rc<RefCell<HashMap<String, Rc<Turn<T>>>>>);

struct Turn<T> {
    now: Promise<T>,
    next: OnceCell<Promise<T>>,
}

impl<T> Clone for Turns<T> {
    fn clone(&self) -> Self {
        Turns(self.0.clone())
    }
}

impl<T> Default for Turns<T> {
    fn default() -> Self {
        Turns(Rc::default())
    }
}

impl<T: Clone + 'static> Turns<T> {
    pub fn run<W: Future<Output = T> + 'static>(&self, key: &str, work: impl FnOnce() -> W + 'static) -> Promise<T> {
        let Some(turn) = self.0.borrow().get(key).cloned() else {
            return self.start(key, work());
        };
        let next = || {
            let (turns, key, now) = (self.clone(), key.to_owned(), turn.now.clone());
            Promise::spawn(async move {
                now.await;
                turns.start(&key, work()).await
            })
        };
        turn.next.get_or_init(next).clone()
    }

    fn start(&self, key: &str, work: impl Future<Output = T> + 'static) -> Promise<T> {
        let (running, own) = (self.0.clone(), key.to_owned());
        let now = Promise::spawn(async move {
            let result = work.await;
            // Whoever waits for the next one starts it, in this one's place.
            let last = |turn: &Rc<Turn<T>>| turn.next.get().is_none();
            if running.borrow().get(&own).is_some_and(last) {
                running.borrow_mut().remove(&own);
            }
            result
        });
        let turn = Turn {
            now: now.clone(),
            next: OnceCell::new(),
        };
        self.0.borrow_mut().insert(key.to_owned(), Rc::new(turn));
        now
    }
}
