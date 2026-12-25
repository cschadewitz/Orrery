//! What the store's tests share.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, LogLevel, Logger, OrreryError, Result, console_logger_to, json, node_path};
use orrery_store::OrreryEventInput;
use serde::de::DeserializeOwned;

/// A temporary directory, removed with everything in it.
pub struct TempDir(tempfile::TempDir);

impl TempDir {
    #[expect(clippy::new_without_default, reason = "it touches the disk")]
    pub fn new() -> Self {
        TempDir(tempfile::Builder::new().prefix("orrery-store-").tempdir().unwrap())
    }

    pub fn path(&self) -> &str {
        self.0.path().to_str().unwrap()
    }

    pub fn join(&self, name: &str) -> String {
        node_path::join(&[self.path(), name])
    }
}

/// `readdir(dir)`, sorted.
pub fn names_in(dir: &str) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

pub fn read(file: &str) -> String {
    std::fs::read_to_string(file).unwrap()
}

pub fn write(file: &str, text: impl AsRef<[u8]>) {
    std::fs::write(file, text).unwrap();
}

/// A logger that keeps its lines, and the lines.
pub fn capture() -> (Rc<dyn Logger>, Rc<RefCell<Vec<String>>>) {
    let lines = Rc::new(RefCell::new(Vec::new()));
    let kept = lines.clone();
    let logger = console_logger_to(LogLevel::Warn, move |line| kept.borrow_mut().push(line.to_owned()));
    (logger, lines)
}

/// A parser from a type's own deserializer.
pub fn parse<T: DeserializeOwned>(raw: Json) -> Result<T> {
    orrery_js::json::from_value(raw).map_err(OrreryError::foreign)
}

#[track_caller]
pub fn assert_code<T>(result: Result<T>, code: ErrorCode) -> OrreryError {
    match result {
        Ok(_) => panic!("expected {} but it succeeded", code.as_str()),
        Err(error) => {
            assert!(error.is(code.clone()), "expected {}, got {error:?}", code.as_str());
            error
        }
    }
}

/// A typed value from what TypeScript writes as an object literal.
#[track_caller]
pub fn typed<T: DeserializeOwned>(raw: Json) -> T {
    parse(raw).unwrap()
}

pub fn run_created(run_id: &str) -> OrreryEventInput {
    typed(json!({
        "type": "run.created",
        "runId": run_id,
        "payload": {
            "workflowId": "w", "workflowVersion": "1", "workspace": { "hostId": "local", "cwd": "/" }, "vars": {},
        },
    }))
}

pub fn run_started(run_id: &str) -> OrreryEventInput {
    typed(json!({ "type": "run.started", "runId": run_id, "payload": {} }))
}

/// Which file it is, what it holds and when it was last written.
pub fn snapshot(file: &str) -> impl PartialEq + std::fmt::Debug {
    let stat = orrery_sys::fs::sync::stat(file).unwrap();
    let bytes = std::fs::read(file).unwrap();
    (bytes, stat.dev, stat.ino, stat.size, stat.mode, stat.mtime_ns)
}

/// This test program again, running only the test `name` with `ROLE` set: another process.
pub fn child(name: &str, role: &str) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", name, "--nocapture"])
        .env("ORRERY_TEST_ROLE", role)
        .kill_on_drop(true);
    command
}

/// What [`child`] was given, in the child; `None` in the test run itself.
pub fn child_role() -> Option<String> {
    std::env::var("ORRERY_TEST_ROLE").ok()
}
