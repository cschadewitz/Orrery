//! The macOS half of Node's `os`, by the calls libuv 1.52 makes.
#![allow(
    deprecated,
    reason = "libc has the Mach calls, and says that another crate has them too"
)]

use std::sync::LazyLock;

use super::{CpuTimes, Memory};

/// The machine, for the calls that measure it. Kept, because each `mach_host_self` counts one more use of
/// the same port.
static HOST: LazyLock<libc::mach_port_t> = LazyLock::new(|| {
    // SAFETY: the call takes nothing and cannot fail.
    unsafe { libc::mach_host_self() }
});

/// `uv_cpu_info`: `irq` is always 0, as there.
pub fn cpu_times() -> Vec<CpuTimes> {
    // SAFETY: the call reads a number of the system's.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks <= 0 {
        return Vec::new();
    }
    let milliseconds = 1000 / ticks;
    let mut processors = 0;
    let mut table: libc::processor_info_array_t = std::ptr::null_mut();
    let mut length = 0;
    // SAFETY: the last three are live locals, which the call fills in when it succeeds.
    let answer = unsafe {
        libc::host_processor_info(
            *HOST,
            libc::PROCESSOR_CPU_LOAD_INFO,
            &mut processors,
            &mut table,
            &mut length,
        )
    };
    if answer != libc::KERN_SUCCESS {
        return Vec::new();
    }
    // SAFETY: the call succeeded, so the table has one entry of this type for each processor and is ours
    // until it is given back below.
    let loads =
        unsafe { std::slice::from_raw_parts(table.cast::<libc::processor_cpu_load_info>(), processors as usize) };
    let times = loads.iter().map(|load| {
        let of = |state: libc::c_int| i64::from(load.cpu_ticks[state as usize]) * milliseconds;
        CpuTimes {
            user: of(libc::CPU_STATE_USER),
            nice: of(libc::CPU_STATE_NICE),
            sys: of(libc::CPU_STATE_SYSTEM),
            idle: of(libc::CPU_STATE_IDLE),
            irq: 0,
        }
    });
    let times = times.collect();
    let bytes = length as usize * size_of::<libc::integer_t>();
    // SAFETY: the table came from `host_processor_info` with this length, and `loads` is not used after this.
    unsafe { libc::vm_deallocate(libc::mach_task_self(), table as libc::vm_address_t, bytes) };
    times
}

/// `uv_get_total_memory`, `uv_get_available_memory` and `uv_get_free_memory`. "Available" counts what macOS
/// can take back at once beside the free pages: it keeps few pages free by design.
pub fn memory() -> Memory {
    let mut memory = Memory::default();
    let mut size = size_of::<u64>();
    // SAFETY: the name is NUL-terminated, and `size` is the size of the number the call writes.
    let answer = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut memory.total).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if answer != 0 {
        memory.total = 0;
    }
    // SAFETY: all-zero bytes are a valid value of this plain structure.
    let mut pages: libc::vm_statistics = unsafe { std::mem::zeroed() };
    let mut length = (size_of::<libc::vm_statistics>() / size_of::<libc::integer_t>()) as libc::mach_msg_type_number_t;
    // SAFETY: `pages` is a live local, and `length` is how many numbers it has room for.
    let answer = unsafe { libc::host_statistics(*HOST, libc::HOST_VM_INFO, (&raw mut pages).cast(), &mut length) };
    if answer != libc::KERN_SUCCESS {
        return memory;
    }
    // SAFETY: the call reads a number of the system's.
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(0);
    let of = |counts: &[libc::natural_t]| counts.iter().map(|count| u64::from(*count)).sum::<u64>() * page;
    memory.free = of(&[pages.free_count]);
    memory.available = of(&[pages.free_count, pages.inactive_count, pages.purgeable_count]);
    memory
}
