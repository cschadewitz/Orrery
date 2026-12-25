//! Display classification of audited core fields; this grants no read/write authority.

use orrery_protocol::ConfigFieldShapeScalarVisibility as Visibility;

/// Arbitrary execution/transport strings may contain credentials. Preserve them in source,
/// but do not echo values, enum literals or descriptions into new semantic summaries.
const WITHHELD_ROOTS: &[&str] = &[
    // An agent's arguments (#1364) stay withheld: an argument can be a token, and nothing here
    // tells a flag from its value, so every summary, preview and diagnostic keeps saying
    // "withheld". The app edits them with a write-only control that shows only how many are
    // set until the person reveals that one agent's list; that control is not a classification.
    "agents[].args",
    "agents[].mcpServers",
    // Catalog MCP server arguments (#335) may carry credentials; the catalog id and the
    // command are shown like an agent's. Its environment's variable names are shown, and each
    // value stays opaque (`.env.<key>` is unclassified): a literal is never shown.
    "capabilities.mcpServers.<key>.args",
    "hosts[].sshArgs",
    "hosts[].remoteShell",
    "hosts[].identityFile",
    "agents[].permissions.rules[].match.titlePattern",
    // A command rule (#702) is command text, which can hold a credential the same way.
    "agents[].permissions.rules[].match.command",
    "plugins",
    // Hooks (#1933): a hook's definition holds program paths, arguments, environment values,
    // URLs and headers, any of which can carry a credential; the allowed URLs are URLs too.
    "hooks.list",
    "hooks.http",
];

/// Explicitly audited from core/config.ts and core/model/agent.ts: schema structure,
/// identifiers, binary selectors, file/glob selectors, numeric limits and policy enums.
/// A future field never inherits classification merely because its parent is known.
const NON_SECRET: &[&str] = &[
    "",
    "version",
    "storeDir",
    "admissionRetry",
    "admissionRetry.maxClaimsPerWorkspace",
    "admissionRetry.maxClaimsPerPrincipal",
    "limits",
    "limits.maxAgentSessions",
    "limits.agentSlotWaitMs",
    "hosts",
    "hosts[]",
    "hosts[].id",
    "hosts[].type",
    "hosts[].host",
    "hosts[].user",
    "hosts[].port",
    "hosts[].sshBinary",
    "hosts[].workspaceRoot",
    "hosts[].connectTimeoutMs",
    "hosts[].maxSessions",
    "agents",
    "agents[]",
    "agents[].id",
    "agents[].name",
    "agents[].command",
    "agents[].driver",
    "agents[].hostId",
    "agents[].roles",
    "agents[].roles[]",
    "agents[].sessionMode",
    "agents[].turnTimeoutMs",
    "agents[].cancelGraceMs",
    "agents[].models",
    "agents[].models[]",
    "agents[].models[].id",
    "agents[].models[].name",
    "agents[].defaultModel",
    "agents[].maxSessions",
    // An agent's environment (#1364) is classified like a catalog MCP server's below: variable
    // names are shown and each value stays opaque (`agents[].env.<key>` is unclassified), so a
    // literal is never shown. The form binds variables to `secrets:` ids only. Before #1364 the
    // whole map was withheld, which left agents that need a variable unfinishable in the form.
    "agents[].env",
    // Policy enums (#1000, #1026): the native hook and the Codex gate are `on`/`off`/
    // `experimental` choices, not command text. Withheld, Config could not say the hook is off
    // or how to opt in (#1109).
    "agents[].nativeToolHook",
    "agents[].codexExecGate",
    "agents[].diagnostics",
    "agents[].diagnostics.toolCalls",
    "agents[].diagnostics.retainDays",
    "agents[].permissions",
    "agents[].permissions.default",
    "agents[].permissions.rules",
    "agents[].permissions.rules[]",
    "agents[].permissions.rules[].match",
    "agents[].permissions.rules[].match.kind",
    "agents[].permissions.rules[].match.path",
    "agents[].permissions.rules[].match.pathPrefix",
    "agents[].permissions.rules[].match.scope",
    "agents[].permissions.rules[].decision",
    "roles",
    "roles.<key>",
    "workflows",
    "workflows[]",
    "templates",
    "templates[]",
    "program",
    "program.workflow",
    "program.itemWorkflow",
    "workspace",
    "workspace.provider",
    "workspace.hostId",
    "workspace.root",
    "workspace.repo",
    "workspace.worktreeRoot",
    "workspace.baseBranch",
    "workspace.branchPrefix",
    "workspace.isolateRoots",
    "workspace.fetchRemote",
    "workspace.allowedRefs",
    "workspace.taskDir",
    "humanInput",
    "humanInput.mode",
    // Scoped capabilities (#335): skill catalog metadata and selections are ids and paths.
    "capabilities",
    "capabilities.mcpServers",
    "capabilities.mcpServers.<key>",
    "capabilities.mcpServers.<key>.command",
    "capabilities.mcpServers.<key>.env",
    "capabilities.skills",
    "capabilities.skills.<key>",
    "capabilities.skills.<key>.path",
    "capabilities.skills.<key>.version",
    "capabilities.skills.<key>.digest",
    "capabilities.skills.<key>.description",
    "capabilities.workspace",
    "capabilities.workspace.mcpServers",
    "capabilities.workspace.mcpServers.replace",
    "capabilities.workspace.mcpServers.replace[]",
    "capabilities.workspace.mcpServers.enable",
    "capabilities.workspace.mcpServers.enable[]",
    "capabilities.workspace.mcpServers.disable",
    "capabilities.workspace.mcpServers.disable[]",
    "capabilities.workspace.mcpServers.available",
    "capabilities.workspace.mcpServers.available[]",
    "capabilities.workspace.skills",
    "capabilities.workspace.skills.replace",
    "capabilities.workspace.skills.replace[]",
    "capabilities.workspace.skills.enable",
    "capabilities.workspace.skills.enable[]",
    "capabilities.workspace.skills.disable",
    "capabilities.workspace.skills.disable[]",
    "capabilities.workspace.skills.available",
    "capabilities.workspace.skills.available[]",
    "agents[].capabilities",
    "agents[].capabilities.mcpServers",
    "agents[].capabilities.mcpServers.replace",
    "agents[].capabilities.mcpServers.replace[]",
    "agents[].capabilities.mcpServers.enable",
    "agents[].capabilities.mcpServers.enable[]",
    "agents[].capabilities.mcpServers.disable",
    "agents[].capabilities.mcpServers.disable[]",
    "agents[].capabilities.mcpServers.available",
    "agents[].capabilities.mcpServers.available[]",
    "agents[].capabilities.skills",
    "agents[].capabilities.skills.replace",
    "agents[].capabilities.skills.replace[]",
    "agents[].capabilities.skills.enable",
    "agents[].capabilities.skills.enable[]",
    "agents[].capabilities.skills.disable",
    "agents[].capabilities.skills.disable[]",
    "agents[].capabilities.skills.available",
    "agents[].capabilities.skills.available[]",
    // Secret references (#336): where a credential lives, never its value.
    "secrets",
    "secrets.<key>",
    "secrets.<key>.host",
    "secrets.<key>.provider",
    "secrets.<key>.name",
    "secrets.<key>.path",
    "secrets.<key>.description",
    // Hooks (#1933): which scopes run and numeric limits.
    "hooks",
    "hooks.sources",
    "hooks.sources[]",
    "hooks.limits",
    "hooks.limits.maxConcurrent",
    "hooks.limits.queuePerHook",
    "hooks.limits.retainDays",
];

/// Structural classification permits labels/controls, never raw aggregate value display.
pub fn config_field_visibility(path: &str) -> Visibility {
    let withheld = WITHHELD_ROOTS.iter().any(|root| {
        path.strip_prefix(root)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.') || rest.starts_with("[]"))
    });
    if withheld {
        Visibility::Withheld
    } else if NON_SECRET.contains(&path) {
        Visibility::NonSecret
    } else {
        Visibility::MetadataUnavailable
    }
}
