//! What the suites share: the adapter run from source, the stand-in, and the daemon's one thread.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use orrery_claude::adapter::ClaudeAdapterProgram;

pub fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

/// The adapter from its TypeScript source, which Node strips the types of.
pub fn adapter_program() -> ClaudeAdapterProgram {
    ClaudeAdapterProgram {
        program: "node".into(),
        args: vec![
            "--no-warnings".into(),
            repository().join("packages/agents/src/claude-sdk-adapter.ts").into(),
        ],
        env: Vec::new(),
    }
}

pub fn stand_in() -> String {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/it/claude").to_owned()
}

/// Runs a test on one thread, as the daemon runs, and fails it if it hangs.
pub fn run<T>(test: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    let done = local.block_on(&runtime, async {
        tokio::time::timeout(Duration::from_secs(20), test).await
    });
    done.expect("the test hangs")
}
