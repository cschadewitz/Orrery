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
//! | `error.code === "ENOENT"` | [`NodeError::is`], and `OrreryError::is_errno` |
#![allow(
    unsafe_code,
    reason = "this is the crate that holds the unsafe code; each block says why it is sound"
)]

pub mod crypto;
pub mod error;
pub mod fs;
pub mod os;
pub mod path;
pub mod process;
pub mod spawn;
#[cfg(windows)]
mod windows;

pub use error::{NodeError, SysResult, SysResultExt};
