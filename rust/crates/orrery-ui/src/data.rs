//! Agent-designed UI, the data half (#1968): resolvers, the binding query and its rate limit.

pub mod access;
pub mod method;
pub mod project;
pub mod query;
pub mod rate_limit;
pub mod resolvers;
pub mod types;

pub use access::{UiDataAccess, UiDataAccessOptions, UiDataViewer};
pub use method::{UiDataFailure, UiDataMethodsOptions, UiDataViews, ui_data_methods};
pub use project::{project_row, result_fields, typed_cell, value_at};
pub use query::{UiBindingsQuery, resolve_ui_bindings};
pub use rate_limit::{UiDataRateLimitOptions, UiDataRateLimiter, UiDataRetry};
pub use resolvers::{UI_DATA_RESOLVERS, ui_data_resolver};
pub use types::{UiDataAnswer, UiDataEnv, UiDataInvoke, UiDataRequest, UiDataResolver};
