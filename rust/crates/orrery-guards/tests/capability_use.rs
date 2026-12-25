//! From packages/daemon/test/capability-use-authority-337.test.ts ("resolveMcpServerCommand"), and
//! `mcpServerDefinitionDigest` compared with the TypeScript.
#![cfg(unix)]

use std::cell::RefCell;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{OrreryError, Result, json};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSpec, Env, EnvValue, ExecOptions, ExecResult, HostFileSystem, HostSpec,
    LocalHost, SpawnAgentOptions, SshHost,
};
use orrery_guards::capability_use::{
    McpServerCommand, McpServerContext, McpServerUnavailable, is_absolute_command, mcp_server_definition_digest,
    resolve_mcp_server_command,
};
use orrery_testkit::{TempWorkspace, local};

type Exec = Box<dyn Fn(&str) -> Result<ExecResult>>;

/// A host whose commands `exec` answers.
struct Host {
    spec: HostSpec,
    exec: Exec,
}

#[async_trait(?Send)]
impl AgentHost for Host {
    fn id(&self) -> &str {
        self.spec.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.spec
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        unreachable!()
    }
    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        unreachable!()
    }
    async fn exec(&self, command: &str, _: ExecOptions) -> Result<ExecResult> {
        (self.exec)(command)
    }
    fn join_path(&self, _: &[&str]) -> String {
        unreachable!()
    }
}

fn ran(mut command: Command) -> ExecResult {
    let output = command.output().expect("a shell");
    ExecResult {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).expect("text"),
        stderr: String::from_utf8(output.stderr).expect("text"),
    }
}

fn this_machine() -> Host {
    Host {
        spec: LocalHost::new("local".to_owned()).into(),
        exec: Box::new(|script| {
            let mut sh = Command::new("sh");
            sh.args(["-c", script]);
            Ok(ran(sh))
        }),
    }
}

fn text(path: impl AsRef<Path>) -> String {
    path.as_ref().to_str().expect("a UTF-8 path").to_owned()
}

fn mode(path: impl AsRef<Path>, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

fn tool_at(path: PathBuf) -> String {
    std::fs::write(&path, "#!/bin/sh\n").expect("a file");
    mode(&path, 0o755);
    text(path)
}

/// A directory under a world-writable one, as under /tmp, whatever mode the temp directory has.
fn shared() -> (TempWorkspace, PathBuf) {
    let shared = TempWorkspace::new();
    mode(shared.path(), 0o1777);
    let dir = shared.join("dir");
    std::fs::create_dir(&dir).expect("a directory");
    (shared, dir)
}

fn env(pairs: &[(&str, &str)]) -> Env {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), EnvValue::String((*value).to_owned())))
        .collect()
}

type Found = std::result::Result<McpServerCommand, McpServerUnavailable>;

fn found(path: impl AsRef<Path>, trusted: bool) -> Found {
    Ok(McpServerCommand {
        path: text(path),
        trusted,
    })
}

const MISSING: Found = Err(McpServerUnavailable::Missing);
const UNREACHABLE: Found = Err(McpServerUnavailable::Unreachable);

/// Whether this machine keeps `path` so that only an administrator changes what it names: CI
/// images make some of these directories group-writable.
fn trusted_here(path: &str) -> bool {
    let mut at = Path::new(path).to_path_buf();
    if at.canonicalize().expect("a real path") != at {
        return false;
    }
    loop {
        let info = std::fs::symlink_metadata(&at).expect("its metadata");
        if info.mode() & 0o022 != 0 || (info.uid() != 0 && info.uid() != rustix::process::getuid().as_raw()) {
            return false;
        }
        if !at.pop() {
            return true;
        }
    }
}

#[test]
fn resolves_a_command_to_the_executable_file_the_agent_is_handed_or_refuses_it() {
    local(async {
        let dir = TempWorkspace::new();
        let tool = tool_at(dir.join("tool"));
        dir.write("plain", "not executable");
        let cwd = text(dir.path());
        let host = Host {
            exec: Box::new(|_| {
                Ok(ExecResult {
                    code: Some(0),
                    ..ExecResult::default()
                })
            }),
            ..this_machine()
        };
        let none = Env::default();
        let context = McpServerContext {
            cwd: &cwd,
            agent_env: &none,
        };
        let resolve = |command: String, env: Env| {
            let host = &host;
            async move { resolve_mcp_server_command(host, &command, &env, context).await }
        };
        assert_eq!(resolve(tool.clone(), env(&[])).await, found(&tool, false));
        assert_eq!(resolve("./tool".to_owned(), env(&[])).await, found(&tool, false));
        assert_eq!(resolve(text(dir.join("plain")), env(&[])).await, MISSING);
        assert_eq!(resolve(cwd.clone(), env(&[])).await, MISSING);
        assert_eq!(
            resolve("tool".to_owned(), env(&[("PATH", &cwd)])).await,
            found(&tool, false)
        );
        let agent_env = env(&[("PATH", &format!("/nowhere:{cwd}"))]);
        let context = McpServerContext {
            cwd: &cwd,
            agent_env: &agent_env,
        };
        assert_eq!(
            resolve_mcp_server_command(&host, "tool", &none, context).await,
            found(&tool, false)
        );
        assert_eq!(resolve("orrery-no-such-tool".to_owned(), env(&[])).await, MISSING);
    });
}

#[test]
fn trusts_only_an_exact_canonical_administrator_owned_absolute_command_on_the_daemons_machine() {
    local(async {
        let host = this_machine();
        let none = Env::default();
        let context = McpServerContext {
            cwd: "/tmp",
            agent_env: &none,
        };
        assert_eq!(
            resolve_mcp_server_command(&host, "/usr/bin/env", &none, context).await,
            found("/usr/bin/env", trusted_here("/usr/bin/env"))
        );
        // Not its own canonical spelling.
        assert_eq!(
            resolve_mcp_server_command(&host, "/usr/bin/../bin/env", &none, context).await,
            found("/usr/bin/../bin/env", false)
        );
        // Found by search: handed over, never trusted.
        let path = env(&[("PATH", "/usr/bin")]);
        assert_eq!(
            resolve_mcp_server_command(&host, "env", &path, context).await,
            found("/usr/bin/env", false)
        );
        // A file under a world-writable directory.
        let (_shared, dir) = shared();
        let tool = tool_at(dir.join("tool"));
        assert_eq!(
            resolve_mcp_server_command(&host, &tool, &none, context).await,
            found(&tool, false)
        );
    });
}

#[test]
fn refuses_trust_for_a_symbolic_link_a_writable_directory_or_another_owner() {
    // As root only: a directory this test owns, in a chain only root can change.
    if !rustix::process::getuid().is_root() {
        return;
    }
    let base = tempfile::Builder::new()
        .prefix(".orrery-mcp-trust-")
        .tempdir_in(std::env::var("HOME").expect("a home"))
        .expect("a directory");
    mode(base.path(), 0o755);
    if !trusted_here(&text(base.path())) {
        return;
    }
    local(async {
        let host = this_machine();
        let none = Env::default();
        let cwd = text(base.path());
        let trusted = |command: String| {
            let context = McpServerContext {
                cwd: &cwd,
                agent_env: &none,
            };
            let (host, none) = (&host, &none);
            async move {
                resolve_mcp_server_command(host, &command, none, context)
                    .await
                    .is_ok_and(|found| found.trusted)
            }
        };
        let at = |relative: &str| base.path().join(relative);
        let tool = tool_at(at("tool"));
        assert!(trusted(tool.clone()).await);
        symlink(&tool, at("link")).expect("a link");
        assert!(!trusted(text(at("link"))).await);
        std::fs::create_dir(at("real")).expect("a directory");
        mode(at("real"), 0o755);
        let real = tool_at(at("real/tool"));
        symlink(at("real"), at("alias")).expect("a link");
        assert!(trusted(real.clone()).await);
        // A symbolic link in a directory above the file.
        assert!(!trusted(text(at("alias/tool"))).await);
        mode(at("real"), 0o775);
        assert!(!trusted(real).await);
        mode(at("real"), 0o755);
        mode(&tool, 0o757);
        assert!(!trusted(tool.clone()).await);
        mode(&tool, 0o755);
        chown(&tool, Some(65534), Some(65534)).expect("chown");
        assert!(!trusted(tool).await);
    });
}

#[derive(Default)]
struct Seen {
    scripts: Vec<String>,
    trace: String,
}

/// An SSH host whose login profile prints before the command runs, traced (`-x`).
fn remote(shell: &'static str, seen: Rc<RefCell<Seen>>) -> Host {
    Host {
        spec: SshHost::new("box".to_owned(), "box.example".to_owned()).into(),
        exec: Box::new(move |script| {
            let mut command = Command::new(shell);
            command
                .args(["-x", "-c", &format!("echo welcome; {script}")])
                .env_clear()
                .env("PATH", "/usr/bin:/bin");
            let result = ran(command);
            let mut seen = seen.borrow_mut();
            seen.scripts.push(script.to_owned());
            seen.trace.push_str(&result.stderr);
            Ok(result)
        }),
    }
}

async fn resolves_on_an_ssh_host(shell: &'static str) {
    let (_shared, dir) = shared();
    let tool = tool_at(dir.join("tool"));
    let cwd = text(&dir);
    let seen = Rc::new(RefCell::new(Seen::default()));
    let host = remote(shell, seen.clone());
    let none = Env::default();
    let context = McpServerContext {
        cwd: &cwd,
        agent_env: &none,
    };
    let resolve = |command: &str, env: Env| {
        let (host, command) = (&host, command.to_owned());
        async move { resolve_mcp_server_command(host, &command, &env, context).await }
    };
    assert_eq!(resolve(&tool, env(&[])).await, found(&tool, false));
    assert_eq!(resolve("./tool", env(&[])).await, found(format!("{cwd}/./tool"), false));
    assert_eq!(resolve("tool", env(&[("PATH", &cwd)])).await, found(&tool, false));
    assert_eq!(resolve("tool", env(&[])).await, MISSING);
    // A shell builtin is not an executable file.
    assert_eq!(resolve("cd", env(&[])).await, MISSING);
    assert_eq!(resolve("x'; touch pwned; '", env(&[])).await, MISSING);
    assert!(!dir.join("pwned").exists());
    let nowhere = McpServerContext {
        cwd: "/no/such/dir",
        agent_env: &none,
    };
    assert_eq!(resolve_mcp_server_command(&host, "tool", &none, nowhere).await, MISSING);
    // An administrator-owned absolute command is a trusted executable; a spelling that is
    // not its own canonical path, or a symbolic link, is not (#337).
    assert_eq!(
        resolve("/usr/bin/env", env(&[])).await,
        found("/usr/bin/env", trusted_here("/usr/bin/env"))
    );
    assert_eq!(
        resolve("/usr/bin/../bin/env", env(&[])).await,
        found("/usr/bin/../bin/env", false)
    );
    // A configured search path cannot change the verdict: its own `ls` and `id` claim every
    // file is root's and unwritable, and are never asked.
    let fake = dir.join("fake-bin");
    std::fs::create_dir(&fake).expect("a directory");
    for (name, body) in [("ls", "echo '-rwxr-xr-x 1 0 0 0 Jan 1 00:00 x'"), ("id", "echo 0")] {
        std::fs::write(fake.join(name), format!("#!/bin/sh\n{body}\n")).expect("a file");
        mode(fake.join(name), 0o755);
    }
    let path = format!("{}:/usr/bin:/bin", text(&fake));
    assert_eq!(resolve(&tool, env(&[("PATH", &path)])).await, found(&tool, false));
    symlink(&tool, dir.join("link")).expect("a link");
    assert_eq!(
        resolve(&text(dir.join("link")), env(&[])).await,
        found(dir.join("link"), false)
    );
    let seen = seen.borrow();
    assert!(
        seen.scripts
            .iter()
            .all(|script| script.starts_with("{ set +xv && exec 2>/dev/null; } || exit 4\n"))
    );
    // Tracing went off before anything ran, so the shell traced nothing of the lookup.
    assert!(!seen.trace.contains("command -v"), "{}", seen.trace);
}

#[test]
fn resolves_on_an_ssh_host_with_one_quiet_command_on_that_host_only_sh() {
    local(resolves_on_an_ssh_host("sh"));
}

#[test]
fn resolves_on_an_ssh_host_with_one_quiet_command_on_that_host_only_bash() {
    local(resolves_on_an_ssh_host("bash"));
}

#[test]
fn takes_only_a_marked_absolute_path_on_the_last_line_as_an_answer() {
    local(async {
        let none = Env::default();
        let answer = |stdout: &str, code: i32| {
            let result = ExecResult {
                code: Some(code),
                stdout: stdout.to_owned(),
                stderr: String::new(),
            };
            let host = Host {
                spec: SshHost::new("box".to_owned(), "box.example".to_owned()).into(),
                exec: Box::new(move |_| Ok(result.clone())),
            };
            let none = &none;
            async move {
                let context = McpServerContext {
                    cwd: "/",
                    agent_env: none,
                };
                resolve_mcp_server_command(&host, "tool", none, context).await
            }
        };
        let tool = || found("/usr/bin/tool", false);
        assert_eq!(answer("noise\n__orrery_path__=0:/usr/bin/tool\n", 0).await, tool());
        // A name found by search is never trusted, whatever the host says.
        assert_eq!(answer("__orrery_path__=1:/usr/bin/tool\n", 0).await, tool());
        assert_eq!(answer("__orrery_path__=/usr/bin/tool\n", 0).await, UNREACHABLE);
        assert_eq!(answer("/usr/bin/tool\n", 0).await, UNREACHABLE);
        assert_eq!(answer("__orrery_path__=0:tool\n", 0).await, UNREACHABLE);
        assert_eq!(answer("__orrery_path__=0:/usr/bin/tool", 0).await, UNREACHABLE);
        assert_eq!(answer("__orrery_path__=0:/usr/bin/tool\n", 255).await, UNREACHABLE);
        let host = Host {
            spec: SshHost::new("box".to_owned(), "box.example".to_owned()).into(),
            exec: Box::new(|_| Err(OrreryError::plain("ssh"))),
        };
        let context = McpServerContext {
            cwd: "/",
            agent_env: &none,
        };
        assert_eq!(
            resolve_mcp_server_command(&host, "tool", &none, context).await,
            UNREACHABLE
        );
    });
}

#[test]
fn digests_what_a_server_is_as_the_typescript_does() {
    orrery_vectors::load("guards/capability-use.digest").check(|case| {
        let input: serde_json::Value = case.input();
        let args: Vec<String> = serde_json::from_value(input["args"].clone()).expect("arguments");
        let env: Env = serde_json::from_value(input["env"].clone()).expect("an environment");
        let command = input["command"].as_str().expect("a command");
        orrery_vectors::Answer::json(&json!(mcp_server_definition_digest(command, &args, &env)))
    });
}

#[test]
fn knows_an_absolute_command_by_the_hosts_own_paths() {
    let here = LocalHost::new("local".to_owned()).into();
    let there = SshHost::new("box".to_owned(), "box.example".to_owned()).into();
    for host in [&here, &there] {
        assert!(is_absolute_command("/bin/x", host));
        assert!(!is_absolute_command("x", host));
        assert!(!is_absolute_command("./x", host));
    }
}
