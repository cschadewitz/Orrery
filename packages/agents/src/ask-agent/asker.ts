/**
 * Asking an installed agent one question on its own sign-in: a model call through Claude Code,
 * Codex or an ACP agent instead of an HTTPS endpoint and a key.
 *
 * - **One question, one session.** Each has its own process and its own empty directory, removed
 *   once that process has been stopped. That is all this keeps apart: an agent with tools, or one that keeps
 *   history, can still leave something elsewhere on the machine. Because an agent takes
 *   seconds to start, the next session is started as soon as a question has been sent, so a
 *   question normally meets one that is already running (`AgentAnswer.warm`).
 * - **An answer is only words.** A turn that called a tool, or asked to, ends as `used-a-tool` and
 *   its answer is dropped. `ownTools` says whether that is the only defence: `none` when the route
 *   takes the agent's tools away before the turn (Claude Agent SDK), `present` when the agent
 *   still has them and may have used one before Orrery heard of it (Codex, ACP).
 * - **The caller's part.** The answer is the model's text as it came: the caller checks it against
 *   the schema. The caller also decides whether the route's experimental setting is on, whether the
 *   text may be sent to this agent, and how often: nothing here reads a flag, a grant or a budget.
 *
 * Not in the `@orrery/agents` barrel; import `@orrery/agents/ask-agent`.
 */
import { mkdtemp, realpath, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { configOptionValues, OrreryError, silentLogger, type AgentSpec, type Logger } from "@orrery/core";
import type { AgentSession, TurnResult } from "../session.js";
import { askableAgent, askRoute, type AgentAskRoute } from "./agent.js";
import { AgentAskFailed, askFailure } from "./errors.js";
import {
  openAskSession,
  type AgentAskAccount,
  type AgentAskUsage,
  type AskRouteSeams,
  type AskSession,
} from "./routes.js";

export interface AgentAskerOptions {
  /** The configured agent; its `driver` chooses the route, ACP when it names none. */
  agent: AgentSpec;
  /** A model the agent offers, by the id it offers it under. Default: the agent's own choice. */
  model?: string | undefined;
  effort?: string | undefined;
  /** What the model is told before every question. */
  system: string;
  /** The JSON Schema the answer is asked to match. */
  schema: Record<string, unknown>;
  /**
   * `plan`: ask only a session that says it is on the person's plan, and never one on an API key or one that cannot
   * tell, as over ACP (`not-on-a-plan`). A person can sign in differently between two questions, so every session is
   * held to it, and the one a question goes to is looked at again just before. Default: any sign-in.
   */
  account?: "plan" | undefined;
  /** `false`: no session is started ahead of the next question, for a caller that has only one. Default: true. */
  startNext?: boolean | undefined;
  /** Cancels the first start. After that, `close()` ends the asker. */
  signal?: AbortSignal | undefined;
  logger?: Logger | undefined;
}

/** What answers, as the most recently started session reported it. */
export interface AgentAskerIdentity {
  /** The agent program's version. */
  version?: string | undefined;
  model?: string | undefined;
  effort?: string | undefined;
  account: AgentAskAccount;
}

export interface AgentAnswer {
  /** The model's text, unchecked. */
  text: string;
  /** Of the session that answered; `AgentAsker.ownTools` is that of the one started last. */
  ownTools: "none" | "present";
  /** The session was already running when the question came. */
  warm: boolean;
  model?: string | undefined;
  usage?: AgentAskUsage | undefined;
  /** What the agent said the question cost: its own estimate, and absent when it said nothing. */
  cost?: { amount: number; currency: string } | undefined;
}

export interface AskOptions {
  signal?: AbortSignal | undefined;
  /**
   * Called with the running session the question is about to be handed to, in the same turn. A throw
   * stops the question there: nothing is sent.
   */
  beforeSend?: ((session: AskedSession) => void) | undefined;
}

/** The one session a question goes to, as it stands. */
export interface AskedSession {
  readonly ownTools: "none" | "present";
  readonly account: AgentAskAccount;
}

export interface AgentAsker {
  readonly route: AgentAskRoute;
  readonly ownTools: "none" | "present";
  readonly identity: AgentAskerIdentity;
  /** Resolves once the next question would meet a running session; rejects as `ask` would. */
  ready(): Promise<void>;
  /** Rejects with `AgentAskFailed` only. One question at a time. */
  ask(text: string, options?: AskOptions): Promise<AgentAnswer>;
  /** Ends a question still running, stops every process and removes their directories. */
  close(): Promise<void>;
}

/** One started session, waiting for its question. */
interface Slot {
  opened: Promise<Started>;
  /** Set once it is running. */
  running: boolean;
}

interface Started extends AskSession {
  /** Rejects with `used-a-tool` once the agent does anything but answer. */
  toolUse: Promise<never>;
  toolUsed(): boolean;
  /** Stops the process, then removes its directory. */
  stop(): Promise<void>;
}

/** Throws `AgentAskFailed` only. */
export function openAgentAsker(options: AgentAskerOptions): Promise<AgentAsker> {
  return openAgentAskerWith(options);
}

/** `openAgentAsker` with its test seams. */
export async function openAgentAskerWith(options: AgentAskerOptions, seams: AskRouteSeams = {}): Promise<AgentAsker> {
  const { system, schema } = options;
  const logger = options.logger ?? silentLogger;
  const agentId = options.agent.id;
  const fail = (code: AgentAskFailed["code"]) => new AgentAskFailed(code, agentId);
  /** Throws unless the session is signed in as the caller requires. */
  const checkAccount = (session: AskSession) => {
    if (options.account === "plan" && session.account !== "plan") throw fail("not-on-a-plan");
  };
  if (options.signal?.aborted) throw fail("cancelled");

  let agent: AgentSpec;
  try {
    agent = askableAgent(options.agent);
  } catch (error) {
    throw askFailure(agentId, error, "start-failed");
  }

  const life = new AbortController();
  const closed = new Promise<never>((_, reject) =>
    life.signal.addEventListener("abort", () => reject(fail("cancelled")), { once: true }),
  );
  closed.catch(() => undefined);
  /** Starts and stops still under way, which `close()` waits for. */
  const pending = new Set<Promise<unknown>>();
  const track = (work: Promise<unknown>) => {
    const done = work
      .catch((error: unknown) => logger.debug("asking an agent: a session did not end cleanly", { agentId, error }))
      .finally(() => pending.delete(done));
    pending.add(done);
  };
  let identity: AgentAskerIdentity = { account: "unknown" };
  let ownTools: "none" | "present" = "present";
  let next: Slot | undefined;
  let busy = false;

  const start = async (): Promise<Started> => {
    // Empty and this session's alone: nothing of the person's, or of an earlier question, is in it.
    const cwd = await realpath(await mkdtemp(join(tmpdir(), "orrery-ask-")));
    const removeCwd = () => rm(cwd, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    try {
      return await startIn(cwd, removeCwd);
    } catch (error) {
      await removeCwd().catch((e: unknown) =>
        logger.debug("asking an agent: a directory was left", { agentId, error: e }),
      );
      throw error;
    }
  };

  const startIn = async (cwd: string, removeCwd: () => Promise<void>): Promise<Started> => {
    if (life.signal.aborted) throw fail("cancelled");
    let used = false;
    let onUse!: (error: AgentAskFailed) => void;
    const toolUse = new Promise<never>((_, reject) => (onUse = reject));
    toolUse.catch(() => undefined);
    const onToolUse = () => {
      used = true;
      onUse(fail("used-a-tool"));
    };
    const opened = await openAskSession({ agent, system, schema, cwd, signal: life.signal, logger, onToolUse }, seams);
    const { session } = opened;
    const stop = async () => {
      try {
        await session.close();
      } finally {
        await removeCwd();
      }
    };
    try {
      checkAccount(opened);
      session.onUpdate(({ raw }) => {
        if (raw.sessionUpdate === "tool_call" || raw.sessionUpdate === "tool_call_update") onToolUse();
      });
      const model = await choose(agentId, session, "model", options.model);
      const effort = await choose(agentId, session, "thought_level", options.effort);
      if (life.signal.aborted) throw fail("cancelled");
      identity = { version: opened.version, model, effort, account: opened.account };
      ownTools = session.ownTools ?? "present";
    } catch (error) {
      // Before the directory goes: the process may still write in it.
      await session.close().catch(() => undefined);
      throw error;
    }
    return Object.assign(opened, { toolUse, toolUsed: () => used, stop });
  };

  /** The session the next question gets, started now if there is none. */
  const prepare = (): Slot => {
    if (next) return next;
    const drop = () => {
      if (next === slot) next = undefined;
    };
    const slot: Slot = {
      running: false,
      opened: start().then(
        (started) => {
          slot.running = true;
          // One that ends while it waits is not handed to a question.
          const ended = () => {
            if (next !== slot) return;
            drop();
            track(started.stop());
          };
          void started.session.closed.then(ended, ended);
          return started;
        },
        (error: unknown) => {
          drop();
          throw askFailure(agentId, error, "start-failed");
        },
      ),
    };
    next = slot;
    track(slot.opened);
    return slot;
  };

  const askOne: AgentAsker["ask"] = async (text, { signal, beforeSend } = {}) => {
    if (life.signal.aborted || signal?.aborted) throw fail("cancelled");
    if (busy) throw fail("busy");
    busy = true;
    let onAbort: (() => void) | undefined;
    const aborted = new Promise<never>((_, reject) => {
      onAbort = () => reject(fail("cancelled"));
      signal?.addEventListener("abort", onAbort, { once: true });
    });
    aborted.catch(() => undefined);
    let started: Started | undefined;
    let cost: AgentAnswer["cost"];
    try {
      const slot = prepare();
      const warm = slot.running;
      // A cancelled wait leaves the session to the next question.
      started = await Promise.race([slot.opened, aborted, closed]);
      if (next === slot) next = undefined;
      const said: string[] = [];
      started.session.onUpdate(({ raw }) => {
        // A running total for the session, and this question is all the session does.
        if (
          raw.sessionUpdate === "usage_update" &&
          raw.cost &&
          Number.isFinite(raw.cost.amount) &&
          raw.cost.amount >= 0
        )
          cost = { amount: raw.cost.amount, currency: raw.cost.currency };
        if (raw.sessionUpdate === "agent_message_chunk" && raw.content.type === "text") said.push(raw.content.text);
      });
      const question = started.prompt(text);
      checkAccount(started);
      const own = started.session.ownTools ?? "present";
      beforeSend?.({ ownTools: own, account: started.account });
      const turn = started.session.prompt(question.text, question.options);
      turn.catch(() => undefined);
      if (options.startNext !== false) prepare().opened.catch(() => undefined);
      const result = await Promise.race([turn, started.toolUse, aborted, closed]);
      if (started.toolUsed()) throw fail("used-a-tool");
      const answer = answerText(result, said, question.options.outputSchema !== undefined);
      if (typeof answer !== "string") throw fail(answer.failed);
      const { model = identityModel(started), usage } = started.answered();
      return {
        text: answer,
        ownTools: own,
        warm,
        ...(model ? { model } : {}),
        ...(usage ? { usage } : {}),
        ...(cost ? { cost } : {}),
      };
    } catch (error) {
      const failed = askFailure(agentId, error, "agent-failed");
      failed.cost = cost;
      throw failed;
    } finally {
      if (onAbort) signal?.removeEventListener("abort", onAbort);
      if (started) track(started.stop());
      busy = false;
    }
  };

  const ask: AgentAsker["ask"] = (text, options) => {
    const asked = askOne(text, options);
    // `close()` waits for it, and so for the stop of its session.
    track(asked.catch(() => undefined));
    return asked;
  };

  let closing: Promise<void> | undefined;
  const close = () =>
    (closing ??= (async () => {
      life.abort();
      const waiting = next;
      next = undefined;
      if (waiting) track(waiting.opened.then((s) => s.stop()).catch(() => undefined));
      while (pending.size > 0) await Promise.all(pending);
    })());

  const cancelStart = () => void close();
  options.signal?.addEventListener("abort", cancelStart, { once: true });
  // An abort that came before the listener fires no event.
  if (options.signal?.aborted) cancelStart();
  try {
    await Promise.race([prepare().opened, closed]);
  } catch (error) {
    // Its processes are stopped on their own time; the caller has its answer.
    void close().catch((e: unknown) => logger.warn("asking an agent: cleanup failed", { agentId, error: e }));
    throw askFailure(agentId, error, "start-failed");
  } finally {
    options.signal?.removeEventListener("abort", cancelStart);
  }

  return {
    route: askRoute(agent),
    get ownTools() {
      return ownTools;
    },
    get identity() {
      return identity;
    },
    ready: async () => {
      if (life.signal.aborted) throw fail("cancelled");
      await Promise.race([prepare().opened, closed]);
    },
    ask,
    close,
  };
}

/** The turn's answer, or why it has none. */
function answerText(
  result: TurnResult,
  said: readonly string[],
  typed: boolean,
): string | { failed: AgentAskFailed["code"] } {
  if (result.stopReason === "refusal") return { failed: "refused" };
  if (result.stopReason === "max_tokens") return { failed: "truncated" };
  if (result.stopReason !== "end_turn") return { failed: "agent-failed" };
  // A route that takes the schema names its final answer; the rest is what the model said.
  const text = typed ? (result.finalAnswer ?? "") : said.join("");
  return text.trim() ? text : { failed: "no-answer" };
}

type Category = "model" | "thought_level";

function selectOption(session: AgentSession, category: Category) {
  const option = session.configOptions.find((o) => o.type === "select" && o.category === category);
  return option?.type === "select" ? option : undefined;
}

const identityModel = (s: AskSession) => selectOption(s.session, "model")?.currentValue;

/** Puts the session on `wanted`, and returns what it is on. Never settles for another value. */
async function choose(
  agentId: string,
  session: AgentSession,
  category: Category,
  wanted: string | undefined,
): Promise<string | undefined> {
  const option = selectOption(session, category);
  if (wanted === undefined || option?.currentValue === wanted) return option?.currentValue;
  if (option && configOptionValues(option).some((o) => o.value === wanted)) {
    await session.setConfigOption(option.id, wanted);
    if (selectOption(session, category)?.currentValue === wanted) return wanted;
  }
  const [what, reason] =
    category === "model" ? ["model", "model-not-offered"] : ["reasoning effort", "effort-not-offered"];
  throw new OrreryError("NOT_SUPPORTED", `agent ${agentId} does not offer ${what} '${wanted}'`, { agentId, reason });
}
