//! The hook as a process of its own, for the tests that start it (`CARGO_BIN_EXE_...`): what the
//! daemon's `main` does first, then the programs of packages/agents/test/fixtures/hook-output-guard.

fn main() {
    stuck_recorder();
    orrery_guards::pre_tool_hook_program::run_if_asked();
    #[cfg(unix)]
    fixture();
}

/// A recorder whose every write hangs for good, as a stuck file system would have it (#1000): it says
/// its process id in the file the variable names, then nothing more.
fn stuck_recorder() {
    let Some(marker) = std::env::var_os("ORRERY_TEST_STUCK_RECORDER") else {
        return;
    };
    if std::env::args().any(|arg| arg == "--record-telemetry") {
        std::fs::write(marker, std::process::id().to_string()).expect("written");
        loop {
            std::thread::park();
        }
    }
}

#[cfg(unix)]
fn fixture() {
    use orrery_guards::claude_pre_tool_hook::ClaudePreToolHookResult;
    use orrery_guards::pre_tool_hook_program::OutputGuard;

    let mut args = std::env::args().skip(1);
    let name = args.next().unwrap_or_default();
    let answer = |stdout: String| ClaudePreToolHookResult {
        exit_code: 0,
        stdout,
        stderr: String::new(),
        telemetry: None,
    };
    let guard = OutputGuard::install().expect("a guard");
    match name.as_str() {
        // A hook whose dependency prints on stdout before the hook answers "allow" (#704).
        "stray-log" => {
            println!("a dependency talking");
            guard.answer(&answer(String::new()));
        }
        // A hook where something writes to stdout directly before the hook answers "allow" (#704).
        "stray-write" => {
            print!("garbage");
            guard.answer(&answer(String::new()));
        }
        // More than the pipe that catches it holds.
        "stray-flood" => {
            print!("{}", "x".repeat(1024 * 1024));
            guard.answer(&answer(String::new()));
        }
        // A hook where something leaves with exit 0 before the hook answers (#704).
        "early-exit" => std::process::exit(0),
        // A hook that runs out of work before it answers.
        "no-answer" => {}
        // A hook that panics before it answers (#704).
        "crash" => panic!("boom"),
        // A hook where another thread panics, which on its own would end only that thread.
        "crash-aside" => {
            let _ = std::thread::spawn(|| panic!("boom")).join();
            guard.answer(&answer(String::new()));
        }
        // A hook that answers and nothing else (#704).
        "answers" => guard.answer(&answer(args.next().unwrap_or_default())),
        // Whatever happens after the answer, its code stands.
        "answers-then-crashes" => {
            guard.answer(&answer(args.next().unwrap_or_default()));
            panic!("boom")
        }
        _ => std::process::exit(9),
    }
}
