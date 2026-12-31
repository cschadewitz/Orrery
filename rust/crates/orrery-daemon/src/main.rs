//! The `orrery-daemon` program.

use std::process::ExitCode;

use orrery_core::evals::EVAL_PATTERNS_ARGUMENT;
use orrery_daemon::launch::Launch;

#[expect(unsafe_code)]
fn main() -> ExitCode {
    // What Node does for every program before it runs, and to every child it starts.
    orrery_sys::process::survive_file_limits();
    orrery_sys::spawn::everywhere();
    // This same program holds the processes of a command hook together (#1935). It is asked before
    // the rest, because the holder has its own runtime and takes over the channel it was given.
    #[cfg(target_os = "linux")]
    if let Some(args) = hook_holder_arguments() {
        return orrery_hooks::hook_runner::hook_holder_main(&args);
    }
    // It also tries the patterns of eval graders (#2467), where it can be ended when one takes too long.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == EVAL_PATTERNS_ARGUMENT)
    {
        return orrery_core::evals::eval_patterns_main();
    }
    // An agent runs this same program as Orrery's pre-tool hook. It is asked first, so that nothing
    // of the daemon's can write to the hook's output. It starts no thread when it returns.
    orrery_guards::pre_tool_hook_program::run_if_asked();
    // Named now, before an update can replace the file: the daemon starts itself again as either of these.
    orrery_sys::process::exec_path();
    #[cfg(unix)]
    {
        orrery_sys::process::raise_open_file_limit();
        orrery_sys::process::survive_inspector_signal();
    }
    // SAFETY: nothing above started a thread, so there is no other one.
    let launch = unsafe { Launch::take() };
    #[cfg(feature = "faults")]
    orrery_daemon::lock_barrier::watch();
    orrery_daemon::program::run(launch, std::env::args_os().skip(1).collect())
}

/// The arguments after the one that makes this program a hook's holder.
#[cfg(target_os = "linux")]
fn hook_holder_arguments() -> Option<Vec<String>> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != orrery_hooks::hook_runner::HOOK_HOLDER_ARGUMENT {
        return None;
    }
    Some(args.map(|arg| arg.to_string_lossy().into_owned()).collect())
}
