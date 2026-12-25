//! The `orrery-daemon` program.

use std::process::ExitCode;

use orrery_daemon::launch::Launch;

#[expect(unsafe_code)]
fn main() -> ExitCode {
    // An agent runs this same program as Orrery's pre-tool hook. It is asked first, so that nothing
    // of the daemon's can write to the hook's output. It starts no thread when it returns.
    orrery_guards::pre_tool_hook_program::run_if_asked();
    // SAFETY: nothing above started a thread, so there is no other one.
    let launch = unsafe { Launch::take() };
    orrery_daemon::program::run(launch, std::env::args_os().skip(1).collect())
}
