//! How a client presents each configuration key (#1362, #1367): a person's label, a group, a
//! tier and a line of help, keyed by schema spelling. One description shared by every client:
//! the daemon sends it on the form schema (`ConfigFieldMetadata.presentation`, protocol 2.35).
//!
//! The spelling is the document path with every array index written `[]`, every record key `*`
//! and union branches left out, so `agents[].command`, `secrets.*.provider` and `workspace.root`
//! name a field whatever entry or variant holds it. An array item or record value with no entry
//! of its own is presented as its container; a key under a hidden key is hidden with it. Every
//! other key the daemon describes needs an entry here, so a new key can neither appear unlabelled
//! nor drop out of the form.
//!
//! - `default`: drawn in the short view a first run needs.
//! - `advanced`: drawn inside its named group, collapsed until opened.
//! - `hidden`: kept in the file only. Its value survives every save, and the form names it and
//!   points to Edit YAML when the file sets it.
//!
//! packages/protocol/src/config-presentation.ts also has hints that only a client reads (units, choices,
//! button words). The daemon never sends those, so they are not here.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::{ConfigFieldShape, ConfigFieldWirePresentation, ConfigFieldWirePresentationTier as Tier};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigFieldPresentation {
    pub spelling: &'static str,
    pub label: &'static str,
    pub tier: Tier,
    /// Where an advanced or hidden key is collected; a default key has none.
    pub group: Option<&'static str>,
    pub help: Option<&'static str>,
}

impl ConfigFieldPresentation {
    const fn help(self, help: &'static str) -> Self {
        Self {
            help: Some(help),
            ..self
        }
    }

    /// The presentation the daemon sends on a node.
    pub fn wire(&self) -> ConfigFieldWirePresentation {
        ConfigFieldWirePresentation {
            label: self.label.to_owned(),
            tier: self.tier,
            group: self.group.map(str::to_owned),
            help: self.help.map(str::to_owned),
        }
    }
}

const fn hidden(spelling: &'static str, group: &'static str, label: &'static str) -> ConfigFieldPresentation {
    ConfigFieldPresentation {
        spelling,
        label,
        tier: Tier::Hidden,
        group: Some(group),
        help: None,
    }
}

const fn advanced(spelling: &'static str, group: &'static str, label: &'static str) -> ConfigFieldPresentation {
    ConfigFieldPresentation {
        spelling,
        label,
        tier: Tier::Advanced,
        group: Some(group),
        help: None,
    }
}

const fn basic(spelling: &'static str, label: &'static str) -> ConfigFieldPresentation {
    ConfigFieldPresentation {
        spelling,
        label,
        tier: Tier::Default,
        group: None,
        help: None,
    }
}

pub const CONFIG_PRESENTATION: &[ConfigFieldPresentation] = &[
    hidden("version", "internals", "Configuration format version"),
    hidden("storeDir", "internals", "Store folder"),
    hidden("admissionRetry", "internals", "Admission retry limits"),
    hidden("admissionRetry.maxClaimsPerWorkspace", "internals", "Claims per workspace"),
    hidden("admissionRetry.maxClaimsPerPrincipal", "internals", "Claims per person"),
    hidden("plugins", "internals", "Plugins"),
    hidden("experimental", "internals", "Experimental features"),
    hidden("humanInput", "internals", "Human input mode"),
    hidden("humanInput.mode", "internals", "Mode"),
    hidden("humanInput.option", "internals", "Automatic option"),
    basic("agents", "Agents").help("The coding agents Orrery starts. Each needs an id and a command."),
    basic("agents[].id", "Agent id").help("How workflows and roles refer to this agent."),
    basic("agents[].name", "Display name"),
    basic("agents[].command", "Command").help("The program that starts the agent, found on its host."),
    basic("agents[].args", "Arguments"),
    basic("agents[].roles", "Roles").help("The roles this agent can fill, such as planner, builder or reviewer. Role overrides under Advanced choose between agents."),
    basic("agents[].defaultModel", "Default model").help("Used when a run chooses none. One of this agent's models."),
    advanced("agents[].type", "agent-extras", "Agent kind").help("A local agent process, or a remote daemon that runs the step."),
    advanced("agents[].hostId", "agent-extras", "Host").help("Where this agent runs. This computer when not set."),
    advanced("agents[].sessionMode", "agent-extras", "Session").help("One session for a whole run, or a fresh one per step."),
    advanced("agents[].turnTimeoutMs", "agent-extras", "Turn time limit").help("How long one turn may run."),
    advanced("agents[].env", "agent-extras", "Environment").help("Variables the agent starts with."),
    advanced("agents[].permissions", "agent-extras", "Permissions"),
    advanced("agents[].permissions.default", "agent-extras", "When no rule matches"),
    advanced("agents[].permissions.rules", "agent-extras", "Permission rules"),
    advanced("agents[].capabilities", "agent-extras", "Tools and skills for this agent"),
    advanced("agents[].capabilities.mcpServers", "agent-extras", "MCP servers"),
    advanced("agents[].capabilities.mcpServers.replace", "agent-extras", "MCP servers: only these").help("Replaces the inherited list."),
    advanced("agents[].capabilities.mcpServers.enable", "agent-extras", "MCP servers: turn on"),
    advanced("agents[].capabilities.mcpServers.disable", "agent-extras", "MCP servers: turn off"),
    advanced("agents[].capabilities.mcpServers.available", "agent-extras", "MCP servers: workflows may turn on").help("Off until a workflow or step asks for it."),
    advanced("agents[].capabilities.skills", "agent-extras", "Skills"),
    advanced("agents[].capabilities.skills.replace", "agent-extras", "Skills: only these").help("Replaces the inherited list."),
    advanced("agents[].capabilities.skills.enable", "agent-extras", "Skills: turn on"),
    advanced("agents[].capabilities.skills.disable", "agent-extras", "Skills: turn off"),
    advanced("agents[].capabilities.skills.available", "agent-extras", "Skills: workflows may turn on").help("Off until a workflow or step asks for it."),
    advanced("agents[].models", "agent-extras", "Models").help("The models this agent offers."),
    advanced("agents[].models[].id", "agent-extras", "Model id"),
    advanced("agents[].models[].name", "agent-extras", "Model name"),
    advanced("agents[].models[].description", "agent-extras", "Description"),
    advanced("agents[].maxSessions", "concurrency", "Sessions at once").help("Not limited when not set."),
    advanced("agents[].profile", "agent-extras", "Remote daemon").help("For a delegating agent: which remote daemon runs it."),
    advanced("agents[].workflow", "agent-extras", "Remote workflow").help("For a delegating agent: the workflow run remotely."),
    advanced("agents[].promptVar", "agent-extras", "Remote prompt variable").help("For a delegating agent. prompt when not set."),
    advanced("agents[].gitRef", "agent-extras", "Remote branch or tag").help("For a delegating agent: refs/heads/… or refs/tags/…"),
    advanced("agents[].claudeCode", "agent-extras", "Claude Code options"),
    advanced("agents[].claudeCode.settingSources", "agent-extras", "Claude Code settings files"),
    advanced("agents[].claudeCode.sandbox", "agent-extras", "Claude Code sandbox"),
    hidden("agents[].claudeCode.modelFallbackOffer", "agent-extras", "Retry offer after a refusal"),
    advanced("agents[].claudeCode.maxTurns", "agent-extras", "Turn limit per session").help("Claude Agent SDK only: Claude Code ends a session's work after this many turns. Not limited when not set."),
    advanced("agents[].claudeCode.maxBudgetUsd", "agent-extras", "Spend limit per session (US dollars)").help("Claude Agent SDK only: Claude Code ends the turn once its own estimate of the spend passes this. Not limited when not set."),
    advanced("agents[].claudeCode.read", "agent-extras", "Who reads files").help("Claude Agent SDK only: Orrery reads Claude's files itself, or Claude Code does. Claude Code when not set."),
    advanced("agents[].claudeCode.prewarm", "agent-extras", "Spare Claude Code processes").help("Claude Agent SDK only: how many Claude Code processes Orrery keeps started ahead of a session, up to 4. None when not set."),
    advanced("agents[].claudeCode.fileCheckpoints", "agent-extras", "File checkpoints").help("Claude Agent SDK only, this computer only: Claude Code keeps copies of the files it edits so a session can wind back. Off when not set."),
    advanced("agents[].driver", "agent-extras", "Driver").help("How Orrery talks to this agent. The ACP adapter when not set. The other two are experimental and refused until their experimental feature is turned on: the Claude Agent SDK runs on this computer or, unless this is a Windows computer, an SSH host; the Codex app-server runs on this computer only."),
    hidden("agents[].nativeToolHook", "agent-extras", "Native tool hook"),
    hidden("agents[].codexExecGate", "agent-extras", "Codex executor gate"),
    hidden("agents[].diagnostics", "agent-extras", "Diagnostics"),
    hidden("agents[].diagnostics.toolCalls", "agent-extras", "Tool call records"),
    hidden("agents[].diagnostics.retainDays", "agent-extras", "Days kept"),
    hidden("agents[].cancelGraceMs", "agent-extras", "Cancel grace"),
    hidden("agents[].pool", "agent-extras", "Remote pool"),
    hidden("agents[].ownMemory", "agent-extras", "Agent's own memory"),
    hidden("agents[].mcpServers", "agent-extras", "MCP servers listed inline (new ones go in the Tools and skills catalog)"),
    hidden("agents[].mcpServers[].name", "agent-extras", "Name"),
    hidden("agents[].mcpServers[].command", "agent-extras", "Command"),
    hidden("agents[].mcpServers[].args", "agent-extras", "Arguments"),
    hidden("agents[].mcpServers[].env", "agent-extras", "Environment"),
    basic("workspace", "Where work happens"),
    basic("workspace.provider", "Where work happens"),
    basic("workspace.root", "Folder").help("The folder agents work in. The configuration's folder when not set."),
    basic("workspace.repo", "Repository").help("The git repository work items branch from."),
    basic("workspace.baseBranch", "Base branch").help("Work items branch from here. main when not set."),
    advanced("workspace.hostId", "workspace-extras", "Host").help("Where the workspace lives. This computer when not set."),
    advanced("workspace.worktreeRoot", "workspace-extras", "Worktree folder").help("Where work-item worktrees are made."),
    advanced("workspace.branchPrefix", "workspace-extras", "Branch prefix").help("orrery/ when not set."),
    advanced("workspace.isolateRoots", "workspace-extras", "Isolate worktrees").help("Linux, this computer only."),
    advanced("workspace.fetchRemote", "workspace-extras", "Fetch remote").help("origin when not set."),
    advanced("workspace.allowedRefs", "workspace-extras", "Refs a delegated run may name").help("refs/heads/… or refs/tags/…, or a prefix ending in /*. None when empty."),
    hidden("workspace.taskDir", "workspace-extras", "Kepler task folder"),
    advanced("hosts", "hosts", "SSH hosts").help("Computers Orrery reaches over SSH to run agents and workspaces on."),
    advanced("hosts[].id", "hosts", "Host id"),
    advanced("hosts[].type", "hosts", "Kind"),
    advanced("hosts[].workspaceRoot", "hosts", "Workspace folder"),
    advanced("hosts[].maxSessions", "concurrency", "Sessions at once").help("Not limited when not set."),
    advanced("hosts[].host", "hosts", "Address"),
    advanced("hosts[].user", "hosts", "User"),
    advanced("hosts[].port", "hosts", "Port"),
    advanced("hosts[].identityFile", "hosts", "Identity file"),
    advanced("hosts[].sshArgs", "hosts", "SSH options"),
    hidden("hosts[].sshBinary", "hosts", "SSH program"),
    hidden("hosts[].remoteShell", "hosts", "Remote shell"),
    hidden("hosts[].connectTimeoutMs", "hosts", "Connect time limit"),
    advanced("remotes", "remotes", "Remote daemons").help("Other Orrery daemons that delegating agents send steps to."),
    advanced("remotes[].id", "remotes", "Remote id"),
    advanced("remotes[].name", "remotes", "Name"),
    advanced("remotes[].destination", "remotes", "SSH destination"),
    advanced("remotes[].sshPort", "remotes", "SSH port"),
    advanced("remotes[].identityFile", "remotes", "Identity file"),
    advanced("remotes[].jump", "remotes", "Jump host"),
    advanced("remotes[].jump.destination", "remotes", "Jump destination"),
    advanced("remotes[].jump.sshPort", "remotes", "Jump SSH port"),
    hidden("remotes[].tailnet", "remotes", "Tailnet node"),
    hidden("remotes[].tailnet.node", "remotes", "Tailnet node id"),
    hidden("remotes[].tailnet.name", "remotes", "Tailnet node name"),
    hidden("pools", "remotes", "Remote pools"),
    hidden("pools[].id", "remotes", "Pool id"),
    hidden("pools[].name", "remotes", "Pool name"),
    hidden("pools[].remotes", "remotes", "Pool members"),
    hidden("pools[].draining", "remotes", "Draining members"),
    hidden("dashboard", "remotes", "Dashboard"),
    hidden("dashboard.members", "remotes", "Dashboard hub members"),
    hidden("mobile", "internals", "Mobile companion"),
    advanced("memory", "memory", "Project memory").help("Experimental. Used only while the project-memory feature is on in this daemon."),
    advanced("memory.privateEntries", "memory", "Private notes in sessions").help("Agent sessions here may be told notes marked private. Off, they are told shareable notes only."),
    advanced("memory.repo", "memory", "Repository").help("The remote that names this repository, for notes that apply to it. Without one, no note is kept for a repository here."),
    advanced("memory.briefTokens", "memory", "Brief size").help("The most a step is told from memory, in tokens, pinned notes included."),
    advanced("memory.search", "memory", "Search during a step").help("Agents may search memory while they work."),
    advanced("memory.marks", "memory", "Marks and proposals").help("Agents may mark what matters and propose notes."),
    advanced("memory.learningPaused", "memory", "Pause learning").help("Nothing new is learned or made active on its own. What memory holds is still used."),
    advanced("memory.admission", "memory", "Learned notes").help("ask: a person accepts each one. auto: a note its owner said word for word in two different actions becomes active on its own, and can be undone."),
    advanced("memory.consolidate", "memory", "Learning from finished requests"),
    advanced("memory.consolidate.enabled", "memory", "Learn from finished requests").help("After a request ends, an agent reads its record and proposes notes. It spends an agent turn per request."),
    advanced("memory.consolidate.workflow", "memory", "Learning workflow"),
    advanced("memory.consolidate.agent", "memory", "Learning agent").help("The configured reviewer when not set."),
    advanced("memory.consolidate.model", "memory", "Learning model"),
    advanced("memory.consolidate.evidenceChars", "memory", "Record size").help("The most of a request's record the agent is shown, in characters. It does not limit what the turn costs."),
    advanced("memory.consolidate.maxBudgetUsd", "memory", "Spend cap per request").help("In US dollars. Needs an agent on the Claude Agent SDK; any other agent is refused. No cap when not set."),
    advanced("memory.promotion", "memory", "Pinning and fading"),
    advanced("memory.promotion.pinKinds", "memory", "Kinds pinned without asking").help("Empty: Orrery only suggests a pin and a person decides."),
    advanced("memory.promotion.pinConfirmations", "memory", "Confirmations before a pin"),
    advanced("memory.promotion.pinReads", "memory", "Reads before a pin"),
    advanced("memory.promotion.fadeDays", "memory", "Days before a note fades").help("A learned note nobody confirmed and nothing read for this many days is marked stale."),
    hidden("feedbackTriggers", "internals", "Feedback triggers"),
    hidden("feedbackTriggers.verifyIsolation", "internals", "Sealed verify"),
    hidden("feedbackTriggers.verifyIsolation.toolchain", "internals", "Verify toolchain directories"),
    hidden("feedbackTriggers.verifyIsolation.scratch", "internals", "Verify scratch directories"),
    hidden("collaboration", "internals", "Peer collaboration"),
    hidden("collaboration.groups", "internals", "Collaboration groups"),
    hidden("collaboration.limits", "internals", "Collaboration limits"),
    hidden("collaboration.limits.ttlMs", "internals", "Message lifetime"),
    hidden("collaboration.limits.maxBodyBytes", "internals", "Message size"),
    hidden("collaboration.limits.maxArtifactRefs", "internals", "Artifacts per message"),
    hidden("collaboration.limits.mailboxDepth", "internals", "Messages waiting per recipient"),
    hidden("collaboration.limits.sendsPerMinute", "internals", "Messages sent per minute"),
    hidden("collaboration.limits.maxFanOut", "internals", "Recipients per message"),
    hidden("collaboration.limits.maxDeliveryAttempts", "internals", "Delivery attempts"),
    hidden("collaboration.limits.maxMessagesPerScope", "internals", "Messages per run"),
    hidden("collaboration.limits.claimTtlMs", "internals", "Unconfirmed delivery lifetime"),
    hidden("collaboration.limits.idempotencyRetentionMs", "internals", "Duplicate check window"),
    hidden("collaboration.limits.inboxWaitDefaultMs", "internals", "Inbox wait"),
    hidden("collaboration.limits.inboxWaitMaxMs", "internals", "Longest inbox wait"),
    hidden("collaboration.limits.maxBatchMessages", "internals", "Messages per read"),
    hidden("collaboration.limits.maxBatchBytes", "internals", "Bytes per read"),
    hidden("collaboration.limits.inboxTurns", "internals", "Extra inbox turns"),
    hidden("collaboration.limits.steersPerStep", "internals", "Steers per step"),
    hidden("collaboration.limits.steersPerMinute", "internals", "Steers per minute"),
    hidden("coordinator", "internals", "Coordinator"),
    hidden("coordinator.agent", "internals", "Coordinator agent"),
    hidden("coordinator.maxLiveSessions", "internals", "Live coordinator sessions"),
    hidden("coordinator.idleCloseMinutes", "internals", "Minutes idle before closing"),
    hidden("coordinator.summaryAfterChars", "internals", "Characters before a summary"),
    hidden("coordinator.retentionDays", "internals", "Days closed threads are kept"),
    hidden("coordinator.actionExpiryMinutes", "internals", "Minutes before an action expires"),
    hidden("coordinator.approvals", "internals", "Coordinator approvals"),
    hidden("coordinator.approvals.read", "internals", "Read tools"),
    hidden("coordinator.approvals.message", "internals", "Messaging tools"),
    hidden("coordinator.approvals.mutate", "internals", "Changing tools"),
    hidden("coordinator.approvals.run", "internals", "Run tools"),
    hidden("coordinator.linkedDaemons", "internals", "Linked daemons"),
    hidden("coordinator.mandates", "internals", "Coordinator mandates"),
    hidden("coordinator.mandates.maxActions", "internals", "Most actions one mandate covers"),
    hidden("coordinator.mandates.maxHours", "internals", "Longest a mandate lasts, in hours"),
    hidden("coordinator.oneOffMaxTurns", "internals", "Turn limit of a one-off workflow"),
    hidden("hooks", "internals", "Hooks"),
    hidden("hooks.sources", "internals", "Hook sources"),
    hidden("hooks.limits", "internals", "Hook limits"),
    hidden("hooks.limits.maxConcurrent", "internals", "Hook processes at once"),
    hidden("hooks.limits.queuePerHook", "internals", "Pending deliveries per hook"),
    hidden("hooks.limits.retainDays", "internals", "Days hook records are kept"),
    hidden("hooks.http", "internals", "Hook web requests"),
    hidden("hooks.http.allowedUrls", "internals", "Allowed hook addresses"),
    hidden("hooks.list", "internals", "Daemon hooks"),
    advanced("remotes[].jump.identityFile", "remotes", "Jump identity file"),
    advanced("remotes[].remotePort", "remotes", "Daemon port"),
    advanced("remotes[].serverCommand", "remotes", "Daemon command"),
    advanced("remotes[].serverConfig", "remotes", "Daemon configuration"),
    advanced("remotes[].credentialFile", "remotes", "Credential file"),
    advanced("capabilities", "capabilities", "Tools and skills").help("MCP servers and skills agents may be given."),
    advanced("capabilities.mcpServers", "capabilities", "MCP server catalog"),
    advanced("capabilities.mcpServers.*.command", "capabilities", "Command"),
    advanced("capabilities.mcpServers.*.args", "capabilities", "Arguments"),
    advanced("capabilities.mcpServers.*.env", "capabilities", "Environment"),
    advanced("capabilities.skills", "capabilities", "Skill catalog"),
    advanced("capabilities.skills.*.path", "capabilities", "Folder"),
    advanced("capabilities.skills.*.version", "capabilities", "Version"),
    advanced("capabilities.skills.*.description", "capabilities", "Description"),
    hidden("capabilities.skills.*.digest", "capabilities", "Digest"),
    advanced("capabilities.workspace", "capabilities", "Every agent starts with"),
    advanced("capabilities.workspace.mcpServers", "capabilities", "MCP servers"),
    advanced("capabilities.workspace.mcpServers.replace", "capabilities", "MCP servers: only these").help("Replaces the inherited list."),
    advanced("capabilities.workspace.mcpServers.enable", "capabilities", "MCP servers: turn on"),
    advanced("capabilities.workspace.mcpServers.disable", "capabilities", "MCP servers: turn off"),
    advanced("capabilities.workspace.mcpServers.available", "capabilities", "MCP servers: workflows may turn on").help("Off until a workflow or step asks for it."),
    advanced("capabilities.workspace.skills", "capabilities", "Skills"),
    advanced("capabilities.workspace.skills.replace", "capabilities", "Skills: only these").help("Replaces the inherited list."),
    advanced("capabilities.workspace.skills.enable", "capabilities", "Skills: turn on"),
    advanced("capabilities.workspace.skills.disable", "capabilities", "Skills: turn off"),
    advanced("capabilities.workspace.skills.available", "capabilities", "Skills: workflows may turn on").help("Off until a workflow or step asks for it."),
    advanced("secrets", "credentials", "Credentials").help("Where each credential lives. Values are never stored here."),
    advanced("secrets.*", "credentials", "Credential"),
    advanced("secrets.*.provider", "credentials", "Kind"),
    advanced("secrets.*.host", "credentials", "Host"),
    advanced("secrets.*.description", "credentials", "Description"),
    advanced("secrets.*.destination", "credentials", "Sent to"),
    advanced("secrets.*.purpose", "credentials", "Used for"),
    advanced("secrets.*.name", "credentials", "Variable name"),
    advanced("secrets.*.path", "credentials", "File"),
    advanced("limits", "concurrency", "Daemon limits").help("Per-agent and per-host caps are below. How many work items run at once is under Planning policy."),
    advanced("limits.maxAgentSessions", "concurrency", "Agent sessions at once").help("Across every run. Not limited when not set."),
    advanced("limits.agentSlotWaitMs", "concurrency", "Wait for a free slot").help("No limit when not set."),
    advanced("workflows", "folders", "Workflow files").help("Patterns, relative to the configuration file."),
    advanced("templates", "folders", "Prompt files").help("Patterns, relative to the configuration file."),
    advanced("program", "work-workflows", "Workflows"),
    advanced("program.workflow", "work-workflows", "Request workflow").help("Takes a request and splits it into work items."),
    advanced("program.itemWorkflow", "work-workflows", "Work-item workflow").help("Runs once for each work item."),
    advanced("planning", "planning", "Planning"),
    advanced("planning.plan", "planning", "Default plan key"),
    advanced("planning.planName", "planning", "Default plan name"),
    advanced("planning.policy", "planning", "Policy"),
    advanced("planning.policy.strategy", "planning", "Strategy"),
    advanced("planning.policy.weights", "planning", "Weights"),
    advanced("planning.policy.weights.criticalPath", "planning", "Critical path"),
    advanced("planning.policy.weights.dependents", "planning", "Dependents"),
    advanced("planning.policy.weights.risk", "planning", "Risk"),
    advanced("planning.policy.weights.mitigation", "planning", "Mitigation"),
    advanced("planning.policy.weights.priority", "planning", "Priority"),
    advanced("planning.policy.weights.age", "planning", "Age"),
    advanced("planning.policy.concurrency", "planning", "Work items at once"),
    advanced("planning.policy.riskAppetite", "planning", "Risk appetite"),
    advanced("planning.policy.holdAboveAppetite", "planning", "Hold above appetite"),
    advanced("planning.policy.mitigateFirst", "planning", "Mitigate first"),
    advanced("planning.policy.orderSoftDependencies", "planning", "Order soft dependencies"),
    advanced("planning.riskMatrix", "planning", "Risk matrix"),
    advanced("planning.riskMatrix.scale", "planning", "Scale"),
    advanced("planning.riskMatrix.thresholds", "planning", "Thresholds"),
    advanced("planning.riskMatrix.thresholds.medium", "planning", "Medium"),
    advanced("planning.riskMatrix.thresholds.high", "planning", "High"),
    advanced("planning.riskMatrix.thresholds.critical", "planning", "Critical"),
    advanced("roles", "roles", "Role overrides"),
    advanced("review", "rule-review", "Review"),
    advanced("review.plainRules", "rule-review", "Plain-language rules"),
    advanced("review.plainRules.judge", "rule-review", "Judge"),
    advanced("review.plainRules.enabled", "rule-review", "Automatic decisions"),
    hidden("review.plainRules.experimental", "rule-review", "Experimental kinds"),
    hidden("review.plainRules.experimental.kinds", "rule-review", "Kinds"),
    hidden("review.plainRules.experimental.kinds.edits", "rule-review", "Edits"),
    hidden("review.plainRules.experimental.kinds.mcpCalls", "rule-review", "MCP calls"),
    hidden("review.plainRules.experimental.kinds.commands", "rule-review", "Commands"),
];

static BY_SPELLING: LazyLock<HashMap<&str, &ConfigFieldPresentation>> = LazyLock::new(|| {
    CONFIG_PRESENTATION
        .iter()
        .map(|entry| (entry.spelling, entry))
        .collect()
});

fn own(spelling: &str) -> Option<&'static ConfigFieldPresentation> {
    BY_SPELLING.get(spelling).copied()
}

/// The spelling of an object field or union variant field.
pub fn config_field_spelling(parent: &str, key: &str) -> String {
    if parent.is_empty() {
        key.to_owned()
    } else {
        format!("{parent}.{key}")
    }
}

/// The spelling of an array item.
pub fn config_item_spelling(parent: &str) -> String {
    format!("{parent}[]")
}

/// The spelling of a record value.
pub fn config_value_spelling(parent: &str) -> String {
    config_field_spelling(parent, "*")
}

fn parent_spelling(spelling: &str) -> Option<&str> {
    if let Some(container) = spelling.strip_suffix("[]") {
        return Some(container);
    }
    match spelling.rfind('.') {
        Some(dot) => Some(&spelling[..dot]),
        None => (!spelling.is_empty()).then_some(""),
    }
}

fn ancestors(spelling: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(parent_spelling(spelling), |spelling| parent_spelling(spelling))
        .take_while(|spelling| !spelling.is_empty())
}

/// The presentation of a key, or `None` when it has none. An array item or record value
/// without an entry is its container; anything under a hidden key is hidden with it.
pub fn config_presentation_for(spelling: &str) -> Option<&'static ConfigFieldPresentation> {
    if let Some(above) = ancestors(spelling)
        .filter_map(own)
        .find(|above| above.tier == Tier::Hidden)
    {
        return Some(own(spelling).unwrap_or(above));
    }
    own(spelling).or_else(|| {
        if spelling.ends_with("[]") || spelling.ends_with(".*") {
            config_presentation_for(parent_spelling(spelling)?)
        } else {
            None
        }
    })
}

/// Whether a key needs its own entry: it is not an item, a value or under a hidden key.
pub fn needs_own_config_presentation(spelling: &str) -> bool {
    !(spelling.is_empty() || spelling.ends_with("[]") || spelling.ends_with(".*"))
        && !ancestors(spelling)
            .filter_map(own)
            .any(|above| above.tier == Tier::Hidden)
}

/// The form schema with each key's own presentation on it (#1367): what the daemon sends, so a
/// client needs no table of its own. A key without an entry of its own (an array item, a record
/// value, a key under a hidden one) carries none, and is presented as the table says above.
pub fn with_config_presentation(mut shape: ConfigFieldShape) -> ConfigFieldShape {
    present(&mut shape, "", true);
    shape
}

fn present(shape: &mut ConfigFieldShape, spelling: &str, attach: bool) {
    if attach
        && !spelling.is_empty()
        && let Some(own) = own(spelling)
    {
        *shape.presentation_mut() = Some(own.wire());
    }
    match shape {
        ConfigFieldShape::Object(object) => {
            for (key, field) in &mut object.fields {
                present(field, &config_field_spelling(spelling, key), true);
            }
        }
        ConfigFieldShape::Array(array) => present(&mut array.item, &config_item_spelling(spelling), true),
        ConfigFieldShape::Record(record) => present(&mut record.value, &config_value_spelling(spelling), true),
        ConfigFieldShape::Union(union) => {
            for branch in union.branches.values_mut() {
                // A variant's fields are spelled as the union's own: branches are left out.
                if matches!(branch, ConfigFieldShape::Object(_)) {
                    present(branch, spelling, false);
                }
            }
        }
        ConfigFieldShape::Scalar(_) | ConfigFieldShape::Unsupported(_) => {}
    }
}

impl ConfigFieldShape {
    fn presentation_mut(&mut self) -> &mut Option<ConfigFieldWirePresentation> {
        match self {
            Self::Scalar(shape) => &mut shape.presentation,
            Self::Object(shape) => &mut shape.presentation,
            Self::Array(shape) => &mut shape.presentation,
            Self::Record(shape) => &mut shape.presentation,
            Self::Union(shape) => &mut shape.presentation,
            Self::Unsupported(shape) => &mut shape.presentation,
        }
    }
}
