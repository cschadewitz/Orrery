/** Agents that answer from a list of turns: whoever is asked next does the next of them. */
import { createHash } from "node:crypto";
import { posix } from "node:path";
import { setImmediate } from "node:timers/promises";
import { AgentRegistry } from "@orrery/agents";
import { AgentSpecSchema, OrreryError } from "@orrery/core";

const CANCEL_WAIT_MS = 300;

/** `one` has a session for each step; `two` keeps one for the run, reviews, runs commands and gives typed results. */
const SPECS = [
  { id: "one", command: "one", roles: ["writer"] },
  { id: "two", command: "two", roles: ["writer", "reviewer"], sessionMode: "per-run" },
];

/**
 * The agents of an installation, which outlive its processes, and all that they heard. `cancel` is for a turn in
 * which a person cancels the run, or the one that it is part of.
 */
export function agentsThat(turns, cancel) {
  const heard = [];
  /** What the agents wrote. It is in no folder: a story's secrets are taken out of the names of folders too. */
  const files = new Map();
  let asked = 0;
  let opened = 0;

  const open = async ({ agent, readOnly, outputSchema }) => {
    const id = `session-${++opened}`;
    heard.push(["open", id, agent.id, readOnly === true, outputSchema ?? null]);
    let close;
    const closed = new Promise((resolve) => (close = resolve));
    let end;
    const cancelled = new Promise((resolve) => (end = resolve));
    const listeners = new Set();
    /** What both a prompt and a command begin with. */
    const next = () => {
      const does = turns[asked++ % turns.length];
      for (const summary of does.says)
        for (const listener of listeners) listener({ sessionId: id, raw: {}, summary, at: 0 });
      if (does.leaves) close();
      if (does.fails)
        throw does.fails.code ? new OrreryError(does.fails.code, does.fails.message) : new Error(does.fails.message);
      return does;
    };
    return {
      id,
      agentId: agent.id,
      hostId: "local",
      cwd: "/work",
      acpSessionId: id,
      closed,
      configOptions: [],
      onUpdate(listener) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      async prompt(input, { turn, review, outputSchema }) {
        heard.push(["prompt", id, input, review ?? null, outputSchema ?? null, turn.followUp, turn.deliverables]);
        const does = next();
        for (const [i, { path }] of turn.deliverables.entries()) {
          const content = does.writes[i % does.writes.length];
          if (content === null) continue;
          files.set(path, content);
        }
        let { stop } = does;
        if (does.cancels) {
          cancel(does.cancels, turn.runId);
          stop = "cancelled";
        }
        if (does.waits) {
          const tired = new Promise((resolve) => setTimeout(resolve, CANCEL_WAIT_MS, stop));
          stop = await Promise.race([cancelled.then(() => "cancelled"), tired]);
        }
        return { stopReason: stop, durationMs: 5, ...(does.answer !== null && { finalAnswer: does.answer }) };
      },
      setConfigOption: async () => [],
      cancel: async () => end(),
      close: async () => {
        heard.push(["close", id]);
        close();
      },
      ...(agent.id === "two" && {
        structuredOutput: true,
        codeReview: true,
        runCommand: async (command, { turn }) => {
          heard.push(["command", id, command, turn.task]);
          return { ...next().ran, durationMs: 5 };
        },
      }),
    };
  };

  const host = {
    id: "local",
    spec: { id: "local", type: "local" },
    // Each answer comes in a later turn of the event loop, as a disk's does.
    fs: {
      readFile: (path) => setImmediate(files.get(path)),
      exists: (path) => setImmediate(files.has(path)),
      existsMany: (paths) => setImmediate(paths.map((path) => files.has(path))),
    },
    joinPath: (...parts) => posix.join(...parts),
  };
  const registry = (clock) => {
    const agents = new AgentRegistry(clock).addHost(host);
    for (const spec of SPECS) agents.addAgent(AgentSpecSchema.parse(spec));
    return agents;
  };
  return { heard, open, registry };
}

/**
 * The events with the prompt that a turn's record names in place of its hash and its beginning: these hold ids, and
 * the beginning may end in the middle of one.
 */
export function withPrompts(events, heard) {
  const hash = (text) => createHash("sha256").update(text).digest("hex");
  const sent = new Map();
  for (const [what, , text] of heard) if (what === "prompt") sent.set(hash(text), text);
  return events.map((event) => {
    if (event.type !== "agent.turn.started" || !event.payload.promptPreview) return event;
    const { promptHash, promptPreview, ...payload } = event.payload;
    const text = sent.get(promptHash);
    if (text === undefined && !/^(command|code review): /.test(promptPreview)) return { ...event, payload };
    const of = text === undefined ? promptPreview : text.slice(0, 400) === promptPreview;
    return { ...event, payload: { ...payload, promptPreview: of } };
  });
}
