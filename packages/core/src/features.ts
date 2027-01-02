/**
 * The feature flag registry (docs/WORKSTREAMS.md, #1239). Unfinished work with no target release
 * lands on main behind a flag here instead of waiting on a long-lived branch: it ships as dead
 * code in whatever release comes next, and a short promotion pull request turns it on in the
 * release that wants it. One list, so what is dark in a build is answered in one place.
 *
 * Stages:
 * - `incubating`: off by default. Only a developer or a test turns it on, through the
 *   `ORRERY_INCUBATING` environment variable (`all`, or flag names separated by commas). Never
 *   settable from app configuration, so it is off for anyone who does not launch the process
 *   with that override. That is a default, not an authorization boundary: whoever controls the
 *   process environment can reach incubating code.
 * - `experimental`: off unless the owner opts in (the caller passes the opt-in it read, such as a
 *   config switch), or `ORRERY_EXPERIMENTAL` names it. `ORRERY_EXPERIMENTAL` takes names only:
 *   `all` is reserved to the incubating test switch, so no setting opts into experiments added
 *   after it was written.
 * - `stable`: on. Its checks are removed in the next minor. Its entry here stays, so a configuration
 *   that still opts in to it (`experimental:`) keeps loading; an unknown name there is refused.
 *
 * Dependency-free on purpose: CI reads this file directly (`.github/workflows/incubating.yml`).
 */

export type FeatureStage = "incubating" | "experimental" | "stable";

export interface FeatureFlag {
  /** kebab-case, unique. */
  readonly name: string;
  readonly stage: FeatureStage;
  /** The workstream's tracking issue. */
  readonly issue: number;
  /** One line: what turning it on does. */
  readonly summary: string;
  /**
   * Shown to the owner whenever they turn the flag on (the app's review before saving, first
   * run, the daemon's log), for an `experimental` flag whose risk they must accept knowingly.
   */
  readonly warning?: string;
}

/**
 * Every flag, in name order. A new workstream adds its flag here as `incubating` with its first
 * pull request; promotion moves it to `experimental` or `stable` in the release that ships it.
 */
export const FEATURES: readonly FeatureFlag[] = [
  {
    name: "agent-ui",
    stage: "experimental",
    issue: 1963,
    summary:
      "Let an agent design a view as a declarative spec over a fixed catalog, which the daemon fills in as the person looking and only that person keeps.",
    warning:
      "Agent-designed views are experimental. An agent holding a credential with ui.propose can save views that you will see. A view shows only what you may read yourself, read by the daemon as you, and nothing in a view can act. Without the coordinator flag on, only outside agents and `orrery ui` can propose views.",
  },
  {
    name: "claude-agent-sdk",
    stage: "experimental",
    issue: 1153,
    summary:
      "Run Claude through the Claude Agent SDK: agents with driver: claude-agent-sdk open sessions instead of being refused.",
    warning: "The Claude Agent SDK integration is not officially approved by Anthropic. Use it at your own risk.",
  },
  {
    name: "codex-app-server",
    stage: "experimental",
    issue: 1189,
    summary:
      "Run Codex through its app-server: agents with driver: codex-app-server open sessions instead of being refused.",
  },
  {
    name: "coordinator",
    stage: "experimental",
    issue: 1875,
    summary:
      "A chat coordinator in the daemon that reads runs freely and acts only on a person's approval or a bounded mandate.",
  },
  {
    name: "coordinator-remote",
    stage: "incubating",
    issue: 1902,
    summary:
      "Let the coordinator reach other daemons: linked daemons enrolled for it, watches on their runs, the coordinator preset and the app relay (only with `coordinator` on).",
  },
  {
    name: "daemon-dashboard",
    stage: "experimental",
    issue: 2002,
    summary:
      "Let a daemon serve a read-only web dashboard of its work in progress under /dashboard/, never on a public address.",
    warning:
      "The daemon dashboard is experimental. It is a read-only web page of this daemon's work: a signed-in browser reads status and can change nothing. It is served only when you start the daemon with `orrery serve --dashboard`: on loopback by default, and on your local network or tailnet only when you also pass --dashboard-lan or --tailnet-ingress. Every browser must sign in, with a credential or with your approval. The supported listeners do not expose it to the public internet by themselves, and you must not expose it either: no port forward, no tunnel, no Tailscale Funnel. The daemon refuses requests that carry a Funnel or relay header, but it cannot detect a plain TCP forward.",
  },
  {
    name: "docker-images",
    stage: "incubating",
    issue: 1857,
    summary:
      "Run the daemon in a container: the proxy socket a TLS sidecar fronts, saved HTTPS connections and Add a machine's Docker path in the app, and the agent namespace preflight.",
  },
  {
    name: "evals",
    stage: "incubating",
    issue: 2463,
    summary:
      "Test a workflow or a prompt template against a suite of cases, in several versions, and compare the results.",
  },
  {
    name: "feedback-triggers",
    stage: "experimental",
    issue: 1852,
    summary:
      "Address review feedback on enrolled GitHub pull requests unattended: poll, batch per pull request, run address-feedback, and publish the tested commit and one summary comment.",
    warning:
      "Feedback triggers are experimental. Once you enroll a GitHub repository, a review from a reviewer you named starts an agent run with nobody watching, and Orrery can push the result to that pull request's own branch and post one comment, with the tokens you gave it. It never merges and never forces a push. Your verify commands run code the agent just edited. The agent's sandbox and the verify sandbox are not certified guards. It needs a Linux daemon and the experimental codex-app-server flag, and it pushes only with sealed verify set (feedbackTriggers.verifyIsolation).",
  },
  {
    name: "hooks",
    stage: "experimental",
    issue: 1950,
    summary:
      "Run handlers the owner configures and trusts at Orrery's lifecycle points; at a gate a hook may only make Orrery's decision stricter.",
    warning:
      "Hooks are experimental. A hook you trust runs its program, request or tool call with the daemon's own account and outside any agent sandbox, so it can do anything that account can. At a gate a hook can only make Orrery's decision stricter, never looser. A command hook's answer counts only on Windows or on a Linux host with bubblewrap; on macOS command hooks do not run. On Windows, a hook written to start a process under another program can leave it running without Orrery seeing it, and its answer still counts.",
  },
  {
    name: "mobile-companion",
    stage: "experimental",
    issue: 472,
    summary:
      "Pair a phone with the daemon so it can read runs and what needs attention, get attention alerts and, only where the owner allows it, cancel runs and answer gates a workflow marks continue-or-stop. Other gates stay on the desktop.",
    warning:
      "The mobile companion is experimental. A phone you pair gets a credential of its own, renewed every thirty days, and reads this daemon's runs and what needs attention within the scope you gave it. Its API does not expose the secret store, prompts or configuration directly. If you grant a phone artifact bodies, it also reads the text of short text artifacts as they were written: that text is not scrubbed and can contain sensitive content. It reaches the daemon over HTTPS through the tailnet ingress, which needs the experimental tailnet-https flag; do not expose that address to the public internet. Once you configure a push provider, attention alerts pass through Apple or Google and hold no run details. A phone starts read-only. Once you allow commands for it, it can cancel runs and answer gates a workflow marks `phone: continue-or-stop` (Continue or Stop the run, in Orrery's own words), and each command needs Face ID or the passcode on the phone. Every other gate is answered on your desktop. Revoke a lost phone with `orrery devices revoke`, which works with the flag off and the daemon stopped.",
  },
  {
    name: "one-off-workflows",
    stage: "incubating",
    issue: 2440,
    summary:
      "Let the coordinator run a graph it wrote for one task on a single approval, without saving it as a workflow (only with `coordinator` on).",
  },
  {
    name: "peer-collaboration",
    stage: "experimental",
    issue: 1853,
    summary:
      "Let agent steps in one request find each other and exchange short, durable messages through peer tools and checkpoint delivery, with operator inspection.",
    warning:
      "Peer collaboration is experimental. Agent steps that a workflow puts in the same collaboration group can message each other without a person relaying it. A peer message is another agent's words, framed as data: it reaches the recipient's model, can change what that agent does, and is kept in the run's mailbox. Only groups this configuration names and runs whose owner holds peers.use take part, every message is bounded by the collaboration limits, and an operator can read each one and cancel what is not yet received. It may change before it is stable.",
  },
  {
    name: "peer-stdio-shim",
    stage: "experimental",
    issue: 1855,
    summary:
      "Give a collaborating ACP agent without MCP over ACP the peer tools through the `orrery mcp --toolset peers` stdio shim (only with `peer-collaboration` on).",
    warning:
      "The peer tools' stdio shim hands each such agent a session token it can read, and so can any other process running as the same OS account, not only the programs the agent runs: any of them can make that one participant's peer tool calls while its session lives. Use it only on a trusted single-user host; an agent with MCP over ACP needs no token.",
  },
  {
    name: "planning-trackers",
    stage: "incubating",
    issue: 348,
    summary:
      "Read issues from a tracker, GitHub first, as plan items: one identity per issue, people keep every field, and nothing is written back.",
  },
  {
    name: "project-memory",
    stage: "experimental",
    issue: 1387,
    summary: "Remember what was learned across requests and give each agent session a short, scoped brief of it.",
    warning:
      "Project memory is experimental. Orrery keeps notes across requests in its store and puts a short brief of them into each agent step's prompt, so the agent's model provider sees that brief. Private notes stay out of briefs unless memory.privateEntries is on, and a learned note waits for you unless memory.admission is auto. It may change before it is stable.",
  },
  {
    name: "remote-files",
    stage: "incubating",
    issue: 2533,
    summary:
      "Read the files of a run in pieces (`files.stat`, `files.read`) and show them in the app, wherever the run's host is.",
  },
  {
    name: "role-subagents",
    stage: "incubating",
    issue: 1141,
    summary:
      "Let an agent step give its Claude Agent SDK agent Orrery roles as subagents, each held to its role's rules (held until verified against the real Claude Code).",
  },
  {
    name: "rust-daemon",
    stage: "incubating",
    issue: 2519,
    summary:
      "Let `orrery serve` run the Rust daemon: with ORRERY_DAEMON_IMPL=rust it starts the program ORRERY_DAEMON_BIN names.",
  },
  {
    name: "session-fork",
    stage: "incubating",
    issue: 1140,
    summary:
      "Let an agent step fork an earlier step's Claude Agent SDK session into a worktree of its own (held until a fork is verified against the real Claude Code).",
  },
  {
    name: "tailnet-hosts",
    stage: "experimental",
    issue: 1225,
    summary:
      "Find, pin and set up remote daemon hosts from the user's own Tailscale tailnet, and group delegation workers in pools.",
  },
  {
    name: "tailnet-https",
    stage: "experimental",
    issue: 1225,
    summary:
      "Reach a daemon over HTTPS through tailscale serve: the daemon's tailnet ingress, and the app's saved HTTPS connections.",
  },
  {
    name: "update-go-back",
    stage: "incubating",
    issue: 995,
    summary:
      "On Windows, reinstall the exact previous version by itself when a desktop update cannot start, only when that provably loses nothing.",
  },
  {
    name: "usage-ledger",
    stage: "incubating",
    issue: 345,
    summary:
      "Keep what each agent turn used in the store, with where each figure came from, and sum it by agent, model, project, step or time.",
  },
];

export interface FeatureContext {
  /** Defaults to `process.env` where there is one. */
  readonly env?: Readonly<Record<string, string | undefined>>;
  /** Owner opt-ins for `experimental` flags, by name, as the caller read them. */
  readonly optIns?: Readonly<Record<string, boolean | undefined>>;
}

const named = (value: string | undefined, name: string, all: boolean): boolean =>
  (value ?? "")
    .split(",")
    .map((part) => part.trim())
    .some((part) => part === name || (all && part === "all"));

/** A registry over `flags`: `FEATURES` for the product, a fixture list in tests. */
export function featureRegistry(flags: readonly FeatureFlag[]) {
  const byName = new Map<string, FeatureFlag>();
  for (const flag of flags) {
    if (!/^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$/.test(flag.name))
      throw new Error(`feature flag "${flag.name}" is not kebab-case`);
    if (byName.has(flag.name)) throw new Error(`feature flag "${flag.name}" is listed twice`);
    if (!Number.isInteger(flag.issue) || flag.issue <= 0)
      throw new Error(`feature flag "${flag.name}" names no tracking issue`);
    byName.set(flag.name, flag);
  }
  const get = (name: string): FeatureFlag => {
    const flag = byName.get(name);
    if (!flag) throw new Error(`unknown feature flag "${name}"; add it to FEATURES (packages/core/src/features.ts)`);
    return flag;
  };
  return {
    flags,
    get,
    /** Whether `name` is on here. An unknown name throws, so a typo fails loudly. */
    enabled: (name: string, context: FeatureContext = {}): boolean => {
      const flag = get(name);
      const env = context.env ?? (typeof process === "undefined" ? {} : process.env);
      if (flag.stage === "stable") return true;
      if (flag.stage === "experimental")
        return context.optIns?.[name] === true || named(env.ORRERY_EXPERIMENTAL, name, false);
      return named(env.ORRERY_INCUBATING, name, true);
    },
    /** The flags at a stage, in name order. */
    atStage: (stage: FeatureStage): FeatureFlag[] => {
      return flags.filter((flag) => flag.stage === stage).sort((a, b) => a.name.localeCompare(b.name));
    },
  };
}

/**
 * The owner's opt-ins in a configuration (`experimental:` in `orrery.config.yaml`), by flag name,
 * as `FeatureContext.optIns` takes them. An explicit `false` is kept, so a flag that inherits from
 * another (`tailnet-https`) can be turned off; anything that is not a boolean is left out.
 */
export function experimentalOptIns(config: unknown): Record<string, boolean> {
  const section =
    config && typeof config === "object" ? (config as { experimental?: unknown }).experimental : undefined;
  if (!section || typeof section !== "object" || Array.isArray(section)) return {};
  const optIns: Record<string, boolean> = {};
  for (const [name, value] of Object.entries(section)) if (typeof value === "boolean") optIns[name] = value;
  return optIns;
}

/**
 * The flags with a `warning` that `after` turns on and `before` did not (both parsed
 * configurations, either possibly absent or malformed), in name order: what a person must be
 * shown before a change that flips one on is saved.
 */
export function experimentalWarningsTurnedOn(
  before: unknown,
  after: unknown,
  flags: readonly FeatureFlag[] = FEATURES,
): FeatureFlag[] {
  const was = experimentalOptIns(before);
  const now = experimentalOptIns(after);
  return flags
    .filter((flag) => flag.stage === "experimental" && flag.warning && now[flag.name] && !was[flag.name])
    .sort((a, b) => a.name.localeCompare(b.name));
}

/**
 * How to turn the product flag `name` on, as a refusal names it: "the experimental 'x' flag: set
 * experimental: { x: true } in orrery.config.yaml, or ORRERY_EXPERIMENTAL=x", or "the incubating 'x'
 * flag: set ORRERY_INCUBATING=x". An unknown name throws.
 */
export function featureTurnOn(name: string): string {
  const flag = registry.get(name);
  switch (flag.stage) {
    case "experimental":
      return `the experimental '${name}' flag: set experimental: { ${name}: true } in orrery.config.yaml, or ORRERY_EXPERIMENTAL=${name}`;
    case "incubating":
      return `the incubating '${name}' flag: set ORRERY_INCUBATING=${name}`;
    case "stable":
      return `the '${name}' feature, which is on`;
  }
}

/** A product flag's `warning`, or an empty string when it has none. An unknown name throws. */
export function featureWarning(name: string): string {
  return registry.get(name).warning ?? "";
}

const registry = featureRegistry(FEATURES);

/**
 * The opt-ins this process was started with: the `experimental:` section of the configuration a
 * daemon or CLI command loaded, or the desktop app's own preferences. Set once at start, because
 * `experimental:` is not reloadable (a change to it waits for a restart), so a check anywhere in
 * the process reads the same answer the process started with. A caller that passes its own
 * `optIns` is not affected.
 */
let processOptIns: Readonly<Record<string, boolean>> = Object.freeze({});

/** Record the opt-ins this process runs with (see `processOptIns`). Only boolean entries count. */
export function setProcessOptIns(optIns: Readonly<Record<string, unknown>>): void {
  const next: Record<string, boolean> = {};
  for (const [name, value] of Object.entries(optIns)) if (typeof value === "boolean") next[name] = value;
  processOptIns = Object.freeze(next);
}

/**
 * Run `check` as in a process started with `optIns`, to say what a start with another configuration
 * would (#2603). `check` must be synchronous: nothing else can then see these opt-ins.
 */
export function withProcessOptIns<T>(optIns: Readonly<Record<string, unknown>>, check: () => T): T {
  const running = processOptIns;
  setProcessOptIns(optIns);
  try {
    return check();
  } finally {
    processOptIns = running;
  }
}

/**
 * Whether the product feature `name` is on (see the stages above). Without `optIns` in the
 * context, an experimental flag reads the opt-ins this process started with.
 */
export function featureEnabled(name: string, context: FeatureContext = {}): boolean {
  return registry.enabled(name, context.optIns === undefined ? { ...context, optIns: processOptIns } : context);
}

/**
 * What the owner said about `name` themselves, whatever its stage: `true` when they opted in or
 * `ORRERY_EXPERIMENTAL` names it, `false` when their settings turn it off, `undefined` when they
 * said nothing. Unlike `featureEnabled`, a flag that is on because it became stable is not an
 * answer here. An unknown name throws.
 */
export function featureChoice(name: string, context: FeatureContext = {}): boolean | undefined {
  registry.get(name);
  const env = context.env ?? (typeof process === "undefined" ? {} : process.env);
  if (named(env.ORRERY_EXPERIMENTAL, name, false)) return true;
  return (context.optIns ?? processOptIns)[name];
}

/** The product's flags at a stage. */
export const featuresAt = registry.atStage;
