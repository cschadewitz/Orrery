//! What `orrery serve` does in the suites of packages/cli/test/ that drive it through the command line:
//! main, runtime-auth, installed-plugin-serve-guards, native-tool-hook-entrypoints-704,
//! hooks-tool-pre-ssh-1947, serve-peers-wiring, sensitive-release-canaries, hooks-acceptance-trust,
//! hooks-acceptance-e2e, codex-exec-gate-route-1026, local-secret-use-336 and launcher-watch-2424
//! (each `.test.ts`). Each module names its own.

mod canaries;
mod daemon;
mod entry_points;
mod hook_live;
mod hook_trust;
mod peers;
mod process;
mod secret_use;
mod serving;
#[cfg(unix)]
#[path = "../hooks/sink.rs"]
mod sink;
// Its other users look at every process of the machine too.
#[cfg(unix)]
#[allow(dead_code)]
#[path = "../codex/sshd.rs"]
mod sshd;
#[cfg(unix)]
mod support {
    /// For `sshd`.
    pub fn text(path: &std::path::Path) -> String {
        path.to_str().expect("a path in UTF-8").to_owned()
    }
}
