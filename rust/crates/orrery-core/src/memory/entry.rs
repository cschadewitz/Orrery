//! What the memory rules ask of an entry's owner, place and visibility (model/memory.ts).

use super::{MemoryOwner, MemoryPlace, MemoryPlaceKind, MemoryVisibility};

/// Narrowest first: a user's own entry at a narrower place wins over a wider one on the same topic.
pub const MEMORY_PLACE_PRECEDENCE: [MemoryPlaceKind; 3] = [
    MemoryPlaceKind::Repo,
    MemoryPlaceKind::Project,
    MemoryPlaceKind::Everywhere,
];

pub fn place_kind(place: &MemoryPlace) -> MemoryPlaceKind {
    match place {
        MemoryPlace::Everywhere => MemoryPlaceKind::Everywhere,
        MemoryPlace::Project(_) => MemoryPlaceKind::Project,
        MemoryPlace::Repo(_) => MemoryPlaceKind::Repo,
    }
}

/// The place's position in `MEMORY_PLACE_PRECEDENCE`: lower is narrower.
pub(super) fn place_rank(place: &MemoryPlace) -> usize {
    rank(&MEMORY_PLACE_PRECEDENCE, place_kind(place))
}

pub(super) fn rank<T: PartialEq>(order: &[T], value: T) -> usize {
    order.iter().position(|item| *item == value).unwrap_or(order.len())
}

/// `private` is stricter than `shareable`.
pub fn more_or_equally_private(copy: MemoryVisibility, original: MemoryVisibility) -> bool {
    original == MemoryVisibility::Shareable || copy == MemoryVisibility::Private
}

pub fn same_owner(a: &MemoryOwner, b: &MemoryOwner) -> bool {
    a == b
}

pub fn same_place(a: &MemoryPlace, b: &MemoryPlace) -> bool {
    a == b
}
