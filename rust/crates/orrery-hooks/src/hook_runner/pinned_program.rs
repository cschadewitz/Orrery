//! Hooks (#1935, experimental flag `hooks`; docs/hooks.md "Trust"): the program a command hook runs is
//! the trust store's private pinned copy (#1934), given to the runner with the digest it was trusted
//! with. The runner hashes the copy's bytes before every run and refuses one that differs, so a
//! copy changed after trust never runs. The digest is `sha256:` and 64 lowercase hex digits.

use std::io::Read;

use orrery_core::hooks::is_hook_digest;
use orrery_js::buffer::to_hex;
use orrery_sys::{NodeError, SysResult, fs};
use sha2::{Digest, Sha256};

/// The program a run executes: the pinned copy and the digest its trust record names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedHookProgram {
    /// Absolute path of the pinned copy.
    pub path: String,
    /// `sha256:<hex>` of its bytes, as trusted.
    pub digest: String,
}

/// `sha256:<hex>` of the file at `path`.
pub async fn hook_program_digest(path: &str) -> SysResult<String> {
    let path = path.to_owned();
    fs::blocking(move || {
        let failed = |error: std::io::Error| NodeError::new(&error, "read");
        let mut file = std::fs::File::open(&path).map_err(failed)?;
        let mut hash = Sha256::new();
        let mut chunk = vec![0; 64 * 1024];
        loop {
            match file.read(&mut chunk).map_err(failed)? {
                0 => return Ok(format!("sha256:{}", to_hex(&hash.finalize()))),
                read => hash.update(&chunk[..read]),
            }
        }
    })
    .await
}

/// Whether `program`'s bytes are the ones it was trusted with. A file that cannot be read is not.
pub async fn pinned_program_matches(program: &PinnedHookProgram) -> bool {
    is_hook_digest(&program.digest)
        && hook_program_digest(&program.path)
            .await
            .is_ok_and(|digest| digest == program.digest)
}
