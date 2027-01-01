//! Operating system layer: Node's paths, files and processes as the TypeScript sees them, then durable and
//! protected files, file locks, process identity and private directories. The only crate with unsafe code.
//!
//! Piece: STORAGE. See rust/PORTING.md.
//!
//! | TypeScript | Here |
//! | --- | --- |
//! | `import { join } from "node:path"` | [`path`] |
//! | `import { readFile } from "node:fs/promises"` | [`fs`] |
//! | `import { readFileSync } from "node:fs"` | [`fs::sync`] |
//! | `import { hostname } from "node:os"` | [`os`] |
//! | `randomUUID()`, a SHA-256 in hex | [`crypto`] |
//! | `process.kill(pid, 0)` | [`process`] |
//! | `import { spawn } from "node:child_process"` | [`spawn`] |
//! | `import { watch } from "node:fs"`, on one file, Linux only | `change_notice` |
//! | a helper process's own descriptors, Linux only | `inherited` |
//! | `packages/store/src/file-lock.ts` | [`file_lock`], and [`identity`] for its boot and machine |
//! | `packages/store/src/durable-file.ts` | [`durable_file`] |
//! | `packages/store/src/protected-file.ts` | [`protected_file`] |
//! | `packages/protocol/src/first-run-windows.ts` | [`first_run_windows`] |
//! | `error.code === "ENOENT"` | [`NodeError::is`], and `OrreryError::is_errno` |
#![allow(
    unsafe_code,
    reason = "this is the crate that holds the unsafe code; each block says why it is sound"
)]

mod acl_policy;
#[cfg(target_os = "linux")]
pub mod change_notice;
pub mod crypto;
pub mod durable_file;
pub mod error;
pub mod file_lock;
pub mod first_run_windows;
pub mod fs;
pub mod identity;
#[cfg(target_os = "linux")]
pub mod inherited;
pub mod os;
pub mod owned_fs_native;
pub mod path;
pub mod process;
pub mod protected_file;
pub mod spawn;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::hook_job;

pub use error::{NodeError, SysResult, SysResultExt};
