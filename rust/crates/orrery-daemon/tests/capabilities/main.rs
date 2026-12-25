//! Catalog capabilities (#337) of a step, over a real ACP connection to the scripted agent of
//! packages/testing, which runs as a process of its own and logs what reached it.
//!
//! The same rules with an agent that the test plays are in orrery-engine's `capability_sessions`.

// A skill is refused on Windows, where it cannot be read safely.
#![cfg(unix)]

mod skills_acp;
#[cfg(target_os = "linux")]
mod ssh_native;
/// The throwaway sshd of the Codex suites, which also look through every process. Nothing here does.
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../codex/sshd.rs"]
mod sshd;
mod support;
