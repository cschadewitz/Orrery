/**
 * What a credential lets its holder see and do: refused credentials, one person's runs beside another's,
 * artifacts withheld, what a socket is sent, and what the audit log says of all of it. The other `wire-*`
 * scenarios take their helpers from here.
 */
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { request as plain } from "node:http";
import { request as secure } from "node:https";
import { join } from "node:path";
import { CredentialStore } from "../../../../packages/daemon/dist/auth/credentials.js";
import { saidTooEarly } from "../coordinating.mjs";
import { replaced } from "../workspace.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "credentials, whose runs a principal sees, what sockets are sent, and the audit log";

export const HELLO = { protocol: { major: 2, minor: 171 }, client: "compare/1.0.0" };

/**
 * The credentials of a daemon that runs, changed as `orrery auth` changes them, which takes seconds each
 * time. `env` turns on the features whose rights a preset then includes.
 */
export function credentialsOf(daemon, env = {}) {
  const store = new CredentialStore({ file: join(daemon.workspace, "auth", "credentials.json") });
  /** Issue one, `options` as the store takes them. Resolves with its token and its id. */
  const issue = async (principal, options) => {
    const own = Object.fromEntries(Object.keys(env).map((name) => [name, process.env[name]]));
    Object.assign(process.env, env);
    try {
      const { token, credential } = await store.issue({ principal, ...options });
      // Once it was seen, its id is known in the audit log.
      daemon.record(`a credential for ${principal}`, token);
      return { token, id: credential.id };
    } finally {
      for (const [name, value] of Object.entries(own))
        if (value === undefined) delete process.env[name];
        else process.env[name] = value;
    }
  };
  return { issue, revoke: (id) => store.revoke(id), rotate: (id, options) => store.rotate(id, options) };
}

/** Headers as `daemon.exchange` gives them: see `headersOf` in ../daemon.mjs. */
function headersOf(raw) {
  const pairs = [];
  for (let i = 0; i < raw.length; i += 2) pairs.push([raw[i].toLowerCase(), raw[i + 1]]);
  return pairs
    .filter(([name]) => !["date", "transfer-encoding", "content-length"].includes(name))
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map((pair) => pair.join(": "));
}

const parsed = (text) => {
  try {
    return JSON.parse(text);
  } catch {
    return { text };
  }
};

/**
 * One HTTP request that `daemon.exchange` cannot make: from another address of this machine, to a Unix
 * socket, over TLS, or with a body that comes in parts. `connect` is what node:http takes to get there.
 * `first` is sent at once and `finish` sends the rest; without it `answer` is all there is to wait for.
 */
export function send(connect, { method = "POST", path = "/rpc", headers = {}, body, first, seconds = 30 }) {
  const request = connect.tls ? secure : plain;
  let sent;
  const answer = new Promise((resolve) => {
    sent = request({ agent: false, ...connect, ...connect.tls, method, path, headers }, (response) => {
      let text = "";
      response.setEncoding("utf8");
      response.on("data", (chunk) => (text += chunk));
      response.once("error", (error) => resolve({ hungUp: error.code ?? error.message }));
      response.once("end", () =>
        resolve({ status: response.statusCode, headers: headersOf(response.rawHeaders), body: parsed(text) }),
      );
    });
    sent.setTimeout(seconds * 1000, () => sent.destroy(new Error(`no answer in ${seconds} s`)));
    sent.once("error", (error) => resolve({ hungUp: error.code ?? error.message }));
  });
  if (first === undefined) sent.end(body);
  else sent.write(first);
  return { answer, finish: (rest) => sent.end(rest), drop: () => sent.destroy() };
}

/**
 * Records what the daemon added to its audit log since the last look. It writes that behind its answers,
 * in order: once a refusal of ours is there, everything before it is. `counted` is for requests made at
 * once, which have no order: how often each thing was said.
 */
export function auditOf(daemon) {
  const file = join(daemon.workspace, "auth", "audit.jsonl");
  const lines = () => (existsSync(file) ? readFileSync(file, "utf8").split("\n").filter(Boolean) : []);
  let seen = lines().length;
  let turn = 0;
  return async (step, { counted = false } = {}) => {
    const mark = `look${String(++turn).padStart(8, "0")}`;
    await daemon.call("runs.list", {}, { as: `orca1.${mark}.${"A".repeat(43)}`, quiet: true });
    const end = Date.now() + 10_000;
    let found;
    for (;;) {
      found = lines();
      if (found.at(-1)?.includes(mark) || Date.now() > end) break;
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    const tooEarly = ({ operation, outcome, target }) => {
      const at = operation === "coordinator.send" && outcome === "failed" ? saidTooEarly.indexOf(target?.threadId) : -1;
      return at >= 0 && saidTooEarly.splice(at, 1).length > 0;
    };
    // A credential's id is known to be one by its key, so that key comes first.
    const added = found.slice(seen, -1).flatMap((line) => {
      const said = parsed(line);
      if (tooEarly(said)) return [];
      return [said.actor?.credential ? { credentialId: said.actor.credential, ...said } : said];
    });
    const counts = {};
    for (const { event, reason, code, remote } of counted ? added : []) {
      const said = [event, reason, code, remote].join(" ");
      counts[said] = (counts[said] ?? 0) + 1;
    }
    daemon.record(`the audit log: ${step}`, counted ? Object.entries(counts).sort() : added);
    seen = found.length;
  };
}

/** A run that waits for a person says so a moment before the last that it writes: here once that is there too. */
export async function paused(daemon, runId) {
  // The daemon reads the last number first, so an answer can show an event past it.
  const last = ({ events, lastSeq }) => events.at(-1)?.type === "run.paused" && lastSeq >= events.at(-1).seq;
  await daemon.until("runs.events", { runId, limit: 500 }, last);
  return daemon.call("runs.get", { runId });
}

/** Runs that only wait for a person, so that starting many is quick, and one that has another as its child. */
export const GATED = {
  "wire-gate": {
    id: "wire-gate",
    name: "Wire gate",
    version: "1",
    start: "start",
    nodes: {
      start: { type: "start" },
      ask: {
        type: "gate",
        question: "Ship it, zebrafish?",
        options: [
          { id: "ship", label: "Ship" },
          { id: "hold", label: "Hold" },
        ],
      },
      done: { type: "end", outcome: "success" },
    },
    edges: [
      { from: "start", to: "ask" },
      { from: "ask", to: "done" },
    ],
  },
  "wire-parent": {
    id: "wire-parent",
    name: "Wire parent",
    version: "1",
    start: "start",
    nodes: {
      start: { type: "start" },
      child: { type: "subworkflow", workflow: "wire-gate" },
      done: { type: "end", outcome: "success" },
    },
    edges: [
      { from: "start", to: "child" },
      { from: "child", to: "done" },
    ],
  },
};

/** Put `workflows` (by id) into the workspace beside those it has. */
export function addWorkflows(workspace, workflows) {
  const config = join(workspace, "orrery.config.yaml");
  const files = Object.entries(workflows).map(([id, workflow]) => {
    const file = join(workspace, `${id}.yaml`);
    writeFileSync(file, JSON.stringify(workflow, undefined, 2));
    return `  - ${file}\n`;
  });
  writeFileSync(config, readFileSync(config, "utf8").replace(/^workflows:\n/m, `workflows:\n${files.join("")}`));
}

/** Put `workflows` (by id) and the `compare` workflow into the workspace, and let gates wait. */
export function withWorkflows(workspace, workflows = GATED) {
  gated(workspace);
  addWorkflows(workspace, workflows);
}

export const prepare = (workspace) => withWorkflows(workspace);

/** Changes the credential `id` in the file the daemon keeps them in, as a person with an editor would. */
export function editCredential(workspace, id, change) {
  const file = join(workspace, "auth", "credentials.json");
  const stored = JSON.parse(readFileSync(file, "utf8"));
  change(stored.credentials.find((one) => one.id === id));
  replaced(file, JSON.stringify(stored));
}

export async function run(daemon) {
  const { workspace } = daemon;
  const { issue, revoke } = credentialsOf(daemon);
  const issued = {};
  const client = (more) => ({ preset: "client", scope: { workflows: "*", runs: "owned" }, ...more });
  const everything = { workflows: "*", runs: "all" };
  for (const [name, principal, options] of [
    ["alice", "alice", client()],
    ["bob", "bob", client()],
    ["alice's reader", "alice", client({ permissions: ["runs.read"], preset: undefined })],
    ["viewer", "viewer", { preset: "viewer" }],
    ["everyone's reader", "reader", { permissions: ["runs.read"], scope: everything }],
    ["narrow", "narrow", { preset: "client", scope: { workflows: ["wire-gate"], runs: "all" } }],
    ["agents only", "agents-only", { permissions: ["agents.read"], scope: everything }],
    ["late", "late", { preset: "viewer", ttlMs: -1 }],
    ["gone", "gone", { preset: "viewer" }],
    ["revoked meanwhile", "alice", client()],
    ["narrowed meanwhile", "alice", client()],
    ["expired meanwhile", "alice", client({ ttlMs: 3_600_000 })],
  ])
    issued[name] = await issue(principal, options);
  await revoke(issued.gone.id);
  const { must, until, http } = daemon;
  const audit = auditOf(daemon);
  const by = (name) => ({ as: issued[name].token });
  const as = (name, method, params = {}) => daemon.call(method, params, by(name));
  for (const name of ["alice", "viewer", "narrow", "agents only"]) await as(name, "hello", HELLO);
  await daemon.call("hello", HELLO);

  // Five ways to be nobody, told apart in the log alone.
  const [, id, secret] = issued.alice.token.split(".");
  const wrong = [
    "not-a-token",
    `orca1.${"A".repeat(12)}.${secret}`,
    `orca1.${id}.${"B".repeat(43)}`,
    issued.late.token,
    issued.gone.token,
  ];
  for (const token of wrong) await daemon.call("runs.list", {}, { as: token });
  const body = JSON.stringify({ kind: "request", id: 1, method: "runs.list", params: {} });
  const basic = { "content-type": "application/json", authorization: `Basic ${issued.alice.token}` };
  await http("a token as basic authentication", { headers: basic, body });
  for (const key of ["token", "access_token", "Authorization", "KEY"])
    await http(`a token in the URL as ${key}`, { path: `/rpc?${key}=${issued.alice.token}`, body });
  await http("a token in the URL of /health", { method: "GET", path: `/health?token=${issued.alice.token}` });
  await audit("nobody");

  // One run for each person, and one of the owner's.
  const begin = async (name, workflowId = "wire-gate", more = {}) => {
    const answer = await as(name, "runs.start", { workflowId, ...more });
    const runId = answer.result?.runId;
    if (runId) await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    return runId;
  };
  const mine = await begin("alice");
  const his = await begin("bob");
  const { runId: owners } = await must("runs.start", { workflowId: "wire-gate" });
  const hisGate = await until("inputs.list", { runId: his }, ({ inputs }) => inputs.length > 0);
  await until("inputs.list", { runId: owners }, ({ inputs }) => inputs.length > 0);
  await audit("three starts");

  // Lists, counts and pages are of what the caller sees.
  for (const params of [{}, { offset: 1 }, { operations: true }, { runIds: [his, mine] }, { limit: 500 }])
    for (const name of ["alice", "bob", "everyone's reader"]) await as(name, "runs.list", params);
  for (const name of ["alice", "bob"]) await begin(name);
  let cursor;
  for (let page = 0; page < 3; page++) {
    const { result } = await as("alice", "runs.list", { limit: 1, ...(cursor && { cursor }) });
    cursor = result.nextCursor;
    if (!cursor) break;
  }
  await as("alice", "runs.list", { cursor: `2027-01-01T00:00:00.000Z|${his}` });
  await as("alice", "runs.list", { cursor: "nothing" });
  for (const runId of [his, owners, "run_guessed"])
    for (const method of ["runs.get", "runs.events", "runs.resume", "runs.cancel", "inputs.list", "artifacts.list"])
      await as("alice", method, { runId });
  for (const name of ["alice", "bob", "alice's reader"]) await as(name, "inputs.list");
  await as("viewer", "runs.cancel", { runId: 42 });
  for (const method of ["config.get", "agents.list", "maintenance"]) await as("alice", method);
  await audit("asking for what is somebody else's");

  // A run linked to a request or to an item of the plan would say what these are.
  const { plans } = await must("plans.list", {});
  const { items } = await must("items.list", { planId: plans[0].id });
  const item = items.find(({ runId }) => !runId) ?? items[0];
  for (const links of [
    { requestId: item.requestId ?? "none" },
    { requestId: "guessed" },
    { workItemId: item.id },
    { workItemId: "guessed" },
  ])
    await as("alice", "runs.start", { workflowId: "wire-gate", ...links });

  // A child is as visible as the run it belongs to.
  const { runId: parent } = (await as("alice", "runs.start", { workflowId: "wire-parent" })).result;
  const family = await until("runs.list", { parentRunId: parent }, ({ runs }) => runs.length > 0);
  const child = family.result.runs[0].id;
  await until("inputs.list", { runId: child }, ({ inputs }) => inputs.length > 0);
  for (const name of ["alice", "bob", "alice's reader"]) {
    await as(name, "runs.get", { runId: child });
    await as(name, "runs.list", { parentRunId: parent });
  }

  // What a run made: its text for its owner, that it exists for nobody without the right to artifacts.
  const topic = { slug: "alices", title: "alice's zebrafish" };
  const written = await begin("alice", "compare", { vars: { topic } });
  const { artifacts } = await must("artifacts.list", { runId: written });
  for (const name of ["alice", "bob", "alice's reader", "everyone's reader", "viewer"]) {
    await as(name, "artifacts.list");
    await as(name, "artifacts.list", { runId: written });
    await as(name, "artifacts.get", { artifactId: artifacts[0].id });
    await as(name, "artifacts.get", { runId: written, name: artifacts[0].name });
    await as(name, "runs.get", { runId: written });
    await as(name, "runs.events", { runId: written });
    await as(name, "inputs.list", { runId: written });
    for (const runId of [written, mine, his]) await as(name, "search", { query: "zebrafish", runId });
    // A word that few places hold: a search that stops at its limit has been through the runs in their random order.
    await as(name, "search", { query: "mitigation" });
  }
  await as("bob", "artifacts.get", { artifactId: "art_guessed" });
  for (const [workflow, more] of [
    ["wire-gate", {}],
    ["compare", { vars: { topic } }],
    ["nothing", {}],
  ]) {
    await as("narrow", "workflows.get", { id: workflow });
    if (workflow !== "wire-gate") await as("narrow", "runs.start", { workflowId: workflow, ...more });
  }
  await as("narrow", "workflows.list");
  await audit("links, a child and artifacts");

  // Whose answer counts.
  const { result: open } = await as("alice", "inputs.list", { runId: mine });
  const requestId = open.inputs[0].id;
  await as("bob", "inputs.answer", { requestId, optionId: "ship" });
  await as("bob", "inputs.answer", { requestId: "guessed", optionId: "ship" });
  await as("alice", "inputs.answer", { requestId, runId: his, optionId: "ship" });
  await daemon.call("inputs.answer", { requestId, runId: his, optionId: "ship", resume: false });
  await as("alice", "inputs.answer", { requestId, optionId: "ship", always: { decision: "allow" } });
  await as("viewer", "inputs.answer", { requestId, optionId: "ship" });
  await as("alice", "inputs.answer", { requestId, optionId: "ship", note: "a private note" });
  await until("runs.get", { runId: mine }, ({ run }) => run.status === "succeeded");
  await as("alice", "inputs.answer", { requestId, runId: mine, optionId: "hold" });
  await as("alice", "runs.cancel", { runId: his });
  await as("viewer", "runs.cancel", { runId: his });
  await as("bob", "runs.cancel", { runId: his, reason: "a private reason" });
  await as("bob", "inputs.answer", { requestId: hisGate.result.inputs[0].id, optionId: "ship" });
  await audit("answers and a cancellation");

  // A credential is looked at again once the whole request is here.
  const connect = { host: daemon.url.hostname, port: daemon.url.port };
  const request = JSON.stringify({ kind: "request", id: 9, method: "runs.cancel", params: { runId: owners } });
  for (const [name, change] of [
    ["revoked meanwhile", ({ id }) => revoke(id)],
    ["narrowed meanwhile", ({ id }) => editCredential(workspace, id, (one) => (one.permissions = ["runs.read"]))],
    ["expired meanwhile", ({ id }) => editCredential(workspace, id, (one) => (one.expiresAt = "2026-01-01T00:00:00Z"))],
  ]) {
    const headers = {
      "content-type": "application/json",
      "content-length": String(request.length),
      authorization: `Bearer ${issued[name].token}`,
    };
    const slow = send(connect, { headers, first: request.slice(0, 10) });
    await new Promise((read) => setTimeout(read, 300));
    await change(issued[name]);
    slow.finish(request.slice(10));
    daemon.record(`a request that took its time, its credential ${name}`, await slow.answer);
  }
  await audit("three slow requests");
}
