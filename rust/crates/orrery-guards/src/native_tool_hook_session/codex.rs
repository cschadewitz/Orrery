//! Orrery's hook in Codex (#705, #1026): the command line Codex runs, how Codex is told to trust it, and
//! the checks that it blocks on this install.

use std::cell::RefCell;
use std::path::PathBuf;
use std::pin::pin;
use std::time::{Duration, Instant};

use orrery_base::node_path::basename;
use orrery_base::{AbortReason, AbortSignal, Promise, child_process::Signal};
use orrery_js::json::{parse, quote, stringify};
use orrery_js::regexp;
use orrery_sys::crypto::{random_bytes, sha256_hex};
use orrery_sys::spawn::{ChildHandle, ChildStream, SpawnOptions, spawn};
use serde_json::{Value, json};
use subtle::ConstantTimeEq as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::process::HookEnvironment;
use crate::claude_pre_tool_hook::codex_probe_receipt;
use crate::codex_hook_list::CODEX_HOOK_KEY;
use crate::pre_tool_hook_program::{CODEX_HOOK_OUTPUT_LIMIT, FAIL, FAIL_CLOSED_CHECKS, PRE_TOOL_HOOK_ENTRY};

/// Codex's own timeout for the hook, in seconds; a hook that runs out lets the call through.
pub const CODEX_PRE_TOOL_TIMEOUT_SECONDS: u32 = 30;

/// One word for a POSIX shell, quoted so nothing in it is interpreted.
fn shell_word(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn shell_words<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    words.into_iter().map(shell_word).collect::<Vec<_>>().join(" ")
}

/// A shell, and what it is given before a command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookShell {
    pub program: String,
    pub args: Vec<String>,
}

/// The shell Codex 0.180 starts a hook in, as `<shell> -c <command>` (observed by the acceptance
/// suite, which records the hook shell's own arguments): the account's login shell from the
/// system's user database, not `$SHELL`, and not as a login shell. Orrery knows this only for the
/// shells Codex names (bash, zsh, sh); for any other login shell it cannot say which shell
/// Codex would fall back to, and refuses rather than check the hook in the wrong one.
pub fn codex_hook_shell() -> Result<HookShell, String> {
    codex_hook_shell_for(orrery_sys::os::user_info().ok().and_then(|user| user.shell).as_deref())
}

/// [`codex_hook_shell`] for an account with this login shell.
pub fn codex_hook_shell_for(login_shell: Option<&str>) -> Result<HookShell, String> {
    let Some(shell) = login_shell.filter(|shell| !shell.is_empty()) else {
        return Err("this account has no login shell".to_owned());
    };
    if !["bash", "zsh", "sh"].contains(&basename(shell)) {
        return Err(format!(
            "this account's login shell is {shell}, and Orrery knows how Codex runs hooks only in bash, zsh or sh"
        ));
    }
    Ok(HookShell {
        program: shell.to_owned(),
        args: vec!["-c".to_owned()],
    })
}

/// Orrery's hook program as one command line: each word quoted, nothing else. `script` is what makes
/// `runtime` the hook: the daemon's hidden argument.
pub fn codex_pre_tool_hook_program(runtime: &str, script: &str, context_file: &str) -> String {
    shell_words([runtime, script, "--codex", context_file])
}

/// How long Orrery's program may run inside the hook, in seconds: short of Codex's own timeout,
/// so the program is stopped, and the call blocked, before Codex would give up and let it run.
pub const CODEX_PRE_TOOL_PROGRAM_SECONDS: u32 = CODEX_PRE_TOOL_TIMEOUT_SECONDS - 5;

/// What the fail-closed line says when Orrery's program did not answer in Orrery's form.
pub const CODEX_HOOK_FAILED_REASON: &str =
    "Blocked by Orrery: its hook did not answer, so the call does not run (Orrery's permission policy).";

/// The fail-closed line around one program, given as shell words (#1026). It keeps the
/// program's completion apart from its output: the program (under `timeout`, in a process
/// group of its own) writes its stdout and stderr into a pipe, from which `head` (under its
/// own `timeout`) keeps one byte past `CODEX_HOOK_OUTPUT_LIMIT`. The line takes the exit status
/// from `wait` once the program has ended, and the output only once the reader has seen its
/// end. Only that capture is capped, not other files the program writes. Output past the
/// limit, or not read to its end, is never a verdict. Sent TERM, INT or HUP, the line kills
/// both groups and blocks. It accepts only two verdicts, each in a strict form:
///
/// - allow: exit 0 and no output at all;
/// - block: exit 2 and exactly one line of printable text beginning `Denied by Orrery: ` or
///   `Blocked by Orrery: `, optionally followed by exactly one `orrery-hook-receipt: ` line of 64
///   lowercase hex digits (the startup probe's receipt). That answer is passed on as is.
///
/// Every other outcome (a crash, a kill, a missing runtime, a hang stopped by `timeout`, any
/// other exit, output in any other form, output cut at the limit) is exit 2 with
/// `CODEX_HOOK_FAILED_REASON`, which Codex blocks on. The line itself still runs under Codex,
/// which lets a call through if the line's own shell fails; [`check_codex_fail_closed_line`] checks
/// at admission that the line blocks on this install.
pub fn codex_fail_closed_line(program_words: &str) -> String {
    let fail = format!(
        r"{{ printf '%s\n' {} >&2; exit 2; }}",
        shell_word(CODEX_HOOK_FAILED_REASON)
    );
    let kill = ["t", "w"].map(|group| {
        format!(r#"[ -n "${group}" ] && {{ kill -KILL -"${group}"; kill -KILL "${group}"; }} 2>/dev/null"#)
    });
    let on_stop = shell_word(&format!("{}; {fail}", kill.join("; ")));
    let limit = CODEX_HOOK_OUTPUT_LIMIT;
    let program_seconds = CODEX_PRE_TOOL_PROGRAM_SECONDS;
    [
        // A newline, without one in the command line itself.
        r"nl=$(printf '\nx')".to_owned(),
        "nl=${nl%x}".to_owned(),
        format!("d=$(mktemp -d 2>/dev/null) || {fail}"),
        // `timeout` runs the program, and the reader of its output, each in a process group of its
        // own; asked to stop, the line takes both groups with it before it blocks.
        "t=".to_owned(),
        "w=".to_owned(),
        r#"trap 'rm -rf "$d"' EXIT"#.to_owned(),
        format!("trap {on_stop} TERM INT HUP"),
        format!(r#"mkfifo "$d/p" 2>/dev/null || {fail}"#),
        // The line holds the pipe open both ways until the program has ended, so neither end's
        // open waits on the other.
        r#"exec 3<&0 4<>"$d/p""#.to_owned(),
        // Only the program's stdout and stderr are capped, one byte past the limit so a cut is
        // seen; other files it writes (a telemetry spool) are not.
        format!(
            r#"timeout -s KILL {} head -c {} <"$d/p" >"$d/o" 2>/dev/null 3<&- 4>&- & w=$!"#,
            program_seconds + 2,
            limit + 1
        ),
        format!(
            r#"( exec timeout -s KILL {program_seconds} {program_words} <&3 >"$d/p" 2>&1 3<&- 4>&- ) 2>/dev/null & t=$!"#
        ),
        // Its exit status, apart from its output, and only once it has ended.
        r#"{ wait "$t"; s=$?; } 2>/dev/null; t="#.to_owned(),
        // Then its output, complete only once the reader has seen the end of it.
        "exec 4>&-".to_owned(),
        r#"{ wait "$w"; ws=$?; } 2>/dev/null; w="#.to_owned(),
        format!(r#"[ "$ws" = 0 ] || {fail}"#),
        r#"n=$(wc -c <"$d/o" 2>/dev/null)"#.to_owned(),
        format!(r#"[ "$n" -le {limit} ] 2>/dev/null || {fail}"#),
        r#"if [ "$s" = 0 ] && [ "$n" = 0 ]; then exit 0; fi"#.to_owned(),
        format!(r#"[ "$s" = 2 ] || {fail}"#),
        format!(r#"out=$(head -c {limit} "$d/o")"#),
        r#"r=${out%%"$nl"*}"#.to_owned(),
        r#"rest=${out#"$r"}"#.to_owned(),
        r#"rest=${rest#"$nl"}"#.to_owned(),
        format!(r#"case "$r" in "Denied by Orrery: "?*|"Blocked by Orrery: "?*) ;; *) {fail} ;; esac"#),
        format!(r#"case "$r" in *[![:print:]]*) {fail} ;; esac"#),
        r#"h=${rest#"orrery-hook-receipt: "}"#.to_owned(),
        format!(
            r#"if [ -n "$rest" ]; then if [ "$h" = "$rest" ] || [ ${{#h}} -ne 64 ]; then {fail}; fi; case "$h" in *[!0-9a-f]*) {fail} ;; esac; fi"#
        ),
        r#"printf '%s\n' "$out" >&2"#.to_owned(),
        "exit 2".to_owned(),
    ]
    .join("; ")
}

/// The command line Codex runs (through [`codex_hook_shell`]) for the hook: Orrery's program inside
/// the fail-closed line ([`codex_fail_closed_line`]). Codex lets a call through when its hook
/// exits 1, exits 2 with nothing on stderr, or runs out of time, unless the hook's `onFailure`
/// says to block, which Codex 0.180.0 has and Orrery does not set; the line turns each of those
/// failures of Orrery's program into a block.
pub fn codex_pre_tool_hook_command(runtime: &str, script: &str, context_file: &str) -> String {
    codex_fail_closed_line(&codex_pre_tool_hook_program(runtime, script, context_file))
}

/// How one run of a command in the hook shell ended (`run_in_hook_shell`), and what it had said.
struct HookShellRun {
    ended: Ended,
    stderr: String,
}

enum Ended {
    Exit { code: Option<i32>, signal: Option<i32> },
    Overflow,
    Aborted(AbortReason),
    SpawnError(String),
}

/// How long a stopped command line has to end, after TERM, before Orrery kills its group.
const HOOK_SHELL_STOP_GRACE: Duration = Duration::from_secs(1);

struct HookShellCommand<'a> {
    shell: &'a HookShell,
    command: &'a str,
    cwd: &'a str,
    /// Default: this process's own.
    env: Option<&'a HookEnvironment>,
    stdin: Option<&'a str>,
    stderr_limit: usize,
    signal: &'a AbortSignal,
}

/// Run one command line in the hook shell, as Codex runs the hook, as the leader of a process
/// group of its own, reading at most `stderr_limit` bytes of stderr. It ends when the shell has
/// exited and its streams have closed (`Exit`), when stderr passes the limit (`Overflow`), or
/// when `signal` aborts (`Aborted`, with the signal's reason). On overflow and abort it settles
/// at once, closes its streams and signals only what it owns: the process group it created,
/// and only while that group's leader, its own child, has not been reaped (so the id cannot
/// have been reused). It sends TERM (on which the fail-closed line also kills the program's own
/// group, `codex_fail_closed_line`) and, if the leader has not exited within
/// `HOOK_SHELL_STOP_GRACE`, KILL. Once the leader has exited nothing is signalled, and a run
/// that ended normally is left as it is. Completion (`Exit`, with its code) is never taken from the
/// output.
///
/// Dropped before it ends, it does not stop what it started: whoever may give up on it runs it as a
/// task of its own (`Promise::spawn`) and aborts `signal`.
async fn run_in_hook_shell(run: HookShellCommand<'_>) -> HookShellRun {
    let said = RefCell::new(String::new());
    let ended = |ended| HookShellRun {
        ended,
        stderr: said.take(),
    };
    if let Some(reason) = run.signal.reason() {
        return ended(Ended::Aborted(reason));
    }
    let env = run
        .env
        .map(|env| env.iter().map(|(name, value)| (name.into(), value.into())).collect());
    let options = SpawnOptions {
        cwd: Some(PathBuf::from(run.cwd)),
        env,
        stdin: match run.stdin {
            Some(_) => ChildStream::Pipe,
            None => ChildStream::Ignore,
        },
        stdout: ChildStream::Ignore,
        stderr: ChildStream::Pipe,
        // The leader of a process group of its own, which only Orrery's own signals address.
        detached: true,
        ..SpawnOptions::default()
    };
    let args = run.shell.args.iter().map(String::as_str).chain([run.command]);
    let child = match spawn(&run.shell.program, args, options) {
        Ok(child) => child,
        Err(error) => return ended(Ended::SpawnError(errno_code(error.code))),
    };
    let (stdin, stderr) = (child.stdin, child.stderr);
    let write = async {
        if let (Some(mut stdin), Some(text)) = (stdin, run.stdin) {
            // It may end without having read what it was given.
            let _ = stdin.write_all(text.as_bytes()).await;
        }
        Ok(())
    };
    let read = async {
        let Some(mut stderr) = stderr else { return Ok(()) };
        let mut chunk = vec![0; 16 * 1024];
        while let Ok(length @ 1..) = stderr.read(&mut chunk).await {
            let mut said = said.borrow_mut();
            said.push_str(&String::from_utf8_lossy(chunk.get(..length).unwrap_or_default()));
            if said.len() > run.stderr_limit {
                return Err(Ended::Overflow);
            }
        }
        Ok(())
    };
    let exited = async { Ok(child.handle.exited().await) };
    // `close`: the shell has exited and nothing holds its streams.
    let closed = async { tokio::try_join!(exited, read, write) };
    let mut closed = pin!(closed);
    let stopped = match run.signal.race(closed.as_mut()).await {
        Ok(Ok((exit, (), ()))) => {
            return ended(Ended::Exit {
                code: exit.code,
                signal: exit.signal,
            });
        }
        Ok(Err(overflow)) => overflow,
        Err(reason) => Ended::Aborted(reason),
    };
    stop(&child.handle);
    ended(stopped)
}

/// Stop a command line that has not ended: TERM to its whole group, then KILL.
fn stop(shell: &ChildHandle) {
    // TERM to the whole group: the fail-closed line, on TERM, also kills the program's own
    // group, which `timeout` made (`codex_fail_closed_line`).
    signal_group(shell, Signal::TERM);
    if shell.exit().is_some() {
        return;
    }
    let shell = shell.clone();
    drop(Promise::spawn(async move {
        if tokio::time::timeout(HOOK_SHELL_STOP_GRACE, shell.exited())
            .await
            .is_err()
        {
            signal_group(&shell, Signal::KILL);
        }
    }));
}

/// The group is Orrery's only while its leader, Orrery's own child, has not been reaped: until then its
/// id cannot be reused. After that nothing is signalled.
fn signal_group(shell: &ChildHandle, signal: Signal) {
    let Some(number) = signal.number().filter(|_| shell.exit().is_none()) else {
        return;
    };
    #[cfg(unix)]
    shell.kill_group(number);
    // Codex's hook is installed only on Linux.
    #[cfg(not(unix))]
    shell.kill(number);
}

/// One deadline for the whole of a Codex session's admission checks, in milliseconds.
pub const CODEX_ADMISSION_DEADLINE_MS: u64 = 45_000;

/// Whether an admission check stopped early because its deadline passed; otherwise the session was
/// cancelled.
fn timed_out(reason: &AbortReason) -> bool {
    matches!(reason, AbortReason::Timeout)
}

fn stopped_because(reason: &AbortReason) -> &'static str {
    match timed_out(reason) {
        true => "the admission deadline passed",
        false => "the session was cancelled",
    }
}

fn signal_name(signal: i32) -> String {
    Signal::from_number(signal).map_or_else(|| signal.to_string(), |signal| signal.to_string())
}

fn exit_status(code: Option<i32>) -> String {
    code.map_or_else(|| "exit null".to_owned(), |code| format!("exit {code}"))
}

#[derive(Clone, Debug)]
pub struct CheckCodexFailClosedLine {
    /// The daemon's own program, which also fails in each of the ways that are checked.
    pub runtime: String,
    pub cwd: String,
    pub shell: HookShell,
    /// Default: this process's own.
    pub env: Option<HookEnvironment>,
    /// Default: `CODEX_ADMISSION_DEADLINE_MS` from now.
    pub signal: Option<AbortSignal>,
}

/// A check the fail-closed line did not pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailClosedProblem {
    pub check: &'static str,
    pub detail: String,
}

/// Check at admission that the fail-closed line blocks on this install (#1026): run it, as
/// Codex would (`codex_hook_shell`, in the session's directory), around programs that crash,
/// exit 2 quietly, answer allow with output, answer a block in another form and overflow the
/// limit, and require each run to end with exit 2 and exactly `CODEX_HOOK_FAILED_REASON` on
/// stderr. A shell, `mktemp`, `timeout`, `head` or `wc` that does not behave as the line needs
/// fails here, and the session is refused, rather than letting a later failure of Orrery's
/// program through. The startup probe ([`probe_codex_hook`]) checks the other half: that Orrery's
/// own block passes through the line.
///
/// The checks run one at a time under `signal`, the admission's single deadline joined with
/// the session's cancellation: when it aborts, the running check is stopped with its process
/// group and nothing further starts.
pub async fn check_codex_fail_closed_line(options: CheckCodexFailClosedLine) -> Result<(), FailClosedProblem> {
    let expected = format!("{CODEX_HOOK_FAILED_REASON}\n");
    let signal = options
        .signal
        .unwrap_or_else(|| AbortSignal::timeout(Duration::from_millis(CODEX_ADMISSION_DEADLINE_MS)));
    for check in &FAIL_CLOSED_CHECKS {
        let program = shell_words([options.runtime.as_str(), PRE_TOOL_HOOK_ENTRY, FAIL, check.name]);
        let run = run_in_hook_shell(HookShellCommand {
            shell: &options.shell,
            command: &codex_fail_closed_line(&program),
            cwd: &options.cwd,
            env: options.env.as_ref(),
            stdin: None,
            stderr_limit: expected.len(),
            signal: &signal,
        })
        .await;
        let detail = match run.ended {
            Ended::Aborted(reason) => stopped_because(&reason).to_owned(),
            Ended::SpawnError(code) => format!("the shell could not be started ({code})"),
            Ended::Overflow => "more on stderr than the line's reason".to_owned(),
            Ended::Exit {
                signal: Some(signal), ..
            } => format!("killed by {}", signal_name(signal)),
            Ended::Exit { code: Some(2), .. } if run.stderr == expected => continue,
            Ended::Exit { code: Some(2), .. } => "another reason than the line's own".to_owned(),
            Ended::Exit { code, .. } => exit_status(code),
        };
        return Err(FailClosedProblem {
            check: check.name,
            detail,
        });
    }
    Ok(())
}

/// The hash Codex 0.180 trusts a `PreToolUse` command hook by (`hook_hash` in
/// `codex-rs/hooks/src/engine/discovery.rs`, `version_for_toml` in `codex-rs/config`): SHA-256
/// of the hook's normalized identity as JSON with sorted keys. Orrery checks after `initialize`
/// that Codex agrees, so a Codex that hashes differently is refused, not trusted blindly.
pub fn codex_hook_trust_hash(command: &str, timeout_seconds: u32) -> String {
    // In the order `serde_json`'s `sort_all_objects` leaves the keys.
    let identity = json!({
        "event_name": "pre_tool_use",
        "hooks": [{ "async": false, "command": command, "timeout": timeout_seconds, "type": "command" }],
        "matcher": "*",
    });
    format!("sha256:{}", sha256_hex(stringify(&identity)))
}

/// `CODEX_CONFIG` with Orrery's hook in it, trusted, beside whatever the agent's own
/// `CODEX_CONFIG` set, and Codex's hosted web search turned off (it runs at the model
/// provider, so no hook sees it). `None` when the agent's own already sets hooks: Orrery's
/// would not be the one Codex lists first, and Orrery does not reorder somebody else's.
pub fn codex_hook_config(base: Option<&str>, command: &str) -> Option<String> {
    let mut config = match base {
        None | Some("") => json!({}),
        Some(base) => parse(base).ok()?,
    };
    if config.as_object()?.contains_key("hooks") {
        return None;
    }
    let timeout = CODEX_PRE_TOOL_TIMEOUT_SECONDS;
    // Codex's web search runs at the model provider, where no hook sees it, so it is off.
    config["web_search"] = json!("disabled");
    config["hooks"] = json!({
        "PreToolUse": [{ "matcher": "*", "hooks": [{ "type": "command", "command": command, "timeout": timeout }] }],
        "state": { CODEX_HOOK_KEY: { "trusted_hash": codex_hook_trust_hash(command, timeout) } },
    });
    Some(stringify(&config))
}

/// The `-c` session flags that install Orrery's hook in a Codex Orrery starts itself (`codex
/// app-server`, #1161): the same hook, timeout and `hooks.state` trust as [`codex_hook_config`],
/// keyed as Codex keys a session-flag hook (`CODEX_HOOK_KEY`), and hosted web search off.
/// Placed after the agent's own arguments, so they win over any `-c` there.
pub fn codex_hook_session_flags(command: &str) -> Vec<String> {
    // A TOML basic string: JSON's string escapes are TOML's.
    let toml = quote;
    let timeout = CODEX_PRE_TOOL_TIMEOUT_SECONDS;
    let hook = format!(r#"{{type="command",command={},timeout={timeout}}}"#, toml(command));
    let hash = codex_hook_trust_hash(command, timeout);
    let trust = format!("{{{}={{trusted_hash={}}}}}", toml(CODEX_HOOK_KEY), toml(&hash));
    [
        "-c".to_owned(),
        format!(r#"hooks.PreToolUse=[{{matcher="*",hooks=[{hook}]}}]"#),
        "-c".to_owned(),
        format!("hooks.state={trust}"),
        "-c".to_owned(),
        r#"web_search="disabled""#.to_owned(),
    ]
    .into()
}

/// The most stderr the probe reads; a hook that says more than this has not answered it.
const PROBE_STDERR_LIMIT: usize = 16 * 1024;

orrery_schema::string_enum! {
    /// How the probe ended; only `blocked` lets the session open.
    pub enum CodexProbeOutcome {
        Blocked = "blocked",
        Timeout = "timeout",
        Cancelled = "cancelled",
        Overflow = "overflow",
        SpawnError = "spawn-error",
        Signal = "signal",
        Exit = "exit",
        NoReceipt = "no-receipt",
    }
}

orrery_schema::string_enum! {
    /// Whether stderr carried a receipt line, and whether it was the one for this call.
    pub enum CodexProbeReceipt {
        Matched = "matched",
        Mismatched = "mismatched",
        Absent = "absent",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexProbeDiagnostics {
    pub outcome: CodexProbeOutcome,
    /// The shell the command ran in.
    pub shell: String,
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
    /// How much the command wrote on stderr, in bytes, up to the probe's bound.
    pub stderr_bytes: usize,
    pub receipt: CodexProbeReceipt,
    pub elapsed_ms: u64,
}

impl CodexProbeDiagnostics {
    pub fn to_json(&self) -> Value {
        let mut out = json!({ "outcome": self.outcome, "shell": self.shell });
        if let Some(code) = self.exit_code {
            out["exitCode"] = json!(code);
        }
        if let Some(signal) = &self.signal {
            out["signal"] = json!(signal);
        }
        out["stderrBytes"] = json!(self.stderr_bytes);
        out["receipt"] = json!(self.receipt);
        out["elapsedMs"] = json!(self.elapsed_ms);
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexProbe {
    pub blocked: bool,
    pub detail: String,
    pub diagnostics: CodexProbeDiagnostics,
}

/// An errno name as Node reports it (`ENOENT`), or `unknown`: never free text.
fn errno_code(code: &str) -> String {
    let known = regexp!("^E[A-Z0-9]{1,15}$").test(code);
    if known { code } else { "unknown" }.to_owned()
}

#[derive(Clone, Debug)]
pub struct ProbeCodexHook {
    pub command: String,
    pub cwd: String,
    pub context_file: String,
    /// The `probe_key` written into the context file the command names.
    pub probe_key: String,
    /// The shell to run it in, as Codex would (`codex_hook_shell`).
    pub shell: HookShell,
    /// Default: this process's own.
    pub env: Option<HookEnvironment>,
    /// Its own deadline; by default Codex's hook timeout, when no `signal` is given.
    pub timeout_ms: Option<u64>,
    /// Stops the probe (the admission's deadline joined with the session's cancellation).
    pub signal: Option<AbortSignal>,
}

/// Run the hook's command line the way Codex does (`codex_hook_shell`, in the session's directory)
/// on a call that Orrery's own protected paths must block, and say whether Orrery's hook blocked
/// it. An exit status alone is not taken as proof: a profile, an alias or another program on
/// the shell's path can exit 2 too. The probe's frame carries a fresh nonce, and the session
/// counts as guarded only if the command exits 2 and its stderr, read up to a fixed bound
/// within the hook's timeout, carries the receipt line the hook signs with the context's
/// `probe_key` for that nonce (`codex_probe_receipt`). A matching receipt proves that whatever
/// the command ran could read this session's context file and answered this very call with a
/// block in Orrery's format, which is what Orrery's hook does. It is not proof of which program
/// that was: another process under the same OS account could read the file too. What it rules
/// out is a shell, profile or program that exits 2 without having made Orrery's decision. A
/// shell or runtime that cannot run the hook fails here instead of letting calls through.
///
/// The deadline bounds the caller, not only the shell: when it passes, the probe settles as a
/// refusal at once, kills the command's whole process group and closes its streams, so a
/// descendant still holding a descriptor cannot keep the session's startup waiting.
pub async fn probe_codex_hook(options: ProbeCodexHook) -> CodexProbe {
    let nonce = hex::encode(random_bytes::<16>());
    let frame = stringify(&json!({
        "session_id": "orrery-hook-probe",
        "hook_event_name": "PreToolUse",
        "tool_name": "view_image",
        // The context file sits under Orrery's private store, which no rule opens to an agent.
        "tool_input": { "path": options.context_file },
        "tool_use_id": format!("orrery-hook-probe:{nonce}"),
        "cwd": options.cwd,
    }));
    let expected = codex_probe_receipt(&options.probe_key, &nonce);
    let receipt_in = |stderr: &str| {
        let ours = |line: &str| bool::from(line.as_bytes().ct_eq(expected.as_bytes()));
        if stderr.split('\n').any(ours) {
            CodexProbeReceipt::Matched
        } else if stderr.split('\n').any(|line| line.starts_with("orrery-hook-receipt:")) {
            // A receipt-shaped line, whoever wrote it.
            CodexProbeReceipt::Mismatched
        } else {
            CodexProbeReceipt::Absent
        }
    };
    let started = Instant::now();
    // Its own deadline unless the caller gives one; the caller's signal stops it either way.
    let timeout_ms = options
        .timeout_ms
        .unwrap_or(u64::from(CODEX_PRE_TOOL_TIMEOUT_SECONDS) * 1000);
    let deadline = (options.signal.is_none() || options.timeout_ms.is_some())
        .then(|| AbortSignal::timeout(Duration::from_millis(timeout_ms)));
    let signal = AbortSignal::any(deadline.iter().chain(&options.signal));
    let run = run_in_hook_shell(HookShellCommand {
        shell: &options.shell,
        command: &options.command,
        cwd: &options.cwd,
        env: options.env.as_ref(),
        stdin: Some(&frame),
        stderr_limit: PROBE_STDERR_LIMIT,
        signal: &signal,
    })
    .await;
    let receipt = receipt_in(&run.stderr);
    use CodexProbeOutcome as Outcome;
    // What the command wrote is never quoted: a login shell's profile writes there too, and a
    // refusal is shown and stored. The detail is a fixed phrase per outcome plus bounded numbers.
    // Only a command that ran to its end can block; its output alone never decides.
    let (outcome, detail) = match &run.ended {
        Ended::Aborted(_) if deadline.is_some_and(|deadline| deadline.aborted()) => (
            Outcome::Timeout,
            format!("the hook did not answer within {timeout_ms} ms"),
        ),
        Ended::Aborted(reason) => match timed_out(reason) {
            true => (Outcome::Timeout, stopped_because(reason).to_owned()),
            false => (Outcome::Cancelled, stopped_because(reason).to_owned()),
        },
        Ended::Overflow => (Outcome::Overflow, "the hook wrote more than the probe reads".to_owned()),
        Ended::SpawnError(code) => (Outcome::SpawnError, format!("the shell could not be started ({code})")),
        Ended::Exit {
            signal: Some(signal), ..
        } => (Outcome::Signal, format!("killed by {}", signal_name(*signal))),
        Ended::Exit { code: Some(2), .. } => match receipt {
            CodexProbeReceipt::Matched => (Outcome::Blocked, "blocked, with the hook's receipt".to_owned()),
            CodexProbeReceipt::Mismatched | CodexProbeReceipt::Absent => (
                Outcome::NoReceipt,
                "exit 2 without Orrery's hook's receipt for this call".to_owned(),
            ),
        },
        Ended::Exit { code, .. } => (Outcome::Exit, exit_status(*code)),
    };
    let (exit_code, signal) = match run.ended {
        Ended::Exit {
            signal: Some(signal), ..
        } => (None, Some(signal_name(signal))),
        Ended::Exit { code, signal: None } => (code, None),
        Ended::Overflow | Ended::Aborted(_) | Ended::SpawnError(_) => (None, None),
    };
    CodexProbe {
        blocked: outcome == Outcome::Blocked,
        detail,
        diagnostics: CodexProbeDiagnostics {
            outcome,
            shell: options.shell.program,
            exit_code,
            signal,
            stderr_bytes: run.stderr.len(),
            receipt,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        },
    }
}
