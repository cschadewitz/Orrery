/**
 * A daemon whose dashboard shows other daemons too: what it says of each member as they answer, fall silent,
 * are replaced or take their credential back, and what it relays of one to whom.
 */
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { storesOf } from "../stores.mjs";
import { replaced } from "../workspace.mjs";
import { HELLO, auditOf, credentialsOf, withWorkflows } from "./wire-auth.mjs";
import { pageOf } from "./wire-dashboard-browser.mjs";
import { settle, streamOf } from "./wire-dashboard-events.mjs";
import { configured, endOf, enrollAt, neighbours } from "./wire-remotes.mjs";

export const about = "the dashboard of a hub: each state of a member, reads relayed to one, who sees what of them";
export const env = everyFeature;
export const prepare = (workspace) => withWorkflows(workspace);

/** What a machine measured of itself changes as it likes, and the revision with it. */
const calm = (member) => {
  const { overview } = member;
  if (overview === undefined || overview.data.host.state === "forbidden") return member;
  return {
    ...member,
    overview: { ...overview, revision: "with the machine", data: { ...overview.data, host: "measured" } },
  };
};
const calmed = ({ result, error }) => {
  if (error) return error;
  if (!result.data?.members) return result;
  const members = result.data.members.map(calm);
  const measured = members.some(({ overview }) => overview?.revision === "with the machine");
  return { ...result, ...(measured && { revision: "with the machine" }), data: { ...result.data, members } };
};

export async function session({ start, attempt, workspace }) {
  const near = await neighbours(workspace, ["builder", "spare", "older"], { args: {} });
  try {
    await watching({ start, attempt, workspace, near });
  } finally {
    await near.close();
  }
}

async function watching({ start, attempt, workspace, near }) {
  const config = join(workspace, "orrery.config.yaml");
  const plain = readFileSync(config, "utf8");
  const { builder, spare } = near.daemons;
  const way = near.ways.builder;
  // One of them is turned off as a dashboard, as a daemon from before there was one.
  await near.daemons.older.stop();
  await near.daemons.older.start({ env: { ORRERY_EXPERIMENTAL: "", ORRERY_INCUBATING: "" } });
  configured(workspace, { remotes: near.remotes, dashboard: { members: ["builder", "spare", "older"] } });
  const saved = (members) => {
    writeFileSync(config, plain);
    configured(workspace, { remotes: near.remotes, dashboard: { members } });
  };
  let daemon = await start({ args: ["--dashboard"] });
  const { record } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const people = {};
  const all = { workflows: "*", runs: "all" };
  for (const [name, options] of [
    ["owner", { preset: "owner" }],
    ["viewer", { preset: "viewer" }],
    ["screen", { preset: "dashboard" }],
    ["alice", { preset: "client", scope: { workflows: "*", runs: "owned" } }],
    ["runs only", { permissions: ["runs.read"], scope: all }],
    ["agents only", { permissions: ["agents.read"], scope: all }],
  ])
    people[name] = await issue(name.replace(" ", "-"), options);
  // One who only waits: how often a credential may read here is counted, and nobody else's reads are to be.
  const waiter = await issue("waiter", { preset: "viewer" });
  const quiet = (name, method, params = {}) => daemon.call(method, params, { as: people[name].token, quiet: true });
  const as = async (name, method, params = {}) => {
    const answer = await quiet(name, method, params);
    record(`${name}: ${method} ${JSON.stringify(params)}`, calmed(answer));
    return answer.result;
  };
  /** Wait until the hub says of `id` what `done` waits for, and record it as each kind of caller sees it. */
  const until = async (step, id, done, names = ["viewer"]) => {
    const end = Date.now() + 90_000;
    for (;;) {
      const { result } = await daemon.call("dashboard.fleet", {}, { as: waiter.token, quiet: true });
      const member = result.data.members.find((one) => one.id === id);
      if (done(member) || Date.now() > end) break;
      await new Promise((next) => setTimeout(next, 1000));
    }
    for (const name of names) {
      const { result, error } = await quiet(name, "dashboard.fleet");
      record(`${step}: the ${id} for ${name}`, error ?? calm(result.data.members.find((one) => one.id === id)));
    }
  };
  const being = (state, reason) => (member) => member.state === state && member.reason === reason;

  // Not enrolled, nothing is asked of a member; and only a hub has these reads.
  for (const name of Object.keys(people)) {
    const { result } = await quiet(name, "hello", HELLO);
    record(
      `what ${name} may read`,
      result.methods.filter((method) => method.startsWith("dashboard.")),
    );
  }
  await until("not enrolled", "builder", being("refused", "not-enrolled"));
  for (const name of Object.keys(people)) await as(name, "dashboard.fleet");
  await as("owner", "dashboard.status");
  await as("viewer", "dashboard.fleet", { x: 1 });

  // A watch makes it read them every few seconds. Enrolled, each is shown as it answers.
  const headers = (name) => ({ authorization: `Bearer ${people[name].token}` });
  const sockets = {};
  for (const name of ["viewer", "alice", "agents only"]) {
    sockets[name] = await daemon.socket(`${name} opens a socket`, { headers: headers(name) });
    await sockets[name].request("told", "dashboard.watch", {});
    sockets[name].drain(`${name} watches`);
  }
  const told = async (step) => {
    for (const [name, socket] of Object.entries(sockets)) {
      await socket.request("done", "hello", HELLO);
      const of = socket.messages.splice(0).filter(({ method }) => method === "dashboard.invalidated");
      const fleet = of
        .flatMap(({ params }) => params.invalidations ?? [params])
        .filter((one) => JSON.stringify(one).includes("fleet"));
      record(
        `${step}: what ${name} was told of the fleet`,
        [...new Set(fleet.map((one) => JSON.stringify(one)))].sort(),
      );
    }
  };
  const { hostKeys } = near;
  const enroll = async (id, more = {}) => {
    const { ok } = await enrollAt(daemon, { id, purpose: "dashboard", hostKeys, ...more }, people.owner.token);
    if (!ok) throw new Error(`${id} should have been enrolled`);
  };
  for (const id of ["builder", "spare"]) await enroll(id);
  // Its command line issues what its daemon then does not know what to do with.
  await enroll("older");
  await until("enrolled", "builder", being("current"), Object.keys(people));
  await until("enrolled", "spare", being("current"));
  await until("enrolled", "older", ({ state }) => state === "unsupported");
  record("what the builder is asked", way.sent());
  await told("enrolled");

  // A change there is a change here, for whom it is one.
  // A start is answered once the run waits, which may take longer than a call there is given.
  const begin = async () => {
    const { result } = await builder.call("runs.admit", { workflowId: "wire-gate", vars: {} });
    for (const end = Date.now() + 60_000; Date.now() < end; await new Promise((next) => setTimeout(next, 100)))
      if ((await builder.call("runs.get", { runId: result.runId })).result?.run.status === "waiting") break;
    return result.runId;
  };
  const runId = await begin();
  const body = Buffer.from("GIF89a and more");
  await storesOf(builder.dir).artifacts.put(
    {
      id: "of-the-builder",
      kind: "generic",
      name: "shot",
      mediaType: "image/gif",
      contentHash: createHash("sha256").update(body).digest("hex"),
      size: body.length,
      version: 1,
      producedBy: { runId },
      parents: [],
      data: {},
      createdAt: new Date(0).toISOString(),
    },
    body,
  );
  const wait = (count) => (member) => member.overview?.data.runs.value?.counts.waiting === count;
  await until("a run waits there", "builder", wait(1), ["viewer", "runs only", "agents only"]);
  await told("a run waits there");

  // One member's own rows, asked of it at once, each part by right, and its pages for whom they were made.
  const at = { daemon: "builder" };
  for (const name of ["viewer", "alice", "runs only", "agents only"])
    for (const [method, params] of [
      ["dashboard.runs", at],
      ["dashboard.run", { ...at, runId }],
      ["dashboard.attention", at],
      ["dashboard.agents", at],
      ["dashboard.files", { ...at, runId }],
    ])
      await as(name, method, params);
  for (const params of [
    { daemon: "none", runId },
    { daemon: "builder", runId: "run_none" },
    { daemon: "older", runId },
    { daemon: 7, runId },
  ]) {
    await as("viewer", "dashboard.run", params);
    await as("viewer", "dashboard.files", params);
  }
  await as("viewer", "dashboard.overview", at);
  await begin();
  await until("two runs wait there", "builder", wait(2));
  const page = await as("viewer", "dashboard.runs", { ...at, limit: 1 });
  const cursor = page?.data.runs.value.nextCursor ?? "none";
  await as("viewer", "dashboard.runs", { ...at, limit: 1, cursor });
  await as("viewer", "dashboard.runs", { daemon: "spare", limit: 1, cursor });
  await as("viewer", "dashboard.runs", { limit: 1, cursor });
  await as("screen", "dashboard.runs", { ...at, limit: 1, cursor });
  await as("viewer", "dashboard.runs", { ...at, limit: 1, cursor, status: ["failed"] });
  record("what the builder was asked for its rows", way.sent());

  // A page in a browser: the same, as the person who signed in.
  const screen = pageOf(daemon);
  const pages = {};
  for (const name of ["viewer", "alice"]) {
    const cookie = await screen.signIn(undefined, people[name].token);
    pages[name] = { cookie, events: await streamOf(screen, cookie) };
    for (const [method, params] of [
      ["dashboard.fleet", {}],
      ["dashboard.runs", at],
      ["dashboard.agents", at],
      ["dashboard.run", { ...at, runId }],
      ["dashboard.files", { ...at, runId }],
      ["dashboard.runs", { daemon: "none" }],
      ["dashboard.runs", { ...at, x: 1 }],
    ]) {
      const { body } = await screen.rpc(method, params, { cookie, quiet: true });
      record(`${name}'s page: ${method} ${JSON.stringify(params)}`, calmed(body));
    }
  }
  await builder.call("runs.cancel", { runId });
  await until("one ended there", "builder", ({ overview }) =>
    JSON.stringify(overview.data.runs).includes('"cancelled":1'),
  );
  await settle(() => pages.viewer.events.stream.text.includes("fleet"));
  for (const [name, { events }] of Object.entries(pages)) {
    const lines = events
      .take()
      .flatMap((part) => part.split("\n"))
      .filter((line) => line.includes("fleet"));
    record(`what ${name}'s page was told of the fleet`, [...new Set(lines)].sort());
    events.drop();
  }
  await told("one ended there");
  await audit("reads of a hub");

  // Silent, it is kept as it was last heard; back, it is read again.
  await way.offline();
  await until("off the network", "builder", being("stale", "unreachable"), ["viewer", "agents only"]);
  await as("viewer", "dashboard.runs", at);
  await way.online();
  await until("back", "builder", being("current"));
  const says = (error, status) => (call) =>
    call.method === "dashboard.overview" ? { status, body: { ok: false, error } } : undefined;
  for (const [step, instead, state, reason] of [
    [
      "it does not answer",
      ({ method }) => (method === "dashboard.overview" ? "nothing" : undefined),
      "stale",
      "timed-out",
    ],
    ["it hangs up", () => "cut", "stale", "unreachable"],
    ["it is asked too often", says({ code: "RATE_LIMITED", message: "slow down" }), "stale", "busy"],
    [
      "it proves nothing for now",
      ({ path }) => (path === "/link/proof" ? { status: 429, body: {} } : undefined),
      "stale",
      "busy",
    ],
    ["it breaks", says({ code: "INTERNAL", message: "a secret of its own" }), "stale", "failed"],
    [
      "it answers something else",
      ({ method }) => (method === "dashboard.overview" ? { body: { ok: true, result: { x: 1 } } } : undefined),
      "stale",
      "invalid-answer",
    ],
  ]) {
    way.instead = instead;
    await until(step, "builder", being(state, reason));
    if (step === "it breaks") await as("viewer", "dashboard.runs", at);
    way.instead = undefined;
    await until(`after ${step}`, "builder", being("current"));
  }

  // Another store at the same address is given no credential, and what was held of the first is dropped.
  way.sent();
  way.target = spare.port;
  await way.offline();
  await way.online();
  await until("another store answers", "builder", ({ state }) => state === "identity-changed");
  await as("viewer", "dashboard.runs", at);
  record("what the other store was sent", way.sent());
  way.target = builder.port;
  await until("the first store again", "builder", being("current"));

  // The credential there: revoked, given more than reads, renewed, ended.
  const file = join(builder.dir, "auth", "credentials.json");
  const edit = (change) => {
    const stored = JSON.parse(readFileSync(file, "utf8"));
    const mine = stored.credentials.findLast(
      ({ principal, revokedAt }) => JSON.stringify(principal).includes("dashboard") && !revokedAt,
    );
    change(mine);
    replaced(file, JSON.stringify(stored));
  };
  edit((mine) => mine.permissions.push("runs.start"));
  await until("it may do more", "builder", ({ state }) => state === "refused");
  await enroll("builder", { rotate: true });
  await until("renewed", "builder", being("current"));
  edit((mine) => (mine.revokedAt = new Date().toISOString()));
  await until("it was revoked", "builder", being("refused", "credential-refused"));
  await as("viewer", "dashboard.agents", at);
  await enroll("builder", { expiresAt: new Date(Date.now() + 20_000).toISOString() });
  await until("for a short time", "builder", being("current"));
  await until("it ended", "builder", being("refused", "expired"));
  await enroll("builder");
  await until("enrolled anew", "builder", being("current"));
  await told("all that happened to it");
  await revoke(people["agents only"].id);
  await as("agents only", "dashboard.fleet");
  for (const socket of Object.values(sockets)) socket.close();
  await daemon.stop();

  // A new start holds nothing yet; one that is no hub has none of it, and some hubs cannot be.
  daemon = await start({ args: ["--dashboard"] });
  await until("after a restart", "builder", being("current"));
  // The saved list changes under it: what it reads stays, and who sees all of it is told of the other list. One read
  // of the file answers for five seconds.
  for (const [step, write] of [
    ["one fewer", () => saved(["builder", "older"])],
    ["another order", () => saved(["spare", "builder", "older"])],
    ["none", () => saved([])],
    ["no such section", () => writeFileSync(config, plain)],
    ["one that nobody knows", () => saved(["builder", "none"])],
    ["no configuration", () => writeFileSync(config, "version: [")],
    ["what it reads", () => saved(["builder", "spare", "older"])],
  ]) {
    write();
    await new Promise((next) => setTimeout(next, 5_100));
    for (const name of ["viewer", "runs only", "alice"]) {
      const { result, error } = await quiet(name, "dashboard.fleet");
      const { members, ...rest } = result?.data ?? {};
      daemon.record(`saved, ${step}: ${name}`, error ?? { members: members.map(({ id }) => id), ...rest });
    }
  }
  await daemon.stop();
  daemon = await start();
  await as("viewer", "dashboard.fleet");
  await daemon.stop();
  for (const [step, members] of [
    ["nobody knows", ["none"]],
    ["named twice", ["builder", "builder"]],
    ["too many", Array.from({ length: 17 }, (_, index) => `one-${index}`)],
  ]) {
    saved(members);
    await attempt(`serve a dashboard with a member ${step}`, ["--port", "0", "--cwd", workspace, "--dashboard"]);
  }
  writeFileSync(config, plain);
  daemon = await start({ args: ["--dashboard"] });
  const { result: alone } = await quiet("viewer", "hello", HELLO);
  daemon.record(
    "what a daemon alone offers",
    alone.methods.filter((method) => method.startsWith("dashboard.")),
  );
  await as("viewer", "dashboard.fleet");
  await as("viewer", "dashboard.runs", at);
  await daemon.stop();
  endOf(workspace, daemon.record);
}
