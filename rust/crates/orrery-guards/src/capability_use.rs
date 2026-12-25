//! The server-verified use decision for catalog capabilities (#337): what a session open asks
//! before an agent is given an MCP server from the shared catalog. It mirrors the secret use
//! decision (#336): one current authority of the run's owner must name each server, the host
//! it runs on with that host's endpoint binding, and the definition it was granted for.

use std::rc::Rc;

use orrery_base::node_path;
use orrery_base::{LocalBoxFuture, Result, json};
use orrery_contracts::agents::{AgentHost, Env, EnvValue, ExecOptions, HostSpec};
use orrery_js::{json as js, string};
use sha2::{Digest, Sha256};

use crate::file_stat;

/// One catalog MCP server a session is about to be given, on the agent's host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerUse {
    /// The catalog id.
    pub id: String,
    pub host_id: String,
    /// `secret_host_binding` of that host's spec: the endpoint the server will run on.
    pub host_binding: String,
    /// `mcp_server_definition_digest` of the definition as resolved now.
    pub definition: String,
    /// The configured command was checked on that host to be a trusted executable (see
    /// [`TRUSTED_EXECUTABLE_POLICY`]): exactly that absolute, canonical path, no symbolic link
    /// anywhere on it, and the file and every directory above it owned by root or the account
    /// the agent runs as and writable by no one else. Only then does a grant naming the server
    /// pin what is executed; a `"*"` grant covers a server that is not.
    pub trusted_executable: bool,
}

/// One skill a session is about to be given (#337). Its content travels inline in the
/// prompt, read on the daemon's machine, so no host path is involved: the grant pins the
/// content itself by its digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillUse {
    pub id: String,
    /// `sha256:` content digest of exactly what will be delivered.
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapabilityUse {
    McpServer(McpServerUse),
    Skill(SkillUse),
}

/// Whether `command` is an absolute path on that host (POSIX for SSH hosts).
pub fn is_absolute_command(command: &str, host: &HostSpec) -> bool {
    match host {
        HostSpec::Ssh(_) => command.starts_with('/'),
        HostSpec::Local(_) => node_path::is_absolute(command),
    }
}

/// `m1:` plus 32 hex digits of a sha256 over what the server is: its command, arguments and
/// environment, with secret references as references (never a value). A grant pinned to it
/// does not follow an id the config points at another command.
pub fn mcp_server_definition_digest(command: &str, args: &[String], env: &Env) -> String {
    let mut env: Vec<(&String, &EnvValue)> = env.iter().collect();
    env.sort_by(|(a, _), (b, _)| string::compare(a, b));
    let text = js::stringify(&json!([command, args, env]));
    let digest = hex::encode(Sha256::digest(text));
    format!("m1:{}", &digest[..32])
}

/// Resolves when the run may be given every one of the uses now; fails when not.
pub type CapabilityUseCheck = Rc<dyn Fn(String, Vec<CapabilityUse>) -> LocalBoxFuture<'static, Result<()>>>;

const AVAILABILITY_TIMEOUT_MS: i64 = 15_000;

/// A literal `PATH` the server (or else the agent) is configured with; a secret reference is not one.
fn configured_path<'a>(server: &'a Env, agent: &'a Env) -> Option<&'a str> {
    [server, agent].into_iter().find_map(|env| match env.get("PATH") {
        Some(EnvValue::String(path)) => Some(path.as_str()),
        Some(EnvValue::SecretRef(_)) | None => None,
    })
}

async fn executable(path: &str) -> bool {
    match file_stat::stat(path).await {
        Ok(info) if info.is_file() => may_execute(path),
        _ => false,
    }
}

/// `access(path, X_OK)`.
#[cfg(unix)]
fn may_execute(path: &str) -> bool {
    rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
}

#[cfg(windows)]
fn may_execute(_path: &str) -> bool {
    true
}

/// The executable `command` names on this machine: an absolute path as it is, a relative path from
/// `cwd`, a bare name on `path`.
pub async fn find_local_executable(command: &str, cwd: &str, path: Option<&str>) -> Option<String> {
    // An absolute command is exactly that file: no extension is ever appended to it.
    if node_path::is_absolute(command) {
        return executable(command).await.then(|| command.to_owned());
    }
    let extensions = if cfg!(windows) {
        let listed = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned());
        let listed = listed.split(';').filter(|ext| !ext.is_empty()).map(str::to_owned);
        std::iter::once(String::new()).chain(listed).collect()
    } else {
        vec![String::new()]
    };
    let bases = if command.contains('/') || (cfg!(windows) && command.contains('\\')) {
        vec![node_path::resolve(&[cwd, command])]
    } else {
        path.unwrap_or_default()
            .split(if cfg!(windows) { ';' } else { ':' })
            .filter(|dir| !dir.is_empty())
            .map(|dir| node_path::join(&[&node_path::resolve(&[cwd, dir]), command]))
            .collect()
    };
    for base in bases {
        for ext in &extensions {
            let candidate = format!("{base}{ext}");
            if executable(&candidate).await {
                return Some(candidate);
            }
        }
    }
    None
}

/// The longest executable path a host's answer may name; anything else is not an answer.
const MAX_PATH_LENGTH: usize = 4096;
const PATH_MARKER: &str = "__orrery_path__=";

/// What a grant naming one MCP server requires of its executable before it covers it (#337):
///
/// - the configured command is an absolute path, and the file found is exactly that path:
///   no `PATH` search, no working directory and no appended extension decide it;
/// - the path is canonical: not a symbolic link, with no symbolic link, `.` or `..` in any
///   directory above it (the path is its own `pwd -P` resolution);
/// - the file is an executable regular file;
/// - the file and every directory above it, up to `/`, is owned by root or by the account the
///   agent runs as on that host, and is writable by neither its group nor others, with no
///   ACL (`+`) on any of them.
///
/// So no one but an administrator of that host, or the agent's own account, can put another
/// program at the granted path. It is checked on the agent's host every time the server is
/// delivered, the same way locally and over SSH, by one POSIX shell script. A Windows host is
/// never trusted this way: its file permissions are not modes this check can read, so only a
/// `"*"` grant covers a catalog server there. A path that fails the check still runs under
/// `"*"`; it is only a narrow grant that does not cover it.
pub const TRUSTED_EXECUTABLE_POLICY: &str = "absolute-canonical-admin-owned";

/// The POSIX shell lines that exit 0 when `$p` meets [`TRUSTED_EXECUTABLE_POLICY`] and non-zero
/// otherwise. Run in a subshell: they set options and exit.
///
/// The verdict must not depend on the environment being judged: the configured `PATH` (or a
/// function from a login profile) could otherwise supply its own `ls` or `id`. Tools are found on a
/// fixed system `PATH` only, through `command` (never a function), in the C locale.
const TRUST_CHECK: &str = r#"PATH=/usr/bin:/bin; export PATH; LC_ALL=C; export LC_ALL
set -f
case $p in /*) ;; *) exit 5 ;; esac
[ -f "$p" ] && [ ! -L "$p" ] && [ -x "$p" ] || exit 5
d=$(cd -P -- "${p%/*}/" && pwd -P) || exit 5
[ "${d%/}/${p##*/}" = "$p" ] || exit 5
u=$(command id -u) || exit 5
x=$p
while :; do
  l=$(command ls -ldn -- "$x") || exit 5
  set -- $l
  [ "$3" = 0 ] || [ "$3" = "$u" ] || exit 5
  case $1 in ?????w* | ????????w* | ??????????+*) exit 5 ;; esac
  [ "$x" = / ] && break
  x=${x%/*}; [ -n "$x" ] || x=/
done"#;

/// A script that prints `1` when `command` names a trusted executable and `0` when not.
pub fn trusted_executable_script(command: &str) -> String {
    format!(
        "p={}\nif ( {TRUST_CHECK}\n) >/dev/null 2>&1; then echo 1; else echo 0; fi",
        shell_quote(command)
    )
}

/// Unlike `orrery_contracts::agents::shell_quote`, this quotes every word, plain or not.
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

fn lookup() -> ExecOptions {
    ExecOptions {
        timeout_ms: Some(AVAILABILITY_TIMEOUT_MS),
        ..ExecOptions::default()
    }
}

/// Whether `command` meets [`TRUSTED_EXECUTABLE_POLICY`] on the daemon's own machine.
async fn trusted_local(host: &dyn AgentHost, command: &str) -> bool {
    if cfg!(windows) || !node_path::is_absolute(command) {
        return false;
    }
    match host.exec(&trusted_executable_script(command), lookup()).await {
        Ok(answer) => answer.code == Some(0) && string::trim(&answer.stdout) == "1",
        Err(_) => false,
    }
}

/// The executable an MCP server's command names on the agent's host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerCommand {
    pub path: String,
    /// It meets [`TRUSTED_EXECUTABLE_POLICY`].
    pub trusted: bool,
}

/// Why there is no such executable to give the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpServerUnavailable {
    /// Not found, not executable, or not a file.
    Missing,
    /// The host did not answer.
    Unreachable,
}

impl McpServerUnavailable {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Unreachable => "unreachable",
        }
    }
}

/// Where a server's command is looked for: the session's directory and the agent's environment.
#[derive(Clone, Copy, Debug)]
pub struct McpServerContext<'a> {
    pub cwd: &'a str,
    pub agent_env: &'a Env,
}

/// The executable a catalog MCP server's command names on the host the agent runs on, found
/// the way Orrery defines it, so the agent can be handed exactly that and not search again:
///
/// - an absolute command is exactly that file, which must be an executable regular file;
/// - a relative path (`./server`) is resolved against the session's working directory;
/// - a bare name is searched for on the server's literal `env.PATH`, else the agent's, else
///   the host's own (on SSH, the remote login shell's).
///
/// The answer is an absolute path, with whether it is a trusted executable (an absolute
/// command meeting [`TRUSTED_EXECUTABLE_POLICY`]), or `Missing` (not found, not executable, or
/// not a file) or `Unreachable` (the host did not answer). Orrery never installs or fetches one.
/// Finding the file is not proof the server works: the agent starts it, and a server that
/// fails after starting is the agent's to report.
pub async fn resolve_mcp_server_command(
    host: &dyn AgentHost,
    command: &str,
    env: &Env,
    context: McpServerContext<'_>,
) -> std::result::Result<McpServerCommand, McpServerUnavailable> {
    let path = configured_path(env, context.agent_env);
    if let HostSpec::Local(_) = host.spec() {
        let own = std::env::var("PATH").ok();
        let found = find_local_executable(command, context.cwd, path.or(own.as_deref())).await;
        let path = found.ok_or(McpServerUnavailable::Missing)?;
        let trusted = path == command && trusted_local(host, command).await;
        return Ok(McpServerCommand { path, trusted });
    }
    let absolute = command.starts_with('/');
    let script = remote_lookup(command, absolute, context.cwd, path);
    let answer = host
        .exec(&script, lookup())
        .await
        .map_err(|_| McpServerUnavailable::Unreachable)?;
    if answer.code == Some(3) {
        return Err(McpServerUnavailable::Missing);
    }
    // A login profile may print first; the answer is the one marked line at the end.
    let last = answer
        .stdout
        .strip_suffix('\n')
        .map(|text| text.rsplit('\n').next().unwrap_or_default());
    let (trusted, found) = match last.and_then(|line| line.strip_prefix(PATH_MARKER)) {
        Some(answer) => match (answer.strip_prefix("1:"), answer.strip_prefix("0:")) {
            (Some(found), _) => (true, found),
            (None, Some(found)) => (false, found),
            (None, None) => (false, ""),
        },
        None => (false, ""),
    };
    if answer.code != Some(0) || !found.starts_with('/') || string::len(found) > MAX_PATH_LENGTH {
        return Err(McpServerUnavailable::Unreachable);
    }
    Ok(McpServerCommand {
        path: found.to_owned(),
        trusted: trusted && absolute && found == command,
    })
}

/// One quiet command on that host. It prints only the absolute path it found, and only after
/// checking it is an executable regular file, with whether an absolute command is a trusted
/// executable there.
fn remote_lookup(command: &str, absolute: bool, cwd: &str, path: Option<&str>) -> String {
    let command = shell_quote(command);
    let mut lines = vec![
        "{ set +xv && exec 2>/dev/null; } || exit 4".to_owned(),
        format!("cd {} || exit 3", shell_quote(cwd)),
    ];
    if let Some(path) = path {
        lines.push(format!("PATH={}", shell_quote(path)));
        lines.push("export PATH".to_owned());
    }
    lines.push(if absolute {
        format!("p={command}")
    } else {
        format!("p=$(command -v -- {command}) || exit 3")
    });
    lines.push(r#"case $p in /*) ;; */*) p="$PWD/$p" ;; *) exit 3 ;; esac"#.to_owned());
    lines.push(r#"[ -f "$p" ] && [ -x "$p" ] || exit 3"#.to_owned());
    lines.push(if absolute {
        format!("if ( {TRUST_CHECK}\n) >/dev/null 2>&1; then t=1; else t=0; fi")
    } else {
        "t=0".to_owned()
    });
    lines.push(r#"printf '__orrery_path__=%s:%s\n' "$t" "$p""#.to_owned());
    lines.join("\n")
}
