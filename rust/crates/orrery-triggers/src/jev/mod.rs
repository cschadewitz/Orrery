//! The `custom:jev-eval` node: TypeSafe's System One judges a run's artifacts and answers typed
//! questions. From packages/integrations/src/jev.
//!
//! The daemon has this plugin built in. `restoration.ts` is not here: the shipped plugin never uses
//! it, and a JavaScript plugin that does runs in the plugin host with the TypeScript.

pub mod executor;
pub mod http_provider;
pub mod plugin;
pub mod types;
pub mod validate;

pub use crate::generated::jev_node::{
    JEV_EVAL_NODE_SCHEMA, JevEvalNode, JevEvalNodeOnError, JevEvalNodeRubricVersion, JevQuestion,
};
pub use executor::{JevEvalExecutor, JevEvalOptions};
pub use http_provider::{DEFAULT_JEV_BASE_URL, JevHttpProvider};
pub use plugin::{JEV_EVAL_PLUGIN, register_jev_eval};
pub use types::{JevAnswer, JevProvider, JevProviderError, JevRequest, JevResponse, JevUsage};
pub use validate::validate_jev_response;
