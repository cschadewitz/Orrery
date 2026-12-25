//! The data half of agent-designed views: what `ui.catalog`, `ui.views.validate` and `ui.data.query`
//! answer, as `packages/daemon/test/ui-catalog-*` and `ui-data-*` hold the TypeScript to it.
//!
//! `plan_reads`, `ui_data_fixture`, `ui_data_scope_1968`, `ui_data_canary_1968_sources`,
//! `ui_data_catalog_1_1_1976_guard` and `ui_data_method_1968_daemon` belong here too. They run a real
//! engine, and are declared once orrery-engine, orrery-plan, orrery-reads and orrery-run are among
//! this crate's dev-dependencies.

#[path = "../views/client.rs"]
mod client;
mod daemon;
mod support;
mod ui_catalog_1965;
mod ui_data_canary_1968;
mod ui_data_catalog_1_1_1976;
mod ui_data_method_1968;
mod ui_data_query_1968;
