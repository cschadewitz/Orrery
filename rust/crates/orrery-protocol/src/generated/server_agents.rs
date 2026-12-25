//! Generated from packages/protocol/src/server-agents.ts by rust/schema-export. Do not edit.

/// The program the server runs, as shipped: `server-setup/` in a packaged app, `tools/deploy/` in a checkout.
pub const HOST_AGENTS_SCRIPT: &str = "orrery-host-agents.py";

/// The reviewed lock it checks every carried package against, shipped beside it.
pub const HOST_AGENTS_LOCK_FILE: &str = "host-agents.lock.json";

/// The same two for a Windows server (#2414).
pub const WINDOWS_HOST_AGENTS_SCRIPT: &str = "orrery-host-agents.ps1";

pub const WINDOWS_HOST_AGENTS_LOCK_FILE: &str = "host-agents.win-x64.lock.json";

/// How long the person has to approve a sign-in in their browser.
pub const LOGIN_TIMEOUT_MS: i64 = 900_000;
