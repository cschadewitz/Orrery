/** Who may read, propose, accept and undo what project memory holds, and what the coordinator is told of it. */
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { wait } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf } from "./wire-auth.mjs";
import { agentOf, answerOf } from "./wire-coordinator.mjs";
import { heardOf, prepare as withAgent } from "./wire-coordinator-watches.mjs";

export const about =
  "project memory by principal: proposals accepted, rejected, undone, suggested pins, the coordinator's";
/** What looks like a key is not kept in a note, whoever writes it down. */
const TOKEN = `${"sk-ant-"}${"a1B2".repeat(12)}`;
/** Words like any other: they are secrets only because an agent's configuration names them so. */
const NAMED = { password: "kestrel-over-the-mill", argument: "heron-under-the-bridge", plain: "a-magpie-on-the-gate" };
export const env = everyFeature;

const settings = (more) => `memory:\n  repo: git@github.com:Example/Demo.git\n${more}`;

export function prepare(workspace, home) {
  withAgent(workspace, home);
  const open = "  privateEntries: true\n  search: true\n  marks: true\n";
  const file = join(workspace, "orrery.config.yaml");
  const keeper = {
    id: "keeper",
    command: "true",
    args: ["--password", NAMED.argument],
    env: { WIRE_PASSWORD: NAMED.password, WIRE_PASSWORD_FILE: NAMED.plain },
  };
  const text = readFileSync(file, "utf8").replace(/^agents:\n/m, `agents:\n  - ${JSON.stringify(keeper)}\n`);
  writeFileSync(file, `${text}\n${settings(open)}`);
}

const WRITES = ["add", "supersede", "pin", "unpin", "forget", "accept", "reject", "undo", "declinePin"];

export async function session({ start, home, workspace }) {
  let daemon = await start();
  const { record } = daemon;
  const { issue } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const people = {};
  for (const [name, principal, options] of [
    ["owner", "owner", { preset: "owner" }],
    ["carol", "carol", { preset: "owner" }],
    ["operator", "olive", { preset: "operator" }],
    ["viewer", "victor", { preset: "viewer" }],
    ["client", "clio", { preset: "client" }],
    ["reader", "rhea", { permissions: ["memory.read"], scope: { workflows: "*", runs: "all" } }],
    ["writer", "wren", { permissions: ["memory.read", "memory.write"], scope: { workflows: "*", runs: "all" } }],
    [
      "talker",
      "tam",
      {
        permissions: ["coordinator.use", "runs.read", "memory.read", "memory.write"],
        scope: { workflows: "*", runs: "all" },
      },
    ],
  ])
    people[name] = await issue(principal, options);
  const as = async (name, method, params = {}, more = {}) => {
    // Entries of one millisecond are listed by their random ids.
    if (method === "memory.add") await wait(2);
    return daemon.call(method, params, { as: people[name].token, ...more });
  };
  const must = async (name, method, params = {}) => daemon.must(method, params, { as: people[name].token });
  const sockets = {};
  for (const name of ["carol", "reader", "writer", "viewer"]) {
    const headers = { authorization: `Bearer ${people[name].token}` };
    sockets[name] = await daemon.socket(`${name} opens a socket`, { headers });
    await sockets[name].request("told", "subscribe", { methods: ["memory.changed"] });
    sockets[name].drain(`${name} wants to know of memory`);
  }
  const told = async (step) => {
    const members = {};
    for (const [name, socket] of Object.entries(sockets)) {
      await socket.request("done", "hello", HELLO);
      const changes = socket.messages.splice(0).filter(({ method }) => method === "memory.changed");
      members[name] = [...new Set(changes.flatMap(({ params }) => Object.keys(params)))].sort();
    }
    record(`who was told, and what: ${step}`, members);
  };

  // Refused before the parameters are looked at, for all but who holds the right.
  for (const name of Object.keys(people)) {
    const { result } = await as(name, "hello", HELLO, { quiet: true });
    record(
      `what ${name} may ask of memory`,
      result.methods.filter((method) => method.startsWith("memory.")),
    );
    for (const method of ["memory.list", "memory.digest", "memory.get", ...WRITES.map((write) => `memory.${write}`)])
      await as(name, method, { nothing: "like it" });
  }

  // What each may state, and what of it the others see.
  const add = async (name, params) => (await as(name, "memory.add", params)).result?.entry;
  const own = await add("carol", { kind: "preference", text: "Short answers.", owner: "user" });
  await told("carol's own note");
  const shared = await add("carol", { kind: "convention", text: "Squash merges.", visibility: "shareable" });
  await told("a note for all");
  await add("carol", { kind: "context", text: `The token is ${TOKEN}.`, why: `Because ${TOKEN}`, topic: "tokens" });
  for (const place of ["repo", "everywhere", "project", "elsewhere", { repo: "github.com/other/one" }])
    await as("carol", "memory.add", { kind: "lesson", text: `Of ${JSON.stringify(place)}.`, place });
  await as("writer", "memory.add", { kind: "lesson", text: "Mine.", owner: "user" });
  await as("carol", "memory.add", {
    kind: "lesson",
    text: `It opens to ${Object.values(NAMED).join(", to ")}.`,
    why: `Of ${NAMED.password}.`,
    topic: "secrets",
  });
  const proposed = [];
  for (const text of ["Run lint first.", "Flaky test in ci.", "Squash merges, always.", "Never on a Friday."])
    proposed.push((await add("writer", { kind: "convention", text })).id);
  await told("four proposals");
  for (const name of ["carol", "owner", "writer", "reader"]) {
    await as(name, "memory.list");
    await as(name, "memory.digest");
    for (const id of [own.id, shared.id, proposed[0]]) await as(name, "memory.get", { id });
  }

  // Only a person answers a proposal, once.
  for (const method of ["accept", "reject", "undo", "pin", "forget", "declinePin"])
    await as("writer", `memory.${method}`, { id: proposed[0] });
  await as("writer", "memory.supersede", { id: shared.id, kind: "convention", text: "Mine now." });
  await as("carol", "memory.accept", { id: proposed[0] });
  await as("carol", "memory.accept", { id: proposed[0] });
  await as("carol", "memory.reject", { id: proposed[0] });
  await as("carol", "memory.undo", { id: proposed[0] });
  await as("carol", "memory.accept", { id: proposed[2], text: `Squash merges, with ${TOKEN}.` });
  await as("carol", "memory.accept", { id: proposed[3], text: "  " });
  await as("carol", "memory.reject", { id: proposed[1] });
  await as("carol", "memory.reject", { id: proposed[1] });
  await as("carol", "memory.get", { id: proposed[1] });
  for (const method of ["accept", "reject", "undo", "declinePin"])
    await as("carol", `memory.${method}`, { id: "none" });
  await as("carol", "memory.digest");
  await told("the answers");
  await audit("proposals");

  // The coordinator is told of memory when its session begins, and may search it and propose.
  const heard = heardOf(home);
  const talk = async (name, script) => {
    const { thread } = await must(name, "coordinator.threads.open", {});
    const { tools } = await daemon.must(
      "coordinator.tools.list",
      { threadId: thread.id },
      { as: people[name].token, quiet: true },
    );
    record(
      `${name}'s coordinator has of memory`,
      tools.filter((tool) => tool.name.startsWith("memory_")),
    );
    await script(agentOf(daemon, home, { threadId: thread.id, as: people[name].token }));
    heard(daemon, `${name}'s thread`);
  };
  await talk("carol", async ({ say, ended, use }) => {
    await say("Hello.");
    await ended();
    await use("memory_search", { query: "lint" });
    await use("memory_search", { query: "nothing like it", limit: 1 });
    for (const wrong of [
      {},
      { query: "" },
      { query: "lint", daemon: "box" },
      { query: "lint", target: { daemonId: "x" } },
    ])
      await use("memory_search", wrong);
    const note = { kind: "lesson", text: `Never paste ${TOKEN}.`, why: "It leaked once.", topic: "secrets" };
    const { proposed: id } = answerOf(await use("memory_propose", note));
    for (const wrong of [{ kind: "nothing" }, { text: "" }, { daemon: "box" }, { target: { daemonId: "x" } }])
      await use("memory_propose", { ...note, ...wrong });
    await as("carol", "memory.get", { id });
    await as("carol", "memory.digest");
    await as("carol", "memory.accept", { id });
    await use("memory_search", { query: "leaked" });
  });
  await talk("talker", async ({ use }) => {
    await use("memory_search", { query: "lint" });
    await use("memory_propose", { kind: "lesson", text: "Mine." });
  });
  await told("the coordinator's");
  for (const socket of Object.values(sockets)) socket.close();
  await daemon.stop();

  // What only time makes: a note the policy admitted, and one read and confirmed often enough to pin.
  const workspaceId = readFileSync(join(workspace, ".orrery", "workspace-identity", "id"), "utf8").trim();
  const folder = join(workspace, ".orrery", "memory");
  const log = join(folder, `${workspaceId}.jsonl`);
  const lines = readFileSync(log, "utf8").trim().split("\n");
  let { seq } = JSON.parse(lines.at(-1));
  const kept = lines
    .map((line) => JSON.parse(line))
    .find(({ type, payload }) => type === "memory.added" && payload.entry.id === own.id);
  const now = new Date().toISOString();
  const append = (event) => {
    const id = `${kept.id.slice(0, -4)}${String(++seq).padStart(4, "0")}`;
    appendFileSync(log, `${JSON.stringify({ ...kept, ...event, id, seq, at: now })}\n`);
  };
  const origin = { kind: "agent", actor: "keeper", runId: "run_c" };
  const sources = ["ev_1", "ev_2"].map((ref) => ({ kind: "event", ref, quote: "Use pnpm" }));
  const admitted = {
    ...kept.payload.entry,
    id: "mem_admitted",
    kind: "convention",
    text: "Use pnpm.",
    status: "proposed",
  };
  Object.assign(admitted, { sources, trust: "inferred", origin, createdAt: now, updatedAt: now });
  append({ type: "memory.added", origin, payload: { entry: admitted } });
  const policy = { kind: "policy", policy: "admission-v1", runId: "run_c" };
  append({ type: "memory.activated", origin: policy, payload: { entryId: admitted.id } });
  for (let count = 0; count < 2; count++)
    append({ type: "memory.confirmed", origin: { kind: "system" }, payload: { entryId: shared.id } });
  mkdirSync(join(folder, "usage"), { recursive: true });
  const usage = { version: 1, entries: { [shared.id]: { reads: 5, lastRead: now } } };
  writeFileSync(join(folder, "usage", `${workspaceId}.json`), JSON.stringify(usage));

  daemon = await start();
  for (const name of ["carol", "writer"]) await as(name, "memory.digest");
  await as("writer", "memory.declinePin", { id: shared.id });
  await as("carol", "memory.declinePin", { id: shared.id });
  await as("carol", "memory.digest");
  await as("writer", "memory.undo", { id: admitted.id });
  await as("carol", "memory.undo", { id: admitted.id });
  await as("carol", "memory.undo", { id: admitted.id });
  for (const name of ["carol", "writer"]) await as(name, "memory.digest");
  await daemon.stop();

  // A reader that may change nothing, and a workspace that keeps private notes and searches to itself.
  const config = join(workspace, "orrery.config.yaml");
  const closed = readFileSync(config, "utf8").replace(/^memory:\n(?: .*\n?)*/m, settings(""));
  writeFileSync(config, closed);
  daemon = await start({ args: ["--read-only"] });
  const { result } = await as("carol", "hello", HELLO, { quiet: true });
  daemon.record(
    "what memory a reader offers",
    result.methods.filter((method) => method.startsWith("memory.")),
  );
  for (const method of ["memory.accept", "memory.reject", "memory.undo", "memory.digest"])
    await as("carol", method, { ...(method !== "memory.digest" && { id: shared.id }) });
  await daemon.stop();
  daemon = await start();
  await talk("carol", async ({ use }) => {
    await use("memory_search", { query: "lint" });
    await use("memory_propose", { kind: "lesson", text: "Mine." });
  });
  await daemon.stop();
}
