//! Scoped capabilities (#335) on the engine side, from packages/engine/src/capabilities.ts: skill
//! digests from the daemon's disk, and the one place every caller - workflow validation, launch
//! preflight, launch provenance and session open - turns an agent step into a resolved manifest.

pub mod preflight;
pub mod skills;

pub use preflight::*;
