//! What `serve` still goes without. Each of these is another piece's to write: the call is replaced by
//! the real one when that piece's branch is merged, and this module goes when it is empty.

/// One line for each thing left out, which `serve` says at start and the test below fails on.
pub const LEFT_OUT: &[&str] = &[
    "ENGINE: agent sessions, dry runs, forks and subagents",
    "CORE: the planning steps, plan reads and plan control",
    "ADMISSION: request submission and continuations",
    "CONFIG: the config repository",
    "HOOKS: plugins and hooks",
    "ENGINE: a step's memory brief, its memory tools and what a consolidation may spend",
    "PEERS: peer collaboration",
    "TRIGGERS: feedback triggers",
    "CLAUDE: a plain-language judge on one of the person's own agents (ask-agent)",
];

#[cfg(test)]
mod tests {
    #[test]
    fn nothing_is_left_out() {
        assert_eq!(super::LEFT_OUT, [""; 0]);
    }
}
