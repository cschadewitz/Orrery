//! What the schemas of an agent and its permissions call, from packages/core/src/model/agent.ts and
//! agent-own-memory.ts.

use orrery_js::json::Value;
use orrery_schema::fields::{all_differ, field, has, is_true, items, list, text};
use orrery_schema::{Function, RefineCtx, path};

use super::hooks::has_drive;
use crate::permission as rules;

pub(super) static FUNCTIONS: &[Function] = &[
    Function::is(
        "core/src/model/agent-own-memory.ts#AgentOwnMemoryRecordSchema",
        "b2475e24f031b463",
        |record| text(record, "switch") != "none" || !is_true(record, "acceptanceCoveredAdapter"),
    ),
    Function::is(
        "core/src/model/agent-own-memory.ts#AgentOwnMemoryRecordSchema.2",
        "3e1f36870f9be41d",
        |record| (text(record, "switch") == "none") == (text(record, "effect") == "assumed-on"),
    ),
    Function::is(
        "core/src/model/agent-own-memory.ts#AgentOwnMemoryRecordSchema.3",
        "a1cff4e9177ba904",
        |record| (text(record, "switch") == "none") != has(record, "sent"),
    ),
    Function::issues(
        "core/src/model/agent.ts#AgentSpecSchema",
        "feca7167fc5cab5b",
        check_agent,
    ),
    Function::is("core/src/model/agent.ts#AgentSpecSchema.2", "5b4649e6cfb81f2f", |id| {
        id.as_str() != Some(crate::RESERVED_AGENT_ID)
    }),
    Function::is(
        "core/src/model/agent.ts#AgentSpecSchema.3",
        "1fc38a92dac0328f",
        |options| {
            !has(options, "sandbox")
                || text(options, "sandbox") == "off"
                || field(options, "settingSources").is_some_and(|sources| list(sources).is_empty())
        },
    ),
    Function::is(
        "core/src/model/agent.ts#AgentSpecSchema.4",
        "779b0bc0553f8fb1",
        |sources| all_differ(list(sources)),
    ),
    Function::is(
        "core/src/model/agent.ts#JudgedPermissionRuleSchema",
        "5f61c4424291c5fc",
        rules::refine_judged_network_match,
    ),
    Function::is(
        "core/src/model/agent.ts#JudgedPermissionRuleSchema.2",
        "8881e449a4f17031",
        rules::refine_judged_network_alone,
    ),
    Function::is(
        "core/src/model/agent.ts#JudgedPermissionRuleSchema.3",
        "a158b915b27a2abb",
        rules::refine_judged_advice_match,
    ),
    Function::is(
        "core/src/model/agent.ts#JudgedPermissionRuleSchema.4",
        "3663b4b64e33f647",
        rules::refine_judged_advice_alone,
    ),
    Function::is(
        "core/src/model/agent.ts#JudgedPermissionRuleSchema.5",
        "35584841a9ea52d9",
        rules::refine_judged_mcp_match,
    ),
    Function::is(
        "core/src/model/agent.ts#JudgedPermissionRuleSchema.6",
        "8c2454580eddb54c",
        rules::refine_judged_no_command,
    ),
    Function::transform(
        "core/src/model/agent.ts#PermissionPolicyDocumentSchema",
        "7e8c1a8140e88d4c",
        rules::refuse_reserved_agent_id,
    ),
    Function::issues(
        "core/src/model/agent.ts#PermissionPolicyFileSchema",
        "e7c00a1b7d321602",
        rules::refine_policy_file_version,
    ),
    Function::issues(
        "core/src/model/agent.ts#PermissionPolicySchema",
        "454573ae6f994db3",
        rules::refine_policy,
    ),
    Function::issues(
        "core/src/model/agent.ts#PermissionPolicySchema.2",
        "39ee4b80b28a920a",
        rules::refine_policy_rules,
    ),
    Function::is(
        "core/src/model/agent.ts#PermissionRuleSchema",
        "646d0335220cb15b",
        rules::refine_command_pattern,
    ),
    Function::is(
        "core/src/model/agent.ts#RecordedPermissionRuleSchema",
        "02cfe0bb9590c660",
        rules::refine_expires_at,
    ),
    Function::is(
        "core/src/model/agent.ts#SandboxPathSchema",
        "76f9b9d6dd08e2de",
        is_absolute_path,
    ),
    Function::issues(
        "core/src/model/agent.ts#SidecarJudgedPermissionRuleSchema",
        "315ff61aa44952bd",
        rules::refine_saved_judged_match,
    ),
    Function::is(
        "core/src/model/agent.ts#SidecarJudgedPermissionRuleSchema.2",
        "1dfdde63affc9875",
        rules::refine_saved_judged_kind,
    ),
    Function::is(
        "core/src/model/agent.ts#SidecarJudgedPermissionRuleSchema.3",
        "8c2454580eddb54c",
        rules::refine_judged_no_command,
    ),
];

/// `/x`, or a drive: `C:\x`, `C:/x`.
pub(super) fn is_absolute_path(path: &Value) -> bool {
    let path = path.as_str().unwrap_or_default();
    path.starts_with('/') || has_drive(path)
}

/// Which options go together depends on where the agent runs and what drives it.
fn check_agent(agent: &Value, ctx: &mut RefineCtx) {
    let is = |key, value| text(agent, key) == value;
    let tool_hook = is("nativeToolHook", "on") || is("nativeToolHook", "experimental");
    let exec_gate = is("codexExecGate", "experimental");
    if exec_gate && tool_hook {
        ctx.add_issue(
            path!["codexExecGate"],
            "codexExecGate and nativeToolHook are separate routes; an agent takes one of them",
        );
    }
    if is("driver", "claude-agent-sdk") {
        if !is("type", "acp") {
            ctx.add_issue(
                path!["driver"],
                "driver: claude-agent-sdk runs Claude on this machine; an orrery-daemon agent runs the remote daemon's \
                 own agents",
            );
        }
        if !items(agent, "args").is_empty() {
            ctx.add_issue(
                path!["args"],
                "driver: claude-agent-sdk builds Claude's arguments itself; args do not apply to it",
            );
        }
        if exec_gate {
            ctx.add_issue(
                path!["codexExecGate"],
                "codexExecGate is Codex's gate; driver: claude-agent-sdk runs Claude",
            );
        }
    } else {
        check_claude_options(field(agent, "claudeCode").unwrap_or(&Value::Null), ctx);
    }
    if is("driver", "codex-app-server") {
        if tool_hook {
            ctx.add_issue(
                path!["driver"],
                "driver: codex-app-server does not take nativeToolHook yet (#1161); an agent takes one of them",
            );
        }
        if has(agent, "claudeCode") {
            ctx.add_issue(
                path!["claudeCode"],
                "claudeCode applies only to the Claude ACP adapter, not to driver: codex-app-server",
            );
        }
    }
    if is("type", "acp") {
        check_local(agent, ctx);
    } else {
        check_delegating(agent, tool_hook, exec_gate, ctx);
    }
}

/// What only the Claude Agent SDK route can do.
fn check_claude_options(options: &Value, ctx: &mut RefineCtx) {
    for key in ["maxTurns", "maxBudgetUsd"] {
        if has(options, key) {
            ctx.add_issue(
                path!["claudeCode", key],
                format!("claudeCode.{key} applies only to driver: claude-agent-sdk"),
            );
        }
    }
    if text(options, "read") == "orrery" {
        ctx.add_issue(
            path!["claudeCode", "read"],
            "read: orrery needs driver: claude-agent-sdk; over ACP the Claude adapter reads files itself and never asks \
             Orrery to",
        );
    }
    if text(options, "fileCheckpoints") == "on" {
        ctx.add_issue(
            path!["claudeCode", "fileCheckpoints"],
            "fileCheckpoints: on needs driver: claude-agent-sdk, the only route that can wind Claude's edits back",
        );
    }
}

fn check_local(agent: &Value, ctx: &mut RefineCtx) {
    let driver = text(agent, "driver");
    if text(agent, "command").is_empty() && driver != "claude-agent-sdk" {
        let message = if driver == "codex-app-server" {
            "driver: codex-app-server needs the Codex CLI to start (codex, or a path to it)"
        } else {
            "an ACP agent needs the command that starts it"
        };
        ctx.add_issue(path!["command"], message);
    }
    for key in ["profile", "pool", "workflow", "promptVar", "gitRef"] {
        if has(agent, key) {
            ctx.add_issue(path![key], format!("{key} applies only to type: orrery-daemon"));
        }
    }
}

fn check_delegating(agent: &Value, tool_hook: bool, exec_gate: bool, ctx: &mut RefineCtx) {
    if !has(agent, "profile") && !has(agent, "pool") {
        ctx.add_issue(
            path!["profile"],
            "an orrery-daemon agent needs the remote profile it delegates to",
        );
    }
    if has(agent, "profile") && has(agent, "pool") {
        ctx.add_issue(
            path!["pool"],
            "an orrery-daemon agent delegates to one remote profile or one pool, not both",
        );
    }
    if has(agent, "pool") && text(agent, "sessionMode") == "per-run" {
        ctx.add_issue(
            path!["sessionMode"],
            "a pool agent opens a session per step, so each step can go to a member with room and stay with it; use \
             sessionMode: per-step",
        );
    }
    if !has(agent, "workflow") {
        ctx.add_issue(
            path!["workflow"],
            "an orrery-daemon agent needs the remote workflow it runs",
        );
    }
    let mut not_here = |at: &[&str], rest: &str| {
        ctx.add_issue(
            at.iter().copied(),
            format!("an orrery-daemon agent runs the remote daemon's own agents; {rest}"),
        );
    };
    if tool_hook {
        not_here(&["nativeToolHook"], "Orrery's tool hook does not apply to it");
    }
    if exec_gate {
        not_here(&["codexExecGate"], "Orrery's Codex gate does not apply to it");
    }
    if text(agent, "driver") == "codex-app-server" {
        not_here(&["driver"], "the Codex app-server driver does not apply to it");
    }
    if !items(agent, "mcpServers").is_empty() {
        not_here(&["mcpServers"], "give capabilities to those");
    } else if has(agent, "capabilities") {
        not_here(&["capabilities"], "give capabilities to those");
    }
    if text(field(agent, "diagnostics").unwrap_or(&Value::Null), "toolCalls") == "keep" {
        not_here(
            &["diagnostics", "toolCalls"],
            "keep their tool calls on the remote daemon",
        );
    }
    if has(agent, "ownMemory") {
        not_here(&["ownMemory"], "set ownMemory on those");
    }
}
