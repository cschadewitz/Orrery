/** What the scenarios about hooks share: workflows with hooks, who answers them over the web, and how they are run. */
import { createHmac } from "node:crypto";
import { chmodSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { everyFeature } from "./features.mjs";
import { needsPosix } from "./systems.mjs";

const SIGNING_KEY = "a key for the comparison only";
export const hookedEnv = { ...everyFeature, HOOK_KEY: SIGNING_KEY, HOOK_WORD: "a word for the comparison only" };

export const says =
  (body = "", status = 200, headers = {}) =>
  (answer) => {
    const plain = typeof body === "string" || Buffer.isBuffer(body);
    answer.writeHead(status, headers).end(plain ? body : JSON.stringify(body));
  };
export const hangs = () => {};
export const cut = (answer) => answer.socket.destroy();
/** One answer the first time, another from then on. */
export const first = (one, then) => (answer, asked) => (asked === 1 ? one : then)(answer, asked);

const start = { type: "start" };
/** A workflow with `hooks` of its own: its steps in a line, so that events have one possible order. */
export const hooked = (id, nodes, hooks) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  return {
    id,
    name: `Hooked: ${id}`,
    version: "1",
    capabilities: { hooks: true },
    hooks,
    start: "start",
    nodes: { start, ...nodes, end: { type: "end", outcome: "success" } },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
};
export const set = { type: "set", vars: { seen: true } };
export const written = (kind, required = true) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write ${kind}.`,
  produces: [{ kind, name: kind, path: ".orrery/hooked/{{ run.id }}.md", required }],
  completion: { maxFollowUps: 1, maxAttempts: 1 },
});
/** Where the web is, until it is open. */
const NOWHERE = "http://web.invalid";
export const http = (path, more = {}) => ({ url: `${NOWHERE}/${path}`, ...more });
export const program = (home, id) => ({ program: join(home, "hooks", `${id}.sh`), interpreter: "/bin/sh" });

/** The scripted agent's answers: "allowed" and "asked" ask before they write, about a file of that name. */
const PLAYBOOK = {
  "hooked-note": [{ body: "Note {n}." }],
  allowed: [{ askPermission: true, permissionPath: "allowed.md", body: "It was allowed." }],
  asked: [{ askPermission: true, permissionPath: "asked.md", body: "Somebody allowed it." }],
};

/** Write the workflows, the daemon's own `hooks`, the programs, `{ id: text }`, and the catalog's `servers`. */
export function writeHooks(workspace, home, { workflows, programs = {}, hooks = [], servers }) {
  if (Object.keys(programs).length > 0) needsPosix("its hooks are shell scripts");
  const files = workflows.map((definition) => {
    const file = join(workspace, `hooked-${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  mkdirSync(join(home, "hooks"));
  for (const [id, text] of Object.entries(programs)) {
    const { program: file } = program(home, id);
    writeFileSync(file, `#!/bin/sh\n${text}\n`);
    chmodSync(file, 0o755);
  }
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    `${readFileSync(config, "utf8")
      .replace("version: 1", "version: 3")
      .replace(/^workflows:\n/m, `workflows:\n${files.join("")}`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n")
      .replace(
        /^ {4}permissions:\n {6}rules: \[\]\n/m,
        "    permissions:\n      default: ask\n      rules:\n        - { match: { path: allowed.md }, decision: allow }\n",
      )}
hooks: ${JSON.stringify({ http: { allowedUrls: [`${NOWHERE}/*`] }, list: hooks })}
secrets:
  hook-key: { host: local, provider: env, name: HOOK_KEY }
  hook-word: { host: local, provider: env, name: HOOK_WORD }
memory: { repo: "git@github.com:Example/Demo.git" }
${servers ? `capabilities: ${JSON.stringify({ mcpServers: servers })}\n` : ""}`,
  );
  const playbook = join(workspace, "demo-playbook.yaml");
  const kinds = Object.entries(PLAYBOOK).map(([kind, entries]) => `  ${kind}: ${JSON.stringify(entries)}\n`);
  writeFileSync(playbook, readFileSync(playbook, "utf8").replace(/^kinds:\n/m, `kinds:\n${kinds.join("")}`));
}

/**
 * Who is asked over the web: `answers` by path, each given the answer to write, how often this hook has asked
 * there, and the event. It keeps what it was sent.
 */
async function openWeb(answers) {
  const [asked, times] = [new Map(), new Map()];
  const server = createServer((request, answer) => {
    const chunks = [];
    request.on("data", (chunk) => chunks.push(chunk));
    request.on("end", () => {
      const body = Buffer.concat(chunks);
      const text = body.toString("utf8");
      const event = JSON.parse(text);
      const by = `${request.url} ${event.hookId}`;
      const count = (times.get(by) ?? 0) + 1;
      times.set(by, count);
      const { "orrery-signature": signature, ...headers } = request.headers;
      const signed = `sha256=${createHmac("sha256", SIGNING_KEY).update(body).digest("hex")}`;
      const sent = {
        request: `${request.method} ${request.url} HTTP/${request.httpVersion}`,
        // How long a run took is in the body, and so in its length.
        headers: Object.fromEntries(
          Object.entries({ ...headers, "content-length": Number(headers["content-length"]) - body.length }).sort(
            ([a], [b]) => (a < b ? -1 : 1),
          ),
        ),
        signed: signature && signature === signed,
        // A receiver checks the signature of the very bytes: spaces, escapes and the order of keys are part of it.
        event: JSON.stringify(event) === text ? event : text,
      };
      asked.set(by, [...(asked.get(by) ?? []), sent]);
      const path = request.url.slice(1).split("?")[0];
      const play = Object.hasOwn(answers, path) ? answers[path] : undefined;
      if (typeof play === "function") play(answer, count, event);
      else answer.writeHead(404).end();
    });
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    origin: `http://127.0.0.1:${server.address().port}`,
    /** How often `path` was asked. */
    count: (path) => [...times].reduce((sum, [by, count]) => (by.startsWith(`/${path} `) ? sum + count : sum), 0),
    /** What it was sent since the last time, by hook: several are told at the same time. */
    drain: () => {
      const all = [...asked].sort(([a], [b]) => (a < b ? -1 : 1));
      asked.clear();
      return Object.fromEntries(all);
    },
    close: () => {
      server.close();
      server.closeAllConnections();
    },
  };
}

/** Open the web, tell the workflows and the configuration where it is, and `play` with it. */
export async function withWeb({ workspace, record }, workflows, answers, play) {
  const web = await openWeb(answers);
  try {
    for (const name of ["orrery.config.yaml", ...workflows.map(({ id }) => `hooked-${id}.yaml`)]) {
      const file = join(workspace, name);
      writeFileSync(file, readFileSync(file, "utf8").replaceAll(NOWHERE, web.origin));
    }
    await play({ ...web, tell: (step) => record(`the web was asked: ${step}`, web.drain()) });
    record("what the web was still asked", web.drain());
  } finally {
    web.close();
  }
}

/** Trust every hook as it is, but those that `except` names. */
export async function trustHooks({ call, must }, except = /^$/) {
  const { hooks } = await must("hooks.list", {});
  for (const { hookRef } of hooks) {
    if (except.test(hookRef)) continue;
    const { definitionDigest, programDigest, interpreterPath } = (await must("hooks.trust", { hookRef })).review;
    await must("hooks.trust", { hookRef, reviewed: { definitionDigest, programDigest, interpreterPath } });
  }
  await call("hooks.list", {});
}

const over = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

/**
 * Start a run of `workflowId`, answer whatever it asks with yes, and record its log. Resolves with its id. What
 * an agent was allowed has no fixed place in the log (`workspace.mjs`): of such a run the file alone is compared.
 */
export async function runToItsEnd({ call, record }, workflowId, { log = true, key = workflowId } = {}) {
  const idempotencyKey = `hooked-${key}`;
  const { result } = await call("runs.admit", { workflowId, idempotencyKey });
  // A gate that refuses a run leaves only the id that it would have had.
  if (result?.state !== "accepted") return undefined;
  const { runId } = result;
  const quiet = async (method) => (await call(method, { runId }, { quiet: true })).result;
  const answered = new Set();
  while (!over(await quiet("runs.get"))) {
    const open = (await quiet("inputs.list")).inputs.find(({ id }) => !answered.has(id));
    if (!open) {
      await new Promise((resolve) => setTimeout(resolve, 50));
      continue;
    }
    record("a question", open);
    // What the agent said before it asked reaches the log on another way, and may be behind. And the number of a
    // run's last event is read before its state: the answer that first says it waits may be one short.
    let [at, seen] = [Date.now(), undefined];
    while (Date.now() - at < 250) {
      const { lastSeq } = await quiet("runs.get");
      if (lastSeq !== seen) [at, seen] = [Date.now(), lastSeq];
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    // A run that waits for a person has a boundary to go on from, and the first to ask makes the key of it.
    if (!open.live) await call("runs.get", { runId });
    answered.add(open.id);
    const optionId = open.live ? "allow" : "approve";
    await call("inputs.answer", { requestId: open.id, optionId, ...(open.live && { live: open.live.target }) });
  }
  await call("runs.get", { runId });
  if (log) await call("runs.events", { runId });
  return runId;
}

/**
 * Time for the note of what an agent was allowed, which waits for the run's other events and which both daemons
 * lose if the run ends first: the start of another agent has none. So nothing a hook denies may fail the step.
 */
const REST = { rest: written("hooked-note") };
const agentAt = /^(prompt|step\.completing|tool|permission)/;

/**
 * A workflow of one hook for each of `cases`: its event, what the web says (`say`), the program does (`run`)
 * or the tool it calls (`mcp`, `orrery`), the file the agent writes for a gate at a tool (`tool`), and what is not the default.
 */
export const caseWorkflows = (home, cases) =>
  Object.entries(cases).map(([id, { event, run, mcp, orrery, tool, match, onFailure, payload }]) =>
    hooked(
      id,
      { it: agentAt.test(event) ? written(tool ?? "hooked-note", tool === undefined) : set, ...(tool && REST) },
      [
        {
          id,
          event,
          ...((match || event === "step.pre") && { match: { ...(event === "step.pre" && { node: "it" }), ...match } }),
          ...(mcp && { mcp }),
          ...(orrery && { orrery }),
          ...(!mcp && !orrery && (run === undefined ? { http: http(id) } : { command: program(home, id) })),
          ...(/hangs/.test(id) && { timeout: 1 }),
          ...(onFailure && { onFailure }),
          ...(payload && { payload }),
        },
      ],
    ),
  );

/** The programs of `cases`, for `writeHooks`. */
export const casePrograms = (cases) =>
  Object.fromEntries(Object.entries(cases).flatMap(([id, { run }]) => (run === undefined ? [] : [[id, run]])));

/** What the web says to each of `cases`, for `withWeb`. */
export const caseAnswers = (cases) => Object.fromEntries(Object.entries(cases).map(([id, { say }]) => [id, say]));
