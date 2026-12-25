//! What the store's tests share.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, LogLevel, Logger, OrreryError, Result, console_logger_to, json, node_path};
use orrery_core::util::hash::sha256_bytes;
use orrery_store::{Artifact, Document, JsonFileDocumentStore, OrreryEventInput};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Doc {
    pub id: String,
    pub n: i64,
}

impl Document for Doc {
    fn id(&self) -> &str {
        &self.id
    }
}

pub fn doc(id: &str, n: i64) -> Doc {
    Doc { id: id.to_owned(), n }
}

pub fn docs(ids: &[(&str, i64)]) -> Vec<Doc> {
    ids.iter().map(|(id, n)| doc(id, *n)).collect()
}

pub fn doc_store(file: &str) -> JsonFileDocumentStore<Doc> {
    JsonFileDocumentStore::new(file, parse)
}

pub fn docs_on_disk(file: &str) -> Vec<Doc> {
    typed(orrery_js::json::parse(&read(file)).unwrap())
}

/// An artifact whose hash and size are those of `body`.
pub fn artifact(id: &str, body: &[u8]) -> Artifact {
    artifact_with(id, body, json!({}))
}

/// [`artifact`] with some fields changed.
pub fn artifact_with(id: &str, body: &[u8], over: Json) -> Artifact {
    let mut raw = json!({
        "id": id,
        "kind": "report",
        "name": id,
        "mediaType": "text/markdown",
        "contentHash": sha256_bytes(body),
        "size": body.len(),
        "version": 1,
        "producedBy": { "runId": "run_test" },
        "parents": [],
        "data": {},
        "createdAt": "2026-10-25T00:00:00.000Z",
    });
    raw.as_object_mut().unwrap().extend(over.as_object().unwrap().clone());
    typed(raw)
}
