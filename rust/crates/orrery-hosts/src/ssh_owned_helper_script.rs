//! The `python3` program Orrery runs on an SSH host for its own `fs/*` I/O (#1032). What it does and
//! why is in its own comments, in `ssh_owned_helper_script.py`.

/// Reads the script's length, then the script, from stdin, and runs it: the program never appears in
/// an argument list, and nothing is written to the host's disk.
pub const OWNED_FS_HELPER_BOOTSTRAP: &str =
    r#"import sys;n=int(sys.stdin.buffer.readline());exec(compile(sys.stdin.buffer.read(n),"orrery-owned-fs","exec"))"#;

pub const OWNED_FS_HELPER_SCRIPT: &str = include_str!("ssh_owned_helper_script.py");
