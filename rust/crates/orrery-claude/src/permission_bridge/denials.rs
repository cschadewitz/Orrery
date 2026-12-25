//! What Claude (and so the model) is told of a call Orrery denies. Fixed text: nothing a person or
//! the CLI wrote, apart from a person's own note with their decline.

use orrery_contracts::agents::{ToolHookEntry, ToolHookStricter};
use orrery_js::string::{len, slice, trim};

/// The most of a person's decline note the model is told (#1122).
pub const CLAUDE_SDK_DECLINE_NOTE_LIMIT: usize = 2000;
/// The most of Claude's plan a person is shown on the permission card (#1135), the app's
/// `PERMISSION_DETAIL_LIMIT`. A longer plan is refused before anyone is asked: nobody approves a
/// plan they could not read whole, and Claude stays in plan mode to shorten it.
pub const CLAUDE_PLAN_REVIEW_LIMIT: usize = 20_000;

pub const SEARCH: &str = "Orrery does not run recursive searches (Glob, Grep) for a Claude Agent SDK session: what \
                          they visit cannot be checked. Read the files instead.";
/// On Windows only (`windows_paths`, #1803).
pub const PATH_FORM: &str = "Orrery cannot check a path written this way. Use the file's full Windows path, with its \
                             drive letter (C:\\folder\\file.txt).";
pub const PROTECTED: &str = "Orrery keeps this path from agents; the tool call was denied before it ran.";
pub const POLICY: &str = "Orrery's permission policy denies this tool call.";
pub const DECLINED: &str = "The person declined this tool call.";
pub const UNANSWERED: &str = "Nobody answered Orrery's ask about this tool call; it was denied.";
pub const NO_ANSWERER: &str =
    "Orrery's permission policy asks a person about this tool call, and nobody can answer in this run.";
pub const NO_TURN: &str = "Orrery answers tool permission asks only during a live turn; this one was denied.";
pub const CANCELLED: &str = "The turn was cancelled; the tool call was denied.";
pub const CHANGED: &str = "Orrery's permission policy denies this tool call now.";
pub const ASKED_SINCE: &str = "Orrery's permission policy now asks a person about this tool call, and nobody has \
                               answered it; it was denied.";
pub const FAILED: &str = "Orrery could not decide this tool call; it was denied.";
/// An owner's `tool.pre` or `permission.request` hook (#1939) denied it, or failed, which counts as
/// a deny.
pub const HOOK: &str = "An owner's hook denies this tool call.";
/// Claude's question (#1135): nobody in this run answers questions.
pub const NO_QUESTION: &str = "Nobody can answer questions in this run; the question was not asked.";
/// Claude's question is beyond the form Orrery shows.
pub const QUESTION_REFUSED: &str = "Orrery could not show this question to a person; it was not asked.";
/// Claude's question, asked, with no answer (the run went unattended, or the ask was retired).
pub const QUESTION_UNANSWERED: &str = "Nobody answered the question.";
pub const SANDBOX_NETWORK: &str = "Orrery allows sandboxed commands only the hosts on the agent's sandbox allowlist; \
                                   this host is not on it, and nobody is asked.";
/// A judged host grant (#1150) no longer holds: Claude Code is being stopped.
pub const HOST_GRANT_REVOKED: &str = "A host Orrery's judge allowed for this session is no longer allowed by Orrery's \
                                      permission policy; the session is being restarted, and this tool call was \
                                      denied.";
pub const TOOL_ONLY: &str = "This session has no tools of its own: only the tools Orrery serves it run. The tool call \
                             was denied before it ran.";
/// Claude's plan (#1135) is longer than a person is shown whole.
pub const PLAN_TOO_LONG: &str = "The plan is longer than Orrery shows a person whole (20000 characters), so nobody was \
                                 asked to approve it. Keep planning, and ask again with a shorter plan.";

/// What the model is told when the person declines: the fixed text, then their own note, if they
/// wrote one, marked as theirs and cut to `CLAUDE_SDK_DECLINE_NOTE_LIMIT` characters.
pub fn declined_with(note: Option<&str>) -> String {
    let text = trim(note.unwrap_or_default());
    if text.is_empty() {
        return DECLINED.to_owned();
    }
    let limit = isize::try_from(CLAUDE_SDK_DECLINE_NOTE_LIMIT).unwrap_or(isize::MAX);
    let cut = slice(text, 0, Some(limit));
    let more = if len(text) > CLAUDE_SDK_DECLINE_NOTE_LIMIT {
        "\u{2026}"
    } else {
        ""
    };
    format!("{DECLINED} Their note: {cut}{more}")
}

/// What Claude is told when an owner's hook denies a call (#1939): the hooks by id, never their own
/// text.
pub(super) fn hook_denial(hooks: &[ToolHookEntry]) -> String {
    let named: Vec<&str> = hooks
        .iter()
        .filter(|hook| hook.decision == ToolHookStricter::Deny)
        .map(|hook| hook.hook_id.as_str())
        .collect();
    if named.is_empty() {
        HOOK.to_owned()
    } else {
        format!("{HOOK} (hook {})", named.join(", "))
    }
}
