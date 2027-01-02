//! The shell that runs on the SSH host. Its text is in the `.sh` files beside this one: a word like
//! `@TOKEN@` is filled in here, and a line that starts with `#:` is a comment that is not sent.

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::shell_quote;
use orrery_js::{buffer, regexp, string};

use super::{
    CLAUDE_SDK_LAUNCH_VARIABLE, CLAUDE_SDK_REMOTE_ENV_END, CLAUDE_SDK_REMOTE_HEARTBEAT, CLAUDE_SDK_REMOTE_LEAVE,
    CLAUDE_SDK_REMOTE_PING, ClaudeSdkRemoteHeartbeat, exit,
};
use crate::launch::Env;

/// Where the remote shell keeps each launch's state files, under the remote `$HOME`.
const STATE_DIR: &str = "\"$HOME/.cache/orrery/claude-sdk\"";
/// How long a script waits for a launch's lock, in seconds; no holder keeps it longer than about fifteen.
const LOCK_WAIT_S: u32 = 20;
/// How many tenths of a second admission waits for `claude` to carry the marker.
const ADMIT_TRIES: u32 = 100;
/// How many tenths of a second a `claude` closed alone has to exit on SIGTERM, and then on SIGKILL.
const LEAVE_TERM: u32 = 20;
const LEAVE_KILL: u32 = 50;

/// The words every script is filled with, and those of one launch.
struct Words(Vec<(&'static str, String)>);

impl Words {
    fn new(token: &str) -> Self {
        Self(vec![
            ("TOKEN", token.to_owned()),
            ("LAUNCH_VARIABLE", CLAUDE_SDK_LAUNCH_VARIABLE.to_owned()),
            ("STATE_DIR", STATE_DIR.to_owned()),
            ("LOCK_WAIT", LOCK_WAIT_S.to_string()),
            ("ADMIT_TRIES", ADMIT_TRIES.to_string()),
            ("LEAVE_TERM", LEAVE_TERM.to_string()),
            ("LEAVE_KILL", (LEAVE_TERM + LEAVE_KILL).to_string()),
            ("REFUSED", exit::REFUSED.to_string()),
            ("UNSUPPORTED", exit::UNSUPPORTED.to_string()),
            ("MISSING", exit::MISSING.to_string()),
            ("STOPPED", exit::STOPPED.to_string()),
            ("SURVIVED", exit::SURVIVED.to_string()),
            ("BUSY", exit::BUSY.to_string()),
            ("STATE", exit::STATE.to_string()),
        ])
    }

    fn with(mut self, words: impl IntoIterator<Item = (&'static str, String)>) -> Self {
        self.0.extend(words);
        self
    }

    /// `templates` one after another, with each `@NAME@` replaced by its word. A word is put in as it is:
    /// a `@NAME@` in it is the agent's own text.
    fn fill(&self, templates: &[&str]) -> String {
        let lines = templates.iter().flat_map(|template| template.lines());
        let mut out = String::new();
        for line in lines.filter(|line| !line.starts_with("#:")) {
            if !out.is_empty() {
                out.push('\n');
            }
            let mut rest = line;
            while let Some(at) = rest.find('@') {
                let (before, from) = rest.split_at(at + 1);
                let named = from
                    .split_once('@')
                    .and_then(|(name, after)| Some((self.0.iter().find(|(own, _)| *own == name)?, after)));
                match named {
                    Some(((_, word), after)) => {
                        out.push_str(&before[..at]);
                        out.push_str(word);
                        rest = after;
                    }
                    None => {
                        out.push_str(before);
                        rest = from;
                    }
                }
            }
            out.push_str(rest);
        }
        out
    }
}

pub(super) fn check_names<'a>(agent_id: &str, host_id: &str, names: impl IntoIterator<Item = &'a str>) -> Result<()> {
    for name in names {
        if !regexp!("^[A-Za-z_][A-Za-z0-9_]*$").test(name) || name == CLAUDE_SDK_LAUNCH_VARIABLE {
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
    if regexp!("^[0-9a-f]{32}$").test(token) {
        return Ok(());
    }
    Err(OrreryError::new(
        ErrorCode::Internal,
        "a remote launch token must be 32 lowercase hex digits",
    ))
}

/// What Orrery writes to stdin before anything else: one `NAME base64(value)` line per variable, then the
/// end line. The remote shell reads exactly this much and leaves the rest for `claude`.
pub fn claude_sdk_remote_env_input(env: &Env) -> String {
    let mut lines: String = env
        .iter()
        .map(|(name, value)| format!("{name} {}\n", buffer::to_base64(string::to_utf8(value).as_bytes())))
        .collect();
    lines.push_str(CLAUDE_SDK_REMOTE_ENV_END);
    lines.push('\n');
    lines
}

#[derive(Clone, Debug, Default)]
pub struct ClaudeSdkRemoteScriptOptions<'a> {
    pub agent_id: &'a str,
    pub host_id: &'a str,
    pub command: &'a str,
    pub args: &'a [String],
    pub cwd: &'a str,
    /// The names [`claude_sdk_remote_env_input`] carries; only these are accepted from stdin.
    pub names: Vec<&'a str>,
    pub withheld: &'a [String],
    pub token: &'a str,
    pub heartbeat: Option<ClaudeSdkRemoteHeartbeat>,
}

/// The remote shell script that starts `command` in `cwd`: `withheld` unset, the variables `names` read
/// from stdin ([`claude_sdk_remote_env_input`]) and exported, then the launch, as a supervisor with explicit
/// states:
///
/// 1. **Admission**, holding the lock: a stop that came first (`stopping` or `stopped`) ends it (137) before
///    anything starts. Otherwise `starting`, the relay and the watchdog, and the process that will become
///    `claude`, which waits until the state names it. The shell then writes `admitted <pid> <start>`, and
///    holds the lock until that process carries the marker or has exited, so a stop never finds a launch
///    that is started but not yet visible, and a stop after a remote shell that died here knows which
///    process to watch. A process that does not carry it within about ten seconds is killed by its pid,
///    which is safe because it is the shell's own child, not yet waited for. Hangup, interrupt and terminate
///    are deferred meanwhile. Then `running <pid> <start>`.
/// 2. **Running**: `claude`'s input through the relay; the shell waits for it.
/// 3. **End**, holding the lock: every process of the launch killed and checked gone, then `done`. After a
///    normal close ([`CLAUDE_SDK_REMOTE_LEAVE`]) what `claude` started is left. When one
///    outlives the kills the state becomes `stopping`, so the watchdog keeps trying. When a stop came first,
///    the shell finishes it (`orrery_stop`) and exits 137.
///
/// The watchdog stops the launch the same way under the lock (`orrery_stop`, or `orrery_leave` after a normal close) when the heartbeat ends, and
/// tries again every second while the state is `stopping`; it and the relay end by themselves once the state
/// is `done` or `stopped`, the two states that are confirmed. Exits 127 when `command` is not found there,
/// 126 on a host without bash, `/proc` or `flock`, 125 on input it refuses, 137 when a stop came first. Names
/// are checked, the rest quoted; no value is in it.
pub fn claude_sdk_remote_script(o: &ClaudeSdkRemoteScriptOptions<'_>) -> Result<String> {
    let withheld = o.withheld.iter().map(String::as_str);
    check_names(o.agent_id, o.host_id, o.names.iter().copied().chain(withheld.clone()))?;
    check_token(o.token)?;
    let beat = o.heartbeat.unwrap_or(CLAUDE_SDK_REMOTE_HEARTBEAT);
    if beat.timeout_s < 1 {
        return Err(OrreryError::new(
            ErrorCode::Internal,
            "a remote heartbeat timeout and grace are whole seconds",
        ));
    }
    let command = shell_quote(o.command);
    let args: Vec<String> = o.args.iter().map(|arg| shell_quote(arg)).collect();
    let words = Words::new(o.token).with([
        (
            "ACCEPTED",
            if o.names.is_empty() {
                "''".to_owned()
            } else {
                o.names.join("|")
            },
        ),
        ("ENV_END", CLAUDE_SDK_REMOTE_ENV_END.to_owned()),
        ("PING", CLAUDE_SDK_REMOTE_PING.to_owned()),
        ("LEAVE", CLAUDE_SDK_REMOTE_LEAVE.to_owned()),
        ("CWD", shell_quote(o.cwd)),
        ("RUN", format!("{command} {}", args.join(" ")).trim().to_owned()),
        ("COMMAND", command),
        ("GRACE", (beat.grace_s * 100).to_string()),
        ("TIMEOUT", (beat.timeout_s * 100).to_string()),
    ]);
    let unset: Vec<String> = withheld
        .map(|name| format!("unset {name} || exit {}", exit::REFUSED))
        .collect();
    Ok(words.fill(&[
        include_str!("supported.sh"),
        &unset.join("\n"),
        include_str!("environment.sh"),
        include_str!("state_dir.sh"),
        include_str!("tidy.sh"),
        include_str!("supervisor.sh"),
        include_str!("launch.sh"),
    ]))
}

/// The remote shell script that stops the launch `token`, holding its lock (so never while a launch is being
/// admitted or ended), through `orrery_stop`: `stopped` only on evidence that no marked process runs or can
/// start, otherwise `stopping`, which the watchdog keeps trying. Before admission (no state, or `starting`
/// left by a remote shell that died there) nothing may start `claude`, so `stopped` holds at once. Once a
/// process was admitted, the stop waits until that process (pid and start time) is gone or carries the
/// marker, then kills every marked process and checks them gone. Exits 0 when `stopped` (or `done`) is
/// confirmed, 4 when it is not (one outlived the kills, or the admitted process neither went nor took the
/// marker), 5 when the lock is not free in time, 126 on a host without bash, `/proc` or `flock`. Without
/// `everything` it is a normal close, through `orrery_leave`: only `claude` ends.
pub fn claude_sdk_remote_stop_script(token: &str, everything: bool) -> Result<String> {
    check_token(token)?;
    let stop = if everything { "orrery_stop" } else { "orrery_leave" };
    Ok(Words::new(token).with([("STOP", stop.to_owned())]).fill(&[
        include_str!("supported.sh"),
        include_str!("state_dir.sh"),
        include_str!("supervisor.sh"),
        include_str!("stop.sh"),
    ]))
}

#[cfg(test)]
mod tests {
    use orrery_js::json::{from_value, parse, stringify};
    use serde::Deserialize;

    use super::*;
    use crate::testing::answer;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Launch {
        command: String,
        args: Vec<String>,
        cwd: String,
        names: Vec<String>,
        withheld: Option<Vec<String>>,
        token: String,
        heartbeat: Option<Beat>,
    }

    #[derive(Deserialize)]
    struct Stop {
        token: String,
        everything: bool,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Beat {
        interval_ms: u64,
        timeout_s: u32,
        grace_s: u32,
    }

    fn said(script: Result<String>) -> orrery_vectors::Answer {
        match script {
            Ok(script) => answer(Some(script.into())),
            Err(error) => {
                let details = error.details().map(stringify);
                orrery_vectors::Answer::error(Some(error.code().as_str()), error.message(), details.as_deref())
            }
        }
    }

    #[test]
    fn sends_the_script_the_typescript_sends() {
        orrery_vectors::load("claude/remote.launch").check(|case| {
            let launch: Launch = from_value(parse(&case.input).unwrap()).unwrap();
            said(claude_sdk_remote_script(&ClaudeSdkRemoteScriptOptions {
                agent_id: "claude",
                host_id: "box",
                command: &launch.command,
                args: &launch.args,
                cwd: &launch.cwd,
                names: launch.names.iter().map(String::as_str).collect(),
                withheld: launch.withheld.as_deref().unwrap_or_default(),
                token: &launch.token,
                heartbeat: launch.heartbeat.as_ref().map(|beat| ClaudeSdkRemoteHeartbeat {
                    interval_ms: beat.interval_ms,
                    timeout_s: beat.timeout_s,
                    grace_s: beat.grace_s,
                }),
            }))
        });
        orrery_vectors::load("claude/remote.stop").check(|case| {
            let stop: Stop = from_value(parse(&case.input).unwrap()).unwrap();
            said(claude_sdk_remote_stop_script(&stop.token, stop.everything))
        });
        orrery_vectors::load("claude/remote.environment").check(|case| {
            let env: Env = from_value(parse(&case.input).unwrap()).unwrap();
            answer(Some(claude_sdk_remote_env_input(&env).into()))
        });
    }
}
