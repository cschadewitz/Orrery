//! Hooks (#1935, experimental flag `hooks`; docs/hooks.md): the command hook runner. The dispatcher
//! (#1937) acts only on a result [`require_accepted_completion`] passes, which are a pid namespace's
//! shown end and an empty Job Object (#2073), never a cgroup leaf's.

mod capture;
#[cfg(target_os = "linux")]
pub mod cgroup;
pub mod command;
pub mod command_line;
pub mod completion;
pub mod containment;
pub mod environment;
#[cfg(target_os = "linux")]
pub mod holder;
pub mod http;
mod http_watch;
pub mod job_object;
pub mod mcp;
pub mod outcome;
#[cfg(target_os = "linux")]
pub mod pid_namespace;
pub mod pinned_program;
pub mod scratch;
pub mod secret_env;
pub mod slots;

use std::time::Duration;

pub use capture::STDERR_HEAD_BYTES;
#[cfg(target_os = "linux")]
pub use cgroup::{HookCgroupPlace, hook_cgroup_containment, own_hook_cgroup, probe_hook_cgroup};
pub use command::*;
pub use command_line::*;
pub use completion::*;
pub use containment::*;
pub use environment::*;
#[cfg(target_os = "linux")]
pub use holder::{HOOK_HOLDER_ARGUMENT, HookHolder, hook_holder_main};
pub use http::*;
pub use job_object::*;
pub use mcp::*;
pub use outcome::*;
#[cfg(target_os = "linux")]
pub use pid_namespace::{hook_pid_namespace_containment, probe_hook_pid_namespace};
pub use pinned_program::*;
pub use secret_env::*;
pub use slots::*;

/// True when `promise` settles within `ms`.
async fn within(promise: orrery_base::Promise<()>, ms: u64) -> bool {
    tokio::time::timeout(Duration::from_millis(ms), promise).await.is_ok()
}
