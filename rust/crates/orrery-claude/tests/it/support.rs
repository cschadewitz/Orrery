//! What the suites share: the adapter run from source, the stand-in, and the daemon's one thread.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(unix)]
use orrery_claude::adapter::ClaudeAdapterProgram;
use orrery_model::{AgentDriver, AgentSpec, PermissionPolicy};

#[cfg(unix)]
pub fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

/// The adapter from its TypeScript source, which Node strips the types of.
#[cfg(unix)]
pub fn adapter_program() -> ClaudeAdapterProgram {
    ClaudeAdapterProgram {
        program: "node".into(),
        args: vec![
            "--no-warnings".into(),
            repository()
                .join("packages/agents/src/claude-sdk-adapter.ts")
                .display()
                .to_string(),
        ],
        env: Vec::new(),
    }
}

#[cfg(unix)]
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

/// A new directory, by its real path.
pub struct TempDir {
    #[cfg_attr(
        not(unix),
        expect(dead_code, reason = "held so that the directory is removed at the end")
    )]
    dir: tempfile::TempDir,
    path: String,
}

impl TempDir {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = orrery_sys::fs::sync::realpath_native(dir.path()).unwrap();
        Self { dir, path }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn join(&self, relative: &str) -> String {
        // Collecting the parts writes the system's own separator.
        let path: PathBuf = Path::new(&self.path).join(relative).components().collect();
        path.to_str().unwrap().to_owned()
    }

    /// Writes a file and the directories above it.
    pub fn write(&self, relative: &str, text: &str) -> String {
        let path = self.join(relative);
        std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    /// Writes a shell script that can be run.
    #[cfg(unix)]
    pub fn script(&self, relative: &str, body: &str) -> String {
        let path = self.join(relative);
        orrery_testkit::write_program(&path, &format!("#!/bin/sh\n{body}\n"));
        path
    }
}

#[cfg(unix)]
impl Drop for TempDir {
    /// Orrery leaves its image copies read-only.
    fn drop(&mut self) {
        let _ = std::process::Command::new("chmod")
            .args(["-R", "u+w"])
            .arg(self.dir.path())
            .status();
    }
}

#[cfg(unix)]
pub fn chmod(path: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// An agent on this route, with `extra` fields over the defaults.
pub fn agent(extra: serde_json::Value) -> AgentSpec {
    let mut spec = AgentSpec::new("claude-sdk".to_owned(), PermissionPolicy::default());
    spec.driver = Some(AgentDriver::ClaudeAgentSdk);
    let mut spec = orrery_js::json::to_value(&spec);
    spec.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    orrery_js::json::from_value(spec).unwrap()
}

pub fn env<const N: usize>(entries: [(&str, &str); N]) -> orrery_claude::launch::Env {
    entries
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

#[cfg(unix)]
pub fn alive(pid: i32) -> bool {
    orrery_sys::process::alive(pid)
}
