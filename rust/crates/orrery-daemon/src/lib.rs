//! The `orrery-daemon` program: bootstrap, composition and `serve`.
//!
//! Piece: LEAD. See rust/PORTING.md.

pub mod args;
pub mod first_run_recovery;
pub mod launch;
pub mod launcher_watch;
pub mod program;
pub mod proxy_socket;
pub mod recovery_log;
pub mod serve;
pub mod typed_workspace;
