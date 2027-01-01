/** Agents that answer from a list of turns: whoever is asked next does the next of them. */
import { createHash } from "node:crypto";
import { posix } from "node:path";
import { setImmediate } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { AgentRegistry, HostFileTooLarge } from "@orrery/agents";
import { AgentSpecSchema, CapabilitiesConfigSchema, HostSpecSchema, OrreryError } from "@orrery/core";

const CANCEL_WAIT_MS = 300;

/** `one` has a session for each step; `two` keeps one for the run, reviews, runs commands and gives typed results. */
const SPECS = [
  { id: "one", command: "one", roles: ["writer"] },
  { id: "two", command: "two", roles: ["writer", "reviewer"], sessionMode: "per-run" },
];

const SERVERS = ["git", "web", "gone", "mute"];

/** The same two and a third where steps are given more: servers, skills, secrets, limits and models. */
const GIVEN = [
  {
    ...SPECS[0],
    models: [{ id: "m1", name: "M1" }],
    capabilities: {
      mcpServers: { enable: ["git"], available: SERVERS.slice(1) },
      skills: { available: ["style", "house"] },
    },
  },
  {
    ...SPECS[1],
    capabilities: { mcpServers: { available: SERVERS }, skills: { available: ["style", "house"] } },
  },
  {
    id: "three",
    driver: "claude-agent-sdk",
    roles: ["writer"],
    sessionMode: "per-run",
    env: { PLAIN: "text" },
    claudeCode: { maxTurns: 9 },
    capabilities: { mcpServers: { available: SERVERS }, skills: { enable: ["style"], available: ["house"] } },
  },
];
const CATALOG = {
  mcpServers: {
    git: { command: "/usr/bin/git-mcp", args: ["--all"], env: { GIT: "yes" } },
    web: { command: "web-mcp" },
    gone: { command: "gone-mcp" },
    mute: { command: "mute-mcp" },
  },
  skills: { style: { path: "style" }, house: { path: "house/SKILL.md", version: "2" } },
};
const SECRETS = {
  gh: { host: "local", provider: "env", name: "GH" },
  npm: { host: "local", provider: "file", path: "/etc/npm" },
  far: { host: "elsewhere", provider: "env", name: "FAR" },
};
/** Where the skills are, which no story may tell. */
export const SKILLS = fileURLToPath(new URL("skills", import.meta.url));
const MODELS = ["m1", "m2", "m3"].map((value) => ({ value, name: value.toUpperCase() }));

/**
 * The agents of an installation, which outlive its processes, and all that they heard. `cancel` is for a turn in
 * which a person cancels the run, or the one that it is part of. `given` says how each session opens, and which of
 * the questions about grants are answered with yes. `from` is the `state` of the same agents in another process.
 */
export function agentsThat(turns, cancel, given, from) {
  const heard = [];
  /**
   * What the agents wrote: text, or bytes and what happens to who reads them. It is in no folder: a story's secrets
   * are taken out of the names of folders too.
   */
  const files = new Map(Object.entries(from?.files ?? {}));
  let { asked, opened, wanted } = from ?? { asked: 0, opened: 0, wanted: 0 };
  /** Whether what a run is about to use is granted to it, which may change at any time. */
  const granted = async (what, { runId, uses }) => {
    heard.push([what, runId, uses]);
    if (!given.grants[wanted++ % given.grants.length])
      throw new OrreryError("AUTHORITY_DENIED", `no grant for this ${what}`);
  };
  /** What a session does with what it is given before it is open. */
  const begin = async (id, options) => {
    const { agent, authorizeSecretUse, onSecretValues, authorizeCapabilityDelivery, requireEmbeddedContext } = options;
    heard.push(["given", id, agent.mcpServers, agent.env, agent.claudeCode ?? null]);
    const fails = given.opens[(opened - 1) % given.opens.length];
    if (fails) throw new OrreryError(fails.code, fails.message);
    const secrets = Object.values(agent.env).filter((value) => typeof value === "object");
    if (secrets.length > 0) {
      const from = { provider: "env", hostId: "local", hostBinding: "here", agentId: agent.id };
      await authorizeSecretUse(secrets.map(({ secret }) => ({ secret, ...from })));
      onSecretValues(secrets.map(({ secret }) => `value-of-${secret}`));
    }
    await authorizeCapabilityDelivery?.();
    if (requireEmbeddedContext && agent.id === "one" && opened % 2 === 1) throw requireEmbeddedContext();
  };

  const open = async (options) => {
    const { agent, readOnly, outputSchema } = options;
    const id = `session-${++opened}`;
    heard.push(["open", id, agent.id, readOnly === true, outputSchema ?? null]);
    if (given) await begin(id, options);
    let model = "m1";
    let prompts = 0;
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
      get configOptions() {
        const option = { type: "select", id: "model", name: "Model", category: "model" };
        return given && agent.id !== "one" ? [{ ...option, currentValue: model, options: MODELS }] : [];
      },
      ...(given && agent.id !== "one" && { promptCapabilities: { embeddedContext: true } }),
      onUpdate(listener) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      async prompt(input, { turn, review, outputSchema }) {
        const blocks = typeof input === "string" ? [{ type: "text", text: input }] : input;
        const [{ text }] = blocks.slice(-1);
        const said = ["prompt", id, text, review ?? null, outputSchema ?? null, turn.followUp, turn.deliverables];
        heard.push([...said, ...(blocks.length > 1 ? [blocks.slice(0, -1)] : [])]);
        prompts++;
        const does = next();
        if (does.moves) model = does.moves;
        if (does.asks) {
          // A message of its own, which comes when what was said before it is recorded.
          await setImmediate();
          const kinds = { yes: "allow_once", no: "reject_once", always: "allow_always" };
          const choices = Object.entries(kinds).map(([optionId, kind]) => ({ optionId, name: optionId, kind }));
          const toolCall = { toolCallId: "call-9", title: "Write note.md" };
          const answer = await options.askPermission({ sessionId: id, toolCall, options: choices }).then(
            (answer) => answer ?? null,
            ({ code, message }) => ({ code, message }),
          );
          heard.push(["asked", id, answer]);
        }
        for (const [i, { path }] of turn.deliverables.entries()) {
          const content = does.writes[i % does.writes.length];
          if (content === null) continue;
          files.set(path, content.cancels ? { ...content, runId: turn.runId } : content);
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
      async setConfigOption(option, value) {
        heard.push(["set", id, option, value]);
        if (value === "m3" && prompts > 0) throw new OrreryError("AGENT_PROTOCOL", "Not in the middle of it.");
        model = value;
        return this.configOptions;
      },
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

  const bytesOf = (file) => (typeof file === "string" ? Buffer.from(file) : Buffer.from(file.base64, "base64"));
  const host = {
    id: "local",
    spec: HostSpecSchema.parse({ id: "local", ...(given ? { type: "ssh", host: "far.example" } : { type: "local" }) }),
    // Each answer comes in a later turn of the event loop, as a disk's does.
    fs: {
      readFile: (path) => setImmediate(bytesOf(files.get(path)).toString("utf8")),
      readFileBytes: async (path, { maxBytes, signal }) => {
        heard.push(["read", path, maxBytes]);
        await setImmediate();
        const file = files.get(path);
        const { size, breaks, cancels, base64 } = file;
        if (size !== undefined) throw new HostFileTooLarge(maxBytes, size ?? undefined);
        if (breaks?.code) throw new OrreryError(breaks.code, breaks.message);
        if (breaks) throw new Error(breaks.message);
        if (cancels) {
          files.set(path, { base64 });
          const aborted = new Promise((_, reject) =>
            signal.addEventListener("abort", () => reject(signal.reason), { once: true }),
          );
          cancel(cancels, file.runId);
          await Promise.race([aborted, new Promise((resolve) => setTimeout(resolve, CANCEL_WAIT_MS))]);
        }
        return bytesOf(file);
      },
      exists: (path) => setImmediate(files.has(path)),
      existsMany: (paths) => setImmediate(paths.map((path) => files.has(path))),
    },
    joinPath: (...parts) => posix.join(...parts),
    /** Only where a server is gets asked here. */
    exec: async (script) => {
      heard.push(["exec", createHash("sha256").update(script).digest("hex")]);
      if (script.includes("mute-mcp")) throw new Error("The line is dead.");
      if (script.includes("gone-mcp")) return { code: 3, stdout: "", stderr: "" };
      const path = script.includes("/usr/bin/git-mcp") ? "1:/usr/bin/git-mcp" : "0:/opt/web-mcp";
      return { code: 0, stdout: `Welcome.\n__orrery_path__=${path}\n`, stderr: "" };
    },
  };
  const registry = (clock) => {
    const agents = new AgentRegistry(clock).addHost(host);
    for (const spec of given ? GIVEN : SPECS) agents.addAgent(AgentSpecSchema.parse(spec));
    return given ? agents.setCapabilities(CapabilitiesConfigSchema.parse(CATALOG), SKILLS).setSecrets(SECRETS) : agents;
  };
  const checks = given && {
    capabilityUse: (request) => granted("use", request),
    secretUse: (request) => granted("secret", request),
  };
  const state = () => ({ asked, opened, wanted, files: Object.fromEntries(files) });
  return { heard, open, registry, checks, state };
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
