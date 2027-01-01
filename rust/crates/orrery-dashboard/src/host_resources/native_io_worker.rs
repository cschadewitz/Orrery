//! The dedicated telemetry thread: synchronous fixed-file I/O that never uses the runtime's shared
//! blocking threads.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use super::native_io::{
    NativeIoCode, NativeIoOperation, NativeIoRequest, NativeIoRequests, NativeIoResponse, NativeIoResponses,
    NativeIoValue,
};
use super::node_os::{read_os_cpu, read_os_memory};
use super::parsers::{CpuCounters, Parsed, SourceError};
use super::sources::{StorageReading, is_plain_name};
use orrery_protocol::host_resources::{ResourceMemory, StorageBacking};
use orrery_sys::error::{SysResult, code_of};
use orrery_sys::fs::sync as fs;

const FIXED_READS: [&str; 7] = [
    "/proc/stat",
    "/proc/meminfo",
    "/proc/vmstat",
    "/proc/sys/kernel/random/boot_id",
    "/proc/self/auxv",
    "/proc/self/cgroup",
    "/proc/self/mountinfo",
];
const CGROUP_FILES: [&str; 4] = ["cpu.max", "memory.max", "memory.current", "cpuset.cpus.effective"];

fn allowed_read(path: &str) -> bool {
    if FIXED_READS.contains(&path) {
        return true;
    }
    let Some(rest) = path.strip_prefix("/sys/fs/cgroup/") else {
        return false;
    };
    let mut parts: Vec<&str> = rest.split('/').collect();
    let file = parts.pop().unwrap_or_default();
    parts.len() <= 8
        && parts
            .iter()
            .all(|part| *part != "." && *part != ".." && is_plain_name(part))
        && CGROUP_FILES.contains(&file)
}

/// The whole source, if it is at most `source_bytes` long. Each call asks for all that is left, so the
/// kernel gives a /proc file as it is at one moment instead of piece by piece.
fn bounded_bytes(mut source: impl Read, source_bytes: usize) -> Result<Vec<u8>, NativeIoCode> {
    let mut bytes = vec![0; source_bytes + 1];
    let mut offset = 0;
    while offset < bytes.len() {
        match source.read(&mut bytes[offset..]) {
            Ok(0) => break,
            Ok(count) => offset += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(code(code_of(&error))),
        }
    }
    if offset > source_bytes {
        return Err(NativeIoCode::InvalidSource);
    }
    bytes.truncate(offset);
    Ok(bytes)
}

/// What a caller is told of an error with Node's `code`.
fn code(code: &str) -> NativeIoCode {
    match code {
        "ENOENT" => NativeIoCode::Enoent,
        "EACCES" => NativeIoCode::Eacces,
        "EPERM" => NativeIoCode::Eperm,
        _ => NativeIoCode::SourceFailed,
    }
}

/// What a caller is told of a source that was read and cannot be used.
fn unusable(error: SourceError) -> NativeIoCode {
    match error {
        SourceError::UnsupportedSource => NativeIoCode::UnsupportedSource,
        SourceError::SourceFailed => NativeIoCode::SourceFailed,
        SourceError::InvalidSource | SourceError::ScopeUnverified => NativeIoCode::InvalidSource,
    }
}

/// What `statfs` and `stat` say about a path.
#[derive(Clone, Copy)]
struct FileSystemStats {
    kind: u64,
    block_size: u64,
    blocks: u64,
    /// Blocks an ordinary user may still take, not the reserve kept for root.
    available_blocks: u64,
    device: u64,
}

fn storage_reading(stats: &FileSystemStats) -> Result<StorageReading, NativeIoCode> {
    // ext, XFS, btrfs, ZFS, F2FS and NTFS.
    const DISKS: [u64; 6] = [0xef53, 0x5846_5342, 0x9123_683e, 0x2fc1_2fc1, 0xf2f5_2010, 0x5346_544e];
    const TMPFS: u64 = 0x0102_1994;
    let bytes = |blocks: u64| {
        let bytes = u128::from(blocks) * u128::from(stats.block_size);
        let safe = i64::try_from(bytes)
            .ok()
            .filter(|bytes| *bytes <= orrery_js::number::MAX_SAFE_INTEGER);
        safe.ok_or(NativeIoCode::InvalidSource)
    };
    Ok(StorageReading {
        total_bytes: bytes(stats.blocks)?,
        available_bytes: bytes(stats.available_blocks)?,
        device: stats.device.to_string(),
        backing: match stats.kind {
            TMPFS => StorageBacking::Tmpfs,
            kind if DISKS.contains(&kind) => StorageBacking::Disk,
            _ => StorageBacking::Unknown,
        },
    })
}

fn file_system_stats(path: &Path) -> SysResult<FileSystemStats> {
    let stats = fs::statfs(path)?;
    Ok(FileSystemStats {
        kind: stats.kind,
        block_size: stats.block_size,
        blocks: stats.blocks,
        available_blocks: stats.available_blocks,
        device: fs::stat(path)?.dev,
    })
}

/// The system calls of the worker.
trait NativeFiles {
    type Source: Read;
    fn open(&self, path: &Path) -> io::Result<Self::Source>;
    fn file_system_stats(&self, path: &Path) -> SysResult<FileSystemStats>;
    fn cpu(&self) -> Parsed<CpuCounters>;
    fn memory(&self) -> Parsed<ResourceMemory>;
}

struct SystemFiles;

impl NativeFiles for SystemFiles {
    type Source = File;
    fn open(&self, path: &Path) -> io::Result<File> {
        File::open(path)
    }
    fn file_system_stats(&self, path: &Path) -> SysResult<FileSystemStats> {
        file_system_stats(path)
    }
    fn cpu(&self) -> Parsed<CpuCounters> {
        read_os_cpu()
    }
    fn memory(&self) -> Parsed<ResourceMemory> {
        read_os_memory()
    }
}

fn execute_native_request(
    files: &impl NativeFiles,
    request: &NativeIoRequest,
    storage_paths: &[String],
    source_bytes: usize,
) -> NativeIoResponse {
    let refused = Err(NativeIoCode::InvalidSource);
    let result = match &request.operation {
        NativeIoOperation::Cpu => files.cpu().map_err(unusable).map(NativeIoValue::Cpu),
        NativeIoOperation::Memory => files.memory().map_err(unusable).map(NativeIoValue::Memory),
        NativeIoOperation::Read(path) | NativeIoOperation::Storage(path) if path.len() > 4096 => refused,
        NativeIoOperation::Read(path) if !allowed_read(path) => refused,
        NativeIoOperation::Read(path) => files
            .open(Path::new(path))
            .map_err(|error| code(code_of(&error)))
            .and_then(|source| bounded_bytes(source, source_bytes))
            .map(NativeIoValue::Bytes),
        NativeIoOperation::Storage(path) if !storage_paths.contains(path) => refused,
        NativeIoOperation::Storage(path) => files
            .file_system_stats(Path::new(path))
            .map_err(|error| code(error.code))
            .and_then(|stats| storage_reading(&stats))
            .map(NativeIoValue::Storage),
    };
    NativeIoResponse { id: request.id, result }
}

/// The thread's body: it ends when the collector closes its queue or goes away.
pub(super) fn run_native_io_worker(
    requests: &NativeIoRequests,
    responses: &NativeIoResponses,
    storage_paths: &[String],
    source_bytes: usize,
) {
    for request in requests {
        let response = execute_native_request(&SystemFiles, &request, storage_paths, source_bytes);
        if responses.send(response).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::super::SOURCE_BYTES;
    use super::*;
    use orrery_sys::NodeError;

    /// Files the test makes up, and what the worker asked of them.
    struct FakeFiles {
        /// What a file holds, or the errno and the text its opening fails with.
        source: Vec<u8>,
        denied: Option<fn() -> io::Error>,
        stats: Option<FileSystemStats>,
        /// Why the machine's CPU and memory cannot be used.
        unusable: SourceError,
        opened: RefCell<Vec<String>>,
        measured: RefCell<Vec<String>>,
        /// The length each read asked for.
        reads: Rc<RefCell<Vec<usize>>>,
        closed: Rc<Cell<usize>>,
    }

    impl Default for FakeFiles {
        fn default() -> Self {
            FakeFiles {
                source: Vec::new(),
                denied: None,
                stats: None,
                unusable: SourceError::InvalidSource,
                opened: RefCell::default(),
                measured: RefCell::default(),
                reads: Rc::default(),
                closed: Rc::default(),
            }
        }
    }

    struct FakeFile {
        left: io::Cursor<Vec<u8>>,
        reads: Rc<RefCell<Vec<usize>>>,
        closed: Rc<Cell<usize>>,
    }

    impl Read for FakeFile {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            self.reads.borrow_mut().push(into.len());
            self.left.read(into)
        }
    }

    impl Drop for FakeFile {
        fn drop(&mut self) {
            self.closed.set(self.closed.get() + 1);
        }
    }

    impl NativeFiles for FakeFiles {
        type Source = FakeFile;
        fn open(&self, path: &Path) -> io::Result<FakeFile> {
            self.opened.borrow_mut().push(path.to_string_lossy().into_owned());
            if let Some(denied) = self.denied {
                return Err(denied());
            }
            Ok(FakeFile {
                left: io::Cursor::new(self.source.clone()),
                reads: self.reads.clone(),
                closed: self.closed.clone(),
            })
        }
        fn file_system_stats(&self, path: &Path) -> SysResult<FileSystemStats> {
            self.measured.borrow_mut().push(path.to_string_lossy().into_owned());
            self.stats.ok_or_else(|| NodeError::of("ENOENT", "statfs"))
        }
        fn cpu(&self) -> Parsed<CpuCounters> {
            Err(self.unusable)
        }
        fn memory(&self) -> Parsed<ResourceMemory> {
            Err(self.unusable)
        }
    }

    fn execute(
        files: &impl NativeFiles,
        operation: fn(String) -> NativeIoOperation,
        path: &str,
        paths: &[&str],
    ) -> Result<NativeIoValue, NativeIoCode> {
        let request = NativeIoRequest {
            id: 1,
            operation: operation(path.to_owned()),
        };
        let paths: Vec<String> = paths.iter().map(|path| (*path).to_owned()).collect();
        let response = execute_native_request(files, &request, &paths, SOURCE_BYTES);
        assert_eq!(response.id, 1);
        response.result
    }

    #[test]
    fn reads_no_more_than_source_bytes_and_one_and_closes_oversized_sources() {
        let files = |length| FakeFiles {
            source: vec![b'A'; length],
            ..FakeFiles::default()
        };
        let oversized = files(SOURCE_BYTES + 100);
        let read = execute(&oversized, NativeIoOperation::Read, "/proc/stat", &[]);
        assert_eq!(read, Err(NativeIoCode::InvalidSource));
        assert_eq!(*oversized.reads.borrow(), [SOURCE_BYTES + 1]);
        assert_eq!(oversized.closed.get(), 1);
        // The longest that is taken comes whole from the first call; the second finds the end.
        let longest = files(SOURCE_BYTES);
        let read = execute(&longest, NativeIoOperation::Read, "/proc/stat", &[]);
        assert_eq!(read, Ok(NativeIoValue::Bytes(vec![b'A'; SOURCE_BYTES])));
        assert_eq!(*longest.reads.borrow(), [SOURCE_BYTES + 1, 1]);
        assert_eq!(longest.closed.get(), 1);
        assert_eq!(*longest.opened.borrow(), ["/proc/stat"]);
    }

    #[test]
    fn rejects_non_fixed_reads_traversal_and_unconfigured_storage_without_native_calls() {
        let files = FakeFiles::default();
        let refused = Err(NativeIoCode::InvalidSource);
        let deep = format!("/sys/fs/cgroup/{}cpu.max", "a/".repeat(9));
        let long = format!("/sys/fs/cgroup/{}/cpu.max", "a".repeat(4096));
        for path in [
            "/etc/passwd",
            "/sys/fs/cgroup/../secret/cpu.max",
            "/sys/fs/cgroup/a/procs",
            "/sys/fs/cgroup//cpu.max",
            "/sys/fs/cgroup/a b/cpu.max",
            &deep,
            &long,
        ] {
            assert_eq!(execute(&files, NativeIoOperation::Read, path, &[]), refused, "{path}");
        }
        for paths in [&[][..], &["/bootstrap"]] {
            let measured = execute(&files, NativeIoOperation::Storage, "/arbitrary", paths);
            assert_eq!(measured, refused);
        }
        assert!(files.opened.borrow().is_empty());
        assert!(files.measured.borrow().is_empty());
        for path in ["/sys/fs/cgroup/cpu.max", "/sys/fs/cgroup/a.slice/b@1:x/memory.max"] {
            assert!(allowed_read(path), "{path}");
        }
    }

    #[test]
    fn uses_bavail_and_recognizes_tmpfs_while_keeping_virtual_and_unknown_backing_explicit() {
        let stats = FileSystemStats {
            kind: 0x794c_7630,
            block_size: 4096,
            blocks: 100,
            available_blocks: 10,
            device: 42,
        };
        let measure = |stats| {
            let files = FakeFiles {
                stats: Some(stats),
                ..FakeFiles::default()
            };
            execute(&files, NativeIoOperation::Storage, "/bootstrap", &["/bootstrap"])
        };
        let reading = |backing| {
            Ok(NativeIoValue::Storage(StorageReading {
                total_bytes: 409_600,
                available_bytes: 40_960,
                device: "42".to_owned(),
                backing,
            }))
        };
        let of_kind = |kind| measure(FileSystemStats { kind, ..stats });
        assert_eq!(measure(stats), reading(StorageBacking::Unknown));
        assert_eq!(of_kind(0x0102_1994), reading(StorageBacking::Tmpfs));
        assert_eq!(of_kind(0xef53), reading(StorageBacking::Disk));
        let huge = FileSystemStats {
            blocks: u64::MAX,
            ..stats
        };
        assert_eq!(measure(huge), Err(NativeIoCode::InvalidSource));
    }

    #[test]
    fn sanitizes_raw_synchronous_io_exceptions() {
        let failing = |denied: fn() -> io::Error| {
            let files = FakeFiles {
                denied: Some(denied),
                ..FakeFiles::default()
            };
            execute(&files, NativeIoOperation::Read, "/proc/stat", &[])
        };
        let denied = || io::Error::new(io::ErrorKind::PermissionDenied, "secret/private/key");
        assert_eq!(failing(denied), Err(NativeIoCode::Eacces));
        assert_eq!(failing(|| io::ErrorKind::NotFound.into()), Err(NativeIoCode::Enoent));
        assert_eq!(
            failing(|| io::Error::other("secret/private/key")),
            Err(NativeIoCode::SourceFailed)
        );
        #[cfg(unix)]
        assert_eq!(failing(|| io::Error::from_raw_os_error(1)), Err(NativeIoCode::Eperm));
    }

    #[test]
    fn says_why_the_machines_cpu_and_memory_cannot_be_used() {
        for (unusable, code) in [
            (SourceError::InvalidSource, NativeIoCode::InvalidSource),
            (SourceError::UnsupportedSource, NativeIoCode::UnsupportedSource),
            (SourceError::SourceFailed, NativeIoCode::SourceFailed),
        ] {
            let files = FakeFiles {
                unusable,
                ..FakeFiles::default()
            };
            for operation in [NativeIoOperation::Cpu, NativeIoOperation::Memory] {
                let request = NativeIoRequest { id: 7, operation };
                let response = execute_native_request(&files, &request, &[], SOURCE_BYTES);
                assert_eq!((response.id, response.result), (7, Err(code)));
            }
            assert!(files.opened.borrow().is_empty() && files.measured.borrow().is_empty());
        }
    }

    #[test]
    fn reads_and_misses_real_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source");
        std::fs::write(&path, vec![b'a'; 64]).unwrap();
        let read = |limit| bounded_bytes(SystemFiles.open(&path).unwrap(), limit);
        assert_eq!(read(64), Ok(vec![b'a'; 64]));
        assert_eq!(read(63), Err(NativeIoCode::InvalidSource));
        let missing = SystemFiles.open(&dir.path().join("none")).unwrap_err();
        assert_eq!(code(code_of(&missing)), NativeIoCode::Enoent);
    }

    #[test]
    fn reads_the_file_system_a_configured_path_is_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy();
        let read = |path: &str| execute(&SystemFiles, NativeIoOperation::Storage, path, &[path]);
        let measured = read(&path);
        let Ok(NativeIoValue::Storage(reading)) = measured else {
            panic!("not a reading: {measured:?}")
        };
        assert!(reading.total_bytes > 0 && reading.available_bytes <= reading.total_bytes);
        assert_eq!(reading.device, fs::stat(dir.path()).unwrap().dev.to_string());
        if cfg!(windows) {
            // Windows does not say which file system it is.
            assert_eq!(reading.backing, StorageBacking::Unknown);
        }
        // A file is on the file system of the directory it is in.
        let file = dir.path().join("file");
        std::fs::write(&file, "x").unwrap();
        let Ok(NativeIoValue::Storage(beside)) = read(&file.to_string_lossy()) else {
            panic!("not a reading of a file")
        };
        assert_eq!(
            (beside.total_bytes, beside.device),
            (reading.total_bytes, reading.device)
        );
        let missing = dir.path().join("none");
        assert_eq!(read(&missing.to_string_lossy()), Err(NativeIoCode::Enoent));
    }
}
