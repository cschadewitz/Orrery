//! The daemon's read models: runs, operator reads, plan, search, agents, usage.
//!
//! Piece: CONFIG. See rust/PORTING.md.

pub mod agent_detect;
pub mod agent_model;
pub mod eval_trials;
pub mod files;
pub mod hook_trust;
pub mod hook_trust_attention;
pub mod operator_read_model;
pub mod operator_workspace_collections;
pub mod plan_model;
pub mod read_model;
pub mod run_detail;
pub mod run_media;
pub mod run_usage;
pub mod search_model;
pub mod usage_model;

pub use agent_detect::{DetectEnvironment, DetectableAgent, detect_agent_command, detect_agent_commands};
pub use agent_model::{AgentChange, AgentModel, AgentModelOptions, LearnedCap};
pub use plan_model::{PlanModel, no_plan_service};
pub use read_model::{AgentSessionRef, ListScope, ReadModel, agent_sessions_by_step, presentation_revision};

pub mod read_projections;

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;
