//! How a catalog MCP server's command is trusted on the daemon's own machine (#337), through the host the
//! daemon uses: its shell gives the verdict.
//!
//! Ported from packages/daemon/test/capability-use-authority-337.test.ts. How a command is found, and how
//! one is trusted on an SSH host, is tested with hosts played there in orrery-guards
//! (`tests/capability_use.rs`).

use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
use std::path::{Path, PathBuf};

use orrery_contracts::agents::{Env, EnvValue};
use orrery_guards::capability_use::{McpServerCommand, McpServerContext, resolve_mcp_server_command};
use orrery_testkit::{TempWorkspace, local};

use crate::local_host::local_host;

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn tool_at(path: PathBuf) -> PathBuf {
    std::fs::write(&path, "#!/bin/sh\n").unwrap();
    mode(&path, 0o755);
    path
}

/// The account this test runs as: the owner of what it makes.
fn own_uid() -> u32 {
    TempWorkspace::new().path().metadata().unwrap().uid()
}

/// Whether `path` meets the trusted-executable policy on this machine, checked independently.
fn trusted_here(path: &Path) -> bool {
    let own = own_uid();
    path.ancestors().all(|at| {
        let info = at.symlink_metadata().unwrap();
        !info.is_symlink() && (info.uid() == 0 || info.uid() == own) && info.mode() & 0o022 == 0
    })
}

/// The executable `command` names on this machine, with `path` as the server's `PATH`.
async fn resolved(command: &str, path: Option<&str>) -> McpServerCommand {
    let env: Env = path
        .map(|path| ("PATH".to_owned(), EnvValue::String(path.to_owned())))
        .into_iter()
        .collect();
    let context = McpServerContext {
        cwd: "/",
        agent_env: &Env::default(),
    };
    resolve_mcp_server_command(&local_host(), command, &env, context)
        .await
        .unwrap()
}

/// Whether the file at `path`, which is found as it is, is trusted.
async fn trusted(path: &Path) -> bool {
    let path = path.to_str().unwrap();
    let found = resolved(path, None).await;
    assert_eq!(found.path, path);
    found.trusted
}

#[test]
fn trusts_only_an_exact_canonical_administrator_owned_absolute_command() {
    local(async {
        let env = "/usr/bin/env";
        let found = |path: &str, trusted| McpServerCommand {
            path: path.to_owned(),
            trusted,
        };
        assert_eq!(resolved(env, None).await, found(env, trusted_here(Path::new(env))));
        // Not its own canonical spelling.
        let spelled = "/usr/bin/../bin/env";
        assert_eq!(resolved(spelled, None).await, found(spelled, false));
        // Found by search: handed over, never trusted.
        assert_eq!(resolved("env", Some("/usr/bin")).await, found(env, false));
        // A file under a world-writable directory.
        let shared = TempWorkspace::new();
        mode(shared.path(), 0o1777);
        let dir = shared.join("dir");
        std::fs::create_dir(&dir).unwrap();
        assert!(!trusted(&tool_at(dir.join("tool"))).await);
    });
}

/// A directory in this account's home, removed again.
struct InHome(PathBuf);

impl InHome {
    fn new() -> Self {
        let home = std::env::var("HOME").expect("a home");
        let home = Path::new(&home).canonicalize().unwrap();
        let dir = home.join(format!(".orrery-mcp-trust-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        mode(&dir, 0o755);
        InHome(dir)
    }
}

impl Drop for InHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The TypeScript runs this as root only, in a chain of directories only root can change. Another
/// account's home may be open to others, or have an access list, so there the first look says whether a
/// tool of its own is trusted at all; what is refused is refused to every account.
#[test]
fn refuses_trust_for_a_symbolic_link_a_writable_directory_or_another_owner() {
    local(async {
        let root = own_uid() == 0;
        let base = InHome::new();
        let at = |relative: &str| base.0.join(relative);
        let tool = tool_at(at("tool"));
        let own = trusted(&tool).await;
        let may_be = trusted_here(&base.0);
        assert!(if root { own == may_be } else { may_be || !own });
        symlink(&tool, at("link")).unwrap();
        assert!(!trusted(&at("link")).await);
        std::fs::create_dir(at("real")).unwrap();
        mode(&at("real"), 0o755);
        let real = tool_at(at("real/tool"));
        symlink(at("real"), at("alias")).unwrap();
        assert_eq!(trusted(&real).await, own);
        // A symbolic link in a directory above the file.
        assert!(!trusted(&at("alias/tool")).await);
        mode(&at("real"), 0o775);
        assert!(!trusted(&real).await);
        mode(&at("real"), 0o755);
        mode(&tool, 0o757);
        assert!(!trusted(&tool).await);
        mode(&tool, 0o755);
        assert_eq!(trusted(&tool).await, own);
        // Only root can give a file away.
        assert_eq!(chown(&tool, Some(65534), Some(65534)).is_ok(), root);
        assert_eq!(trusted(&tool).await, own && !root);
    });
}
