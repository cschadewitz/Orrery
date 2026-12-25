//! What the store format's tests share.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, Result, json, node_path};
use orrery_js::date;
use orrery_model::OrreryEvent;
use orrery_store::{EntryKind, PosixPrivateCopy, PrivateCopyBackend};
use orrery_store_format::store_format::{
    CarryoverAuthority, CarryoverSettled, Injected, StoreFormatMode, StoreFormatOptions, StoreFormatOutcome,
    StoreFormatReason, StoreFormatStatus, StoreWriteFence, enter_store_format, store_format_reason,
};
use orrery_store_format::store_format_carryover::{Hook, STORE_FORMAT_BACKUP_DIR};
use orrery_sys::fs::sync as fs;

/// Where a store may be, in a directory of its own that goes with it.
pub struct TempStore {
    _root: tempfile::TempDir,
    pub dir: String,
}

impl TempStore {
    /// No store yet.
    pub fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("orrery-store-format-")
            .tempdir()
            .unwrap();
        let dir = node_path::join(&[root.path().to_str().unwrap(), ".orrery"]);
        TempStore { _root: root, dir }
    }

    /// An empty store directory.
    pub fn made() -> Self {
        let store = Self::new();
        fs::mkdir_all(&store.dir).unwrap();
        store
    }

    pub fn at(&self, path: &str) -> String {
        node_path::join(&[&self.dir, path])
    }

    pub fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        fs::write_file(self.at(path), content).unwrap();
    }

    pub fn read(&self, path: &str) -> String {
        fs::read_text(self.at(path)).unwrap()
    }

    /// What is in `format-backups/`, sorted; empty when it is not there.
    pub fn backups(&self) -> Vec<String> {
        let mut names = fs::readdir(self.at(STORE_FORMAT_BACKUP_DIR)).unwrap_or_default();
        names.sort();
        names
    }

    /// Every file's bytes but those in `format-backups/`, for "nothing was changed" checks.
    pub fn contents(&self) -> BTreeMap<String, Vec<u8>> {
        let mut out = files_in(&self.dir);
        out.retain(|path, _| !path.starts_with(&format!("{STORE_FORMAT_BACKUP_DIR}/")));
        out
    }

    /// A run log and an identity marker as an Orrery from before 0.7 leaves them, and a private record.
    pub fn legacy(&self) {
        fs::mkdir_all(self.at("runs")).unwrap();
        self.write("runs/run_old.jsonl", log("run_old"));
        self.write(".workspace-identified", "1\n");
        fs::mkdir_mode(self.at("private-execution"), 0o700).unwrap();
        self.write("private-execution/payload", "opaque");
        fs::chmod(self.at("private-execution/payload"), 0o600).unwrap();
    }
}

/// Every file under `dir`, by its path there.
pub fn files_in(dir: &str) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut left = vec![String::new()];
    while let Some(prefix) = left.pop() {
        for name in fs::readdir(node_path::join(&[dir, &prefix])).unwrap() {
            let path = format!("{prefix}{name}");
            let file = node_path::join(&[dir, &path]);
            if fs::lstat(&file).unwrap().is_directory() {
                left.push(format!("{path}/"));
            } else {
                out.insert(path, fs::read_file(&file).unwrap());
            }
        }
    }
    out
}

/// The log of a run that was created and started.
pub fn log(run_id: &str) -> String {
    let created = json!({
        "id": "evt_0",
        "seq": 0,
        "runId": run_id,
        "at": "2026-01-02T03:04:00.000Z",
        "type": "run.created",
        "payload": { "workflowId": "review", "workflowVersion": "1", "workspace": { "hostId": "local", "cwd": "/w" }, "vars": {} },
    });
    let started = json!({
        "id": "evt_1", "seq": 1, "runId": run_id, "at": "2026-01-02T03:04:01.000Z", "type": "run.started", "payload": {},
    });
    for event in [&created, &started] {
        <OrreryEvent as orrery_schema::Parse>::parse(event).unwrap();
    }
    format!(
        "{}\n{}\n",
        orrery_js::json::stringify(&created),
        orrery_js::json::stringify(&started)
    )
}

/// A hook that does `run`.
pub fn hook(run: impl Fn() + 'static) -> Hook {
    Rc::new(move || {
        run();
        Box::pin(async { Ok(()) })
    })
}

/// A hook that fails.
pub fn failing_hook(message: &'static str) -> Hook {
    Rc::new(move || Box::pin(async move { Err(OrreryError::plain(message)) }))
}

/// A fence that holds for the first `holds` checks, then is lost.
pub struct Fence {
    holds: usize,
    pub checks: Cell<usize>,
}

impl Fence {
    pub fn held_for(holds: usize) -> Rc<Self> {
        Rc::new(Fence {
            holds,
            checks: Cell::new(0),
        })
    }

    pub fn held() -> Rc<Self> {
        Self::held_for(usize::MAX)
    }
}

impl StoreWriteFence for Fence {
    fn check(&self) -> bool {
        self.checks.set(self.checks.get() + 1);
        self.checks.get() <= self.holds
    }
}

/// The permission a desktop app's daemon has to carry a store forward, and what became of it.
#[derive(Clone)]
pub struct Granted {
    pub authority: CarryoverAuthority,
    pub settled: Rc<RefCell<Vec<CarryoverSettled>>>,
}

impl Granted {
    pub fn new(fence: Rc<Fence>, after_copy: Option<Hook>) -> Self {
        let settled: Rc<RefCell<Vec<_>>> = Rc::default();
        let kept = settled.clone();
        let authority = CarryoverAuthority {
            fence,
            privacy: None,
            settle: Rc::new(move |how| {
                kept.borrow_mut().push(how);
                Box::pin(async { Ok(()) })
            }),
            after_copy,
        };
        Granted { authority, settled }
    }

    /// Open the store for writing, with this permission.
    pub async fn enter(&self, dir: &str, mut options: StoreFormatOptions) -> Result<StoreFormatOutcome> {
        let authority = self.authority.clone();
        options.carryover = Some(Rc::new(move || {
            let authority = authority.clone();
            Box::pin(async { Ok(Some(authority)) })
        }));
        enter_store_format(dir, options).await
    }
}

/// How [`carry_forward`] runs.
#[derive(Clone)]
pub struct Carry {
    pub fence: Rc<Fence>,
    pub after_copy: Option<Hook>,
    pub privacy: Rc<dyn PrivateCopyBackend>,
    pub injected: Injected,
}

impl Default for Carry {
    fn default() -> Self {
        Carry {
            fence: Fence::held(),
            after_copy: None,
            privacy: Rc::new(PosixPrivateCopy),
            injected: Injected::default(),
        }
    }
}

/// What the tests of `carryStoreForward` start: the daemon has the same conversion only behind an
/// authority.
pub async fn carry_forward(dir: &str, carry: Carry) -> Result<StoreFormatOutcome> {
    let mut granted = Granted::new(carry.fence, carry.after_copy);
    granted.authority.privacy = Some(carry.privacy);
    let options = StoreFormatOptions {
        injected: carry.injected,
        ..StoreFormatOptions::new("0.7.1", StoreFormatMode::Write)
    };
    granted.enter(dir, options).await
}

/// `() => new Date(iso)`
pub fn clock(iso: &str) -> Injected {
    let at = date::parse(iso).unwrap();
    Injected {
        now: Some(Rc::new(move || at)),
        ..Injected::default()
    }
}

pub fn write_options() -> StoreFormatOptions {
    StoreFormatOptions::new("0.7.1", StoreFormatMode::Write)
}

pub fn read_options() -> StoreFormatOptions {
    StoreFormatOptions::new("0.7.1", StoreFormatMode::Read)
}

/// The store format's own refusal, and its message.
#[track_caller]
pub fn refusal<T: std::fmt::Debug>(result: Result<T>) -> (StoreFormatReason, String) {
    let error = result.unwrap_err();
    let reason = store_format_reason(&error).unwrap_or_else(|| panic!("not a refusal of the store format: {error:?}"));
    assert_eq!(error.code().as_str(), "STORE_FORMAT");
    assert_eq!(
        error.detail("reason").and_then(|reason| reason.as_str()),
        Some(reason.as_str())
    );
    (reason, error.message().to_owned())
}

/// The backup a carryover made, and what the store was.
#[track_caller]
pub fn carried(outcome: Result<StoreFormatOutcome>) -> (String, String) {
    match outcome.unwrap().status {
        StoreFormatStatus::Carried { from, backup } => (from, backup),
        status => panic!("not carried: {status:?}"),
    }
}

/// Asks the owner-only checks of POSIX, but answers for each copy itself.
pub struct Privacy<F> {
    pub created: RefCell<Vec<String>>,
    pub verified: RefCell<Vec<(EntryKind, String)>>,
    pub private: F,
}

impl<F: Fn(&str, EntryKind) -> bool> Privacy<F> {
    pub fn new(private: F) -> Rc<Self> {
        Rc::new(Privacy {
            created: RefCell::default(),
            verified: RefCell::default(),
            private,
        })
    }
}

#[async_trait::async_trait(?Send)]
impl<F: Fn(&str, EntryKind) -> bool> PrivateCopyBackend for Privacy<F> {
    async fn mkdir(&self, path: &str) -> Result<()> {
        self.created.borrow_mut().push(path.to_owned());
        PosixPrivateCopy.mkdir(path).await
    }

    async fn private_root(&self, path: &str) -> Result<bool> {
        PosixPrivateCopy.private_root(path).await
    }

    async fn private_entry(&self, path: &str, kind: EntryKind) -> Result<bool> {
        self.verified.borrow_mut().push((kind, path.to_owned()));
        Ok((self.private)(path, kind))
    }
}

/// A typed value from what TypeScript writes as an object literal.
#[track_caller]
pub fn typed<T: serde::de::DeserializeOwned>(raw: Json) -> T {
    orrery_js::json::from_value(raw).unwrap()
}

#[track_caller]
pub fn assert_code<T: std::fmt::Debug>(result: Result<T>, code: ErrorCode) -> OrreryError {
    let error = result.unwrap_err();
    assert!(error.is(code.clone()), "expected {}, got {error:?}", code.as_str());
    error
}

/// A `STORE_FORMAT` error with this `details.reason`, whether the store format refused or its database.
#[track_caller]
pub fn assert_refused<T>(result: Result<T>, reason: &str) -> OrreryError {
    let Err(error) = result else {
        panic!("not refused as {reason}");
    };
    assert!(error.is(ErrorCode::StoreFormat), "{error:?}");
    assert_eq!(error.detail("reason"), Some(&json!(reason)), "{error:?}");
    error
}

/// This test program again, running only the test `name` with this role: another process.
pub fn child(name: &str, role: &str) -> std::process::Command {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", name, "--nocapture"])
        .env("ORRERY_TEST_ROLE", role);
    command
}

/// What [`child`] was given, in the child; `None` in the test run itself.
pub fn child_role() -> Option<String> {
    std::env::var("ORRERY_TEST_ROLE").ok()
}
