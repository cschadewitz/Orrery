//! Agent-designed views as their owner's: the view service, its methods and its comments through the
//! real transport and guard, as `packages/daemon/test/ui-views-1967`, `ui-feedback-1972`,
//! `ui-tools-wire-1973` and `ui-security-1975` hold the TypeScript to it.
//!
//! `ui_security_1975_store` belongs here too, over `../data/ui_data_fixture.rs` and `../data/plan_reads.rs`.
//! It runs a real engine, and is declared once orrery-engine, orrery-plan, orrery-reads and orrery-run
//! are among this crate's dev-dependencies.

mod client;
mod hostile;
mod support;
mod ui_feedback_1972;
mod ui_security_1975;
mod ui_security_fixture;
mod ui_tools_wire_1973;
mod ui_views_1967;
