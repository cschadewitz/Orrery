//! Agent-designed views as their owner's: the view service, its methods and its comments through the
//! real transport and guard, as `packages/daemon/test/ui-views-1967`, `ui-feedback-1972`,
//! `ui-tools-wire-1973` and `ui-security-1975` hold the TypeScript to it.

mod client;
mod hostile;
#[path = "../../../orrery-memory/tests/memory/private_home.rs"]
mod private_home;
mod service_walks;
mod support;
#[expect(dead_code, reason = "the data tests use the rest of it")]
#[path = "../data/ui_data_fixture.rs"]
mod ui_data_fixture;
mod ui_feedback_1972;
mod ui_security_1975;
mod ui_security_1975_store;
mod ui_security_fixture;
mod ui_tools_wire_1973;
mod ui_views_1967;
mod view_service;
