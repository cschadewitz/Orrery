//! Catalog capabilities (#337) of a step, over a real ACP connection to the scripted agent of
//! packages/testing, which runs as a process of its own and logs what reached it.
//!
//! Also a real sshd's files read byte for byte (#2535) and out of a workspace (#2539), which need the
//! same sshd.
//!
//! The same rules with an agent that the test plays are in orrery-engine's `capability_sessions`.

// The folder of a skill is refused everywhere but on Linux, where alone it can be read safely.
#![cfg(target_os = "linux")]

#[cfg(target_os = "linux")]
mod file_bytes_ssh;
mod skills_acp;
mod ssh_native;
/// The throwaway sshd of the Codex suites, which also look through every process. Nothing here does.
#[allow(dead_code)]
#[path = "../codex/sshd.rs"]
mod sshd;
mod support;
#[path = "../../../orrery-hosts/tests/it/workspace_contained.rs"]
mod workspace_contained;
mod workspace_read_ssh;
