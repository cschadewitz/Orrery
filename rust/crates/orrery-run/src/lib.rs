//! What a running step sees: the run context, step context, executors, human and live input,
//! workspaces, and the orchestrator as the crates below it know it.
//!
//! Piece: ENGINE. See rust/PORTING.md.

pub mod binary_artifact;
pub mod execution_inputs;
pub mod fan_out;
pub mod generation;
pub mod human_input;
pub mod live_delivery;
pub mod live_input;
pub mod live_sessions;
pub mod model;
pub mod orchestrator;
pub mod run_context;
pub mod services;
pub mod step;
pub mod workspace;

pub use services::Services;
