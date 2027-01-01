//! Which part of the program an invocation runs, and how it reports errors, from
//! packages/cli/src/main.ts.

use std::ffi::OsString;
use std::io::Write as _;
use std::panic::PanicHookInfo;
use std::process::ExitCode;
use std::rc::Rc;

use orrery_base::{ExecFile, JsonObject, LogLevel, OrreryError, Result, console_logger, json};
use orrery_core::util::legacy_names::warn_ignored_legacy_process_env;
use orrery_protocol::errors::{ProtocolFault, wire_error};
use tokio::task::LocalSet;

use crate::args::{self, Args};
use crate::launch::{CliHost, Launch, blocking_stdio, keep_lock_on_stdin};
use crate::serve;

const USAGE: &str = "\
orrery-daemon - the Orrery daemon

usage: orrery-daemon serve [options]
       orrery-daemon mcp --toolset <name> [--endpoint <url>]

'orrery serve --help' lists the options.
  --config <file>    orrery.config.yaml to use (default: nearest one upwards from cwd)
  --cwd <dir>        working directory (default: process cwd)
  --version          print the Orrery version and exit
";

/// What a command gets.
pub struct Context {
    pub launch: Launch,
    pub cwd: String,
    pub args: Args,
}

impl Context {
    /// A line on standard output. A reader that went away is not an error of the daemon.
    pub fn out(&self, line: &str) {
        _ = writeln!(std::io::stdout().lock(), "{line}");
    }

    /// A line on standard error.
    pub fn err(&self, line: &str) {
        _ = writeln!(std::io::stderr().lock(), "{line}");
    }
}

/// Stored and received JSON may be nested a thousand deep, which checking it takes a stack for.
/// Windows gives a program's first thread 1 MB.
const STACK: usize = 16 * 1024 * 1024;

pub fn run(launch: Result<Launch>, words: Vec<OsString>) -> ExitCode {
    blocking_stdio();
    std::panic::set_hook(Box::new(report_panic));
    let host = launch.as_ref().ok().and_then(|launch| launch.host.clone());
    let work = move || match start(launch, words) {
        Ok(code) => code,
        Err(error) => {
            report(&error, host.as_ref());
            ExitCode::FAILURE
        }
    };
    let thread = std::thread::Builder::new()
        .name("orrery".to_owned())
        .stack_size(STACK)
        .spawn(work)
        .expect("the system can start one thread");
    // The panic hook has said why.
    let code = thread.join().unwrap_or(ExitCode::FAILURE);
    orrery_sys::process::run_exit_hooks();
    code
}

fn start(launch: Result<Launch>, words: Vec<OsString>) -> Result<ExitCode> {
    let launch = launch?;
    // The CLI has said so already when it started this program.
    if launch.host.is_none() {
        warn_ignored_legacy_process_env();
    }
    // Node reads arguments as UTF-8 and replaces what is not.
    let args = args::parse(words.into_iter().map(|word| word.to_string_lossy().into_owned()))?;
    let Some(command) = args.positionals.first() else {
        if args.flags.on("version") {
            print(&format!("{}\n", launch.version()));
            return Ok(ExitCode::SUCCESS);
        }
        if args.flags.on("help") {
            print(USAGE);
            return Ok(ExitCode::SUCCESS);
        }
        complain(USAGE);
        return Ok(ExitCode::FAILURE);
    };
    if args.flags.on("help") {
        print(USAGE);
        return Ok(ExitCode::SUCCESS);
    }
    match command.as_str() {
        "serve" => {
            keep_lock_on_stdin();
            let cwd = match args.flags.text("cwd") {
                Some(cwd) => cwd.to_owned(),
                None => std::env::current_dir()
                    .map_err(OrreryError::foreign)?
                    .to_string_lossy()
                    .into_owned(),
            };
            let context = Rc::new(Context { launch, cwd, args });
            on_one_thread(serve::serve(context))?;
            Ok(ExitCode::SUCCESS)
        }
        "mcp" => {
            on_one_thread(crate::mcp::mcp(args, launch.session_token))?;
            Ok(ExitCode::SUCCESS)
        }
        other => {
            complain(&format!("unknown command '{other}'\n\n{USAGE}"));
            Ok(ExitCode::FAILURE)
        }
    }
}

/// How many calls block side by side: four times what Node's pool has. None of them waits for another.
/// Tokio would take 512, and each thread that a burst starts stays, with the memory its allocator keeps
/// for it, for as long as the daemon's sweeps give it something to do.
///
/// Windows has Tokio's number. There each read of a child's output is such a call too, and lasts until the
/// child says something: with 16 the files of the whole daemon wait once eight agents are at work.
const BLOCKING_THREADS: usize = if cfg!(windows) { 512 } else { 16 };

/// The daemon runs on this thread. Tokio's other threads only do blocking calls.
fn on_one_thread<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(BLOCKING_THREADS)
        .enable_all()
        .build()
        .map_err(OrreryError::foreign)?;
    let result = LocalSet::new().block_on(&runtime, work);
    // A blocking call that never returns must not keep the process.
    runtime.shutdown_background();
    result
}

fn report(error: &OrreryError, host: Option<&CliHost>) {
    if error.is_orrery() || ProtocolFault::of(error).is_some() {
        let error = wire_error(error);
        complain(&format!("error [{}]: {}\n", error.code, error.message));
        if let Some(details) = &error.details {
            complain(&(orrery_js::json::stringify_indent(details, 2) + "\n"));
        }
    } else {
        complain(&format!("error: {}\n\n{}", error.message(), usage(host)));
    }
}

/// Not `print!`, which ends the program with a panic when nobody reads its output any more.
fn print(text: &str) {
    _ = write!(std::io::stdout().lock(), "{text}");
}

fn complain(text: &str) {
    _ = write!(std::io::stderr().lock(), "{text}");
}

/// What the CLI prints after an error that is not Orrery's own: its usage, which it keeps itself.
fn usage(host: Option<&CliHost>) -> String {
    let told = host.and_then(|host| {
        let args = host.node_args.iter().chain([&host.cli]).map(String::as_str);
        let help = ExecFile::new(&host.node, args.chain(["--help"])).windows_hide();
        on_one_thread(help.run()).ok()
    });
    told.map(|output| output.stdout)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| USAGE.to_owned())
}

/// A panic is this program's uncaught exception: it ends the task it is in, and the daemon logs it
/// and goes on serving, so one run's bug does not lapse the lease of every other run (#268).
fn report_panic(info: &PanicHookInfo) {
    let message = info.payload_as_str().unwrap_or("a panic without a message");
    let place = info.location().map(ToString::to_string);
    #[cfg(debug_assertions)]
    note_panic(message, place.as_deref());
    let base = JsonObject::from_iter([("component".to_owned(), "cli".into())]);
    console_logger(LogLevel::Info).child(base).error(
        "uncaught exception",
        json!({ "error": { "code": "INTERNAL", "message": message, "place": place }, "serving": true }),
    );
}

/// Tell the suite runner (rust/conformance) too: a test sees its daemon's log, the runner does not.
#[cfg(debug_assertions)]
fn note_panic(message: &str, place: Option<&str>) {
    let Some(path) = std::env::var_os("ORRERY_PANIC_LOG") else {
        return;
    };
    let line = json!({ "message": message, "place": place });
    if let Ok(mut file) = std::fs::File::options().append(true).create(true).open(path) {
        _ = writeln!(file, "{}", orrery_js::json::stringify(&line));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use orrery_base::child_process::read_chunks;
    use orrery_base::{ChildProcess, SpawnOptions};

    use super::*;

    #[test]
    fn files_are_read_while_many_silent_children_run() {
        let waits_for_a_line = if cfg!(windows) { "set /p line=" } else { "read line" };
        let looked = on_one_thread(async {
            let children: Vec<ChildProcess> = (0..24)
                .map(|_| ChildProcess::spawn_shell(waits_for_a_line, &SpawnOptions::default()).unwrap())
                .collect();
            for child in &children {
                // Not waited for: both go on until the child ends.
                _ = read_chunks(child.take_stdout(), |_| ());
                _ = read_chunks(child.take_stderr(), |_| ());
            }
            // The readers have begun.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let looked = tokio::time::timeout(Duration::from_secs(20), orrery_sys::fs::stat(".")).await;
            assert!(children.iter().all(ChildProcess::is_running));
            for child in &children {
                drop(child.take_stdin());
            }
            for child in &children {
                child.exited().await;
            }
            Ok(looked)
        });
        looked.unwrap().expect("a file is looked at").unwrap();
    }
}
