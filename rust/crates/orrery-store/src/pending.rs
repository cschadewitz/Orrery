//! Stand-ins for types that other pieces write or generate. Each goes as soon as the real one lands;
//! the names are the same.

use orrery_base::{Json, OrreryError, Result};
use serde::de::DeserializeOwned;

/// `Schema.parse(raw)`, but for the schema's own checks: SCHEMA's validator is still to come.
pub(crate) fn parse<T: DeserializeOwned>(raw: Json) -> Result<T> {
    orrery_js::json::from_value(raw).map_err(OrreryError::foreign)
}

pub use orrery_core::memory::MemoryState;
pub use orrery_core::peers::{PeerEventDraft, PeerLimits, PeerScopeState};
