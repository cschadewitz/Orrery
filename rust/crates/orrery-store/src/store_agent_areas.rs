//! Which part of a store holds files of agents, not of Orrery.

/// The store directories agents write their deliverables into (`.orrery/work/…`,
/// `.orrery/program/…`). Orrery takes no lock there, so a name ending in `.lock` is the agent's own
/// file (`Cargo.lock`, a work item called `bump-yarn.lock`) and is store data (#2429).
pub const STORE_AGENT_AREAS: [&str; 2] = ["work", "program"];

/// Whether a `/`-separated path relative to the store is in one of [`STORE_AGENT_AREAS`].
pub fn in_store_agent_area(relative: &str) -> bool {
    relative
        .split_once('/')
        .is_some_and(|(area, _)| STORE_AGENT_AREAS.contains(&area))
}
