//! What the memory rules ask of an entry's owner, place and visibility (model/memory.ts).

use orrery_model::{MEMORY_PLACE_PRECEDENCE, MemoryPlace, MemoryVisibility};

/// The place's position in `MEMORY_PLACE_PRECEDENCE`: lower is narrower.
pub(super) fn place_rank(place: &MemoryPlace) -> usize {
    rank(MEMORY_PLACE_PRECEDENCE, place.kind())
}

pub(super) fn rank<T: PartialEq>(order: &[T], value: T) -> usize {
    order.iter().position(|item| *item == value).unwrap_or(order.len())
}

/// `private` is stricter than `shareable`.
pub fn more_or_equally_private(copy: MemoryVisibility, original: MemoryVisibility) -> bool {
    original == MemoryVisibility::Shareable || copy == MemoryVisibility::Private
}
