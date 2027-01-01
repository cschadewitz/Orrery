/**
 * What a plugin may put in place of the daemon's own parts: a host for agents, where runs work, who answers
 * questions, and what the plan learns from artifacts. Each also fails, and answers what makes no sense. A
 * plugin's steps, gates and observers in running workflows are in `plugin-steps`.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";

export const about = "a plugin's own host, workspaces, answers and planning signals, and answers that make no sense";
export const env = everyFeature;

const PLUGIN = `
import { exec, spawn } from "node:child_process";
import { appendFileSync, mkdirSync } from "node:fs";
import { access, mkdir, readFile, writeFile } from "node:fs/promises";
import { join, posix } from "node:path";
import { createInterface } from "node:readline";

const here = import.meta.dirname;
const told = join(here, "told");
mkdirSync(told, { recursive: true });
const tell = (file, value) => appendFileSync(join(told, file + ".jsonl"), JSON.stringify(value) + "\\n");
/** How often a file is looked for is a matter of speed: each call is told once. */
const known = new Set();
const once = (file, value) => {
  const text = file + JSON.stringify(value);
  if (!known.has(text)) tell(file, value);
  known.add(text);
};
const completed = (data) => ({ kind: "completed", result: { artifactIds: [], data } });
const thrown = (code, message, details) => Object.assign(new Error(message), { code, details });

/** A host of the plugin's own on this machine. What an agent is asked for names what goes wrong. */
const box = {
  id: "box",
  spec: { id: "box", type: "local" },
  fs: {
    async readFile(path) {
      once("box", ["readFile", path]);
      if (path.includes("unreadable")) throw thrown("EIO", "the disk is on fire");
      return readFile(path, "utf8");
    },
    async readFileBytes(path, { maxBytes, signal }) {
      once("box", ["readFileBytes", path, maxBytes, signal instanceof AbortSignal]);
      if (path.includes("unreadable")) throw thrown("EIO", "the disk is on fire");
      return readFile(path);
    },
    async writeFile(path, content) {
      once("box", ["writeFile", path, content.length]);
      await writeFile(path, content);
    },
    async exists(path) {
      once("box", ["exists", path]);
      return access(path).then(() => true, () => false);
    },
    existsMany: (paths) => Promise.all(paths.map((path) => box.fs.exists(path))),
    async mkdirp(path) {
      once("box", ["mkdirp", path]);
      await mkdir(path, { recursive: true });
    },
  },
  joinPath: (...parts) => posix.join(...parts),
  exec: (command, { cwd, timeoutMs } = {}) =>
    new Promise((resolve) => {
      once("box", ["exec", command, cwd ?? null]);
      exec(command, { cwd, timeout: timeoutMs }, (error, stdout, stderr) => resolve({ code: error ? (error.code ?? null) : 0, stdout, stderr }));
    }),
  async spawnAgent(agent, { cwd, env, secrets, withheldEnv }) {
    tell("box", ["spawnAgent", agent.id, cwd, Object.keys(env ?? {}).sort(), secrets ?? null, withheldEnv ?? null]);
    if (agent.id === "refused") throw thrown("ENOENT", "there is no such box");
    const child = spawn(agent.command, agent.args, { cwd, env: { ...process.env, ...env }, stdio: ["pipe", "pipe", "pipe"] });
    let said = "";
    child.stderr.setEncoding("utf8").on("data", (text) => (said += text));
    child.stdin.on("error", () => undefined);
    const exited = new Promise((resolve) => child.once("close", (code, signal) => resolve({ code, signal })));
    void exited.then((how) => tell("box", ["exited", agent.id, how.code === 0 || how.signal !== null ? "ended" : how]));
    let open = true;
    return {
      pid: child.pid,
      exited,
      stream: {
        readable: new ReadableStream({
          start(control) {
            const lines = createInterface({ input: child.stdout });
            lines.on("line", (line) => open && line && control.enqueue(JSON.parse(line)));
            lines.once("close", () => open && control.close());
          },
          cancel: () => void (open = false),
        }),
        writable: new WritableStream({ write: (message) => void child.stdin.write(JSON.stringify(message) + "\\n") }),
      },
      stderrTail: () => said.trimEnd(),
      kill: (signal) => void child.kill(signal),
    };
  },
};

/** The place of a run is as its workflow says. */
const places = {
  name: "theirs",
  async provision({ workflowId, runId, workItem, parent, request, gitRef, gitRefObject, ...rest }) {
    tell("places", ["provision", workflowId, { workItem: workItem?.slug, parent, request: typeof request, gitRef, gitRefObject, rest: Object.keys(rest).sort() }]);
    const cwd = join(here, "places", workflowId);
    await mkdir(cwd, { recursive: true });
    switch (workflowId) {
      case "place-throws": throw thrown("NO_ROOM", "There is no room.", { beds: 0 });
      case "place-throws-text": throw "no room";
      case "place-nothing": return undefined;
      case "place-text": return "nowhere";
      case "place-unknown-host": return { hostId: "none", cwd, provider: "theirs" };
      case "place-missing": return { hostId: "local", cwd: join(cwd, "not", "there"), provider: "theirs" };
      case "place-box": return { hostId: "box", cwd, provider: "theirs", repo: "r", branch: "b" };
      default: return { hostId: "local", cwd: here, provider: "theirs" };
    }
  },
  async checkRef(ref, allowance) {
    tell("places", ["checkRef", ref, allowance ?? null]);
    if (ref.endsWith("/none")) throw thrown("NOT_SUPPORTED", "There is no such ref.");
    return "0123456789012345678901234567890123456789";
  },
  async validate(workspace) {
    tell("places", ["validate", workspace.cwd]);
  },
};

const answers = {
  "Yes?": () => "approve",
  "No?": () => "reject",
  "Nobody?": () => undefined,
  "Another?": () => "perhaps",
  "Empty?": () => "",
  "Broken?": () => { throw thrown("NO_LINE", "The line is dead.", { since: 1 }); },
  "Text?": () => { throw "dead"; },
  "Later?": () => new Promise((resolve) => setTimeout(resolve, 200, "approve")),
  "Never?": ({ signal }) => new Promise((_, reject) => signal.addEventListener("abort", () => {
    tell("asked", ["given up", String(signal.reason)]);
    reject(thrown("CANCELLED", String(signal.reason)));
  })),
};
const people = {
  async ask(query) {
    const { runId, stepRunId, requestId, signal, onNote, live, ...rest } = query;
    tell("asked", { ...rest, has: [typeof onNote, typeof live, signal?.aborted ?? null] });
    return answers[query.question](query);
  },
};

/** What an extractor answers to an artifact of a name. The TypeScript does not look whether a list holds what it should. */
const signals = {
  "all-kinds": {
    risks: [{ key: "late", title: "It may be late", description: "", category: "schedule", likelihood: 4, impact: 3, triggers: ["rain"], affects: [], mitigatedBy: [] }],
    decisions: [
      {
        ...{ key: "which-way", title: "Which way?", question: "Left or right?", criteria: [{ key: "speed", name: "Speed", weight: 2 }], scale: 10, chosen: "left" },
        options: ["left", "right"].map((key, i) => ({ key, name: key, scores: { speed: 5 + i }, pros: [], cons: [], risks: ["late"] })),
        ...{ consequences: ["No way back."], blocks: [] },
      },
      { key: "none-of-these", title: "None?", question: "", criteria: [], options: [{ key: "a", name: "A", scores: {}, pros: [], cons: [], risks: [] }], scale: 10, chosen: "b", consequences: [], blocks: [] },
    ],
    dependencies: [],
    issues: ["It found something odd."],
  },
  "no-lists": {},
  "a-text": "risks",
  "a-number": 7,
};
const extract = ({ kind, name, data }) => {
  tell("extracted", { kind, name, data });
  if (name === "throws") throw thrown("ODD", "It cannot be read.");
  return signals[name];
};

/** What a step may answer that it was not asked for. What is no outcome at all is in executor.rs of orrery-hooks. */
const oddly = {
  "no-kind": () => ({ result: { artifactIds: [], data: { fine: true } } }),
  "ends-the-run": () => completedWith({ outcome: "failure", message: "Enough." }),
  "failed-plainly": () => ({ kind: "failed", error: { code: "PLAIN", message: "plainly" } }),
  "no-json": () => completed({ un: undefined, nan: NaN, deep: { fn() {} } }),
  "throws-nothing": () => { throw undefined; },
  "throws-an-object": () => { throw { code: "ODD", message: "not an error" }; },
  "throws-a-code": () => { throw thrown("RUN_STATE", "a code of the daemon's", { a: 1 }); },
};
const completedWith = (more) => ({ ...completed({}), result: { artifactIds: [], data: {}, ...more } });

export default {
  name: "parts",
  register(api) {
    api.agents.addHost(box);
    const scripted = api.agents.listAgents().find(({ id }) => id === "scripted");
    const boxed = (id, more = {}) => api.agents.addAgent({ ...scripted, id, name: "In a box: " + id, roles: [], hostId: "box", ...more });
    boxed("boxed");
    boxed("refused");
    boxed("gone", { args: ["-e", "console.error('no licence'); process.exit(3)"] });
    boxed("mute", { args: ["-e", "console.log('{}')"] });
    api.agents.mapRole("packer", "boxed");
    api.setWorkspaceProvider(places);
    api.setHumanInput(people);
    api.plan.addSignalExtractor(extract);
    const step = (type, execute, validate) => api.executors.register({ type, execute, ...(validate && { validate }) });
    step("custom:record", async (ctx) => {
      const { id } = await ctx.recordArtifact({ kind: "finding", name: ctx.node.name }, "Found.\\n");
      return { kind: "completed", result: { artifactIds: [id], data: {} } };
    });
    step("custom:oddly", async (ctx) => oddly[ctx.node.as]());
    // Not even a promise.
    step("custom:at-once", () => completed({ at: "once" }));
    step("custom:throws-at-once", () => { throw new RangeError("at once"); });
    step("custom:strays", async () => {
      setTimeout(() => { throw new Error("nobody catches this"); }, 1);
      void Promise.reject(thrown("LOST", "nobody waits for this"));
      await new Promise((resolve) => setTimeout(resolve, 100));
      return completed({ still: "here" });
    });
    step("custom:waits", (ctx) => new Promise((resolve, reject) => {
      tell("waits", ["begun", ctx.signal.aborted]);
      ctx.signal.addEventListener("abort", () => {
        tell("waits", ["aborted", String(ctx.signal.reason)]);
        reject(ctx.signal.reason);
      });
    }));
    if (!api.lifecycle) return;
    const odd = { undefined: undefined, null: null, text: "block", empty: {}, "another-word": { decision: "perhaps" }, "a-list": [], "no-such-field": { decision: "block", because: "x" }, "a-long-reason": { decision: "block", reason: "r".repeat(3000) } };
    const orders = new Map();
    api.lifecycle.gate("run.admit", ({ runId, payload }) => {
      orders.set(runId, payload.inputNames.find((name) => name.startsWith("odd-"))?.slice(4));
      return undefined;
    });
    api.lifecycle.gate("step.pre", ({ runId }) => {
      const order = orders.get(runId);
      if (order === "late") return new Promise((resolve) => setTimeout(resolve, 300, { decision: "block", reason: "Late." }));
      return odd[order];
    }, { id: "odd", retainReason: true });
  },
};
`;

const SCRIPTED = "scripted";
const line = (nodes) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  const edges = ids.slice(1).map((to, i) => ({ from: ids[i], to }));
  return {
    start: "start",
    nodes: { start: { type: "start" }, ...nodes, end: { type: "end", outcome: "success" } },
    edges,
  };
};
const workflow = (id, nodes, more = {}) => ({ id, name: id, version: "1", ...line(nodes), ...more });
const set = { type: "set", vars: { seen: true } };
const writes = (id, kind, agent, extension = "md") => ({
  type: "agent",
  agent,
  prompt: `Write ${kind}.`,
  produces: [{ kind, name: kind, path: `.orrery/parts/{{ run.id }}/${id}.${extension}` }],
  completion: { maxFollowUps: 0, maxAttempts: 1 },
});
const gate = (question) => ({
  type: "gate",
  question,
  options: [
    { id: "approve", label: "Approve" },
    { id: "reject", label: "Reject" },
  ],
});

const QUESTIONS = ["Yes?", "No?", "Nobody?", "Another?", "Empty?", "Broken?", "Text?", "Later?"];
const FOUND = ["all-kinds", "no-lists", "a-text", "a-number", "unknown"];
const OUTCOMES = [
  "no-kind",
  "ends-the-run",
  "failed-plainly",
  "no-json",
  "throws-nothing",
  "throws-an-object",
  "throws-a-code",
];
const VERDICTS = ["null", "text", "empty", "another-word", "a-list", "no-such-field", "a-long-reason", "late"];
const slug = (text) =>
  text
    .toLowerCase()
    .replace(/[^a-z]+/g, "-")
    .replace(/-$/, "");

const WORKFLOWS = [
  workflow("box-writes", { write: writes("boxed", "parts-note", { id: "boxed" }) }),
  workflow("box-role", { write: writes("packed", "parts-note", { role: "packer" }) }),
  workflow("box-unreadable", { write: writes("unreadable", "parts-note", { id: "boxed" }) }),
  // What says that it is a picture is read as bytes.
  ...["picture", "unreadable-picture"].map((id) =>
    workflow(`box-${id}`, { write: writes(id, "parts-note", { id: "boxed" }, "png") }),
  ),
  ...["refused", "gone", "mute"].map((id) => workflow(`box-${id}`, { write: writes(id, "parts-note", { id }) })),
  ...["throws", "throws-text", "nothing", "text", "unknown-host", "missing"].map((id) =>
    workflow(`place-${id}`, { note: set, write: writes(id, "parts-note", { id: SCRIPTED }) }),
  ),
  workflow("place-box", { write: writes("placed", "parts-note", { id: "boxed" }) }),
  ...[...QUESTIONS, "Never?"].map((question) => workflow(`ask-${slug(question)}`, { ask: gate(question), after: set })),
  ...[...FOUND, "throws"].map((name) => workflow(`found-${name}`, { record: { type: "custom:record", name } })),
  ...OUTCOMES.map((as) => workflow(`outcome-${as}`, { odd: { type: "custom:oddly", as }, after: set })),
  ...["at-once", "throws-at-once", "strays", "waits"].map((id) =>
    workflow(`step-${id}`, { it: { type: `custom:${id}` } }),
  ),
  ...VERDICTS.map((order) => workflow(`verdict-${order}`, { it: set }, { vars: { [`odd-${order}`]: true } })),
];

const PLAYBOOK = {
  "parts-note": [{ body: "A note of the plugin's." }],
};

export function prepare(workspace) {
  const files = WORKFLOWS.map((definition) => {
    const file = join(workspace, `${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  writeFileSync(join(workspace, "plugin.mjs"), PLUGIN);
  const playbook = join(workspace, "demo-playbook.yaml");
  const kinds = Object.entries(PLAYBOOK).map(([kind, entries]) => `  ${kind}: ${JSON.stringify(entries)}\n`);
  writeFileSync(playbook, readFileSync(playbook, "utf8").replace(/^kinds:\n/m, `kinds:\n${kinds.join("")}`));
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^workflows:\n/m, `workflows:\n${files.join("")}`)
      .replace(/^plugins: \[\]\n/m, `plugins: [${JSON.stringify(join(workspace, "plugin.mjs"))}]\n`),
  );
}

const over = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export async function run(daemon) {
  const { call, must, until } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await call("agents.list", {});
  const [{ id: planId }] = (await must("plans.list", {})).plans;
  const [item] = (await must("items.list", { planId })).items;
  // A run that has no place is not one yet: to admit it would try again by itself, at a time of its own.
  const begin = async (workflowId, more = {}) => {
    if (workflowId.startsWith("place-")) return (await call("runs.start", { workflowId })).result?.runId;
    const { result } = await call("runs.admit", { workflowId, idempotencyKey: `parts-${workflowId}`, ...more });
    return result?.state === "accepted" ? result.runId : undefined;
  };
  const story = async (runId) => {
    if (runId === undefined) return;
    await until("runs.get", { runId }, over, 20_000);
    await call("runs.events", { runId });
  };
  for (const { id } of WORKFLOWS) {
    if (id === "ask-never" || id === "step-waits") continue;
    await story(await begin(id, id.startsWith("found-") ? { workItemId: item.id } : {}));
  }
  await call("plan.get", { planId });
  for (const list of ["risks.list", "decisions.list", "dependencies.list"]) await call(list, { planId });
  // Running is not enough: a slow daemon has then not begun the step yet, or not asked.
  const asked = ({ run }) => run.waitingOn !== undefined;
  const begun = ({ steps }) => steps.some(({ nodeType, startedAt }) => nodeType !== "start" && startedAt);
  for (const [id, there] of [
    ["ask-never", asked],
    ["step-waits", begun],
  ]) {
    const runId = await begin(id);
    await until("runs.get", { runId }, there, 20_000);
    await new Promise((resolve) => setTimeout(resolve, 500));
    await call("runs.cancel", { runId });
    await story(runId);
  }
  for (const gitRef of ["refs/heads/main", "refs/heads/none"])
    await story(await begin("step-at-once", { gitRef, idempotencyKey: `parts-${gitRef}` }));
}
