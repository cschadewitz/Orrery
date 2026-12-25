//! What the store's tests share.

use std::cell::RefCell;
use std::io::Write as _;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use orrery_base::{ErrorCode, Json, LogLevel, Logger, OrreryError, Result, console_logger_to, json, node_path};
use orrery_core::util::hash::sha256_bytes;
use orrery_model::{Artifact, OrreryEventInput};
use orrery_store::{Document, JsonFileDocumentStore};
use orrery_sys::NodeError;
use orrery_sys::fs::faults::{self, Call};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

/// A temporary directory, removed with everything in it.
pub struct TempDir(tempfile::TempDir);

impl TempDir {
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

pub fn append(file: &str, text: impl AsRef<[u8]>) {
    let mut file = std::fs::OpenOptions::new().append(true).open(file).unwrap();
    file.write_all(text.as_ref()).unwrap();
}

/// A file or directory of a store that TypeScript wrote: `tree` in rust/vectors/store/written.mjs.
#[derive(Deserialize)]
pub struct Written {
    path: String,
    #[cfg_attr(windows, allow(dead_code))]
    mode: u32,
    /// Absent for a directory.
    bytes: Option<String>,
}

/// `files`, in a directory of their own.
pub fn restore(files: &[Written]) -> TempDir {
    let dir = TempDir::new();
    for file in files {
        let path = dir.join(&file.path);
        match &file.bytes {
            Some(bytes) => write(&path, orrery_js::buffer::from_base64(bytes)),
            None => std::fs::create_dir(&path).unwrap(),
        }
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(file.mode)).unwrap();
    }
    dir
}

/// `mkfifo -m 600 file`
#[cfg(unix)]
pub fn mkfifo(file: &str) {
    let made = std::process::Command::new("mkfifo").args(["-m", "600", file]).status();
    assert!(made.unwrap().success());
}

/// `Date.parse(iso)`
pub fn time(iso: &str) -> i64 {
    orrery_js::date::parse(iso).unwrap()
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
pub fn snapshot(file: &str) -> impl PartialEq + std::fmt::Debug + use<> {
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

/// Which file calls of a test to fail, hold or count: Node's name for the call, and the path.
pub trait CallFilter: Fn(&str) -> bool + Send + Sync + 'static {}
impl<F: Fn(&str) -> bool + Send + Sync + 'static> CallFilter for F {}

/// An exact path.
pub fn at(path: &str) -> impl CallFilter + use<> {
    let path = path.to_owned();
    move |call: &str| call == path
}

/// Any path under `dir` that ends in `suffix`.
pub fn under(dir: &str, suffix: &'static str) -> impl CallFilter + use<> {
    let dir = dir.to_owned();
    move |call: &str| call.starts_with(&dir) && call.ends_with(suffix)
}

/// Only the `n`th call that `filter` lets through, counted from 1.
pub fn nth(n: usize, filter: impl CallFilter) -> impl CallFilter {
    let seen = AtomicUsize::new(0);
    move |call: &str| filter(call) && seen.fetch_add(1, Ordering::SeqCst) + 1 == n
}

/// Do `act` just before the next such call, once, on the thread that makes it.
pub fn act_before(syscall: &'static str, filter: impl CallFilter, act: impl FnOnce() + Send + 'static) -> Fault {
    let act = Mutex::new(Some(act));
    let done = Arc::new(AtomicBool::new(false));
    let acted = done.clone();
    let guard = faults::on(move |call| {
        if call.syscall == syscall && filter(call.path) {
            let act = act.lock().unwrap().take();
            if let Some(act) = act {
                act();
                acted.store(true, Ordering::SeqCst);
            }
        }
        None
    });
    Fault {
        failed: done,
        _guard: guard,
    }
}

/// Fail the next such call, once, with `EIO` and without making it.
pub fn fail_once(syscall: &'static str, filter: impl CallFilter) -> Fault {
    fail_after(syscall, filter, |_| {})
}

/// Fail the next such call, once, after doing `first` in its place.
pub fn fail_after(
    syscall: &'static str,
    filter: impl CallFilter,
    first: impl Fn(&Call<'_>) + Send + Sync + 'static,
) -> Fault {
    let failed = Arc::new(AtomicBool::new(false));
    let done = failed.clone();
    let guard = faults::on(move |call| {
        let fails = call.syscall == syscall && filter(call.path) && !done.swap(true, Ordering::SeqCst);
        fails.then(|| {
            first(call);
            NodeError::of("EIO", syscall)
        })
    });
    Fault { failed, _guard: guard }
}

pub struct Fault {
    failed: Arc<AtomicBool>,
    _guard: faults::Guard,
}

impl Fault {
    pub fn happened(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }
}

/// Count such calls.
pub fn count(syscall: &'static str, filter: impl CallFilter) -> (Arc<AtomicUsize>, faults::Guard) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let guard = faults::on(move |call| {
        if call.syscall == syscall && filter(call.path) {
            counted.fetch_add(1, Ordering::SeqCst);
        }
        None
    });
    (calls, guard)
}

/// Hold the next such call until the test lets it go.
pub fn hold_once(syscall: &'static str, filter: impl CallFilter) -> Held {
    let reached = Arc::new(Notify::new());
    let (release, released) = std::sync::mpsc::channel::<()>();
    let waiting = Mutex::new(Some(released));
    let entered = reached.clone();
    let guard = faults::on(move |call| {
        if call.syscall == syscall && filter(call.path) {
            let held = waiting.lock().unwrap().take();
            if let Some(released) = held {
                entered.notify_one();
                // An error is a test that ended: let the call go on.
                let _ = released.recv();
            }
        }
        None
    });
    Held {
        reached,
        release,
        _guard: guard,
    }
}

pub struct Held {
    reached: Arc<Notify>,
    release: std::sync::mpsc::Sender<()>,
    _guard: faults::Guard,
}

impl Held {
    /// Wait until the call is about to be made.
    pub async fn reached(&self) {
        self.reached.notified().await;
    }

    pub fn release(&self) {
        self.release.send(()).unwrap();
    }
}

/// Write `text` to `path` with `mode`, in a directory that is made for it.
#[cfg(unix)]
pub fn executable(path: &str, text: &str, mode: u32) {
    std::fs::create_dir_all(node_path::dirname(path)).unwrap();
    write(path, text);
    chmod(path, mode);
}

#[cfg(unix)]
pub fn chmod(path: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}
