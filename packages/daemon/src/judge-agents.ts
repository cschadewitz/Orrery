/**
 * The running agents the plain-language rule judge asks (#701, `@orrery/agents/review-judge` plain-rule-agent.ts).
 *
 * An agent takes seconds to start, so every session's judge shares them: one that can take a question is reused, a
 * second is started when a call arrives while the first is answering, and past that the call is refused and goes to the
 * person. Each question still gets a session of its own (`openAgentAsker`). An agent nobody asked for a while is
 * stopped, and so is the one longest idle when another setup needs its place.
 */
import { silentLogger, type Logger } from "@orrery/core";
import { AgentAskFailed, openAgentAsker, type AgentAsker } from "@orrery/agents/ask-agent";
import type { PlainRuleAgentService, PlainRuleAgentSetup } from "@orrery/agents/review-judge";

export interface JudgeAgents extends PlainRuleAgentService {
  /** Stops every agent and refuses later questions. */
  readonly close: () => Promise<void>;
}

export interface JudgeAgentsOptions {
  readonly logger?: Logger | undefined;
  /** How long an agent is kept ready without a question. */
  readonly idleMs?: number;
  /** Agents at once with the same setup, and in all. Each may hold one more process, started for its next question. */
  readonly perSetup?: number;
  readonly total?: number;
  /** Tests only. */
  readonly open?: typeof openAgentAsker;
}

interface Entry {
  readonly key: string;
  readonly asker: Promise<AgentAsker>;
  readonly stop: AbortController;
  busy: boolean;
  usedAt: number;
  idle?: ReturnType<typeof setTimeout> | undefined;
}

export function judgeAgents(options: JudgeAgentsOptions = {}): JudgeAgents {
  const { logger = silentLogger, idleMs = 10 * 60_000, perSetup = 2, total = 4, open = openAgentAsker } = options;
  const entries = new Set<Entry>();
  const stopping = new Set<Promise<void>>();
  let closed = false;
  let clock = 0;

  const drop = (entry: Entry) => {
    if (!entries.delete(entry)) return;
    clearTimeout(entry.idle);
    entry.stop.abort();
    const done = entry.asker
      .then((asker) => asker.close())
      .catch(() => undefined)
      .finally(() => stopping.delete(done));
    stopping.add(done);
  };
  const rest = (entry: Entry) => {
    entry.busy = false;
    entry.usedAt = ++clock;
    clearTimeout(entry.idle);
    entry.idle = setTimeout(() => drop(entry), idleMs);
    entry.idle.unref();
  };
  const start = (key: string, setup: PlainRuleAgentSetup): Entry => {
    const stop = new AbortController();
    const { spec, model, effort, system, schema } = setup;
    const asker = open({ agent: spec, model, effort, system, schema, signal: stop.signal, logger });
    const entry: Entry = { key, asker, stop, busy: false, usedAt: 0 };
    entries.add(entry);
    rest(entry);
    asker.catch((error: unknown) => {
      drop(entry);
      if (!stop.signal.aborted)
        logger.warn("the plain-language rule judge's agent did not start", {
          agentId: spec.id,
          code: error instanceof AgentAskFailed ? error.code : "start-failed",
        });
    });
    return entry;
  };

  /** An agent free to answer, or none: starting one when there is room, or room can be made. */
  const free = (key: string, setup: PlainRuleAgentSetup): Entry | undefined => {
    const same = [...entries].filter((e) => e.key === key);
    const ready = same.find((e) => !e.busy);
    if (ready) return ready;
    if (same.length >= perSetup) return undefined;
    if (entries.size >= total) {
      const [oldest] = [...entries].filter((e) => !e.busy).sort((a, b) => a.usedAt - b.usedAt);
      if (!oldest) return undefined;
      drop(oldest);
    }
    return start(key, setup);
  };
  const keyOf = (s: PlainRuleAgentSetup) => JSON.stringify([s.spec, s.model, s.effort, s.system, s.schema]);

  return Object.freeze({
    warm: (setup: PlainRuleAgentSetup) => {
      const key = keyOf(setup);
      // Never at another setup's cost: a question may do that, a guess may not.
      if (closed || entries.size >= total || [...entries].some((e) => e.key === key)) return;
      start(key, setup);
    },
    ask: async (setup, text, { signal, beforeSend }) => {
      const refuse = (code: "busy" | "cancelled") => new AgentAskFailed(code, setup.spec.id);
      if (closed || signal.aborted) throw refuse("cancelled");
      const entry = free(keyOf(setup), setup);
      if (!entry) throw refuse("busy");
      entry.busy = true;
      clearTimeout(entry.idle);
      let onAbort!: () => void;
      const aborted = new Promise<never>((_, reject) => {
        onAbort = () => reject(refuse("cancelled"));
        signal.addEventListener("abort", onAbort, { once: true });
      });
      aborted.catch(() => undefined);
      try {
        // A caller that stops waiting leaves the starting agent to the next question.
        const asker = await Promise.race([entry.asker, aborted]);
        const answer = await asker.ask(text, { signal, beforeSend });
        return { text: answer.text, ownTools: asker.ownTools };
      } finally {
        signal.removeEventListener("abort", onAbort);
        if (entries.has(entry)) rest(entry);
      }
    },
    close: async () => {
      closed = true;
      for (const entry of [...entries]) drop(entry);
      await Promise.all(stopping);
    },
  } satisfies JudgeAgents);
}
