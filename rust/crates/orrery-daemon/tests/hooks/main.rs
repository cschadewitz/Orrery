//! Hooks in `orrery serve` (docs/hooks.md, experimental flag `hooks`): the tests of
//! packages/cli/test/{hooks-serve-*,hook-daemon-records-*}.test.ts.

mod admitted_roots;
#[cfg(unix)]
mod daemon;
mod daemon_records;
mod mcp_serve;
#[cfg(unix)]
mod program;
#[cfg(unix)]
mod serve;
mod session_roots;
#[cfg(unix)]
mod sink;
mod test_roots;
