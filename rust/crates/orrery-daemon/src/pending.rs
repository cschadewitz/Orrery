//! What `serve` still goes without. Each of these is another piece's to write: the call is replaced by
//! the real one when that piece's branch is merged, and this module goes when it is empty.

/// One line for each thing left out, which `serve` says at start and the test below fails on.
pub const LEFT_OUT: &[&str] = &[
    "ENGINE: agent sessions, dry runs, forks and subagents",
    "CORE: the planning steps, plan reads and plan control",
    "ADMISSION: control, admissions and request submission",
    "CONFIG: the configuration and agent methods",
    "HOSTS: sessions on remote daemons",
    "HOOKS: plugins and hooks",
    "CLAUDE, CODEX, GUARDS, ACP: the session routes of Claude, Codex and the pre-tool hook",
    "COORDINATOR: project memory, the coordinator, evaluation",
    "PEERS: peer collaboration",
    "TRIGGERS: feedback triggers",
    "GUARDS: the agent namespace preflight",
    "DASHBOARD: --dashboard",
];

#[cfg(test)]
mod tests {
    #[test]
    fn nothing_is_left_out() {
        assert_eq!(super::LEFT_OUT, [""; 0]);
    }
}
