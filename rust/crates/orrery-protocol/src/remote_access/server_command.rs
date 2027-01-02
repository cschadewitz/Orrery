//! Orrery's own CLI on the server, across the rename.

use orrery_base::{Json, Result};
use orrery_js::{json::parse, regexp};

use crate::generated::remote_access::{DEFAULT_SERVER_COMMAND, RENAMED_SERVER_COMMAND};

/// What a command run on the server returned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteResult {
    pub code: i32,
    pub stdout: String,
    /// The command's own error lines, without ssh's: to classify, never to show or log.
    pub server_lines: Vec<String>,
    /// The CLI that actually ran, when [`with_legacy_server_command`] ran another than the one asked
    /// for: what a credential it issued must be revoked through.
    pub ran_as: Option<String>,
}

/// `auth list --json`'s answer as unchecked JSON, also when the server's shell printed lines before it.
/// `None` when no list can be read from it. An empty list counts only when it is the whole output: among
/// other text, `[]` may be anything.
pub fn listed_json(stdout: &str) -> Option<Json> {
    let list = |text: &str| parse(text).ok().filter(Json::is_array);
    let begins_line = |at: usize| {
        let before = stdout[..at].chars().next_back();
        before.is_none_or(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
    };
    list(stdout).or_else(|| {
        stdout
            .match_indices('[')
            .filter(|(at, _)| begins_line(*at))
            .take(64)
            .filter_map(|(at, _)| list(&stdout[at..]))
            .find(|list| list.as_array().is_some_and(|list| !list.is_empty()))
    })
}

/// The shell found no such command: 127 (sh), 9009 or "is not recognized as" (cmd).
pub fn command_not_found(result: &RemoteResult) -> bool {
    result.code == 127
        || result.code == 9009
        || regexp!("is not recognized as", "i").test(&result.server_lines.join("\n"))
}

/// Run a server CLI command with `run`, but a command for the default CLI that the server does not
/// have is run once more under the name from before the rename: a server set up before it has only
/// that one. Nothing ran the first time, so nothing runs twice.
pub async fn with_legacy_server_command(
    command: &[String],
    run: impl AsyncFn(Vec<String>) -> Result<RemoteResult>,
) -> Result<RemoteResult> {
    run_as_either(DEFAULT_SERVER_COMMAND, RENAMED_SERVER_COMMAND, command, run).await
}

pub(super) async fn run_as_either(
    current: &str,
    legacy: &str,
    command: &[String],
    run: impl AsyncFn(Vec<String>) -> Result<RemoteResult>,
) -> Result<RemoteResult> {
    let result = run(command.to_vec()).await?;
    let Some((name, rest)) = command.split_first() else {
        return Ok(result);
    };
    if name != current || !command_not_found(&result) {
        return Ok(result);
    }
    let mut again = vec![legacy.to_owned()];
    again.extend(rest.iter().cloned());
    Ok(RemoteResult {
        ran_as: Some(legacy.to_owned()),
        ..run(again).await?
    })
}
