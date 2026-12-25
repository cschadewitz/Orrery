//! What a session cannot be opened with, refused before anything starts.

use std::collections::HashSet;

use orrery_base::{ErrorCode, OrreryError, Result, json, node_path};
use orrery_contracts::agents::{ForkSession, OpenSessionSubagent};
use orrery_js::{regexp, string};
use orrery_sys::{fs, os};
use serde_json::{Map, Value};

use super::ClaudeSdkSessionOptions;
use super::open::Start;
use crate::mcp_servers::check_claude_sdk_mcp_servers;
use crate::orrery_tools::claude_sdk_orrery_read_refusal;
use crate::tool_only::{ClaudeSdkToolOnlyAsked, claude_sdk_tool_only_problem};

/// A Claude Code session id: what Orrery gives Claude Code and the only thing it resumes.
pub(super) fn is_session_id(id: &str) -> bool {
    regexp!("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$", "i").test(id)
}

/// A transcript chain entry's id, as Claude Code reports it on a message (a UUID in practice).
pub(super) fn is_chain_entry(id: &str) -> bool {
    regexp!("^[0-9A-Za-z][0-9A-Za-z_-]{0,127}$").test(id)
}

/// The refusal of an SSH host when Orrery itself runs on Windows: Claude on this computer runs there (#1803),
/// but driving one on another machine over Windows' own ssh is not tested, so nothing is launched.
pub fn claude_sdk_ssh_from_windows_unsupported(agent_id: &str, host_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::NotSupported,
        format!(
            "agent {agent_id} has driver: claude-agent-sdk and runs on ssh host {host_id}, which Orrery does not \
             support yet from a Windows computer. Run the agent on this computer, or leave driver out to run Claude \
             over ACP."
        ),
    )
    .with_details(json!({ "agentId": agent_id, "host": host_id, "platform": os::PLATFORM }))
}

/// Whether `child` is `parent` or inside it, compared by whole path components.
fn dir_within(child: &str, parent: &str) -> bool {
    let relative = node_path::relative(parent, child);
    if node_path::is_absolute(&relative) {
        return false;
    }
    relative.split(['\\', '/']).next() != Some("..")
}

/// Whether one directory is the other or holds it.
pub fn claude_sdk_dirs_overlap(a: &str, b: &str) -> bool {
    dir_within(a, b) || dir_within(b, a)
}

/// The directories as the file system names them, so two spellings of one directory compare equal; `None` when
/// one of them cannot be verified.
fn canonical_dirs<'a>(dirs: impl IntoIterator<Item = &'a String>) -> Option<Vec<String>> {
    dirs.into_iter()
        .map(|dir| fs::sync::realpath_native(node_path::resolve(&[dir])).ok())
        .collect()
}

/// Refuses a fork Orrery cannot open as asked (#1140): a source that is not a Claude Code session id, a fork
/// point that is not a chain entry id, a remote launch, or a workspace that overlaps the source's (two
/// sessions must never write the same files).
pub(super) fn check_fork(o: &ClaudeSdkSessionOptions, fork: &ForkSession) -> Result<()> {
    let agent_id = &o.agent.id;
    let refuse = |why: &str, refusal: &str| {
        Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            format!("agent {agent_id}: cannot fork a Claude session: {why}"),
        )
        .with_details(json!({ "agentId": agent_id, "forkRefusal": refusal })))
    };
    if o.resume_session_id
        .as_ref()
        .is_some_and(|id| !string::trim(id).is_empty())
    {
        return refuse("a session is either resumed or forked, not both", "resume-and-fork");
    }
    if !is_session_id(&fork.session_id) {
        return refuse("the source is not a Claude Code session id", "source-id");
    }
    if fork.at.as_ref().is_some_and(|at| !is_chain_entry(at)) {
        return refuse("the fork point is not a transcript entry id", "fork-point");
    }
    if let Some(remote) = &o.remote {
        let host = &remote.host_id;
        return Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!("agent {agent_id}: forking a Claude session on another machine (host {host}) is not supported yet"),
        )
        .with_details(json!({ "agentId": agent_id, "host": host })));
    }
    // Every write root on both sides must be verified on disk: a path Orrery cannot resolve is not known to
    // be apart from the other side's, so the fork is refused rather than trusted.
    let source = canonical_dirs(std::iter::once(&fork.source_cwd).chain(&fork.source_additional_directories));
    let own = canonical_dirs(std::iter::once(&o.cwd).chain(&o.additional_directories));
    let (Some(source), Some(own)) = (source, own) else {
        return refuse(
            "a workspace directory of the fork or of its source cannot be verified",
            "unverified-workspace",
        );
    };
    let shared = |mine: &String| source.iter().any(|theirs| claude_sdk_dirs_overlap(mine, theirs));
    if own.iter().any(shared) {
        return refuse(
            "a fork works in its own workspace, never in or around one its source could write to",
            "shared-workspace",
        );
    }
    Ok(())
}

/// Refuses role subagents Orrery cannot define as asked (#1141).
fn check_subagents(agent_id: &str, subagents: &[OpenSessionSubagent]) -> Result<()> {
    let mut seen = HashSet::new();
    for s in subagents {
        let problem = if !regexp!("^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$").test(&s.role) {
            "a role name is letters, digits, '-' and '_'"
        } else if !seen.insert(&s.role) {
            "it is defined twice"
        } else if string::trim(&s.description).is_empty() {
            "it needs a description"
        } else if string::trim(&s.prompt).is_empty() {
            "it needs a prompt"
        } else {
            continue;
        };
        return Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            format!(
                "agent {agent_id}: cannot define role '{}' as a Claude subagent: {problem}",
                s.role
            ),
        )
        .with_details(json!({ "agentId": agent_id, "role": s.role })));
    }
    Ok(())
}

/// Everything one Claude Code process cannot be started with.
pub(super) fn check_start(o: &ClaudeSdkSessionOptions, start: &Start) -> Result<()> {
    let agent_id = &o.agent.id;
    let unsupported = |what: String, host: Option<&str>| {
        let mut details = Map::from_iter([("agentId".to_owned(), Value::from(agent_id.as_str()))]);
        details.extend(host.map(|host| ("host".to_owned(), host.into())));
        Err(OrreryError::new(ErrorCode::NotSupported, format!("agent {agent_id}{what}")).with_details(details))
    };
    if let Some(remote) = &o.remote {
        let host = &remote.host_id;
        if cfg!(windows) {
            return Err(claude_sdk_ssh_from_windows_unsupported(agent_id, host));
        }
        if o.runtime_attestation.required {
            let what = format!(
                " has nativeToolHook: experimental, but its Claude Code runs on host {host}, where Orrery cannot \
                 attest it."
            );
            return unsupported(what, Some(host));
        }
        // Orrery reads the files Claude edits to know a restore is safe (#1139): only on its own machine.
        if o.file_checkpoints {
            let what = format!(
                " has claudeCode.fileCheckpoints: on, but its Claude Code runs on host {host}, where Orrery cannot \
                 read the files it edits; leave fileCheckpoints off there."
            );
            return unsupported(what, Some(host));
        }
    }
    check_claude_sdk_mcp_servers(agent_id, o.mcp_servers.iter().map(|server| server.name.as_str()))?;
    // A session with no tools of its own (#1904): anything that would give Claude one is refused here.
    if let Some(tool_only) = &o.tool_only {
        let asked = ClaudeSdkToolOnlyAsked {
            orrery_read: o.orrery_read,
            mcp_servers: o.mcp_servers.len(),
            subagents: o.subagents.len(),
            output_schema: o.output_schema.is_some(),
            file_checkpoints: o.file_checkpoints,
            fork: matches!(start, Start::Fork(_)),
            remote: o.remote.is_some(),
        };
        if let Some(problem) = claude_sdk_tool_only_problem(agent_id, tool_only, asked) {
            return Err(problem);
        }
    }
    if o.one_question.is_some() && (o.tool_only.is_none() || matches!(start, Start::Resume(_))) {
        let what = ": a session for one question starts fresh and with no tools of its own";
        return unsupported(what.to_owned(), None);
    }
    if o.orrery_read {
        // Orrery's read (#1142) decides by the session agent's rules alone when it runs, so it cannot yet hold
        // a role subagent's read to its role's: the two are not offered together (#1141).
        if !o.subagents.is_empty() {
            let what = " has claudeCode.read: orrery, which cannot hold a role subagent's read to its role's rules \
                        yet; a step with roles as subagents cannot use it";
            return unsupported(what.to_owned(), None);
        }
        let refused = claude_sdk_orrery_read_refusal(
            agent_id,
            o.remote.as_ref().map(|remote| remote.host_id.as_str()),
            o.host.as_deref(),
            o.record_fs_operation.is_some(),
        );
        if let Some(refused) = refused {
            return Err(refused);
        }
    }
    check_subagents(agent_id, &o.subagents)?;
    if o.signal.aborted() {
        return Err(OrreryError::new(
            ErrorCode::Cancelled,
            format!("opening agent {agent_id} was cancelled before it started"),
        ));
    }
    Ok(())
}
