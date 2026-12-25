//! Submissions under an idempotency key: the fixture with retry claims, and over files with the launches of
//! the daemon's own configuration generations.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::time::SystemTime;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_admission::launch::{CapturedLaunch, LaunchCheck, LaunchSelection, Launches, RecordedLaunch};
use orrery_admission::program::RequestSubmissionService;
use orrery_base::{ErrorCode, Json, OrreryError, Result, Subscription};
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaimStore, RetryFaults, RetryLookup, RetryOperationKind, RetryOptions, RetryResult,
};
use orrery_model::submission::{SubmissionAuthority as _, SubmissionResult};
use orrery_model::{OrreryEvent, OrreryEventInput, SubmissionCommand};
use orrery_plan::FileAdmissionStore;
use orrery_run::generation::WorkflowIdentity;
use orrery_run::orchestrator::StartRunOptions;
use orrery_store::admission_retry_store::{FileRetryClaimStore, RetryClaimStoreOptions};
use orrery_store::*;
use tokio::sync::Notify;

use crate::fixture::*;

pub struct Faults;

impl RetryFaults for Faults {
    fn conflict(&self) -> OrreryError {
        OrreryError::new(ErrorCode::RetryConflict, "Conflict")
    }
    fn limit(&self) -> OrreryError {
        OrreryError::new(ErrorCode::RetryLimit, "Limit")
    }
}

pub fn file_claims(dir: &str, execution: Rc<dyn ExecutionStore>, lock_timeout_ms: i64) -> FileRetryClaimStore {
    let options = RetryClaimStoreOptions {
        store_dir: dir.to_owned(),
        execution,
        faults: Rc::new(Faults),
        limits: None,
        lock_timeout_ms: Some(lock_timeout_ms),
    };
    FileRetryClaimStore::new(options).unwrap()
}

/// The caller of the claims themselves, who may ask nothing: the service must check on its own.
struct Scope {
    authority: Rc<Authority>,
    checks: bool,
}

#[async_trait(?Send)]
impl RetryAuthority for Scope {
    fn principal_id(&self) -> &str {
        &self.authority.actor().principal_id
    }
    fn workspace_id(&self) -> &str {
        self.authority.workspace_id()
    }
    async fn authorize(&self, command: &Json) -> Result<()> {
        if !self.checks {
            return Ok(());
        }
        let command = SubmissionCommand {
            workflow_id: command["workflowId"].as_str().map(str::to_owned),
            ..SubmissionCommand::new(String::new(), String::new())
        };
        self.authority.authorize(&command).await
    }
}

/// A service with its own claims, over the stores of a fixture.
pub struct Keyed {
    pub store: Rc<dyn RetryClaimStore>,
    pub claims: Rc<RegisteredRetryClaims>,
    pub service: RequestSubmissionService,
    authority: Rc<Authority>,
    scope: Rc<Scope>,
}

pub fn keyed(key: &str) -> RetryOptions {
    RetryOptions {
        idempotency_key: Some(key.to_owned()),
    }
}

impl Keyed {
    pub fn new(f: &Fixture, launches: Rc<dyn Launches>, store: Rc<dyn RetryClaimStore>, checks: bool) -> Self {
        let claims = Rc::new(RegisteredRetryClaims::new(store.clone(), Rc::new(Faults)));
        Keyed {
            store,
            service: f.retrying(launches, claims.clone()),
            claims,
            authority: f.authority.clone(),
            scope: Rc::new(Scope {
                authority: f.authority.clone(),
                checks,
            }),
        }
    }

    /// "Build it" with other fields, always under the same key.
    pub async fn submit(&self, changes: Json) -> Result<RetryResult<SubmissionResult>> {
        let authority = self.authority.clone();
        self.service
            .submit_retry(&command(changes), keyed("same-intent"), authority)
            .await
    }

    async fn authorized<T>(&self, action: impl Future<Output = T>) -> T {
        self.service.with_retry_authority(self.authority.clone(), action).await
    }

    pub async fn inspect(&self, operation_id: &str) -> Result<RetryResult<Json>> {
        self.authorized(self.claims.inspect(operation_id, &*self.scope)).await
    }

    pub async fn reconcile(&self, operation_id: &str) -> Result<RetryResult<Json>> {
        self.authorized(self.claims.reconcile(operation_id, self.scope.clone()))
            .await
    }

    pub async fn find(&self) -> Result<RetryLookup<Json>> {
        let kind = RetryOperationKind::RequestSubmit;
        self.authorized(self.claims.find(kind, "same-intent", &*self.scope))
            .await
    }
}

/// The first answer as a replay gives it.
pub fn replayed<T: Clone>(first: &RetryResult<T>) -> RetryResult<T> {
    match first.clone() {
        RetryResult::Resolved {
            operation_id, result, ..
        } => RetryResult::Resolved {
            operation_id,
            replayed: true,
            result,
        },
        waiting => waiting,
    }
}

/// The admission's id, its Request's and its run's.
#[track_caller]
pub fn receipt(answer: &RetryResult<SubmissionResult>) -> (String, String, String) {
    accepted(answer.result().unwrap_or_else(|| panic!("no answer yet: {answer:?}")))
}

#[track_caller]
pub fn refused<T: std::fmt::Debug>(answer: Result<T>) -> ErrorCode {
    answer.unwrap_err().code().clone()
}

/// What the next capture of a launch does beside capturing it.
pub enum Next {
    Nothing,
    /// The provider says that it does not record admissions.
    Uncorrelated,
    /// Something happens once the launch was checked.
    Checked(Rc<dyn Fn()>),
    /// Says that it began, then waits.
    Held {
        entered: Rc<Notify>,
        release: Rc<Notify>,
    },
    /// The configuration has moved.
    Stale,
}

/// The launches of the configuration generations, counted. A restored launch is no capture.
pub struct Capturing {
    generations: Rc<ConfigurationGenerations>,
    pub next: RefCell<VecDeque<Next>>,
    pub captured: Cell<usize>,
    pub started: Rc<Cell<usize>>,
    /// Runs when a run was started, before whoever started it knows.
    pub on_start: Rc<dyn Fn()>,
}

impl Capturing {
    pub fn over(generations: Rc<ConfigurationGenerations>, on_start: impl Fn() + 'static) -> Rc<Self> {
        Rc::new(Capturing {
            generations,
            next: RefCell::default(),
            captured: Cell::new(0),
            started: Rc::default(),
            on_start: Rc::new(on_start),
        })
    }

    fn launch(&self, own: Rc<dyn CapturedLaunch>) -> Launch {
        Launch {
            own,
            uncorrelated: false,
            checked: Rc::new(|| ()),
            started: self.started.clone(),
            on_start: self.on_start.clone(),
        }
    }
}

struct Launch {
    own: Rc<dyn CapturedLaunch>,
    uncorrelated: bool,
    checked: Rc<dyn Fn()>,
    started: Rc<Cell<usize>>,
    on_start: Rc<dyn Fn()>,
}

#[async_trait(?Send)]
impl CapturedLaunch for Launch {
    fn generation_id(&self) -> &str {
        self.own.generation_id()
    }
    fn workflow(&self) -> &WorkflowIdentity {
        self.own.workflow()
    }
    fn correlates_admissions(&self) -> bool {
        !self.uncorrelated && self.own.correlates_admissions()
    }
    fn takes_reserved_run_ids(&self) -> bool {
        self.own.takes_reserved_run_ids()
    }
    async fn validate_start_run(&self, options: StartRunOptions) -> Result<LaunchCheck> {
        let check = self.own.validate_start_run(options).await?;
        (self.checked)();
        Ok(check)
    }
    async fn start_run(&self, options: StartRunOptions) -> Result<String> {
        self.started.set(self.started.get() + 1);
        let run_id = self.own.start_run(options).await?;
        (self.on_start)();
        Ok(run_id)
    }
}

#[async_trait(?Send)]
impl Launches for Capturing {
    async fn capture_launch(&self, selection: LaunchSelection) -> Result<Rc<dyn CapturedLaunch>> {
        self.captured.set(self.captured.get() + 1);
        let next = self.next.borrow_mut().pop_front().unwrap_or(Next::Nothing);
        match &next {
            Next::Held { entered, release } => {
                entered.notify_one();
                release.notified().await;
            }
            Next::Stale => {
                return Err(OrreryError::new(
                    ErrorCode::ConfigStale,
                    "generation moved after claim publication",
                ));
            }
            _ => {}
        }
        let mut launch = self.launch(self.generations.capture_launch(selection).await?);
        match next {
            Next::Uncorrelated => launch.uncorrelated = true,
            Next::Checked(work) => launch.checked = work,
            _ => {}
        }
        Ok(Rc::new(launch))
    }

    async fn restore_launch(&self, recorded: RecordedLaunch, request_id: &str) -> Result<Rc<dyn CapturedLaunch>> {
        let own = self.generations.restore_launch(recorded, request_id).await?;
        Ok(Rc::new(self.launch(own)))
    }

    async fn restore_direct_launch(&self, _: RecordedLaunch) -> Result<Rc<dyn CapturedLaunch>> {
        unimplemented!()
    }
}

/// Events whose authenticated read a test follows.
pub struct Synced {
    own: Rc<dyn EventStore>,
    /// Runs after each such read, and may refuse it.
    pub on_sync: RefCell<Rc<dyn Fn() -> Result<()>>>,
}

#[async_trait(?Send)]
impl EventSync for Synced {
    async fn synchronize_event(&self, expected: &OrreryEvent) -> Result<OrreryEvent> {
        let sync = self.own.event_sync().expect("stores of files");
        let original = sync.synchronize_event(expected).await?;
        let check = self.on_sync.borrow().clone();
        check()?;
        Ok(original)
    }
}

#[async_trait(?Send)]
impl EventStore for Synced {
    fn protects(&self) -> bool {
        self.own.protects()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        Some(self)
    }
    fn journal(&self) -> Option<&dyn EventJournal> {
        self.own.journal()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.own.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.own.read(run_id).await
    }
    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.own.read_range(run_id, range).await
    }
    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.own.last_seq(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.own.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.own.subscribe(listener, filter)
    }
}

/// Every file of a store, with when it was last written: a write of the same text shows too.
#[derive(PartialEq)]
pub struct Snapshot(BTreeMap<String, (SystemTime, Vec<u8>)>);

impl Snapshot {
    pub fn of(folder: &Folder) -> Self {
        fn walk(root: &Path, dir: &Path, files: &mut BTreeMap<String, (SystemTime, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, files);
                    continue;
                }
                let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                let written = path.metadata().unwrap().modified().unwrap();
                files.insert(name, (written, std::fs::read(&path).unwrap()));
            }
        }
        let mut files = BTreeMap::new();
        let root = Path::new(folder.path());
        walk(root, root, &mut files);
        Snapshot(files)
    }

    /// The files that were written, added or removed since.
    pub fn changed(&self, folder: &Folder) -> Vec<String> {
        let Snapshot(now) = Self::of(folder);
        let names = self.0.keys().chain(now.keys());
        let mut changed: Vec<String> = names
            .filter(|name| self.0.get(*name) != now.get(*name))
            .cloned()
            .collect();
        changed.sort();
        changed.dedup();
        changed
    }
}

/// Keyed submissions over files, launched as the daemon launches them.
pub struct Retrying {
    pub f: Fixture,
    pub events: Rc<Synced>,
    pub launches: Rc<Capturing>,
    pub own: Keyed,
    pub folder: Folder,
}

impl Retrying {
    pub async fn open(options: Options) -> Self {
        let folder = Folder::new();
        let mut events = None;
        let stores = |clock| {
            let mut stores = file_stores(folder.path(), Some(clock), None).unwrap();
            let synced = Rc::new(Synced {
                own: stores.events,
                on_sync: RefCell::new(Rc::new(|| Ok(()))),
            });
            stores.events = synced.clone();
            events = Some(synced);
            stores
        };
        let admissions = Rc::new(FileAdmissionStore::new(folder.path()));
        let f = Fixture::over(stores, admissions, options).await;
        let launches = Capturing::over(f.launches.generations.clone(), || ());
        let store = Rc::new(file_claims(folder.path(), f.stores.execution.clone(), 2_000));
        Retrying {
            own: Keyed::new(&f, launches.clone(), store, false),
            events: events.expect("the stores were opened"),
            launches,
            f,
            folder,
        }
    }

    /// Another service, whose claims are read from the same files.
    pub fn another(&self, lock_timeout_ms: i64) -> Keyed {
        let store = file_claims(self.folder.path(), self.f.stores.execution.clone(), lock_timeout_ms);
        self.under(Rc::new(store))
    }

    pub fn under(&self, store: Rc<dyn RetryClaimStore>) -> Keyed {
        Keyed::new(&self.f, self.launches.clone(), store, false)
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot::of(&self.folder)
    }

    pub async fn runs(&self) -> Vec<String> {
        self.f.engine.list_runs().await
    }
}
