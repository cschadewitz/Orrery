//! The Codex app-server session driver (#1157): one `codex app-server` process and one Codex
//! thread, presented as an Orrery `AgentSession`, so nothing above the agents' layer changes.
//!
//! - **Open:** the user's Codex CLI started as `codex app-server` on Orrery's own host
//!   (`codex_app_server_launch`, secrets delivered as for any agent) or an SSH host
//!   (`codex_ssh_launch`), the pinned handshake, the login check (`account/read`), then
//!   `thread/start` with the given approval policy and sandbox and the reviewer `user`, which are
//!   also the process's session flags. The session is refused, and the process stopped, when the
//!   thread comes back with another reviewer, approval policy, sandbox or working directory, when its
//!   sandbox could write a path Orrery protects, or when Codex's effective config (read before and
//!   after the thread starts) is not Orrery's (`codex_app_server_config`, #1160): Orrery never lets
//!   `auto_review` or `guardian_subagent` decide an ask.
//! - **Turns:** `turn/start` per prompt; the turn ends on Codex's `turn/completed` for that turn
//!   (`completed` → `end_turn`, `interrupted` → `cancelled`, `failed` → an error with Codex's
//!   message). Cancel, abort and timeout send `turn/interrupt`; a turn Codex does not end within the
//!   cancel grace kills the process, as on the ACP route, and the caller settles then even while
//!   `turn/start` is unanswered.
//! - **Cancel outcome (#1299):** `interrupted` says the turn stopped, not that a command it started
//!   did. A cancelled turn waits up to the cancel grace for Codex to report each command in flight
//!   ended (a command it reports starting meanwhile included), and its result's `cancel` says
//!   `confirmed`, `unconfirmed` or `not-carried-out`. While a command from a cancelled turn lacks a
//!   report that it ended, and for good once one was reported completed, the session takes no further
//!   prompt (so no restart resumes the thread); closing it is not taken as stopping it.
//! - **Failures:** a `turn/start` whose outcome is unknown (no answer in time, the connection lost, an
//!   answer without a turn id) ends the session, since Codex may be running the turn; a refusal Codex
//!   answers with an error does not. Every notification Orrery reads is checked against the pinned
//!   protocol before use: anything malformed closes the connection as `AGENT_PROTOCOL`, fails the turn
//!   and stops the process.
//! - **Events:** Codex's items and deltas become ACP session updates (`items`), so the event log, the
//!   app and the ACP facade read them unchanged.
//! - **Asks:** every approval ask is decided by Orrery's policy (`asks`, #1159), and Codex's questions
//!   and an MCP server's own form go to a person (`forms`, #1170).
//!
//! From packages/agents/src/codex-app-server-session.ts.

mod account;
mod asks;
mod command;
mod config_options;
mod connect;
mod forms;
mod handshake;
pub mod history;
pub mod items;
mod live_controls;
mod notifications;
mod open;
pub mod options;
pub mod outcomes;
mod restart;
mod rewind;
mod session;
mod state;
mod steer;
mod thread;
mod tools;
mod turn;

pub use open::open_codex_app_server_session;
pub use session::CodexAppServerSession;
pub use state::CODEX_SUBAGENT_LIMIT;

#[cfg(test)]
mod pure_tests;
#[cfg(test)]
mod tests;
