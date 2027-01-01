/**
 * `orrery.config.yaml` - project-level configuration.
 *
 * Everything the engine needs to know about *where* agents run and *which*
 * agents fill which roles lives here, so workflow definitions stay portable
 * between machines and teams.
 */
import { z } from "zod";
import {
  AgentSpecSchema,
  CapabilitiesConfigSchema,
  HostSpecSchema,
  LOCAL_HOST_ID,
  RemoteDaemonSpecSchema,
  RemotePoolSpecSchema,
  SecretsConfigSchema,
  validateCapabilitiesConfig,
  validateSecretReferences,
} from "./model/agent.js";
import { RiskMatrixInputSchema, SchedulingPolicySchema } from "./model/plan.js";
import { experimentalOptIns, FEATURES } from "./features.js";
import { HooksConfigSchema } from "./hooks/config.js";
import { HOOKS_FLAG_OFF_MESSAGE, hooksEnabled } from "./hooks/older-releases.js";
import { hookSecretIssues } from "./hooks/secret-refs.js";
import { hookHttpUrlMessage, hookHttpUrlRefusal } from "./hooks/http-url.js";
import { hookMcpServerIssue } from "./hooks/tool-handlers.js";
import { PeerCollaborationConfigSchema } from "./peers/collaboration.js";
import { FeedbackTriggersConfigSchema } from "./model/feedback-triggers.js";
import { RUN_TURN_LIMIT_MAX } from "./model/one-off.js";

/**
 * `experimental:` - the owner's opt-ins to `experimental` feature flags (packages/core/src/features.ts),
 * by flag name: `experimental: { claude-agent-sdk: true }`. Each is off unless set to `true` here.
 * A name that is not an experimental flag is refused, so a typo or an incubating flag (which only a
 * developer's environment turns on) fails loudly instead of reading as on.
 */
export const ExperimentalOptInsSchema = z.record(
  z.string().superRefine((name, ctx) => {
    const flag = FEATURES.find((candidate) => candidate.name === name);
    if (flag?.stage === "experimental" || flag?.stage === "stable") return;
    const known = FEATURES.filter((candidate) => candidate.stage === "experimental").map((candidate) => candidate.name);
    ctx.addIssue({
      code: "custom",
      message: flag
        ? `"${name}" is ${flag.stage}, not experimental: it cannot be turned on from configuration`
        : `"${name}" is not an experimental feature; known: ${known.join(", ") || "none"}`,
    });
  }),
  z.boolean(),
);

export const WorkspaceProviderConfigSchema = z.discriminatedUnion("provider", [
  /** Use `root` (or the current directory) as-is for every run. */
  z.object({ provider: z.literal("local"), root: z.string().optional(), hostId: z.string().default(LOCAL_HOST_ID) }),
  /** One git worktree + branch per work item under `worktreeRoot`. */
  z.object({
    provider: z.literal("git-worktree"),
    repo: z.string(),
    worktreeRoot: z.string().optional(),
    baseBranch: z.string().default("main"),
    branchPrefix: z.string().default("orrery/"),
    /** Opt-in owned direct/root worktrees on the built-in local Linux host. */
    isolateRoots: z.boolean().optional(),
    /** The git remote a delegated run's named ref is fetched from (#883). Default `origin`. */
    fetchRemote: z.string().min(1).optional(),
    /**
     * The refs a delegated run may name (#883): fully qualified (`refs/heads/main`), or a
     * prefix ending in `/*` (`refs/heads/release/*`). Absent or empty, every ref is refused.
     */
    allowedRefs: z
      .array(
        z.string().regex(/^refs\/(?:heads|tags)\/(?:[A-Za-z0-9._+@-]+\/)*(?:[A-Za-z0-9._+@-]+|\*)$/, {
          message: "a fully qualified branch or tag (refs/heads/… or refs/tags/…), or a prefix ending in /*",
        }),
      )
      .optional(),
    hostId: z.string().default(LOCAL_HOST_ID),
  }),
  /** Inside a Kepler task: reuse the task's worktrees. */
  z.object({
    provider: z.literal("kepler"),
    taskDir: z.string().optional(),
    hostId: z.string().default(LOCAL_HOST_ID),
  }),
]);
export type WorkspaceProviderConfig = z.infer<typeof WorkspaceProviderConfigSchema>;

/**
 * `mobile.push` (#475): the push provider attention alerts go through. Secrets are named by
 * file, never written here: the relay credential's file, and the APNs signing key's `.p8`. A
 * relative path is resolved against the config file's directory.
 *
 * - `relay`: HTTPS to the push-only relay Worker (`tools/deploy/push-relay`), which holds the
 *   APNs key and the FCM service account (#1848) and sends each device's address to its own
 *   service. The daemon holds only its relay credential.
 * - `apns`: the daemon signs and calls APNs itself, for a host that holds its own key. It cannot
 *   send to an Android (FCM) address.
 */
export const MobilePushConfigSchema = z.discriminatedUnion("provider", [
  z.object({ provider: z.literal("none") }).strict(),
  z
    .object({
      provider: z.literal("relay"),
      /** The relay's base URL. `https:` only. */
      url: z
        .string()
        .url()
        .refine((url) => url.startsWith("https://"), "the relay URL must be https"),
      /** A file holding this daemon's relay credential (a bearer token), and nothing else. */
      credentialFile: z.string().min(1),
    })
    .strict(),
  z
    .object({
      provider: z.literal("apns"),
      /** The APNs auth key (`AuthKey_<keyId>.p8`), PKCS#8 PEM. */
      keyFile: z.string().min(1),
      /** The key's ten-character id. */
      keyId: z.string().regex(/^[A-Z0-9]{10}$/, "an APNs key id is ten capital letters and digits"),
      /** The Apple developer team id. */
      teamId: z.string().regex(/^[A-Z0-9]{10}$/, "an Apple team id is ten capital letters and digits"),
      /** The app's bundle id, sent as `apns-topic`. */
      topic: z
        .string()
        .regex(/^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$/)
        .max(255),
    })
    .strict(),
]);
export type MobilePushConfig = z.infer<typeof MobilePushConfigSchema>;

export const HumanInputConfigSchema = z.discriminatedUnion("mode", [
  /**
   * Gates/decisions needing a human answer park the run (`run.paused`, the process exits);
   * `orrery answer <requestId> <option>` records the answer from any process and resumes it.
   * Agent `ask` permissions cannot be parked and are cancelled.
   */
  z.object({ mode: z.literal("pause") }),
  /** Interactive prompt on the terminal (CLI). */
  z.object({ mode: z.literal("cli") }),
  /**
   * Pick the first option (or `option`) for gates and questions. For unattended demos and
   * tests. An agent `ask` permission is *refused* rather than auto-allowed unless `option`
   * names one of the ids the agent offered — there is nobody here to approve it (#140).
   */
  z.object({ mode: z.literal("auto"), option: z.string().optional() }),
]);
export type HumanInputConfig = z.infer<typeof HumanInputConfigSchema>;

/** The names config discovery looks for in each directory, in order. */
export const CONFIG_FILENAMES: readonly string[] = ["orrery.config.yaml", "orrery.config.yml", "orrery.config.json"];
/**
 * The same names before the rename to Orrery. Discovery refuses one that has no current name
 * beside it, rather than start without it. A config named explicitly may still have such a name:
 * app workspaces and servers set up on 0.8 keep theirs, so agents may not write them either.
 */
export const LEGACY_CONFIG_FILENAMES: readonly string[] = [
  "orca.config.yaml", // rename-keep: pre-rename config name
  "orca.config.yml", // rename-keep: pre-rename config name
  "orca.config.json", // rename-keep: pre-rename config name
];

/** The config version that may hold `command` permission rules (#702). */
export const CONFIG_COMMAND_RULES_VERSION = 2;

/**
 * The config version that may hold `hooks:` (#1933, experimental flag `hooks`). Releases without
 * hooks accept only 1 and 2 and drop keys they do not know, so they would run without the hooks'
 * gates; asking for 3 makes them refuse the file instead (`hooks/older-releases.ts`).
 */
export const CONFIG_HOOKS_VERSION = 3;

export const OrreryConfigSchema = z
  .object({
    /**
     * 1, or 2 when an agent's permission rules use `command` (#702). Releases before 0.8 accept
     * only 1 and drop keys they do not know, so they would read `{kind: execute, command: "npm *"}`
     * as every command; asking for 2 makes them refuse the file instead. 3 when the file has
     * `hooks:` (#1933), which only a process with the experimental `hooks` flag on accepts.
     */
    version: z
      .union([z.literal(1), z.literal(CONFIG_COMMAND_RULES_VERSION), z.literal(CONFIG_HOOKS_VERSION)])
      .default(1),
    /** Where event logs, artifacts and indexes are stored (relative to the config file). */
    storeDir: z.string().default(".orrery"),
    admissionRetry: z
      .object({
        maxClaimsPerWorkspace: z.number().int().positive().default(100_000),
        maxClaimsPerPrincipal: z.number().int().positive().default(10_000),
      })
      .optional(),
    /**
     * Daemon-wide ceilings (#873). Absent means unlimited, the default: a cap applies only when
     * it is written here, and none is derived from the machine. Per-agent and per-host caps are
     * `agents[].maxSessions` and `hosts[].maxSessions`.
     */
    limits: z
      .object({
        /** At most this many agent sessions open at once in this daemon, across every run. */
        maxAgentSessions: z.number().int().positive().optional(),
        /**
         * How long a step may wait for an agent slot before it fails with `STEP_TIMEOUT`. Absent
         * means no deadline: a long queue drains however long the turns ahead of it take. Set it
         * to bound waits the queue reports as possibly never granted (per-run sessions of runs
         * that are themselves waiting).
         */
        agentSlotWaitMs: z.number().int().positive().optional(),
      })
      .optional(),
    /**
     * Outbound MCP servers and skills agents may be given, and the workspace scope that every
     * agent starts from (#335). Agents, workflows and nodes select from this catalog.
     */
    capabilities: CapabilitiesConfigSchema.optional(),
    /**
     * Where each referenced credential lives, and on which host (#336). Env values elsewhere
     * name one as `{ secret: <id> }`; the value is read on that host when it is needed.
     */
    secrets: SecretsConfigSchema.optional(),
    /**
     * Review judges (#701). `plainRules.judge` configures the hosted judge for plain-language
     * permission rules; it is validated where it is used (`@orrery/agents`). A session gets a judge
     * only once the owner's grant and the daily budget are in place too (docs/plain-language-rules.md).
     */
    review: z
      .object({
        plainRules: z
          .object({
            judge: z.unknown().optional(),
            /**
             * The owner's opt-in to automatic decisions (#701 activation review): only `true` lets a judge be
             * prepared for a session at all. Absent or `false` (every config written before activation), nothing is
             * sent to the judge and every call a plain-language rule would cover goes to a person, whatever else is
             * set up. Pinned per run like the rest of `plainRules`; a change through the daemon needs
             * `permissions.grant`. Set it back to `false` (or remove it) to turn the judge off for new runs.
             */
            enabled: z.boolean().optional(),
            /**
             * Experimental, each off by default (#701, Cal 2026-11-23): kinds of call beyond reads and
             * searches a judge may be asked about. Each also needs its own owner disclosure grant
             * (`orrery auth issue --judge-disclosure --judge-disclosure-kind ...`).
             *
             * - `edits`: advisory only (#701 review). A write Orrery performs itself through its file
             *   gate, to an existing file it resolved in the workspace: the judge's view is shown with
             *   the ask, and you answer it. A path does not show what a write changes.
             * - `mcpCalls`: a call to a tool on an MCP server Orrery runs, by a rule naming that server
             *   and tool in `mcp`; a covered verdict allows that one call once, while it stays
             *   eligible. Agent-reported MCP calls still ask.
             * - `commands`: advisory only. The judge's view is shown with the ask, and you answer it.
             * - `networkHosts`: network access an agent asks for, by a rule with `network` (#1184, #1150):
             *   the judge sees only the host and protocol, and a covered verdict allows that one access
             *   once. Never a standing host grant: the next access asks again.
             * - `outsidePaths`, `plans`, `elicitations`, `incomingPrompts` (#1151, #1152): advisory
             *   only, by a rule with `advice` naming the kind. The judge's view of an ask to reach a
             *   path outside the workspace, a plan put to you for approval, an MCP server's form or
             *   sign-in page, or a prompt a run received from elsewhere is shown or recorded; it
             *   never answers, allows or blocks anything.
             *
             * A judge's answer is never saved as a standing grant, and typed deny and ask rules
             * still decide first.
             */
            experimental: z
              .object({
                kinds: z
                  .object({
                    edits: z.boolean().optional(),
                    mcpCalls: z.boolean().optional(),
                    commands: z.boolean().optional(),
                    networkHosts: z.boolean().optional(),
                    outsidePaths: z.boolean().optional(),
                    plans: z.boolean().optional(),
                    elicitations: z.boolean().optional(),
                    incomingPrompts: z.boolean().optional(),
                  })
                  .strict()
                  .optional(),
              })
              .strict()
              .optional(),
          })
          .optional(),
      })
      .optional(),
    hosts: z.array(HostSpecSchema).default([{ id: LOCAL_HOST_ID, type: "local" }]),
    agents: z.array(AgentSpecSchema).default([]),
    /** Other Orrery daemons that `type: orrery-daemon` agents delegate steps to (#883). */
    remotes: z.array(RemoteDaemonSpecSchema).default([]),
    /**
     * Named groups of `remotes` that `type: orrery-daemon` agents target with `pool:` (#1237,
     * experimental flag `tailnet-hosts`).
     */
    pools: z.array(RemotePoolSpecSchema).default([]),
    /**
     * The daemon dashboard (#2012, experimental flag `daemon-dashboard`; read only with it on).
     * `members` names the `remotes` this daemon reads for its dashboard, at most 16: with any, it
     * is a hub, and its `dashboard.fleet` shows each member's last overview and how fresh it is.
     * Each member is read with the credential `orrery remote enroll <id> --dashboard` issued, and
     * with nothing else. Read when the daemon starts.
     */
    dashboard: z
      .object({
        members: z.array(z.string().min(1)).max(16).default([]),
      })
      .strict()
      .optional(),
    /** Explicit role -> agent id mapping. Falls back to the first agent listing the role. */
    roles: z.record(z.string(), z.string()).default({}),
    /** Glob patterns (relative to the config file) for workflow YAML files. */
    workflows: z.array(z.string()).default(["workflows/**/*.yaml", "workflows/**/*.yml"]),
    /** Glob patterns for prompt template markdown files. */
    templates: z.array(z.string()).default(["templates/**/*.md"]),
    program: z
      .object({
        /** Workflow that accepts a Request and decomposes it. */
        workflow: z.string().default("program"),
        /** Workflow run per work item. */
        itemWorkflow: z.string().default("ai-sdlc"),
      })
      .default({ workflow: "program", itemWorkflow: "ai-sdlc" }),
    /** Long-term planning defaults applied to plans created by Orrery (see docs/PLANNING.md). */
    planning: z
      .object({
        /** Plan requests join unless the request says otherwise (`--var plan=<key>`). */
        plan: z.string().default("default"),
        planName: z.string().default("Default plan"),
        policy: SchedulingPolicySchema.partial().default({}),
        /** Partial: thresholds left out follow `scale` (see `RiskMatrixConfigSchema`). */
        riskMatrix: RiskMatrixInputSchema.default({}),
      })
      .default({ plan: "default", planName: "Default plan", policy: {}, riskMatrix: {} }),
    workspace: WorkspaceProviderConfigSchema.default({ provider: "local", hostId: LOCAL_HOST_ID }),
    humanInput: HumanInputConfigSchema.default({ mode: "pause" }),
    /** Plugin module specifiers (ESM) loaded at startup; see docs/EXTENSIBILITY.md. */
    plugins: z.array(z.string()).default([]),
    /**
     * Opt-ins to experimental features, by flag name, each off unless `true` (`ExperimentalOptInsSchema`).
     * `claude-agent-sdk` lets agents with `driver: claude-agent-sdk` run; that integration is not
     * officially approved by Anthropic and is used at your own risk. `codex-app-server` lets agents
     * with `driver: codex-app-server` run. Read when each session opens, so an applied edit reaches
     * the next session.
     */
    experimental: ExperimentalOptInsSchema.optional(),
    /**
     * Peer collaboration (#373, experimental flag `peer-collaboration`; ADR 0013): the groups a
     * workflow's agent nodes may join and the workspace's mailbox limits. Read only with the flag
     * on; absent, no node may collaborate.
     */
    collaboration: PeerCollaborationConfigSchema.optional(),
    /**
     * Feedback triggers' daemon settings (#1852, experimental flag `feedback-triggers`;
     * docs/feedback-triggers.md): read only with the flag on, when `orrery serve` starts. Absent:
     * verify evidence is provisional and every push is held. `verifyIsolation.toolchain` turns on
     * sealed verify where the host offers it (`FeedbackTriggersConfigSchema`).
     */
    feedbackTriggers: FeedbackTriggersConfigSchema.optional(),
    /**
     * Hooks (#1933, experimental flag `hooks`; docs/hooks.md): handlers the owner configures and
     * trusts at Orrery's lifecycle points. Needs `version: 3`, and is refused while the flag is off.
     */
    hooks: HooksConfigSchema.optional(),
    /** Project memory (#1395, #1396; experimental flag `project-memory`): read only with the flag on. */
    memory: z
      .object({
        /**
         * Whether entries marked `private` may be given to agent sessions in this workspace. Orrery
         * does not know whether a repository is public, so the default is that they may not.
         */
        privateEntries: z.boolean().default(false),
        /**
         * The remote that names this workspace's repository, for entries placed in a repo. Set
         * here by the owner, never read from the checkout, which an agent can change. Absent:
         * no entry is placed in a repo here, and repo entries reach no session here.
         */
        repo: z.string().optional(),
        /** A step's brief, pinned core included, in tokens (estimated at four characters each). */
        briefTokens: z.number().int().positive().max(8000).default(1500),
        /**
         * Whether agent steps may search project memory mid-turn with Orrery's `memory_search` tool
         * (#1398). A separate disclosure path from the brief, so off unless the owner opts in.
         */
        search: z.boolean().default(false),
        /**
         * Whether agent steps may leave marks on the record and propose notes, with Orrery's
         * `memory_mark` and `memory_propose` tools (#1401). Off unless the owner opts in.
         */
        marks: z.boolean().default(false),
        /**
         * Pause learning (#1403): no consolidation and no admission while on, so nothing new is
         * learned or made active; what memory holds is still read, briefed and searched.
         */
        learningPaused: z.boolean().default(false),
        /**
         * How a learned note becomes active (#1403): `ask` (default), a person accepts every one;
         * `auto`, the admission policy makes the narrowest ones active, those their owner said word
         * for word in two different actions (undoable from the digest). One name per method in
         * `MEMORY_ADMISSION_METHODS` (memory/admission.ts), which must name exactly these; it applies
         * only while the run's admitted configuration agrees.
         */
        admission: z.enum(["ask", "auto"]).default("ask"),
        /**
         * Consolidation (#1402): after a request ends, a built-in workflow reads its record and
         * proposes notes for the person it worked for. It spends an agent turn per request, so it
         * is off unless the owner opts in. It runs only in the daemon that owns the workspace.
         */
        consolidate: z
          .object({
            enabled: z.boolean().default(false),
            /** The workflow that consolidates; the shipped one is `memory-consolidate`. */
            workflow: z.string().min(1).default("memory-consolidate"),
            /** The agent that fills the workflow's `reviewer` role in this run only; absent: the config's reviewer. */
            agent: z.string().min(1).optional(),
            /** The model it runs, for that agent. */
            model: z.string().min(1).optional(),
            /**
             * An evidence-size limit: the most of a request's record the agent is shown, in
             * characters. It bounds the input, not what the agent turn costs (that is `maxBudgetUsd`).
             */
            evidenceChars: z.number().int().positive().max(100_000).default(24_000),
            /**
             * The per-request spend cap, in US dollars: the most one request's consolidation may
             * spend, all its attempts together. Each attempt's agent turn is capped at what is
             * left, and a request with nothing left is not tried again. Claude Code enforces the
             * cap on its estimate of the spend (the call that crosses it is spent), so only an
             * agent with `driver: claude-agent-sdk` can consolidate under it; any other agent is
             * refused before it starts, never run uncapped. Absent: no spend cap.
             */
            maxBudgetUsd: z.number().positive().finite().max(100).optional(),
          })
          .default({ enabled: false, workflow: "memory-consolidate", evidenceChars: 24_000 }),
        /**
         * The promotion ladder's rules (#1404; `memory/promotion.ts`), applied after each
         * consolidation. Starting values from the design, to be tuned against the benchmark.
         */
        promotion: z
          .object({
            /**
             * The kinds the promotion policy may pin to the core (L3) by itself, once a note is
             * read and confirmed often enough. Empty (the default): every pin is a person's, and a
             * note that qualifies is only suggested. Kinds are written out here, as in
             * `MemoryKindSchema` (which this file does not import), less `person`: a note about a
             * person is never pinned by a policy.
             */
            pinKinds: z.array(z.enum(["preference", "convention", "lesson", "rationale", "context"])).default([]),
            /** How many times later work must have confirmed a note before it may be pinned. */
            pinConfirmations: z.number().int().positive().max(1000).default(2),
            /** How many briefs or search results must have carried a note before it may be pinned. */
            pinReads: z.number().int().positive().max(100_000).default(5),
            /** An inferred note never confirmed and not read for this many days fades (is marked stale). */
            fadeDays: z.number().int().positive().max(3650).default(90),
          })
          .default({ pinKinds: [], pinConfirmations: 2, pinReads: 5, fadeDays: 90 }),
      })
      .optional(),
    /** The mobile companion (#475; experimental flag `mobile-companion`): read only with the flag on. */
    mobile: z
      .object({
        /**
         * How attention alerts leave the daemon. Read when `orrery serve` starts. Absent or `none`:
         * phones can register, and nothing is sent.
         */
        push: MobilePushConfigSchema.optional(),
      })
      .strict()
      .optional(),
    /**
     * The coordinator agent (#1881; incubating flag `coordinator`, ADR 0014): read only with the
     * flag on. Like every setting outside `RELOADABLE_CONFIG_FIELDS`, an edit applies when the
     * daemon restarts.
     */
    coordinator: z
      .object({
        /**
         * The `agents[]` id that hosts the coordinator's session. Absent: no coordinator agent, so a
         * person's message is recorded and no turn starts. The agent must be one whose route can
         * take its own tools away (see `ownTools` in `@orrery/agents`); any other is refused when
         * the first turn opens it, with the reason.
         */
        agent: z.string().min(1).optional(),
        /**
         * How many coordinator sessions may be live at once. Each holds a slot reserved for the
         * coordinator, outside `limits.maxAgentSessions` and every agent and host cap, so a daemon
         * whose slots are all busy can still be asked what is running.
         */
        maxLiveSessions: z.number().int().positive().max(16).default(1),
        /** A live session with no turn for this long is closed; its thread stays. */
        idleCloseMinutes: z
          .number()
          .int()
          .positive()
          .max(24 * 60)
          .default(10),
        /**
         * Once the messages a thread has not summarized yet hold this many characters, the turn
         * that crossed it ends by asking the session's model for a summary (`thread.summarized`), and
         * a fresh session is primed from that summary and what follows it rather than from every
         * message. The summary is labelled as the model's, never as a record. `0`: never summarize.
         */
        summaryAfterChars: z.number().int().min(0).max(1_000_000).default(24_000),
        /**
         * A closed thread's content is purged this many days after it closed: its journal keeps only
         * ids, owner, event types and times (`thread.redacted`). A thread with an action that is not
         * settled is kept until it is. `0`: keep closed threads forever.
         */
        retentionDays: z.number().int().min(0).max(36_500).default(30),
        /**
         * How long a proposed action waits for a person before it expires (into `expired`, never a
         * yes): 24 hours by default, at most 7 days (#1885).
         */
        actionExpiryMinutes: z
          .number()
          .int()
          .positive()
          .max(7 * 24 * 60)
          .default(24 * 60),
        /**
         * What the gateway does with each side-effect class of tool. `read` runs as the thread's
         * owner (`allow`) or is not offered (`deny`). The other classes become actions that wait for
         * a person (`ask`, the action gate, #1885) or are not offered (`deny`). The one exception,
         * `memory_propose` (#1905, ADR 0014), is a private pending write for the owner to accept in
         * the memory review, not an action; it is offered only under `mutate: ask`, and never under
         * `mutate: deny`.
         */
        approvals: z
          .object({
            read: z.enum(["allow", "deny"]).default("allow"),
            message: z.enum(["ask", "deny"]).default("ask"),
            mutate: z.enum(["ask", "deny"]).default("ask"),
            run: z.enum(["ask", "deny"]).default("ask"),
          })
          .strict()
          .default({ read: "allow", message: "ask", mutate: "ask", run: "ask" }),
        /**
         * The daemons this coordinator reaches as linked daemons (#1898): ids from `remotes[]`, each
         * enrolled for the coordinator (`orrery remote enroll <id> --coordinator`), listed by
         * `list_daemons` in this order after this daemon. Not a `peers:` key: peers belong to peer
         * collaboration. A tailnet-bound remote also needs the `tailnet-hosts` feature.
         */
        linkedDaemons: z
          .array(z.string().regex(/^[a-z0-9][a-z0-9-]{0,62}$/, "a remotes[] id"))
          .max(16)
          .default([]),
        /**
         * The limits of a mandate (#1894): the most actions one may cover and the longest it may
         * last. A mandate request over either is refused, and a person can only narrow one. A
         * mandate covers only what an `ask` class above offers, and never an answer, a revision,
         * publishing or a draft. `maxActions: 0` turns mandates off: `request_mandate` is not
         * offered and no mandate covers anything, so every change is an ordinary card.
         */
        mandates: z
          .object({
            maxActions: z.number().int().min(0).max(200).default(20),
            maxHours: z
              .number()
              .int()
              .positive()
              .max(7 * 24)
              .default(24),
          })
          .strict()
          .default({ maxActions: 20, maxHours: 24 }),
        /**
         * One-off workflows (#2445, incubating `one-off-workflows`): the most agent turns a one-off
         * run may take when its proposal names no limit. Unset: `ONE_OFF_DEFAULT_MAX_TURNS`. The
         * approval card always shows the limit that applies.
         */
        oneOffMaxTurns: z.number().int().min(1).max(RUN_TURN_LIMIT_MAX).optional(),
      })
      .strict()
      .optional(),
  })
  .superRefine((config, ctx) => {
    if (config.coordinator?.agent !== undefined && !config.agents.some((a) => a.id === config.coordinator!.agent))
      ctx.addIssue({
        code: "custom",
        path: ["coordinator", "agent"],
        message: `no agents[] entry has id ${config.coordinator.agent}`,
      });
    // Linked daemons (#1898) are configured remotes, each named once.
    for (const [index, id] of (config.coordinator?.linkedDaemons ?? []).entries()) {
      if (!config.remotes.some((r) => r.id === id))
        ctx.addIssue({
          code: "custom",
          path: ["coordinator", "linkedDaemons", index],
          message: `no remotes[] entry has id ${id}`,
        });
      else if (config.coordinator!.linkedDaemons.indexOf(id) !== index)
        ctx.addIssue({
          code: "custom",
          path: ["coordinator", "linkedDaemons", index],
          message: `${id} is listed twice`,
        });
    }
    // Catalog references in the config scopes are checked here, so a typo fails the config
    // rather than the first run that reaches the agent (#335).
    for (const issue of [...validateCapabilitiesConfig(config).errors, ...validateSecretReferences(config)])
      ctx.addIssue({ code: "custom", path: issue.path.split("."), message: issue.message });
    const remotes = new Set<string>();
    config.remotes.forEach((remote, i) => {
      if (remotes.has(remote.id))
        ctx.addIssue({ code: "custom", path: ["remotes", i, "id"], message: `duplicate remote id ${remote.id}` });
      remotes.add(remote.id);
      if (remote.tailnet && remote.jump)
        ctx.addIssue({
          code: "custom",
          path: ["remotes", i, "tailnet"],
          message: `remote ${remote.id} is bound to a tailnet node, which is dialled directly: remove jump`,
        });
    });
    if (config.version < CONFIG_COMMAND_RULES_VERSION)
      config.agents.forEach((agent, i) =>
        agent.permissions.rules.forEach((rule, j) => {
          if (rule.match.command !== undefined)
            ctx.addIssue({
              code: "custom",
              path: ["agents", i, "permissions", "rules", j, "match", "command"],
              message: `a command rule needs version: ${CONFIG_COMMAND_RULES_VERSION} at the top of the config, so releases before 0.8 refuse it rather than read it as every command`,
            });
        }),
      );
    if (config.hooks !== undefined || config.version === CONFIG_HOOKS_VERSION) {
      if (!hooksEnabled(experimentalOptIns(config)))
        ctx.addIssue({
          code: "custom",
          path: [config.hooks !== undefined ? "hooks" : "version"],
          message: HOOKS_FLAG_OFF_MESSAGE,
        });
      else if (config.hooks !== undefined && config.version !== CONFIG_HOOKS_VERSION)
        ctx.addIssue({
          code: "custom",
          path: ["version"],
          message: `hooks need version: ${CONFIG_HOOKS_VERSION} at the top of the config, so releases without hooks refuse the file rather than run without them`,
        });
      else
        config.hooks?.list?.forEach((hook, i) => {
          for (const issue of hookSecretIssues(hook, config))
            ctx.addIssue({ code: "custom", path: ["hooks", "list", i, ...issue.path], message: issue.message });
          // The allow-list, checked here and again at every send (#1942).
          const refusal = hook.http ? hookHttpUrlRefusal(hook.http.url, config.hooks?.http?.allowedUrls) : undefined;
          if (refusal)
            ctx.addIssue({
              code: "custom",
              path: ["hooks", "list", i, "http", "url"],
              message: hookHttpUrlMessage(refusal),
            });
          // An mcp hook's server comes from the capability catalog (#1943).
          const missing = hook.mcp ? hookMcpServerIssue(hook.mcp.server, config.capabilities) : undefined;
          if (missing) ctx.addIssue({ code: "custom", path: ["hooks", "list", i, "mcp", "server"], message: missing });
        });
    }
    const pools = new Set<string>();
    config.pools.forEach((pool, i) => {
      if (pools.has(pool.id))
        ctx.addIssue({ code: "custom", path: ["pools", i, "id"], message: `duplicate pool id ${pool.id}` });
      pools.add(pool.id);
      const members = new Set<string>();
      pool.remotes.forEach((member, j) => {
        if (!remotes.has(member))
          ctx.addIssue({
            code: "custom",
            path: ["pools", i, "remotes", j],
            message: `no remotes[] entry has id ${member}`,
          });
        if (members.has(member))
          ctx.addIssue({
            code: "custom",
            path: ["pools", i, "remotes", j],
            message: `remote ${member} is listed twice in pool ${pool.id}`,
          });
        members.add(member);
      });
      const draining = new Set<string>();
      pool.draining?.forEach((member, j) => {
        if (!members.has(member))
          ctx.addIssue({
            code: "custom",
            path: ["pools", i, "draining", j],
            message: `remote ${member} is not a member of pool ${pool.id}, so it cannot be draining there`,
          });
        if (draining.has(member))
          ctx.addIssue({
            code: "custom",
            path: ["pools", i, "draining", j],
            message: `remote ${member} is listed twice under draining in pool ${pool.id}`,
          });
        draining.add(member);
      });
    });
    const members = new Set<string>();
    config.dashboard?.members.forEach((member, i) => {
      if (!remotes.has(member))
        ctx.addIssue({
          code: "custom",
          path: ["dashboard", "members", i],
          message: `no remotes[] entry has id ${member}`,
        });
      if (members.has(member))
        ctx.addIssue({
          code: "custom",
          path: ["dashboard", "members", i],
          message: `remote ${member} is listed twice in dashboard.members`,
        });
      members.add(member);
    });
    config.agents.forEach((agent, i) => {
      if (agent.type === "orrery-daemon" && agent.pool !== undefined && !pools.has(agent.pool))
        ctx.addIssue({ code: "custom", path: ["agents", i, "pool"], message: `no pools[] entry has id ${agent.pool}` });
      if (agent.type === "orrery-daemon" && agent.profile !== undefined && !remotes.has(agent.profile))
        ctx.addIssue({
          code: "custom",
          path: ["agents", i, "profile"],
          message: `no remotes[] entry has id ${agent.profile}`,
        });
    });
  });
export type OrreryConfig = z.infer<typeof OrreryConfigSchema>;

export function parseOrreryConfig(raw: unknown): OrreryConfig {
  return OrreryConfigSchema.parse(raw ?? {});
}
