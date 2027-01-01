/**
 * Prewarmed Claude Code processes for the Claude Agent SDK route (#1143).
 *
 * Opening a session pays Claude Code's process start, module load, config, sign-in check and tool
 * registration before the first message. The SDK's `prewarm()` does all of that ahead of time in
 * a parked **spare** (about 230–260 MB, otherwise idle), and `claim()` later binds it to a session
 * with the per-session half of the options (working directory, extra directories, permission
 * mode). An agent opts in with `claudeCode.prewarm: N` (off when left out): Orrery then keeps up to
 * N spares for it, started after the agent's first session opens and topped up after each one.
 *
 * What a spare may serve, and why it is safe:
 *
 * - **Only an identical setup.** Everything fixed at prewarm (the agent, the executable and its
 *   version, the environment, settings sources and sandbox, Orrery's settings layer, which dialogs
 *   and hooks are registered) is a spare's key (`claudeSdkSpareKey`), and a session only claims
 *   a spare with its own key. A key that changes for an agent discards that agent's spares.
 * - **Only sessions whose setup does not depend on the folder or the session.** A spare is never
 *   used for a resumed session, on an SSH host, for a typed step result (#1137, Claude Code's
 *   `outputFormat` is start-only) or with file checkpoints (#1139, also start-only, and observed
 *   per session), with MCP servers (relayed per session), with
 *   delivered secrets, or with the `project` or `local` settings sources (the workspace's own
 *   settings); those open cold, as before (`claudeSdkSpareIneligible`).
 * - **Orrery's decisions are in force before any work.** Hooks and `canUseTool` are registered at
 *   prewarm, so the spare registers stand-ins that deny every tool call and answer nothing until
 *   a session binds its own permission bridge, which it does only after it has attested the
 *   spare's process (#1124) and immediately before the claim. Nothing is sent to a spare before
 *   the claim, and the first message only with the session's first prompt.
 * - **A claim that does not go through falls back.** A refused or broken claim, or a spare that
 *   died, means no prompt ran: the session closes what it took and opens cold.
 */
import { createHash } from "node:crypto";
import {
  prewarm,
  type CanUseTool,
  type HookCallback,
  type HookCallbackMatcher,
  type HookEvent,
  type OnUserDialog,
  type Options,
  type SpareProcess,
  type SpawnedProcess,
  type SpawnOptions,
} from "@anthropic-ai/claude-agent-sdk";
import { silentLogger, type Logger } from "@orrery/core";
import type { claudeSdkSettingOptions } from "../claude-code-options.js";
import { CLAUDE_SDK_AUDIT_EVENTS } from "./audit-hooks.js";
import { ownedClaudeProcess, type OwnedClaudeProcess } from "./process.js";
import { CLAUDE_REFUSAL_FALLBACK_DIALOG } from "./refusal-fallback.js";

/** The most spares one agent may keep (`claudeCode.prewarm`). */
export const CLAUDE_SDK_PREWARM_MAX = 4;
/** Spares of an agent with no session opened this long are closed until its next session. */
export const CLAUDE_SDK_SPARE_IDLE_MS = 10 * 60_000;
/** Failed prewarms or refused claims in a row after which an agent's sessions just start cold. */
export const CLAUDE_SDK_SPARE_FAILURES = 3;
/** How long a spare has to initialize. */
export const CLAUDE_SDK_PREWARM_TIMEOUT_MS = 60_000;

/** Everything fixed when a Claude Code process starts, and so everything a spare and its session must agree on. */
export interface ClaudeSdkHostLevel {
  agentId: string;
  hostId: string;
  executable: string;
  /** The Claude Code version the preflight read, which attestation pins against. */
  claudeCodeVersion: string | undefined;
  env: Readonly<Record<string, string>>;
  settingOptions: ReturnType<typeof claudeSdkSettingOptions>;
  /** Orrery's `--settings` layer. */
  settings: Readonly<Record<string, unknown>>;
  /** Whether Claude Code's refusal fallback dialog is declared (#1135). */
  dialogs: boolean;
  /** Whether the observe-only audit hooks are registered (#1145). */
  audit: boolean;
}

/** What a session decides with: bound to a spare at the claim, or given to a cold start. */
export interface ClaudeSdkSessionCallbacks {
  preToolUse: HookCallback;
  canUseTool: CanUseTool;
  /** The observe-only audit hooks (`claudeSdkAuditHooks`), one matcher per event, no `matcher`. */
  auditHooks?: Partial<Record<HookEvent, HookCallbackMatcher[]>> | undefined;
  userDialog?: OnUserDialog | undefined;
  /**
   * The file edit observers of a session with file checkpoints (#1139, `fileEditObserver`):
   * per session, so only ever given to a cold start (`claudeSdkSpareIneligible`).
   */
  editHooks?: Partial<Record<HookEvent, HookCallbackMatcher[]>> | undefined;
}

/**
 * The `query()` / `prewarm()` options fixed at start: one builder for both, so a spare and a
 * cold start cannot drift apart. The session adds its folder, its id and its MCP servers.
 */
export function claudeSdkHostOptions(
  h: ClaudeSdkHostLevel,
  cb: ClaudeSdkSessionCallbacks,
  abort: AbortController,
  spawnClaudeCodeProcess: (o: SpawnOptions) => SpawnedProcess,
): Options {
  return {
    pathToClaudeCodeExecutable: h.executable,
    env: { ...h.env },
    abortController: abort,
    permissionMode: "default",
    ...h.settingOptions,
    // The `--settings` layer outranks the user's, project and local settings files and the
    // agent's environment, so what Orrery sets there holds whatever they say.
    settings: { ...h.settings },
    // That layer goes to Claude Code as one `--settings` flag, as the SDK has always sent it.
    // Pinned, not left to the SDK's default: a later SDK defaults to sending it over stdin
    // (`'initialize'`), which changes how a session starts and ends and needs its own review.
    settingsDelivery: "argv",
    // Kept, so that a later session can continue it (#1121), as Claude Code does over ACP.
    persistSession: true,
    // Only Orrery's relayed servers (added by the session); `strictMcpConfig` keeps every other
    // MCP config out.
    mcpServers: {},
    strictMcpConfig: true,
    systemPrompt: { type: "preset", preset: "claude_code" },
    canUseTool: cb.canUseTool,
    // Claude Code's offer to retry a refused turn on another model goes to a person (#1135).
    ...(h.dialogs && cb.userDialog
      ? { onUserDialog: cb.userDialog, supportedDialogKinds: [CLAUDE_REFUSAL_FALLBACK_DIALOG] }
      : {}),
    // Only `PreToolUse` decides; the audit hooks observe and answer nothing (#1145). The edit
    // observers (#1139) run beside it, and decide nothing either.
    hooks: claudeSdkHooks(h.audit ? cb.auditHooks : undefined, cb.preToolUse, cb.editHooks),
    spawnClaudeCodeProcess,
  };
}

function claudeSdkHooks(
  audit: Partial<Record<HookEvent, HookCallbackMatcher[]>> | undefined,
  preToolUse: HookCallback,
  edits: Partial<Record<HookEvent, HookCallbackMatcher[]>> | undefined,
): Partial<Record<HookEvent, HookCallbackMatcher[]>> {
  return {
    ...audit,
    PreToolUse: [{ hooks: [preToolUse], onFailure: "block" }, ...(edits?.PreToolUse ?? [])],
    ...(edits
      ? {
          PostToolUse: [...(audit?.PostToolUse ?? []), ...(edits.PostToolUse ?? [])],
          PostToolUseFailure: [...(audit?.PostToolUseFailure ?? []), ...(edits.PostToolUseFailure ?? [])],
        }
      : {}),
  };
}

/** A spare's key: a digest of everything fixed at prewarm (values never kept, only the digest). */
export function claudeSdkSpareKey(h: ClaudeSdkHostLevel): string {
  return createHash("sha256").update(canonical(h)).digest("hex");
}

function canonical(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`;
  if (value && typeof value === "object")
    return `{${Object.keys(value)
      .sort()
      .filter((k) => (value as Record<string, unknown>)[k] !== undefined)
      .map((k) => `${JSON.stringify(k)}:${canonical((value as Record<string, unknown>)[k])}`)
      .join(",")}}`;
  return JSON.stringify(value ?? null);
}

/** Why a session may not use a spare, or undefined when it may. */
export function claudeSdkSpareIneligible(s: {
  resume: boolean;
  remote: boolean;
  /** A typed step result (#1137): its `outputFormat` is fixed when Claude Code starts. */
  typedResult: boolean;
  /** File checkpoints (#1139): a start-time option, with edit observers kept per session. */
  fileCheckpoints: boolean;
  /** Turn or budget caps (#1138): start-only options, and a step's own caps differ per step. */
  caps: boolean;
  /** Orrery's own tools (#1142): Claude Code's `Read` is taken away and its server added at start. */
  orreryTools?: boolean | undefined;
  /** Orrery roles as subagents (#1141): Claude Code takes their definitions at `initialize`. */
  subagents?: boolean | undefined;
  /**
   * In-turn steering (#1854): its hook answers with the guidance, where a spare's stand-in hooks
   * only observe.
   */
  liveSteer?: boolean | undefined;
  mcpServers: number;
  secretValues: number;
  settingSources: readonly string[];
}): string | undefined {
  if (s.resume) return "it continues an earlier session";
  if (s.remote) return "its Claude Code runs on another machine";
  if (s.typedResult) return "it asks for a typed result, which Claude Code takes only at start";
  if (s.fileCheckpoints) return "it keeps file checkpoints, which Claude Code takes only at start";
  if (s.caps) return "it has turn or budget caps, which Claude Code takes only at start";
  if (s.orreryTools) return "it uses Orrery's own tools, which Claude Code takes only at start";
  if (s.subagents) return "it defines roles as subagents, which Claude Code takes only at start";
  if (s.liveSteer) return "it takes guidance into a running turn, through a hook a spare cannot answer with";
  if (s.mcpServers > 0) return "it has MCP servers, which Orrery relays per session";
  if (s.secretValues > 0) return "it was delivered secrets";
  if (s.settingSources.includes("project") || s.settingSources.includes("local"))
    return "it loads the workspace's own Claude Code settings";
  return undefined;
}

/** A parked spare a session took: its process, its SDK handle and where its decisions go. */
export interface ClaudeSdkSpare {
  readonly key: string;
  readonly spare: SpareProcess;
  readonly process: OwnedClaudeProcess;
  /** The `abortController` the spare was started with. */
  readonly abort: AbortController;
  /** Hand the spare's hooks, `canUseTool` and dialogs to the session. Once only. */
  bind(callbacks: ClaudeSdkSessionCallbacks): void;
}

/** The longest `close()` waits for the spares' processes to exit. */
const CLOSE_WAIT_MS = 7_000;

/** Answers for a spare nobody has claimed: every call denied, nothing answered. */
const UNCLAIMED_DENIAL = "this Claude Code process has not been given to a session yet";

interface Parked extends ClaudeSdkSpare {
  parkedAt: number;
}

interface KeyState {
  agentId: string;
  parked: Parked[];
  starting: number;
  /** Prewarms that failed, and claims refused, in a row: at `CLAUDE_SDK_SPARE_FAILURES` no more start. */
  failures: number;
  idle?: ReturnType<typeof setTimeout>;
}

export interface ClaudeSdkSparePoolOptions {
  idleMs?: number | undefined;
  initializeTimeoutMs?: number | undefined;
  /** Replaces the SDK's `prewarm` (tests). */
  prewarm?: typeof prewarm | undefined;
  logger?: Logger | undefined;
  /** Where a spare's process is recorded while it runs, as a session's own is (`launches.ts`). */
  launchesDir?: string | undefined;
}

/**
 * The spares a daemon keeps, per key. One pool per daemon (`makeSessionFactory`); `close()` ends
 * them all, and a daemon that exits takes them with it.
 */
export class ClaudeSdkSparePool {
  private readonly keys = new Map<string, KeyState>();
  private closed = false;
  private readonly launchesDir: string | undefined;
  private readonly idleMs: number;
  private readonly initializeTimeoutMs: number;
  private readonly prewarmFn: typeof prewarm;
  private readonly logger: Logger;
  private readonly onExit = () => {
    for (const state of this.keys.values()) for (const p of state.parked) p.process.killTree();
  };
  private exitHooked = false;
  /** Spares' processes no session has taken (starting or parked), and the starts still running. */
  private readonly unclaimed = new Set<OwnedClaudeProcess>();
  private readonly starting = new Set<Promise<void>>();

  constructor(o: ClaudeSdkSparePoolOptions = {}) {
    this.launchesDir = o.launchesDir;
    this.idleMs = o.idleMs ?? CLAUDE_SDK_SPARE_IDLE_MS;
    this.initializeTimeoutMs = o.initializeTimeoutMs ?? CLAUDE_SDK_PREWARM_TIMEOUT_MS;
    this.prewarmFn = o.prewarm ?? prewarm;
    this.logger = o.logger ?? silentLogger;
  }

  /** How many spares are parked for `key`, and how many are starting. */
  stats(key: string): { parked: number; starting: number } {
    const s = this.keys.get(key);
    return { parked: s?.parked.length ?? 0, starting: s?.starting ?? 0 };
  }

  /** A live parked spare with this key, taken out of the pool; undefined when there is none. */
  take(key: string): ClaudeSdkSpare | undefined {
    const state = this.keys.get(key);
    if (!state) return undefined;
    while (state.parked.length > 0) {
      const p = state.parked.shift()!;
      if (!p.process.exitObserved) {
        // The session owns it from now on.
        this.unclaimed.delete(p.process);
        return p;
      }
    }
    return undefined;
  }

  /**
   * Keep `count` spares for `h` (at most `CLAUDE_SDK_PREWARM_MAX`): start the missing ones in the
   * background. Spares of the same agent with another key are discarded, and the idle clock for
   * this key starts again.
   */
  fill(h: ClaudeSdkHostLevel, count: number, logger: Logger = this.logger): void {
    if (this.closed) return;
    const key = claudeSdkSpareKey(h);
    for (const [other, state] of this.keys)
      if (other !== key && state.agentId === h.agentId) this.drop(other, "its agent's setup changed");
    let state = this.keys.get(key);
    if (!state) {
      state = { agentId: h.agentId, parked: [], starting: 0, failures: 0 };
      this.keys.set(key, state);
    }
    if (state.idle) clearTimeout(state.idle);
    state.idle = setTimeout(() => this.drop(key, "no session asked for one"), this.idleMs);
    state.idle.unref?.();
    if (state.failures >= CLAUDE_SDK_SPARE_FAILURES) return;
    const want = Math.max(0, Math.min(CLAUDE_SDK_PREWARM_MAX, Math.floor(count)));
    for (let n = state.parked.length + state.starting; n < want; n++) {
      state.starting++;
      const started = this.start(h, key, state, logger);
      this.starting.add(started);
      void started.finally(() => this.starting.delete(started));
    }
  }

  /** A spare with this key could not take a session: counted with failed prewarms. */
  claimFailed(key: string): void {
    const state = this.keys.get(key);
    if (state) state.failures++;
  }

  /**
   * Close every spare and start no more. Settles once the starts still running have ended and
   * every spare's process has exited (each is killed with what it started if it has not within
   * 5 s, and what it started is killed once it has), or after `CLOSE_WAIT_MS` at most.
   */
  async close(): Promise<void> {
    this.closed = true;
    for (const key of [...this.keys.keys()]) this.drop(key, "Orrery is closing");
    await Promise.allSettled([...this.starting]);
    const exits = [...this.unclaimed].filter((p) => p.spawned).map((p) => p.exited);
    let timer: ReturnType<typeof setTimeout> | undefined;
    await Promise.race([
      Promise.all(exits),
      new Promise<void>((r) => {
        timer = setTimeout(r, CLOSE_WAIT_MS);
        timer.unref?.();
      }),
    ]);
    if (timer) clearTimeout(timer);
    if (this.exitHooked) process.removeListener("exit", this.onExit);
    this.exitHooked = false;
  }

  private drop(key: string, why: string): void {
    const state = this.keys.get(key);
    if (!state) return;
    this.keys.delete(key);
    if (state.idle) clearTimeout(state.idle);
    if (state.parked.length > 0)
      this.logger.debug("closing prewarmed Claude Code processes", {
        agentId: state.agentId,
        count: state.parked.length,
        why,
      });
    for (const p of state.parked.splice(0)) closeSpare(p);
  }

  private async start(h: ClaudeSdkHostLevel, key: string, state: KeyState, logger: Logger): Promise<void> {
    const proc = ownedClaudeProcess({
      agentId: h.agentId,
      executable: h.executable,
      launchesDir: this.launchesDir,
      logger,
    });
    this.unclaimed.add(proc);
    void proc.exited.then(() => {
      // A spare no session took ran nothing anyone asked for: what it started goes with it. A taken
      // one is the session's, which decides what its stop takes (#1951).
      if (this.unclaimed.delete(proc)) proc.killTree();
    });
    const abort = new AbortController();
    let bound: ClaudeSdkSessionCallbacks | undefined;
    const trampolines: ClaudeSdkSessionCallbacks = {
      preToolUse: (input, toolUseId, opts) =>
        bound
          ? bound.preToolUse(input, toolUseId, opts)
          : Promise.resolve({
              hookSpecificOutput: {
                hookEventName: "PreToolUse",
                permissionDecision: "deny",
                permissionDecisionReason: UNCLAIMED_DENIAL,
              },
            }),
      canUseTool: (toolName, input, ctx) =>
        bound
          ? bound.canUseTool(toolName, input, ctx)
          : Promise.resolve({ behavior: "deny", message: UNCLAIMED_DENIAL }),
      auditHooks: Object.fromEntries(
        CLAUDE_SDK_AUDIT_EVENTS.map((event) => [
          event,
          [
            {
              hooks: [
                async (input, toolUseId, opts) => {
                  // Observe-only: whatever the session's hooks say, the answer is empty.
                  for (const m of bound?.auditHooks?.[event] ?? [])
                    for (const hook of m.hooks) await hook(input, toolUseId, opts);
                  return {};
                },
              ],
            },
          ],
        ]),
      ),
      userDialog: (request, opts) =>
        bound?.userDialog ? bound.userDialog(request, opts) : Promise.resolve({ behavior: "cancelled" }),
    };
    let spare: SpareProcess;
    try {
      spare = await this.prewarmFn({
        options: claudeSdkHostOptions(h, trampolines, abort, proc.spawn),
        initializeTimeoutMs: this.initializeTimeoutMs,
      });
    } catch (error) {
      state.starting--;
      state.failures++;
      proc.killTree();
      logger.warn("Orrery could not prewarm a Claude Code process; sessions of this agent start cold", {
        agentId: h.agentId,
        error: error instanceof Error ? error.name : "unknown",
      });
      return;
    }
    state.starting--;
    state.failures = 0;
    const parked: Parked = {
      key,
      spare,
      process: proc,
      abort,
      parkedAt: Date.now(),
      bind(callbacks) {
        if (bound) throw new Error("a prewarmed Claude Code process is bound once");
        bound = callbacks;
      },
    };
    // Gone in the meantime: the pool closed, the key was dropped, or it failed and stopped.
    if (this.closed || this.keys.get(key) !== state) {
      closeSpare(parked);
      return;
    }
    state.parked.push(parked);
    if (!this.exitHooked) {
      process.once("exit", this.onExit);
      this.exitHooked = true;
    }
    void proc.exited.then(() => {
      const i = state.parked.indexOf(parked);
      if (i >= 0) state.parked.splice(i, 1);
    });
  }
}

function closeSpare(p: ClaudeSdkSpare): void {
  try {
    p.spare.close();
  } catch {
    // already gone
  }
  p.abort.abort();
  // The spare's process ends on its input; what it started goes once it has.
  setTimeout(() => {
    if (!p.process.exitObserved) p.process.killTree();
  }, 5_000).unref?.();
}
