//! What `serve` still goes without. Each of these is another piece's to write: the call is replaced by
//! the real one when that piece's branch is merged, and this module goes when it is empty.

/// One line for each thing left out, which `serve` says at start and the test below fails on.
pub const LEFT_OUT: &[&str] = &[
    "ADMISSION: corrections of pending input, plan control and dry runs",
    "CONFIG: the editing of prompt templates",
    "HOOKS: plugins, and the methods of hooks",
    "PEERS: peer collaboration",
    "DASHBOARD: phones, and the use of the daemon's machine",
    "GUARDS: judge.status",
    "CLAUDE: a plain-language judge on one of the person's own agents (ask-agent)",
];

#[cfg(test)]
mod tests {
    #[test]
    fn nothing_is_left_out() {
        assert_eq!(super::LEFT_OUT, [""; 0]);
    }
}
