/**
 * Agent and host configuration.
 *
 * A Host is *where* an agent process runs (this machine, or another machine
 * reached over SSH). An Agent is *what* runs there: any ACP-speaking binary
 * such as `claude-code-acp`, `codex acp`, `gemini --acp`, `opencode acp`.
 */
import { z } from "zod";
import { AuthorityCapabilityScopeSchema } from "./capabilities.js";
import { EnvSchema } from "./secrets.js";
import { AgentDiagnosticsSchema } from "./tool-telemetry.js";
import { AgentOwnMemoryModeSchema } from "./agent-own-memory.js";
import { isRootPath, isWidePathPrefix, titlePatternNamesSomething } from "./wide-permission-rule.js";
import {
  mcpToolTitle,
  neutralPart,
  parseCommand,
  parseCommandPattern,
  quoteWord,
  type McpToolClaim,
} from "./command-words.js";

// Scoped capabilities (#335) belong with the agent model they select for.
export * from "./capabilities.js";
// Secret references (#336) fill the env maps below.
export * from "./secrets.js";

export const LOCAL_HOST_ID = "local";

export const SshHostSchema = z.object({
  id: z.string().min(1),
  type: z.literal("ssh"),
  host: z.string().min(1),
  user: z.string().optional(),
  port: z.number().int().positive().optional(),
  identityFile: z.string().optional(),
  /** Extra `ssh` CLI arguments, e.g. ["-o", "ProxyJump=bastion"]. */
  sshArgs: z.array(z.string()).default([]),
  /** Path to the ssh binary. */
  sshBinary: z.string().default("ssh"),
  /** Shell used to run the remote agent command (login shell so PATH/nvm etc. resolve). */
  remoteShell: z.string().default("bash -lc"),
  /** Root directory on the remote machine under which workspaces live. */
  workspaceRoot: z.string().optional(),
  connectTimeoutMs: z.number().int().positive().default(20_000),
  /**
   * At most this many agent sessions open on this host at once (#873). Absent means
   * unlimited, which is the default: nothing is derived from the machine.
   */
  maxSessions: z.number().int().positive().optional(),
});
export type SshHost = z.infer<typeof SshHostSchema>;

export const LocalHostSchema = z.object({
  id: z.string().min(1),
  type: z.literal("local"),
  workspaceRoot: z.string().optional(),
  /**
   * At most this many agent sessions open on this host at once (#873). Absent means
   * unlimited, which is the default: nothing is derived from the machine.
   */
  maxSessions: z.number().int().positive().optional(),
});
export type LocalHost = z.infer<typeof LocalHostSchema>;

export const HostSpecSchema = z.discriminatedUnion("type", [LocalHostSchema, SshHostSchema]);
export type HostSpec = z.infer<typeof HostSpecSchema>;

/**
 * Another Orrery daemon this one may delegate steps to (#883), as the config's `remotes[]`. The
 * connection fields are the desktop app's SSH profile fields (#874): typed fields only, no
 * free-form ssh options and no ssh config file. They are checked against the shared
 * `ConnectionProfileSchema` (`@orrery/protocol/remote-access`) when the daemon loads the config,
 * which stays their one definition; here they are only typed.
 */
const RemoteHopSchema = z
  .object({
    /** `user@host` or `host`. */
    destination: z.string().min(1),
    sshPort: z.number().int().min(1).max(65535).optional(),
    /** A private key file, as an absolute path. Absent: the keys the SSH agent offers. */
    identityFile: z.string().min(1).optional(),
  })
  .strict();
export const RemoteDaemonSpecSchema = RemoteHopSchema.extend({
  id: z.string().regex(/^[a-z0-9][a-z0-9-]{0,62}$/, "use lowercase letters, digits and dashes"),
  name: z.string().min(1).optional(),
  jump: RemoteHopSchema.optional(),
  /** The daemon's port on the remote loopback. Default 6722. */
  remotePort: z.number().int().min(1).max(65535).optional(),
  /** The server's Orrery CLI, a command name or an absolute path. Omitted: `orrery`, as configs
   * before 0.8.1 meant it; desktop installs provide `orrery`, so name it (#1207). */
  serverCommand: z.string().min(1).optional(),
  /** The remote daemon's workspace config, as an absolute path on the server. */
  serverConfig: z.string().min(1).optional(),
  /**
   * The file holding the bearer credential the remote daemon issued for this daemon
   * (`orrery auth issue … --json` there), relative to the config file. Default
   * `auth/remotes/<id>.token` beside the config. It is read at each session open, never logged,
   * and must not be readable by other users.
   */
  credentialFile: z.string().min(1).optional(),
  /**
   * Bound to a node on this computer's tailnet (#1229, experimental flag `tailnet-hosts`): ssh
   * dials that node's current Tailscale address, looked up from its stable node ID at each
   * connect, instead of `destination`'s host (whose user is still used). A node that is gone,
   * replaced or offline fails closed; it never falls back to the typed host. `name` is the
   * MagicDNS name it had when bound, kept only to explain a refusal (default: `destination`'s
   * host). Never with `jump`. Binding a remote, or binding it to another node, changes its
   * route, so it is enrolled again.
   */
  tailnet: z
    .object({
      node: z.string().regex(/^[A-Za-z0-9_-]{1,64}$/, "a Tailscale stable node ID"),
      name: z.string().min(1).optional(),
    })
    .strict()
    .optional(),
}).strict();
export type RemoteDaemonSpec = z.infer<typeof RemoteDaemonSpecSchema>;

/**
 * A named group of `remotes[]` that `type: orrery-daemon` agents can target with `pool:` instead
 * of one `profile:` (#1237, experimental flag `tailnet-hosts`), so adding a daemon host adds
 * capacity without rewiring agents. Each member is a `remotes[].id`, enrolled as usual.
 */
export const RemotePoolSpecSchema = z
  .object({
    id: z.string().regex(/^[a-z0-9][a-z0-9-]{0,62}$/, "use lowercase letters, digits and dashes"),
    name: z.string().min(1).optional(),
    /** The `remotes[].id` of each member, in the order they are tried. */
    remotes: z.array(z.string().min(1)).min(1),
    /**
     * Members being drained before they leave the pool: each a `remotes` entry here. A
     * draining member is given no new step; a step already bound to it (running, or a retry
     * its delegation receipt sends back there) still goes to it, so it can finish. Kept as a
     * list beside `remotes` rather than a member object so `remotes` stays plain ids.
     */
    draining: z.array(z.string().min(1)).optional(),
  })
  .strict();
export type RemotePoolSpec = z.infer<typeof RemotePoolSpecSchema>;

/** ACP tool kinds, mirrored here so policies do not depend on the SDK types. */
export const ToolKindSchema = z.enum([
  "read",
  "edit",
  "delete",
  "move",
  "search",
  "execute",
  "think",
  "fetch",
  "switch_mode",
  "other",
]);
export type ToolKind = z.infer<typeof ToolKindSchema>;

export const PermissionDecisionSchema = z.enum(["allow", "deny", "ask"]);
export type PermissionDecision = z.infer<typeof PermissionDecisionSchema>;

export const PermissionRuleSchema = z.object({
  match: z.object({
    kind: ToolKindSchema.optional(),
    /** Regular expression tested against the tool call title. */
    titlePattern: z.string().optional(),
    /**
     * One exact tool call location path. A relative path is resolved against the run's
     * workspace, which is what makes a rule survive a fresh git worktree at a new absolute
     * path. This is the only path form Orrery writes itself: a request to touch one file
     * justifies a grant for that file and for nothing beside it. A call that names several
     * files is allowed only when each of them is; a deny or an ask holds when any of them matches.
     */
    path: z.string().optional(),
    /** Glob-ish prefix of a tool call location path, each of a call's paths as for `path`. Hand-written only. */
    pathPrefix: z.string().optional(),
    /**
     * Where the tool call's locations are, relative to the run's workspace — the one match
     * that needs no path written down, because the path it is about is the run's own.
     *
     * - `workspace`: the call has at least one location and *every* location resolves
     *   inside `Run.workspace.cwd`. A move out of the workspace is therefore not "in" it.
     * - `outside-workspace`: at least one location does not. An absolute path when the
     *   workspace is unknown counts as outside — the safe reading of "cannot tell".
     *
     * A call with no locations at all (`execute`, mostly: its command text is the title and
     * its location is only the directory it runs in) matches neither, and falls through to
     * the policy `default`. That is deliberate: a shell command is not a place.
     */
    scope: z.enum(["workspace", "outside-workspace"]).optional(),
    /**
     * A shell command by its words (#702), such as `npm *` or `git push`; a final bare `*` is
     * "and any further words". Only an `execute` call has one. It can `deny` or `ask`, never
     * `allow` (`COMMAND_ALLOW_REFUSED`), and it matches leniently, so `git push` also catches
     * `git -C repo push`. See `command-words.ts`.
     */
    command: z
      .string()
      .refine((c) => parseCommandPattern(c) !== undefined, {
        message: "a command rule names a program, then words, with `*` only as the last word",
      })
      .optional(),
  }),
  decision: PermissionDecisionSchema,
});
export type PermissionRule = z.infer<typeof PermissionRuleSchema>;

/** Longest criterion a judged rule may carry, in characters. */
export const JUDGED_CRITERION_MAX = 2_048;

/**
 * A plain-language rule (#702, judged by #701): a deterministic `match` gate and a `judge`
 * criterion in place of a fixed `decision`. A judge decides whether the criterion covers a
 * call the match holds for, and the only thing it can do is allow that one call once; on any
 * other answer the next rule, or the default, decides. It never denies, and it is never asked
 * when any `deny` or `ask` rule anywhere in the policy matches the call, or when the call is
 * outside the safe envelope (`plain-language-rules.md` in `docs/preparation/review-judge-701`).
 *
 * Hand-written in `agents[].permissions.rules`, or saved by the app in a version-4 sidecar
 * (`SidecarJudgedPermissionRuleSchema`, #701). A release that does not know `judge` refuses
 * the rule (no `decision`) rather than reading it as something else.
 */
/** A judged rule's `judge`: the criterion, trimmed and bounded (#702). */
const JudgeCriterionSchema = z.strictObject({
  criterion: z
    .string()
    .trim()
    .min(1, { message: "a judged rule needs a criterion" })
    .max(JUDGED_CRITERION_MAX, { message: `a criterion is at most ${JUDGED_CRITERION_MAX} characters` }),
});

/**
 * The relayed MCP tool a judged rule is about (#701 experimental `mcpCalls` class): the server and
 * tool as Orrery's relay names them, matched as exact identifiers rather than through the display
 * title, and the top-level argument names the judge may see. Arguments not listed are never sent.
 */
export const JudgedMcpToolSchema = z.strictObject({
  server: z.string().min(1).max(128),
  tool: z.string().min(1).max(128),
  arguments: z.array(z.string().min(1).max(128)).max(32).optional(),
});
export type JudgedMcpTool = z.infer<typeof JudgedMcpToolSchema>;

/** Longest host name a judged network rule may list (DNS's own limit). */
export const JUDGED_NETWORK_HOST_MAX = 253;

/**
 * The network access a judged rule is about (#1184 / #1150, experimental `networkHosts` class): one host an agent
 * asks to reach, as Orrery's own facts about the ask (host and protocol), never a URL path or the command around it.
 * `hosts`, when given, is an exact allow-list of host names the judge may be asked about at all; a host outside
 * it is never sent. A covered verdict allows that one access once, never a standing host grant.
 */
export const JudgedNetworkSchema = z.strictObject({
  hosts: z
    .array(
      z
        .string()
        .min(1)
        .max(JUDGED_NETWORK_HOST_MAX)
        .regex(/^[A-Za-z0-9.:[\]-]+$/, { message: "a host is a bare host name or address, without scheme or path" }),
    )
    .min(1)
    .max(64)
    .optional(),
});
export type JudgedNetwork = z.infer<typeof JudgedNetworkSchema>;

/**
 * What an advice-only judged rule is about (#1151, #1152, experimental advice kinds): the judge is
 * asked for a recommendation on that kind of ask, shown to the person or recorded in the run, and
 * never allows, answers or blocks anything. Its `match` is empty.
 *
 * - `outsidePaths`: an agent's ask to reach a path outside the workspace;
 * - `plans`: an agent's plan, put to a person for approval, beside the step's task;
 * - `elicitations`: a form or sign-in page an MCP server asks a person for;
 * - `incomingPrompts`: a prompt a run received from elsewhere (delegation, Orrery's ACP facade).
 */
export const JUDGED_ADVICE_KINDS = ["outsidePaths", "plans", "elicitations", "incomingPrompts"] as const;
export type JudgedAdviceKind = (typeof JUDGED_ADVICE_KINDS)[number];
/** The judge class (and so wire format and disclosure grant) for each advice kind. */
export const JUDGED_ADVICE_CLASSES = Object.freeze({
  outsidePaths: "outsidePath",
  plans: "plan",
  elicitations: "elicitation",
  incomingPrompts: "prompt",
} as const) satisfies Readonly<Record<JudgedAdviceKind, string>>;
export type JudgedAdviceClass = (typeof JUDGED_ADVICE_CLASSES)[JudgedAdviceKind];

export const JudgedPermissionRuleSchema = z
  .strictObject({
    match: PermissionRuleSchema.shape.match,
    judge: JudgeCriterionSchema,
    mcp: JudgedMcpToolSchema.optional(),
    network: JudgedNetworkSchema.optional(),
    advice: z.enum(JUDGED_ADVICE_KINDS).optional(),
  })
  .refine((rule) => rule.match.command === undefined, {
    // Commands need verified effect evidence before a judge may allow one (#703).
    message: "a judged rule cannot match a command yet: write a typed deny or ask rule instead",
    path: ["match", "command"],
  })
  .refine(
    (rule) =>
      rule.mcp === undefined ||
      Object.entries(rule.match).every(([k, v]) => v === undefined || (k === "kind" && v === "other")),
    {
      // The tool is named by `mcp`; a path, title or scope would only be the agent's words.
      message: "a judged MCP rule names its server and tool in `mcp`, and its match is empty or { kind: other }",
      path: ["match"],
    },
  )
  .refine((rule) => rule.advice === undefined || (rule.mcp === undefined && rule.network === undefined), {
    message: "an advice rule is about one kind of ask, not an MCP tool or network access",
    path: ["advice"],
  })
  .refine((rule) => rule.advice === undefined || Object.values(rule.match).every((v) => v === undefined), {
    // The ask is described by Orrery, not matched by the agent's title or path.
    message: "an advice rule's match is empty: what it is about is `advice`",
    path: ["match"],
  })
  .refine((rule) => rule.network === undefined || rule.mcp === undefined, {
    message: "a judged rule is about an MCP tool or network access, not both",
    path: ["network"],
  })
  .refine(
    (rule) =>
      rule.network === undefined ||
      Object.entries(rule.match).every(([k, v]) => v === undefined || (k === "kind" && v === "fetch")),
    {
      // The host is Orrery's fact about the ask; a path, title or scope would only be the agent's words.
      message: "a judged network rule's match is empty or { kind: fetch }: the host is judged from `network`",
      path: ["match"],
    },
  );
export type JudgedPermissionRule = z.infer<typeof JudgedPermissionRuleSchema>;

/** A configured rule: a typed one, or a judged one. */
export type ConfiguredPermissionRule = PermissionRule | JudgedPermissionRule;

/** Whether a configured rule is judged (#702). */
export function isJudgedPermissionRule(rule: ConfiguredPermissionRule): rule is JudgedPermissionRule {
  return "judge" in rule && rule.judge !== undefined;
}

/**
 * A configured rule as the config parses it: a typed rule that names no `judge`, or a judged
 * rule that names no `decision`. A rule with both is refused rather than read as either.
 */
const ConfiguredPermissionRuleSchema = z.union([
  PermissionRuleSchema.extend({
    judge: z.undefined({ error: "a rule has a `decision` or a `judge`, not both" }).optional(),
  }),
  JudgedPermissionRuleSchema,
]);

/**
 * What an agent may do when nobody said — the policy for an agent with no `permissions:`
 * block, or one that leaves `default:` unset (#140).
 *
 * It is `ask` for everything except reading, searching and changing files inside the run's
 * own workspace. In particular `execute` is `ask`: Orrery sees a shell command only as the
 * permission title (the agents that matter run commands in their own process rather than
 * through ACP's `terminal`), so there is nothing to scope it by, and an unattended agent
 * that may run any command may do anything at all. Reads outside the workspace are `ask`
 * for the reason #140 was filed: a planning agent handed a thin work item went looking in a
 * sibling checkout and found one, and nothing in a `default: allow` policy could tell that
 * read from a read of a file it was sent to edit.
 *
 * **This applies to every agent that declares no policy, not only to unattended runs.** A
 * policy that depended on how the run was launched would mean the same config behaved two
 * ways, and the interesting cases (what may this agent touch) would be the ones you could
 * not reason about from the config alone. The opt-out is one line and it is explicit:
 * `permissions: { default: allow }` in `orrery.config.yaml` restores the old behaviour for
 * that agent, and is the right thing for a sandbox.
 *
 * These are *rules*, not a special case in the evaluator, and they are the **last** layer:
 * `effectivePermissionPolicy` appends them after the configured rules *and* after the
 * `orrery.permissions.json` sidecar, which is what ADR 0009's "configuration first, then the
 * sidecar" requires. A configured `deny` beats them; so does a sidecar `deny`, which is the
 * point — until #140 these were folded into the parsed config by `PermissionPolicySchema`, so
 * a default `allow` on an in-workspace edit was matched before the sidecar ever got a turn
 * and a written `reject_always` could not take effect.
 *
 * **They apply only when the config left `default:` unset.** Writing `default:` at all — and
 * `default: ask` just as much as `default: allow` — is somebody saying what this agent's
 * fallthrough is, and these rules are the *answer to a question nobody asked*. Somebody who
 * wrote `permissions: { default: ask }` with no rules asked for everything to be asked, and
 * quietly allowing in-workspace edits on top of that would be this file deciding it knew
 * better. So an explicit `default` opts out of the whole of it, `permissions:` present with
 * no `default:` does not, and `defaultRulesApply` is the one place that is decided.
 */
export const DEFAULT_PERMISSION_POLICY: PermissionPolicy = {
  default: "ask",
  rules: [
    { match: { kind: "read", scope: "workspace" }, decision: "allow" },
    { match: { kind: "search", scope: "workspace" }, decision: "allow" },
    { match: { kind: "edit", scope: "workspace" }, decision: "allow" },
    { match: { kind: "delete", scope: "workspace" }, decision: "allow" },
    { match: { kind: "move", scope: "workspace" }, decision: "allow" },
    // Thinking touches nothing and asking about it teaches people to click through prompts.
    { match: { kind: "think" }, decision: "allow" },
  ],
};

/**
 * Governs `session/request_permission` calls from an agent. "ask" is routed to
 * the HumanInputPort (or, in ACP-facade mode, forwarded to the upstream client).
 *
 * This is the *configured* half and nothing else: `rules` is exactly what the file says, in
 * the order the file says it. `DEFAULT_PERMISSION_POLICY`'s rules are **not** folded in here
 * (#140) — they are the last layer, appended by `effectivePermissionPolicy`, so that a
 * sidecar `deny` still outranks a default `allow`. Injecting them here also meant anything
 * that re-serialises a parsed `AgentSpec` (`orrery demo`'s generated config, `config.get`'s
 * per-rule provenance) reported rules nobody had written as if they had been.
 *
 * **`default` stays optional through parsing, and that absence is load-bearing.** It is the
 * difference between "nobody said" and "somebody said `ask`", which decides whether the
 * default rules apply at all. Resolving it to `"ask"` here would erase the distinction at
 * the only moment it is still knowable, so it is resolved at evaluation instead, by
 * `effectivePermissionPolicy`.
 */
export const PermissionPolicySchema = z
  .object({
    default: PermissionDecisionSchema.optional(),
    rules: z
      .array(ConfiguredPermissionRuleSchema)
      .superRefine((rules, ctx) => {
        rules.forEach((rule, i) => {
          if (!isJudgedPermissionRule(rule) && rule.decision === "allow" && rule.match.command !== undefined)
            ctx.addIssue({
              code: "custom",
              path: [i, "match", "command"],
              message: COMMAND_ALLOW_REFUSED,
            });
        });
      })
      .default([]),
  })
  .superRefine((policy, ctx) => {
    // A policy that restricts commands by their words cannot also allow commands some other
    // way: a legacy allow would win ahead of a restriction, or approve a command whose words
    // were never seen (#702 review). Evaluation enforces the same (`unverifiedExecuteAllowed`);
    // refusing here tells the person what to change.
    if (!policy.rules.some((rule) => rule.match.command !== undefined)) return;
    if (policy.default === "allow")
      ctx.addIssue({ code: "custom", path: ["default"], message: COMMAND_POLICY_PERMISSIVE });
    policy.rules.forEach((rule, i) => {
      if (isJudgedPermissionRule(rule)) return;
      if (rule.decision === "allow" && (rule.match.kind === undefined || rule.match.kind === "execute"))
        ctx.addIssue({ code: "custom", path: ["rules", i], message: COMMAND_POLICY_PERMISSIVE });
    });
  });

/**
 * Why a policy with `command` rules refuses `default: allow` and any allow that can match a
 * shell command (#702 review). Set `default: ask` (or leave it unset), and give an allow rule a
 * `kind` other than `execute`.
 */
export const COMMAND_POLICY_PERMISSIVE =
  "a policy with command rules cannot also allow shell commands: set default to ask (or leave it unset) and give each allow rule a kind other than execute, so every command not denied is asked";

/**
 * Whether an `execute` call may be answered `allow` by this evaluated policy (#702 review).
 * Untouched legacy policies, with no `command` rule anywhere, keep their behaviour. Once any
 * layer restricts commands by their words, or a layer that might have was unreadable, no
 * `execute` call, and no call the agent left unclassified, is allowed without a person: a
 * title or word match proves nothing about what runs, so an allow from an older rule, a
 * kindless rule or the fallthrough becomes an ask.
 */
export function unverifiedExecuteAllowed(policy: {
  rules: readonly PermissionRule[];
  commandsRestricted?: boolean | undefined;
}): boolean {
  return policy.commandsRestricted !== true && !policy.rules.some((rule) => rule.match.command !== undefined);
}

/**
 * Why a `command` rule cannot `allow` (#702 review). Shell words are display text, not what
 * runs: the program a word names, the working directory, an alias, an npm script or a
 * config file decide what a command does, and Orrery attests none of them while the agent runs
 * the command in its own process. So a word match is a hint that can refuse or ask, never
 * proof for an automatic yes. An allow waits for an executor Orrery runs itself (#703).
 */
export const COMMAND_ALLOW_REFUSED =
  "a command rule can deny or ask, not allow: Orrery cannot prove what a command will run from its words, so it asks each time";

/**
 * A policy as written: `default` may be absent, meaning nobody chose a fallthrough. This is
 * what `agents[].permissions` parses to and what `config.set` round-trips.
 */
export type ConfiguredPermissionPolicy = {
  default?: PermissionDecision | undefined;
  /** Typed and judged rules, in the order written (#702). */
  rules: ConfiguredPermissionRule[];
};

/**
 * A policy as *evaluated*: every layer concatenated and the fallthrough decided.
 * `decidePermission` takes one of these, never a `ConfiguredPermissionPolicy`.
 */
export type PermissionPolicy = {
  default: PermissionDecision;
  rules: PermissionRule[];
  /**
   * Set when a layer that could have held a `command` rule was unreadable (#702 review), so
   * commands are treated as restricted even though no command rule is visible.
   */
  commandsRestricted?: boolean | undefined;
  /**
   * Where each rule came from, parallel to `rules` (#702): what an `agent.permission` event
   * records as the rule that decided. Absent, or of another length, means unknown, and a
   * decision is then recorded without its rule's origin rather than with a wrong one.
   */
  origins?: PermissionRuleOrigin[] | undefined;
  /**
   * The judged rules (#702), apart from `rules`: nothing that decides synchronously reads
   * them, so a caller that does not know them decides exactly as if they were not there, which
   * is never more permissive. Only the judged lane (`decideWithJudge` in `@orrery/agents`) uses
   * them, and only ever to allow one call once. Where they sit among the typed rules does not
   * change any outcome: a typed deny or ask anywhere closes the lane, and a typed allow allows
   * anyway.
   */
  judged?: JudgedPolicyRule[] | undefined;
};

/** A judged rule as the evaluated policy carries it (#702). */
export type JudgedPolicyRule = {
  match: PermissionRule["match"];
  criterion: string;
  /** Names the rule in its layer, such as `config:3`: the index as written, typed rules counted. */
  ruleId: string;
  /** The sha256 of the rule's canonical content: an edit makes it a different rule. */
  ruleRevision: string;
  /** A rule about one relayed MCP tool (#701): only the MCP lane considers it. */
  mcp?: JudgedMcpTool | undefined;
  /** A rule about network access (#1184): only the network lane considers it. */
  network?: JudgedNetwork | undefined;
  /** An advice-only rule (#1151, #1152): only the advice lane for that kind considers it. */
  advice?: JudgedAdviceKind | undefined;
};

/**
 * One evaluated rule's provenance (#702). `index` is the rule's position in its own layer as
 * written: the config's `permissions.rules`, the sidecar's list for this agent (counting rules
 * that were skipped as expired or wildcard, so it names the entry a person sees in the file),
 * or `DEFAULT_PERMISSION_POLICY.rules`. `revision` is the sha256 of the sidecar bytes the rule
 * was read from; it is kept in memory for owner-private audit and is never written to an
 * ordinary `agent.permission` event (#702 review). `capped` is set when the rule's `allow` became `ask` because a sidecar ahead
 * of it could not be read.
 */
export type PermissionRuleOrigin = {
  layer: "config" | "sidecar" | "default";
  index: number;
  /** Which sidecar, by its position in the files the policy was loaded from. */
  file?: number | undefined;
  revision?: string | undefined;
  capped?: boolean | undefined;
};

/**
 * Why a call was decided the way it was (#702), as `explainPermission` reports it:
 * - `protected`: it touches one of Orrery's own files, denied ahead of every rule;
 * - `rule`: the rule at `ruleIndex` in the evaluated policy decided it;
 * - `default`: no rule matched and the policy's fallthrough decided it;
 * - `command-restricted`: commands are restricted by their words and nothing denied it, so
 *   it is asked whatever an allow would have said;
 * - `unverified-identity`: the call claims an MCP tool Orrery cannot verify (#1021), or Orrery could
 *   not reproduce how an ACP ask would describe it (#1119), and nothing denied or asked it, so it
 *   is asked whatever an allow would have said;
 * - `judged`: a judged rule's criterion covered the call, which is allowed once (#702).
 */
export type PermissionBasis =
  "protected" | "rule" | "default" | "command-restricted" | "unverified-identity" | "judged";

/**
 * What the judged lane said about a call (#702). `verdict` is the judge's
 * (`PlainRuleVerdict` in `@orrery/agents`), or the lane's own refusal before any call. With an
 * allow, `ruleId` and `ruleRevision` name the rule that allowed.
 */
export type JudgedDecision = {
  verdict: string;
  ruleId?: string | undefined;
  ruleRevision?: string | undefined;
  reasonCode?: string | undefined;
  /** Which judge, schema and limits decided; absent when no judge was called. */
  judgeConfigRef?: string | undefined;
  /**
   * The experimental class the judge was asked about (#701 per-kind switches); absent for a read
   * or search. `edit` and `mcp` allows rest on Orrery's own facts about the operation.
   */
  kind?: "edit" | "mcp" | "command" | "network" | JudgedAdviceClass | undefined;
  /** True when the verdict is a recommendation shown to the person, never an allow (`command`). */
  advisory?: boolean | undefined;
};

export type PermissionExplanation = {
  decision: PermissionDecision;
  basis: PermissionBasis;
  ruleIndex?: number | undefined;
  origin?: PermissionRuleOrigin | undefined;
  /** Set when the judged lane looked at the call, whatever it decided. */
  judged?: JudgedDecision | undefined;
};

/* -------------------------------------------------------------------------- *
 * The written half of a permission policy
 *
 * `PermissionPolicySchema` above is loaded configuration: a person writes it into the Nth
 * element of the hand-curated `agents:` array in `orrery.config.yaml`. Answering a permission
 * prompt with "always" has to put a rule somewhere, and it cannot be there - a machine
 * appending to a hand-curated array collides with the human edits around it.
 *
 * So it goes in a sidecar file beside the config, layered over the configured rules. The
 * file is plain, readable and diffable on purpose: a standing permission grant that
 * teammates and code review can see is the safer default for something security-relevant.
 * `@orrery/agents`' `permissions.ts` reads and writes it; the schema lives here because this
 * barrel is node-free (see `schemas.ts`) and everything below is pure.
 * -------------------------------------------------------------------------- */

/**
 * The sidecar's filename, beside `orrery.config.yaml`. JSON rather than YAML because
 * `@orrery/agents`, which owns the reading and writing, depends on `@orrery/core` and the ACP
 * SDK and nothing else; a format is not worth a dependency edge. See ADR 0009.
 */
export const PERMISSION_POLICY_FILENAME = "orrery.permissions.json";
/** Its name before the rename to Orrery: moved to the new one once, at start; never read or written. */
export const LEGACY_PERMISSION_POLICY_FILENAME = "orca.permissions.json"; // rename-keep: pre-rename sidecar name

/**
 * A rule Orrery wrote itself, in answer to one permission request. The two extra fields are
 * provenance for whoever reads the diff; `decidePermission` ignores them.
 */
export const RecordedPermissionRuleSchema = PermissionRuleSchema.extend({
  /** ISO-8601 instant the rule was written. */
  addedAt: z.string().optional(),
  /** The tool call title that was answered "always", verbatim. */
  grantedFor: z.string().optional(),
  /**
   * ISO-8601 instant after which the rule stops deciding anything (#702). Absent means the
   * rule stands until somebody removes it. An expired rule stays in the file, so the diff
   * still says what was granted and for how long; the evaluator just skips it, and the
   * sidecar is read per ask, so the first ask after the instant is decided without it.
   * A value that is not an instant is refused at parse rather than read as "forever".
   */
  expiresAt: z
    .string()
    .refine((value) => Number.isFinite(Date.parse(value)), { error: "expiresAt must be an ISO-8601 instant" })
    .optional(),
});
export type RecordedPermissionRule = z.infer<typeof RecordedPermissionRuleSchema>;

/**
 * The kinds a saved judged rule may name (#701, first rollout): the known read-only operations
 * the judged lane can open for. A rule for any other kind could never allow anything, so the
 * app is refused one rather than told it was saved; a later stage that verifies effects widens
 * this together with the lane (`plain-language-rules.md`, section 3).
 */
export const SAVED_JUDGED_KINDS = ["read", "search"] as const;

/**
 * A judged rule saved in the sidecar (#701): `match` and `judge` as in the config, with
 * provenance. Unlike a hand-written one it must name a kind, and one of `SAVED_JUDGED_KINDS`,
 * so the app can never write a match-everything judged rule; and it may carry a lifetime.
 * A row with both a `decision` and a `judge` is refused rather than read as either.
 */
export const SidecarJudgedPermissionRuleSchema = z
  .object({
    match: PermissionRuleSchema.shape.match,
    judge: JudgeCriterionSchema,
    decision: z.undefined({ error: "a rule has a `decision` or a `judge`, not both" }).optional(),
    // A saved rule is for reads and searches only; an MCP tool rule is written in the config.
    mcp: z.undefined({ error: "a saved judged rule cannot name an MCP tool" }).optional(),
    network: z.undefined({ error: "a saved judged rule cannot be about network access" }).optional(),
    advice: z.undefined({ error: "a saved judged rule cannot be an advice rule" }).optional(),
    /** ISO-8601 instant the rule was saved. */
    addedAt: z.string().optional(),
    /** As on a typed rule: when it stops deciding. Absent: until removed. */
    expiresAt: RecordedPermissionRuleSchema.shape.expiresAt,
  })
  .refine((rule) => rule.match.command === undefined, {
    message: "a judged rule cannot match a command yet: write a typed deny or ask rule instead",
    path: ["match", "command"],
  })
  .refine((rule) => (SAVED_JUDGED_KINDS as readonly string[]).includes(rule.match.kind ?? ""), {
    message: `a saved judged rule names its kind, one of ${SAVED_JUDGED_KINDS.join(" or ")}: other calls go to a person`,
    path: ["match", "kind"],
  })
  .superRefine((rule, ctx) => {
    // The same checks wherever a saved rule comes from: the save method, a whole-file
    // `config.set`, or the bytes the loader reads (#701 review).
    for (const key of ["path", "pathPrefix"] as const) {
      const value = rule.match[key];
      if (value !== undefined && !savedRulePathIsWorkspaceRelative(value))
        ctx.addIssue({
          code: "custom",
          path: ["match", key],
          message: `a saved rule's ${key} is written relative to the workspace, with no '..', home or drive prefix`,
        });
    }
    const pattern = rule.match.titlePattern;
    if (pattern !== undefined && !savedTitlePatternIsValid(pattern))
      ctx.addIssue({
        code: "custom",
        path: ["match", "titlePattern"],
        message: `a saved rule's titlePattern is a regular expression of at most ${SAVED_TITLE_PATTERN_MAX} characters`,
      });
  });

/** Longest `titlePattern` a saved judged rule may carry, in characters (#701 review). */
export const SAVED_TITLE_PATTERN_MAX = 256;

function savedTitlePatternIsValid(pattern: string): boolean {
  if (pattern.length === 0 || pattern.length > SAVED_TITLE_PATTERN_MAX) return false;
  try {
    new RegExp(pattern);
    return true;
  } catch {
    return false;
  }
}

/**
 * Whether a path in a saved rule is relative to the workspace (ADR 0009): not absolute, no
 * drive, UNC or home prefix, no `..` segment. Lexical on purpose, and node-free; the judged
 * lane verifies the real files it allows.
 */
export function savedRulePathIsWorkspaceRelative(path: string): boolean {
  if (path === "" || path.startsWith("/") || path.startsWith("\\") || path.startsWith("~")) return false;
  if (/^[A-Za-z]:/.test(path)) return false;
  return !path.split(/[\\/]+/).includes("..");
}
export type SidecarJudgedPermissionRule = z.infer<typeof SidecarJudgedPermissionRuleSchema>;

/**
 * One row of a sidecar's rule list: a typed grant, or a saved judged rule (#701). The typed
 * branch refuses a `judge` so that a row carrying both is not read as a typed rule with the
 * criterion stripped.
 */
export const SidecarPermissionRuleSchema = z.union([
  RecordedPermissionRuleSchema.extend({
    judge: z.undefined({ error: "a rule has a `decision` or a `judge`, not both" }).optional(),
  }),
  SidecarJudgedPermissionRuleSchema,
]);
export type SidecarPermissionRule = RecordedPermissionRule | SidecarJudgedPermissionRule;

/** Whether a sidecar row is a saved judged rule (#701). */
export function isSidecarJudgedRule(rule: SidecarPermissionRule): rule is SidecarJudgedPermissionRule {
  return "judge" in rule && rule.judge !== undefined;
}

/**
 * Whether a recorded rule has run out at `now` (#702). The instant itself is already out:
 * a rule granted "for one hour" does not decide the ask that arrives exactly an hour later.
 */
export function permissionRuleExpired(rule: { expiresAt?: string | undefined }, now: number): boolean {
  if (rule.expiresAt === undefined) return false;
  const at = Date.parse(rule.expiresAt);
  return !Number.isFinite(at) || at <= now;
}

/**
 * The longest lifetime a client may ask an "always" answer to carry (#702), so a typo in a
 * duration cannot quietly become a grant nobody will remember. "Until removed" is a separate,
 * explicit choice: leave the duration out.
 */
export const MAX_PERMISSION_RULE_LIFETIME_MS = 90 * 24 * 60 * 60 * 1000;

/**
 * The sidecar version a document with any timed rule is written as (#702).
 *
 * Releases 0.7.0 and 0.7.1 read version 1 and strip keys they do not know, so a timed allow
 * in a version 1 file would be read there as a grant with no end. Those releases refuse any
 * other version instead: their session skips the file and turns every later `allow` into an
 * `ask`, their writers refuse to append to it or replace it, and their Config surface refuses
 * to edit it. So a lifetime moves the whole file across that boundary, and an older binary
 * reopening the workspace asks rather than grants. Version 2 is not used because the inactive
 * typed scoped-rule envelope (`typed-sidecar.ts` in `@orrery/agents`) already names it.
 */
export const PERMISSION_LIFETIME_VERSION = 3;

/**
 * The sidecar version a document holding any saved judged rule is written as (#701). Every
 * earlier reader refuses it rather than dropping `judge`: 0.7.x refuses anything but version
 * 1, and a version-3 reader refuses the row (no `decision`). Either way the file is skipped
 * and every later `allow` becomes `ask`, never a judged rule read as a plain allow.
 */
export const PERMISSION_JUDGED_VERSION = 4;

/** The versions a sidecar can be, in order: each one is what its content needs at least. */
export type PermissionPolicyFileVersion = 1 | typeof PERMISSION_LIFETIME_VERSION | typeof PERMISSION_JUDGED_VERSION;

/**
 * The one name that no agent can have. What is kept for each agent, such as its saved rules, is an
 * object keyed by the agent's id, and there this name is no key like another: reading such an object
 * drops it, and setting it makes no entry. A deny saved for that agent would be lost without a word.
 */
export const RESERVED_AGENT_ID = "__proto__";

/**
 * The sidecar document, keyed by agent id. `RESERVED_AGENT_ID` is looked for before the record is
 * read, which would drop it: a file with rules under that name is refused, so that every later
 * `allow` becomes an `ask`, and no writer leaves those rules out of what it writes.
 *
 * There is deliberately no `default` here. A layer can only ever add rules: answering one
 * prompt with "always" never changes what happens to every *other* request, and leaving the
 * field out means the configured `default` is unambiguously the one that applies. The same
 * document shape is therefore valid at any scope, which is how a user-scoped file can later
 * layer *under* the workspace one without this schema changing.
 */
const PermissionPolicyDocumentSchema = z.object({
  version: z
    .union([z.literal(1), z.literal(PERMISSION_LIFETIME_VERSION), z.literal(PERMISSION_JUDGED_VERSION)])
    .default(1),
  agents: z
    .preprocess(
      (agents, ctx) => {
        if (typeof agents === "object" && agents !== null && Object.hasOwn(agents, RESERVED_AGENT_ID))
          ctx.addIssue({
            code: "custom",
            path: [RESERVED_AGENT_ID],
            message: `no agent can be called '${RESERVED_AGENT_ID}': move these rules to the name the agent has now, or remove them`,
          });
        return agents;
      },
      z.record(z.string(), z.object({ rules: z.array(SidecarPermissionRuleSchema).default([]) })),
    )
    .default({}),
});

/**
 * The sidecar as read. A document is version 1 unless one of its rules has a lifetime, and
 * then it is `PERMISSION_LIFETIME_VERSION` (#702) — see that constant for why. A version 1
 * document carrying an `expiresAt` is refused: that is exactly the file a released reader
 * would take as a grant with no end, so this reader will not pretend it is well formed either.
 */
export const PermissionPolicyFileSchema = PermissionPolicyDocumentSchema.superRefine((doc, ctx) => {
  const needed = permissionPolicyFileVersion(doc);
  if (doc.version >= needed) return;
  ctx.addIssue({
    code: "custom",
    message:
      needed === PERMISSION_JUDGED_VERSION
        ? `a version ${doc.version} permission sidecar cannot carry a judged rule: those are version ${PERMISSION_JUDGED_VERSION}, which earlier releases refuse rather than read as a plain allow`
        : `a version 1 permission sidecar cannot carry expiresAt or command: those rules are version ${PERMISSION_LIFETIME_VERSION}, which releases before 0.8 refuse rather than read wider than written`,
  });
});
export type PermissionPolicyFile = z.infer<typeof PermissionPolicyFileSchema>;

/**
 * The version a sidecar is written as, from what it holds (#702): 1 when no rule has a
 * lifetime, `PERMISSION_LIFETIME_VERSION` when any does, and `PERMISSION_JUDGED_VERSION` when
 * any rule is judged (#701). Writers stamp this and never copy
 * a version from their input, so removing the last timed rule makes the file readable by
 * older releases again.
 */
export function permissionPolicyFileVersion(doc: {
  agents: Readonly<
    Record<
      string,
      | {
          rules: readonly {
            expiresAt?: string | undefined;
            judge?: unknown;
            match: { command?: string | undefined };
          }[];
        }
      | undefined
    >
  >;
}): PermissionPolicyFileVersion {
  const rules = Object.values(doc.agents).flatMap((agent) => agent?.rules ?? []);
  // A judged rule is version 4 whatever else the file holds (#701).
  if (rules.some((rule) => rule.judge !== undefined)) return PERMISSION_JUDGED_VERSION;
  // A command rule read by a release that does not know `command` would lose it and keep the
  // rest, and `{kind: execute}` alone is every command: so it is version 3 too.
  return rules.some((rule) => rule.expiresAt !== undefined || rule.match.command !== undefined)
    ? PERMISSION_LIFETIME_VERSION
    : 1;
}

/**
 * The same document, for a writer rather than a reader: it *refuses* a `default` instead of
 * ignoring one.
 *
 * `PermissionPolicyFileSchema` above has no `default` field, and zod strips keys it does not
 * know, so reading a sidecar that somehow grew one is silently tolerant - which is the right
 * reading behaviour, because a stripped key changes nothing about how the policy evaluates.
 * Writing is the other case. `config.set` on the `permissions` document (#266) takes a whole
 * document from a client, and a client that sent a `default` meant it: accepting the write
 * and dropping the field would report success for an edit that did nothing. Naming the key
 * and rejecting it says what ADR 0009 decided, at the moment somebody tries the opposite.
 */
export const WritablePermissionPolicyFileSchema = PermissionPolicyDocumentSchema.extend({
  default: z
    .undefined({
      error:
        "the permission sidecar carries no `default`: answering one prompt must not change the answer to every other one (ADR 0009). Set the default in `agents[].permissions` in the config instead.",
    })
    .optional(),
});

/**
 * Concatenate rule lists: the agent's configured rules first, then each overlay in the order
 * given. First match wins, so "first" is the precedence the milestone settled on —
 * configuration outranks anything a machine wrote, and a later user-scoped overlay is simply
 * one more argument.
 *
 * It is deliberately dumb about *which* overlays there should be: `effectivePermissionPolicy`
 * is what knows that, and this is what it is built out of. An unset `default` resolves to
 * `DEFAULT_PERMISSION_POLICY`'s, which is `ask`.
 *
 * Provenance fields are dropped: the result is a plain `PermissionPolicy`.
 */
export function layerPermissionPolicies(
  configured: ConfiguredPermissionPolicy,
  ...overlays: readonly (readonly PermissionRule[] | undefined)[]
): PermissionPolicy {
  const rules: PermissionRule[] = [];
  const push = (r: PermissionRule) => rules.push({ match: { ...r.match }, decision: r.decision });
  // Judged rules are not typed rules: the loader carries them apart (`PermissionPolicy.judged`).
  for (const rule of configured.rules) if (!isJudgedPermissionRule(rule)) push(rule);
  for (const overlay of overlays) for (const rule of overlay ?? []) push(rule);
  return { default: configured.default ?? DEFAULT_PERMISSION_POLICY.default, rules };
}

/**
 * Whether `DEFAULT_PERMISSION_POLICY`'s rules are part of this agent's evaluation (#140).
 *
 * Only when the config left `default:` unset. An explicit `default` — `ask` as much as
 * `allow` — is an author saying what happens when no rule matched, and appending rules that
 * match things on their behalf would be answering a different question from the one they
 * asked. See `DEFAULT_PERMISSION_POLICY`'s comment.
 *
 * One predicate, exported, because three callers have to agree about it: the ACP session
 * that evaluates a permission, the loader that layers in the sidecar, and `config.get`, which
 * has to label each effective rule with the layer it came from.
 */
export function defaultRulesApply(configured: ConfiguredPermissionPolicy): boolean {
  return configured.default === undefined;
}

/**
 * The policy `decidePermission` should be handed: configured rules, then each sidecar overlay
 * in the order given, then the default rules when they apply — ADR 0009's layering, in one
 * place so that nothing has to re-derive it and get it subtly different.
 */
export function effectivePermissionPolicy(
  configured: ConfiguredPermissionPolicy,
  ...overlays: readonly (readonly PermissionRule[] | undefined)[]
): PermissionPolicy {
  return layerPermissionPolicies(
    configured,
    ...overlays,
    defaultRulesApply(configured) ? DEFAULT_PERMISSION_POLICY.rules : [],
  );
}

/** Two rules are the same grant when they match the same thing and decide the same way. */
export function samePermissionRule(a: PermissionRule, b: PermissionRule): boolean {
  return (
    a.decision === b.decision &&
    a.match.kind === b.match.kind &&
    a.match.titlePattern === b.match.titlePattern &&
    a.match.path === b.match.path &&
    a.match.pathPrefix === b.match.pathPrefix &&
    a.match.scope === b.match.scope &&
    a.match.command === b.match.command
  );
}

/**
 * Whether a sidecar rule is a wildcard: an `allow` that does not say what it allows (C4-01).
 *
 * Every rule Orrery writes into the sidecar is derived from one answered request and scoped to
 * it — a kind, and that file or that exact command (`derivePermissionRules`). A person editing
 * the sidecar on the Config surface narrows a kind by a path, a prefix, the workspace or a
 * title. Neither writes an `allow` that names no kind (`{}`), or names one and nothing that
 * narrows it: `{kind: execute}`, `{kind: read, scope: outside-workspace}`, a title pattern that
 * names nothing (`.*`, `.`, `\w`; `titlePatternNamesSomething`), a path or prefix that is the
 * workspace root, which `derivePermissionRules` refuses for the same reason, or one that covers a
 * whole file system or home directory. And an `execute` allow is a wildcard
 * whatever it names: a path or a scope is only the directory it ran in, and a title or
 * command words are display text that does not prove what runs (#702 review).
 *
 * In the sidecar such a rule is far likelier to be something an agent wrote than something a
 * person meant, and it is the shape that turns one written file into "approve everything". So
 * the loader ignores it (`permissionOverlayFor` in `@orrery/agents`), and a wildcard belongs in
 * `orrery.config.yaml`, where a person wrote it on purpose. A `deny` or an `ask` is never a
 * wildcard here: ignoring one could only widen what an agent may do.
 */
export function isWildcardPermissionRule(rule: PermissionRule): boolean {
  if (rule.decision !== "allow") return false;
  const m = rule.match;
  // A standing allow for a command is never narrow enough (#702 review): its title and its
  // words are what the agent shows, not what runs, so neither proves the grant covers only
  // the command a person approved. Such a sidecar rule is ignored and the call is asked.
  if (m.command !== undefined || m.kind === "execute") return true;
  if (m.kind === undefined) return true;
  const byTitle = m.titlePattern !== undefined && titlePatternNamesSomething(m.titlePattern);
  return !byTitle && !permissionMatchNarrowsByPath(m) && m.scope !== "workspace";
}

/**
 * Whether a match's path or prefix says which files it is about. One that names a whole file
 * system or home directory does not (`/`, `/h`, `../..`), nor does the workspace root.
 */
export function permissionMatchNarrowsByPath(match: PermissionRule["match"]): boolean {
  return (
    (match.path !== undefined && !isRootPath(normalizePermissionPath(match.path))) ||
    (match.pathPrefix !== undefined && !isWidePathPrefix(normalizePermissionPath(match.pathPrefix)))
  );
}

/* ----------------------------- path handling ------------------------------ */

/**
 * Portable path normalisation without `node:path`, including Windows local agents.
 * Drive and UNC roots stay absolute; separators normalise to slash for policy storage.
 */
export function normalizePermissionPath(p: string): string {
  if (/^[A-Za-z]:[\\/]/.test(p) || p.startsWith("\\\\")) p = p.replaceAll("\\", "/");
  const drive = /^[A-Za-z]:\//.test(p) ? p.slice(0, 2).toUpperCase() : "";
  if (drive) p = p.slice(2);
  const unc = p.startsWith("//");
  const absolute = p.startsWith("/");
  const out: string[] = [];
  for (const seg of p.split("/")) {
    if (seg === "" || seg === ".") continue;
    if (seg === "..") {
      const last = out[out.length - 1];
      if (out.length > 0 && last !== "..") out.pop();
      else if (!absolute) out.push("..");
      continue;
    }
    out.push(seg);
  }
  return drive + (unc ? "//" : absolute ? "/" : "") + out.join("/");
}

/**
 * The path as the workspace sees it, or `undefined` when it is not in the workspace at all.
 *
 * An absolute path inside `workspaceCwd` comes back relative to it; a path that is already
 * relative is taken to be workspace-relative already; anything that escapes (`/etc/hosts`,
 * `../../secrets`) comes back `undefined`, and the caller must refuse rather than guess.
 * The workspace root itself normalises to `""`.
 */
export function workspaceRelativePath(path: string, workspaceCwd: string | undefined): string | undefined {
  const p = normalizePermissionPath(path);
  if (!p.startsWith("/") && !/^[A-Za-z]:\//.test(p)) return p.startsWith("..") || /^[A-Za-z]:/.test(p) ? undefined : p;
  if (!workspaceCwd) return undefined;
  const root = normalizePermissionPath(workspaceCwd);
  if (!root.startsWith("/") && !/^[A-Za-z]:\//.test(root)) return undefined;
  if (p === root) return "";
  const prefix = root.endsWith("/") ? root : `${root}/`;
  return p.startsWith(prefix) ? p.slice(prefix.length) : undefined;
}

/**
 * The forms a rule may be written against: the path as given, plus its workspace-relative
 * form when it has one. Matching against both is what lets a rule written as
 * `packages/core/src/a.ts` fire for `/home/x/worktrees/feature/packages/core/src/a.ts`.
 */
export function permissionPathForms(path: string, workspaceCwd: string | undefined): string[] {
  const forms = [normalizePermissionPath(path)];
  const rel = workspaceRelativePath(path, workspaceCwd);
  if (rel !== undefined && !forms.includes(rel)) forms.push(rel);
  return forms;
}

/* --------------------------- rule derivation ------------------------------ */

/** What deriving a rule needs to know about the request being answered. */
export interface PermissionRequestFacts {
  /** ACP tool kind; anything unrecognised is treated as "other". */
  kind?: string | null | undefined;
  /** The tool call's human-readable title. */
  title?: string | null | undefined;
  /**
   * The command an `execute` call will run, when the agent sent it apart from the title
   * (`rawInput.command`; see `commandTextOf`). Undefined when the title is all there is.
   */
  command?: string | undefined;
  /** The tool call's location paths, in order. */
  paths?: readonly string[] | undefined;
  /** Absolute path of the run's workspace. Without it no path rule can be scoped. */
  workspaceCwd?: string | undefined;
  /**
   * The MCP tool the call's metadata claims (`mcpToolClaimOf`, #1021). Unverified, so it is
   * never the scope of a standing allow; a standing deny names it as `server: tool`.
   */
  mcpClaim?: McpToolClaim | undefined;
}

/**
 * Why no rule could be derived. Each one is a case where writing *something* would be worse
 * than writing nothing: the caller falls back to allowing this one call.
 */
export type PermissionDeriveRefusal =
  | "outside-workspace"
  | "whole-workspace"
  | "volatile"
  | "unscopable"
  | "not-recordable"
  | "unverified-command"
  | "unverified-identity";

export type PermissionDeriveResult =
  { ok: true; rules: PermissionRule[] } | { ok: false; reason: PermissionDeriveRefusal; detail: string };

/**
 * Strings that will not be there next time. A rule built around one is not a security
 * problem - it is narrower than the request, not broader - but it can never match again, so
 * the person is asked the same question forever and learns that "always" does nothing.
 */
const VOLATILE: readonly { re: RegExp; what: string }[] = [
  {
    re: /\b(?:run|step|art|evt|sess|orc|req|wi|wf|hi|plan|dep|risk|dec|pev|tpl|host)_[0-9A-HJKMNP-TV-Z]{26}\b/,
    what: "an Orrery id",
  },
  { re: /\b[0-9A-HJKMNP-TV-Z]{26}\b/, what: "a ULID" },
  { re: /\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b/, what: "a UUID" },
  { re: /\b[0-9a-f]{12,}\b/, what: "a hex digest" },
  { re: /\d{4}-\d{2}-\d{2}T\d{2}[:.\-_]?\d{2}/, what: "a timestamp" },
  { re: /\b\d{10,}\b/, what: "an epoch or a pid" },
  { re: /(?:^|[\s"'`(=])\/(?:tmp|private\/tmp|private\/var\/folders|var\/folders)\//, what: "a temporary directory" },
  { re: /(?:^|\/)\.orrery\/runs\//, what: "a per-run store path" },
];

function volatileIn(text: string): string | undefined {
  for (const v of VOLATILE) if (v.re.test(text)) return v.what;
  return undefined;
}

/** A regular expression that matches exactly one literal string, and nothing else. */
export function exactTitlePattern(title: string): string {
  return `^${title.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}$`;
}

/**
 * Turn one answered permission request into the rules that would have answered it, and no
 * more than that.
 *
 * The shape of the answer, in words:
 *
 * - **The tool kind is always carried and never dropped.** Dropping it would turn "may edit
 *   this file" into "may do anything to this file".
 * - **An `execute` call is scoped to its command, never to a path.** A tool call's locations
 *   for `execute` are the directory it runs in, and `{kind: execute, path: packages/core}`
 *   grants every command in that tree — including the one nobody would have allowed. The
 *   title is the command, so the title is what gets anchored.
 * - **Every other kind with locations is scoped to those exact paths**, one rule per
 *   location, written workspace-relative. A move with a source and a destination needs both,
 *   and answering "always" for the pair plainly means each.
 * - **A kind with no locations is scoped to its exact title**, anchored `^…$` with every
 *   regex metacharacter escaped. This is the only device left, and it is exact.
 *
 * And what it refuses rather than generalise:
 *
 * - A parent directory. One file is one file; `pathPrefix` is a hand-written form only.
 * - Anything outside the workspace — `/etc/hosts`, `~/.ssh/id_ed25519`, a sibling checkout.
 *   "Always" is scoped to the workspace because that is what the sidecar's location says,
 *   and a grant that reaches past it cannot honestly be written there.
 * - The workspace root itself, which is every path in the workspace wearing a disguise.
 * - Anything carrying a run id, a ULID, a digest, a timestamp or a temp directory — see
 *   `VOLATILE`. Not unsafe, but useless, and a permission prompt that keeps coming back
 *   after you said "always" is how people learn to stop reading them.
 * - A bare kind, when there is neither a location nor a title to pin it to.
 */
export function derivePermissionRules(
  facts: PermissionRequestFacts,
  decision: PermissionDecision = "allow",
): PermissionDeriveResult {
  if (decision === "ask") return { ok: false, reason: "not-recordable", detail: `nothing to record for "ask"` };

  const parsedKind = ToolKindSchema.safeParse(facts.kind ?? "other");
  const kind: ToolKind = parsedKind.success ? parsedKind.data : "other";
  // A claimed MCP tool is the agent's word, not a fact Orrery checked (#1021 review): it never
  // becomes a standing allow, by title, path or any other scope. A standing deny is only ever
  // stricter, so it may name the claimed `server: tool`.
  if (facts.mcpClaim !== undefined && decision === "allow")
    return {
      ok: false,
      reason: "unverified-identity",
      detail: "Orrery cannot verify which MCP server and tool the agent says this call runs, so it asks each time",
    };
  const title = (facts.mcpClaim?.identity ? mcpToolTitle(facts.mcpClaim.identity) : (facts.title ?? "")).trim();
  const paths = (facts.paths ?? []).filter((p) => p.trim() !== "");

  const byTitle = (): PermissionDeriveResult => {
    if (title === "")
      return { ok: false, reason: "unscopable", detail: `a ${kind} call with no location and no title` };
    const v = volatileIn(title);
    if (v) return { ok: false, reason: "volatile", detail: `the title contains ${v}: ${title}` };
    return { ok: true, rules: [{ match: { kind, titlePattern: exactTitlePattern(title) }, decision }] };
  };

  // `execute` is a command, not a place. Scope it to the command.
  if (kind === "execute") {
    // A standing allow needs proof of what will run, and Orrery has none while the agent runs
    // the command itself: the title and the words are display text (#702 review). So a person
    // answers each command once; a standing deny or ask is only ever stricter.
    if (decision === "allow")
      return {
        ok: false,
        reason: "unverified-command",
        detail: "Orrery cannot prove what a shell command will run from what the agent shows, so it asks each time",
      };
    const command = facts.command?.trim();
    // Where the title is not the command ("Run command"), anchoring the title would catch only
    // that title. The command's own words are the rule instead (#702).
    if (command === undefined || command === "" || command === title) return byTitle();
    const parsed = parseCommand(command);
    const parts = parsed.parts.filter((p) => !neutralPart(p));
    const part = parts.length === 1 ? parts[0] : undefined;
    if (parsed.unreadable !== undefined || part === undefined || part.unsure !== undefined)
      return {
        ok: false,
        reason: "unscopable",
        detail: `the command is ${parsed.unreadable ?? part?.unsure ?? "more than one command"}, so no rule can name it exactly: ${command}`,
      };
    const exact = part.words.map(quoteWord).join(" ");
    const v = volatileIn(exact);
    if (v) return { ok: false, reason: "volatile", detail: `the command contains ${v}: ${exact}` };
    return { ok: true, rules: [{ match: { kind, command: exact }, decision }] };
  }
  if (paths.length === 0) return byTitle();

  const rules: PermissionRule[] = [];
  for (const raw of paths) {
    const rel = workspaceRelativePath(raw, facts.workspaceCwd);
    if (rel === undefined)
      return {
        ok: false,
        reason: "outside-workspace",
        detail: `${raw} is not inside the workspace, so the grant cannot be scoped to it`,
      };
    if (rel === "")
      return { ok: false, reason: "whole-workspace", detail: `${raw} is the workspace root, not a file in it` };
    const v = volatileIn(rel);
    if (v) return { ok: false, reason: "volatile", detail: `${rel} contains ${v}` };
    const rule: PermissionRule = { match: { kind, path: rel }, decision };
    if (!rules.some((r) => samePermissionRule(r, rule))) rules.push(rule);
  }
  return { ok: true, rules };
}

export const McpServerConfigSchema = z.object({
  name: z.string(),
  command: z.string(),
  args: z.array(z.string()).default([]),
  /** Literal values, or `{ secret: <id> }` references read on the agent's host at session open (#336). */
  env: EnvSchema.default({}),
});
export type McpServerConfig = z.infer<typeof McpServerConfigSchema>;

/**
 * What runs a step for an agent. `acp` (the default) spawns `command` on the agent's host and
 * speaks ACP to it. `orrery-daemon` (#883) delegates the step to another Orrery daemon instead: it
 * reaches the daemon named by `profile` (one of the config's `remotes`) over that profile's SSH
 * tunnel and runs `workflow` there, so the work is the remote daemon's own run, in its own run
 * list. `command`, `args`, `env` and `mcpServers` do not apply to it.
 */
export const DAEMON_AGENT_TYPE = "orrery-daemon";
export const AgentTypeSchema = z.enum(["acp", DAEMON_AGENT_TYPE]);
export type AgentType = z.infer<typeof AgentTypeSchema>;

/**
 * How Orrery drives a process agent (#1118). `acp` (the default, and the meaning of leaving it
 * out) speaks ACP to `command`. `claude-agent-sdk` runs Claude through the Claude Agent SDK
 * instead, against the person's own installed, unmodified `claude` (`command`, `claude` on PATH
 * when left out) and the login they made with `claude auth login`: Orrery offers no login and
 * never reads Claude's credentials (#1153). `codex-app-server` starts the person's installed Codex
 * CLI as `codex app-server` and speaks its protocol (#1154). Both are experimental and off by
 * default: each needs its `experimental:` opt-in.
 */
export const AgentDriverSchema = z.enum(["acp", "claude-agent-sdk", "codex-app-server"]);
export type AgentDriver = z.infer<typeof AgentDriverSchema>;

/** The executable a `driver: claude-agent-sdk` agent runs when its `command` is left out. */
export const CLAUDE_SDK_DEFAULT_COMMAND = "claude";

/**
 * A host a sandboxed command may reach (#1136): a host name or address, or `*.` and a domain
 * for every host under it. No scheme, port, path or bare `*`: Claude Code's sandbox matches
 * hosts only, and a pattern that names every host is no allowlist.
 */
const SandboxDomainSchema = z
  .string()
  .regex(/^(\*\.)?([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)*[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/, {
    message: "a lowercase host name, or *. and a domain (no scheme, port or path)",
  })
  .max(253);

/** An absolute path, as Claude Code's sandbox takes it from Orrery's settings layer. */
const SandboxPathSchema = z
  .string()
  .min(1)
  .refine((p) => p.startsWith("/") || /^[A-Za-z]:[\\/]/.test(p), { message: "an absolute path" });

/**
 * The rules of Claude Code's command sandbox for one agent on the Claude Agent SDK route
 * (#1136). Giving them turns the sandbox on, as `sandbox: on` does, with these on top:
 *
 * - `writePaths`: directories sandboxed commands may write beside the workspace (and the
 *   session's `additionalDirectories`), which are all they may write when left out. A path that
 *   is or holds one of Orrery's protected paths (its config, its store, its credentials) is
 *   refused when the session opens, as is any on an SSH host, where Orrery cannot check it.
 * - `network.allowedDomains`: the only hosts sandboxed commands may reach. Every other host is
 *   refused, and nobody is asked (Claude Code's strict allowlist): a host a person allowed
 *   would stay allowed for the rest of the Claude session, out of Orrery's reach if its policy
 *   changed, so interactive host grants are held on this route until their lifecycle is
 *   decided (#1150).
 * - `network.allowUnixSockets`: Unix sockets sandboxed commands may connect to. macOS only:
 *   Linux's sandbox cannot tell sockets apart by path and keeps every one closed.
 *
 * Commands are still asked about as before (`autoAllowBashIfSandboxed` stays off), and none may
 * leave the sandbox.
 */
export const ClaudeSandboxRulesSchema = z
  .object({
    writePaths: z.array(SandboxPathSchema).max(32).optional(),
    network: z
      .object({
        allowedDomains: z.array(SandboxDomainSchema).max(256).optional(),
        allowUnixSockets: z.array(SandboxPathSchema).max(32).optional(),
      })
      .strict()
      .optional(),
  })
  .strict();
export type ClaudeSandboxRules = z.infer<typeof ClaudeSandboxRulesSchema>;

export const AgentSpecSchema = z
  .object({
    id: z
      .string()
      .min(1)
      .refine((id) => id !== RESERVED_AGENT_ID, `an agent cannot be called '${RESERVED_AGENT_ID}': give it another id`),
    name: z.string().optional(),
    type: AgentTypeSchema.default("acp"),
    /**
     * Executable (resolved on the host). Required for an `acp` agent; an `orrery-daemon` agent has
     * no process of its own and leaves it out.
     */
    command: z.string().default(""),
    /** `orrery-daemon` only: the `remotes[].id` whose daemon runs this agent's steps. */
    profile: z.string().min(1).optional(),
    /**
     * `orrery-daemon` only, instead of `profile`: the `pools[].id` whose members run this agent's
     * steps (#1237, experimental flag `tailnet-hosts`).
     */
    pool: z.string().min(1).optional(),
    /** `orrery-daemon` only: the workflow the remote daemon runs for each step. */
    workflow: z.string().min(1).optional(),
    /**
     * `orrery-daemon` only: the remote workflow variable the step's task text is passed in.
     * Default `prompt`.
     */
    promptVar: z
      .string()
      .regex(/^[A-Za-z_][A-Za-z0-9_]*$/)
      .optional(),
    /**
     * `orrery-daemon` only: a fully qualified git branch or tag (`refs/heads/…`, `refs/tags/…`)
     * the remote run works from. The remote daemon fetches it from its workspace's fetch remote
     * into the run's own checkout (an `isolateRoots` git-worktree workspace) when its
     * administrator allows the ref (`workspace.allowedRefs`), and refuses the step otherwise.
     */
    gitRef: z
      .string()
      .min(1)
      .max(200)
      .regex(/^refs\/(?:heads|tags)\/(?![-/.])(?!.*(?:\.\.|\/\/|@\{|\.lock(?:\/|$)|\/\.|\.$|\/$))[A-Za-z0-9._/+@-]+$/, {
        message: "a fully qualified branch or tag (refs/heads/… or refs/tags/…)",
      })
      .optional(),
    args: z.array(z.string()).default([]),
    /** Literal values, or `{ secret: <id> }` references read on the agent's host at spawn (#336). */
    env: EnvSchema.default({}),
    hostId: z.string().default(LOCAL_HOST_ID),
    /** Roles this agent can fill (e.g. "planner", "builder", "reviewer"). */
    roles: z.array(z.string()).default([]),
    /**
     * Absent means no configured rules and no chosen fallthrough, which is what opts the agent
     * in to `DEFAULT_PERMISSION_POLICY`: reads, searches and file changes inside the run's own
     * workspace, and `ask` for everything else. The default is `{ rules: [] }` and *not*
     * `{ default: "ask", rules: [] }` — those two are different policies now, and the second
     * one opts out. It is all layered at evaluation time, not here; see
     * `effectivePermissionPolicy`.
     */
    permissions: PermissionPolicySchema.default(() => ({ rules: [] })),
    /**
     * How Orrery drives this agent's process (#1118): `acp` when left out. See `AgentDriverSchema`.
     * Only for `type: acp`.
     *
     * `codex-app-server` (#1154, experimental and off by default): `command` then names the
     * user's installed Codex CLI (`codex`, or a path to it), which Orrery starts as
     * `codex app-server` on the user's own `codex login` and `CODEX_HOME`, with no sign-in of
     * Orrery's own. Refused on any host but Orrery's own (#1166) and together with `nativeToolHook`
     * (#1161). Together with `codexExecGate: experimental` it is the exec gate route (#1171),
     * refused at the session factory.
     */
    driver: AgentDriverSchema.optional().describe(
      "How Orrery runs this agent. acp (the default) talks to an ACP adapter such as claude-agent-acp. " +
        "claude-agent-sdk (experimental) runs your own signed-in claude through the Claude Agent SDK, " +
        "on the daemon's own computer or, with only claude on the other machine, an SSH host (not from a Windows daemon): " +
        "bring your own Claude subscription or API key, one subscription per person; Orrery never signs you in, " +
        "and SDK work draws from your plan's usage limits. Leave command empty to use claude from PATH, or set its path. " +
        "codex-app-server (experimental) runs your installed Codex CLI as codex app-server, on the daemon's own computer only.",
    ),
    /**
     * Whether Orrery installs its pre-tool hook in this agent (#704, #705), so that
     * `permissions` decides every tool call it hooks and not only the ones the agent asks
     * about. **Experimental and not guard-qualified**: off by default, with no agent qualified
     * by the #706 support matrix; what it covers, and what stays outside, is in
     * `docs/agent-hook-coverage.md`. Turning it on takes the explicit `experimental`, which
     * acknowledges that. `on` is kept for a guard-qualified hook, which no agent has yet: Orrery
     * refuses a session with `on`, so a config that set it before the hook shipped stays
     * inactive (#704 review). `experimental` installs it in an agent that takes one, today the
     * Claude and Codex ACP adapters on
     * the daemon's own host, with an adapter and runtime pair and on a platform Orrery's
     * acceptance tests cover (`CLAUDE_HOOK_VERIFIED_PAIRS`, `CODEX_HOOK_VERIFIED_PAIRS`,
     * `*_HOOK_VERIFIED_PLATFORMS`; the runtime's image is hashed from the process the session
     * actually runs). Anywhere else (an SSH host, another adapter, an untested version,
     * runtime or platform, a Codex that does not list the hook as trusted) Orrery refuses the
     * session before giving it work, rather than run it unguarded. `off`, the meaning of
     * leaving it out, sends no hook, so calls the agent allows by its own settings or
     * remembered grants never reach Orrery. See `docs/agent-hook-coverage.md`.
     */
    nativeToolHook: z.enum(["on", "off", "experimental"]).optional(),
    /**
     * Whether Codex runs every command, patch and file request through Orrery's gate in its
     * executor path, into an executor in namespaces Orrery makes and checks (#1026), with nothing
     * to fall back to. **Experimental, and refused for now**: Orrery checks the layout (its own
     * files outside every directory the agent may write), the host and the closed executor,
     * and refuses every session that asks for it with the reasons, since the route is not
     * wired into sessions yet. Never together with `nativeToolHook`. Off when left out.
     */
    codexExecGate: z.enum(["off", "experimental"]).optional(),
    /**
     * Claude Code settings for an agent that is the Claude ACP adapter (#1134), passed to
     * Claude Code through `session/new`'s `_meta.claudeCode.options`. Left out, Claude Code
     * loads every settings source and runs commands unsandboxed, as before. Orrery refuses the
     * session when the agent turns out not to be the Claude adapter, rather than drop them.
     * With `driver: claude-agent-sdk` Orrery passes them to Claude Code itself, and a
     * `settingSources` left out loads none (#1126).
     *
     * - `settingSources`: which of Claude Code's own settings files it loads: `user`
     *   (`~/.claude/settings.json`), `project` (the checkout's `.claude/settings.json`) and
     *   `local` (`.claude/settings.local.json`). `[]` loads none of them, so a checkout cannot
     *   add hooks, MCP servers or allow rules Orrery did not choose. Leaving out `project` also
     *   leaves out CLAUDE.md. Leaving out `project` or `local` turns bypass mode off too, since
     *   the adapter still reads the checkout's initial mode.
     * - `sandbox: on`: Bash commands run in Claude Code's OS sandbox, or the session fails to
     *   start; no command may leave it, Orrery's private paths and the whole store are kept from
     *   its writes, and every command is still asked about as before. It needs
     *   `settingSources: []`, since Claude Code merges sandbox exceptions from every settings
     *   file it loads. With `driver: claude-agent-sdk` it may instead be the sandbox's rules for
     *   this agent (#1136), which turn it on: `writePaths` the sandbox may write beside the
     *   workspace, and `network` (`allowedDomains`, `allowUnixSockets`); see
     *   `ClaudeSandboxRulesSchema`.
     * - `modelFallbackOffer` (`driver: claude-agent-sdk` only, #1135): whether Claude Code's
     *   offer to retry a flagged turn on another model is put to a person. `on` shows each
     *   eligible offer; `off` shows none, and a flagged turn ends with the refusal. Left out it
     *   is off, and the first eligible offer asks a person once whether to turn offers on; Orrery
     *   remembers that answer in its store, and setting it here overrides the answer.
     * - `maxTurns`, `maxBudgetUsd` (`driver: claude-agent-sdk` only, #1138): hard caps that
     *   Claude Code enforces itself in each session Orrery opens for this agent. `maxTurns` is
     *   the most model turns (a model response and its tool calls) one prompt may take;
     *   `maxBudgetUsd` ends the turn once Claude Code's running estimate of its spend, in US
     *   dollars, has passed it: a stop, not a ceiling, since the call that crosses it is spent
     *   in full, and an estimate, not an invoice limit. A cap
     *   hit ends the step with `AGENT_CAP_REACHED`, the cap and the usage so far. With
     *   `sessionMode: per-step` a session is one step; with `per-run` the budget spans the
     *   steps that share the session. A step's `limits` can lower them for that step.
     * - `read` (`driver: claude-agent-sdk` only, #1142): `orrery` takes Claude Code's own `Read`
     *   away and gives Claude Orrery's read tool in its place, so Orrery performs every file read
     *   itself, decided by `permissions` as an ACP agent's `fs/read_text_file` is, bound to the
     *   file it decided and recorded on the step. On Orrery's own machine only; `native`, the
     *   meaning of leaving it out, keeps Claude Code's `Read`.
     * - `prewarm` (`driver: claude-agent-sdk` only, #1143): how many spare Claude Code
     *   processes Orrery keeps started for this agent, 0 to 4, so that a session starts without
     *   waiting for Claude Code to start. Each holds about 250 MB while it waits. Left out it is
     *   0 (off). Spares are started after the agent's first session, kept only while the agent
     *   has sessions (closed after 10 minutes without one), and used only by a session with the
     *   same setup that Orrery starts fresh on its own machine: not for a resumed session, an SSH
     *   host, MCP servers, `read: orrery`, delivered secrets, turn or budget caps (#1138) or the
     *   `project` and `local` settings sources.
     * - `fileCheckpoints` (`driver: claude-agent-sdk` only, #1139): `on` has Claude Code keep a
     *   copy of each file before its edit tools (Edit, Write, NotebookEdit) change it, and Orrery
     *   record a digest of each such file before and after the edit, so that an operator can
     *   restore an interrupted step's files (`runs.restoreFiles`) to what they held when the
     *   step started, but only while every one still holds what Claude's last edit left.
     *   Reviewing the step never touches a file. Files a shell command or another tool changed
     *   are not copied and are not put back; the restore says which calls those were. Off by
     *   default: the copies cost disk and time on every edit.
     */
    claudeCode: z
      .object({
        settingSources: z
          .array(z.enum(["user", "project", "local"]))
          .max(3)
          .refine((s) => new Set(s).size === s.length, { message: "each settings source at most once" })
          .optional(),
        sandbox: z.union([z.enum(["off", "on"]), ClaudeSandboxRulesSchema]).optional(),
        modelFallbackOffer: z.enum(["off", "on"]).optional(),
        maxTurns: z.number().int().positive().optional(),
        maxBudgetUsd: z.number().positive().finite().optional(),
        read: z.enum(["native", "orrery"]).optional(),
        prewarm: z.number().int().min(0).max(4).optional(),
        fileCheckpoints: z.enum(["off", "on"]).optional(),
      })
      .strict()
      .refine(
        (c) =>
          c.sandbox === undefined ||
          c.sandbox === "off" ||
          (c.settingSources !== undefined && c.settingSources.length === 0),
        {
          message:
            "sandbox: on needs settingSources: [] (Claude Code merges sandbox exceptions from every settings file it loads)",
          path: ["settingSources"],
        },
      )
      .optional(),
    /**
     * MCP servers passed in `session/new`. The legacy inline form: each one is on for this
     * agent, as if it were in the catalog and enabled here. `capabilities` below selects from
     * the shared catalog instead (#335).
     */
    mcpServers: z.array(McpServerConfigSchema).default([]),
    /**
     * This agent's scope over the `capabilities` catalog (#335): what it gets by default, and
     * (`available`) what workflows and nodes may turn on for it. See `capabilities.ts`.
     */
    capabilities: AuthorityCapabilityScopeSchema.optional(),
    /** Reuse one ACP session for a whole run, or open a fresh one per step. */
    sessionMode: z.enum(["per-step", "per-run"]).default("per-step"),
    /** Per-turn wall clock limit. */
    turnTimeoutMs: z
      .number()
      .int()
      .positive()
      .default(30 * 60_000),
    /**
     * How long a turn may keep running after `session/cancel` (turn timeout, run
     * cancellation, artifact-present completion) before the agent is treated as
     * wedged and its process killed.
     */
    cancelGraceMs: z.number().int().positive().default(10_000),
    /** Models this agent offers, as declared in config (#186); applied per run in #187. */
    models: z
      .array(z.object({ id: z.string().min(1), name: z.string(), description: z.string().optional() }))
      .optional(),
    /** The model used when a run selects none; one of `models[].id`. */
    defaultModel: z.string().optional(),
    /**
     * At most this many sessions of this agent open at once, across every run (#873), for a
     * provider or account that limits concurrent use. Absent means unlimited, the default.
     */
    maxSessions: z.number().int().positive().optional(),
    /**
     * Diagnostics Orrery keeps about this agent's work (#1000). Absent, or every option `off`,
     * keeps nothing beyond the run log. See `AgentDiagnosticsSchema`.
     */
    diagnostics: AgentDiagnosticsSchema.optional(),
    /**
     * This agent's own memory while project memory is on (#1399, incubating flag
     * `project-memory`): the memory the agent product keeps for itself between sessions, such
     * as Claude Code's auto memory or Codex's memories. With project memory on, Orrery switches it
     * `off` where the agent has a switch Orrery knows, which is the meaning of leaving it out;
     * `on` switches it on instead, for running both side by side. Instruction files in the
     * workspace (`CLAUDE.md`, `AGENTS.md`) are read either way. With the flag off this does
     * nothing and sessions start as before. What Orrery did is recorded on each session's
     * `agent.session.opened` event; the agents it knows are in `docs/agent-support.md`.
     */
    ownMemory: AgentOwnMemoryModeSchema.optional(),
  })
  .superRefine((agent, ctx) => {
    if (
      agent.codexExecGate === "experimental" &&
      (agent.nativeToolHook === "on" || agent.nativeToolHook === "experimental")
    )
      ctx.addIssue({
        code: "custom",
        path: ["codexExecGate"],
        message: "codexExecGate and nativeToolHook are separate routes; an agent takes one of them",
      });
    if (agent.driver === "claude-agent-sdk") {
      if (agent.type !== "acp")
        ctx.addIssue({
          code: "custom",
          path: ["driver"],
          message:
            "driver: claude-agent-sdk runs Claude on this machine; an orrery-daemon agent runs the remote daemon's own agents",
        });
      if (agent.args.length > 0)
        ctx.addIssue({
          code: "custom",
          path: ["args"],
          message: "driver: claude-agent-sdk builds Claude's arguments itself; args do not apply to it",
        });
      // `nativeToolHook` is accepted: Orrery's hook runs in process on this route for every call,
      // whatever it says (#1123), and `on` is refused when the session opens, as on the ACP route.
      if (agent.codexExecGate === "experimental")
        ctx.addIssue({
          code: "custom",
          path: ["codexExecGate"],
          message: "codexExecGate is Codex's gate; driver: claude-agent-sdk runs Claude",
        });
    } else {
      // Caps are enforced by Claude Code on the SDK route (#1138); nothing enforces them elsewhere.
      for (const key of ["maxTurns", "maxBudgetUsd"] as const)
        if (agent.claudeCode?.[key] !== undefined)
          ctx.addIssue({
            code: "custom",
            path: ["claudeCode", key],
            message: `claudeCode.${key} applies only to driver: claude-agent-sdk`,
          });
      if (agent.claudeCode?.read === "orrery")
        ctx.addIssue({
          code: "custom",
          path: ["claudeCode", "read"],
          message:
            "read: orrery needs driver: claude-agent-sdk; over ACP the Claude adapter reads files itself and never asks Orrery to",
        });
      // Over ACP, Claude Code's checkpoints are not offered to its client: nothing could wind back.
      if (agent.claudeCode?.fileCheckpoints === "on")
        ctx.addIssue({
          code: "custom",
          path: ["claudeCode", "fileCheckpoints"],
          message:
            "fileCheckpoints: on needs driver: claude-agent-sdk, the only route that can wind Claude's edits back",
        });
    }
    if (agent.driver === "codex-app-server") {
      if (agent.nativeToolHook === "on" || agent.nativeToolHook === "experimental")
        ctx.addIssue({
          code: "custom",
          path: ["driver"],
          message: "driver: codex-app-server does not take nativeToolHook yet (#1161); an agent takes one of them",
        });
      // Claude Code's settings reach only the Claude ACP adapter; this route would drop them.
      if (agent.claudeCode !== undefined)
        ctx.addIssue({
          code: "custom",
          path: ["claudeCode"],
          message: "claudeCode applies only to the Claude ACP adapter, not to driver: codex-app-server",
        });
    }
    if (agent.type === "acp") {
      if (agent.command.length === 0 && agent.driver !== "claude-agent-sdk")
        ctx.addIssue({
          code: "custom",
          path: ["command"],
          message:
            agent.driver === "codex-app-server"
              ? "driver: codex-app-server needs the Codex CLI to start (codex, or a path to it)"
              : "an ACP agent needs the command that starts it",
        });
      for (const key of ["profile", "pool", "workflow", "promptVar", "gitRef"] as const)
        if (agent[key] !== undefined)
          ctx.addIssue({ code: "custom", path: [key], message: `${key} applies only to type: orrery-daemon` });
      return;
    }
    if (agent.profile === undefined && agent.pool === undefined)
      ctx.addIssue({
        code: "custom",
        path: ["profile"],
        message: "an orrery-daemon agent needs the remote profile it delegates to",
      });
    if (agent.profile !== undefined && agent.pool !== undefined)
      ctx.addIssue({
        code: "custom",
        path: ["pool"],
        message: "an orrery-daemon agent delegates to one remote profile or one pool, not both",
      });
    if (agent.pool !== undefined && agent.sessionMode === "per-run")
      ctx.addIssue({
        code: "custom",
        path: ["sessionMode"],
        message:
          "a pool agent opens a session per step, so each step can go to a member with room and stay with it; use sessionMode: per-step",
      });
    if (agent.workflow === undefined)
      ctx.addIssue({
        code: "custom",
        path: ["workflow"],
        message: "an orrery-daemon agent needs the remote workflow it runs",
      });
    if (agent.nativeToolHook === "on" || agent.nativeToolHook === "experimental")
      ctx.addIssue({
        code: "custom",
        path: ["nativeToolHook"],
        message: "an orrery-daemon agent runs the remote daemon's own agents; Orrery's tool hook does not apply to it",
      });
    if (agent.codexExecGate === "experimental")
      ctx.addIssue({
        code: "custom",
        path: ["codexExecGate"],
        message: "an orrery-daemon agent runs the remote daemon's own agents; Orrery's Codex gate does not apply to it",
      });
    if (agent.driver === "codex-app-server")
      ctx.addIssue({
        code: "custom",
        path: ["driver"],
        message:
          "an orrery-daemon agent runs the remote daemon's own agents; the Codex app-server driver does not apply to it",
      });
    if (agent.mcpServers.length > 0 || agent.capabilities !== undefined)
      ctx.addIssue({
        code: "custom",
        path: [agent.mcpServers.length > 0 ? "mcpServers" : "capabilities"],
        message: "an orrery-daemon agent runs the remote daemon's own agents; give capabilities to those",
      });
    if (agent.diagnostics?.toolCalls === "keep")
      ctx.addIssue({
        code: "custom",
        path: ["diagnostics", "toolCalls"],
        message:
          "an orrery-daemon agent runs the remote daemon's own agents; keep their tool calls on the remote daemon",
      });
    if (agent.ownMemory !== undefined)
      ctx.addIssue({
        code: "custom",
        path: ["ownMemory"],
        message: "an orrery-daemon agent runs the remote daemon's own agents; set ownMemory on those",
      });
  });
export type AgentSpec = z.infer<typeof AgentSpecSchema>;

/** How a workflow node picks an agent: by id, or by role (resolved from config). */
export const AgentSelectorSchema = z.union([
  z.string().min(1),
  z.object({ id: z.string().min(1) }),
  z.object({ role: z.string().min(1) }),
]);
export type AgentSelector = z.infer<typeof AgentSelectorSchema>;

/**
 * A session configuration option an agent advertises (ACP "Session Config Options"): a model
 * list, a mode, a reasoning level. Orrery's own shape, so the engine does not depend on the SDK's
 * — `normalizeConfigOption` in `@orrery/agents` converts. An agent's legacy `modes` arrive here as
 * one select with `category: "mode"`.
 */
export const SessionConfigSelectOptionSchema = z.object({
  value: z.string(),
  name: z.string(),
  description: z.string().optional(),
});
export type SessionConfigSelectOption = z.infer<typeof SessionConfigSelectOptionSchema>;

export const SessionConfigSelectGroupSchema = z.object({
  group: z.string(),
  name: z.string(),
  options: z.array(SessionConfigSelectOptionSchema),
});
export type SessionConfigSelectGroup = z.infer<typeof SessionConfigSelectGroupSchema>;

const sessionConfigOptionBase = {
  id: z.string().min(1),
  name: z.string(),
  description: z.string().optional(),
  /** "mode" | "model" | "model_config" | "thought_level", or an agent's own. */
  category: z.string().optional(),
};

export const SessionConfigOptionSchema = z.discriminatedUnion("type", [
  z.object({
    type: z.literal("select"),
    ...sessionConfigOptionBase,
    currentValue: z.string(),
    options: z.union([z.array(SessionConfigSelectOptionSchema), z.array(SessionConfigSelectGroupSchema)]),
  }),
  z.object({ type: z.literal("boolean"), ...sessionConfigOptionBase, currentValue: z.boolean() }),
]);
export type SessionConfigOption = z.infer<typeof SessionConfigOptionSchema>;

/** Every value a select offers, flattening groups. Empty for a boolean. */
export function configOptionValues(option: SessionConfigOption): SessionConfigSelectOption[] {
  if (option.type !== "select") return [];
  return option.options.flatMap((o) => ("group" in o ? o.options : [o]));
}
