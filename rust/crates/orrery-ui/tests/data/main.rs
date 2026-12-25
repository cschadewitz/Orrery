//! The data half of agent-designed views: what `ui.catalog`, `ui.views.validate` and `ui.data.query`
//! answer, as `packages/daemon/test/ui-catalog-*` and `ui-data-*` hold the TypeScript to it.

#[path = "../views/client.rs"]
mod client;
mod daemon;
mod plan_reads;
mod support;
mod ui_catalog_1965;
mod ui_data_canary_1968;
mod ui_data_canary_1968_sources;
mod ui_data_catalog_1_1_1976;
mod ui_data_catalog_1_1_1976_guard;
mod ui_data_fixture;
mod ui_data_method_1968;
mod ui_data_method_1968_daemon;
mod ui_data_query_1968;
mod ui_data_scope_1968;
