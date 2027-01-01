/**
 * How a client presents each configuration key (#1362, #1367): a person's label, a group, a
 * tier and a line of help, keyed by schema spelling. One description shared by every client:
 * the daemon sends it on the form schema (`ConfigFieldMetadata.presentation`, protocol 2.35),
 * and a client reading an older daemon falls back to this same table.
 *
 * The spelling is the document path with every array index written `[]`, every record key `*`
 * and union branches left out, so `agents[].command`, `secrets.*.provider` and `workspace.root`
 * name a field whatever entry or variant holds it. An array item or record value with no entry
 * of its own is presented as its container; a key under a hidden key is hidden with it. Every
 * other key the daemon describes needs an entry here, and the app's presentation test fails
 * when one has none, so a new key can neither appear unlabelled nor drop out of the form.
 *
 * - `default`: drawn in the short view a first run needs.
 * - `advanced`: drawn inside its named group, collapsed until opened.
 * - `hidden`: kept in the file only. Its value survives every save, and the form names it and
 *   points to Edit YAML when the file sets it.
 */
import type { CONFIG_PRESENTATION_TIERS, ConfigFieldShape, ConfigFieldWirePresentation } from "./config.js";

export type ConfigPresentationTier = (typeof CONFIG_PRESENTATION_TIERS)[number];

export type ConfigPresentationGroup =
  | "agent-extras"
  | "workspace-extras"
  | "hosts"
  | "remotes"
  | "capabilities"
  | "credentials"
  | "concurrency"
  | "folders"
  | "work-workflows"
  | "planning"
  | "roles"
  | "rule-review"
  | "memory"
  | "internals";

export interface ConfigFieldPresentation {
  readonly label: string;
  readonly tier: ConfigPresentationTier;
  /** Where an advanced or hidden key is collected; a default key has none. */
  readonly group?: ConfigPresentationGroup;
  readonly help?: string;
  /** The file stores milliseconds; the form shows and takes seconds. */
  readonly unit?: "ms";
  /** A person's words for enum values and union variants, by value. */
  readonly choices?: Readonly<Record<string, string>>;
  /** Variants not offered as a choice unless the file already uses them. */
  readonly hiddenChoices?: readonly string[];
  /** What the add button of a list says, such as "Add agent". */
  readonly addLabel?: string;
  /** An advanced key drawn in another level's group, such as a per-agent cap under Concurrency limits (#1365). */
  readonly drawnIn?: ConfigPresentationGroup;
}

export const CONFIG_PRESENTATION_GROUPS: Readonly<Record<ConfigPresentationGroup, { readonly label: string }>> = {
  "agent-extras": { label: "More agent settings" },
  "workspace-extras": { label: "More workspace settings" },
  hosts: { label: "SSH hosts" },
  remotes: { label: "Remote daemons" },
  capabilities: { label: "Tools and skills" },
  credentials: { label: "Credentials" },
  concurrency: { label: "Concurrency limits" },
  folders: { label: "Workflow and prompt folders" },
  "work-workflows": { label: "Request and work-item workflows" },
  planning: { label: "Planning policy" },
  roles: { label: "Role overrides" },
  "rule-review": { label: "Rule review" },
  memory: { label: "Project memory" },
  internals: { label: "Internals" },
};

const hidden = (label: string, group: ConfigPresentationGroup = "internals"): ConfigFieldPresentation => ({
  label,
  tier: "hidden",
  group,
});
const advanced = (
  group: ConfigPresentationGroup,
  label: string,
  help?: string,
  extra: Partial<ConfigFieldPresentation> = {},
): ConfigFieldPresentation => ({ label, tier: "advanced", group, ...(help === undefined ? {} : { help }), ...extra });
const basic = (
  label: string,
  help?: string,
  extra: Partial<ConfigFieldPresentation> = {},
): ConfigFieldPresentation => ({
  label,
  tier: "default",
  ...(help === undefined ? {} : { help }),
  ...extra,
});

/** The four selection lists a tools-and-skills scope holds, for MCP servers and for skills. */
function scopeEntries(prefix: string, group: ConfigPresentationGroup): Record<string, ConfigFieldPresentation> {
  const entries: Record<string, ConfigFieldPresentation> = {};
  for (const [kind, noun] of [
    ["mcpServers", "MCP servers"],
    ["skills", "Skills"],
  ] as const) {
    entries[`${prefix}.${kind}`] = advanced(group, noun);
    entries[`${prefix}.${kind}.replace`] = advanced(group, `${noun}: only these`, "Replaces the inherited list.");
    entries[`${prefix}.${kind}.enable`] = advanced(group, `${noun}: turn on`);
    entries[`${prefix}.${kind}.disable`] = advanced(group, `${noun}: turn off`);
    entries[`${prefix}.${kind}.available`] = advanced(
      group,
      `${noun}: workflows may turn on`,
      "Off until a workflow or step asks for it.",
    );
  }
  return entries;
}

export const CONFIG_PRESENTATION: Readonly<Record<string, ConfigFieldPresentation>> = {
  // File only.
  version: hidden("Configuration format version"),
  storeDir: hidden("Store folder"),
  admissionRetry: hidden("Admission retry limits"),
  "admissionRetry.maxClaimsPerWorkspace": hidden("Claims per workspace"),
  "admissionRetry.maxClaimsPerPrincipal": hidden("Claims per person"),
  plugins: hidden("Plugins"),
  experimental: hidden("Experimental features", "internals"),
  humanInput: hidden("Human input mode"),
  "humanInput.mode": hidden("Mode"),
  "humanInput.option": hidden("Automatic option"),

  // Agents.
  agents: basic("Agents", "The coding agents Orrery starts. Each needs an id and a command.", {
    addLabel: "Add agent",
  }),
  "agents[].id": basic("Agent id", "How workflows and roles refer to this agent."),
  "agents[].name": basic("Display name"),
  "agents[].command": basic("Command", "The program that starts the agent, found on its host."),
  "agents[].args": basic("Arguments"),
  "agents[].roles": basic(
    "Roles",
    "The roles this agent can fill, such as planner, builder or reviewer. Role overrides under Advanced choose between agents.",
    {
      addLabel: "Add role",
    },
  ),
  "agents[].defaultModel": basic("Default model", "Used when a run chooses none. One of this agent's models."),
  "agents[].type": advanced(
    "agent-extras",
    "Agent kind",
    "A local agent process, or a remote daemon that runs the step.",
  ),
  "agents[].hostId": advanced("agent-extras", "Host", "Where this agent runs. This computer when not set."),
  "agents[].sessionMode": advanced("agent-extras", "Session", "One session for a whole run, or a fresh one per step.", {
    choices: { "per-step": "Fresh per step", "per-run": "One per run" },
  }),
  "agents[].turnTimeoutMs": advanced("agent-extras", "Turn time limit", "How long one turn may run.", { unit: "ms" }),
  "agents[].env": advanced("agent-extras", "Environment", "Variables the agent starts with."),
  "agents[].permissions": advanced("agent-extras", "Permissions"),
  "agents[].permissions.default": advanced("agent-extras", "When no rule matches"),
  "agents[].permissions.rules": advanced("agent-extras", "Permission rules"),
  "agents[].capabilities": advanced("agent-extras", "Tools and skills for this agent"),
  ...scopeEntries("agents[].capabilities", "agent-extras"),
  "agents[].models": advanced("agent-extras", "Models", "The models this agent offers.", { addLabel: "Add model" }),
  "agents[].models[].id": advanced("agent-extras", "Model id"),
  "agents[].models[].name": advanced("agent-extras", "Model name"),
  "agents[].models[].description": advanced("agent-extras", "Description"),
  "agents[].maxSessions": advanced("concurrency", "Sessions at once", "Not limited when not set.", {
    drawnIn: "concurrency",
  }),
  "agents[].profile": advanced("agent-extras", "Remote daemon", "For a delegating agent: which remote daemon runs it."),
  "agents[].workflow": advanced(
    "agent-extras",
    "Remote workflow",
    "For a delegating agent: the workflow run remotely.",
  ),
  "agents[].promptVar": advanced(
    "agent-extras",
    "Remote prompt variable",
    "For a delegating agent. prompt when not set.",
  ),
  "agents[].gitRef": advanced(
    "agent-extras",
    "Remote branch or tag",
    "For a delegating agent: refs/heads/… or refs/tags/…",
  ),
  "agents[].claudeCode": advanced("agent-extras", "Claude Code options"),
  "agents[].claudeCode.settingSources": advanced("agent-extras", "Claude Code settings files"),
  "agents[].claudeCode.sandbox": advanced("agent-extras", "Claude Code sandbox"),
  // Kept in the file only (Cal on #1710): the form offers no control for retrying a refused turn on another model.
  "agents[].claudeCode.modelFallbackOffer": hidden("Retry offer after a refusal", "agent-extras"),
  "agents[].claudeCode.maxTurns": advanced(
    "agent-extras",
    "Turn limit per session",
    "Claude Agent SDK only: Claude Code ends a session's work after this many turns. Not limited when not set.",
  ),
  "agents[].claudeCode.maxBudgetUsd": advanced(
    "agent-extras",
    "Spend limit per session (US dollars)",
    "Claude Agent SDK only: Claude Code ends the turn once its own estimate of the spend passes this. Not limited when not set.",
  ),
  "agents[].claudeCode.read": advanced(
    "agent-extras",
    "Who reads files",
    "Claude Agent SDK only: Orrery reads Claude's files itself, or Claude Code does. Claude Code when not set.",
    { choices: { native: "Claude Code", orrery: "Orrery" } },
  ),
  "agents[].claudeCode.prewarm": advanced(
    "agent-extras",
    "Spare Claude Code processes",
    "Claude Agent SDK only: how many Claude Code processes Orrery keeps started ahead of a session, up to 4. None when not set.",
  ),
  "agents[].claudeCode.fileCheckpoints": advanced(
    "agent-extras",
    "File checkpoints",
    "Claude Agent SDK only, this computer only: Claude Code keeps copies of the files it edits so a session can wind back. Off when not set.",
    { choices: { off: "Off", on: "On" } },
  ),
  "agents[].driver": advanced(
    "agent-extras",
    "Driver",
    "How Orrery talks to this agent. The ACP adapter when not set. The other two are experimental and refused until their experimental feature is turned on: the Claude Agent SDK runs on this computer or, unless this is a Windows computer, an SSH host; the Codex app-server runs on this computer only.",

    {
      choices: {
        acp: "ACP adapter",
        "claude-agent-sdk": "Claude Agent SDK (experimental)",
        "codex-app-server": "Codex app-server (experimental)",
      },
    },
  ),
  "agents[].nativeToolHook": hidden("Native tool hook", "agent-extras"),
  "agents[].codexExecGate": hidden("Codex executor gate", "agent-extras"),
  "agents[].diagnostics": hidden("Diagnostics", "agent-extras"),
  "agents[].diagnostics.toolCalls": hidden("Tool call records", "agent-extras"),
  "agents[].diagnostics.retainDays": hidden("Days kept", "agent-extras"),
  "agents[].cancelGraceMs": hidden("Cancel grace", "agent-extras"),
  // Behind experimental flags (#1237 `tailnet-hosts`, #1399 `project-memory`): kept off the form
  // until each feature graduates. The workspace's own `memory.*` keys are on it (#1407).
  "agents[].pool": hidden("Remote pool", "agent-extras"),
  "agents[].ownMemory": hidden("Agent's own memory", "agent-extras"),
  "agents[].mcpServers": hidden(
    "MCP servers listed inline (new ones go in the Tools and skills catalog)",
    "agent-extras",
  ),
  "agents[].mcpServers[].name": hidden("Name", "agent-extras"),
  "agents[].mcpServers[].command": hidden("Command", "agent-extras"),
  "agents[].mcpServers[].args": hidden("Arguments", "agent-extras"),
  "agents[].mcpServers[].env": hidden("Environment", "agent-extras"),

  // Workspace.
  workspace: basic("Where work happens", undefined, {
    choices: { local: "This folder", "git-worktree": "A worktree per work item", kepler: "Kepler task" },
    hiddenChoices: ["kepler"],
  }),
  "workspace.provider": basic("Where work happens"),
  "workspace.root": basic("Folder", "The folder agents work in. The configuration's folder when not set."),
  "workspace.repo": basic("Repository", "The git repository work items branch from."),
  "workspace.baseBranch": basic("Base branch", "Work items branch from here. main when not set."),
  "workspace.hostId": advanced("workspace-extras", "Host", "Where the workspace lives. This computer when not set."),
  "workspace.worktreeRoot": advanced("workspace-extras", "Worktree folder", "Where work-item worktrees are made."),
  "workspace.branchPrefix": advanced("workspace-extras", "Branch prefix", "orrery/ when not set."),
  "workspace.isolateRoots": advanced("workspace-extras", "Isolate worktrees", "Linux, this computer only."),
  "workspace.fetchRemote": advanced("workspace-extras", "Fetch remote", "origin when not set."),
  "workspace.allowedRefs": advanced(
    "workspace-extras",
    "Refs a delegated run may name",
    "refs/heads/… or refs/tags/…, or a prefix ending in /*. None when empty.",
  ),
  "workspace.taskDir": hidden("Kepler task folder", "workspace-extras"),

  // Hosts.
  hosts: advanced("hosts", "SSH hosts", "Computers Orrery reaches over SSH to run agents and workspaces on.", {
    addLabel: "Add SSH host",
  }),
  "hosts[].id": advanced("hosts", "Host id"),
  "hosts[].type": advanced("hosts", "Kind", undefined, { choices: { local: "This computer", ssh: "SSH host" } }),
  "hosts[].workspaceRoot": advanced("hosts", "Workspace folder"),
  "hosts[].maxSessions": advanced("concurrency", "Sessions at once", "Not limited when not set.", {
    drawnIn: "concurrency",
  }),
  "hosts[].host": advanced("hosts", "Address"),
  "hosts[].user": advanced("hosts", "User"),
  "hosts[].port": advanced("hosts", "Port"),
  "hosts[].identityFile": advanced("hosts", "Identity file"),
  "hosts[].sshArgs": advanced("hosts", "SSH options"),
  "hosts[].sshBinary": hidden("SSH program", "hosts"),
  "hosts[].remoteShell": hidden("Remote shell", "hosts"),
  "hosts[].connectTimeoutMs": hidden("Connect time limit", "hosts"),

  // Remote daemons.
  remotes: advanced("remotes", "Remote daemons", "Other Orrery daemons that delegating agents send steps to."),
  "remotes[].id": advanced("remotes", "Remote id"),
  "remotes[].name": advanced("remotes", "Name"),
  "remotes[].destination": advanced("remotes", "SSH destination"),
  "remotes[].sshPort": advanced("remotes", "SSH port"),
  "remotes[].identityFile": advanced("remotes", "Identity file"),
  "remotes[].jump": advanced("remotes", "Jump host"),
  "remotes[].jump.destination": advanced("remotes", "Jump destination"),
  "remotes[].jump.sshPort": advanced("remotes", "Jump SSH port"),
  // Tailnet binding and remote pools (#1229, #1237): incubating `tailnet-hosts`, not on the form yet.
  "remotes[].tailnet": hidden("Tailnet node", "remotes"),
  "remotes[].tailnet.node": hidden("Tailnet node id", "remotes"),
  "remotes[].tailnet.name": hidden("Tailnet node name", "remotes"),
  pools: hidden("Remote pools", "remotes"),
  "pools[].id": hidden("Pool id", "remotes"),
  "pools[].name": hidden("Pool name", "remotes"),
  "pools[].remotes": hidden("Pool members", "remotes"),
  "pools[].draining": hidden("Draining members", "remotes"),
  // Dashboard hub members (#2012): experimental `daemon-dashboard`, not on the form yet.
  dashboard: hidden("Dashboard", "remotes"),
  "dashboard.members": hidden("Dashboard hub members", "remotes"),
  // The mobile companion (#475): experimental `mobile-companion`, not on the form yet.
  mobile: hidden("Mobile companion"),
  // Project memory (#1387, #1407): experimental `project-memory`. Shown, in a group of its own that
  // starts closed like every advanced one, because the Memory surface sends a person here.
  memory: advanced(
    "memory",
    "Project memory",
    "Experimental. Used only while the project-memory feature is on in this daemon.",
  ),
  "memory.privateEntries": advanced(
    "memory",
    "Private notes in sessions",
    "Agent sessions here may be told notes marked private. Off, they are told shareable notes only.",
  ),
  "memory.repo": advanced(
    "memory",
    "Repository",
    "The remote that names this repository, for notes that apply to it. Without one, no note is kept for a repository here.",
  ),
  "memory.briefTokens": advanced(
    "memory",
    "Brief size",
    "The most a step is told from memory, in tokens, pinned notes included.",
  ),
  "memory.search": advanced("memory", "Search during a step", "Agents may search memory while they work."),
  "memory.marks": advanced("memory", "Marks and proposals", "Agents may mark what matters and propose notes."),
  "memory.learningPaused": advanced(
    "memory",
    "Pause learning",
    "Nothing new is learned or made active on its own. What memory holds is still used.",
  ),
  "memory.admission": advanced(
    "memory",
    "Learned notes",
    "ask: a person accepts each one. auto: a note its owner said word for word in two different actions becomes active on its own, and can be undone.",
  ),
  "memory.consolidate": advanced("memory", "Learning from finished requests"),
  "memory.consolidate.enabled": advanced(
    "memory",
    "Learn from finished requests",
    "After a request ends, an agent reads its record and proposes notes. It spends an agent turn per request.",
  ),
  "memory.consolidate.workflow": advanced("memory", "Learning workflow"),
  "memory.consolidate.agent": advanced("memory", "Learning agent", "The configured reviewer when not set."),
  "memory.consolidate.model": advanced("memory", "Learning model"),
  "memory.consolidate.evidenceChars": advanced(
    "memory",
    "Record size",
    "The most of a request's record the agent is shown, in characters. It does not limit what the turn costs.",
  ),
  "memory.consolidate.maxBudgetUsd": advanced(
    "memory",
    "Spend cap per request",
    "In US dollars. Needs an agent on the Claude Agent SDK; any other agent is refused. No cap when not set.",
  ),
  "memory.promotion": advanced("memory", "Pinning and fading"),
  "memory.promotion.pinKinds": advanced(
    "memory",
    "Kinds pinned without asking",
    "Empty: Orrery only suggests a pin and a person decides.",
  ),
  "memory.promotion.pinConfirmations": advanced("memory", "Confirmations before a pin"),
  "memory.promotion.pinReads": advanced("memory", "Reads before a pin"),
  "memory.promotion.fadeDays": advanced(
    "memory",
    "Days before a note fades",
    "A learned note nobody confirmed and nothing read for this many days is marked stale.",
  ),
  // Feedback triggers (#1852): experimental `feedback-triggers`, not on the form yet.
  feedbackTriggers: hidden("Feedback triggers"),
  "feedbackTriggers.verifyIsolation": hidden("Sealed verify"),
  "feedbackTriggers.verifyIsolation.toolchain": hidden("Verify toolchain directories"),
  "feedbackTriggers.verifyIsolation.scratch": hidden("Verify scratch directories"),
  // Peer collaboration (#373, ADR 0013): experimental `peer-collaboration`, not on the form yet.
  collaboration: hidden("Peer collaboration"),
  "collaboration.groups": hidden("Collaboration groups"),
  "collaboration.limits": hidden("Collaboration limits"),
  "collaboration.limits.ttlMs": hidden("Message lifetime"),
  "collaboration.limits.maxBodyBytes": hidden("Message size"),
  "collaboration.limits.maxArtifactRefs": hidden("Artifacts per message"),
  "collaboration.limits.mailboxDepth": hidden("Messages waiting per recipient"),
  "collaboration.limits.sendsPerMinute": hidden("Messages sent per minute"),
  "collaboration.limits.maxFanOut": hidden("Recipients per message"),
  "collaboration.limits.maxDeliveryAttempts": hidden("Delivery attempts"),
  "collaboration.limits.maxMessagesPerScope": hidden("Messages per run"),
  "collaboration.limits.claimTtlMs": hidden("Unconfirmed delivery lifetime"),
  "collaboration.limits.idempotencyRetentionMs": hidden("Duplicate check window"),
  "collaboration.limits.inboxWaitDefaultMs": hidden("Inbox wait"),
  "collaboration.limits.inboxWaitMaxMs": hidden("Longest inbox wait"),
  "collaboration.limits.maxBatchMessages": hidden("Messages per read"),
  "collaboration.limits.maxBatchBytes": hidden("Bytes per read"),
  "collaboration.limits.inboxTurns": hidden("Extra inbox turns"),
  "collaboration.limits.steersPerStep": hidden("Steers per step"),
  "collaboration.limits.steersPerMinute": hidden("Steers per minute"),
  // Coordinator agent (#1881): incubating `coordinator`, not on the form yet.
  coordinator: hidden("Coordinator"),
  "coordinator.agent": hidden("Coordinator agent"),
  "coordinator.maxLiveSessions": hidden("Live coordinator sessions"),
  "coordinator.idleCloseMinutes": hidden("Minutes idle before closing"),
  "coordinator.summaryAfterChars": hidden("Characters before a summary"),
  "coordinator.retentionDays": hidden("Days closed threads are kept"),
  "coordinator.actionExpiryMinutes": hidden("Minutes before an action expires"),
  "coordinator.approvals": hidden("Coordinator approvals"),
  "coordinator.approvals.read": hidden("Read tools"),
  "coordinator.approvals.message": hidden("Messaging tools"),
  "coordinator.approvals.mutate": hidden("Changing tools"),
  "coordinator.approvals.run": hidden("Run tools"),
  "coordinator.linkedDaemons": hidden("Linked daemons"),
  "coordinator.mandates": hidden("Coordinator mandates"),
  "coordinator.mandates.maxActions": hidden("Most actions one mandate covers"),
  "coordinator.mandates.maxHours": hidden("Longest a mandate lasts, in hours"),
  "coordinator.oneOffMaxTurns": hidden("Turn limit of a one-off workflow"),
  // Hooks (#1933): experimental `hooks`, not on the form yet.
  hooks: hidden("Hooks"),
  "hooks.sources": hidden("Hook sources"),
  "hooks.limits": hidden("Hook limits"),
  "hooks.limits.maxConcurrent": hidden("Hook processes at once"),
  "hooks.limits.queuePerHook": hidden("Pending deliveries per hook"),
  "hooks.limits.retainDays": hidden("Days hook records are kept"),
  "hooks.http": hidden("Hook web requests"),
  "hooks.http.allowedUrls": hidden("Allowed hook addresses"),
  "hooks.list": hidden("Daemon hooks"),
  "remotes[].jump.identityFile": advanced("remotes", "Jump identity file"),
  "remotes[].remotePort": advanced("remotes", "Daemon port"),
  "remotes[].serverCommand": advanced("remotes", "Daemon command"),
  "remotes[].serverConfig": advanced("remotes", "Daemon configuration"),
  "remotes[].credentialFile": advanced("remotes", "Credential file"),

  // Tools and skills catalog.
  capabilities: advanced("capabilities", "Tools and skills", "MCP servers and skills agents may be given."),
  "capabilities.mcpServers": advanced("capabilities", "MCP server catalog"),
  "capabilities.mcpServers.*.command": advanced("capabilities", "Command"),
  "capabilities.mcpServers.*.args": advanced("capabilities", "Arguments"),
  "capabilities.mcpServers.*.env": advanced("capabilities", "Environment"),
  "capabilities.skills": advanced("capabilities", "Skill catalog"),
  "capabilities.skills.*.path": advanced("capabilities", "Folder"),
  "capabilities.skills.*.version": advanced("capabilities", "Version"),
  "capabilities.skills.*.description": advanced("capabilities", "Description"),
  "capabilities.skills.*.digest": hidden("Digest", "capabilities"),
  "capabilities.workspace": advanced("capabilities", "Every agent starts with"),
  ...scopeEntries("capabilities.workspace", "capabilities"),

  // Credentials.
  secrets: advanced("credentials", "Credentials", "Where each credential lives. Values are never stored here."),
  "secrets.*": advanced("credentials", "Credential", undefined, {
    choices: { env: "Environment variable", file: "File" },
  }),
  "secrets.*.provider": advanced("credentials", "Kind"),
  "secrets.*.host": advanced("credentials", "Host"),
  "secrets.*.description": advanced("credentials", "Description"),
  "secrets.*.destination": advanced("credentials", "Sent to"),
  "secrets.*.purpose": advanced("credentials", "Used for", undefined, {
    choices: {
      "review-judge": "Review judge",
      "feedback-source": "Feedback trigger: read",
      "feedback-publisher": "Feedback trigger: publish",
      "tracker-source": "Issue tracker: read",
    },
  }),
  "secrets.*.name": advanced("credentials", "Variable name"),
  "secrets.*.path": advanced("credentials", "File"),

  // Concurrency.
  limits: advanced(
    "concurrency",
    "Daemon limits",
    "Per-agent and per-host caps are below. How many work items run at once is under Planning policy.",
  ),
  "limits.maxAgentSessions": advanced(
    "concurrency",
    "Agent sessions at once",
    "Across every run. Not limited when not set.",
  ),
  "limits.agentSlotWaitMs": advanced("concurrency", "Wait for a free slot", "No limit when not set.", { unit: "ms" }),

  // Folders.
  workflows: advanced("folders", "Workflow files", "Patterns, relative to the configuration file.", {
    addLabel: "Add workflow pattern",
  }),
  templates: advanced("folders", "Prompt files", "Patterns, relative to the configuration file.", {
    addLabel: "Add prompt pattern",
  }),

  // Request and work-item workflows.
  program: advanced("work-workflows", "Workflows"),
  "program.workflow": advanced("work-workflows", "Request workflow", "Takes a request and splits it into work items."),
  "program.itemWorkflow": advanced("work-workflows", "Work-item workflow", "Runs once for each work item."),

  // Planning.
  planning: advanced("planning", "Planning"),
  "planning.plan": advanced("planning", "Default plan key"),
  "planning.planName": advanced("planning", "Default plan name"),
  "planning.policy": advanced("planning", "Policy"),
  "planning.policy.strategy": advanced("planning", "Strategy"),
  "planning.policy.weights": advanced("planning", "Weights"),
  "planning.policy.weights.criticalPath": advanced("planning", "Critical path"),
  "planning.policy.weights.dependents": advanced("planning", "Dependents"),
  "planning.policy.weights.risk": advanced("planning", "Risk"),
  "planning.policy.weights.mitigation": advanced("planning", "Mitigation"),
  "planning.policy.weights.priority": advanced("planning", "Priority"),
  "planning.policy.weights.age": advanced("planning", "Age"),
  "planning.policy.concurrency": advanced("planning", "Work items at once"),
  "planning.policy.riskAppetite": advanced("planning", "Risk appetite"),
  "planning.policy.holdAboveAppetite": advanced("planning", "Hold above appetite"),
  "planning.policy.mitigateFirst": advanced("planning", "Mitigate first"),
  "planning.policy.orderSoftDependencies": advanced("planning", "Order soft dependencies"),
  "planning.riskMatrix": advanced("planning", "Risk matrix"),
  "planning.riskMatrix.scale": advanced("planning", "Scale"),
  "planning.riskMatrix.thresholds": advanced("planning", "Thresholds"),
  "planning.riskMatrix.thresholds.medium": advanced("planning", "Medium"),
  "planning.riskMatrix.thresholds.high": advanced("planning", "High"),
  "planning.riskMatrix.thresholds.critical": advanced("planning", "Critical"),

  // Roles.
  roles: advanced("roles", "Role overrides"),

  // Rule review.
  review: advanced("rule-review", "Review"),
  "review.plainRules": advanced("rule-review", "Plain-language rules"),
  "review.plainRules.judge": advanced("rule-review", "Judge"),
  "review.plainRules.enabled": advanced("rule-review", "Automatic decisions"),
  "review.plainRules.experimental": hidden("Experimental kinds", "rule-review"),
  "review.plainRules.experimental.kinds": hidden("Kinds", "rule-review"),
  "review.plainRules.experimental.kinds.edits": hidden("Edits", "rule-review"),
  "review.plainRules.experimental.kinds.mcpCalls": hidden("MCP calls", "rule-review"),
  "review.plainRules.experimental.kinds.commands": hidden("Commands", "rule-review"),
};

/** The spelling of a child: an object field or union variant field, an array item, a record value. */
export function configChildSpelling(parent: string, kind: "field" | "item" | "value", key = ""): string {
  if (kind === "item") return `${parent}[]`;
  if (kind === "value") return parent === "" ? "*" : `${parent}.*`;
  return parent === "" ? key : `${parent}.${key}`;
}

const parentSpelling = (spelling: string): string | undefined => {
  if (spelling.endsWith("[]")) return spelling.slice(0, -2);
  const dot = spelling.lastIndexOf(".");
  return dot < 0 ? (spelling === "" ? undefined : "") : spelling.slice(0, dot);
};

/**
 * The presentation of a key, or `undefined` when it has none. An array item or record value
 * without an entry is its container; anything under a hidden key is hidden with it.
 */
export function configPresentationFor<Entry extends Pick<ConfigFieldPresentation, "tier"> = ConfigFieldPresentation>(
  spelling: string,
  table: Readonly<Record<string, Entry>> = CONFIG_PRESENTATION as unknown as Readonly<Record<string, Entry>>,
): Entry | undefined {
  for (let ancestor = parentSpelling(spelling); ancestor; ancestor = parentSpelling(ancestor)) {
    const above = table[ancestor];
    if (above?.tier === "hidden") return table[spelling] ?? above;
  }
  const own = table[spelling];
  if (own) return own;
  if (spelling.endsWith("[]") || spelling.endsWith(".*")) {
    const container = parentSpelling(spelling);
    return container === undefined ? undefined : configPresentationFor(container, table);
  }
  return undefined;
}

/** Whether a key needs its own entry: it is not an item, a value or under a hidden key. */
export function needsOwnConfigPresentation(
  spelling: string,
  table: Readonly<Record<string, Pick<ConfigFieldPresentation, "tier">>> = CONFIG_PRESENTATION,
): boolean {
  if (spelling === "" || spelling.endsWith("[]") || spelling.endsWith(".*")) return false;
  for (let ancestor = parentSpelling(spelling); ancestor; ancestor = parentSpelling(ancestor))
    if (table[ancestor]?.tier === "hidden") return false;
  return true;
}

/** The presentation the daemon sends on a node: the shared fields, without client hints. */
export function wirePresentation(entry: ConfigFieldPresentation): ConfigFieldWirePresentation {
  return {
    label: entry.label,
    tier: entry.tier,
    ...(entry.group === undefined ? {} : { group: entry.group }),
    ...(entry.help === undefined ? {} : { help: entry.help }),
  };
}

/**
 * The form schema with each key's own presentation on it (#1367): what the daemon sends, so a
 * client needs no table of its own. A key without an entry of its own (an array item, a record
 * value, a key under a hidden one) carries none, and is presented as the table says above.
 */
export function withConfigPresentation(
  shape: ConfigFieldShape,
  spelling = "",
  table: Readonly<Record<string, ConfigFieldPresentation>> = CONFIG_PRESENTATION,
  attach = true,
): ConfigFieldShape {
  const own = spelling === "" || !attach ? undefined : table[spelling];
  const node = own === undefined ? shape : { ...shape, presentation: wirePresentation(own) };
  switch (node.kind) {
    case "object":
      return {
        ...node,
        fields: Object.fromEntries(
          Object.entries(node.fields).map(([key, field]) => [
            key,
            withConfigPresentation(field, configChildSpelling(spelling, "field", key), table),
          ]),
        ),
      };
    case "array":
      return { ...node, item: withConfigPresentation(node.item, configChildSpelling(spelling, "item"), table) };
    case "record":
      return { ...node, value: withConfigPresentation(node.value, configChildSpelling(spelling, "value"), table) };
    case "union":
      return {
        ...node,
        branches: Object.fromEntries(
          Object.entries(node.branches).map(([name, branch]) => [
            name,
            // A variant's fields are spelled as the union's own: branches are left out.
            branch.kind === "object" ? withConfigPresentation(branch, spelling, table, false) : branch,
          ]),
        ),
      };
    default:
      return node;
  }
}
