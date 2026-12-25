//! The launch boundary of the Claude Agent SDK driver (#1118, tracking #1153).
//!
//! A `driver: claude-agent-sdk` agent runs Claude through the Claude Agent SDK against the
//! person's own installed, unmodified `claude`, signed in with their own `claude auth login`,
//! the way T3 Code does it. Everything here runs before a session is given work, on Orrery's own
//! machine, and refuses rather than guesses:
//!
//! - **Executable.** `command` (or `claude` on PATH) is resolved to the file that would run, by
//!   its real path. One inside an `@anthropic-ai/claude-agent-sdk*` package is the SDK's bundled
//!   CLI, not the person's install, and is refused. On Windows only a program (`.exe`) can be
//!   started without a shell, so npm's `claude.cmd` stands for the `claude.exe` it runs (#1803).
//! - **Credentials and overrides.** Orrery offers no login and never opens anything under Claude's
//!   config directory, keychain or token files. The child's environment is the daemon's with
//!   every Anthropic and Claude variable taken out but `CLAUDE_CONFIG_DIR` (the person's choice
//!   of login), and every variable a secret is read from withheld ([`claude_sdk_environment`]); then
//!   the agent's own literal `env`, then the values its secret references were delivered
//!   (`secrets`, #1126). A credential or a Claude override reaches Claude only from the agent's
//!   config or from the login Claude keeps itself.
//! - **Login.** `claude auth status --json`, under a deadline, must say `loggedIn: true`. Not
//!   signed in is a session-open error that says to run `claude auth login` on that machine; no
//!   answer, a timeout or an answer Orrery cannot read is a failure too, never a pass.
//!
//! Nothing here reads, stores or forwards a token. What it learns (version, auth method and
//! provider) is what `claude` printed about itself.

use std::collections::HashSet;
use std::process::Stdio;
use std::rc::Rc;
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::{AbortController, AbortSignal, ErrorCode, OrreryError, Promise, Result, json, node_path};
use orrery_contracts::agents::AgentSpec;
use orrery_js::json::parse;
use orrery_js::{number, regexp, string};
use orrery_sys::fs::{self, Access};
use orrery_sys::os;
use serde_json::{Map, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::time::{Instant, sleep_until};

use crate::attestation::VerifyInstall;
use crate::js::text_of;
use crate::pending::{CLAUDE_SDK_DEFAULT_COMMAND, CLAUDE_SDK_WARNING, is_secret_ref, literal_env};
use crate::process::{Exit, NotStarted, Signal, end_group, own_group, reaped};

/// Environment variables by name, in the order they were given.
pub type Env = IndexMap<String, String>;

/// True for an agent Orrery drives through the Claude Agent SDK rather than ACP.
pub fn claude_sdk_requested(agent: &AgentSpec) -> bool {
    text_of(agent.rest.get("type")) == Some("acp") && agent.driver.as_deref() == Some("claude-agent-sdk")
}

/// The experimental flag the Claude Agent SDK route sits behind.
pub const CLAUDE_SDK_FLAG: &str = "claude-agent-sdk";

/// The refusal for a `driver: claude-agent-sdk` agent while the experimental `claude-agent-sdk`
/// flag is off (the default): nothing is looked up, started or read before it.
pub fn claude_sdk_not_enabled(agent_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::NotSupported,
        format!(
            "agent {agent_id} has driver: claude-agent-sdk, which is experimental and off. To turn it on, set \
             experimental: {{ {CLAUDE_SDK_FLAG}: true }} in orrery.config.yaml. {CLAUDE_SDK_WARNING}"
        ),
    )
    .with_details(json!({ "agentId": agent_id, "feature": CLAUDE_SDK_FLAG }))
}

/// The refusal for a `driver: claude-agent-sdk` agent that reached the ACP session opener.
pub fn claude_sdk_not_acp(agent_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::NotSupported,
        format!(
            "agent {agent_id} has driver: claude-agent-sdk, which Orrery drives through the Claude Agent SDK, not ACP; \
             only the daemon's session factory opens it."
        ),
    )
    .with_details(json!({ "agentId": agent_id }))
}

/// Inherited variables that choose Claude's account, credential or provider, change what Claude
/// runs or loads (`CLAUDE_*` overrides such as an env file or a second config), or mark the
/// process as running inside another Claude Code (#1126). None of them comes from the daemon's
/// environment: the agent's own `env` is the only place Orrery takes one from. `CLAUDE_CONFIG_DIR`
/// is kept: it is where the person's own login and settings live, and Orrery writes nothing there.
pub fn is_claude_credential_variable(name: &str) -> bool {
    let upper = name.to_uppercase();
    if upper == "CLAUDE_CONFIG_DIR" {
        return false;
    }
    upper.starts_with("ANTHROPIC_")
        || upper.starts_with("CLAUDE_")
        || upper == "CLAUDECODE"
        || upper == "AWS_BEARER_TOKEN_BEDROCK"
}

/// What the agent's secret references were delivered, from `claude_sdk_secrets`.
#[derive(Clone, Debug, Default)]
pub struct ClaudeSdkDeliveredSecrets {
    pub env: Env,
    pub withheld: Vec<String>,
}

/// The environment the SDK's `claude` runs with: `base` (the daemon's) without any Claude or
/// Anthropic variable and without what `delivered` withholds, then `orrery_env` (what Orrery itself
/// adds to a session, filtered the same way and withheld the same way, so Orrery never sets a
/// variable the agent's config did not), the agent's literal `env`, and last the variables its
/// secret references fill. A secret reference that was not delivered is refused: it never falls back
/// to anything inherited. Windows reads names without their case, so there a later `PATH` replaces
/// an earlier `Path`.
pub fn claude_sdk_environment(
    agent: &AgentSpec,
    base: &Env,
    orrery_env: &Env,
    delivered: &ClaudeSdkDeliveredSecrets,
    platform: &str,
) -> Result<Env> {
    let references = || {
        agent
            .env
            .iter()
            .filter(|(_, value)| is_secret_ref(value))
            .map(|(name, _)| name)
    };
    let missing: Vec<&str> = references()
        .filter(|name| !delivered.env.contains_key(*name))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(OrreryError::new(
            ErrorCode::Internal,
            format!(
                "agent {} takes {} from a secret reference that was not delivered to this session.",
                agent.id,
                missing.join(", ")
            ),
        )
        .with_details(json!({ "agentId": agent.id, "variables": missing })));
    }
    let withheld: HashSet<String> = delivered.withheld.iter().map(|name| name.to_uppercase()).collect();
    let kept = |name: &&String| !is_claude_credential_variable(name) && !withheld.contains(&name.to_uppercase());
    let inherited = base.iter().filter(|(name, _)| kept(name));
    let added = orrery_env.iter().filter(|(name, _)| kept(name));
    let literal = literal_env(agent).map(|(name, value)| (name.clone(), value.to_owned()));
    let filled = references().map(|name| (name.clone(), delivered.env[name].clone()));
    let layers = inherited
        .chain(added)
        .map(|(name, value)| (name.clone(), value.clone()))
        .chain(literal)
        .chain(filled);
    if platform != "win32" {
        return Ok(layers.collect());
    }
    let mut by_name = IndexMap::new();
    for (name, value) in layers {
        by_name.insert(name.to_uppercase(), (name, value));
    }
    Ok(by_name.into_values().collect())
}

/// The file `command` runs, by real path: an absolute or relative path as given, a bare name
/// through `PATH`. On Windows that is always an `.exe`: `claude` means `claude.exe`, or the one
/// behind npm's `claude.cmd`. Refuses a missing or non-executable file and the SDK's bundled CLI.
pub async fn resolve_claude_executable(agent: &AgentSpec, env: &Env, cwd: &str, platform: &str) -> Result<String> {
    let command = if agent.command.is_empty() {
        CLAUDE_SDK_DEFAULT_COMMAND
    } else {
        &agent.command
    };
    for candidate in command_candidates(command, env, cwd, platform) {
        let Some(real) = executable_file(&candidate, platform).await else {
            continue;
        };
        // A path segment that marks the SDK's own packages, the bundled per-platform CLI among them.
        let bundled = regexp!(
            r"[\\/]node_modules[\\/]@anthropic-ai[\\/]claude-agent-sdk[^\\/]*[\\/]",
            "i"
        );
        if bundled.test(&format!("{real}{}", std::path::MAIN_SEPARATOR)) {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                format!(
                    "agent {} would run {real}, the Claude Agent SDK's bundled CLI. driver: claude-agent-sdk runs only \
                     your own installed, unmodified `claude`: install Claude Code and point command at it.",
                    agent.id
                ),
            )
            .with_details(json!({ "agentId": agent.id, "executable": real })));
        }
        return Ok(real);
    }
    if platform == "win32"
        && let Some(script) = windows_script(command, env, cwd).await
    {
        return Err(OrreryError::new(
            ErrorCode::AgentTransport,
            format!(
                "agent {} has driver: claude-agent-sdk, but {script} is a script, and on Windows Orrery starts only a \
                 program. Set command to the full path of your claude.exe.",
                agent.id
            ),
        )
        .with_details(json!({ "agentId": agent.id, "command": command, "script": script })));
    }
    let place = if is_path_like(command) { "file" } else { "on PATH" };
    Err(OrreryError::new(
        ErrorCode::AgentTransport,
        format!(
            "agent {} has driver: claude-agent-sdk, but {command} is not an executable {place}. Install Claude Code on \
             this machine and sign in with `claude auth login`, or set command to its path.",
            agent.id
        ),
    )
    .with_details(json!({ "agentId": agent.id, "command": command })))
}

fn is_path_like(command: &str) -> bool {
    node_path::is_absolute(command) || command.contains('/') || command.contains('\\')
}

fn command_candidates(command: &str, env: &Env, cwd: &str, platform: &str) -> Vec<String> {
    let files = command_files(command, env, cwd, platform);
    if platform == "win32" {
        files.iter().flat_map(|file| windows_programs(file)).collect()
    } else {
        files
    }
}

/// `command` as a file: the path itself, or the name in each `PATH` directory, in order.
fn command_files(command: &str, env: &Env, cwd: &str, platform: &str) -> Vec<String> {
    if is_path_like(command) {
        return vec![node_path::resolve(&[cwd, command])];
    }
    let windows = platform == "win32";
    let path = if windows {
        env.iter()
            .find(|(name, _)| name.to_uppercase() == "PATH")
            .map(|(_, value)| value)
    } else {
        env.get("PATH")
    };
    let delimiter = if windows || cfg!(windows) { ';' } else { ':' };
    // An empty PATH entry means the current directory to a shell; Orrery does not search it.
    path.map_or("", String::as_str)
        .split(delimiter)
        .filter(|dir| !dir.is_empty() && node_path::is_absolute(dir))
        .map(|dir| node_path::join(&[dir, command]))
        .collect()
}

fn is_program(file: &str) -> bool {
    regexp!(r"\.exe$", "i").test(file)
}

/// The programs `file` can stand for on Windows, first choice first: itself when it is an `.exe`,
/// else the `.exe` of that name, else the one an npm install's launcher script beside it runs
/// (npm puts `claude`, `claude.cmd` and `claude.ps1` next to its `node_modules`).
fn windows_programs(file: &str) -> Vec<String> {
    if is_program(file) {
        return vec![file.to_owned()];
    }
    let script = regexp!(r"\.(?:cmd|bat|ps1)$", "i");
    let mut programs = Vec::new();
    if !script.test(file) {
        programs.push(format!("{file}.exe"));
    }
    let name = script.replace(node_path::basename(file), "").to_lowercase();
    if name == CLAUDE_SDK_DEFAULT_COMMAND {
        let dir = node_path::dirname(file);
        let npm = ["node_modules", "@anthropic-ai", "claude-code", "bin", "claude.exe"];
        programs.push(node_path::join(&[&[dir][..], &npm[..]].concat()));
    }
    programs
}

/// The script `command` names on Windows, when that is all there is: it cannot be started without a
/// shell.
async fn windows_script(command: &str, env: &Env, cwd: &str) -> Option<String> {
    for file in command_files(command, env, cwd, "win32") {
        for extension in ["", ".cmd", ".bat", ".ps1"] {
            let script = format!("{file}{extension}");
            if !is_program(&script) && executable_file(&script, "win32").await.is_some() {
                return Some(script);
            }
        }
    }
    None
}

async fn executable_file(path: &str, platform: &str) -> Option<String> {
    let real = fs::realpath(path).await.ok()?;
    if !fs::stat(&real).await.ok()?.is_file() {
        return None;
    }
    if platform != "win32" {
        fs::access(&real, Access::X_OK).await.ok()?;
    }
    Some(real)
}

/// What `claude` said about itself before the session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeSdkPreflight {
    /// The real path of the `claude` that runs.
    pub executable: String,
    /// What it answered its two probes.
    pub probe: ClaudeProbe,
    /// The environment the session's `claude` runs with ([`claude_sdk_environment`]).
    pub env: Env,
}

/// What `claude` answered `--version` and `auth status --json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeProbe {
    /// `claude --version`: the version number alone.
    pub version: String,
    /// `authMethod` from `claude auth status --json` (`claude.ai`, `oauth_token`, `api_key`, …).
    pub auth_method: String,
    /// `apiProvider` from the same answer (`firstParty`, `bedrock`, …).
    pub api_provider: String,
}

/// What a checked install must report, and the file to run instead of the one resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedInstall {
    pub claude_code: String,
    pub executable: Option<String>,
}

pub struct ClaudeSdkPreflightOptions<'a> {
    pub agent: &'a AgentSpec,
    pub cwd: String,
    /// The daemon's environment.
    pub base_env: Env,
    /// What Orrery adds to the session's environment (filtered like `base_env`).
    pub orrery_env: Env,
    /// What the agent's secret references were delivered (`claude_sdk_secrets`).
    pub secrets: ClaudeSdkDeliveredSecrets,
    /// Each of `claude --version` and `claude auth status` gets this long.
    pub timeout_ms: i64,
    pub signal: Option<AbortSignal>,
    pub platform: &'static str,
    /// Checked on the resolved `claude` before Orrery runs it at all, even for `--version` (#1124):
    /// fails to refuse it. A returned `claude_code` is the version it must then report, and a
    /// returned `executable` is the file Orrery runs instead of the resolved one (its own copy of
    /// the verified bytes). It gets `verify_timeout_ms` and the preflight's cancellation through
    /// its signal; once either ends it, the preflight fails and no probe is started, whenever the
    /// check itself returns.
    pub verify_install: Option<VerifyInstall>,
    /// How long `verify_install` gets, a first copy of the image included.
    pub verify_timeout_ms: i64,
}

impl<'a> ClaudeSdkPreflightOptions<'a> {
    pub fn new(agent: &'a AgentSpec, cwd: impl Into<String>) -> Self {
        ClaudeSdkPreflightOptions {
            agent,
            cwd: cwd.into(),
            base_env: daemon_env(),
            orrery_env: Env::new(),
            secrets: ClaudeSdkDeliveredSecrets::default(),
            timeout_ms: CLAUDE_SDK_PREFLIGHT_TIMEOUT_MS,
            signal: None,
            platform: os::PLATFORM,
            verify_install: None,
            verify_timeout_ms: CLAUDE_SDK_VERIFY_TIMEOUT_MS,
        }
    }
}

/// `process.env`.
pub fn daemon_env() -> Env {
    std::env::vars_os()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        // Windows keeps each drive's directory in variables like `=C:`, which Node does not show.
        .filter(|(name, _)| !name.starts_with('='))
        .collect()
}

pub const CLAUDE_SDK_PREFLIGHT_TIMEOUT_MS: i64 = 20_000;
pub const CLAUDE_SDK_VERIFY_TIMEOUT_MS: i64 = 120_000;

/// Output beyond this is not an answer `claude` gives to these two commands.
const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Resolve the person's `claude`, build its environment, and check it is signed in. Fails with an
/// error naming what to do for every way that can fail.
pub async fn claude_sdk_preflight(options: ClaudeSdkPreflightOptions<'_>) -> Result<ClaudeSdkPreflight> {
    let ClaudeSdkPreflightOptions { agent, cwd, signal, .. } = options;
    let env = claude_sdk_environment(
        agent,
        &options.base_env,
        &options.orrery_env,
        &options.secrets,
        options.platform,
    )?;
    let resolved = resolve_claude_executable(agent, &env, &cwd, options.platform).await?;
    // Before it is run with the session's environment, credentials included.
    let expected = match &options.verify_install {
        Some(verify) => {
            verify_bounded(&agent.id, &resolved, verify, options.verify_timeout_ms, signal.as_ref()).await?
        }
        None => None,
    };
    let (version, image) = expected.map_or((None, None), |e| (Some(e.claude_code), e.executable));
    let executable = image.unwrap_or(resolved);
    let run = |args: &[&str]| {
        run_bounded(
            &executable,
            args,
            RunBounded {
                cwd: cwd.clone(),
                env: env.clone(),
                timeout_ms: options.timeout_ms,
                signal: signal.clone(),
                input: None,
            },
        )
    };
    let probe = probe_claude(&agent.id, &executable, run, None, version.as_deref()).await?;
    Ok(ClaudeSdkPreflight { executable, probe, env })
}

/// Where a probed `claude` runs, as its errors name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeProbePlace {
    /// "on this machine", "on host build-box".
    pub on: String,
    /// Where the person runs a command to fix it: "here", "on build-box".
    pub there: String,
}

/// Ask `claude` (through `run`) for its version and whether it is signed in, and refuse it for
/// every way that can fail. `place` is where it runs when that is not this machine;
/// `expected_version`, the version a verified image must report. Only the version number and two
/// short identifiers are kept from what it printed.
pub async fn probe_claude(
    agent_id: &str,
    executable: &str,
    run: impl Fn(&[&str]) -> Promise<BoundedResult>,
    place: Option<&ClaudeProbePlace>,
    expected_version: Option<&str>,
) -> Result<ClaudeProbe> {
    let (on, there) = place.map_or(("on this machine", "here"), |p| (&p.on, &p.there));
    // Where the probe ran, named in a failure only when it is not this machine.
    let at = place.map_or(String::new(), |p| format!(" {}", p.on));
    let refuse = |code: ErrorCode, message: String, details: Map<String, Value>| {
        let mut all = Map::new();
        all.insert("agentId".to_owned(), agent_id.into());
        all.insert("executable".to_owned(), executable.into());
        all.extend(details);
        Err(OrreryError::new(code, message).with_details(all))
    };

    let version = run(&["--version"]).await;
    // Only the version number is kept from what the CLI printed: `command` is configurable, so
    // its output is untrusted and none of its text reaches an error or a log.
    let version_ok = version.completed() && version.code == Some(0);
    let number = if version_ok {
        cli_version(string::trim(&version.stdout))
    } else {
        None
    };
    let Some(number) = number else {
        let said = if version_ok {
            "printed no Claude Code version".to_owned()
        } else {
            version.describe()
        };
        return refuse(
            ErrorCode::AgentTransport,
            format!("agent {agent_id}: {executable} --version{at} {said}; it is not a Claude Code Orrery can run."),
            version.failure_details(),
        );
    };
    if let Some(expected) = expected_version.filter(|expected| *expected != number) {
        return Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "agent {agent_id}: {executable} is the image Orrery verified for Claude Code {expected}, but it \
                 reports {number}; Orrery refuses it."
            ),
        )
        .with_details(json!({
            "agentId": agent_id, "executable": executable, "expected": expected, "reported": number,
        })));
    }

    let status = run(&["auth", "status", "--json"]).await;
    // A probe that did not finish (timeout, cancellation, signal, output over the cap, no
    // start) says nothing, whatever it printed first.
    let answer = if status.completed() {
        parse_auth_status(&status.stdout)
    } else {
        None
    };
    let Some(answer) = answer else {
        let said = if status.completed() {
            "gave no answer Orrery can read".to_owned()
        } else {
            status.describe()
        };
        return refuse(
            ErrorCode::AgentTransport,
            format!(
                "agent {agent_id}: {executable} auth status {said}, so Orrery cannot tell whether it is signed in. \
                 Check `claude auth status` {on}."
            ),
            status.failure_details(),
        );
    };
    // The known signed-out answer, which the CLI may give with a nonzero exit.
    if answer.get("loggedIn") == Some(&Value::Bool(false)) {
        let or = if place.is_some() {
            "."
        } else {
            ", or give the agent its own API key in env."
        };
        let details = Map::from_iter([("reason".to_owned(), Value::from("claude-not-logged-in"))]);
        return refuse(
            ErrorCode::AgentTransport,
            format!(
                "agent {agent_id}: Claude Code is not signed in {on}. Run `claude auth login` {there} as the person \
                 whose account this agent uses (Orrery offers no login){or}"
            ),
            details,
        );
    }
    // Signed in counts only from a probe that finished and exited 0.
    if status.code != Some(0) {
        return refuse(
            ErrorCode::AgentTransport,
            format!(
                "agent {agent_id}: {executable} auth status said signed in but {}, so Orrery does not take it as \
                 signed in. Check `claude auth status` {on}.",
                status.describe()
            ),
            status.failure_details(),
        );
    }
    Ok(ClaudeProbe {
        version: number,
        auth_method: token(answer.get("authMethod")),
        api_provider: token(answer.get("apiProvider")),
    })
}

/// `verify(resolved)` with a deadline and the preflight's cancellation, both of which end it
/// through its signal and fail the preflight at once, even while the check is stuck in a call
/// the signal cannot reach (an open on a slow file system). Its later answer is then ignored:
/// the caller has already failed, so no probe is started from it.
async fn verify_bounded(
    agent_id: &str,
    resolved: &str,
    verify: &VerifyInstall,
    timeout_ms: i64,
    outer: Option<&AbortSignal>,
) -> Result<Option<VerifiedInstall>> {
    let cancelled = || {
        OrreryError::new(
            ErrorCode::Cancelled,
            format!("checking {resolved} for agent {agent_id} was cancelled"),
        )
        .with_details(json!({ "agentId": agent_id, "executable": resolved }))
    };
    if outer.is_some_and(AbortSignal::aborted) {
        return Err(cancelled());
    }
    let controller = AbortController::new();
    let deadline = Instant::now() + millis(timeout_ms);
    let check = Promise::spawn(verify(resolved.to_owned(), controller.signal()));
    let never = AbortSignal::never();
    let ended = tokio::select! {
        biased;
        _ = outer.unwrap_or(&never).wait() => cancelled(),
        result = check => return result,
        () = sleep_until(deadline) => OrreryError::new(
            ErrorCode::AgentTransport,
            format!(
                "agent {agent_id}: checking {resolved} against Orrery's verified Claude Code took longer than {} s; \
                 Orrery does not run it.",
                number::to_string(number::round(timeout_ms as f64 / 1_000.0))
            ),
        )
        .with_details(json!({ "agentId": agent_id, "executable": resolved, "reason": "verify-timeout" })),
    };
    controller.abort_default();
    Err(ended)
}

/// A Claude Code version number at the start of `claude --version`.
fn cli_version(text: &str) -> Option<String> {
    regexp!(r"^\d{1,4}\.\d{1,4}\.\d{1,6}(?:-[0-9A-Za-z.]{1,32})?(?=\s|$)")
        .exec(text)
        .map(|found| found.text().to_owned())
}

/// A short identifier the CLI reported, or `unknown`: no other CLI text is kept.
fn token(value: Option<&Value>) -> String {
    text_of(value)
        .filter(|text| regexp!("^[A-Za-z0-9_][A-Za-z0-9._-]{0,39}$").test(text))
        .unwrap_or("unknown")
        .to_owned()
}

/// The JSON object `claude auth status --json` prints, or `None` for anything else.
pub fn parse_auth_status(stdout: &str) -> Option<Map<String, Value>> {
    let text = string::trim(stdout);
    if !text.starts_with('{') {
        return None;
    }
    match parse(text) {
        Ok(Value::Object(answer)) if answer.get("loggedIn").is_some_and(Value::is_boolean) => Some(answer),
        _ => None,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoundedResult {
    /// The exit code, when the process exited on its own.
    pub code: Option<i32>,
    pub signal: Option<String>,
    /// Standard output, only when the process completed within the cap. Standard error is never
    /// read.
    pub stdout: String,
    pub timed_out: bool,
    pub aborted: bool,
    /// Standard output went over `MAX_OUTPUT_BYTES`; the process was killed.
    pub over_limit: bool,
    /// The process could not be started: the system error code (`ENOENT`, `EACCES`, …).
    pub spawn_error: Option<String>,
}

impl BoundedResult {
    /// The process ran to its own exit: not timed out, cancelled, signalled, over the cap or
    /// unstarted.
    pub fn completed(&self) -> bool {
        !self.timed_out
            && !self.aborted
            && !self.over_limit
            && self.signal.is_none()
            && self.spawn_error.is_none()
            && self.code.is_some()
    }

    fn describe(&self) -> String {
        if self.aborted {
            "was cancelled".to_owned()
        } else if self.timed_out {
            "did not answer in time".to_owned()
        } else if self.over_limit {
            "printed more than Orrery reads".to_owned()
        } else if let Some(code) = &self.spawn_error {
            format!("could not start ({code})")
        } else if let Some(signal) = &self.signal {
            format!("was ended by {signal}")
        } else {
            match self.code {
                Some(code) => format!("exited with {code}"),
                None => "exited with no code".to_owned(),
            }
        }
    }

    /// Nothing the CLI printed: its output is untrusted and may carry anything.
    fn failure_details(&self) -> Map<String, Value> {
        let mut details = Map::from_iter([("exitCode".to_owned(), Value::from(self.code))]);
        if let Some(signal) = &self.signal {
            details.insert("signal".to_owned(), signal.as_str().into());
        }
        for (name, set) in [
            ("timedOut", self.timed_out),
            ("aborted", self.aborted),
            ("overLimit", self.over_limit),
        ] {
            if set {
                details.insert(name.to_owned(), true.into());
            }
        }
        if let Some(code) = &self.spawn_error {
            details.insert("spawnError".to_owned(), code.as_str().into());
        }
        details
    }
}

/// After Orrery kills a probe, how long it waits for the pipe to close before settling anyway. A
/// descendant that inherited standard output can hold the pipe open after the probe is gone.
pub const PROBE_KILL_SETTLE_MS: i64 = 1_000;

#[derive(Clone, Debug, Default)]
pub struct RunBounded {
    pub cwd: String,
    pub env: Env,
    pub timeout_ms: i64,
    pub signal: Option<AbortSignal>,
    /// Written to the program's stdin, which is then closed; without it stdin is not opened.
    pub input: Option<String>,
}

pub(crate) fn millis(ms: i64) -> Duration {
    Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

/// Run `file` with a deadline, a cancellation signal and an output cap, each of which kills it
/// and is reported by its own flag. Standard error goes nowhere: none of the CLI's text is kept.
///
/// Bounded whatever the probe does: an already-cancelled signal spawns nothing; on POSIX the
/// probe gets its own process group and a kill is sent to the whole group; once killed, the
/// promise settles when the pipe closes or `PROBE_KILL_SETTLE_MS` later, whichever is first, with
/// the pipe closed. It owns only the processes it started; nothing here is a session.
pub fn run_bounded<S: AsRef<str>>(file: &str, args: &[S], o: RunBounded) -> Promise<BoundedResult> {
    if o.signal.as_ref().is_some_and(AbortSignal::aborted) {
        return Promise::resolved(BoundedResult {
            aborted: true,
            ..BoundedResult::default()
        });
    }
    let mut command = Command::new(file);
    command
        .args(args.iter().map(AsRef::as_ref))
        .current_dir(&o.cwd)
        .env_clear()
        .envs(&o.env)
        .stdin(if o.input.is_none() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = match own_group(&mut command).spawn() {
        Ok(child) => child,
        Err(error) => {
            let NotStarted(code) = NotStarted::from(&error);
            let known = regexp!("^[A-Z0-9_]{1,40}$").test(&code);
            return Promise::resolved(BoundedResult {
                spawn_error: Some(if known { code } else { "UNKNOWN".to_owned() }),
                ..BoundedResult::default()
            });
        }
    };
    if let (Some(input), Some(mut stdin)) = (o.input, child.stdin.take()) {
        // A program that exits without reading it closes the pipe; that is its answer, not an error.
        orrery_base::spawn(async move {
            let _ = stdin.write_all(string::to_utf8(&input).as_bytes()).await;
        });
    }
    let stdout = child.stdout.take();
    let started = Started {
        pid: child.id(),
        exited: reaped(child),
        stdout,
    };
    Promise::spawn(bounded(started, Instant::now() + millis(o.timeout_ms), o.signal))
}

struct Started {
    pid: Option<u32>,
    exited: (Promise<Exit>, Rc<dyn Fn(Signal)>),
    stdout: Option<tokio::process::ChildStdout>,
}

async fn bounded(started: Started, deadline: Instant, signal: Option<AbortSignal>) -> BoundedResult {
    let Started {
        pid,
        exited: (exited, kill_one),
        mut stdout,
    } = started;
    let signal = signal.unwrap_or_else(AbortSignal::never);
    let mut out = BoundedResult::default();
    let mut bytes = Vec::new();
    let mut settle_at: Option<Instant> = None;
    let kill = || {
        // The whole group, a descendant that outlived the probe included.
        end_group(pid, &*kill_one);
        Some(Instant::now() + millis(PROBE_KILL_SETTLE_MS))
    };
    let mut chunk = vec![0; 16 * 1024];
    loop {
        // Closed: it exited, and nothing holds its pipe (once killed, Orrery closed it).
        if exited.is_settled() && stdout.is_none() {
            break;
        }
        tokio::select! {
            biased;
            _ = signal.wait(), if !out.aborted => {
                out.aborted = true;
                if settle_at.is_none() {
                    settle_at = kill();
                    stdout = None;
                }
            }
            () = sleep_until(deadline), if !out.timed_out => {
                out.timed_out = true;
                if settle_at.is_none() {
                    settle_at = kill();
                    stdout = None;
                }
            }
            read = read_some(&mut stdout, &mut chunk) => match read {
                0 => stdout = None,
                read => {
                    bytes.extend_from_slice(&chunk[..read]);
                    if bytes.len() > MAX_OUTPUT_BYTES {
                        out.over_limit = true;
                        settle_at = kill();
                        stdout = None;
                    }
                }
            },
            _ = exited.clone(), if !exited.is_settled() => {}
            () = sleep_until(settle_at.unwrap_or(deadline)), if settle_at.is_some() => break,
        }
    }
    if let Some(exit) = exited.peek() {
        out.code = exit.code;
        out.signal = exit.signal;
    }
    if settle_at.is_none() {
        out.stdout = String::from_utf8_lossy(&bytes).into_owned();
    }
    out
}

/// One read, or none ever once the pipe is closed. An error is the end of it.
async fn read_some(stdout: &mut Option<tokio::process::ChildStdout>, chunk: &mut [u8]) -> usize {
    match stdout {
        Some(pipe) => pipe.read(chunk).await.unwrap_or(0),
        None => std::future::pending().await,
    }
}
