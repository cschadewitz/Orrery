//! The Claude Agent SDK driver (#1120) through the session factory `orrery serve` uses.
//!
//! Most of it runs against a real Claude Code with a scripted local stand-in for the model, so no account,
//! key or model spend is involved. `ORRERY_CLAUDE_SDK_CLAUDE` names the Claude Code to run, as
//! `claude-sdk-acceptance.yml` does with the pinned one. Without it each of those tests says that it was
//! not run and passes, as the TypeScript suite is skipped, unless `ORRERY_REQUIRE_INSTALLED_AGENTS` is set.
//!
//! The agent's own `env` points Claude Code at the stand-in and at an empty config directory, so neither
//! this machine's nor anybody's login is read.
//!
//! From packages/cli/test/claude-sdk-acceptance-1120.test.ts, and `isolation` from
//! packages/cli/test/claude-sdk-isolation-1126.test.ts.

#![cfg(unix)]

mod caps;
mod isolation;
mod live;
mod mcp;
mod model;
mod network;
mod people;
mod permissions;
mod place;
mod sandbox;
mod session;
mod settings;
