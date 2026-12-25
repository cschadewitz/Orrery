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
//! `ORRERY_CLAUDE_ADAPTER` names the Claude ACP adapter in the same way for [`adapter`] and [`own_memory`].
//! A test passes its own environment on, as a daemon does. Claude Code's variables in it, such as those of
//! a shell that Claude Code itself opened, change what Claude Code does: run these tests without them.
//!
//! From packages/cli/test/claude-sdk-acceptance-1120.test.ts, and the suites that `adapter`, `consolidation`,
//! `isolation`, `own_memory` and `windows` name.

#[cfg(unix)]
mod adapter;
#[cfg(unix)]
mod caps;
#[cfg(unix)]
mod consolidation;
mod coordinator;
#[cfg(unix)]
mod engine;
#[cfg(unix)]
mod isolation;
#[cfg(unix)]
mod live;
#[cfg(unix)]
mod mcp;
#[cfg_attr(windows, expect(dead_code, reason = "most of the cases that use it are for Unix"))]
mod model;
#[cfg(unix)]
mod network;
#[cfg(unix)]
mod own_memory;
#[cfg_attr(windows, expect(dead_code, reason = "most of the cases that use it are for Unix"))]
mod people;
#[cfg(unix)]
mod permissions;
#[cfg_attr(windows, expect(dead_code, reason = "most of the cases that use it are for Unix"))]
mod place;
#[cfg(target_os = "linux")]
mod processes;
#[cfg(unix)]
mod sandbox;
#[cfg(unix)]
mod session;
#[cfg(unix)]
mod settings;
mod windows;
