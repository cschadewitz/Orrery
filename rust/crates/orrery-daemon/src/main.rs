//! The `orrery-daemon` program.

use std::process::ExitCode;

use orrery_daemon::launch::Launch;

#[expect(unsafe_code)]
fn main() -> ExitCode {
    // SAFETY: this is the program's first statement, so there is no other thread.
    let launch = unsafe { Launch::take() };
    orrery_daemon::program::run(launch, std::env::args_os().skip(1).collect())
}
