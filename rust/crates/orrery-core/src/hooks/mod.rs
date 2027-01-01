//! Hooks (#1950, experimental flag `hooks`; docs/hooks.md): the contract later work builds on. The
//! event catalogue, decisions, references and handler rules live in `orrery_model::hooks`, because
//! the schemas' refinements need them; here they stand next to the checks that read the file system
//! and the trust hash.
//!
//! Piece: HOOKS.

pub mod loaded_issues;
pub mod program_location;
pub mod real_path;
pub mod refused_roots;
pub mod run_hooks;
pub mod trust_hash;

pub use loaded_issues::*;
pub use orrery_model::hooks::*;
pub use program_location::*;
pub use real_path::*;
pub use refused_roots::*;
pub use run_hooks::*;
pub use trust_hash::*;
