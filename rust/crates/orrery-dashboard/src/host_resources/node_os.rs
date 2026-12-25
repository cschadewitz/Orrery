//! CPU and memory on Windows and macOS (#1819), read through the system calls that Node makes: no process
//! is started. The worker calls `read_os_cpu` and `read_os_memory`; the two pure functions beneath them
//! decide what a reading means and are what the tests drive.
//!
//! The TypeScript refuses macOS memory from a libuv before 1.52, whose "available" is the free pages alone.
//! This daemon counts what macOS can take back itself (`orrery_sys::os::memory`), so there is no version to
//! ask for.

use orrery_protocol::host_resources::ResourceMemory;
use orrery_sys::os::{CpuTimes, Memory};

use super::parsers::{CpuCounters, Parsed, SourceError, safe, sum};

/// `irq` is left out on purpose: Windows counts interrupt time inside kernel time, so `sys` already has
/// it, and macOS always reports zero. A failed call answers with an empty list, which is a failure here
/// and never "no load".
pub fn os_cpu_counters(times: &[CpuTimes]) -> Parsed<CpuCounters> {
    if times.is_empty() {
        return Err(SourceError::SourceFailed);
    }
    let (mut busy, mut idle) = (0, 0);
    for one in times {
        busy = sum([busy, safe(one.user)?, safe(one.nice)?, safe(one.sys)?])?;
        idle = sum([idle, safe(one.idle)?])?;
    }
    Ok(CpuCounters {
        total: sum([busy, idle])?,
        idle,
        logical_cores: times.len() as i64,
    })
}

/// A failed call answers zero, so a zero total or available is a failure, not a reading.
pub fn os_memory(platform: &str, read: Memory) -> Parsed<ResourceMemory> {
    if platform != "win32" && platform != "darwin" {
        return Err(SourceError::UnsupportedSource);
    }
    let bytes = |value: u64| safe(i64::try_from(value).unwrap_or(i64::MAX));
    let total_bytes = bytes(read.total)?;
    let available_bytes = bytes(read.available)?;
    if total_bytes == 0 || available_bytes == 0 {
        return Err(SourceError::SourceFailed);
    }
    // Windows' "free" is the same available figure under another name, so it is not repeated as one.
    let free_bytes = if platform == "win32" || read.free == 0 {
        None
    } else {
        Some(bytes(read.free)?)
    };
    if available_bytes > total_bytes || free_bytes.is_some_and(|free| free > total_bytes) {
        return Err(SourceError::InvalidSource);
    }
    Ok(ResourceMemory {
        total_bytes,
        available_bytes,
        free_bytes,
    })
}

pub fn read_os_cpu() -> Parsed<CpuCounters> {
    os_cpu_counters(&orrery_sys::os::cpu_times())
}
pub fn read_os_memory() -> Parsed<ResourceMemory> {
    os_memory(super::sources::node_platform(), orrery_sys::os::memory())
}

/// The first half of packages/daemon/test/host-resources-os-1819.test.ts; the collector's half is in
/// collector_os_test.rs.
#[cfg(test)]
mod tests {
    use super::*;
    use orrery_js::number::MAX_SAFE_INTEGER;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn core(user: i64, sys: i64, idle: i64, irq: i64) -> CpuTimes {
        CpuTimes {
            user,
            nice: 0,
            sys,
            idle,
            irq,
        }
    }

    fn read(total: u64, available: u64, free: u64) -> Memory {
        Memory { total, available, free }
    }

    #[test]
    fn sums_every_core_and_does_not_count_windows_interrupt_time_twice() {
        let counters = |total, idle, logical_cores| {
            Ok(CpuCounters {
                total,
                idle,
                logical_cores,
            })
        };
        let two = [core(10, 20, 70, 15), core(30, 0, 70, 5)];
        assert_eq!(os_cpu_counters(&two), counters(200, 140, 2));
        let each = CpuTimes {
            nice: 2,
            ..core(1, 3, 4, 0)
        };
        assert_eq!(os_cpu_counters(&[each]), counters(10, 4, 1));
    }

    #[test]
    fn reports_a_failed_cpu_call_as_a_failure_never_as_an_idle_machine() {
        assert_eq!(os_cpu_counters(&[]), Err(SourceError::SourceFailed));
        for bad in [-1, MAX_SAFE_INTEGER + 1, i64::MAX] {
            let read = os_cpu_counters(&[core(bad, 0, 0, 0)]);
            assert_eq!(read, Err(SourceError::InvalidSource), "{bad}");
        }
        // Each is a number JavaScript holds, and their sum is not.
        let full = [core(MAX_SAFE_INTEGER, 0, 0, 0), core(1, 0, 0, 0)];
        assert_eq!(os_cpu_counters(&full), Err(SourceError::InvalidSource));
    }

    #[test]
    fn says_windows_does_not_report_free_memory_rather_than_repeating_what_is_available() {
        let memory = os_memory("win32", read(16 * GIB, 6 * GIB, 6 * GIB)).unwrap();
        assert_eq!(memory.total_bytes, 16 << 30);
        assert_eq!((memory.available_bytes, memory.free_bytes), (6 << 30, None));
    }

    #[test]
    fn reads_macos_memory_with_its_free_pages() {
        let memory = os_memory("darwin", read(16 * GIB, 6 * GIB, GIB)).unwrap();
        assert_eq!(memory.total_bytes, 16 << 30);
        assert_eq!((memory.available_bytes, memory.free_bytes), (6 << 30, Some(1 << 30)));
    }

    #[test]
    fn treats_a_zero_which_is_how_a_failed_call_answers_as_unknown() {
        for failed in [read(0, 1, 1), read(1, 0, 0)] {
            assert_eq!(os_memory("darwin", failed), Err(SourceError::SourceFailed));
        }
        assert_eq!(os_memory("darwin", read(4, 2, 0)).unwrap().free_bytes, None);
        let invalid = Err(SourceError::InvalidSource);
        assert_eq!(os_memory("win32", read(1, 2, 2)), invalid);
        assert_eq!(os_memory("darwin", read(2, 1, 3)), invalid);
        assert_eq!(os_memory("win32", read(u64::MAX, 1, 1)), invalid);
        let unsupported = Err(SourceError::UnsupportedSource);
        assert_eq!(os_memory("linux", read(4, 2, 1)), unsupported);
    }
}
