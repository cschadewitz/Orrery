//! What the daemon uses of the isolated Codex executor (#1026).
//!
//! Nothing in the daemon starts that executor yet, so it is not ported: neither the namespaces it runs
//! in nor what checks them. What is here is what other code asks of the system the same way, and what
//! the executor is known not to close, which every refusal of its route names.
//!
//! Piece: GUARDS. `system` is HOOKS'.

pub mod system;

pub use system::{ProcessSeen, codex_exec_process_seen, parse_mount_info, system_bubblewrap, system_unshare};

/// What the closed executor cannot close or cannot show, whatever the host: reasons to refuse, for
/// every session.
pub const CODEX_EXEC_NOT_CLOSED: [&str; 3] = [
    // Not a socket, and a read-only file system does not protect it.
    "a command can write to a named pipe of the user's that a program outside the namespace reads",
    // Whoever runs or reads them later does so outside the namespace.
    "what a command writes into its writable directories stays after it",
    // The kernel says that a filter is in place, not which. Orrery sees one refusal of it.
    "that the filter in place is Orrery's own rests on the system's bubblewrap having been handed it, and is not read back",
];
