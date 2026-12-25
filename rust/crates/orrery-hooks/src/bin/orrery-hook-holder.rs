//! The holder alone, for this crate's tests: they have no daemon's program to start one from.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    use orrery_hooks::hook_runner::{HOOK_HOLDER_ARGUMENT, hook_holder_main};
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.split_first() {
        Some((first, rest)) if first == HOOK_HOLDER_ARGUMENT => hook_holder_main(rest),
        _ => ExitCode::FAILURE,
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    ExitCode::FAILURE
}
