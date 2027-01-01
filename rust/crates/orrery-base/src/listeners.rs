//! A set of listeners: the `onX(listener): () => void` pattern.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

type Entry<E> = (u64, Rc<dyn Fn(&E)>);

/// Listeners for one kind of event, called in the order they were added.
pub struct Listeners<E> {
    entries: Rc<RefCell<Vec<Entry<E>>>>,
    next: Cell<u64>,
}

impl<E> Default for Listeners<E> {
    fn default() -> Self {
        Listeners {
            entries: Rc::default(),
            next: Cell::new(0),
        }
    }
}

impl<E: 'static> Listeners<E> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a listener. Dropping the subscription removes it.
    #[must_use = "dropping the subscription removes the listener"]
    pub fn subscribe(&self, listener: impl Fn(&E) + 'static) -> Subscription {
        let id = self.next.replace(self.next.get() + 1);
        self.entries.borrow_mut().push((id, Rc::new(listener)));
        let entries: Weak<RefCell<Vec<Entry<E>>>> = Rc::downgrade(&self.entries);
        Subscription::new(move || {
            let Some(entries) = entries.upgrade() else { return };
            let mut list = entries.borrow_mut();
            if let Some(at) = list.iter().position(|(own, _)| *own == id) {
                let removed = list.remove(at);
                drop(list);
                drop(removed);
            }
        })
    }

    /// Call every listener. One that is removed meanwhile is not called; one that is added
    /// meanwhile is, as when a JavaScript `Set` is walked.
    pub fn emit(&self, event: &E) {
        let mut last = None;
        loop {
            let next = {
                let entries = self.entries.borrow();
                entries
                    .iter()
                    .find(|(id, _)| last.is_none_or(|last| *id > last))
                    .cloned()
            };
            let Some((id, listener)) = next else { return };
            last = Some(id);
            listener(event);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.borrow().is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.borrow().len()
    }
}

/// Undoes something once: when it is dropped, or earlier with `end`.
#[must_use = "dropping it ends the subscription"]
#[derive(Default)]
pub struct Subscription(Option<Box<dyn FnOnce()>>);

impl Subscription {
    pub fn new(end: impl FnOnce() + 'static) -> Self {
        Subscription(Some(Box::new(end)))
    }

    /// A subscription to nothing.
    pub fn none() -> Self {
        Subscription(None)
    }

    pub fn end(self) {}

    /// Keep it for as long as what it listens to lives: a TypeScript caller that ignored the
    /// returned function.
    pub fn detach(mut self) {
        self.0 = None;
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(end) = self.0.take() {
            end();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_in_order_and_follows_changes_made_while_calling() {
        let listeners = Rc::new(Listeners::<i32>::new());
        let seen = Rc::new(RefCell::new(Vec::new()));
        let second = Rc::new(RefCell::new(None));
        let push = |name: &'static str| {
            let seen = seen.clone();
            move |event: &i32| seen.borrow_mut().push((name, *event))
        };
        listeners
            .subscribe({
                let (listeners, second, seen, third) = (listeners.clone(), second.clone(), seen.clone(), push("third"));
                let third = RefCell::new(Some(third));
                move |event| {
                    seen.borrow_mut().push(("first", *event));
                    second.borrow_mut().take();
                    if let Some(third) = third.take() {
                        listeners.subscribe(third).detach();
                    }
                }
            })
            .detach();
        *second.borrow_mut() = Some(listeners.subscribe(push("second")));
        listeners.emit(&1);
        assert_eq!(*seen.borrow(), [("first", 1), ("third", 1)]);
        assert_eq!(listeners.len(), 2);
    }
}
