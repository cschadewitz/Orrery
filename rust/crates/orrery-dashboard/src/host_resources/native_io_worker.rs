//! The dedicated telemetry thread: synchronous fixed-file I/O that never uses the runtime's shared
//! blocking threads.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use super::native_io::{
    NativeIoCode, NativeIoOperation, NativeIoRequest, NativeIoRequests, NativeIoResponse, NativeIoResponses,
    NativeIoValue,
};
use super::sources::{StorageReading, is_plain_name};
use crate::wire::host_resources::StorageBacking;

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

fn bounded_bytes(path: &Path, source_bytes: usize) -> Result<Vec<u8>, NativeIoCode> {
    let file = File::open(path).map_err(|error| code(&error))?;
    let mut bytes = Vec::new();
    let mut bounded = file.take(source_bytes as u64 + 1);
    bounded.read_to_end(&mut bytes).map_err(|error| code(&error))?;
    if bytes.len() > source_bytes {
        return Err(NativeIoCode::InvalidSource);
    }
    Ok(bytes)
}

fn code(error: &io::Error) -> NativeIoCode {
    match (error.kind(), error.raw_os_error()) {
        (io::ErrorKind::NotFound, _) => NativeIoCode::Enoent,
        (io::ErrorKind::PermissionDenied, Some(1)) => NativeIoCode::Eperm,
        (io::ErrorKind::PermissionDenied, _) => NativeIoCode::Eacces,
        _ => NativeIoCode::SourceFailed,
    }
}

/// What `statfs` and `stat` say about a path.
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

#[cfg(unix)]
fn file_system_stats(path: &Path) -> io::Result<FileSystemStats> {
    use std::os::unix::fs::MetadataExt;
    let stats = rustix::fs::statfs(path)?;
    #[allow(clippy::unnecessary_cast, reason = "these fields differ in width between platforms")]
    Ok(FileSystemStats {
        kind: stats.f_type as u64,
        block_size: stats.f_bsize as u64,
        blocks: stats.f_blocks as u64,
        available_blocks: stats.f_bavail as u64,
        device: std::fs::metadata(path)?.dev(),
    })
}

#[cfg(windows)]
fn file_system_stats(_path: &Path) -> io::Result<FileSystemStats> {
    todo!("DASHBOARD: GetDiskFreeSpaceW and the volume's serial number, through orrery-sys")
}

pub(super) fn execute_native_request(
    request: &NativeIoRequest,
    storage_paths: &[String],
    source_bytes: usize,
) -> NativeIoResponse {
    let refused = Err(NativeIoCode::InvalidSource);
    let result = match request.operation {
        _ if request.path.len() > 4096 => refused,
        NativeIoOperation::Read if !allowed_read(&request.path) => refused,
        NativeIoOperation::Read => bounded_bytes(Path::new(&request.path), source_bytes).map(NativeIoValue::Bytes),
        NativeIoOperation::Storage if !storage_paths.contains(&request.path) => refused,
        NativeIoOperation::Storage => file_system_stats(Path::new(&request.path))
            .map_err(|error| code(&error))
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
        let response = execute_native_request(&request, storage_paths, source_bytes);
        if responses.send(response).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::host_resources::HOST_RESOURCE_LIMITS;

    fn execute(operation: NativeIoOperation, path: &str, paths: &[String]) -> Result<NativeIoValue, NativeIoCode> {
        let request = NativeIoRequest {
            id: 1,
            operation,
            path: path.to_owned(),
        };
        let response = execute_native_request(&request, paths, HOST_RESOURCE_LIMITS.source_bytes);
        assert_eq!(response.id, 1);
        response.result
    }

    #[test]
    fn reads_at_most_one_byte_past_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source");
        std::fs::write(&path, vec![b'a'; 64]).unwrap();
        assert_eq!(bounded_bytes(&path, 64), Ok(vec![b'a'; 64]));
        assert_eq!(bounded_bytes(&path, 63), Err(NativeIoCode::InvalidSource));
        #[cfg(target_os = "linux")]
        assert_eq!(
            bounded_bytes(Path::new("/dev/zero"), 1024),
            Err(NativeIoCode::InvalidSource)
        );
    }

    #[test]
    fn rejects_non_fixed_reads_traversal_and_unconfigured_storage_without_native_calls() {
        let refused = Err(NativeIoCode::InvalidSource);
        let deep = format!("/sys/fs/cgroup/{}cpu.max", "a/".repeat(9));
        for path in [
            "/etc/passwd",
            "/sys/fs/cgroup/../secret/cpu.max",
            "/sys/fs/cgroup/a/procs",
            "/sys/fs/cgroup//cpu.max",
            "/sys/fs/cgroup/a b/cpu.max",
            &deep,
        ] {
            assert_eq!(execute(NativeIoOperation::Read, path, &[]), refused, "{path}");
        }
        assert_eq!(execute(NativeIoOperation::Storage, "/", &[]), refused);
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
        let overlay = StorageReading {
            total_bytes: 409_600,
            available_bytes: 40_960,
            device: "42".to_owned(),
            backing: StorageBacking::Unknown,
        };
        assert_eq!(storage_reading(&stats), Ok(overlay));
        let backing = |kind| storage_reading(&FileSystemStats { kind, ..stats }).unwrap().backing;
        assert_eq!(backing(0x0102_1994), StorageBacking::Tmpfs);
        assert_eq!(backing(0xef53), StorageBacking::Disk);
        let huge = FileSystemStats {
            blocks: u64::MAX,
            ..stats
        };
        assert_eq!(storage_reading(&huge), Err(NativeIoCode::InvalidSource));
    }

    #[test]
    fn keeps_only_the_kind_of_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(bounded_bytes(&dir.path().join("none"), 1), Err(NativeIoCode::Enoent));
        assert_eq!(
            code(&io::Error::from(io::ErrorKind::PermissionDenied)),
            NativeIoCode::Eacces
        );
        assert_eq!(
            code(&io::Error::other("secret/private/key")),
            NativeIoCode::SourceFailed
        );
        #[cfg(unix)]
        assert_eq!(code(&io::Error::from_raw_os_error(1)), NativeIoCode::Eperm);
    }

    #[cfg(unix)]
    #[test]
    fn reads_the_file_system_a_configured_path_is_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().into_owned();
        let read = execute(NativeIoOperation::Storage, &path, std::slice::from_ref(&path));
        let Ok(NativeIoValue::Storage(reading)) = read else {
            panic!("not a reading: {read:?}")
        };
        assert!(reading.total_bytes > 0 && reading.available_bytes <= reading.total_bytes);
    }
}
