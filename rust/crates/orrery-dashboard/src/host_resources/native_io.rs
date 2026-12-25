//! Lazy isolated native I/O: a stuck telemetry system call cannot occupy the runtime's shared pool
//! of blocking threads. One dedicated thread reads for the collector and nothing else.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;
use std::sync::mpsc;

use async_trait::async_trait;
use orrery_base::{Promise, Resolver};
use tokio::sync::mpsc as replies;

use super::SOURCE_BYTES;
use super::native_io_worker::run_native_io_worker;
use super::parsers::CpuCounters;
use super::sources::StorageReading;
use orrery_protocol::host_resources::{ResourceMemory, ResourceReason};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeIoCode {
    Enoent,
    Eacces,
    Eperm,
    InvalidSource,
    UnsupportedSource,
    SourceFailed,
    Busy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeIoOperation {
    /// The bytes of the file with this path.
    Read(String),
    /// The room on the file system that this path is on.
    Storage(String),
    /// `Cpu` and `Memory` name no path: they are system calls about the whole machine (#1819).
    Cpu,
    Memory,
}

impl NativeIoOperation {
    fn path(&self) -> &str {
        match self {
            NativeIoOperation::Read(path) | NativeIoOperation::Storage(path) => path,
            NativeIoOperation::Cpu | NativeIoOperation::Memory => "",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeIoRequest {
    pub id: u64,
    pub operation: NativeIoOperation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeIoValue {
    Bytes(Vec<u8>),
    Storage(StorageReading),
    Cpu(CpuCounters),
    Memory(ResourceMemory),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeIoResponse {
    pub id: u64,
    pub result: Result<NativeIoValue, NativeIoCode>,
}

/// One request at a time, in order. The worker ends when its requests do.
pub type NativeIoRequests = mpsc::Receiver<NativeIoRequest>;
/// Where the worker answers. Dropping it means the worker is gone.
pub type NativeIoResponses = replies::UnboundedSender<NativeIoResponse>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeIoError {
    pub code: NativeIoCode,
}

impl NativeIoError {
    pub fn new(code: NativeIoCode) -> Self {
        NativeIoError { code }
    }

    pub fn reason(self) -> ResourceReason {
        match self.code {
            NativeIoCode::Eacces | NativeIoCode::Eperm => ResourceReason::PermissionDenied,
            NativeIoCode::InvalidSource => ResourceReason::InvalidSource,
            NativeIoCode::UnsupportedSource => ResourceReason::UnsupportedSource,
            NativeIoCode::Busy => ResourceReason::Busy,
            NativeIoCode::Enoent | NativeIoCode::SourceFailed => ResourceReason::SourceFailed,
        }
    }
}

impl fmt::Display for NativeIoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("host resource source unavailable")
    }
}

impl std::error::Error for NativeIoError {}

type Reply<T> = Result<T, NativeIoError>;

#[async_trait(?Send)]
pub trait NativeResourceIo {
    async fn read(&self, path: &str) -> Reply<Vec<u8>>;
    async fn storage(&self, path: &str) -> Reply<StorageReading>;
    /// Windows and macOS (#1819).
    async fn cpu(&self) -> Reply<CpuCounters>;
    async fn memory(&self) -> Reply<ResourceMemory>;
    fn close(&self);
}

const MAX_PATH_BYTES: usize = 4096;
const MAX_PENDING: usize = 4;

/// Starts the worker. False when it could not start.
pub type NativeIoWorkerFactory = Box<dyn Fn(NativeIoRequests, NativeIoResponses) -> bool>;

/// `createNativeResourceIo`. At most four queued or unsettled operations, including those whose
/// caller timed out.
#[derive(Clone)]
pub struct WorkerResourceIo(Rc<Inner>);

struct Inner {
    factory: NativeIoWorkerFactory,
    /// The running worker's queue, once it was started.
    worker: RefCell<Option<mpsc::Sender<NativeIoRequest>>>,
    closed: Cell<bool>,
    sequence: Cell<u64>,
    pending: RefCell<BTreeMap<u64, Resolver<Reply<NativeIoValue>>>>,
}

impl WorkerResourceIo {
    pub fn new(storage_paths: &[String]) -> Reply<Self> {
        let paths = storage_paths.to_vec();
        Self::with_worker(
            storage_paths,
            Box::new(move |requests, responses| {
                let paths = paths.clone();
                let work = move || run_native_io_worker(&requests, &responses, &paths, SOURCE_BYTES);
                let thread = std::thread::Builder::new().name("host-resources".to_owned());
                // Never joined: it may be stuck in a system call, which must not hold up a shutdown.
                thread.spawn(work).is_ok()
            }),
        )
    }

    pub fn with_worker(storage_paths: &[String], factory: NativeIoWorkerFactory) -> Reply<Self> {
        if storage_paths.len() > 3 || storage_paths.iter().any(|path| path.len() > MAX_PATH_BYTES) {
            return Err(NativeIoError::new(NativeIoCode::InvalidSource));
        }
        Ok(WorkerResourceIo(Rc::new(Inner {
            factory,
            worker: RefCell::default(),
            closed: Cell::new(false),
            sequence: Cell::new(0),
            pending: RefCell::default(),
        })))
    }

    async fn request(&self, operation: NativeIoOperation) -> Reply<NativeIoValue> {
        let refuse = |code| Err(NativeIoError::new(code));
        let inner = &self.0;
        if operation.path().len() > MAX_PATH_BYTES {
            return refuse(NativeIoCode::InvalidSource);
        }
        if inner.closed.get() {
            return refuse(NativeIoCode::SourceFailed);
        }
        if inner.pending.borrow().len() >= MAX_PENDING {
            return refuse(NativeIoCode::Busy);
        }
        let id = inner.sequence.get() + 1;
        inner.sequence.set(id);
        let (answer, resolver) = Promise::with_resolver();
        inner.pending.borrow_mut().insert(id, resolver);
        if !inner.post(NativeIoRequest { id, operation }) {
            inner.fail();
        }
        answer.await
    }
}

impl Inner {
    fn post(self: &Rc<Self>, request: NativeIoRequest) -> bool {
        if self.worker.borrow().is_none() {
            let (requests, queue) = mpsc::channel();
            let (responses, mut answers) = replies::unbounded_channel();
            if !(self.factory)(queue, responses) {
                return false;
            }
            *self.worker.borrow_mut() = Some(requests);
            let inner = Rc::downgrade(self);
            orrery_base::spawn(async move {
                while let Some(response) = answers.recv().await {
                    let Some(inner) = inner.upgrade() else { return };
                    inner.settle(response);
                }
                // The worker is gone: nothing pending can be answered any more.
                if let Some(inner) = inner.upgrade() {
                    inner.fail();
                }
            });
        }
        let worker = self.worker.borrow();
        worker.as_ref().is_some_and(|worker| worker.send(request).is_ok())
    }

    fn settle(&self, response: NativeIoResponse) {
        let waiting = self.pending.borrow_mut().remove(&response.id);
        if let Some(waiting) = waiting {
            waiting.resolve(response.result.map_err(NativeIoError::new));
        }
    }

    fn fail(&self) {
        self.closed.set(true);
        for waiting in self.pending.take().into_values() {
            waiting.resolve(Err(NativeIoError::new(NativeIoCode::SourceFailed)));
        }
    }
}

#[async_trait(?Send)]
impl NativeResourceIo for WorkerResourceIo {
    async fn read(&self, path: &str) -> Reply<Vec<u8>> {
        match self.request(NativeIoOperation::Read(path.to_owned())).await? {
            NativeIoValue::Bytes(bytes) if bytes.len() <= SOURCE_BYTES => Ok(bytes),
            _ => Err(NativeIoError::new(NativeIoCode::InvalidSource)),
        }
    }

    async fn storage(&self, path: &str) -> Reply<StorageReading> {
        match self.request(NativeIoOperation::Storage(path.to_owned())).await? {
            NativeIoValue::Storage(reading) => Ok(reading),
            _ => Err(NativeIoError::new(NativeIoCode::InvalidSource)),
        }
    }

    async fn cpu(&self) -> Reply<CpuCounters> {
        match self.request(NativeIoOperation::Cpu).await? {
            NativeIoValue::Cpu(counters) => Ok(counters),
            _ => Err(NativeIoError::new(NativeIoCode::InvalidSource)),
        }
    }

    async fn memory(&self) -> Reply<ResourceMemory> {
        match self.request(NativeIoOperation::Memory).await? {
            NativeIoValue::Memory(reading) => Ok(reading),
            _ => Err(NativeIoError::new(NativeIoCode::InvalidSource)),
        }
    }

    fn close(&self) {
        self.0.fail();
        // The worker ends once its queue does, after whatever call it is in.
        *self.0.worker.borrow_mut() = None;
    }
}

#[cfg(test)]
mod tests {
    use super::super::sources::{SourceFailure, failure_reason};
    use super::*;
    use crate::testing::run;
    use orrery_testkit::{local_paused, settle};
    use std::time::Duration;
    use tokio::time::{sleep, timeout};

    /// Both ends of a worker the test plays itself, and how many were started.
    #[derive(Clone, Default)]
    struct FakeWorker {
        ends: Rc<RefCell<Option<(NativeIoRequests, NativeIoResponses)>>>,
        started: Rc<Cell<usize>>,
    }

    impl FakeWorker {
        fn io(&self) -> WorkerResourceIo {
            let own = self.clone();
            let factory = Box::new(move |requests, responses| {
                own.started.set(own.started.get() + 1);
                *own.ends.borrow_mut() = Some((requests, responses));
                true
            });
            WorkerResourceIo::with_worker(&[], factory).unwrap()
        }
        fn requests(&self) -> Vec<NativeIoRequest> {
            let ends = self.ends.borrow();
            ends.as_ref()
                .map(|(requests, _)| requests.try_iter().collect())
                .unwrap_or_default()
        }
        fn reply(&self, id: u64, result: Result<&[u8], NativeIoCode>) {
            self.answer(id, result.map(|bytes| NativeIoValue::Bytes(bytes.to_vec())));
        }
        fn answer(&self, id: u64, result: Result<NativeIoValue, NativeIoCode>) {
            let ends = self.ends.borrow();
            let (_, responses) = ends.as_ref().expect("a worker");
            responses.send(NativeIoResponse { id, result }).unwrap();
        }
    }

    fn read(io: &WorkerResourceIo, path: &str) -> Promise<Reply<Vec<u8>>> {
        let (io, path) = (io.clone(), path.to_owned());
        Promise::spawn(async move { io.read(&path).await })
    }

    fn failed<T>(code: NativeIoCode) -> Reply<T> {
        Err(NativeIoError::new(code))
    }

    #[test]
    fn creates_one_worker_lazily_and_performs_no_native_io_on_the_callers_thread() {
        run(async {
            let worker = FakeWorker::default();
            let io = worker.io();
            assert_eq!(worker.started.get(), 0);
            let result = read(&io, "/proc/stat");
            tokio::task::yield_now().await;
            assert_eq!(worker.started.get(), 1);
            // The caller's thread only passes the request on, and the answer is the worker's own.
            let request = NativeIoRequest {
                id: 1,
                operation: NativeIoOperation::Read("/proc/stat".to_owned()),
            };
            assert_eq!(worker.requests(), [request]);
            worker.reply(1, Ok(b"fixed fixture"));
            assert_eq!(result.await, Ok(b"fixed fixture".to_vec()));
            assert_eq!(worker.started.get(), 1);
            io.close();
        });
    }

    #[test]
    fn retains_four_hung_requests_after_caller_timeout_and_never_replaces_the_worker() {
        local_paused(async {
            let worker = FakeWorker::default();
            let io = worker.io();
            let pending: Vec<_> = (0..4).map(|_| read(&io, "/proc/stat")).collect();
            assert!(timeout(Duration::from_millis(250), pending[0].clone()).await.is_err());
            assert_eq!(io.read("/proc/stat").await, failed(NativeIoCode::Busy));
            sleep(Duration::from_mins(1)).await;
            assert_eq!(io.read("/proc/stat").await, failed(NativeIoCode::Busy));
            assert_eq!(worker.requests().len(), 4);
            assert_eq!(worker.started.get(), 1);
            worker.reply(1, Ok(b"settled"));
            assert_eq!(pending[0].clone().await, Ok(b"settled".to_vec()));
            let next = read(&io, "/proc/stat");
            tokio::task::yield_now().await;
            assert_eq!(worker.requests().len(), 1);
            io.close();
            for hung in pending.into_iter().skip(1).chain([next]) {
                assert_eq!(hung.await, failed(NativeIoCode::SourceFailed));
            }
        });
    }

    #[test]
    fn rejects_oversized_byte_replies() {
        run(async {
            let worker = FakeWorker::default();
            let io = worker.io();
            let pending = read(&io, "/proc/stat");
            tokio::task::yield_now().await;
            worker.reply(1, Ok(&vec![0; SOURCE_BYTES + 1]));
            assert_eq!(pending.await, failed(NativeIoCode::InvalidSource));
            io.close();
        });
    }

    #[test]
    fn fails_permanently_and_strips_raw_worker_failure_details() {
        run(async {
            let started = Rc::new(Cell::new(0));
            let count = started.clone();
            let factory = Box::new(move |requests: NativeIoRequests, responses: NativeIoResponses| {
                count.set(count.get() + 1);
                std::thread::spawn(move || {
                    let asked = requests.recv();
                    drop(responses);
                    panic!("credential /secret/private, asked for {asked:?}");
                });
                true
            });
            let io = WorkerResourceIo::with_worker(&[], factory).unwrap();
            let error = io.read("/proc/stat").await.unwrap_err();
            assert_eq!(error.to_string(), "host resource source unavailable");
            assert_eq!(error.code, NativeIoCode::SourceFailed);
            assert_eq!(io.read("/proc/stat").await, failed(NativeIoCode::SourceFailed));
            assert_eq!(started.get(), 1);
            io.close();
        });
    }

    #[test]
    fn preserves_only_allowlisted_errno_semantics_across_the_worker_boundary() {
        run(async {
            let worker = FakeWorker::default();
            let io = worker.io();
            let missing = read(&io, "/sys/fs/cgroup/cpu.max");
            tokio::task::yield_now().await;
            worker.reply(1, Err(NativeIoCode::Enoent));
            assert_eq!(missing.await, failed(NativeIoCode::Enoent));
            let denied = read(&io, "/proc/stat");
            tokio::task::yield_now().await;
            worker.reply(2, Err(NativeIoCode::Eacces));
            let denied = SourceFailure::from(denied.await.unwrap_err());
            assert_eq!(failure_reason(denied), ResourceReason::PermissionDenied);
            io.close();
        });
    }

    #[test]
    fn asks_for_cpu_and_memory_without_a_path_and_refuses_a_reply_of_another_kind() {
        run(async {
            let worker = FakeWorker::default();
            let io = worker.io();
            let cpu = |io: &WorkerResourceIo| {
                let io = io.clone();
                Promise::spawn(async move { io.cpu().await })
            };
            let memory = |io: &WorkerResourceIo| {
                let io = io.clone();
                Promise::spawn(async move { io.memory().await })
            };
            let asked = (cpu(&io), memory(&io), cpu(&io));
            settle().await;
            let sent: Vec<_> = worker
                .requests()
                .into_iter()
                .map(|sent| (sent.id, sent.operation))
                .collect();
            use NativeIoOperation::{Cpu, Memory};
            assert_eq!(sent, [(1, Cpu), (2, Memory), (3, Cpu)]);
            let counters = CpuCounters {
                total: 10,
                idle: 5,
                logical_cores: 2,
            };
            let reading = ResourceMemory {
                total_bytes: 10,
                available_bytes: 5,
                free_bytes: None,
            };
            worker.answer(1, Ok(NativeIoValue::Cpu(counters)));
            worker.answer(2, Ok(NativeIoValue::Memory(reading.clone())));
            worker.answer(3, Ok(NativeIoValue::Memory(reading.clone())));
            assert_eq!(asked.0.await, Ok(counters));
            assert_eq!(asked.1.await, Ok(reading));
            assert_eq!(asked.2.await, failed(NativeIoCode::InvalidSource));
            let unsupported = memory(&io);
            settle().await;
            worker.answer(4, Err(NativeIoCode::UnsupportedSource));
            let unsupported = SourceFailure::from(unsupported.await.unwrap_err());
            assert_eq!(failure_reason(unsupported), ResourceReason::UnsupportedSource);
            io.close();
        });
    }

    #[test]
    fn rejects_oversized_bootstrap_and_request_paths_before_creating_a_worker() {
        run(async {
            let long = "x".repeat(4097);
            for paths in [&[long.clone()][..], &["/a", "/b", "/c", "/d"].map(str::to_owned)] {
                let io = WorkerResourceIo::with_worker(paths, Box::new(|_, _| panic!("a worker was started")));
                assert_eq!(io.err(), Some(NativeIoError::new(NativeIoCode::InvalidSource)));
            }
            let worker = FakeWorker::default();
            let io = worker.io();
            assert_eq!(io.read(&long).await, failed(NativeIoCode::InvalidSource));
            assert_eq!(worker.started.get(), 0);
            io.close();
        });
    }

    #[test]
    fn a_worker_that_cannot_start_is_a_source_that_failed() {
        run(async {
            let io = WorkerResourceIo::with_worker(&[], Box::new(|_, _| false)).unwrap();
            assert_eq!(io.read("/proc/stat").await, failed(NativeIoCode::SourceFailed));
        });
    }
}
