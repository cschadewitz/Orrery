//! The shell that runs on the SSH host. Its text is in the `.sh` files beside this one: a word
//! like `@TOKEN@` is filled in here, and a line that starts with `#:` is a comment that is not sent.

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::shell_quote;

use super::{
    CODEX_SSH_ENV_END, CODEX_SSH_GO, CODEX_SSH_HEARTBEAT, CODEX_SSH_LAUNCH_VARIABLE, CODEX_SSH_PING, CODEX_SSH_REPORT,
    CodexSshHeartbeat, exit,
};

/// How long a script waits for a launch's lock, in seconds.
const LOCK_WAIT_S: u32 = 20;
/// How many tenths of a second admission waits for the started process to carry the marker.
const ADMIT_TRIES: u32 = 100;

/// `template` with each `@NAME@` replaced by its value. A value is put in as it is: a `@NAME@` in it
/// is the agent's own text.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    for line in template.lines().filter(|line| !line.starts_with("#:")) {
        if !out.is_empty() {
            out.push('\n');
        }
        let mut rest = line;
        while let Some(at) = rest.find('@') {
            let (before, from) = rest.split_at(at);
            out.push_str(before);
            let known = from[1..].find('@').and_then(|end| {
                values
                    .iter()
                    .find(|(name, _)| *name == &from[1..=end])
                    .map(|v| (end, v.1))
            });
            match known {
                Some((end, value)) => {
                    out.push_str(value);
                    rest = &from[end + 2..];
                }
                None => {
                    out.push('@');
                    rest = &from[1..];
                }
            }
        }
        out.push_str(rest);
    }
    out
}

/// What every script needs on the host: bash, `/proc`, `flock` and the coreutils the checks use.
fn supported() -> String {
    fill(
        include_str!("supported.sh"),
        &[("UNSUPPORTED", &exit::UNSUPPORTED.to_string())],
    )
}

/// The supervisor's shell functions, shared by the launch, the watchdog and the stop (see the
/// module comment; the same states and transitions as #1130's).
fn supervisor_functions(token: &str) -> String {
    fill(
        include_str!("supervisor.sh"),
        &[
            ("TOKEN", token),
            ("LAUNCH_VARIABLE", CODEX_SSH_LAUNCH_VARIABLE),
            ("ADMIT_TRIES", &ADMIT_TRIES.to_string()),
            ("SURVIVED", &exit::SURVIVED.to_string()),
            ("STATE", &exit::STATE.to_string()),
        ],
    )
}

/// The checks the remote shell reports on before anything starts (see the module comment). Each
/// line is `Orrery-CODEX-SSH <what> …`; paths and other text are base64.
fn check_functions(package_paths: &[String]) -> String {
    fill(
        include_str!("checks.sh"),
        &[("REPORT", CODEX_SSH_REPORT), ("PACKAGE_PATHS", &quoted(package_paths))],
    )
}

fn quoted(words: &[String]) -> String {
    words.iter().map(|word| shell_quote(word)).collect::<Vec<_>>().join(" ")
}

/// `/^[A-Za-z_][A-Za-z0-9_]*$/`
fn is_variable(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn check_names(agent_id: &str, host_id: &str, names: &[&str]) -> Result<()> {
    for name in names {
        if !is_variable(name) || *name == CODEX_SSH_LAUNCH_VARIABLE {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                format!("agent {agent_id}: environment variable name '{name}' cannot be set on host '{host_id}'"),
            )
            .with_details(json!({ "agentId": agent_id, "hostId": host_id })));
        }
    }
    Ok(())
}

fn check_token(token: &str) -> Result<()> {
    if token.len() == 32 && token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Ok(());
    }
    Err(OrreryError::new(
        ErrorCode::Internal,
        "a remote launch token must be 32 lowercase hex digits",
    ))
}

/// What Orrery writes to stdin before anything else: one `NAME base64(value)` line per variable,
/// then the end line. The remote shell reads exactly this much.
pub fn codex_ssh_env_input<'a>(env: impl IntoIterator<Item = (&'a String, &'a String)>) -> String {
    let mut input = String::new();
    for (name, value) in env {
        input.push_str(&format!("{name} {}\n", orrery_js::buffer::to_base64(value.as_bytes())));
    }
    input + CODEX_SSH_ENV_END + "\n"
}

/// What [`codex_ssh_remote_script`] starts, and where.
#[derive(Clone, Debug, Default)]
pub struct CodexSshScriptOptions<'a> {
    pub agent_id: &'a str,
    pub host_id: &'a str,
    pub command: &'a str,
    pub args: &'a [String],
    pub cwd: &'a str,
    pub names: &'a [&'a str],
    pub withheld: &'a [&'a str],
    pub token: &'a str,
    pub heartbeat: Option<CodexSshHeartbeat>,
    pub package_paths: &'a [String],
}

/// The remote shell script that checks and starts `command` in `cwd` (see the module comment):
/// `withheld` unset, the variables `names` read from stdin and exported, the report, Orrery's go,
/// then the launch as a supervisor with explicit states, the started process bound to the checked
/// file before Orrery is told `bound`. Exits 127 when `command` is not found there, 126 on a host
/// without bash, `/proc`, `flock` or coreutils, 125 on input it refuses (or no go), 122 when `cwd`
/// is not there, 123 when the started process does not run the checked file, 137 when a stop came
/// first. Names are checked, the rest quoted; no value is in it.
pub fn codex_ssh_remote_script(o: &CodexSshScriptOptions<'_>) -> Result<String> {
    check_names(o.agent_id, o.host_id, o.names)?;
    check_names(o.agent_id, o.host_id, o.withheld)?;
    check_token(o.token)?;
    let beat = o.heartbeat.unwrap_or(CODEX_SSH_HEARTBEAT);
    if beat.timeout_s < 1 {
        return Err(OrreryError::new(
            ErrorCode::Internal,
            "a remote heartbeat timeout and grace are whole seconds",
        ));
    }
    let mut supported = supported();
    for name in o.withheld {
        supported.push_str(&format!("\nunset {name} || exit {}", exit::REFUSED));
    }
    let names = if o.names.is_empty() {
        "''".to_owned()
    } else {
        o.names.join("|")
    };
    let run = format!("\"$orrery_exe\" {}", quoted(o.args));
    Ok(fill(
        include_str!("launch.sh"),
        &[
            ("SUPPORTED", &supported),
            ("ENV_END", CODEX_SSH_ENV_END),
            ("NAMES", &names),
            ("CWD", &shell_quote(o.cwd)),
            ("CWD_MISSING", &exit::CWD.to_string()),
            ("COMMAND", &shell_quote(o.command)),
            ("CHECKS", &check_functions(o.package_paths)),
            ("GO", CODEX_SSH_GO),
            ("TIDY", &fill(include_str!("tidy.sh"), &[])),
            ("SUPERVISOR", &supervisor_functions(o.token)),
            ("TOKEN", o.token),
            ("PING", CODEX_SSH_PING),
            ("GRACE_CS", &(u64::from(beat.grace_s) * 100).to_string()),
            ("TIMEOUT_CS", &(u64::from(beat.timeout_s) * 100).to_string()),
            ("RUN", run.trim()),
            ("REPORT", CODEX_SSH_REPORT),
            ("LOCK_WAIT_S", &LOCK_WAIT_S.to_string()),
            ("ADMIT_TRIES", &ADMIT_TRIES.to_string()),
            ("REFUSED", &exit::REFUSED.to_string()),
            ("MISSING", &exit::MISSING.to_string()),
            ("STOPPED", &exit::STOPPED.to_string()),
            ("UNBOUND", &exit::UNBOUND.to_string()),
        ],
    ))
}

/// The remote shell script that stops the launch `token`, holding its lock: exits 0 when
/// `stopped` (or `done`) is confirmed, 4 when it is not, 5 when the lock is not free in time,
/// 6 when the state cannot be read or written, 126 on a host without what the scripts need.
pub fn codex_ssh_stop_script(token: &str) -> Result<String> {
    check_token(token)?;
    Ok(fill(
        include_str!("stop.sh"),
        &[
            ("SUPPORTED", &supported()),
            ("SUPERVISOR", &supervisor_functions(token)),
            ("REFUSED", &exit::REFUSED.to_string()),
            ("LOCK_WAIT_S", &LOCK_WAIT_S.to_string()),
            ("BUSY", &exit::BUSY.to_string()),
        ],
    ))
}
