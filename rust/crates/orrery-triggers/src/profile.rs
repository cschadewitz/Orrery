//! The feedback execution profile (#449; experimental flag `feedback-triggers`, #1852): select an
//! existing profile and verify it, do not build one. Design: docs/feedback-triggers.md, "Profile
//! digest".
//!
//! V1 accepts exactly one profile class, and refuses anything else with every problem named:
//!
//! - a Linux daemon, `workspace.provider: git-worktree` with `isolateRoots: true`, on Orrery's
//!   own host;
//! - the agent on `driver: codex-app-server` (its `workspace-write` sandbox, no additional
//!   directories), on Orrery's own host, with no MCP servers or catalog capabilities, no secret
//!   references in its environment, no exec gate route and no native tool hook;
//! - an effective permission policy (configured rules, every sidecar, the built-in defaults) that
//!   allows no command at all: no allow rule for `execute` or any kind that runs a command or
//!   reaches the network, no command-word allow, no judged rules, no fallthrough `allow`.
//!
//! The binding's own `prepare` and `verify` vectors are not allowed through that policy. Nothing
//! is written into the agent's shared policy: a rule matching a rendered command line would prove
//! neither the argv, nor the run, nor that a trigger meant it, and it would outlive a failed
//! enrollment or an unenrollment. Instead the trusted step that runs a vector hands the command
//! step a grant scoped to that one execution (`FeedbackTrustedCommand`), which the session checks
//! against the run and the exact argv and which re-checks the binding and its revision just
//! before the command runs. Ordinary agent runs are unchanged: a command step without a grant is
//! decided by the policy alone.
//!
//! The digest identifies the profile: the workflow's id and revision, the agent's process and
//! settings, its effective permission rules, the workspace settings and the vectors. Literal
//! environment values are not in it (only their names), so it is never a digest of a secret. It
//! is recomputed at sealing and before admission; a different digest suspends the binding with
//! `profile-changed`. It detects change. It enforces nothing at run time and certifies nothing.
//!
//! What this profile is not: a certified execution guard. The Codex app-server driver claims no
//! support tier (docs/agent-support.md). The publisher's gates are the hard boundary.

use orrery_base::{Result, json};
use orrery_core::canonical_json::canonical_json;
use orrery_core::util::hash::sha256;
use orrery_js::string;
use orrery_model::permission::PermissionPolicy;
use orrery_model::permission_types::{PermissionDecision, ToolKind};
use orrery_model::{
    AgentDriver, AgentSpec, AgentSpecCodexExecGate, AgentSpecNativeToolHook, AgentType, EnvValue, FeedbackArgv,
    LOCAL_HOST_ID, WorkspaceProviderConfig,
};

/// A configured workflow's id and revision (`workflow_revision`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackProfileWorkflow {
    pub id: String,
    pub revision: String,
}

pub struct FeedbackProfileInput<'a> {
    /// `process.platform`.
    pub platform: &'a str,
    pub workspace: &'a WorkspaceProviderConfig,
    pub agent_id: &'a str,
    /// The configured agent named `agent_id`, if there is one.
    pub agent: Option<&'a AgentSpec>,
    /// The workflow, if it is configured.
    pub workflow: Option<&'a FeedbackProfileWorkflow>,
    /// The agent's effective permission policy, with every sidecar and the built-in defaults.
    pub policy: &'a PermissionPolicy,
    pub prepare: Option<&'a FeedbackArgv>,
    pub verify: &'a [FeedbackArgv],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedbackProfileResult {
    Accepted {
        profile_digest: String,
    },
    /// `profile-unsupported`, with every problem named.
    Unsupported {
        problems: Vec<String>,
    },
}

/// Kinds an allow may name in the accepted profile: none of them runs a command or reaches the
/// network.
fn is_safe_to_allow(kind: ToolKind) -> bool {
    use ToolKind::{Delete, Edit, Move, Read, Search, Think};
    matches!(kind, Read | Search | Edit | Delete | Move | Think)
}

/// Check `input` against the accepted profile class, and digest it when it is one.
pub fn check_feedback_profile(input: &FeedbackProfileInput) -> Result<FeedbackProfileResult> {
    let mut problems = Vec::new();
    if input.platform != "linux" {
        problems.push(format!("the daemon runs on {}, not Linux", input.platform));
    }
    let workspace = input.workspace;
    match workspace {
        WorkspaceProviderConfig::GitWorktree(worktree) if worktree.isolate_roots == Some(true) => {}
        WorkspaceProviderConfig::GitWorktree(_) => problems.push("workspace.isolateRoots is not true".to_owned()),
        WorkspaceProviderConfig::Local(_) | WorkspaceProviderConfig::Kepler(_) => {
            let provider = workspace.provider();
            problems.push(format!("workspace.provider is {provider}, not git-worktree"));
        }
    }
    let host_id = workspace.host_id();
    if host_id != LOCAL_HOST_ID {
        problems.push(format!("the workspace is on host {host_id}, not Orrery's own"));
    }
    if input.workflow.is_none() {
        problems.push("the workflow is not configured".to_owned());
    }
    match input.agent {
        Some(agent) => agent_problems(agent, &mut problems),
        None => problems.push(format!("no configured agent has id {}", input.agent_id)),
    }
    policy_problems(input.policy, &mut problems);

    let (Some(agent), Some(workflow), true) = (input.agent, input.workflow, problems.is_empty()) else {
        return Ok(FeedbackProfileResult::Unsupported { problems });
    };
    let mut env_names: Vec<_> = agent.env.keys().collect();
    env_names.sort_by(|a, b| string::compare(a, b));
    let digested = json!({
        "workflow": { "id": workflow.id, "revision": workflow.revision },
        "agent": {
            "id": agent.id,
            "type": agent.r#type,
            "driver": agent.driver,
            "command": agent.command,
            "args": agent.args,
            "envNames": env_names,
            "hostId": agent.host_id,
            "sessionMode": agent.session_mode,
            "codexExecGate": agent.codex_exec_gate.unwrap_or(AgentSpecCodexExecGate::Off),
            "nativeToolHook": agent.native_tool_hook.unwrap_or(AgentSpecNativeToolHook::Off),
        },
        "permissions": { "default": input.policy.default, "rules": input.policy.rules },
        "workspace": workspace,
        "prepare": input.prepare,
        "verify": input.verify,
    });
    let profile_digest = format!("sha256:{}", sha256(&canonical_json(&digested)?));
    Ok(FeedbackProfileResult::Accepted { profile_digest })
}

fn agent_problems(agent: &AgentSpec, problems: &mut Vec<String>) {
    let id = &agent.id;
    if agent.r#type != AgentType::Acp || agent.driver != Some(AgentDriver::CodexAppServer) {
        problems.push(format!("agent {id} is not on driver: codex-app-server"));
    }
    let host_id = &agent.host_id;
    if host_id != LOCAL_HOST_ID {
        problems.push(format!("agent {id} runs on host {host_id}, not Orrery's own"));
    }
    if !agent.mcp_servers.is_empty() {
        problems.push(format!("agent {id} has MCP servers"));
    }
    if agent.capabilities.is_some() {
        problems.push(format!("agent {id} has catalog capabilities"));
    }
    let secrets = agent.env.iter().filter(|(_, value)| match value {
        EnvValue::SecretRef(_) => true,
        EnvValue::String(_) => false,
    });
    let mut secrets: Vec<_> = secrets.map(|(name, _)| name.as_str()).collect();
    if !secrets.is_empty() {
        secrets.sort_by(|a, b| string::compare(a, b));
        problems.push(format!("agent {id} reads secrets into {}", secrets.join(", ")));
    }
    if agent
        .codex_exec_gate
        .is_some_and(|gate| gate != AgentSpecCodexExecGate::Off)
    {
        problems.push(format!("agent {id} is on the exec gate route"));
    }
    if agent
        .native_tool_hook
        .is_some_and(|hook| hook != AgentSpecNativeToolHook::Off)
    {
        problems.push(format!("agent {id} has a native tool hook"));
    }
}

fn policy_problems(policy: &PermissionPolicy, problems: &mut Vec<String>) {
    if policy.default == PermissionDecision::Allow {
        problems.push("the permission policy allows by default".to_owned());
    }
    if policy.commands_restricted {
        problems.push("a permission file could not be read".to_owned());
    }
    if !policy.judged.is_empty() {
        problems.push("the agent has judged permission rules".to_owned());
    }
    let allows = policy
        .rules
        .iter()
        .filter(|rule| rule.decision == PermissionDecision::Allow);
    for rule in allows.map(|rule| &rule.r#match) {
        if let Some(command) = &rule.command {
            problems.push(format!("a permission rule allows the command {command}"));
        } else if !rule.kind.is_some_and(is_safe_to_allow) {
            let kind = rule.kind.map_or("any kind of call", |kind| kind.as_str());
            let title = rule.title_pattern.as_deref().filter(|title| !title.is_empty());
            let titled = title.map(|title| format!(" titled {title}")).unwrap_or_default();
            problems.push(format!("a permission rule allows {kind}{titled}"));
        }
    }
}

#[cfg(test)]
mod tests;
