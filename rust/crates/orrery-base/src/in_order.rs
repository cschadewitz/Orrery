//! What is kept until it is taken out by its key, in the order that it came in. A place that has become free is never
//! filled again: who waits longest is told first, as in JavaScript.

use std::collections::BTreeMap;

pub(crate) struct InOrder<T> {
    next: u64,
    kept: BTreeMap<u64, T>,
}

impl<T> Default for InOrder<T> {
    fn default() -> Self {
        InOrder {
            next: 0,
            kept: BTreeMap::new(),
        }
    }
}

impl<T> InOrder<T> {
    /// Its key.
    pub fn add(&mut self, one: T) -> u64 {
        let key = self.next;
        self.next += 1;
        self.kept.insert(key, one);
        key
    }

    pub fn get_mut(&mut self, key: u64) -> Option<&mut T> {
        self.kept.get_mut(&key)
    }

    pub fn remove(&mut self, key: u64) -> Option<T> {
        self.kept.remove(&key)
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.kept.values()
    }

    pub fn take(&mut self) -> impl Iterator<Item = T> + use<T> {
        std::mem::take(&mut self.kept).into_values()
    }
}
