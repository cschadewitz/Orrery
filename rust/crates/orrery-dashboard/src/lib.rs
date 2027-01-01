//! The daemon dashboard, host resources, mobile companion and push.
//!
//! Piece: DASHBOARD. See rust/PORTING.md.

pub mod dashboard;
pub mod devices_model;
pub mod host_resources;
pub mod http_client;
pub mod mobile_commands;
pub mod mobile_facade;
pub mod mobile_files;
pub mod mobile_outbox;
pub mod mobile_watch;
pub mod operator_host_resources;
pub mod push;
mod timers;

#[cfg(test)]
mod device_fixture;
#[cfg(test)]
mod host_resource_fixtures;
#[cfg(test)]
mod mobile_commands_testing;
// Real git on a POSIX home standing in for the server.
#[cfg(all(test, unix))]
mod pushed_workspace_test;
#[cfg(test)]
mod testing;

/// Types from this crate's Zod schemas: rust/schema-export/README.md.
#[rustfmt::skip]
#[allow(clippy::large_enum_variant, clippy::doc_lazy_continuation)]
pub mod generated;
