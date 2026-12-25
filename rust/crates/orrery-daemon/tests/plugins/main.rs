//! `config.plugins` in the Rust daemon, with the real plugin host (packages/cli/src/plugin-host.ts): what
//! the plugin suites of packages/cli/test ask of a bootstrap, asked of this one.
//!
//! The host runs from the TypeScript sources, so these tests need the repository's npm packages: without
//! them each test says that it was skipped. `ORRERY_ORACLE=1` makes that a failure.
#![cfg(unix)] // The tests give each host its own environment through `env`.

mod agents;
mod generations;
mod installation;
mod jev;
mod lifecycle;
mod loading;
mod plan_calls;
mod program;
mod release;
mod restarts;
mod restoration;
mod runs;
